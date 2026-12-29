# GuideSense 架构设计（ARCHITECTURE）

| 项目 | 内容 |
| --- | --- |
| 文档版本 | v0.4（第二轮边界对齐：缩放态标注渲染归属、舞台 Plan B、会话生命周期、spike 复用、执行分工、设置/测试/支持面） |
| 日期 | 2026-12-28 |
| 状态 | 初稿 + 阶段 0 第一/二轮 spike 结论 + MVP 设计决策 + 两轮开工前边界对齐（ADR-0006 / ADR-0007）；尚未进行正式产品实现 |
| 关联文档 | `docs/PRD.md`、`docs/ROADMAP.md`、`docs/M1-bootstrap.md`、`docs/decisions/ADR-0001` ~ `ADR-0007`、`spikes/stage0/RESULTS.md` |

---

## 1. 状态与原则

本文档描述 GuideSense MVP v0.1 的目标架构。所有涉及 Windows 系统 API 可用性、窗口行为、时序与性能的结论都必须在实现前通过技术 spike（第 15 节，对应 `docs/ROADMAP.md` 阶段 0）验证。**若 spike 结果与本文冲突，以 spike 实测结论为准，并同步修订本文与相关 ADR。**

架构遵循以下原则：

1. **实时优先，视觉克制**：热点路径（输入 → 状态 → 合成 → 呈现）尽量短；动画平滑但不抢镜。
2. **热路径与控制面分离**：Electron 负责“产品与界面”，Rust sidecar 负责“实时感知与合成”，两者通过本机命名管道解耦。
3. **不阻塞投屏，失败可降级**：任何缩放/捕获能力失败都不影响投屏与标注基本流程，自动降级并告知原因。
4. **本地优先，最小权限**：离线、无网络、无需管理员；屏幕内容只存在于内存与 GPU。
5. **独立实现，许可清洁**：MIT 项目；只借鉴公开思路，不复制 Recordly 或任何 AGPL 代码。
6. **单一真相源**：sidecar 拥有系统级状态（钩子、捕获、舞台、特效、放大镜、锚点模板与跟踪结果）；Electron 主进程拥有产品状态（设置、标注对象模型、撤销栈、会话）。**标注的绘制归属随视图状态切换**：倍率 1.0x 由 Electron 覆盖层绘制，倍率 >1.0x 由 sidecar 在舞台合成线程内绘制（对象模型仍只在控制面，见 4.2 与 ADR-0007 决策 1）。
7. **可移植边界**：界面层（Electron）保持可移植；捕获、跟踪、缩放先做 Windows。**MVP 对外支持面为 Windows 11**：Windows 10 不做兼容承诺（代码仍会安全降级，见 ADR-0007 决策 8）。

## 2. 总体架构

```mermaid
flowchart TB
  subgraph CP["Electron 控制面（TypeScript + React）"]
    Main["main 主进程<br/>生命周期 / 托盘 / 窗口 / 设置 / 标注模型 / 会话编排"]
    Preload["preload<br/>类型化 contextBridge"]
    Overlay["renderer/overlay<br/>标注覆盖层：绘制 / 交互 / IME"]
    Toolbar["renderer/toolbar<br/>浮动工具条"]
    Settings["renderer/settings<br/>设置窗口"]
    Main --- Preload
    Preload --- Overlay
    Preload --- Toolbar
    Preload --- Settings
  end

  subgraph HP["Rust sidecar（单进程，热路径）"]
    IpcS["IPC 服务端"]
    Hooks["全局输入钩子<br/>键盘 / 鼠标 / 滚轮"]
    ZoomSM["整屏缩放状态机<br/>按住侧键放大/松开复位"]
    Cap["屏幕捕获<br/>舞台捕获 + 跟踪捕获源"]
    Track["视觉跟踪<br/>锚点模板匹配"]
    Comp["D3D11 合成<br/>舞台窗口 + 光标特效层"]
    Mag["局部放大镜<br/>WC_MAGNIFIER"]
    Hooks --> ZoomSM
    Hooks --> IpcS
    ZoomSM --> Comp
    Cap --> Comp
    Cap --> Track
    Track --> IpcS
    Comp --> IpcS
  end

  subgraph OS["Windows 与外部"]
    WGC["Windows.Graphics.Capture"]
    DComp["D3D11 / DirectComposition / DWM"]
    MagAPI["Magnification API"]
    Foreground["前台窗口内容"]
    Desktop["真实桌面"]
    Share["投屏 / 会议软件共享整个屏幕"]
    Audience["现场观众 / 会议远端"]
  end

  Main <-->|"本机命名管道 IPC（目标 ≤5ms）"| IpcS
  User["讲解者（鼠标 / 键盘）"] --> Hooks
  User --> Overlay
  Cap --> WGC
  WGC --> Foreground
  WGC --> Desktop
  Comp --> DComp
  DComp --> Desktop
  Mag --> MagAPI
  MagAPI --> Desktop
  Desktop --> Share
  Share --> Audience
```

核心数据流：

- **输入**：讲解者的键盘/鼠标事件由 sidecar 的全局输入钩子采集（sidecar 同时处理快捷键与临时穿透键）；绘制手势由 Electron 标注覆盖层采集。
- **感知**：sidecar 通过 Windows.Graphics.Capture 捕获演示屏画面（用于舞台镜像）与前台窗口内容（用于锚点跟踪）。
- **呈现**：sidecar 用 D3D11 把缩放后的镜像合成到置顶点击穿透的舞台窗口，并绘制光标特效；Electron 标注覆盖层按 sidecar 给出的视图变换与锚点结果绘制标注。
- **输出**：所有窗口叠在真实桌面之上，投屏或会议共享“整个屏幕”即可看到。

## 3. 控制面与热路径的职责边界

### 3.1 Electron 控制面

| 模块 | 职责 | 明确不做 |
| --- | --- | --- |
| `main`（主进程） | 应用生命周期、单实例、托盘与菜单、窗口创建与 Z 序协调、设置读写（本地 JSON）、标注对象模型与撤销/重做栈、展示会话编排、i18n 资源、启动与监控 sidecar、main ↔ sidecar 的 IPC 路由、演示屏选择 | 不安装全局输入钩子；不捕获屏幕；不做 D3D 合成；不直接操作 `WC_MAGNIFIER` |
| `preload` | 通过 `contextBridge` 暴露最小化、类型化的 API；`contextIsolation: true`、`nodeIntegration: false` | 不含业务逻辑；不暴露任意 `ipcRenderer` |
| `renderer/overlay` | 标注覆盖层的绘制与交互：6 种标注的矢量渲染、内联文字输入与中文 IME、按视图变换对齐、标注态/临时穿透态的鼠标模式切换 | 不采集全局输入；不直接与 sidecar 通信（经 main 转发） |
| `renderer/toolbar` | 默认顶部居中的浮动工具条：工具选择、配色/线宽、撤销/重做/清空/隐藏、放大镜/整屏缩放/特效开关、状态与降级徽标、设置齿轮 | 不持有权威状态；操作以命令形式发往 main |
| `renderer/settings` | 设置窗口表单、校验、快捷键录入与冲突提示、诊断信息展示、高亮环/点击波纹自定义 JS 代码框（沙箱执行） | 不直接读写配置文件（经 main） |
| `shared` | 共享 TypeScript 类型、IPC 消息定义、默认参数常量、颜色与线宽常量、文案键 | 无运行时副作用；不依赖 Electron/Node API |

**标注模型归属**：标注对象（ID、类型、样式、相对锚点的几何、锚点 ID）与撤销/重做栈由 Electron `main` 持有，保证覆盖层渲染进程崩溃/重载后可恢复当前会话的标注；覆盖层是视图与交互层。sidecar 持有锚点模板与跟踪结果，以 `annotationId` 关联。

### 3.2 Rust sidecar（单一进程）

| 模块 | 职责 |
| --- | --- |
| 全局输入钩子 | 键盘/鼠标/滚轮低级钩子；识别快捷键、临时穿透键按下/松开、鼠标侧键按住/松开（整屏缩放触发，开启时吞掉侧键）与按住期间滚轮；钩子回调只做最小工作并转发到内部通道 |
| 整屏缩放状态机 | 按住侧键触发放大、松开复位（`IDLE → ZOOM_IN → HOLD → ZOOM_OUT → IDLE`），维护倍率（默认 1.5x、范围 1.25–2.5x、会话内记忆）、按住期间滚轮步进 0.05x；驱动舞台视图变换 |
| 屏幕捕获 | ① 舞台捕获：演示屏整屏（`CreateForMonitor` + 排除自身窗口；S-1 不成立时为前台窗口 `CreateForWindow` 的 Plan B，见 6.1）；② 跟踪捕获源：前台窗口内容（不含覆盖层），用于锚点模板与匹配。会话按视图状态懒建（见 8.2） |
| 视觉跟踪 | 锚点模板提取、搜索 ROI 自适应、模板匹配、置信度与滞回、生命周期状态机（S-8 原型：96×96 模板、金字塔 ZNCC、三尺度、距离先验、`match 0.70 / acquire 0.90+margin 0.03`） |
| D3D11 合成 | 捕获纹理按缩放/平移矩阵合成到舞台窗口（DirectComposition）；绘制聚光、曲边波动高亮环、点击波纹等光标特效（高亮环/波纹接收 Electron 沙箱脚本推送的每帧参数）；**倍率 >1.0x 时在本线程绘制标注矢量**（几何/样式来自控制面 `annotation.render.sync` 快照，位置来自 `anchor.update`，见 4.2） |
| 局部放大镜 | 承载 `WC_MAGNIFIER` 原生控件窗口，跟随光标，设置源区域与变换矩阵 |
| IPC 服务端 | 命名管道监听、握手、命令处理、每帧批量事件推送、健康状态上报 |
| 能力探测与降级 | 启动时检测系统版本与 API 能力；运行时捕获失败并切换降级状态 |

sidecar **不创建业务 UI**（不显示文字面板、菜单或设置），只拥有系统级视觉窗口（舞台窗口、光标特效层、局部放大镜）；缩放态绘制标注矢量属于合成职责，不构成业务 UI，也不改变“标注对象模型只在控制面”的真相源划分。

> 关于“sidecar 叠加聚光/波纹/标注数据”的落层说明（2026-12-28 第二轮修订，见 ADR-0007 决策 1）：聚光、高亮环、点击波纹由 sidecar 在独立的光标特效层中绘制（与舞台共享 D3D11 设备与合成器）。标注矢量按视图状态分两层绘制：**倍率 1.0x（`IDLE`）时由 Electron 标注覆盖层绘制**，保留 canvas/DOM 的文字输入（IME）与交互体验；**倍率 >1.0x（`ZOOM_IN`/`HOLD`/`ZOOM_OUT`）时改由 sidecar 绘制**，与镜像内容共用同一设备、同一视图变换 `V`、同一 `Present`，避免两层不同帧驱动造成快速平移时错位、以及覆盖层被 DWM 二次缩放导致文字发虚。切换以视图状态为边界（`ZOOM_IN` 开始、`ZOOM_OUT` 回到 1.0x 之后），不在弹簧中途横跳；过渡期允许 ≤1 帧接管缝隙，但不得两层同绘同一标注。控制面在切换时下发标注对象全量快照（`annotation.render.sync`，见 9.3），热路径每帧仍只发 `view.frame` / `anchor.update`。两层的屏幕坐标与视图变换严格一致（见第 5、8 节）。

