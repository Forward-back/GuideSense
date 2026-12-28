# GuideSense 进度记录（PROGRESS）

| 项目 | 内容 |
| --- | --- |
| 文档版本 | v0.8 |
| 更新日期 | 2026-12-28 |
| 关联文档 | `docs/ROADMAP.md`、`docs/ARCHITECTURE.md`、`README.md`、`docs/M1-bootstrap.md`、`docs/decisions/ADR-0005-stage0-gnu-toolchain-fallback.md`、`docs/decisions/ADR-0006-mvp-engineering-alignment.md`、`docs/decisions/ADR-0007-m1-boundary-alignment.md` |

---

## 2026-12-22 工具链安装（阶段 0 前置）

### 已完成

- **Rust（stable，`x86_64-pc-windows-msvc`）安装完成**
  - 版本：rustup 1.29.4 (373310ae7 2026-12-15)；rustc 1.100.1 (20ddd0171 2026-11-25)；cargo 1.100.1 (3acc79c0c 2026-11-05)
  - `rustc -vV` 确认 host 为 `x86_64-pc-windows-msvc`
  - 安装位置：`RUSTUP_HOME=D:\DevTools\Rust\rustup`、`CARGO_HOME=D:\DevTools\Rust\cargo`，可执行文件在 `D:\DevTools\Rust\cargo\bin`
  - 已安装组件：cargo、clippy、rust-docs、rust-std、rustc、rustfmt
  - 用户级环境变量已持久化：`RUSTUP_HOME`、`CARGO_HOME`，User Path 末尾追加 `D:\DevTools\Rust\cargo\bin`（未修改 Machine 级环境变量）
  - 安装时临时使用 USTC 镜像（`RUSTUP_DIST_SERVER=https://mirrors.ustc.edu.cn/rust-static`、`RUSTUP_UPDATE_ROOT=https://mirrors.ustc.edu.cn/rust-static/rustup`），因直连 rust-lang 下载慢且连接被重置；镜像仅用于本次安装的进程级环境变量，未写入持久配置
  - `D:\DevTools\Rust` 占用约 1.5 GB
- **VS 2022 Build Tools bootstrapper 已下载**
  - 文件：`D:\DevTools\VS2022\vs_BuildTools.exe`（4,472,384 字节，版本 17.14.38010.16，Microsoft 数字签名有效）

### 未完成 / 阻塞

- **VS 2022 Build Tools（C++ workload）尚未安装**，计划实例路径 `D:\DevTools\VS2022\BuildTools`
  - 阻塞原因：`download.visualstudio.microsoft.com`（本机解析到金山云 CDN 节点）下载速度约 2–3 KB/s 且频繁断连；直连与走系统代理（`127.0.0.1:7890`）速度一致，并行分段测试无改善，个别节点（`120.226.15.5`）约 10 KB/s
  - 计划安装命令（需管理员 UAC）：
    `vs_BuildTools.exe --quiet --wait --norestart --nocache --installPath "D:\DevTools\VS2022\BuildTools" --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended`
- **最小 Rust 编译链接 smoke 验证未执行**（依赖 MSVC Build Tools 与 Windows SDK）
- 未安装 Node/Electron 依赖，未改任何业务代码（按计划暂不做）

### 下一步

1. 网络恢复或切换更快的代理节点后，以管理员身份运行 `D:\DevTools\VS2022\vs_BuildTools.exe` 安装 C++ workload（成功退出码 0/3010/1641）
2. 验证：`vswhere.exe -all -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath` 应返回 `D:\DevTools\VS2022\BuildTools`；确认 `link.exe` 位于 `VC\Tools\MSVC\*\bin\Hostx64\x64\link.exe`；确认 Windows SDK 在 `C:\Program Files (x86)\Windows Kits\10\Include` 与 `Lib` 下存在版本目录
3. 在 `D:\DevTools\Rust\smoke` 写入 `fn main() { println!("guidesense-rust-ok"); }`，执行 `rustc smoke.rs -o smoke.exe` 并运行，确认输出 `guidesense-rust-ok`（可选再跑 `cargo new --bin` + `cargo run`）
4. 进入阶段 0 技术 spike（见 `docs/ROADMAP.md`）

### 环境备注

- 磁盘剩余（2026-12-22）：C 约 34 GB、D 约 83 GB、E 约 71 GB；`D:\DevTools` 当前占用约 1.5 GB
- Windows SDK 保持默认位置 `C:\Program Files (x86)\Windows Kits\10`（当前 `Include` / `Lib` 为空，随 VS Build Tools 安装），不做注册表/路径迁移
- 当前 Orca 进程不继承新写入的用户级环境变量；后续验证与新终端会自动生效，当前会话需显式设置 `RUSTUP_HOME` / `CARGO_HOME` 或 PATH

---

## 2026-12-23 GNU 工具链回退与 MSVC 阻塞复测

> 本节状态取代 2026-12-22 的「未完成 / 阻塞」与「下一步」部分：MSVC Build Tools 仍未安装，但阶段 0 不再等待 MSVC（决策见 `docs/decisions/ADR-0005-stage0-gnu-toolchain-fallback.md`）。

### MSVC 阻塞复测

- `download.visualstudio.microsoft.com` 在本机解析到金山云 CDN（`ksyuncdn.com`）国内节点，延迟约 42ms，但吞吐仅约 3–9.5 KB/s；2026-12-23 复测约 3.2 KB/s
- 响应头显示 `X-Cache: MISS, MISS`、`X-Served-By: cache-ams-...-AMS, cache-mnl...-MNL`、`Server: Default-server-KS-CLOUD-GZ-CT`
- 直连、并行分段与多个 CDN 节点均无改善；当前系统代理 `ProxyEnable=0`，`127.0.0.1:7890` 未监听
- 同期 USTC Rust 镜像约 788 KB/s
- 结论：微软 CDN 跨境回源链路极慢，非本机带宽或 DNS 延迟问题；VS 2022 Build Tools 暂无法通过在线安装完成

