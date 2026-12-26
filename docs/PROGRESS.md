# GuideSense 进度记录（PROGRESS）

| 项目 | 内容 |
| --- | --- |
| 文档版本 | v0.6 |
| 更新日期 | 2026-12-26 |
| 关联文档 | `docs/ROADMAP.md`、`docs/ARCHITECTURE.md`、`README.md`、`docs/decisions/ADR-0005-stage0-gnu-toolchain-fallback.md` |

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


