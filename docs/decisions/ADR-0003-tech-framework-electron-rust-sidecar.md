# ADR-0003：技术框架——Electron 控制面 + Rust sidecar 热路径

## Status

Accepted（2026-12-21 初稿基线；2026-12-28 按阶段 0 spike 结果与 2026-12-26 设计决策修订，见文末修订记录）

## Context

GuideSense 需要在同一个产品里同时满足两类差异很大的技术要求：

- **控制面**：托盘、窗口管理、设置、浮动工具条、标注交互与 UI、文字标签与中文 IME、i18n。这类需求强调界面开发效率、可维护性与可移植性。Electron + TypeScript + React（Vite）是成熟选择。
- **热路径**：全局输入钩子、点击缩放状态机、屏幕捕获、视觉跟踪、D3D11 合成、置顶点击穿透覆盖层、`WC_MAGNIFIER` 局部放大镜。这类需求强调低延迟（局部特效 ≤50ms、整屏缩放附加 ≤2 帧、IPC ≤5ms 目标）、帧率（60fps 目标）与对 Windows 原生 API 的直接控制。

**关于 Recordly 的调研结论**：`webadderallorg/Recordly` 采用 Electron 43 + React 19 + Vite + PixiJS 8，捕获使用 `wgc-capture`（C++/WinRT），输入使用 `uiohook-napi` + `cursor-monitor.exe`。它是**“先录制、后处理”**架构：录屏不录光标，另存光标/点击时间线，录制结束后按点击、停留（450–2600ms）、双击聚类等启发式生成 `ZoomRegion`，导出时再以弹簧采样曲线逐帧重渲染缩放/平移/运动模糊。Screen Studio、FocuSee、Tella、Cursorful 等也采用离线/后期模式。Recordly **没有实时放大**能力，且使用 **AGPL-3.0** 许可。因此 GuideSense 不能基于 Recordly 改造，只能借鉴其事件启发式与渲染思路并独立实现，不得复制任何代码。

**实时整屏缩放的技术约束**：现场实时整屏缩放不能靠后期重渲染，必须走**镜像合成回路**——捕获显示器画面，按缩放/平移矩阵实时合成到一个置顶可见的窗口上，让投屏/会议共享拍到合成后的结果。Windows 11 24H2（build 26100.8038+）/ Windows 11 26H1 提供 `IDisplayGraphicsCaptureSession.SetWindowExclusionList`（`IGraphicsCaptureSession7`），可在 `Windows.Graphics.Capture` 捕获显示器画面时排除 GuideSense 自身窗口，避免自捕获/递归。更早的系统没有该能力（详见 ADR-0004 的降级策略）。

把这些能力放进 Node/Electron 进程内（例如 native addon + `uiohook-napi` 一类方案）会把钩子、捕获、合成、跟踪与 Chromium 调度耦合在一起，难以保证钩子回调的时效、帧节奏与延迟预算；而全原生单进程 UI 又会拖慢界面与 i18n 迭代。

## Decision

1. **控制面采用 Electron + TypeScript + React（Vite）**，负责托盘、窗口、设置、浮动工具条、标注交互与 UI、i18n，以及标注对象模型和撤销/重做栈。`src/main`、`src/preload`、`src/renderer/{overlay,toolbar,settings}`、`src/shared` 分层。
2. **热路径采用单一 Rust 原生 sidecar**（`native/`），负责：
   - 全局输入钩子（键盘/鼠标/滚轮）；
   - 点击缩放状态机；
   - 屏幕捕获（舞台捕获 + 跟踪捕获源）；
   - 视觉跟踪（锚点模板与匹配）；
   - D3D11 合成（舞台窗口 + 光标特效层）；
   - 置顶、分层、点击穿透覆盖层窗口；
   - `WC_MAGNIFIER` 局部放大镜。
   - 技术选型：`windows` crate / D3D11 / DirectComposition / `Windows.Graphics.Capture`；`windows-capture` crate 作为候选项在 spike 中评估（若其封装无法满足排除列表、低延迟或零拷贝纹理需求，则直接使用 `windows` crate 绑定 WinRT 接口）。