### 已完成（按 owner 批准的替代方案）

- **GNU 工具链安装**
  - 通过 USTC 镜像安装 `stable-x86_64-pc-windows-gnu`，命令：`rustup toolchain install stable-x86_64-pc-windows-gnu --profile minimal`（安装时进程级设置 `RUSTUP_DIST_SERVER=https://mirrors.ustc.edu.cn/rust-static`、`RUSTUP_UPDATE_ROOT=https://mirrors.ustc.edu.cn/rust-static/rustup`）
  - 版本：rustc 1.100.1、rustup 1.29.4；安装在 `D:\DevTools\Rust`（与 MSVC 工具链共用 `RUSTUP_HOME` / `CARGO_HOME`）
  - 默认工具链仍是 `stable-x86_64-pc-windows-msvc`（`rustup default` 未改动）
- **Cargo 国内镜像**
  - `D:\DevTools\Rust\cargo\config.toml` 使用 USTC sparse index：`sparse+https://mirrors.ustc.edu.cn/crates.io-index/`
  - 环境坑：Cargo 在本机会自动走已失效的 `127.0.0.1` 代理，需要设置 `NO_PROXY=mirrors.ustc.edu.cn`（或恢复可用代理 / 清除错误代理设置）才能拉取依赖
- **smoke 验证通过**
  - `rustc +stable-x86_64-pc-windows-gnu` 编译运行 `smoke.rs`，输出 `guidesense-rust-ok`
  - `cargo +stable-x86_64-pc-windows-gnu` 构建含 `windows = "0.61.3"`（`Win32_UI_WindowsAndMessaging`）的 smoke 项目，运行输出 `guidesense-windows-ok width=1536`
- **决策**：阶段 0 技术 spike 与早期开发临时使用 GNU 工具链，不等待 MSVC；MSVC 仍为最终发布基线（见 ADR-0005）

### 仍未完成 / 风险

- MSVC 的 `rustc` 最小链接验证仍待 VS Build Tools + Windows SDK 安装后进行；`C:\Program Files (x86)\Windows Kits\10` 当前无 Include/Lib 版本目录
- GNU 工具链（MinGW-w64 链接器/CRT）下需避免引入依赖 MSVC/C++ 构建脚本的 crate；若引入 C/C++ 依赖或出现兼容问题，记录并评估切换

### 磁盘

- `D:\DevTools` 当前占用约 2.6 GB（2026-12-22 约 1.5 GB，安装 GNU 工具链与 Cargo 依赖后增加）
- 剩余：C 约 34 GB、D 约 82 GB、E 约 70 GB

### 下一步

1. 在 GNU 工具链下开始阶段 0 技术 spike（见 `docs/ROADMAP.md`）；构建时使用 `cargo +stable-x86_64-pc-windows-gnu` 或设置 `RUSTUP_TOOLCHAIN=stable-x86_64-pc-windows-gnu`
2. 网络恢复或代理可用后，以管理员身份运行 `D:\DevTools\VS2022\vs_BuildTools.exe` 安装 VS 2022 Build Tools 到 `D:\DevTools\VS2022\BuildTools`
3. 安装后验证 `vswhere.exe`、`link.exe` 与 Windows SDK Include/Lib 目录，执行 MSVC `rustc` 最小链接 smoke；通过后切回 MSVC 工具链并更新本文件与 ADR-0005

---

## 2026-12-23 阶段 0 spike 启动与暂停

### 已创建 / 已产出（本地草稿，未推送）

- 已创建本地分支 `spike/stage0`（不推送），从 `main` 的 `5653801` 切出
- 在 `spikes/stage0/` 建立 Cargo 草稿项目 `guidesense-stage0-spike`
  - `Cargo.toml` 依赖 `windows = "0.101.0"`，并启用相关 Win32/WinRT features（`Win32_Foundation`、`Win32_System_Registry`、`Win32_System_LibraryLoader`、`Win32_System_SystemInformation`、`Win32_System_Threading`、`Win32_System_WinRT`、`Win32_System_WinRT_Direct3D11`、`Win32_System_WinRT_Graphics_Capture`、`Win32_UI_HiDpi`、`Win32_UI_Input_KeyboardAndMouse`、`Win32_UI_Magnification`、`Win32_UI_WindowsAndMessaging`、`Win32_Graphics_Gdi`、`Win32_Graphics_Dwm`、`Win32_Graphics_Dxgi`、`Win32_Graphics_Dxgi_Common`、`Win32_Graphics_Direct3D`、`Win32_Graphics_Direct3D11`、`Graphics_Capture`、`Foundation`）
  - `src/main.rs` 仅有空 `main` 函数
  - 已通过 USTC 镜像拉取依赖并生成 `Cargo.lock`（含 `windows 0.101.0`）
  - WIP 提交：`bdbc2a4 spike: scaffold stage0 spike project (wip)`（仅在本地 `spike/stage0` 分支，未推送）
- 尚未实现 `info`、`capture-probe`、`lens-demo`、`overlay-demo` 子命令
- 尚未生成 `RESULTS.md` 或任何实测数据；阶段 0 结果：未开始验证

### 暂停原因

- 在 S-1 能力探测 API 调研中发现：`windows 0.101.0` 生成的绑定与 windows-rs master 源码中均未找到 `IGraphicsCaptureSession7` / `SetWindowExclusionList`
- 本机系统 WinMD（build 26100.6725）中也未找到 `IGraphicsCaptureSession7`
- 该 API 预期需要 Windows 11 24H2 build ≥ 26100.8038 或 26H1；当前系统 build 26100.6725 低于要求
- 接口命名/签名与可用系统版本仍需进一步确认（调研中提到 `IDisplayGraphicsCaptureSession.SetWindowExclusionList` / `IGraphicsCaptureSession7` 的命名差异，需按官方文档核对）
- 已按 owner 指示暂停，当前没有运行中的 worker

