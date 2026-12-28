# GuideSense Stage 0 Spike

阶段 0 技术验证程序（单个 Rust 可执行文件，无 MSVC 依赖）。用于在目标机器上验证 GuideSense 依赖的 Windows 捕获与叠加能力：

| 子命令 | 作用 |
| --- | --- |
| `info` | 打印 OS 版本/build/UBR、显示器列表与分辨率、DPI/缩放、GPU 适配器；探测 WGC 主屏捕获是否可用；运行时 QueryInterface 探测 `IDisplayGraphicsCaptureSession`（窗口排除列表 API） |
| `capture-probe` | WGC `CreateForMonitor` 捕获主显示器，统计帧率与帧间隔，保存首帧 BMP 到 `out/` |
| `lens-demo` | Magnification API（`WC_MAGNIFIER`）局部放大镜（默认 220×160、2x）：默认以光标为中心，源区域随光标居中，靠近屏幕边缘时夹取并保持光标锚定；可选偏移模式与光标显示模式，排除自身避免反馈 |
| `overlay-demo` | 全屏透明置顶、不抢焦点、点击穿透的覆盖层，绘制跟随光标的环与点击波纹 |
| `window-capture-demo` | （可选）WGC `CreateForWindow` 捕获测试窗口，经 D3D11 着色器放大渲染到置顶窗口，统计帧间隔与更新到帧的延迟 |

第二轮 spike（S-6/S-7/S-8/S-9 与默认可见性对齐）在 **`spike/stage0` 分支**，提交 `2593ac6`（已推送 origin，尚未并回 `main`），因此 `main` 上看不到下列文件：

| 子命令 / 目录 | 作用 | 对应 spike |
| --- | --- | --- |
| `zoom-math` | 整屏缩放状态机与弹簧插值的纯数学原型（闭式 2 阶、7 个单元测试）；推荐 `f=10Hz ζ=1.0` | S-6 |
| `track-probe` | 96×96 锚点 + 金字塔 ZNCC + 运动自适应 ROI 的跟踪精度/性能，含真实 WGC 前台窗口捕获 | S-8 |
| `ipc-bench` | 命名管道 `GSIP/v1` 握手、往返延迟、批量吞吐、崩溃/挂起检测与重启 | S-7 |
| `overlay-window` | 置顶、不抢焦点、可切换点击穿透的窗口能力验证 | S-4 |
| `ime-spike/`（Node/Electron） | Electron 透明置顶覆盖层的中文 IME 输入态与焦点行为原型（Electron 33.2.0） | S-9 |
| `plan-b-per-window-zoom` | 单窗口舞台 Plan B：WGC `CreateForWindow` + D3D11 放大渲染到置顶窗口，验证整屏路线失败时的降级呈现 | S-1 备选路线（`spike/stage0` 分支） |

第二轮结果数据见该分支 `spikes/stage0/RESULTS.md` 第 9 节；`main` 上的 `RESULTS.md` 只覆盖第一轮（第 1–8 节），并回时该文件是唯一预期冲突点（保留 §9）。本分支的 `lens-demo`/`overlay-demo` 默认已改为**不设置** `WDA_EXCLUDEFROMCAPTURE`（会议共享可见），`--exclude` 保留为对照开关。

所有会创建窗口/捕获的子命令都支持 `--seconds N` 自动退出（lens / overlay / window-capture 还支持按 `Esc` 提前退出）。进程退出或异常终止时系统会销毁其窗口；本程序不调用 `ClipCursor` / `SetCapture` 等会残留输入状态的 API。

## 状态（2026-12-28）

**冻结为结论存档**（ADR-0007 决策 4）：本目录不再新增 spike、不再演进；产品构建不依赖本目录。代码在 M2/M3 开工时**迁移改造**进 `native/`（`lens-demo` → `gs-win` 放大镜、`track-probe` → `gs-win` 跟踪模块与测试夹具、`overlay-window`/`ime-spike` → `gs-win` 窗口层与 Electron 覆盖层、`zoom-math` → 视图状态机、`ipc-bench` → `gs-protocol` 帧编码与基准、`plan-b-per-window-zoom` → 舞台 Plan B）。迁移完成后删除 spike 内的重复实现入口，本目录保留 `RESULTS.md` 的数据与结论作为依据。