### 3.3 共享约定：临时穿透键与快捷键的归属

- 全局快捷键（`Ctrl+Alt+G/A/Z/H`）、`Esc`、临时穿透键（默认空格，标注态）、整屏缩放按住键（默认鼠标前进键 `XBUTTON2`）的按下/松开由 sidecar 的全局键盘/鼠标钩子统一识别，因为 sidecar 需要按键的“按住/松开”状态来切换穿透或缩放，且不依赖窗口焦点。
- sidecar 通过 IPC 事件把动作通知 Electron（例如“进入/退出标注态”“隐藏/显示全部标注”“整屏缩放开关切换”）；涉及标注模型的操作由 Electron 执行。
- 文字输入焦点状态由 Electron 通过 IPC 告知 sidecar（`input.textFocus.set`）；聚焦期间 sidecar 抑制所有 GuideSense 快捷键（含临时穿透键、整屏缩放按住键与 `Ctrl+Alt+*`），仅将 `Enter`/`Esc` 交给输入框处理（见 PRD FR-15）。退出文字输入/标注态时，Electron 通知 sidecar 一起通过原生方式（隐藏-再显示覆盖层或 Win32 `SetForegroundWindow` 等）把键盘焦点还给先前的前台窗口。

## 4. 窗口与 Z 序

### 4.1 窗口清单

| 窗口 | 归属 | 位置与范围 | 视觉与交互 | 显示条件 |
| --- | --- | --- | --- | --- |
| **舞台窗口**（Stage） | sidecar | 覆盖演示屏物理像素范围 | D3D11 + DirectComposition 交换链；置顶、分层、点击穿透、不激活。目标扩展样式 `WS_EX_LAYERED \| WS_EX_TRANSPARENT \| WS_EX_NOACTIVATE`（另加 `WS_EX_TOOLWINDOW` 避免出现在任务栏/Alt+Tab；DirectComposition 所需的 `WS_EX_NOREDIRECTIONBITMAP` 与上述样式的确切组合由 spike S-4 验证） | 仅整屏缩放激活且倍率 > 1.0x（视图变换非恒等）时显示；1.0x 时隐藏。**会话懒建**（ADR-0007 决策 3）：`Ctrl+Alt+Z` 能力门控通过后预建 D3D 设备与纹理池（`framePool` 8 张 + staging + `ID3D11Multithread`），进入 `ZOOM_IN` 才创建捕获会话（复用设备与池），回到 `IDLE` 释放会话 |
| **光标特效层**（FX，sidecar 内部窗口） | sidecar | 覆盖演示屏 | 置顶、点击穿透、不激活的透明合成窗口；绘制聚光遮罩、曲边波动高亮环、点击波纹（高亮环/波纹支持 Electron 沙箱脚本每帧推送参数）；与舞台共享 D3D11 设备 | 总开关开启且任一特效开启时显示（默认仅高亮环开启）；否则隐藏 |
| **标注覆盖层**（Overlay） | Electron 渲染进程 | 覆盖演示屏 | `BrowserWindow`：transparent、frame: false、alwaysOnTop、skipTaskbar、无阴影；默认 `setIgnoreMouseEvents(true, { forward: true })`（点击穿透）；标注态切换为可交互；文字输入时临时获得焦点以支持 IME，退出时原生方式把焦点还给先前前台窗口 | 总开关开启时存在；标注态或存在标注时可见内容。**倍率 >1.0x 时本层不绘制标注矢量**（改由 sidecar 绘制，见 4.2 与 ADR-0007 决策 1），仅保留交互命中与文字输入 |
| **局部放大镜**（Magnifier） | sidecar | 以光标为中心的圆角矩形（默认 280×210 逻辑像素） | `WC_MAGNIFIER` 原生控件窗口（`WS_POPUP` + `WS_EX_TRANSPARENT \| WS_EX_NOACTIVATE \| WS_EX_TOOLWINDOW` + 置顶）；不拦截鼠标、不抢焦点 | 局部放大镜开启且总开关开启时显示（默认关） |
| **工具条**（Toolbar） | Electron 渲染进程 | 默认位于演示屏顶部居中的小尺寸浮动条，可拖动 | 置顶、无边框、深色轻量；可点击但不夺走底层应用的键盘焦点；含设置齿轮与状态/降级徽标；默认启动显示 | 通过 `Ctrl+Alt+G` 或托盘菜单显示/隐藏 |
| **设置窗口**（Settings） | Electron 渲染进程 | 普通应用窗口 | 常规带边框窗口，打开时出现在任务栏；不置顶 | 用户打开设置时显示 |

### 4.2 Z 序（自底向上）

```text
真实桌面（会议软件、文档、浏览器、PPT、IDE 等）
  └─ 舞台窗口（仅整屏缩放 > 1.0x 时显示）
      └─ 光标特效层（聚光 / 高亮环 / 点击波纹）
          └─ 标注覆盖层（Electron 透明置顶窗口）
              └─ 局部放大镜（WC_MAGNIFIER）
                  └─ 工具条（置顶浮动）
系统光标（操作系统绘制，始终位于最上层；不额外绘制镜像光标）
设置窗口为普通（非置顶）窗口，不参与上述置顶带
```

- 置顶带内各窗口的相对顺序由 sidecar 与 Electron 主进程在创建/显示时通过 `SetWindowPos(HWND_TOPMOST)` 显式维护（例如舞台显示时置于置顶带底部、工具条置于顶部）。
- 系统光标由 OS 绘制在所有窗口之上；sidecar 不绘制第二个光标（舞台捕获关闭光标捕获 `IsCursorCaptureEnabled = false`），因此不存在“双光标”。
- 标注覆盖层位于舞台窗口之上，但**标注矢量的绘制者随视图状态切换**（ADR-0007 决策 1）：倍率 1.0x 时由覆盖层按 `V` 绘制；倍率 >1.0x 时改由 sidecar 在舞台合成线程内与镜像内容同一设备、同一 `V`、同一 `Present` 绘制，覆盖层此期间不画标注（避免快速平移时两层帧驱动错位、以及覆盖层被 DWM 二次缩放导致文字发虚）。切换以视图状态为边界，过渡期允许 ≤1 帧接管缝隙，不得两层同绘同一标注。
- 局部放大镜位于标注覆盖层之上、工具条之下；放大镜显示的是屏幕源区域，其是否包含 GuideSense 自身窗口以及放大镜内光标的显示方式由 spike S-5 验证。

### 4.3 自捕获与递归的避免

- 舞台捕获必须排除 GuideSense 的全部顶层窗口（舞台、光标特效层、标注覆盖层、局部放大镜、工具条、设置窗口），否则会出现“镜中镜”递归与性能雪崩。
- 在 Windows 11 24H2（build 26100.8038+）/ Windows 11 26H1 上，计划使用 `Windows.Graphics.Capture` 的 `IDisplayGraphicsCaptureSession.SetWindowExclusionList`（`IGraphicsCaptureSession7`）排除自身窗口。Electron 拥有的窗口句柄由 Electron 经 IPC 提供（`getNativeWindowHandle`），具体传递与排除方式由 spike S-1 验证；实现可先按能力探测门控写好，端到端实测在满足 build 的环境补做。
- 在排除列表能力不可用或经验证不生效的版本上，**不启用舞台捕获**，直接进入降级路径；当前实测机 build 26100.6725 属于此列（QI 返回 `E_NOINTERFACE`）。
- **屏幕捕获可见性策略（已确定）**：标注覆盖层与局部放大镜**默认不设置** `WDA_EXCLUDEFROMCAPTURE`，确保会议软件共享整屏时观众能看到全部效果；`WC_MAGNIFIER` 用 `MagSetWindowFilterList(MW_FILTERMODE_EXCLUDE)` 排除自身防反馈。辅助窗口（工具条、设置窗口）默认设置 `WDA_EXCLUDEFROMCAPTURE` 从共享画面隐藏；S-2 验证会议软件兼容性，若异常则回退为自动隐藏或移至非演示屏。设置中可保留隐藏辅助窗口的开关。
- 跟踪捕获源固定使用前台窗口内容捕获（非整屏，天然不包含置顶覆盖层）；S-8 验证精度/性能与遮挡语义，不再以整屏捕获作为跟踪主路径。

## 5. 坐标与 DPI 模型

### 5.1 坐标空间

| 空间 | 单位与原点 | 使用者 | 说明 |
| --- | --- | --- | --- |
| 虚拟桌面物理像素 | 物理像素；原点为虚拟桌面左上角（多显示器时左/上方向的副屏坐标为负） | sidecar（权威坐标） | 钩子、光标位置、窗口矩形、捕获区域、视图变换全部在此空间或可无损换算 |
| 显示器局部物理像素 | 物理像素；原点为该显示器左上角 | 捕获与呈现 | 由虚拟桌面坐标减去显示器 `rcMonitor` 原点得到 |
| 逻辑像素（DIP） | 1/96 英寸；`逻辑 = 物理 × 96 / DPI` | 配置、默认参数、UI 设计 | 如 96×96 模板、24px 边距、线宽档位、放大镜尺寸、圆角半径 |
| 内容局部坐标 | 逻辑像素；原点为锚点中心 | 标注几何、锚点模板 | 标注相对锚点定义（`(dx, dy)`），因此随锚点一起移动 |
| 视图空间 | 物理像素；舞台/覆盖层输出 | 舞台窗口、标注覆盖层 | 视图变换 `V` 的输出空间 |

### 5.2 DPI 与换算

- sidecar 与 Electron 均按 Per-Monitor DPI Aware V2 运行（sidecar：`SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2)`；Electron 默认逐显示器 DPI 感知）。
- 换算规则：
  - `物理 = 逻辑 × (dpi / 96)`；`逻辑 = 物理 × 96 / dpi`。
  - 每个显示器有独立的 `dpi`（`GetDpiForMonitor`）与缩放比例 `scaleFactor = dpi / 96`。
- 边界约定：
  - **热路径内部只使用物理像素**；sidecar 不信任来自 Electron 的逻辑坐标。
  - Electron 通过 `screen` API 得到 DIP 坐标，在发往 sidecar 前换算为物理像素并附带 `displayId` 与 `scaleFactor`；sidecar 回传事件时同时携带物理像素坐标与换算后的 DIP 坐标，避免两端各自猜测 DPI。
  - 配置中的逻辑尺寸在运行期按目标显示器 DPI 换算为物理像素（例如锚点模板 96×96 逻辑像素在 150% 缩放下对应 144×144 物理像素；模板存储时归一化到逻辑尺度）。
- 多显示器：只有一台**演示屏**有效（默认主屏）。所有效果窗口覆盖演示屏矩形；演示屏以外区域不产生舞台、特效、标注或放大镜。光标离开演示屏时整屏缩放退出（回到 1.0x），回到演示屏且仍按住侧键时恢复（见 PRD FR-16）。

### 5.3 视图变换

整屏缩放使用统一视图变换 `V`（物理像素 → 物理像素）：