### 恢复条件 / 下一步

1. 核对官方文档，确认准确的 API 名称/签名与最低系统版本（以及对应 WinMD/绑定）
2. 系统升级到 Windows 11 24H2 build ≥ 26100.8038 或 26H1 后，验证 S-1 排除列表能力（能力探测与排除自身窗口）
3. 或先完成不依赖该 API 的 `info`、WGC `capture-probe`、`lens-demo`、`overlay-demo` 探测

---

## 2026-12-24 阶段 0 spike 第一轮结果与放大镜居中改版

### 阶段 0 spike 第一轮结果（`spike/stage0`）

- 实现并实跑：`info`、`capture-probe`、`lens-demo`、`overlay-demo`，以及可选的 `window-capture-demo`；完整数据见 `spikes/stage0/RESULTS.md`。
- 环境：Win11 24H2 `10.0.26100.6725`（注册表 ProductName 仍显示 Windows 10 Pro，属旧字段），1920×1080@144Hz，DPI 120（125% 缩放），RTX 4060 Laptop + Radeon 780M。
- `info`：PASS；WGC 支持，主屏 `GraphicsCaptureItem`/`GraphicsCaptureSession` 创建成功。
- `IDisplayGraphicsCaptureSession` 排除列表：**BLOCKED**；运行时 QueryInterface IID `bb91f61b-218a-587d-8580-2701a74c0525` 返回 `0x80004002 E_NOINTERFACE`，本机 build 低于 `26100.8038`（26H1/24H2 新 API 门槛），未启用整屏防自捕获。
- `capture-probe`：PASS；5 秒 232–242 帧、约 47–48 fps，首帧 6–15ms，帧间隔 avg 约 21ms（144Hz 下约 3 个刷新周期，原因未定位；改 adapter/buffers/cursor 无明显变化）。
- `lens-demo`（旧版偏移模式）：PASS（自动化）；`WC_MAGNIFIER` 220×160 2x，8 秒 318 ticks，`MagSetWindowSource` 317 成功/0 失败，WDA 排除、自身过滤、点击穿透、不抢焦点、无残留窗口通过。
- `overlay-demo`：PASS（自动化）；置顶分层点击穿透覆盖层，8 秒 314 ticks / 198 paints / 197 次光标更新，点击穿透、不抢焦点、无残留通过。
- `window-capture-demo`（可选）：PASS（自动化）；WGC 窗口捕获 + D3D11 着色器放大渲染，8 秒 300 帧，更新到帧延迟代理 avg 16.5ms / p95 28.1ms。
- 首次提交：`a9b0e3c`（5 个探测子命令 + README/RESULTS）；后续补充 `8ceed33`（`--no-exclude` 开关）。

### Owner 人工初测与设计修正

- Owner 人工初测反馈：lens/overlay/window-capture 基本可用、未发现大问题；但指出旧版局部放大镜位于光标右下角（+24,+24）会导致观众盯光标时错开放大内容。
- 已按反馈把 `lens-demo` 默认模式改为**光标居中**（`mode=center`，源区域以光标为中心，`MS_SHOWMAGNIFIEDCURSOR` 放大光标、隐藏未放大系统光标；边缘夹取并保持光标锚定）；`--offset dx,dy` 保留为可选偏移模式，`--cursor-mode magnified|system|both` 可选。
- 居中改版复测（2026-12-24，`lens-demo --seconds 4`）：`LENS_DEMO_RESULT=PASS`，`LENS_CENTERED=true`、`LENS_CURSOR_OFFSET=(0,0)`、`LENS_UPDATES_CENTERED=83`、`LENS_UPDATES_OFF_CENTER=0`、`MAG_SET_SOURCE ok=158 failed=0`、点击穿透 true、未抢焦点、无残留；偏移模式 `--offset 24,24 --seconds 2` 回归 PASS（51 次 offset 更新、source 79/0）。
- 已提交 `9a49c29`（spike: center lens magnifier on cursor by default）并推送 `spike/stage0` 分支；`docs/PRD.md`、`docs/ARCHITECTURE.md`、本文件已同步“默认光标居中、偏移可选、边缘夹取/源偏移规则、光标显示策略”。

### 仍未完成 / 下一步

1. **居中版目视复测**：按 `spikes/stage0/RESULTS.md` 第 7 节确认放大镜视觉、双光标、边缘夹取观感；其余 overlay/lens/window-capture 的人工初测已无大问题，外部窗口捕获与会议共享仍待完整验证。
2. **Windows build**：升级到 ≥ `26100.8038` 或 26H1 后复测 `IDisplayGraphicsCaptureSession.SetWindowExclusionList`（QI/调用/整屏防自捕获）；当前 build 下整屏舞台路径不可用。
3. **会议共享验证**：Teams/Zoom/腾讯会议等整屏共享下观察 `WC_MAGNIFIER`/覆盖层可见性与反馈循环，特别是 `WDA_EXCLUDEFROMCAPTURE` 对会议捕获后端的影响（默认 vs `--no-exclude`）。
4. **剩余 spike**：S-2 会议共享可见性、S-3 延迟（含真实端到端）、S-4 点击穿透/DPI/提权窗口、S-5 多屏/混合 DPI、S-6 光标锚定缩放、S-7 IPC/崩溃恢复、S-8 标注跟踪捕获源、S-9 中文 IME/焦点；以及调查主屏 WGC ~48fps 与 `WM_TIMER` ~40Hz 现象（后续正式实现建议帧驱动/高精度等待）。
5. **工具链**：网络/代理恢复后安装 VS 2022 Build Tools 并执行 MSVC 最小链接 smoke，切回 MSVC 发布基线（ADR-0005）。