3. **进程间通信**：Electron 与 sidecar 通过本机命名管道 IPC；控制消息用 JSON，高频帧数据用定长二进制并逐帧合批；**目标 IPC 延迟 ≤5ms**。sidecar 崩溃后可由 Electron 重启并恢复桌面状态（见 ARCHITECTURE 第 9、11 节）。
4. **整屏缩放的镜像合成回路**（仅 Windows 11 24H2 build 26100.8038+ / Windows 11 26H1）：
   1. 用 `Windows.Graphics.Capture` 捕获显示器画面，并通过 `IDisplayGraphicsCaptureSession.SetWindowExclusionList`（`IGraphicsCaptureSession7`）排除 GuideSense 自身窗口，避免自捕获/递归。
   2. 按键驱动的缩放状态机：`IDLE → ZOOM_IN → HOLD → ZOOM_OUT → IDLE`。触发条件为按住配置的鼠标侧键（默认 `XBUTTON2`）进入 `ZOOM_IN`，松开进入 `ZOOM_OUT` 回 1.0x；按住期间普通滚轮调整实时倍率（每格 0.05x）。点击聚类、停留、双击等自动启发式与自动空闲回落不进入 MVP（见 ARCHITECTURE 第 8.2 节）。
   3. Rust sidecar 用 D3D11 将捕获纹理按缩放/平移矩阵合成铺到置顶、分层、点击穿透窗口（目标样式 `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE` + DirectComposition），并叠加聚光、波纹等光标特效；**倍率 >1.0x 时标注矢量也在同一合成线程、同一视图变换、同一次 `Present` 绘制**（`ADR-0007` 决策 1）。光标锚定摄像机的缩放中心跟随鼠标，避免双光标；1.0x 时隐藏舞台窗口、撤销标注绘制权。**会话按视图状态懒建**（`ZOOM_IN` 创建、`IDLE` 释放；设备与纹理池常驻），预算为按下侧键到舞台首帧 ≤150ms（`ADR-0007` 决策 3）。附加延迟目标 ≤2 帧（稳态 ≤3 帧）。
   4. 整屏能力不满足（Windows 10、Win11 24H2 以下、排除列表不可用、会话反复丢失）：先降级为**单窗口舞台 Plan B**（前台窗口 `CreateForWindow` 捕获 + 同一套舞台合成，即“只放大前台窗口”，spike `plan-b-per-window-zoom` 已验证），Plan B 也不可用时才退回 `WC_MAGNIFIER` 局部放大镜 + 聚光/标注，并提示原因（`ADR-0007` 决策 2）。
5. **局部放大镜**在全部目标 Windows 版本上使用 Magnification API 的 `WC_MAGNIFIER` 原生控件，由 sidecar 承载。
6. **Recordly 与 AGPL clean-room**：
   - 不复制、不改编、不链接 Recordly 或任何 AGPL 代码，也不把其作为依赖。
   - 仅借鉴公开可见的架构思路与事件启发式概念（点击聚类、停留 450–2600ms、双击聚类、弹簧采样渲染），在 GuideSense 中用 Rust/TypeScript 独立实现，并作为参考来源注明。
   - 任何新增依赖在引入前审查许可证，确保与 MIT 兼容。