- 表示：`p' = c + s · (p − c) + t_drift`。其中 `c` 为光标在演示屏上的物理坐标（锚定中心），`s ≥ 1.0` 为当前倍率，`s`、平移由弹簧/阻尼平滑器驱动；当使用平滑后的相机中心 `c_s` 时，以 `c` 为不动点做锚定修正，保证**光标下的内容点在视图中映射回光标所在位置**（光标锚定不变量）。
- 平移范围被约束，使缩放后的捕获纹理始终覆盖整个舞台视口（无黑边）。
- sidecar 每帧生成 `(frameSeq, scale, tx, ty, cursorX, cursorY, displayId, timestampMs)` 并推送：
  - 舞台窗口直接用 `V` 合成捕获纹理；
  - 光标特效层用光标屏幕坐标绘制（光标本身不动，特效始终对齐屏幕光标）；
  - 标注覆盖层把锚点屏幕坐标经 `V` 映射到视图空间后绘制：`screenView = V(anchorScreen)`。
- 1.0x（恒等变换）时不显示舞台窗口，`V` 退化为恒等映射。

## 6. 捕获与跟踪流程

### 6.1 两种捕获角色

| 角色 | 来源 | 用途 | 关键约束 |
| --- | --- | --- | --- |
| **舞台捕获** | 演示屏整屏：`Windows.Graphics.Capture` 显示器捕获（`CreateForMonitor`）。**Plan B**（spike S-1 判定显示器级排除列表不成立时）：改为演示屏前台窗口的 `CreateForWindow` 捕获（见 ADR-0007 决策 2） | 整屏缩放的镜像纹理 | 排除 GuideSense 自身全部窗口；关闭光标捕获；只处理一台演示屏；帧进入 D3D11 纹理后直接合成，不经过 CPU 回读。Plan B 下无需排除列表（不捕获整屏），放大只覆盖前台应用窗口（不承诺放大桌面/资源管理器/多窗口同屏），且舞台帧与跟踪帧共用同一会话与 `framePool`；`IDLE` 时不建会话 |
| **跟踪捕获** | 已确定主路径：`Windows.Graphics.Capture` 前台窗口内容捕获（`CreateForWindow`） | 锚点模板提取与逐帧匹配 | 不包含 GuideSense 置顶覆盖层，避免模板/匹配被自身像素污染；覆盖浏览器/PDF/PPT/IDE 等前台应用窗口；桌面图标区/多窗口同屏的非前台窗口不跟踪；窗口移动时需处理窗口坐标系到屏幕坐标系的换算；窗口最小化/不可见时视为失配 |

**S-8 验证范围（捕获源已定）**：捕获源固定为“前台窗口内容捕获”，不再与“全屏捕获 + 遮罩/排除”做路线对比；S-8 用于验证模板算法、ROI、精度、性能与锚点数量上限，并确认窗口被遮挡/移动/切换标签页等 UI 语义（窗口被其他窗口遮挡时 WGC 窗口捕获仍可能返回该窗口内容）。

**Plan B 与 spike 复用（ADR-0007 决策 2、4）**：`spikes/stage0/plan-b-per-window-zoom/` 的 per-window 方案（含单窗口放大、DPI 对齐、Z 序）迁入 `native/crates/gs-win/` 作为舞台源的第二实现，产品代码不依赖 `spikes/` 目录；spike 的 `lens-demo`/`track-probe`/`overlay-window`/`zoom-math`/`ipc-bench` 同样以“迁移改造”方式进入 `gs-win` / `gs-protocol` 对应模块。

### 6.2 锚点创建

1. 用户在标注态完成一次创建操作（或点击放置文字标签），Electron 主进程生成 `annotationId`，并把创建点（演示屏物理像素）与标注几何（相对锚点中心的内容局部逻辑坐标）写入对象模型，发送 `annotation.addAnchor`。
2. sidecar 在最近的跟踪捕获帧上，以创建点对应的内容位置为中心截取约 96×96 逻辑像素的模板（按显示器 DPI 换算为物理像素，存储时归一化），记录创建时的内容坐标系、显示器与 DPI。
3. sidecar 建立锚点状态机（初始 `TRACKED` 或等待首帧匹配），回执 `anchor.created`；此后逐帧推送 `anchor.update`。

### 6.3 逐帧跟踪流水线

```text
新跟踪帧（事件驱动，跟踪捕获源）
  → ① 预测：按上一帧匹配位移 / 滚动速度估计锚点预测位置
  → ② 生成搜索 ROI：基线 ROI + 根据运动幅度自适应扩展/收缩
  → ③ 模板匹配：由粗到细（降采样灰度 + 归一化互相关类方法，具体算法由 spike 定标），得到候选位置与置信度
  → ④ 置信度判定与滞回：更新匹配成功/失败计时（失败 ≥300ms 才触发淡出；恢复需连续成功 ≥300ms）
  → ⑤ 可见性判定：把匹配位置投影为屏幕坐标，与视口内缩 24 逻辑像素的边界比较，判断是否滚出视口
  → ⑥ 输出：合并为每帧批量的 anchor.update（位置、置信度、可见性、不透明度、状态）
```

补充说明：

- 跟踪频率与捕获帧率解耦：只处理新帧；无锚点时完全不启动匹配；标注“隐藏全部”或锚点处于保持态（隐藏/撤销暂存）时跳过匹配以节省资源。
- 窗口切换/标签页切换：前台窗口变化后原模板失配，按生命周期规则进入隐藏保留状态；新内容出现时用同一模板在捕获帧中重新搜索（宽限期机制避免闪烁）。
- 整屏缩放激活时：跟踪仍在原始屏幕/窗口坐标系中完成；标注覆盖层通过 `V` 把锚点屏幕坐标映射到视图空间，因此标注与放大后的镜像内容保持同步，无需在缩放纹理上重新匹配。

## 7. 锚点数据模型与生命周期状态机

### 7.1 数据模型（sidecar 侧）

```text
AnchorRecord {
  anchorId: u64                  // sidecar 分配
  annotationId: string           // Electron 对象模型中的标注 ID
  template: ImagePatch           // ≈96×96 逻辑像素，灰度/降采样金字塔，仅存内存
  templateOrigin: Point          // 创建时模板中心的屏幕物理坐标（用于坐标换算）
  displayId: string              // 创建时所在显示器
  scaleFactor: f32               // 创建时显示器 DPI 缩放
  state: AnchorState             // 见 7.2
  lastMatch: { x, y, confidence, frameSeq, timestampMs } | null
  velocity: { vx, vy }           // 最近位移估计，用于预测与 ROI 自适应
  timers: { failSince, okSince, fadeStart }
  retainForRedo: bool            // 撤销暂存：保留模板但不参与跟踪
}
```

Electron 侧的标注对象只保存 `anchorId` 与相对锚点中心的几何/样式/文本；锚点位置、可见性、不透明度由 sidecar 的 `anchor.update` 更新。

### 7.2 生命周期状态机

```mermaid
stateDiagram-v2
  [*] --> TRACKED: 锚点创建并匹配成功
  TRACKED --> FADING_OUT: 连续失配 ≥300ms 或 投影出视口（内缩 24px）
  FADING_OUT --> HIDDEN_UNMATCHED: 淡出完成且仍失配（隐藏保留）
  FADING_OUT --> HIDDEN_OUT_OF_VIEW: 淡出完成且仍在视口外（隐藏保留）
  HIDDEN_UNMATCHED --> RECOVERING: 重新匹配成功
  HIDDEN_OUT_OF_VIEW --> RECOVERING: 回到视口内且匹配成功
  RECOVERING --> TRACKED: 连续成功 ≥300ms（淡入）
  RECOVERING --> FADING_OUT: 宽限期内再次失配或出视口
  TRACKED --> REMOVED: 清空 / 会话结束
  HIDDEN_UNMATCHED --> REMOVED: 清空 / 会话结束
  HIDDEN_OUT_OF_VIEW --> REMOVED: 清空 / 会话结束
  RECOVERING --> REMOVED: 清空 / 会话结束
  REMOVED --> [*]
```

状态说明：

| 状态 | 可见性 | 含义 |
| --- | --- | --- |
| `TRACKED` | 可见（不透明度 1） | 匹配成功且锚点在视口内，随内容移动 |
| `FADING_OUT` | 淡出中（150–250ms） | 失配持续 300ms 或投影出视口（边距 24px），正在淡出 |
| `HIDDEN_UNMATCHED` | 隐藏，保留 | 失配/切换标签页或窗口等，模板保留，继续以较低频率搜索重匹配 |
| `HIDDEN_OUT_OF_VIEW` | 隐藏，保留 | 内容滚出视口，保留位置预测；回到视口内并匹配成功后恢复 |
| `RECOVERING` | 淡入中（宽限期 300ms） | 重新匹配成功或回到视口，连续稳定 300ms 后回到 `TRACKED` |
| `REMOVED` | — | 清空或展示会话结束时释放模板；另设“撤销暂存”标志支持重做，不参与跟踪 |

五条规则与状态机的对应（第 5 条为 2026-12-28 第二轮对齐新增，`ADR-0007` 决策 1）：

1. 规则 1（随内容滚动、窗口移动、轻微缩放同步移动）→ `TRACKED` 下的逐帧匹配更新位置，整屏缩放经视图变换 `V` 同步。
2. 规则 2（切换标签页/窗口/文档时隐藏保留，切回恢复）→ 失配进入 `FADING_OUT` → `HIDDEN_UNMATCHED`；切回后 `RECOVERING` → `TRACKED`。
3. 规则 3（滚出视口或匹配失败淡出，返回/重匹配恢复）→ `HIDDEN_OUT_OF_VIEW` / `HIDDEN_UNMATCHED` 及恢复路径。
4. 规则 4（只有撤销/清空才删除；会话结束清空；不跨重启保存）→ `REMOVED` 的触发条件；撤销为暂存（保留模板支持重做），重做栈清空后释放；进程退出即全部释放。
5. 规则 5（放大态仍跟随，绘制者随倍率切换）→ 锚点状态机**不因倍率改变**：`>1.0x` 时同一批标注几何经 `V` 投影后由 sidecar 舞台绘制，`1.0x` 时由 overlay 绘制；绘制权由视图状态机驱动（见第 8.3 节），与锚点状态正交，因此淡出/隐藏等状态在两侧渲染路径下表现一致。

所有时间参数（150–250ms 淡出、24px 边距、300ms 失配、300ms 宽限期）为初版默认值，可调。

### 7.3 遮挡与前台归属门控（2026-12-28 决策，见 ADR-0006）

S-8 实测：当自家覆盖层/工具条像素压住锚点时，失配计时照常推进，标注淡出并在约 312ms 后恢复。MVP 采用**前台归属门控**消除这一误隐，而不是放宽超时或枚举弹层白名单。

- **判定**：sidecar 在逐帧匹配前取 `GetForegroundWindow()` → `GetWindowThreadProcessId()`，与锚点宿主（演示）窗口的 PID 比较。
- **门控**：仅当演示窗口处于前台时才推进失配计时（`failSince`）。前台被自家 GuideSense 窗口（工具条、设置、标注覆盖层、整屏舞台、放大镜）或输入法候选窗、系统通知等临时取走时，**停止推进计时**，锚点保持 `TRACKED` 与最后匹配位置、不透明度不变。
- **去抖**：连续 2 次采样一致才切换门控状态，避免前台快速抖动造成计时忽走忽停。
- **保守分支**：无法判定归属（锁屏、会话切换、全屏独占应用、取前台失败）一律按“不在前台”处理，即停计时并保持现状。
- **明确接受的已知限制**：无法区分“被第三方窗口遮挡”与“目标内容消失”，第三方遮挡仍按失配 → `FADING_OUT` → `HIDDEN_UNMATCHED` 处理；不维护弹层类型白名单。
- **测试**：门控以可注入的 foreground-PID 提供者实现，单元测试用假 PID 复现“自家 UI 遮挡不淡出 / 第三方遮挡按规则淡出”两条路径。
- 归属判定为进程内两次 Win32 调用，不新增 IPC 消息、不影响热路径预算。