---

## 2026-12-26 P0 决策对齐（问答卡确认）

1. **S-1/整屏舞台验证边界**：整屏舞台代码可按公开元数据（`IDisplayGraphicsCaptureSession`，IID `bb91f61b-218a-587d-8580-2701a74c0525`）先实现并用能力探测门控，当前 build `26100.6725` 上不可运行；当前机器只验收其余功能，发布前在满足 build（≥26100.8038 或 26H1）的环境补端到端实测（接受未实测风险）。
2. **屏幕捕获可见性策略**：标注覆盖层与局部放大镜默认**不设置** `WDA_EXCLUDEFROMCAPTURE`，保证会议共享整屏可见；防自污染由前台窗口 WGC 跟踪捕获 + `WC_MAGNIFIER` 的 `MW_FILTERMODE_EXCLUDE` + 支持 build 的 `SetWindowExclusionList` 实现；设置保留相关开关。
3. **标注跟踪捕获源**：固定为 WGC 捕获当前前台窗口（`CreateForWindow`），不含覆盖层；覆盖浏览器/PDF/PPT/IDE 等应用窗口；切窗/切页隐藏并返回恢复；桌面图标区及非前台窗口不跟踪；S-8 改为验证算法/ROI/精度/性能/遮挡语义。
4. **MVP 开工门槛**：先完成不依赖新 build 的关键 spike（S-8 跟踪原型、S-7 IPC/崩溃恢复、S-9 IME/焦点、S-6 光标锚定数学/状态机），通过后并行开工 MVP 非整屏部分（控制面、局部放大镜、标注、跟踪）；整屏舞台代码按能力门控开发并后补实测。
5. **性能门槛**：维持目标（覆盖层 60fps 目标、局部特效/跟踪 ≤50ms、整屏附加 ≤2 帧、IPC ≤5ms、空闲 CPU 低；基线主流核显 1080p/2K 60Hz）；MVP 硬验收为演示脚本跑通，性能数据记录并持续优化，不为单项帧率（当前 WGC ~48fps、`WM_TIMER` ~40Hz）阻断开发。
6. **多显示器/混合 DPI 验证边界**：按逐屏 DPI 与物理/逻辑坐标规则实现；当前单屏 1920×1080@125% 实测；多屏/混合 DPI 用单元测试/模拟/代码审查覆盖；真实双屏作为发布前补测的已知未测项。
7. **辅助窗口可见性**：工具条与设置窗口默认设置 `WDA_EXCLUDEFROMCAPTURE`，从会议共享画面隐藏；覆盖层与局部放大镜保持允许捕获；S-2 验证会议软件兼容性，异常时回退为自动隐藏或移到非演示屏。

**下一步**：同步上述决策到 PRD/ARCHITECTURE/PROGRESS 后，启动 S-8、S-7、S-9、S-6 等不依赖新 build 的 spike；整屏舞台实现按能力门控，S-1/S-2 会议共享与多屏真实硬件待补测。

---

## 2026-12-26 阶段 0 第二轮 spike（S-6 / S-7 / S-8 / S-9，`spike/stage0` 提交 `2593ac6`）

- **默认捕获可见性对齐**：`lens-demo`/`overlay-demo` 默认不设 `WDA_EXCLUDEFROMCAPTURE`（输出 `skipped (default)`，会议共享可见），`--exclude` 为对照开关、旧 `--no-exclude` 兼容；`window-capture-demo` viewer 作为辅助窗口设 WDA。回归均 PASS。
- **S-6 `zoom-math`**（PASS）：`IDLE→ENGAGE→FOLLOW→RELEASE` 状态机数学原型 + 闭式 2 阶弹簧；推荐 `f=10Hz, ζ=1.0`（临界阻尼）；1.0→1.5x 稳定 116.7ms、过冲 0.000%、内部锚定误差 0.0000px、边界违规 0；夹取时无黑边、移回后 1 帧内重锁；7 个单元测试通过。**产品交互随后改为“按住侧键放大/松开复位”（见下节），弹簧参数与锚定数学继续沿用，启发式自动跟随不进 MVP。**
- **S-8 `track-probe`**（PASS）：96×96 模板、运动自适应 ROI、金字塔 ZNCC（L0/L1/L2/L3）、三尺度 0.97/1.0/1.03、距离先验消歧、`match 0.70 / acquire 0.90+margin 0.03`、失败 ≥300ms 淡出/成功 ≥300ms 恢复、出视口立即隐藏+全帧重捕获。合成 7 场景 mean 0.01–0.23px、≤24px 100%；30/50 锚点 9.7/16.3ms（≈325µs/锚点）；真实 WGC 自建 960×540 窗口观测 mean 0.07px、fade/recover 312ms、PASS。
- **S-7 `ipc-bench`**（PASS）：命名管道 `GSIP/v1` magic/version/token 握手；RTT p50/p95/max 9.3/19.4/58.7µs（目标 ≤5ms）；64KiB 批量 ~2103MB/s、小消息 ~90k msg/s；kill/崩溃检测 ~1.8–1.9ms、挂起检测 501ms、重启握手 ~42–44ms、正常 shutdown 2.5ms；坏 token 拒绝；6 子进程全部回收、0 残留。
- **S-9 `ime-spike`**（部分 PASS）：Electron 33.2.0 经 npmmirror 26s 安装；透明置顶点击穿透/可交互切换 + 中文 IME 输入态原型，自测 12/12 PASS（状态切换、DOM 聚焦、模拟 composition+Enter 提交、Esc 取消、悬停捕获）；已知限制：退出输入态后 `win.isFocused()` 仍为 true，底层焦点恢复与真实中文 IME 需人工验证（见 `spikes/stage0/ime-spike/README.md`）。
- 详细数据/命令/限制见 `spikes/stage0/RESULTS.md` 第 9 节（`spike/stage0` 分支）与 `spikes/stage0/README.md`。