## 环境前置

- Windows 11 24H2（本机为 `26100.6725`；注册表 `ProductName` 仍显示 Windows 10 Pro，属正常旧字段）。
- Rust GNU 工具链：`stable-x86_64-pc-windows-gnu`（本机 `rustc 1.100.1`，装在 `D:\DevTools\Rust`），不安装 MSVC。
- 依赖 crate 已通过 USTC 镜像拉取到本地 Cargo registry（`windows 0.101.0`）；使用 `--offline` 构建。
- 不修改系统代理、注册表或全局配置。

Git Bash：

```sh
export RUSTUP_HOME=/d/DevTools/Rust/rustup
export CARGO_HOME=/d/DevTools/Rust/cargo
export NO_PROXY=mirrors.ustc.edu.cn
cd spikes/stage0
/d/DevTools/Rust/cargo/bin/cargo +stable-x86_64-pc-windows-gnu build --offline
```

PowerShell：

```powershell
$env:RUSTUP_HOME="D:\DevTools\Rust\rustup"
$env:CARGO_HOME="D:\DevTools\Rust\cargo"
$env:NO_PROXY="mirrors.ustc.edu.cn"
cd E:\Self_Projects\GuideSense\spikes\stage0
& "D:\DevTools\Rust\cargo\bin\cargo.exe" +stable-x86_64-pc-windows-gnu build --offline
```

产物：`spikes/stage0/target/debug/guidesense-stage0-spike.exe`。

## 运行

以下命令在 `spikes/stage0/` 下执行（Git Bash）。`timeout` 是兜底，防止手工中断；正常会按 `--seconds` 自动退出。

```sh
BIN=./target/debug/guidesense-stage0-spike.exe

# 1) 环境信息 + WGC / 排除列表 API 探测
timeout 30 $BIN info

# 2) WGC 主屏捕获基准（默认 5 秒）
timeout 30 $BIN capture-probe --seconds 5
#    可选：--out <dir>（默认 out）、--adapter <n>、--buffers <1..16>、--cursor
#    首帧保存到 out/capture-probe-first-frame.bmp（已在 .gitignore 中忽略）

# 3) 局部放大镜（默认 8 秒，Esc 可提前退出；默认光标居中）
timeout 25 $BIN lens-demo --seconds 8
#    可选：--zoom <1..8>（默认 2）
#    可选：--offset dx,dy（切回偏移模式，如 --offset 24,24；默认居中）
#    可选：--cursor-mode magnified|system|both（居中默认 magnified；偏移默认 system）
#    可选：--no-exclude（跳过 WDA_EXCLUDEFROMCAPTURE，对照测试用）

# 4) 全屏点击穿透覆盖层（默认 8 秒，Esc 可提前退出）
timeout 25 $BIN overlay-demo --seconds 8

# 5) 可选：窗口捕获 + D3D11 放大渲染（默认 8 秒，Esc 可提前退出）
timeout 25 $BIN window-capture-demo --seconds 8
#    可选：--window-title "<标题>" 改为捕获外部窗口（默认捕获内置 480×270 动画测试窗口）

# 帮助
$BIN help
```

注意：

- 程序启动时调用 `SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2)`，因此坐标/分辨率为物理像素（本机 1920×1080、120 DPI、125% 缩放）。
- 启动时调用 `timeBeginPeriod(1)`，退出前 `timeEndPeriod(1)`。
- `lens-demo` / `overlay-demo` / `window-capture-demo` 的宿主窗口使用 `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`，避免被 WGC 捕获到；`lens-demo` 另外用 `MagSetWindowFilterList(MW_FILTERMODE_EXCLUDE)` 把放大镜自身排除在放大源之外，防止反馈。

## 局部放大镜行为（`lens-demo`）