## 8. 缩放模式与状态机

### 8.1 局部放大镜（Windows 10/11 全版本；MVP 支持面为 Windows 11）

- sidecar 启动时调用 `MagInitialize`；在需要显示时创建 `WC_MAGNIFIER` 控件窗口（置顶、`WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`、`WS_POPUP`），退出时调用 `MagUninitialize`。**产品默认不设置** `WDA_EXCLUDEFROMCAPTURE`，保证会议共享整屏能看到放大镜；防反馈通过 `WC_MAGNIFIER` 自带的 `MagSetWindowFilterList(MW_FILTERMODE_EXCLUDE)` 排除放大镜自身、以及跟踪采用前台窗口捕获实现。（`spikes/stage0` 原型为对照测试曾默认加 WDA，需按此产品策略调整。）
- **默认光标居中**：宿主窗口以光标为中心放置（左上角 = 光标 − 窗口尺寸/2）；**默认外观为圆角矩形，约 280×210 逻辑像素**（设置可调尺寸）；放大源矩形大小 = 放大镜窗口大小 / 倍率（默认 1.75x，可调 1.25x–2.5x；phase 0 原型 2x、220×160），同样以光标为中心，通过 `MagSetWindowSource` 每帧更新，并用 `MagSetWindowTransform` 设置倍率。观众视线落在光标上时即看到放大内容。
- **边缘夹取与源偏移**：靠近屏幕边缘时宿主窗口夹取到光标所在显示器的工作区 `rcWork`（光标在任务栏等非工作区时改用显示器范围 `rcMonitor`），保证窗口不越出屏幕。此时调整源矩形，使光标下的内容仍映射到光标在窗口中的实际位置：`source.left = cursor.x − round((cursor.x − window.x) / zoom_x)`（纵向同理，`zoom_x = host_w / src_w`），源矩形随窗口平移并限制在显示器范围内，避免黑边或源错位。
- **偏移模式（可选，非默认）**：设置可切换为旧式右下方偏移（如 +24,+24；越界翻转/钳制），源矩形仍以光标为中心；仅作对照/特殊遮挡场景使用。
- **镜内光标与双光标**：居中模式默认给 `WC_MAGNIFIER` 子窗口加 `MS_SHOWMAGNIFIEDCURSOR` 显示放大后的光标，并隐藏未放大的系统光标以避免重叠；偏移模式默认保留系统光标（`MagShowSystemCursor(TRUE)`）。spike S-5/人工验证需确认实际观感与无双影；退出前恢复系统光标显示并 `MagUninitialize`。
- 默认圆角矩形的圆角半径与边缘绘制方式（窗口区域/边框层）由实现阶段确定（S-6 放大镜原型已跑通居中/夹取/源映射与放大光标，形状参数待产品实现时落地）。
- 放大镜与整屏缩放可以同时开启；放大镜显示的内容是否为镜像画面或是否包含自身窗口，由 spike S-5 记录并据此定义交互优先级。
- 整屏缩放不可用时，局部放大镜是保底缩放能力。

### 8.2 整屏镜像舞台缩放（Windows 11 24H2 build 26100.8038+ / Windows 11 26H1）

实时整屏缩放必须走镜像合成回路：

1. **捕获**：在 Windows 11 24H2（build 26100.8038+）/ Windows 11 26H1 上，用 `Windows.Graphics.Capture` 捕获演示屏画面（`CreateForMonitor`），并通过 `IDisplayGraphicsCaptureSession.SetWindowExclusionList`（`IGraphicsCaptureSession7`）排除 GuideSense 自身窗口，避免自捕获/递归。**Plan B**（S-1 判定显示器级排除不成立）：舞台源改为演示屏前台窗口的 `CreateForWindow` 捕获，天然不含自身置顶层，无需排除列表（见 ADR-0007 决策 2）。
2. **状态机（按住放大 / 松开复位，已取代自动跟随）**：默认触发键为鼠标前进键 `XBUTTON2`（可改为后退键或其他键）；整屏缩放功能开启时，sidecar 全局低级鼠标钩子吞掉该键不传应用。按住时平滑放大到当前目标倍率（默认 1.5x，设置可改，范围 1.25–2.5x），光标锚定画面中心、移动光标时画面跟随平移；松开后平滑回 1.0x 并隐藏舞台。`Ctrl+Alt+Z` 为整屏缩放功能开关（默认关）。点击聚类、停留、双击等自动缩放启发式不进入 MVP。
3. **合成与呈现**：sidecar 用 D3D11 将捕获纹理按缩放/平移矩阵合成铺到置顶、分层、点击穿透窗口（目标样式 `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE` + DirectComposition），并叠加聚光、波纹等光标特效；**倍率 >1.0x 时标注矢量也在本线程内与镜像同一 `V`、同一 `Present` 绘制**（数据来自控制面在切换时下发的全量快照，见 4.2 与 ADR-0007 决策 1）；光标锚定摄像机的缩放中心跟随鼠标，避免双光标；1.0x 时隐藏舞台窗口，零额外开销。附加延迟目标 ≤2 帧。缩放/平移按物理像素对齐并采用高质量重采样（双三次/锐化抗锯齿），避免文字发虚/闪烁/台阶感。
4. **降级**：Windows 10 与 Windows 11 24H2 以下系统不启用整屏镜像缩放（MVP 支持面本就不含 Windows 10，见第 1 节原则 7），自动降级为 `WC_MAGNIFIER` 局部放大镜 + 聚光/标注，并提示原因；Windows 11 上若 S-1 判定显示器级排除列表不成立，则**先切 Plan B 单窗口舞台**，Plan B 也不行才落到本条降级。

渲染细节：

- D3D11 设备由 sidecar 独占管理；捕获帧（`Direct3D11CaptureFramePool` 提供的 D3D 纹理）直接作为着色器输入，按视图变换采样到舞台交换链（DirectComposition visual 内容），不经过 CPU 回读。
- 捕获与合成使用同一块 GPU 设备或通过共享纹理互通（具体跨设备/跨适配器策略在实现阶段确定）。
- 舞台窗口只负责镜像画面；聚光、光标高亮环、点击波纹由光标特效层绘制（与舞台共享合成器），在 1.0x 时也能独立工作。
- **会话生命周期（2026-12-28 决策，见 ADR-0007 决策 3）**：1.0x（`IDLE`）时舞台窗口隐藏、停止合成与呈现，并**释放捕获会话**；但 D3D11 设备、舞台窗口与纹理池（`framePool` 8 张 + staging）在整屏缩放功能开启（能力门控通过）后常驻。进入 `ZOOM_IN` 才创建会话并复用设备与池，省去首次分配与管线预热；`ZOOM_OUT` 回到 1.0x 后释放会话。**验收门槛**：按下侧键到舞台首帧 ≤150ms、稳态呈现延迟 ≤3 帧；若 S-3 实测常驻会话更优，可在 `IDLE` 保留会话但必须按 S-1 的功耗证据（帧率回落程度）设置自动释放计时器，不得无限期挂整屏会话。

缩放状态机（按住侧键推镜）：

```mermaid
stateDiagram-v2
  [*] --> IDLE
  IDLE --> ZOOM_IN: 整屏缩放功能开启 && 按住侧键（默认 XBUTTON2）&& 光标在演示屏内
  ZOOM_IN --> HOLD: 倍率平滑到达目标（默认 1.5x）
  HOLD --> ZOOM_OUT: 松开侧键 / 光标离开演示屏 / 关闭整屏缩放
  ZOOM_IN --> ZOOM_OUT: 未到达目标即松开 / 关闭整屏缩放
  ZOOM_OUT --> IDLE: 倍率回落至 1.0x，隐藏舞台窗口
  HOLD --> HOLD: 移动光标（画面跟随平移，光标锚定）；滚轮调倍率（±0.05x/格）
```

| 状态 | 倍率/舞台 | 说明 |
| --- | --- | --- |
| `IDLE` | 1.0x，舞台隐藏 | 空闲态，零合成/呈现开销；捕获会话已释放，标注由 Electron 覆盖层绘制 |
| `ZOOM_IN` | 上升中，舞台显示 | 按住侧键：创建捕获会话（复用常驻设备与纹理池），临界阻尼弹簧从 1.0x 平滑升到目标倍率（默认 1.5x），光标锚定；进入本态时接管标注绘制 |
| `HOLD` | 目标/实时倍率（1.25–2.5x），舞台显示 | 保持放大；移动光标则相机跟随平移（光标下内容保持在光标下，边缘夹取）；按住期间普通滚轮每格 ±0.05x 调实时倍率（吞掉不滚页面）；倍率在当前展示会话内记住 |
| `ZOOM_OUT` | 回落中，舞台显示 | 松开侧键/离开演示屏/关闭功能：平滑回到 1.0x，到达后进入 `IDLE` 隐藏舞台 |

- **触发与按键**：默认按住键为鼠标前进键 `XBUTTON2`（设置可改为后退键或其他键，与临时穿透键冲突时提示）；整屏缩放功能开启时全局吞掉该键，不传给底层应用；整屏缩放功能关闭（默认）时侧键照常传给应用。`Ctrl+Alt+Z` 切换整屏缩放功能开关；`Ctrl+Alt+Z` 不再承担暂停/恢复自动缩放语义。
- **滚轮**：按住期间普通滚轮调节实时倍率（每格 0.05x，范围 1.25–2.5x），不滚动底层页面；未按住时普通滚轮照常交给应用；`Ctrl+滚轮` 不占用。按住期间调出的倍率在当前展示会话内记住，应用重启后回到设置默认值 1.5x。
- **平滑与锚定**：沿用 spike S-6 标定的闭式二阶弹簧（推荐 `f=10Hz`、临界阻尼 `ζ=1.0`：1.0→1.5x 约 117ms 稳定、无过冲）；以光标为锚点的不变量 `cam_target = anchor − (cursor − viewport_center) / zoom`，并把相机中心夹取在内容范围内（不越界、无黑边）；边缘夹取时光标下内容仍映射到光标实际位置，移回后 1 帧内重锁。
- **画质**：舞台输出按物理像素对齐；捕获纹理重采样采用高质量滤器（双三次/锐化抗锯齿），使 1.25–2.5x 文字边缘清晰、无锯齿/闪烁/台阶感。
- **无自动模式**：MVP 不实现点击/停留/双击等自动跟随启发式、无自动空闲回落；倍率只由“按住/松开 + 按住期间滚轮”控制。

**M1.5 实现修正记录（2026-12-29，OCR 修复批次）**：