---

## 2026-12-26 MVP 设计决策对齐（问答卡）

以下决策已同步到 `docs/PRD.md` 与 `docs/ARCHITECTURE.md`：

1. **启动默认状态**：总开关开、工具条顶部居中默认显示、可拖动；仅光标高亮环默认开；局部放大镜、整屏缩放、点击波纹、聚光默认关；不做首次引导。设置入口：工具条齿轮 + 托盘菜单。
2. **演示屏**：默认主屏，可在设置/托盘切换。
3. **整屏缩放交互（彻底替换自动跟随）**：按住鼠标前进键（`XBUTTON2`，可改后退键/其他键）放大、松开回 1.0x；整屏缩放功能开启时全局吞掉侧键不传应用；`Ctrl+Alt+Z` 改为整屏缩放功能开关（默认关）。默认目标 1.5x（设置可改），范围 1.25–2.5x；按住期间普通滚轮每格 0.05x 调实时倍率（不滚页面），未按住时普通滚轮照常给应用，`Ctrl+滚轮` 不占用；倍率在展示会话内记住、重启回默认。弹簧沿用 `f=10Hz, ζ=1.0`；光标锚定 + 边缘夹取；缩放/平移按物理像素对齐与高质量重采样（双三次/锐化抗锯齿），避免文字发虚/锯齿。点击/停留/双击自动缩放、自动空闲回落不进 MVP。
4. **光标特效**：默认仅“曲边波动环”高亮环（内径约 40 逻辑像素、环厚约 2px、波动 ±2px、频率约 0.3Hz、细粒度抗锯齿，参数可调）；点击波纹与聚光默认关、可开关。高亮环与点击波纹支持在设置页代码框粘贴 JS 函数自定义（沙箱运行、无 Node/文件访问、每帧返回控制点/参数给 Rust sidecar 绘制；出错回退内置样式并提示）；聚光保持内置样式。
5. **局部放大镜**：默认圆角矩形 280×210 逻辑像素、1.75x、光标居中；偏移模式仅可选。
6. **标注**：默认配色亮青 `#22D3EE`、珊瑚红 `#FF6B6B`、青蓝 `#4DABF7`、白 `#FFFFFF`；线宽细 2 / 粗 4 逻辑像素；半透明填充约 20%；单会话上限 50 个（达到上限提示并拒绝新建，依据 S-8 约 16ms/帧@50）。
7. **文字输入与焦点**：退出文字输入/标注态时通过原生方式（隐藏-再显示覆盖层或 Win32 `SetForegroundWindow` 等）自动还原先前前台窗口焦点；临时穿透键仍默认空格；设置中快捷键冲突提示（侧键 vs 临时穿透键）。
8. **降级/崩溃提示**：工具条状态徽标（可点看原因）+ 托盘图标状态变化/首次气泡提示，不弹模态框。
9. **第一个开发切片（已确定顺序，尚未开工）**：Electron 控制面 + Rust sidecar + 命名管道 IPC + 托盘/总开关 `Ctrl+Alt+G` + 顶部工具条 + 局部放大镜；先得到最小可运行演示环，随后标注系统与整屏舞台能力门控骨架。

**下一步**：等待 owner 指示启动第一个开发切片的实现 worker；人工验证项仍待做（居中放大镜目视、S-9 真中文 IME 与底层焦点还原）；MSVC Build Tools 安装与 S-1/S-2/S-3/S-4/S-5 补测环境待补。

---

## 2026-12-28 文档同步（决策落地到全部文档）与仓库状态核对

按 2026-12-26 的 P0 决策与 MVP 设计决策，把结论同步进此前停留在初稿基线（12-21/12-23）的文档，并核对仓库实际状态。本轮只改文档，未写业务代码。

### 已同步内容

- `README.md`：重写“当前状态”（两轮 spike 完成、MVP 编码未开始、阻塞项）；文档索引补 `spikes/stage0/RESULTS.md` 行并更新版本号；仓库结构补 `spikes/`；“开发环境现状”改为按调整后的门槛继续（GNU 工具链开发、整屏舞台能力门控）。新增“分支状态”条目（见下）。
- `docs/ROADMAP.md` → v0.2：spike 清单后新增执行状态表（S-1 BLOCKED 本机、S-2/S-5 待做、S-3/S-4/S-9 部分、S-6/S-7/S-8 通过含数据）；出口条件改为 2026-12-26 调整后的门槛；MVP 清单与里程碑按决策修正（`Ctrl+Alt+Z` 为整屏缩放功能开关且默认关、工具条顶部居中、放大镜 280×210/1.75x、按住 `XBUTTON2` 1.5x/1.25–2.5x/滚轮 0.05x、亮青 `#22D3EE` 配色、线宽 2/4、上限 50、临时穿透键空格与侧键冲突提示）；“待评估”表中三项标记为已定案。
- `docs/PRD.md` → v0.2.1：§2.2 场景表把“点击/停留/双击触发”改为按住侧键；删除“本轮不实现任何功能”类过期表述；§9 阶段 0 行改为实际结果；§10.1 假设逐条标注未验证/部分验证/已验证并指向 spike 数据。
- `docs/decisions/ADR-0001` / `ADR-0002` / `ADR-0003` / `ADR-0004`：各加“修订记录”小节（保留原决策可追溯），并在正文按实测与决策修正：状态机改为按键驱动 `IDLE → ZOOM_IN → HOLD → ZOOM_OUT → IDLE`；spike 门槛调整；自捕获污染由“待验证假设”改为 S-8 已证实；标注上限 50；辅助窗口默认 `WDA_EXCLUDEFROMCAPTURE`、覆盖层与放大镜默认可被捕获；MVP 不做首次使用引导。`ADR-0005` 无需修订。
- 目录说明：`native/README.md`（钩子与状态机职责、工具链与门槛现状、spike 代码位置）、`src/README.md`、`src/shared/README.md`（MVP 默认常量与配色）、`src/main/README.md`、`src/renderer/toolbar/README.md`、`src/renderer/settings/README.md`（整屏缩放设置项、共享可见性、侧键冲突提示）、`src/renderer/overlay/README.md`、`tests/README.md`、`scripts/README.md`、`spikes/stage0/README.md`（补第二轮子命令表）。