- **默认居中**：220×160 宿主窗口以光标为中心（`x = cursor.x - 110`，`y = cursor.y - 80`）；放大源矩形为 `220/zoom × 160/zoom`（默认 2x 即 110×80），同样以光标为中心，因此光标位于放大镜中心，观众视线落点即放大内容。每帧通过 `MagSetWindowSource` 更新源区域（输出 `LENS_*` 调试行）。
- **屏幕边缘夹取**：窗口夹在光标所在显示器的工作区（`rcWork`）内；若光标位于任务栏等非工作区（`rcWork` 之外），则改用该显示器范围（`rcMonitor`）夹取，保证光标仍在放大镜内。居中模式下的源矩形按“光标锚定”换算：`source.left = cursor.x - round((cursor.x - window.x) / zoom_x)`（纵向同理，`zoom_x = host_w / src_w`），即光标下的内容始终映射到光标在窗口中的实际位置；窗口被夹取时源矩形随之平移，仍落在显示器范围内，不出现黑边或源错位。
- **调试输出**：首次更新、居中/夹取状态切换及每 120 tick 打印 `LENS_POS=(x,y) LENS_CENTER=(cx,cy) LENS_CURSOR=(cx,cy) LENS_CENTERED=true|false LENS_CURSOR_OFFSET=(dx,dy) LENS_SOURCE=(l,t,r,b)`。`LENS_CURSOR_OFFSET` 为“窗口中心 − 光标”：居中且未夹取时为 `(0,0)`、`LENS_CENTERED=true`；边缘夹取时为实际偏移（例如底边 `(0,-43)`、左边 `(1,0)`）。退出时汇总 `LENS_LAST_*`、`LENS_UPDATES_CENTERED`、`LENS_UPDATES_OFF_CENTER`。
- **偏移模式（可选）**：`--offset dx,dy`（如 `--offset 24,24`）恢复旧行为：窗口位于光标右下方偏移处（越界时翻转并钳制到工作区），源矩形仍以光标为中心。默认仍为居中，`--offset` 仅作可选/对照。
- **光标显示与双光标**：
  - `--cursor-mode magnified`（居中模式默认）：`WC_MAGNIFIER` 子窗口带 `MS_SHOWMAGNIFIEDCURSOR` 样式，在镜内显示放大后的系统光标；同时调用 `MagShowSystemCursor(FALSE)`，按文档隐藏未放大的系统光标（对 `WC_MAGNIFIER` 不影响放大光标），避免真实光标与放大光标重叠成双影。这是“单个放大光标”模式；实际观感/无双影需目视确认（见 RESULTS 未完成项）。
  - `--cursor-mode system`（偏移模式默认）：不带 `MS_SHOWMAGNIFIEDCURSOR`，调用 `MagShowSystemCursor(TRUE)` 保留真实系统光标，镜内不绘制放大光标（依赖系统光标）。
  - `--cursor-mode both`：两者同时显示，仅用于对照观察双光标现象。
  - 退出前恢复 `MagShowSystemCursor(TRUE)`，再 `MagUninitialize`（输出 `MAG_SHOW_SYSTEM_CURSOR_RESTORE`、`MAG_UNINITIALIZE=done`）。

## 关于整屏防自捕获（窗口排除列表 API）

- 接口：`IDisplayGraphicsCaptureSession`（`Windows.Graphics.Capture`），IID `bb91f61b-218a-587d-8580-2701a74c0525`；`SetWindowExclusionList(IIterable<WindowId>)` / `GetWindowExclusionList()`。
- 随 Windows SDK `10.0.26100.8038`（2026-03）发布，要求 Win11 24H2 ≥ `26100.8038` 或 26H1 servicing；本机为 `26100.6725`，低于门槛。
- `windows` crate `0.101.0` 没有该接口的生成绑定；`src/excl.rs` 仅按 IID 手工定义接口用于 QueryInterface 探测。
- `info` 在真实创建的 `GraphicsCaptureSession` 上执行 `QueryInterface(IID bb91f61b-...)`，本机返回 `0x80004002 E_NOINTERFACE`（同时标注 `os_build_below_26100.8038`），输出 `DISPLAY_CAPTURE_EXCLUSION=unsupported`。
- 因此本 spike **没有**启用整屏捕获排除列表；现有 demo 用 `WDA_EXCLUDEFROMCAPTURE` 与 `MagSetWindowFilterList` 规避自身反馈，未在会议共享场景下验证。

详细测试数据与结论见 [RESULTS.md](RESULTS.md)。