- **舞台几何契约**：Plan B 下 WGC 帧 = 被捕获**窗口矩形**（物理像素，原点 = `GetWindowRect` 左上），**不是整块显示器画面**；uv 重映射按 `frame_source_rect(光标, 倍率, 帧宽高, 窗口原点)` 计算（gs-win/view.rs），帧尺寸/原点经 `StageRuntime::frame_geom` 原子槽从 try_start 注入。历史实现按全屏换算，画面整体偏移一个窗口原点向量。
- **线程生命周期**：舞台线程以**世代闸门**约束（`StageRuntime::gen`，旧代线程见代不匹配即自止；done 用每代私有 channel，禁共享 Sender 覆盖），快速 enable/disable 边沿无竞态；幂等 off 也复位 `StageStatus` 残留。
- **跨 crate 边界**：gs-sidecar 不依赖 windows crate；舞台/捕获入口收 `usize` 原始 HWND（`CaptureItem::create_for_raw_hwnd`/`probe_raw`），`HWND` 布局语义只存在于 gs-win。
- **朝向核验**（防 y-flip 复发）：`stage_smoke`（release `#[ignore]`）绘二色纹理（帧顶红/帧底绿）identity-uv 上屏，CopyResource→STAGING 读回 backbuffer 断言帧顶采样红——**实测无 flip**（2026-12-29 通过）；合成语义为「帧顶→屏顶」。

### 8.3 光标特效

- **默认开启状态（MVP）**：只有**光标高亮环**默认开启；聚光（其余区域压暗）与点击波纹默认关闭，可在设置/工具条单独开启。三者均由 sidecar 光标特效层以 60fps 目标渲染，与舞台共享同一套坐标与光标位置来源；输入事件（点击）到波纹可见的延迟目标 ≤50ms（见第 13 节）。
- **默认高亮环“曲边波动环”**：环不是正圆，而是平滑波动的曲边环；默认内径约 40 逻辑像素、环厚约 2 逻辑像素、边缘波动幅度约 ±2px、频率约 0.3Hz（克制，约 3 秒一次呼吸）。要求细粒度抗锯齿/高质量曲线渲染，无锯齿感；尺寸、波动幅度/频率/平滑度、颜色、线宽均可调。
- **用户代码自定义（高亮环 + 点击波纹）**：设置窗口代码框允许用户粘贴 JavaScript 函数；脚本在 Electron 沙箱化渲染环境执行（无 Node/文件访问、超时保护），每帧返回控制点/参数（高亮环：环控制点与颜色/宽度；波纹：半径/透明度/线宽等），经 IPC 推送给 sidecar 的光标特效层由 D3D11 绘制。脚本运行出错时自动回退内置默认样式，并在工具条/设置中提示错误原因。点击波纹保持内置默认样式并开放代码自定义；聚光在 MVP 只提供内置样式与参数（不开放代码）。
- 光标位置来自钩子事件与逐帧查询（`GetCursorPos`，物理像素），与舞台/标注共享同一坐标模型。

## 9. IPC 协议概览

### 9.1 传输与安全

- **传输**：Windows 本机命名管道（如 `\\.\pipe\guidesense-<user>-<nonce>`），双工字节流；由 Electron 主进程启动 sidecar 子进程并建立连接。
- **访问控制**：管道 ACL 仅允许当前用户；握手携带每次启动随机生成的会话令牌，sidecar 校验后才接受命令，防止本机其他进程连接。
- **目标延迟**：一次请求-响应往返 ≤5ms（spike S-7 微基准验证）。

### 9.2 帧格式与编码

- 帧头 14 字节、big-endian 定稿（spike S-7 实测 2026-12-28，非示意）：`magic(2) | version(1) | type(1) | flags(2) | seq(4) | payloadLen(4)`，后接负载。单一真相源 `native/crates/gs-protocol/src/consts.rs`：`MAGIC = *b"GS"`、`PROTOCOL_VERSION: u8 = 1`、`HEADER_SIZE: usize = 14`、`FLAG_LATEST_ONLY = 1 << 0`（同 `seq` 只保留最新）、`FLAG_REPLY = 1 << 1`（`replyTo` 有效）、`MAX_PAYLOAD = 8 * 1024 * 1024`（超限 `ProtocolError::PayloadTooLarge`）、`PIPE_BUF_SIZE = 131_072`。
- 控制类消息（握手、命令、状态、错误）：UTF-8 JSON，便于调试与演进。
- 热路径高频消息（每帧视图变换、锚点更新）：定长二进制记录，按帧合批、可丢弃旧帧（仅保留最新）；命令类消息可靠送达并带关联 `id` 回执。

#### 9.2.0 传输层 I/O 模型（2026-12-28 实测约束）

- **握手在帧头之前**：`gs-protocol::handshake` 先走 18 字节请求（`HANDSHAKE_MAGIC = *b"GSIP"` + `HANDSHAKE_VERSION: u16 = 1` + instance cookie）与 11 字节 ACK（`HANDSHAKE_ACK_SIZE`，携带 `HandshakeStatus` + instance cookie），之后才开始 §9.2 的帧流。握手失败按 §9.4 视为致命。
- **同一命名管道实例上，挂起的同步 `ReadFile` 会把并发同步 `WriteFile` 卡死**（实测复现 `native/crates/gs-win/src/pipe.rs` 的 `pipe::tests::concurrent_read_write_same_pipe`：写线程既不返回 Ok 也不返回 Err，卡在 `WriteFile` 内；`DuplicateHandle` 出来的第二个句柄同样无效，阻塞粒度是管道实例而非句柄）。这正是心跳 `health` 帧发不出去、控制面误判 sidecar 死亡的根因。
- 因此 I/O 模型定为：**句柄以 `FILE_FLAG_OVERLAPPED` 创建**（`CreateNamedPipeW` / `CreateFileW`），读写走 overlapped + 每操作独立 `OVERLAPPED`/event，配 `GetOverlappedResult`、`CancelIoEx`；**单 IO 线程泵**串行化写出——心跳与 driver 帧经 mpsc 进泵，一个 write pending 时不再发起第二个，心跳不再自开线程直写句柄。spike 阶段0 即用此模型，本仓库照搬其实践。
- **泵唤醒与排空契约（2026-12-29 P0 修复后为强制约束）**：`wake` 事件必须 **manual-reset**；泵主循环每轮 **先 `ResetEvent(wake)`、后排空写队列**（`while !wpending` 循环 pop→`WriteFile`，仅 IO_PENDING 或队列空时出环），出口不变式 = 「有在途写，或队列已空」——故 INFINITE 等待下队列不存在休眠条目。auto-reset 会把连续多次 `SetEvent` 折叠成一次唤醒，叠加每轮单条投递即停 = 滞留无上限（真机实锤：215 shard 只出约 128KiB 缓冲量后泵「存活但不推进」；「一次事件恰好多投一条」为折叠铁证）。**shutdown 语义**：`Pump::shutdown()` 后已入队/在途字节**有界时间内送达再断**（实测 8×4096B 全达、`shutdown_ms≈1`）——消费方不得仅凭 EOF 判定对端退出时机。回归钉常驻：`gs-win` `pipe::tests::pump_burst_small_frames_all_delivered`、`gs-sidecar` `tests/pump_stress.rs` 之 `repro_pump_push_stall` 全周期形态。
- **当前实施状态（2026-12-29 更新）**：泵已落地——`native/crates/gs-win/src/pipe.rs` 服务端实例以 `FILE_FLAG_OVERLAPPED` 创建，`Pump`（`issue_read`/`finish_io`/`wait_any` 单 IO 线程）经 `RingReader`（impl Read）/`PumpWriter`（impl Write，只入队）对外，`gs-sidecar::serve_conn` 的心跳、driver 帧与回包全部走泵，无任何旁路线程直写句柄。两条刻意挂起的用例已解除 `#[ignore]` 转绿（`concurrent_read_write_same_pipe` 改写为泵形态断言；`pipe_full_lifecycle` 补「≥2 个 `seq>0` 且无 `reply_to` 的周期 health 帧」「shutdown ack」「render_sync 计数」断言），另增 `accept_survives_reject_and_serves_next` 锁死拒绝-重建路径。TS 侧 12-28 记录的 3 failed 实为另一根因：`src/main/src/sidecar/client.ts` 声明 `ack` 事件但从未 emit（supervisor 同被卡）；修复后 `GS_RUN_INTEGRATION=1 pnpm test` 45/45 全绿（详见 `docs/PROGRESS.md` 2026-12-29 收口节）。

#### 9.2.1 协议单一真相源（2026-12-28 决策，见 ADR-0006）

- 消息、枚举、错误码、能力集合的**定义权在 Rust**：`native/crates/gs-protocol` 用 `ts-rs`（`#[derive(TS)]`）导出 TypeScript 类型到 `src/shared/src/protocol/generated/`（shared 包的源码根是 `src/shared/src/`），生成物入库。
- 生成：`cargo run -p gs-protocol --bin gen-ts`；陈旧检查：`scripts/check-protocol.ts` 重新生成并 diff，不一致即失败（本地脚本 + 后续 CI）。
- 控制类 JSON 消息的字段类型由生成类型约束；热路径定长二进制记录在 Rust 侧用 `#[repr(C)]` + `size_of`/`align_of` 单元测试断言布局，TS 侧 `DataView` 读取器的偏移与长度取自同一份生成常量，**禁止**在 TS 里手写第二份偏移表。
- `src/shared/` 的手写类型只 re-export 生成物并补充渲染侧视图类型，不得重复定义协议消息。

### 9.3 消息类别

| 方向 | 消息 | 说明 |
| --- | --- | --- |
| Electron → sidecar | `hello` | 握手：协议版本、应用版本、PID、会话令牌、设置快照 |
| sidecar → Electron | `hello_ack` | 版本、能力集合（`mirrorZoom` / `magnifier` / `capture` / `tracking`）、系统版本、初始降级原因 |
| Electron → sidecar | `config.update` | 设置热更新（倍率、快捷键、特效开关、演示屏等）。**payload 为全量快照**：控制面把当前生效的全部字段一次下发（含未变更项），sidecar 内部自行按字段 diff 出“需要重探测 / 重建 / 仅换参数”，避免增量同步的状态组合爆炸（ADR-0007 决策 6） |
| Electron → sidecar | `master.set` | 总开关开/关 |
| Electron → sidecar | `magnifier.set` / `fx.set` | 局部放大镜开关与倍率/尺寸；光标特效开关 |
| Electron → sidecar | `zoom.enabled.set` / `zoom.reset` | 整屏缩放功能开/关（默认关；`Ctrl+Alt+Z` 等价）、复位到 1.0x |
| Electron → sidecar | `fx.style.params` | 用户自定义高亮环/点击波纹脚本输出的每帧参数（沙箱在 Electron 渲染层执行；出错时发内部默认样式标记） |
| Electron → sidecar | `annotation.addAnchor` / `annotation.releaseAnchor` / `annotation.restoreAnchor` / `annotation.clear` / `session.end` | 锚点创建、撤销暂存、重做恢复、清空、会话结束；离线期间前三者排队、后两者立即生效（见 9.4） |
| Electron → sidecar | `annotation.render.sync` | **标注绘制权切换时的全量快照**（ADR-0007 决策 1）：进入 `ZOOM_IN` 前下发（标注几何、颜色、线宽、文字内容、`annotationId`、当前单调 `seq`）；`ZOOM_OUT` 回到 1.0x 后下发撤销通知（sidecar 停绘、覆盖层恢复绘制）；会话期间任何标注增删改也随快照重发。热路径每帧仍只发 `view.frame` / `anchor.update` |
| Electron → sidecar | `input.textFocus.set` | 文字输入焦点状态（抑制快捷键与临时穿透键） |
| Electron → sidecar | `windows.register` | 注册 GuideSense 顶层窗口句柄/显示器信息（用于排除列表与演示屏切换） |
| Electron → sidecar | `shutdown` | 优雅退出请求 |
| sidecar → Electron | `input.shortcut` | 快捷键动作事件（含按下/松开、动作 ID） |
| sidecar → Electron | `input.passthrough` | 临时穿透键按下/松开 |
| sidecar → Electron | `zoom.state` | 整屏缩放状态机（`IDLE/ZOOM_IN/HOLD/ZOOM_OUT`）、当前/目标倍率、功能开关、侧键按住状态 |
| sidecar → Electron | `view.frame` | 每帧视图变换（二进制，含 `frameSeq`、`scale`、平移、光标、显示器、时间戳） |
| sidecar → Electron | `anchor.created` / `anchor.update` | 锚点创建回执与每帧批量跟踪结果（位置、置信度、可见性、不透明度） |
| sidecar → Electron | `degrade` | 能力降级事件（特性、原因码、详情、建议） |
| sidecar → Electron | `health` / `fatal` | 心跳与致命错误 |