### 仓库状态核对（本轮新增事实）

- 当前检出分支 `main`，HEAD = `f02e63756abbcdb507a9f5881dbff03fd68c845d`（`docs: align MVP UX and interaction decisions`），`origin/main` 与之一致（已推送）。
- **第二轮 spike 的代码与数据不在 `main` 上**：`spike/stage0` = `2593ac6d5bf1d6e39f829b62fff1931ca88adadb`（`spike: stage0 round 2 (WDA defaults, S-6/S-7/S-8, S-9 IME)`，`origin/spike/stage0` 同值，已推送）。因此 `main` 的 `spikes/stage0/src/` 只有第一轮 8 个 `.rs`（capture/excl/info/util/lens/main/overlay/wincap），`RESULTS.md` 只有第 1–8 节；第二轮 `zoom-math`、`track-probe`、`ipc-bench`、`overlay-window`、`ime-spike/` 与 `RESULTS.md` 第 9 节只在分支上。文档引用第二轮数据时已改为显式标注分支。
- 工作树中存在分支切换后残留的未跟踪产物：`spikes/stage0/target/`、`spikes/stage0/ime-spike/node_modules/`（根 `.gitignore` 与 `spikes/stage0/.gitignore` 已覆盖，不入库）。
- 本轮 git 事实由 `.git/HEAD`、`.git/packed-refs`、`.git/refs/**`、`.git/logs/HEAD` 直接读取核对：DSH 沙盒在本工作区无法执行 `pwsh`（`sandbox-local: windows-acl workspace grant failed: Win32Error: SetNamedSecurityInfoW failed (Win32 5): grantWrite(E:\Self_Projects\GuideSense)`），因此未运行 `git status`；需要 git 写操作（合并、提交、推送）时须先修复该沙盒权限或以 owner 本地终端执行。

### 尚未验证 / 需要 owner 参与

1. `spike/stage0` 第二轮成果如何并回 `main`（merge、fast-forward、或仅摘取 `RESULTS.md` 第 9 节与 `ime-spike` 源码）。
2. 人工目视项：居中放大镜观感与双光标、`overlay-demo` 观感、外部窗口捕获效果。
3. S-9 真实中文 IME 输入法与退出输入态后的底层前台焦点还原（自动化自测已过，需真机真输入法）。
4. S-2 会议软件整屏共享可见性（Teams / Zoom / 腾讯会议），含辅助窗口 `WDA_EXCLUDEFROMCAPTURE` 兼容性。
5. S-1 / S-3：升级到 build ≥ `26100.8038` 或 26H1 后复测排除列表与整屏端到端延迟。
6. S-4 提权（管理员）窗口上的覆盖与穿透、S-5 真实双屏与混合 DPI。
7. MSVC Build Tools 安装与 MSVC 最小链接验证（ADR-0005 回切条件）。
8. 第一个开发切片的技术落地待确认项：Rust↔TS 协议单一真相源方案、仓库工程布局（根 workspace vs 两个独立项目）、sidecar 崩溃时正在绘制标注的处理、Electron 与 `windows` crate 版本基线。

### 下一步

按 2026-12-26 已确定的第一个开发切片顺序推进：Electron 控制面 + Rust sidecar 骨架 + 命名管道 IPC + 托盘与总开关 `Ctrl+Alt+G` + 顶部居中工具条 + 局部放大镜（`WC_MAGNIFIER`，光标居中 280×210 / 1.75x），先跑通最小演示环，再做标注系统与整屏舞台能力门控骨架。开工前的对齐问题已在本轮向 owner 提出（问答卡）。

## 2026-12-28 开工前工程落地决策对齐（ADR-0006）

### 问答卡结论（owner 逐项选定，均为推荐项）