7. **实现前 spike 门槛（2026-12-26 调整）**：先完成不依赖新系统 build 的关键 spike。已达标：S-6（光标锚定缩放数学）、S-7（IPC/崩溃恢复）、S-8（标注跟踪，捕获源定为前台窗口 WGC）；S-9 主体通过。S-1（排除列表）在本机 build `10.0.26100.6725` 上 `QueryInterface` 返回 `E_NOINTERFACE`，无法验证：整屏舞台改为按能力门控实现（探测成功才启用），并在满足 build 的环境补测；S-2（会议共享可见性）待真实会议环境。S-1 不通过的处置**已定案为单窗口舞台 Plan B**（见决策 4 与 `ADR-0007` 决策 2），不再直接暂停整屏部分；S-2 不通过仍须暂停整屏路线并重新评估本 ADR。spike 代码按**迁移改造**进入 `native/`，迁移后 `spikes/stage0/` 冻结为结论存档（`ADR-0007` 决策 4）。
8. **性能基线**：主流核显办公本（集成显卡、16GB 内存、1080p/2K 60Hz）；覆盖层动画 60fps 目标；局部特效/跟踪 ≤50ms 目标；整屏缩放附加延迟 ≤2 帧（稳态 ≤3 帧）、按下侧键到舞台首帧 ≤150ms 目标；空闲 CPU 低占用；MVP 硬验收为演示脚本跑通，不强求长时间真实会议稳定性。**支持面**：MVP 对外为 Windows 11 x64（`ADR-0007` 决策 8）。
9. **测试分层**（`ADR-0007` 决策 7）：Rust 纯函数单测 + TS 单元（vitest）+ 少量进程级集成（握手/心跳/重连重放/全量配置下发/绘制权切换）进自动化门，M1 起接入；golden 图像、会议可见性矩阵、真实中文 IME、双屏混合 DPI、端到端帧时间回归不进自动化门，作为手工清单记在 `docs/PROGRESS.md`。

## Consequences

### 正面

- 控制面与热路径解耦：UI 迭代、i18n、设置与窗口管理走 Web 技术栈；延迟敏感逻辑集中在 Rust，钩子、捕获、合成、跟踪互不经过 Chromium 调度。
- Rust 内存安全与对 Win32/WinRT 的直接绑定（`windows` crate）便于精确控制 D3D11 与窗口样式。
- 单一 sidecar 进程便于统一生命周期管理、崩溃重启与桌面状态清理。
- clean-room 独立实现保持 MIT 许可清洁，避免 AGPL 传染与法律风险。
- 整屏镜像合成路线不依赖驱动、服务或管理员权限，且无需系统级全屏放大 API。

### 负面与约束

- 双语言、双进程：需要维护 IPC 协议、版本协商、崩溃恢复与两套构建链（Node/Electron 与 Rust/Cargo）。
- 开发工具链尚未收敛到发布基线：Rust 双工具链已安装，阶段 0 与早期开发使用 `stable-x86_64-pc-windows-gnu`（见 ADR-0005）；MSVC Build Tools 因微软 CDN 下载阻塞尚未安装，发布前须安装并复验 MSVC 构建。
- M1 版本基线已锁定为 spike 实测组合：Electron `33.2.0` + `windows` crate `0.101.0`；升级到发布目标 Electron 大版本并重跑 `overlay-window` / `ime-spike` 为 M4 发布前显式任务（见 ADR-0006 决策 6）。
- 整屏缩放依赖 Win11 24H2（build 26100.8038+）/ 26H1 的排除列表能力，Win10 与更早 Win11 只能降级。
- 关键假设状态（2026-12-28）：已验证——跟踪捕获源（前台窗口 WGC，平均偏差 0.07px）、IPC 延迟与崩溃恢复、光标锚定数学、点击穿透与不抢焦点；仍未验证——排除列表对跨进程窗口的有效性（本机 build 不支持）、会议软件对 DirectComposition 分层窗口的捕获可见性（S-2）、核显上的整屏端到端延迟预算（S-3）。
- Electron 本体资源占用较高，需通过不常驻大页面、1.0x 停止合成与独立 overlay 渲染进程等方式控制空闲占用。
- sidecar 与 Electron 的版本必须同包分发并通过握手校验协议版本。

## Alternatives considered