### 9.4 生命周期与崩溃

- Electron 启动 sidecar → 建立管道 → `hello`/`hello_ack`；握手失败视为致命错误并提示。
- sidecar 进程退出或管道 EOF：Electron 标记 sidecar 离线，按退避策略重启（如首次立即、随后 500ms、2s；滑动窗口内最多 3 次），重启后重新握手与下发配置；期间标注覆盖层保持安全穿透态，向用户提示。
- Electron 主进程退出（含崩溃）：sidecar 检测管道 EOF 后自行清理（卸载钩子、销毁窗口、`MagUninitialize`）并退出；Electron 正常退出时先发 `shutdown` 并等待，超时后强制结束进程。
- 协议版本号随握手校验；主版本不匹配时拒绝连接并提示重新安装。
- **sidecar 崩溃/重启期间的标注语义（2026-12-28 决策，见 ADR-0006）**：Electron 保留全部标注对象，用最后一次 `anchor.update` 的屏幕位置继续绘制，不透明度冻结在崩溃前值，标注不再跟随内容；该临时视图状态记为 `PINNED_SCREEN`，只存在于控制面，**不是** sidecar 锚点状态机的新状态。
- 重连握手成功后：sidecar 以最后已知位置为中心重建 ROI 并重新匹配；成功走 `RECOVERING` 淡入回 `TRACKED`，仍失配则按 7.3 门控后的失配规则淡出。
- 命令排队：`annotation.addAnchor` / `annotation.releaseAnchor` / `annotation.restoreAnchor` 入队并在重连后按创建顺序重放（受单会话 50 个上限约束）；`annotation.clear` / `session.end` 不排队，立即作用于控制面。
- 崩溃期间 sidecar 侧计时（失配 300ms、宽限 300ms）随连接态挂起，恢复后重开，避免把重启时间算成失配。
- 提示：工具条/托盘徽标显示“引擎已重启，标注位置待重新对齐”，不弹窗打断讲解。

## 10. 设置与持久化

- **归属**：Electron 主进程读写 `%APPDATA%/GuideSense/settings.json`（经 `app.getPath('userData')` 定位），sidecar 不落盘任何设置。
- **写入**：原子写（写临时文件 → 刷新 → 重命名替换）；加载时做 schema 校验与默认值合并，损坏时备份原文件并回退默认值。
- **schema（v1 示意）**：

| 字段 | 说明 |
| --- | --- |
| `schemaVersion` | 配置版本号，用于后续迁移 |
| `zoom.mirrorEnabled` | 整屏缩放功能开关（**默认 false**；`Ctrl+Alt+Z` 等价） |
| `zoom.defaultScale` / `zoom.minScale` / `zoom.maxScale` / `zoom.wheelStep` | 按住放大目标倍率（默认 1.5）、范围（默认 1.25–2.5）、滚轮步进（默认 0.05） |
| `zoom.holdButton` | 按住放大触发键（默认 `XBUTTON2` 前进键，可改为后退键/其他；开启时全局吞掉） |
| `magnifier.enabled` / `magnifier.scale` / `magnifier.sizeLogicalPx` / `magnifier.shape` | 局部放大镜开关（默认 false）、倍率（默认 1.75，范围 1.25–2.5）、尺寸（默认 280×210 逻辑像素）、形状（默认 rounded-rect 圆角矩形） |
| `fx.highlightRing` / `fx.clickRipple` / `fx.spotlight` | 光标特效开关（默认仅 `highlightRing: true`，其余 false） |
| `fx.ringParams` / `fx.ringScript` / `fx.rippleScript` | 曲边环参数（内径/环厚/幅度/频率/平滑度/颜色）；高亮环与波纹自定义 JS 函数源码（沙箱运行，出错回退内置） |
| `palette` / `strokeWidth` | 标注配色与线宽预设（默认亮青 `#22D3EE`、珊瑚红 `#FF6B6B`、青蓝 `#4DABF7`、白 `#FFFFFF`；线宽 2/4 逻辑像素；上限 50 个/会话为常量） |
| `shortcuts.*` | 各全局快捷键与临时穿透键（默认空格；与缩放按住键冲突提示） |
| `presentationDisplayId` | 演示屏选择（默认主屏） |
| `tools.visible` | 工具条默认显示（顶部居中，可拖动） |
| `launchAtLogin` | 开机启动 |
| `language` | 界面语言（首版仅 `zh-CN`） |