1. **遮挡误隐 → 前台归属门控**：sidecar 用 `GetForegroundWindow()` → `GetWindowThreadProcessId()` 与锚点宿主窗口 PID 比较，仅演示窗口在前台时推进失配计时；自家界面（工具条/设置/覆盖层/舞台/放大镜）与 IME 候选窗盖住锚点时保持原位不淡出。连续 2 次采样一致才切门控；无法判定归属（锁屏、会话切换、全屏独占）按“不在前台”保守处理。**已知限制明确接受**：无法区分第三方遮挡与内容消失，第三方遮挡仍淡出；不做弹层白名单，也不靠放宽超时（600–1000ms）掩盖问题。依据 S-8 实测：误隐后约 312ms 恢复。
2. **协议单一真相源 → Rust 定义 + ts-rs 生成**：`native/crates/gs-protocol` 内 `#[derive(TS)]` 导出到 `src/shared/protocol/generated/`（入库）；`cargo run -p gs-protocol --bin gen-ts` 生成，`scripts/check-protocol.ts` 重生成并 diff 做陈旧检查；二进制热路径记录用 `#[repr(C)]` + `size_of`/`align_of` 断言，TS 侧 `DataView` 偏移来自同一份生成常量，禁止手写第二份偏移表。
3. **sidecar 崩溃/重启 → 保留标注、锚点转“屏幕固定”**：控制面保留标注对象，按最后一次 `anchor.update` 的屏幕位置绘制、不透明度冻结（视图状态 `PINNED_SCREEN`，不是 sidecar 状态机的新状态）；重连后以最后位置重建 ROI 重匹配，成功走 `RECOVERING` 淡入，失败按门控后规则淡出；离线期间 `annotation.addAnchor/releaseAnchor/restoreAnchor` 排队重放（受 50 上限约束），`annotation.clear` / `session.end` 不排队立即生效；崩溃期间失配/宽限计时挂起。
4. **整屏舞台 → 现在就写能力门控骨架，本机走降级路径**：QI `IGraphicsCaptureSession7`（IID `bb91f61b-218a-587d-8580-2701a74c0525`）失败即发 `degrade(mirrorZoom, EXCLUSION_LIST_UNSUPPORTED)`、`Ctrl+Alt+Z` 置灰、落回放大镜 + 标注 + 光标特效。本机证据分三层：状态机/弹簧/夹取/IPC 走单元与数学原型（S-6 PASS）；渲染管线以“不排除自身”的模式在非共享场景自测（接受自污染，不作 S-1 证据）；S-1/S-2/S-3 端到端在 26100.8038+ / 26H1 真机补测。舞台窗口样式（有边框 vs 无边框）留到 M3 出对比截图目视确认。
5. **仓库与构建链**：`spike/stage0` 并回 `main` 后删旁支；单根 pnpm workspace（`src/main`、`src/preload`、`src/renderer/*`、`src/shared`）+ `native/` 为 Cargo workspace（`gs-sidecar` / `gs-protocol` / `gs-win`）；开发期 GNU、MSVC Build Tools 安装与最小链接 smoke 为 M1 并行任务；本会话 agent 沙箱 `pwsh` 不可用，`git`/`cargo`/`pnpm` 由 owner 执行，agent 给命令与预期输出并核对产物。

### 文档改动

- 新增 `docs/decisions/ADR-0006-mvp-engineering-alignment.md`（背景、5 项决策、正反后果、待验证项、备选方案）。
- `docs/ARCHITECTURE.md` → v0.3：新增 **7.3 遮挡与前台归属门控**、**9.2.1 协议单一真相源**、9.3 `annotation.*` 行补排队语义、9.4 补崩溃期 `PINNED_SCREEN` 语义；第 14 节新增/改写 4 行风险（协议漂移、S-8 遮挡误隐、崩溃观感、GNU DLL）；第 16 节目录职责改为 Cargo workspace 与 `src/shared/protocol/generated/`。
- `docs/PRD.md` → v0.2.2：FR-13 加“前台归属门控”条目；FR-14 加“补充语义（引擎崩溃不清空标注）”；§10.1 加第 8 条（规则已定、实现未验证）；§10.2 第 9/10 条标为已确定；状态行指向 ADR-0006。
- `docs/ROADMAP.md` → v0.2.1：M1 里程碑写入 workspace/Cargo 布局与 `check:protocol` 退出条件；M3 写入门控与 `PINNED_SCREEN`；前置准备加 MSVC 安装命令、命令执行分工、分支起点；待评估表加 6 行（5 项已定案 + 舞台窗口样式未定）。
- 关联文档范围改为 `ADR-0001` ~ `ADR-0006`。

### 并回 main 的可行性修正（重要，与问答选项需微调）

- 复核 `.git/logs/HEAD`：`main` = `f02e637`（parent `2f16877`）；`spike/stage0` = `2593ac6`（parent 也是 `2f16877`）。两侧自 `2f16877` 起**已分叉**，因此 `git merge --ff-only spike/stage0` 必然失败，“fast-forward 并回”不可原样执行。两种替代：
  - A（推荐）：`git merge --no-ff spike/stage0 -m "merge: bring stage0 round 2 spike into main"`，保留 spike 提交，`main` 历史上已有同类 merge（`cf87fa5`）。
  - B（线性历史）：`git switch spike/stage0 && git rebase main` 后 `git switch main && git merge --ff-only spike/stage0`。
- 预期冲突点：`spikes/stage0/RESULTS.md`（main 侧 §0–8 vs 分支侧新增 §9）。解决原则：以分支版本为准保留 §9，若 main 侧对同一文件另有措辞修订则手工合并；`docs/**` 若冲突保留 main 侧文档版本。
- 切分支前必须先提交本轮文档改动（工作树当前未提交）：

  ```text
  git add -A
  git commit -m "docs: sync MVP decisions across docs and add ADR-0006 engineering alignment"
  ```

### 第二轮问答卡（同日，补齐第一轮遗漏项）

- **版本基线（已定）**：锁定 spike 实测组合 **Electron `33.2.0` + `windows` crate `0.101.0`**（`ime-spike` 在 33.2.0 上透明置顶/穿透 + 模拟 IME 自测 12/12；第二轮 spike 的 `spikes/stage0/Cargo.toml` 为 `windows = "0.101.0"`；第一轮 smoke 曾用 `0.61.3`，不视为等价）。升级（含重跑 `overlay-window` / `ime-spike`）列为 **M4 发布前显式任务**，不做顺手升级。见 `ADR-0006` 决策 6。
- **开工命令交付方式（已定）**：写成 `docs/M1-bootstrap.md`，可逐块粘贴，含预期输出与失败排查表。
- **舞台窗口样式（已定：推迟）**：确认留到 M3 出对比截图目视定案，本机不做判定。
- 同轮修正：`ADR-0006` 决策 5、`docs/ROADMAP.md` 分支起点、`README.md:11`、`native/README.md`、`spikes/stage0/README.md` 中的 "fast-forward" 表述全部改为 `merge --no-ff`（原因见上一节）。

## 2026-12-28 第二轮边界对齐与执行分工修正（ADR-0007）

### 环境事实修正

