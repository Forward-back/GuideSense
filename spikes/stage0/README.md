# GuideSense Stage 0 Spike

阶段 0 技术验证程序（单个 Rust 可执行文件，无 MSVC 依赖）。用于在目标机器上验证 GuideSense 依赖的 Windows 捕获与叠加能力：

| 子命令 | 作用 |
| --- | --- |
| `info` | 打印 OS 版本/build/UBR、显示器列表与分辨率、DPI/缩放、GPU 适配器；探测 WGC 主屏捕获是否可用；运行时 QueryInterface 探测 `IDisplayGraphicsCaptureSession`（窗口排除列表 API） |
| `capture-probe` | WGC `CreateForMonitor` 捕获主显示器，统计帧率与帧间隔，保存首帧 BMP 到 `out/` |
| `lens-demo` | Magnification API（`WC_MAGNIFIER`）创建跟随光标的局部放大镜（默认 220×160、2x），排除自身避免反馈 |
| `overlay-demo` | 全屏透明置顶、不抢焦点、点击穿透的覆盖层，绘制跟随光标的环与点击波纹 |
| `window-capture-demo` | （可选）WGC `CreateForWindow` 捕获测试窗口，经 D3D11 着色器放大渲染到置顶窗口，统计帧间隔与更新到帧的延迟 |

所有会创建窗口/捕获的子命令都支持 `--seconds N` 自动退出（lens / overlay / window-capture 还支持按 `Esc` 提前退出）。进程退出或异常终止时系统会销毁其窗口；本程序不调用 `ClipCursor` / `SetCapture` 等会残留输入状态的 API。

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

# 3) 局部放大镜（默认 8 秒，Esc 可提前退出）
timeout 25 $BIN lens-demo --seconds 8
#    可选：--zoom <1..8>（默认 2）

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

## 关于整屏防自捕获（窗口排除列表 API）

- 接口：`IDisplayGraphicsCaptureSession`（`Windows.Graphics.Capture`），IID `bb91f61b-218a-587d-8580-2701a74c0525`；`SetWindowExclusionList(IIterable<WindowId>)` / `GetWindowExclusionList()`。
- 随 Windows SDK `10.0.26100.8038`（2026-03）发布，要求 Win11 24H2 ≥ `26100.8038` 或 26H1 servicing；本机为 `26100.6725`，低于门槛。
- `windows` crate `0.101.0` 没有该接口的生成绑定；`src/excl.rs` 仅按 IID 手工定义接口用于 QueryInterface 探测。
- `info` 在真实创建的 `GraphicsCaptureSession` 上执行 `QueryInterface(IID bb91f61b-...)`，本机返回 `0x80004002 E_NOINTERFACE`（同时标注 `os_build_below_26100.8038`），输出 `DISPLAY_CAPTURE_EXCLUSION=unsupported`。
- 因此本 spike **没有**启用整屏捕获排除列表；现有 demo 用 `WDA_EXCLUDEFROMCAPTURE` 与 `MagSetWindowFilterList` 规避自身反馈，未在会议共享场景下验证。

详细测试数据与结论见 [RESULTS.md](RESULTS.md)。