- **不持久化**：标注对象、锚点模板、跟踪状态、屏幕内容、会话状态。MVP 不跨重启保存标注。
- 设置变更后经 `config.update` 热更新到 sidecar，**payload 为全量快照**（含未变更项，见 9.3）；涉及窗口几何或显示器的变更由 Electron 重新计算并下发。sidecar 重连后同样接收全量快照，不需要版本化 delta 协议。
- **日志**：Electron 主进程与 sidecar 各自写 `%LOCALAPPDATA%\GuideSense\logs\`（`electron.log` / `sidecar.log`，滚动保留 5 个）；日志只含事件、错误码与能力判定结果，**不落屏幕内容与标注内容**（见第 12 节）。
- **安装形态**：NSIS **per-user**（不需要管理员）；`launchAtLogin` 默认 `false`，不擅自注册开机启动；MVP 不做代码签名（SmartScreen 提示为已知限制，见第 14 节）。

## 11. 失败处理与降级

| 失败场景 | 检测方式 | 处理 | 用户提示 |
| --- | --- | --- | --- |
| OS 版本不支持整屏镜像缩放（Win10、Win11 < 24H2） | 启动能力探测（系统 build、接口/排除列表可用性） | 不启用舞台捕获；保留局部放大镜 + 光标特效 + 标注 | 托盘/工具条显示降级原因与说明 |
| 排除列表 API 不可用或经检测不生效 | 能力探测；spike S-1 确定的判定方法 | **先切 Plan B 单窗口舞台**（前台窗口 `CreateForWindow` 捕获，无需排除列表，见 6.1 与 ADR-0007 决策 2）；Plan B 亦不可用才不启用舞台捕获，按上一行降级 | 同上（Plan B 时说明“仅放大当前窗口”） |
| WGC 初始化失败 | 捕获会话创建错误 | 重试一次，仍失败则降级为局部放大镜 + 特效/标注 | 提示原因码与详情 |
| 捕获会话运行中丢失（显示模式切换、锁屏、会话切换等） | 捕获会话 `Closed`/错误事件 | 暂停并重建捕获一次；失败则降级；恢复后按需重新启用 | 提示并更新状态 |
| `WC_MAGNIFIER` 初始化或更新失败 | Magnification API 调用失败 | 禁用放大镜；降级为仅光标特效 + 标注 | 提示原因 |
| 全局钩子安装失败或被系统移除 | 安装返回值；心跳/钩子活性检查 | 自动重装；多次失败则提示快捷键可能不可用 | 提示状态 |
| sidecar 崩溃/挂起 | 管道 EOF、心跳超时 | 结束并重启 sidecar（退避、次数上限）；恢复桌面状态（残留窗口随进程销毁；覆盖层回到穿透态；重新握手与下发配置） | 提示“已重启”或失败原因 |
| Electron 渲染进程崩溃 | 渲染进程崩溃事件 | 重载对应窗口；标注模型在 main 中，覆盖层按当前状态重建 | 无感或轻提示 |
| Electron 主进程退出/崩溃 | sidecar 读到管道 EOF | sidecar 自清理并退出（卸载钩子、销毁窗口、`MagUninitialize`） | — |
| 正常退出 | 用户退出 / 注销 | Electron 先 `shutdown` 等待 sidecar 清理，超时强杀 | — |
| 系统安全桌面（UAC、锁屏） | 会话事件/捕获中断 | 覆盖层无法显示于安全桌面；退出安全桌面后恢复，恢复失败按捕获丢失处理 | 说明限制 |

降级的基本原则：**任何情况下都不阻塞投屏**；降级必须向用户说明原因；已降级的能力不得在未恢复能力的情况下被静默重试启用。用户提示统一采用**工具条状态徽标（可点看原因）+ 托盘图标状态变化/首次气泡提示**，不弹模态框；设置/诊断页展示完整原因与系统版本。

## 12. 安全与隐私

- **无网络**：应用不包含网络功能，不发起任何出站连接；无遥测、无崩溃上报、无账号。
- **屏幕数据**：捕获帧、模板只存在于内存与 GPU；不写磁盘、不进日志；日志只记录事件与错误码等元数据，不记录按键内容或屏幕文本。
- **IPC 安全**：命名管道 ACL 限制为当前用户；每次启动随机令牌握手；sidecar 只接受来自已握手连接的请求。
- **最小权限**：sidecar 与 Electron 均以普通用户（中完整性级别）运行，不请求管理员权限，不安装服务、驱动或全局注册表项。无法覆盖 UAC 安全桌面；提权窗口前景下的穿透、覆盖与钩子行为由 spike S-4 验证。
- **状态可见**：托盘与工具条显示当前总开关、捕获/缩放/标注状态，让用户明确知道何时屏幕正在被读取与增强（仅本地）。
- **许可合规**：MIT 许可；不引入 AGPL 代码；依赖引入前审查许可证；对 Recordly 等外部项目只参考公开架构与思路，独立实现（见 ADR-0003）。

## 13. 性能与线程模型

### 13.1 性能目标（基线硬件：主流核显办公本，16GB 内存，1080p/2K 60Hz）

| 指标 | 目标 | 说明 |
| --- | --- | --- |
| 覆盖层动画流畅度 | 60fps 目标 | 舞台合成、光标特效、标注跟随均在 60Hz 刷新预算内 |
| 局部特效延迟 | ≤50ms 目标 | 点击等输入事件到波纹/高亮可见 |
| 标注跟踪延迟 | ≤50ms 目标 | 内容变化到标注位置更新的感知延迟 |
| 整屏缩放附加延迟 | ≤2 帧目标（呈现稳态 ≤3 帧） | 捕获画面到舞台呈现相对于真实桌面的附加帧数 |
| 按下侧键到舞台首帧 | ≤150ms 目标 | 会话懒建（`ZOOM_IN` 才建会话，见 8.2）后的首帧预算；由 spike S-3 实测校准，弹簧本身约 117ms |
| IPC 往返 | ≤5ms 目标 | 命名管道请求-响应 |
| 空闲 CPU | 低占用 | 1.0x 且无活跃标注/特效时不做捕获合成；基线数值在 spike 中测量后确定 |

**验收口径（已确定）**：以上均为性能目标；MVP 硬验收为演示脚本跑通。性能数据记录在案并持续优化，不为单项帧率指标（如当前实测 WGC 主屏约 48fps、`WM_TIMER` 约 40Hz）阻断开发或验收；正式实现应改用帧驱动/高精度等待而非 16ms `WM_TIMER` 轮询。

### 13.2 sidecar 线程模型

| 线程 | 职责 | 约束 |
| --- | --- | --- |
| 控制 / IPC I/O | 管道读写、消息解析、分发、心跳 | 异步 I/O；不阻塞钩子与渲染 |
| 钩子线程 | 低级键盘/鼠标钩子消息循环（`WH_KEYBOARD_LL` / `WH_MOUSE_LL`） | 回调内只做轻量状态更新与投递通道，**不分配、不阻塞、不等待锁**；低级钩子超时会被系统移除 |
| 捕获线程 | WGC 帧池（`Direct3D11CaptureFramePool`，自由线程回调）、帧分发 | 只做纹理获取与引用计数；跟踪不阻塞捕获 |
| 跟踪工作线程（1–N） | 模板提取与匹配、ROI 计算、状态机计时 | 有界队列，积压时丢旧帧；可降低优先级；无锚点时休眠 |
| 合成 / 渲染线程 | D3D11 上下文：舞台合成、光标特效、呈现（同步到垂直消隐） | 与捕获、跟踪解耦；1.0x 且无特效时停止呈现 |
| 放大镜 / 窗口消息线程 | `WC_MAGNIFIER` 等原生窗口的创建与消息循环 | 定位与 `MagSetWindowSource` 更新每帧执行 |
| 看门狗 | 钩子活性、心跳、崩溃清理 | 轻量定时检查 |

### 13.3 Electron 侧要点

- 标注覆盖层窗口关闭后台节流（`backgroundThrottling: false`），按 `requestAnimationFrame` 合批应用 sidecar 的每帧 `view.frame` / `anchor.update`；对逐帧变换使用直接样式/画布更新，避免逐消息触发 React 重渲染。
- 高频消息按帧合批（60Hz 量级），不逐事件 IPC；标注创建、撤销、清空等低频命令可靠送达。
- 渲染进程与主进程职责分离；主进程不参与逐帧绘制。

### 13.4 测试分层（2026-12-28 决策，见 ADR-0007 决策 7）

| 层级 | 内容 | 是否自动化门 |
| --- | --- | --- |
| Rust 纯函数单测 | 视图变换、坐标换算、DPI、弹簧、状态机、匹配算法 | 是（`cargo test -p gs-win -p gs-protocol`） |
| TypeScript 单元 | 设置 schema 校验与默认值合并、标注对象模型与撤销栈、协议类型使用 | 是（`vitest`） |
| 进程级集成（少量） | 握手 / 心跳 / 重连与命令重放 / `config.update` 全量下发、标注绘制权切换的快照往返 | 是 |
| 手工脚本 | golden 图像比对、会议软件可见性矩阵、真实中文 IME、双屏混合 DPI 实测、端到端帧时间回归 | **否**，记为发布前补测项 |

原则：**不为短期 CI 搭建昂贵基础设施**，也不让无门槛的测试变绿给人虚假信心；手工项必须在 `docs/PROGRESS.md` 与发布清单上留痕。MVP 硬验收是演示脚本跑通，性能指标为目标值（见 13.1 验收口径）。

## 14. 已知风险

| 风险 | 影响 | 应对 / 验证 |
| --- | --- | --- |
| WGC 窗口排除列表 API 在目标 build 上的实际可用性、对跨进程 Electron 窗口的排除方式 | 整屏缩放无法实现或自捕获递归 | spike S-1；不通过则切 Plan B 单窗口舞台（ADR-0007 决策 2），Plan B 亦不成立才重新评估路线（ADR-0003） |
| 会议软件整屏共享对 DirectComposition 置顶分层窗口、Electron 透明窗口的捕获差异 | 远端看不到效果 | spike S-2，覆盖主流会议软件与捕获后端 |
| 捕获→合成→呈现延迟在核显上超出 2 帧 | 操作手感“拖后” | spike S-3；优化帧池格式、共享纹理、避免 CPU 回读 |
| 标注视觉跟踪漂移、动态内容（视频、动画、虚拟列表复用）、低纹理区域、相似文本误匹配 | 标注偏离目标或闪动 | 置信度门限 + 滞回 + ROI 预测；spike S-8 建立测试集与指标；失败时淡出而非错误显示 |
| 跟踪捕获源自捕获污染（覆盖层像素进入模板） | 模板匹配到自身，标注原地不动 | 主路径使用前台窗口捕获；全屏捕获备选加掩码/排除；spike S-8 |
| 跟踪计算占用 CPU 导致掉帧或延迟 | 60fps/≤50ms 目标失守 | 降采样匹配、仅处理新帧、隐藏/无标注时跳过、限制锚点数（spike 定标） |
| 多显示器与混合 DPI 下 `WC_MAGNIFIER`、舞台窗口、overlay 的位置/缩放异常 | 模糊、错位、出现在错误屏幕 | spike S-5；统一物理像素坐标与逐显示器换算 |
| 普通权限下的提权窗口前景、安全桌面限制 | 覆盖失败或穿透异常 | spike S-4；在文档与提示中说明限制 |
| 透明置顶窗口内中文 IME 输入与焦点切换 | 无法输入中文或抢走底层应用焦点 | spike S-9；必要时设计后备输入方案（如工具条侧内联输入框） |
| 低级钩子被安全软件误判或系统移除 | 快捷键/临时穿透失效 | 最小化钩子行为、不记录按键、异常自动重装并提示 |
| sidecar 崩溃后状态残留（卡键、残余窗口） | 影响用户桌面操作 | 进程退出由系统销毁窗口与钩子；Electron 重启流程与安全态复位；spike S-7 验证 |
| Electron 与 sidecar 版本/协议不一致（双语言手写漂移） | 静默错误解析、字段错位 | 协议定义在 Rust，`ts-rs` 生成 TS 类型入库；`scripts/check-protocol.ts` 做陈旧检查；二进制布局用 `#[repr(C)]` + 尺寸断言（ADR-0006） |
| 自家 UI / 输入法候选窗压住锚点导致误淡出（S-8 实测约 312ms） | 标注闪烁，违背“不打断讲解” | 前台归属门控（7.3）：仅演示窗口在前台时推进失配计时；第三方遮挡误隐作为已知限制接受 |
| sidecar 崩溃重启期间的标注观感 | 标注短暂错位或丢失 | 保留对象 + 锚点转 `PINNED_SCREEN`，重连后重匹配回填（9.4）；S-7 实测重启握手约 42–44ms |
| GNU 链接产物依赖 MinGW 运行时 DLL | 发布包在目标机缺 DLL 无法启动 | 开发期 GNU、发布基线 MSVC（ADR-0005）；MSVC 安装与最小链接 smoke 为 M1 并行任务，切 MSVC 前打包须拷贝 `libgcc*` / `libstdc++-6` / `libwinpthread` 或锁定 MSVC（ADR-0006） |
| 缩放态与 1.0x 两套标注渲染路径观感漂移（字体、线宽、文字定位） | 进出放大时标注“跳一下”、粗细/清晰度变化 | 几何只在控制面计算并随快照下发；两层共用同一套绘制参数常量（颜色/线宽/字号换算表放在 `src/shared/`）；手工对照清单记录在 `docs/PROGRESS.md`；不做像素级自动化门（ADR-0007 决策 1、7） |
| 标注绘制权切换出现两层同绘或 ≤1 帧缝隙 | 重影或闪一下 | 以视图状态为唯一切换边界（`ZOOM_IN` 进入 / `ZOOM_OUT` 回 1.0x 之后）；快照带单调 `seq`，sidecar 收到才开画、收到撤销才停；集成测试覆盖来回切换 20 次 |
| 会话懒建带来的首按延迟超出预算 | 放大手感差 | 预算 ≤150ms（见 13.1）；常驻设备与纹理池；S-3 实测后若不合格按 ADR-0007 决策 3 改为保留会话 + 功耗证据驱动的自动释放计时器 |
| 从 spike 迁移代码与保留 `spikes/` 目录产生重复维护 | 修 bug 只改一处 | 迁移即在 `native/` 落地并删除 spike 内重复实现入口，`spikes/stage0/` 冻结为结论存档（只读，见 `spikes/stage0/README.md`）；产品代码不 `include` spike 源文件（ADR-0007 决策 4） |
| pnpm 未安装、MSVC Build Tools 未装 | 骨架无法启动 | M1 前置准备第 1 步先 `corepack enable` 装 pnpm（Node 24 自带 corepack），MSVC 安装与 smoke 并行推进（`docs/M1-bootstrap.md`） |
| 首版未签名安装包触发 SmartScreen | 用户安装受阻 | 文档说明；未来项加入代码签名 |

## 15. 技术 spike 清单

实现前必须完成阶段 0 spike（见 `docs/ROADMAP.md`）。每个 spike 输出结论、数据与对本文档的修订建议。前置条件：安装 Rust 工具链；最终发布基线要求 MSVC Build Tools，但阶段 0 spike 可在 GNU 工具链下先行（见 `docs/decisions/ADR-0005-stage0-gnu-toolchain-fallback.md`）。当前工具链状态：Node v24.14.1、npm 11.11.0、Git 2.54 已安装；Rust `stable-x86_64-pc-windows-msvc`（1.100.1，默认工具链）与 `stable-x86_64-pc-windows-gnu`（1.100.1，阶段 0 与早期开发临时使用）均已安装；MSVC Build Tools 因微软 CDN 下载阻塞尚未安装，MSVC 最小链接验证与回切安排见 `docs/PROGRESS.md`。技术选型不变：sidecar 仍基于 Rust + `windows` crate。