| 备选方案 | 结论 | 理由 |
| --- | --- | --- |
| 纯 Electron/Node + 原生 addon（如 `uiohook-napi` 一类输入库）完成全部功能 | 拒绝 | 钩子回调、捕获、D3D 合成与跟踪受 Node/Chromium 事件循环与 GC 影响，延迟与帧节奏不可控；整屏镜像合成仍需大量 C++/Rust 原生代码，最终仍分裂为两层 |
| 全原生应用（C++ / C# / Rust 全栈 UI） | 拒绝 | UI、i18n、设置、工具条迭代成本高；对首版小团队不划算；Electron 控制面足够承载产品界面 |
| 基于 Recordly 二次开发或直接复用其代码 | 拒绝 | Recordly 是 AGPL-3.0（与 MIT 冲突），且是离线“先录制、后处理”架构，没有实时放大；只借鉴思路并独立实现 |
| Electron 内用 CSS/Canvas 变换镜像实现整屏缩放 | 拒绝 | 需要把整屏帧送入 Chromium 渲染管线，延迟、帧率与系统窗口层级控制均不可控，无法达到 ≤2 帧附加延迟目标 |
| 其他 WebView 外壳（如 Tauri 等） | 未采用 | 控制面本质是 Web UI，Electron 的窗口/托盘/多显示器与 Windows 透明窗口生态更成熟；不为了体积引入额外不确定性 |
| 先做局部放大镜与标注，整屏缩放延后到二阶段 | 暂不采用（作为降级保底） | 整屏缩放是核心差异化能力；但若 S-1/S-2 不通过，降级路径本身即可作为 MVP 的保底产品形态 |

## References

- `docs/PRD.md` FR-04、FR-05、FR-13、NFR-01、NFR-06、NFR-07
- `docs/ARCHITECTURE.md` 第 2、3、6、8、9、13、15 节
- `docs/ROADMAP.md` 阶段 0（spike 清单与门槛）
- `docs/decisions/ADR-0004-overlay-output-and-degradation.md`
- Microsoft Learn — Windows.Graphics.Capture、`IDisplayGraphicsCaptureSession.SetWindowExclusionList`（`IGraphicsCaptureSession7`）、Direct3D 11、DirectComposition、Magnification API
- Recordly（`webadderallorg/Recordly`，https://github.com/webadderallorg/Recordly ，AGPL-3.0）：Electron 43 + React 19 + Vite + PixiJS 8；`wgc-capture`（C++/WinRT）；`uiohook-napi` + `cursor-monitor.exe`；离线录制后处理与 `ZoomRegion` 启发式
- GNU Affero General Public License v3.0（AGPL-3.0）

## 修订记录

- 2026-12-28：
  1. 决策 4.2 的状态机由事件驱动的 `ENGAGE → FOLLOW → RELEASE`（点击聚类/停留/双击启发式）改为按键驱动的 `IDLE → ZOOM_IN → HOLD → ZOOM_OUT → IDLE`（按住侧键放大、松开复位），依据 2026-12-26 MVP 设计决策对齐。
  2. 决策 7 的 spike 门槛由“S-1、S-2、S-4、S-7、S-8 全部通过”调整为“不依赖新 build 的 spike 通过后开工 MVP 非整屏部分，整屏舞台按能力门控实现并后补 S-1/S-2/S-3 实测”，依据 2026-12-26 P0 决策。
  3. 负面与约束更新：Rust 双工具链已安装（GNU 用于阶段 0），仅 MSVC Build Tools 待装；跟踪捕获源假设已由 S-8 证实。
  4. Electron 控制面 + 单一 Rust sidecar + 命名管道 IPC 的核心选型、性能目标与 AGPL clean-room 约束不变。

- 2026-12-28（第二轮，`ADR-0007`）：
  1. 决策 4.3 增加缩放态标注矢量由 sidecar 同设备同帧绘制、捕获会话懒建与首帧 ≤150ms 预算（`ADR-0007` 决策 1、3）。
  2. 决策 4.4 的降级路径改为“单窗口舞台 Plan B → 局部放大镜”，不再直接从整屏跳到局部放大镜（`ADR-0007` 决策 2）。
  3. 决策 7 明确 S-1 不通过的处置为走 Plan B，且 spike 代码迁移进 `native/` 后目录冻结（`ADR-0007` 决策 4）。
  4. 决策 8 补支持面 Windows 11 x64；新增决策 9 测试分层（`ADR-0007` 决策 7、8）。
  5. 核心选型（Electron 控制面 + 单一 Rust sidecar + 命名管道 IPC）与 AGPL clean-room 约束不变。