- 本会话 `pwsh` 工具**已可用**（此前 `SetNamedSecurityInfoW failed: 5` 的结论作废）。agent 可直接跑 `git` / `cargo` / `pnpm` / `npm` 并自行核对输出，不再由 owner 代跑。据此**作废** `ADR-0006` 决策 5 的执行分工，以及 `docs/M1-bootstrap.md` 的“执行者 = owner”设定。
- 同一轮实测：`git` 2.61.0、`node` v24.14.1、`npm` 11.11.0、`rustc`/`cargo` 1.94.0（host `x86_64-pc-windows-gnu`，`D:\DevTools\Rust`）；**`pnpm` 未安装**（`The term 'pnpm' is not recognized`），M1 第一步需 `corepack enable pnpm`。
- 本轮改动此前只动了文档，未触碰 git 分支/依赖，因此不存在“已提交文档”的回归风险。

### 八项已定案（owner 逐项选定，全部为推荐项）

1. **缩放态标注绘制权**：倍率 >1.0x 时标注矢量由 **sidecar 舞台合成线程**绘制（与镜像同设备、同一视图变换、同一 `Present`，硬要求）；控制面只在 1.0x 下绘制；标注对象模型仍只在 `src/main/`。
2. **S-1 失败路线**：整屏舞台能力不满足 → **单窗口舞台 Plan B**（前台窗口捕获 + 舞台镜像，即“只放大前台窗口”）→ 再不行才退局部放大镜；Plan B 在 M2 与整屏路线同时实现。
3. **捕获会话生命周期**：会话按视图状态懒建（`ZOOM_IN` 创建、`IDLE` 释放），D3D11 设备 + 纹理池 + 共享纹理常驻；预算按下侧键到舞台首帧 ≤150ms；S-3 不达标则保留会话并以功耗证据驱动自动化决策。
4. **spike 代码去留**：**迁移改造进 `native/`**（lens-demo→放大镜、track-probe→跟踪模块与夹具、overlay-window/ime-spike→窗口层、zoom-math→视图状态机、ipc-bench→协议基准、plan-b→舞台 Plan B）；迁移后删除 spike 内重复实现入口，`spikes/stage0/` 冻结为结论存档，产品构建不依赖 `spikes/`。
5. **执行分工**：见上“环境事实修正”；agent 不 push、不 `reset --hard`、不 `clean`、不写仓库外路径；系统级安装与不可逆动作（MSVC Build Tools）仍需 owner 点头。
6. **协议与配置 payload**：事件一律单调 `seq`；`view.frame` 只携带当前缩放态需要的字段；`config.update` 为**全量快照**（含未变更项，重连后同样全量）；新增 `annotation.render.sync`（进入 `ZOOM_IN` 前全量下发，回 1.0x 后撤销）；日志写 `%LOCALAPPDATA%\GuideSense\logs\`，`electron.log` / `sidecar.log` 各自轮转保留 5 个，不落屏幕或标注内容。
7. **测试分层**：自动化门 = Rust 纯函数单测 + TS 单元（vitest）+ 少量进程级集成（握手/心跳/重连重放/全量下发/绘制权来回切换）；**不进自动化门**（手工清单）= golden 图像、会议可见性、真实中文 IME、双屏混合 DPI、端到端帧时间回归。
8. **支持面与安装形态**：MVP 对外支持面 **Windows 11 x64**（Win10 不承诺、只验证不崩不坏）；NSIS **per-user**（免管理员）；开机自启设置项 `launchAtLogin` 默认 false；MVP 不签名。

### 文档落地范围

- `docs/ARCHITECTURE.md` → v0.4（§1.2 原则 6/7、§2.2 表、§3.1/3.2/3.3、§4.1/4.2、§6.1 Plan B、§8.2 状态机、§9.3 通道表、§10 日志与安装、§11 降级表、§13.1 首帧指标、**新增 §13.4 测试分层**、§14 新增 5 行风险、§15 spike 复用、§16 目录表）。
- `docs/PRD.md` → v0.3（§4 支持面/安装/自启、FR-05 懒建与首帧、FR-14 五条规则、FR-17 快照与日志、NFR-01、新增 NFR-08、§10.1 第 9–10 项、§10.2 第 11–16 项）。
- `docs/ROADMAP.md` → v0.3（前置准备执行分工与 pnpm 缺口、设备 Win11、S-1 与 S-3 摘要、M1–M5 条目、待评估表 6 行）。
- `docs/M1-bootstrap.md` → v0.2（执行者改 agent、pnpm 缺口、测试骨架、根 `package.json` 加 `test` 脚本、§9 验证清单加测试、spike 迁移条目）。
- `README.md`、`native/README.md`、`scripts/README.md`、`spikes/stage0/README.md`、`src/README.md`、`src/main/README.md`、`src/renderer/overlay/README.md`、`tests/README.md` 同步；新增 `docs/decisions/ADR-0007-m1-boundary-alignment.md`。

### 下一步（命令由 agent 执行）

1. 提交本轮文档改动。
2. `git merge --no-ff spike/stage0` 并回 `main`，冲突时保留双方章节并目视核对 `RESULTS.md` 第 8/9 节都在；随后 `git branch -d spike/stage0`（远端分支删除待 owner 确认）。
3. `corepack enable pnpm`。
4. `git switch -c m1/skeleton`，按 `docs/M1-bootstrap.md` 建骨架：pnpm workspace + tsconfig references → `native/` Cargo workspace（`gs-protocol` / `gs-win` / `gs-sidecar`）→ ts-rs 生成链与陈旧检查 → vitest + cargo test 分层骨架 → Electron 三窗口与托盘 → `GSIP/v1` 握手心跳 → 全局钩子与 `Ctrl+Alt+G` 端到端最小环。
5. 人工目视与真机补测清单不变（见“尚未验证 / 需要 owner 参与”第 2–7 条），新增两项观察：缩放态与 1.0x 态标注样式一致性、首帧延迟实测。