| 编号 | Spike | 目标与验证要点 | 通过标准 |
| --- | --- | --- | --- |
| S-1 | 排除列表防自捕获 | 在 Win11 24H2（build 26100.8038+）/ Win11 26H1 验证 `IDisplayGraphicsCaptureSession.SetWindowExclusionList`（`IGraphicsCaptureSession7`，IID `bb91f61b-218a-587d-8580-2701a74c0525`）：显示器捕获排除 sidecar 自身窗口以及 Electron 创建的舞台外窗口；验证跨进程窗口句柄传递与能力探测。**现状**：当前 build 26100.6725 QI 返回 `E_NOINTERFACE`，代码先按能力门控实现，实测发布前补。**不通过时的既定分支**：切 `spikes/stage0/plan-b-per-window-zoom/` 的单窗口舞台（ADR-0007 决策 2），该 spike 结论直接作为 Plan B 的可行性证据。 | 捕获帧中不出现 GuideSense 任何窗口，无镜中镜递归；能力探测在支持/不支持系统上判定正确 |
| S-2 | 会议共享可见性 | 用主流会议软件（如 Teams、Zoom、腾讯会议、钉钉、飞书等）共享整个屏幕，观察 DirectComposition 置顶分层舞台窗口、光标特效层、Electron 透明覆盖层、`WC_MAGNIFIER` 是否被远端看到；验证覆盖层/放大镜默认允许捕获策略与辅助窗口 WDA 隐藏策略（默认 vs 回退自动隐藏/非演示屏） | 整屏共享时远端可见覆盖层/放大镜，辅助窗口不可见且无黑屏/闪烁；形成各会议软件兼容性记录 |
| S-3 | 延迟 | 建立量化方法（如帧计数/高精度计时/高速摄像对照）测量：整屏缩放附加延迟（捕获帧时间→呈现帧）、输入到光标特效延迟、IPC 往返延迟、**会话懒建下按下侧键到舞台首帧的时间**（用于校准 ADR-0007 决策 3 的 ≤150ms 预算与是否改为保留会话） | 整屏缩放附加延迟 ≤2 帧；特效延迟 ≤50ms；IPC 往返 ≤5ms；首帧 ≤150ms（或记录差距与调整方案）；数据记录并持续优化 |
| S-4 | 点击穿透 / DPI / 提权窗口 | 验证 `WS_EX_LAYERED \| WS_EX_TRANSPARENT \| WS_EX_NOACTIVATE`（及 `WS_EX_NOREDIRECTIONBITMAP`、`WS_EX_TOOLWINDOW`）与 DirectComposition 的组合；点击穿透到普通窗口与提权窗口；覆盖层不抢焦点；逐显示器 DPI V2 与混合 DPI 下的对齐；Electron overlay 的穿透切换；中完整性进程无需管理员 | 穿透稳定、不抢焦点、DPI 正确；提权窗口与安全桌面行为有明确结论并记录限制 |
| S-5 | 镜头多屏 DPI | 验证 `WC_MAGNIFIER` 在多显示器、混合 DPI、负坐标、屏幕边缘、光标跨屏时的定位/裁剪/清晰度；`MagShowSystemCursor` 行为；放大镜是否包含自身覆盖层/舞台。**验证边界（已确定）**：当前单屏 1920×1080@125% 实测，多屏/混合 DPI 用单元测试/模拟/代码审查覆盖，真实双屏作为发布前补测已知未测项 | 得出多屏定位与尺寸换算规则、镜内光标策略与已知限制；当前单屏边缘夹取/居中已通过自动化复测 |
| S-6 | 光标锚定注册 | 验证缩放中心随光标（光标锚定不变量）、无重影双光标（关闭捕获光标、不额外绘制镜像光标）、弹簧/阻尼参数在 60Hz 下的观感与稳定性、屏幕边缘平移约束、光标离开演示屏的行为；可先做数学/状态机原型，真实舞台观感待 S-1 环境 | 光标下内容保持在光标位置、无过冲抖动、无黑边、无双光标；输出推荐参数 |
| S-7 | IPC / 崩溃恢复 | 命名管道吞吐与延迟基准；握手与令牌；kill/挂起 sidecar、kill Electron、正常退出等故障注入；重启时间与桌面状态恢复；钩子重装；残留窗口/卡键检查（不依赖新 build，优先进行） | 延迟达标；崩溃后可自动重启并恢复；无残留窗口/钩子/卡键；正常退出干净 |
| S-8 | 标注跟踪原型 | 捕获源已定为前台窗口 WGC 捕获（`CreateForWindow`）；验证模板算法、ROI、精度、性能（核显、N 个锚点）、浏览器/PPT/PDF/Word/IDE 场景、滚动/窗口移动/缩放/切换标签页/动态内容；确定锚点数量上限（不依赖新 build，优先进行） | 精度满足 PRD A8 容差建议（≤24 逻辑像素）与 ≤50ms 延迟目标；确定模板/ROI/上限 |
| S-9 | 透明覆盖层 IME 与焦点 | 验证 Electron 透明置顶默认穿透窗口切换为可交互并临时聚焦时，中文 IME 组合输入、候选窗定位、`Enter`/`Esc` 行为，及其对底层应用焦点的影响；工具条“可点击不抢焦点”的可行性（不依赖新 build，优先进行） | 中文 IME 可正常输入并确认/取消；不破坏底层焦点与穿透状态；或给出后备方案 |

**阶段 0 第一轮现状（2026-12-24）**：`info`、`capture-probe`（约 47–48fps）、`lens-demo`（默认光标居中，复测 PASS）、`overlay-demo`、`window-capture-demo`（窗口捕获+D3D11 放大，延迟代理 avg 16.5ms）已实现并自动化通过；S-1 因当前 build 26100.6725 低于 26100.8038 被 BLOCKED；S-2 会议共享待实测。详见 `spikes/stage0/RESULTS.md` 与 `docs/PROGRESS.md`。

**阶段 0 第二轮现状（2026-12-26，`spike/stage0` 提交 `2593ac6`）**：默认捕获可见性对齐（lens/overlay 默认不设 WDA、`--exclude` 对照、viewer WDA）回归 PASS；S-6 `zoom-math` PASS（`f=10Hz, ζ=1.0`，1.0→1.5x 稳定 116.7ms、过冲 0%、锚定误差 0.0000px、边界违规 0；状态机数学原型沿用，产品交互已改为按住侧键推镜见 8.2）；S-8 `track-probe` PASS（合成 7 场景 mean 0.01–0.23px、≤24px 100%，30/50 锚点 9.7/16.3ms，WGC 自建窗口观测 mean 0.07px、淡出/恢复 312ms）；S-7 `ipc-bench` PASS（RTT p50/p95/max 9.3/19.4/58.7µs，大包 ~2103MB/s，kill 检测 ~1.8–1.9ms，重启握手 ~42–44ms，0 残留子进程）；S-9 `ime-spike` 部分 PASS（Electron 33.2.0 可装、自测 12/12；退出输入态后 `win.isFocused()` 仍为 true，底层焦点还原待原生实现与人工验证）。剩余：S-1 排除列表、S-2 会议共享、S-3 真实端到端延迟、S-4 提权/DPI、S-5 多屏、S-9 真中文 IME 与焦点还原。详见 `spikes/stage0/RESULTS.md` 第 9 节（`spike/stage0` 分支）。

**Spike 门槛（已调整）**：整屏舞台代码先按能力探测门控实现、发布前在满足 build 环境补做 S-1/S-2 实测；先完成不依赖新 build 的关键 spike（S-8 跟踪原型、S-7 IPC/崩溃恢复、S-9 IME/焦点、S-6 光标锚定状态机）后，即可并行开工 MVP 非整屏部分（控制面、局部放大镜、标注、跟踪）；若后续 S-1 不通过，按 ADR-0007 决策 2 切 Plan B 单窗口舞台；若 S-2 显示会议共享不可见，再重新评估整屏镜像合成路线（修订 ADR-0003 / ADR-0004）。

**Spike 产物复用（ADR-0007 决策 4）**：M1/M2 开工时按“迁移改造”处理既有 spike —— `lens-demo` → `gs-win` 放大镜模块；`track-probe` 的匹配内核与场景生成 → `gs-win` 跟踪模块 + `native/` 内单测夹具；`overlay-window` / `ime-spike` 的窗口样式、穿透与焦点还原经验 → `gs-win` 窗口层 + Electron 覆盖层；`zoom-math` → 视图状态机（`gs-win` 或 `gs-sidecar`）；`ipc-bench` → `gs-protocol` 帧编码与基准测试。迁移后 `spikes/stage0/` 冻结为结论存档，产品代码不依赖该目录。

## 16. 目录职责

| 路径 | 职责 |
| --- | --- |
| `docs/` | 产品与架构文档：PRD、ARCHITECTURE、ROADMAP、ADR |
| `src/main/` | Electron 主进程：生命周期、托盘、窗口、设置、标注模型、会话编排、sidecar 管理 |
| `src/preload/` | 预加载脚本与类型化 `contextBridge` 桥接 |
| `src/renderer/overlay/` | 标注覆盖层界面：标注绘制、交互、文字输入（IME）。**仅在倍率 1.0x 时绘制标注矢量**；>1.0x 由 sidecar 绘制（见 4.2、ADR-0007 决策 1） |
| `src/renderer/toolbar/` | 浮动工具条界面 |
| `src/renderer/settings/` | 设置窗口界面 |
| `src/shared/` | 共享 TypeScript 类型、常量与文案键；`src/shared/src/protocol/generated/` 为 ts-rs 生成物（**勿手改**，见 9.2.1） |
| `native/` | Rust sidecar：Cargo workspace 根。`crates/gs-sidecar`（可执行、热路径编排）、`crates/gs-protocol`（IPC 消息定义与 ts-rs 导出）、`crates/gs-win`（钩子、WGC/DXGI 舞台与跟踪捕获、放大镜、窗口层、特效层、标注矢量绘制）；spike 代码按决策 4 迁入后，`spikes/stage0/` 冻结为结论存档 |
| `tests/` | 单元、集成、端到端、性能与跟踪质量测试 |
| `scripts/` | 开发、构建、打包（NSIS/便携）与辅助脚本 |

## 17. 参考来源

- Microsoft Learn — Windows.Graphics.Capture 命名空间；`GraphicsCaptureSession`；`Direct3D11CaptureFramePool`；`GraphicsCaptureItem`；`IDisplayGraphicsCaptureSession.SetWindowExclusionList`（`IGraphicsCaptureSession7`）——接口名称与最低 build 以 spike 实测和最新官方文档为准。
- Microsoft Learn — Magnification API：`MagInitialize`、`MagSetWindowSource`、`MagSetWindowTransform`、`MagShowSystemCursor`、`MagSetFullscreenTransform`、`MagSetInputTransform`、`WC_MAGNIFIER`。
- Microsoft Learn — `SetWindowDisplayAffinity` / `WDA_EXCLUDEFROMCAPTURE`。
- Microsoft Learn — DirectComposition、Direct3D 11、DXGI。
- Microsoft Learn — Indirect Display Driver（IddCx）；Windows Virtual Camera（`MFCreateVirtualCamera`）。
- Microsoft Learn — 低级钩子（`SetWindowsHookEx`）、Per-Monitor DPI Awareness V2、命名管道。
- Recordly（`webadderallorg/Recordly`，https://github.com/webadderallorg/Recordly ）：Electron 43 + React 19 + Vite + PixiJS 8，`wgc-capture`（C++/WinRT），`uiohook-napi` + `cursor-monitor.exe`；“先录制、后处理”架构——录屏不录光标，另存光标/点击时间线，录制后按点击、停留、双击聚类等启发式生成 `ZoomRegion`，导出时用弹簧采样曲线逐帧重渲染缩放/平移/运动模糊。该项目为 AGPL-3.0 许可，GuideSense 仅借鉴事件启发式与渲染思路，不复制任何代码，并独立实现。
- 其他离线/后期类参考产品（仅作竞品与思路参考，未使用其代码）：Screen Studio、FocuSee、Tella、Cursorful。
- GNU Affero General Public License v3.0（AGPL-3.0）许可证文本：用于理解 Recordly 的许可义务；GuideSense 本身采用 MIT，不包含 AGPL 代码。
