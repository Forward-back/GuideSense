# Stage 0 Spike Results

记录日期：2026-12-23。所有数字均来自本机实际运行输出（debug 构建，`cargo build --offline`，`stable-x86_64-pc-windows-gnu` / rustc 1.100.1），未做美化或推测。

测试环境：

- OS：Windows 11 24H2，版本 `10.0.26100.6725`（注册表 `ProductName` 仍为 "Windows 10 Pro"，属旧字段）。
- 显示器：1 台，`\\.\DISPLAY1`，1920×1080 @ 144Hz，有效 DPI 120（缩放 125%）。
- GPU：NVIDIA GeForce RTX 4060 Laptop GPU（GPU[0]，挂载 `\\.\DISPLAY1`）、AMD Radeon 780M Graphics（GPU[1]）、Microsoft Basic Render Driver（软件）。
- 程序启动时设置 `PER_MONITOR_AWARE_V2` 与 `timeBeginPeriod(1)`。

---

## 0. 总览

| Spike | 目标 | 结论 |
| --- | --- | --- |
| `info` | 环境信息 + WGC 可用性 | **PASS** |
| `info` 中 `IDisplayGraphicsCaptureSession` 探测 | 运行时验证窗口排除列表 API | **BLOCKED**（本机 build 低于门槛，QI 返回 `E_NOINTERFACE`） |
| `capture-probe` | WGC 主屏捕获基准 | **PASS** |
| `lens-demo` | `WC_MAGNIFIER` 局部放大镜（默认光标居中） | **PASS**（自动化；旧版人工初测未发现大问题，居中改版已复测、目视待 owner） |
| `overlay-demo` | 置顶点击穿透覆盖层 | **PASS**（自动化；人工初测未发现大问题） |
| `window-capture-demo`（可选） | 窗口捕获 + D3D11 放大渲染 | **PASS**（自动化；人工初测未发现大问题，外部窗口/目视待 owner） |
| 第二轮：WDA 默认对齐（`lens-demo`/`overlay-demo`/viewer） | 默认不设 WDA（会议共享可见），`--exclude` 对照 | **PASS**（见 9.1） |
| 第二轮：S-6 `zoom-math` | 光标锚定缩放状态机/弹簧/约束仿真 | **PASS**（推荐 f=10Hz ζ=1.0，见 9.2） |
| 第二轮：S-8 `track-probe` | 模板跟踪核心 + 合成基准 + WGC 自建窗口观测 | **PASS**（合成 7 场景 + 30/50 锚点 + WGC，见 9.3） |
| 第二轮：S-7 `ipc-bench` | 命名管道握手/RTT/吞吐/崩溃恢复 | **PASS**（RTT p95 19.4µs，0 残留，见 9.4） |
| 第二轮：S-9 `ime-spike` | Electron 透明覆盖层 IME/焦点原型 | **部分 PASS**（自测 12/12；真实 IME/底层焦点恢复待人工，见 9.5） |

---

## 1. `info` — 环境信息与 API 探测

命令：

```sh
timeout 30 ./target/debug/guidesense-stage0-spike.exe info
```

实际关键输出（2026-12-23）：

```text
WINDOWS_PRODUCT=Windows 10 Pro (Professional)
WINDOWS_DISPLAY_VERSION=24H2
WINDOWS_VERSION=10.0.26100.6725
OS_BUILD_BELOW_26100_8038=true
--- displays ---
DISPLAY_COUNT=1
DISPLAY[0] name="\\.\DISPLAY1" (primary) rect=(0, 0) 1920x1080 mode=1920x1080@144Hz dpi=120x120 scale=1.25x
--- gpus ---
GPU[0] name="NVIDIA GeForce RTX 4060 Laptop GPU" vendor=0x10DE device=0x28E0 vram_mb=7957 dedicated_sys_mb=0 shared_mb=7778 software=false
GPU[0].OUTPUT[0] name="\\.\DISPLAY1" attached=true rect=(0, 0) 1920x1080
GPU[1] name="AMD Radeon 780M Graphics" vendor=0x1002 device=0x15BF vram_mb=420 dedicated_sys_mb=0 shared_mb=7778 software=false
GPU[2] name="Microsoft Basic Render Driver" vendor=0x1414 device=0x008C vram_mb=0 dedicated_sys_mb=0 shared_mb=7778 software=true
--- wgc probe ---
WGC_IS_SUPPORTED=true
D3D11_DEVICE=ok
WGC_MONITOR_ITEM=ok size=1920x1080
WGC_SESSION=ok (Direct3D11CaptureFramePool + CreateCaptureSession)
DISPLAY_CAPTURE_EXCLUSION=unsupported
DISPLAY_CAPTURE_EXCLUSION_REASON=QueryInterface(IID bb91f61b-218a-587d-8580-2701a74c0525) failed: 0x80004002 不支持此接口 [E_NOINTERFACE]
OS_BUILD_BELOW_MIN=os_build_below_26100.8038
DISPLAY_CAPTURE_EXCLUSION_PROBE=runtime_qi_attempted
```

结论：

- **PASS**：OS 版本/UBR、显示器、DPI/缩放、GPU、WGC 支持与主屏 `GraphicsCaptureItem`/`GraphicsCaptureSession` 创建均取得。
- 显示器实际 1920×1080、125% 缩放；WGC 主屏 item size 为 1920×1080（物理像素）。`D3D11CreateDevice` 默认适配器（GPU[0] RTX 4060）即挂载 `\\.\DISPLAY1` 的适配器。
- `IDisplayGraphicsCaptureSession`（IID `bb91f61b-218a-587d-8580-2701a74c0525`）：**BLOCKED**。已在真实 capture session 上做运行时 `QueryInterface`，返回 `0x80004002 E_NOINTERFACE`；本机 build `26100.6725` 低于 API 要求的 `26100.8038`。`windows` 0.101.0 无该接口绑定，按 IID 手工定义接口仅用于 QI 探测。**未调用 `SetWindowExclusionList`，未启用整屏防自捕获。**

---

## 2. `capture-probe` — WGC 主屏捕获基准

命令：

```sh
timeout 30 ./target/debug/guidesense-stage0-spike.exe capture-probe --seconds 5
```

实际关键输出（一次代表性运行）：

```text
capture-probe: seconds=5.0 out_dir=out adapter=default buffers=2 cursor_capture=false
D3D11_DEVICE=ok
WGC_ITEM=ok size=1920x1080
CURSOR_CAPTURE_ENABLED=false
BORDER_REQUIRED=false (accepted)
CAPTURE_STARTED=ok
FRAME_SIZE=1920x1080
ELAPSED_S=5.000
FRAME_COUNT=236
FPS_ACTUAL=47.20
FIRST_FRAME_MS=12.83
FRAME_INTERVAL_MS min=16.08 avg=21.22 p95=21.59 max=127.82 (n=235)
SNAPSHOT_BMP=out\capture-probe-first-frame.bmp (1920x1080, 8294400 bytes)
CAPTURE_PROBE_RESULT=PASS
```

多次 5 秒运行的范围（5 次）：`FRAME_COUNT` 232–242，`FPS_ACTUAL` 46.4–48.0，`FIRST_FRAME_MS` 6.4–15.4，帧间隔 avg 20.8–21.5 ms、p95 21.3–22.3 ms、min 15.6–17.1 ms，max 在 22.5–127.8 ms 之间波动（个别运行有 ~80–128 ms 的离群值）。`SetIsCursorCaptureEnabled(false)` 生效（读回 `CURSOR_CAPTURE_ENABLED=false`）；`SetIsBorderRequired(false)` 被接受（未观察到权限错误）。

补充对比实验（各 `--seconds 3`，均为 ~144–145 帧 / ~48 fps，未改变结论）：

- `--cursor`（开启光标捕获）：47.99 fps；
- `--buffers 3` / `--buffers 4`：48.32 fps；
- `--adapter 0`（RTX 4060）：47.99 fps；`--adapter 1`（Radeon 780M）：45.80 fps。

首帧 BMP 已程序化校验：`BM` 头、1920×1080、32bpp、文件 8,294,454 字节，抽样像素含真实桌面内容（非黑帧）。BMP 位于 `out/`（已 gitignore，不提交）。

结论：**PASS**。5 秒收到 232–242 帧（≥100 帧要求满足），帧间隔稳定在 ~21 ms 附近。

观察（未定位根因，列为后续调查项）：

- 本机主屏 144 Hz，但 WGC 主屏捕获稳定在 ~48 fps（帧间隔 ~20.8 ms ≈ 3 个刷新周期），屏幕静止/有动画、不同适配器、缓冲数、光标捕获开关均无明显变化。
- 个别运行出现 ~80–128 ms 的最大帧间隔离群值。

---

## 3. `lens-demo` — `WC_MAGNIFIER` 局部放大镜（默认光标居中）

> 2026-12-24 按 owner 反馈改版：旧版把放大镜固定在光标右下方 (+24, +24)，观众盯光标时会看错位置；现默认改为**光标居中**（`mode=center`），`--offset dx,dy` 保留为可选偏移模式。

命令（默认居中原型）：

```sh
timeout 20 ./target/debug/guidesense-stage0-spike.exe lens-demo --seconds 4
timeout 15 ./target/debug/guidesense-stage0-spike.exe lens-demo --offset 24,24 --seconds 2
```

居中改版复测关键输出（2026-12-24，debug 构建）：

```text
lens-demo: seconds=4.0 size=220x160 zoom=2x mode=center offset=0,0 cursor_mode=magnified no_exclude=false
LENS_HOST_SIZE=220x160 ZOOM=2 LENS_MODE=center LENS_OFFSET=(0,0) LENS_CURSOR_MODE=magnified
LENS_HOST_EXSTYLE=0x080800A8 layered=true transparent=true noactivate=true topmost=true
LAYERED_ATTRS=ok (alpha=255)
WDA_EXCLUDEFROMCAPTURE=ok
LENS_MAGNIFIER_HWND=0x25006C (class=Magnifier, MS_SHOWMAGNIFIEDCURSOR=true)
MAG_SET_TRANSFORM=true
MAG_FILTER_EXCLUDE_SELF=true
LENS_POS=(637,696) LENS_CENTER=(747,776) LENS_CURSOR=(747,776) LENS_CENTERED=true LENS_CURSOR_OFFSET=(0,0) LENS_SOURCE=(692,736,802,816)
LENS_TICKS=159
LENS_CURSOR_UPDATES=83
LENS_UPDATES_CENTERED=83
LENS_UPDATES_OFF_CENTER=0
LENS_LAST_POS=(23,560) LENS_LAST_CURSOR=(133,640) LENS_LAST_CENTERED=true LENS_LAST_CURSOR_OFFSET=(0,0) LENS_LAST_SOURCE=(78,600,188,680)
MAG_SET_SOURCE ok=158 failed=0
LENS_EXIT_REASON=timeout
LENS_CLICK_THROUGH_WINDOWFROMPOINT=true
LENS_FOREGROUND_UNCHANGED=true
LENS_STOLE_FOCUS=false
LENS_RESIDUAL_WINDOW=false
LENS_DEMO_RESULT=PASS
MAG_SHOW_SYSTEM_CURSOR_RESTORE=true
MAG_UNINITIALIZE=done
```

偏移模式回归（`--offset 24,24 --seconds 2`）：

```text
LENS_MODE=offset LENS_CURSOR_MODE=system
LENS_POS=(143,664) LENS_CENTER=(253,744) LENS_CURSOR=(119,640) LENS_CENTERED=false LENS_CURSOR_OFFSET=(134,104) LENS_SOURCE=(64,600,174,680)
LENS_TICKS=80 LENS_CURSOR_UPDATES=51 LENS_UPDATES_CENTERED=0 LENS_UPDATES_OFF_CENTER=51
MAG_SET_SOURCE ok=79 failed=0
LENS_CLICK_THROUGH_WINDOWFROMPOINT=true LENS_STOLE_FOCUS=false LENS_RESIDUAL_WINDOW=false LENS_DEMO_RESULT=PASS
```

说明：

- 宿主窗口：`WS_POPUP` + `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW`（`SW_SHOWNOACTIVATE`），`SetLayeredWindowAttributes(LWA_ALPHA, 255)`；子窗口 `WC_MAGNIFIER` 220×160，`MAGTRANSFORM` 2x。居中模式下子窗口带 `MS_SHOWMAGNIFIEDCURSOR`（镜内显示放大后的系统光标），并隐藏未放大的系统光标以避免双光标；偏移模式默认保留系统光标（`--cursor-mode system`）。
- 防反馈：`SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)=ok` + `MagSetWindowFilterList(MW_FILTERMODE_EXCLUDE, host)=true`。
- 位置与边缘：默认窗口以光标为中心（`LENS_CENTERED=true`、`LENS_CURSOR_OFFSET=(0,0)`）；靠近屏幕边缘时窗口夹取到显示器工作区/范围并调整 `MagSetWindowSource`，保持光标下的内容映射到光标实际位置（README 有换算公式与示例）。偏移模式 `--offset dx,dy` 保留旧行为。
- 自动化验证：居中/偏移两种模式均 `LENS_DEMO_RESULT=PASS`；`MagSetWindowSource` 成功（居中 158/158，偏移 79/79），`WindowFromPoint` 点击穿透 true，未抢焦点，退出后无残留窗口；`MAG_SHOW_SYSTEM_CURSOR_RESTORE=true`。
- 计时 tick 约 40 Hz（`SetTimer(16ms)`）。
- 旧版首轮数据（偏移模式 8s：318 ticks / 166 updates / source 317 ok）仅作历史参考，已被上述居中改版替代。

结论：**PASS**（自动化检查，居中与偏移均通过）。**居中版目视复测（放大镜视觉、双光标、边缘夹取观感）仍待 owner 确认**；旧版人工初测未发现大问题，但指出了偏移导致的视线错位问题，故做此改版。

---

## 4. `overlay-demo` — 置顶点击穿透覆盖层

命令：

```sh
timeout 25 ./target/debug/guidesense-stage0-spike.exe overlay-demo --seconds 8
```

实际关键输出：

```text
overlay-demo: seconds=8.0
VIRTUAL_SCREEN=(0, 0) 1920x1080
OVERLAY_EXSTYLE=0x080800A8 layered=true transparent=true noactivate=true topmost=true toolwindow=true
OVERLAY_STYLE=0x84000000 popup=true
LAYERED_ATTRS=ok colorkey=0x030201 alpha=0 flags=0x1 colorkey_flag=true
WDA_EXCLUDEFROMCAPTURE=ok
TIMER_ID=1
OVERLAY_TICKS=314 PAINTS=198 CURSOR_UPDATES=197 RIPPLES=0
OVERLAY_EXIT_REASON=timeout
OVERLAY_CLICK_THROUGH_WINDOWFROMPOINT=true
OVERLAY_FOREGROUND_UNCHANGED=true
OVERLAY_STOLE_FOCUS=false
OVERLAY_RESIDUAL_WINDOW=false
OVERLAY_DEMO_RESULT=PASS
```

说明：

- 全屏（虚拟屏幕 1920×1080）`WS_POPUP` + `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW`，`SetLayeredWindowAttributes(COLORKEY, LWA_COLORKEY)` 色键透明；GDI 内存 DC 双缓冲绘制：跟随光标的双层环 + 中心点、点击（`GetAsyncKeyState(VK_LBUTTON)` 上升沿）触发 0.5 s 扩散波纹、左上角说明文字。
- 自动化验证：窗口样式读回正确、色键生效、定时器与重绘运行（314 ticks、198 paints、光标更新 197 次）、`WindowFromPoint` 在光标处命中下层窗口（点击穿透 true）、未抢焦点/前台未变、到点自动退出、无残留窗口。
- 本次运行 `RIPPLES=0`（期间无鼠标按下）；较早一次 8 秒运行记录到 `RIPPLES=3`（波纹绘制路径被触发过）。“点击穿透后下层窗口真正收到点击”和视觉效果需人工确认（见下）。

结论：**PASS**（自动化检查）。目视与交互验证待 owner。

---

## 5. `window-capture-demo`（可选）— 窗口捕获 + D3D11 放大渲染

命令：

```sh
timeout 25 ./target/debug/guidesense-stage0-spike.exe window-capture-demo --seconds 8
```

实际关键输出：

```text
window-capture-demo: seconds=8.0 target=built-in animated test window 480x270
D3D11_DEVICE=ok
TARGET_WINDOW=own hwnd=0x8D06E2 size=480x270
TARGET_INITIAL_PAINTS=12
WGC_CREATE_FOR_WINDOW=ok size=480x270
VIEWER_WINDOW=ok hwnd=0x3B0760 pos=(1240,40) size=640x360
SWAPCHAIN=ok 640x360 format=B8G8R8A8_UNORM effect=DISCARD
SHADERS=ok vs_5_0/ps_5_0 (D3DCompile at runtime)
CAPTURE_STARTED=ok handler=FrameArrived(pool=2 buffers, B8G8R8A8)
EXIT_REASON=timeout
FRAME_COUNT=300
FIRST_FRAME_MS=17.90
FRAME_INTERVAL_MS min=11.30 avg=26.69 p95=42.07 max=146.31 (n=299)
HANDLER_COPY_US min=188.0 avg=234.0 p95=278.2 max=961.5 (n=300)
UPDATE_TO_FRAME_LATENCY_MS min=1.61 avg=16.50 p95=28.11 max=30.41 (n=300)
RENDERS_PRESENTS=300
TARGET_PAINTS=324
WINDOW_CAPTURE_RESIDUAL_WINDOW=false
WINDOW_CAPTURE_DEMO_RESULT=PASS
```

说明：

- 目标窗口：程序自建 480×270 动画 GDI 测试窗口（背景色 R 通道编码 `counter & 0xFF`，移动橙色条 + 帧号文字，`SetTimer(16ms)` 驱动）；`--window-title <标题>` 可改为捕获外部窗口（该路径**未测**）。
- 捕获链路：`IGraphicsCaptureItemInterop::CreateForWindow` → `Direct3D11CaptureFramePool::CreateFreeThreaded(2 buffers, B8G8R8A8)` → `GraphicsCaptureSession`；`FrameArrived` 回调线程把帧 `CopyResource` 到共享纹理并每帧采样 (4,4) 像素解码目标帧号 → 主线程用 D3D11 全屏 quad（运行时 `D3DCompile` 的 vs_5_0/ps_5_0 + 线性采样）放大到 640×360 置顶 viewer（`DXGI_SWAP_EFFECT_DISCARD` swapchain，`Present(0,0)`）。
- 指标：8 秒 300 帧，帧间隔 avg 26.69 ms（p95 42.07 ms，对应目标窗口自身 `WM_TIMER` 重绘约 40 Hz：`TARGET_PAINTS=324`）；回调内拷贝+采样耗时 avg 234 µs（p95 278 µs）；“目标绘制→帧到达”延迟代理 avg 16.50 ms、p95 28.11 ms（用像素内编码的绘制时间戳与到达时间相减，含 DWM 合成与 WGC 投递，并非严格端到端显示延迟）；300 次渲染/Present。
- 回放窗口内容是否肉眼正确（放大、方向、颜色、无撕裂）**未目视验证**。

结论：**PASS**（自动化检查）。D3D11 基础链路（设备→WGC 帧纹理→共享纹理→SRV/着色器→swapchain）已跑通。

---

## 6. 已知限制与观察

1. **排除列表 API 不可用**：本机 `26100.6725` < `26100.8038`，运行时 QI 返回 `E_NOINTERFACE`；未验证 `SetWindowExclusionList`，也未验证整屏 WGC 捕获下的防自捕获行为。
2. **WGC 主屏捕获 ~48 fps**（144 Hz 显示器，avg 间隔 ~20.8 ms ≈ 3 刷新周期），与适配器/缓冲数/光标捕获/屏幕内容是否变化无关，原因未定位；个别运行有 ~80–128 ms 离群间隔。
3. **`WM_TIMER(16ms)` 实测约 40 Hz**（即使已 `timeBeginPeriod(1)`）；影响 lens/overlay 的刷新率与 window-capture 的目标帧率。
4. **窗口捕获演示的目标为同进程自建窗口**；外部进程窗口（如记事本）、最小化/遮挡/多显示器/高 DPI 混合场景未测。
5. **会议共享场景未验证**：`WDA_EXCLUDEFROMCAPTURE` 只对遵守该机制的捕获 API 生效，会议软件（Teams/Zoom 等）走 WGC 还是 DXGI Desktop Duplication 及其对 `WDA_EXCLUDEFROMCAPTURE` 的处理未在本轮验证。
6. 所有数字为 debug 构建；release 构建性能未测。

---

## 7. 人工验证步骤（需真人/真机环境；2026-12-28 起命令由 agent 在本机执行，主观观感与会议场景仍由 owner 复核，见 `ADR-0007` 决策 5 与 `docs/PROGRESS.md` 手工清单）

> 以下项目本轮**未完成完整目视/交互/会议共享验证**。Owner 已做过一轮人工初测：lens/overlay/window-capture 基本可用、未发现大问题；同时指出旧版放大镜右下偏移导致观众视线错开，已改为默认光标居中（见第 3 节），居中版需再目视确认。

1. **放大镜目视（居中改版）**（Git Bash，`spikes/stage0/` 下）：
   ```sh
   timeout 25 ./target/debug/guidesense-stage0-spike.exe lens-demo --seconds 8
   ```
   移动鼠标：放大镜窗口应**以光标为中心**，实时显示光标周围约 110×80 内容并放大 2x；光标位于镜内中心，视线无需离开光标；应只见单个放大光标、无双影/拖影/自反馈（镜子套镜子）。把光标移到屏幕四边/任务栏：放大镜被夹在屏幕内，光标仍在放大内容对应位置，无黑边/错位。在放大镜上点击应穿透到下层窗口；按 `Esc` 提前退出并输出 `LENS_EXIT_REASON=esc_key`；结束后无残留窗口。
   偏移模式回归（可选）：
   ```sh
   timeout 25 ./target/debug/guidesense-stage0-spike.exe lens-demo --offset 24,24 --seconds 8
   ```
   应表现为旧版右下角放大镜；`--cursor-mode system|both` 可对照光标显示效果；`--no-exclude` 跳过 WDA 排除。
2. **覆盖层目视与交互**：
   ```sh
   timeout 25 ./target/debug/guidesense-stage0-spike.exe overlay-demo --seconds 8
   ```
   应看到全屏置顶的橙色/白色高亮环跟随光标、左上角文字；在任意位置点击应出现扩散波纹，且点击动作能穿透到下层窗口（例如点击记事本/终端仍生效）；不抢焦点；`Esc` 提前退出；结束后无残留。可另开 `capture-probe` 并行运行后查看 `out/capture-probe-first-frame.bmp`，确认覆盖层未出现在捕获画面中（WDA 排除是否生效）。
3. **窗口捕获目视**：
   ```sh
   timeout 25 ./target/debug/guidesense-stage0-spike.exe window-capture-demo --seconds 8
   ```
   屏幕右侧 (1240,40) 应出现 640×360 置顶窗口，显示内置 480×270 动画目标（白色帧号文字递增 + 移动橙色条）的实时放大画面，方向与颜色正确。随后打开记事本，用 `--window-title "<记事本窗口标题>"` 验证外部窗口捕获（注意本地化标题，如 "Untitled - Notepad" / "无标题 - 记事本"）。
4. **会议共享验证**（需会议软件与第二端；本轮未做）：在 Teams/Zoom 等共享整个屏幕时运行 `lens-demo`/`overlay-demo`，观察共享画面中是否出现放大镜/覆盖层、是否产生反馈循环；升级到 ≥ `26100.8038` 后验证 `SetWindowExclusionList` 能否让共享画面排除指定窗口。

---

## 8. 下一步建议

1. **升级环境验证排除列表 API**：在 Win11 24H2 ≥ `26100.8038` 或 26H1 servicing 机器上（升级 `windows` crate 或按 IID 补 vtable 调用 `SetWindowExclusionList`）复测 `info` 的 QI 与环境行为，并验证整屏 WGC 捕获排除自身窗口。
2. **解释/优化捕获节奏**：调查主屏 WGC ~48 fps 与 `WM_TIMER` ~40 Hz 现象（`MinUpdateInterval`、`DirtyRegionMode`、边框策略、显示器 144 Hz、帧池投递节流等）；产品实现建议改用帧驱动/DWM 事件或高精度等待，而不是 16 ms `WM_TIMER` 轮询。
3. **渲染链路**：D3D11 着色器放大已跑通；后续可扩展为带 alpha 混合/局部放大/标注的合成器，并测真实端到端延迟（目标窗口更新→显示输出）。
4. **补做人工验证**：完成第 7 节 1–3 项目视确认后，再决定是否进入阶段 1；会议共享/多屏/外部窗口捕获/长时资源占用另行安排。

---

## 9. 第二轮 spike（2026-12-26，不依赖新 build）

环境与构建：同第 1 节（Win11 24H2 `10.0.26100.6725`，1920×1080@125%，Rust GNU stable 1.100.1，`--offline`）。S-6/S-7/S-8 性能数据为 **release 构建**（`cargo build --release --offline`）；`lens-demo`/`overlay-demo`/`window-capture-demo` 回归为 debug 构建。所有窗口/子进程自动退出，无残留。

### 9.1 默认捕获可见性对齐（P0 决策）

按 P0 决策：覆盖层与局部放大镜默认不设 `WDA_EXCLUDEFROMCAPTURE`（会议共享可见），辅助窗口默认 WDA 隐藏。

- `lens-demo` / `overlay-demo`：默认输出 `WDA_EXCLUDEFROMCAPTURE=skipped (default)`（`wda_exclude=false`）；`--exclude` 为对照开关（调用 WDA 输出 `WDA_EXCLUDEFROMCAPTURE=ok`）；旧 `--no-exclude` 保留为兼容别名（输出 `skipped (--no-exclude legacy)`，同时取消 `--exclude`）。
- `window-capture-demo`：viewer 为辅助窗口，新增 `SetWindowDisplayAffinity(viewer, WDA_EXCLUDEFROMCAPTURE)`，输出 `VIEWER_WDA_EXCLUDEFROMCAPTURE=ok`。
- 回归命令与结果（debug 构建）：

```text
timeout 25 ./target/debug/guidesense-stage0-spike.exe lens-demo --seconds 3
  wda_exclude=false / WDA_EXCLUDEFROMCAPTURE=skipped (default)
  LENS_TICKS=120 LENS_CURSOR_UPDATES=96 LENS_UPDATES_CENTERED=96 LENS_UPDATES_OFF_CENTER=0
  MAG_SET_SOURCE ok=119 failed=0 LENS_EXIT_REASON=timeout
  LENS_CLICK_THROUGH_WINDOWFROMPOINT=true LENS_FOREGROUND_UNCHANGED=true LENS_STOLE_FOCUS=false LENS_RESIDUAL_WINDOW=false LENS_DEMO_RESULT=PASS

timeout 25 ./target/debug/guidesense-stage0-spike.exe overlay-demo --seconds 3
  wda_exclude=false / WDA_EXCLUDEFROMCAPTURE=skipped (default)
  OVERLAY_TICKS=121 PAINTS=91 CURSOR_UPDATES=70 RIPPLES=2 OVERLAY_EXIT_REASON=timeout
  OVERLAY_CLICK_THROUGH_WINDOWFROMPOINT=true OVERLAY_FOREGROUND_UNCHANGED=true OVERLAY_STOLE_FOCUS=false OVERLAY_RESIDUAL_WINDOW=false OVERLAY_DEMO_RESULT=PASS

--exclude 对照：lens / overlay 均 WDA_EXCLUDEFROMCAPTURE=ok、DEMO_RESULT=PASS、CLICK_THROUGH=true、RESIDUAL=false；
--no-exclude 旧参数：输出 WDA_EXCLUDEFROMCAPTURE=skipped (--no-exclude legacy)、DEMO_RESULT=PASS。
window-capture-demo --seconds 3：VIEWER_WDA_EXCLUDEFROMCAPTURE=ok，FRAME_COUNT=103，
  WINDOW_CAPTURE_RESIDUAL_WINDOW=false，WINDOW_CAPTURE_DEMO_RESULT=PASS。
```

结论：**PASS**。整屏舞台排除列表仍不可用（第 1 节）；会议共享实际可见性仍待 S-2 人工验证。

### 9.2 S-6 光标锚定缩放状态机 / 弹簧数学（`zoom-math`）

命令：`./target/release/guidesense-stage0-spike.exe zoom-math`（纯确定性仿真，无窗口；另有 7 个单元测试 `cargo test --offline` 全部通过）。

模型：viewport 1536×864 逻辑像素（=1920×1080 物理 @125%），world 1920×1080 逻辑像素，缩放 1.0–1.6x；状态机 `IDLE → ENGAGE → FOLLOW → RELEASE → IDLE`；事件：点击（1.5x）/双击（1.6x）/停留 350ms（1.35x）/活动（1.45x）触发、`SetZoom` 手动倍率覆盖（夹取 1.0–1.6）、`Pause/Resume`、`Reset`。弹簧采用闭式 2 阶解（欠阻尼/临界/过阻尼），帧率无关。
锚定：ENGAGE 时记录光标下的 world 点；ENGAGE/FOLLOW 每帧 `cam = clamp(anchor - (cursor - vp_center)/zoom)`，camera 夹取在 `[view/(2z), world - view/(2z)]` 内，保证无黑边、无过冲；RELEASE 时缩放弹簧回 1.0，camera 弹簧回 home 并逐帧夹取。

默认/推荐参数：`zoom_hz=10.0 zoom_zeta=1.00 cam_hz=10.0 cam_zeta=1.00`（临界阻尼），`settle_eps=0.01`（zoom 单位）、`settle_vel_eps=0.1/s`。

脚本结果（60Hz 与 120Hz 均运行，均 PASS）：

| 脚本 | 倍率 | 进入跟随稳定 | 覆盖稳定 | 释放回 1x 稳定 | 过冲/欠冲 | 锚定误差(内部) | 边界违规 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `click_follow_override_release`（点击→跟随→1.2x→1.6x→暂停/恢复→复位） | max 1.6000 | 116.7ms | 100.0/116.7ms（60Hz），108.3/116.7ms（120Hz） | 116.7ms（60Hz）/125.0ms（120Hz） | 0.000% | 0.0000px | 0 |
| `edge_clamp`（1.5x 跟随光标到右下/左上/回中心） | 1.5000 | 116.7ms | - | 116.7ms | 0.000% | 0.0000px；夹取时最大 419.80px（屏幕角导致，59 个夹取 tick） | 0 |
| `dwell_doubleclick_activity`（停留→暂停/恢复→复位→双击→复位→活动） | 1.6000 | 133.3/116.7ms（60Hz），125.0/125.0ms（120Hz） | - | 116.7/116.7ms，116.7/125.0ms | 0.000% | 0.0000px | 0 |

- 停留触发：`DWELL_TRIGGER_MS=350.0`（60/120Hz，误差 ≤1 tick）。
- 60Hz vs 120Hz 稳定时间最大差：`8.33ms`（≤1 帧）。
- 边界/夹取：`EDGE_VIOLATIONS=0`、`EDGE_VIOLATION_MAX_PX=0.0000`；夹取解除后锚定重锁 `RELOCK_AFTER_CLAMP_MS=16.7`（60Hz）/`8.3`（120Hz）。
- 弹簧参数扫描（`step_response`，1.0→1.5x 点击、复位；60/120Hz）：

| f (Hz) | ζ | engage settle (ms) | release settle (ms) | overshoot % | 备注 |
| --- | --- | --- | --- | --- | --- |
| 6.0 | 1.00 | 183.3 | 183.3 | 0.00 | 偏慢 |
| 8.0 | 1.00 | 150.0 | 150.0 | 0.00 | 保守可选 |
| **10.0** | **1.00** | **116.7** | **116.7** | **0.00** | **推荐（临界阻尼，无过冲）** |
| 12.0 | 1.00 | 100.0 | 100.0 | 0.00 | 更快，可用 |
| 10.0 | 0.70 | 116.7 / 125.0 | 50.0 | 4.49 | 欠阻尼过冲，不满足无过冲门槛 |
| 10.0 | 1.30 | 166.7 / 175.0 | 166.7 / 175.0 | 0.00 | 过阻尼，偏慢 |

结论：**PASS**。推荐 `f=10Hz, ζ=1.0`；所有脚本 max zoom ≤1.6、过冲 0.000%、稳定时间 ≤133.3ms、内部锚定误差 0.0000px、边界违规 0；夹取时锚定误差不可避免（最大 419.8px，无黑边），光标移回内部后 1 帧内恢复锚定。限制：纯数学/状态机仿真，未接入真实窗口与光标事件；多屏/混合 DPI 边界按 P0 决策用本仿真+单元测试覆盖。

### 9.3 S-8 标注跟踪原型（`track-probe`）

命令：`./target/release/guidesense-stage0-spike.exe track-probe`（合成基准 + 多锚点 + 真实 WGC 观测，约 45s；`--no-wgc` 跳过窗口，`--wgc-only` 仅窗口约 7s，`--only <name>` 单场景；`GS_TRACK_DEBUG=1` 逐帧调试）。

算法/参数（最终实现）：
- 模板 96×96 逻辑像素，3 个尺度模板 `[0.97, 1.0, 1.03]`；帧金字塔 L0 1x(96)/L1 2x(48)/L2 4x(24)/L3 8x(12)；匹配度 ZNCC（积分图求 patch 和/平方和 + 归一化模板点积）。
- 运动自适应 ROI：`half = clamp(32 + 2*speed*dt + speed*extra_age, 32, 128)`；ROI 内先在 L2(4x) 粗搜（主尺度 1.0 全 ROI；0.97/1.03 仅在主尺度 top-4 峰 ±2 L2 像素内），对粗峰 top-4（rank 差 ≤0.20）逐一细化（L1 ±2 → L0 ±1 + 3×3 抛物线亚像素），最终以“细分数 − 0.0008×距预测距离（px）”排序选择（距离先验用于消除重复行歧义）。
- 置信度/滞回：跟踪阈值 `match_thresh=0.70`；失败从首个失败帧起累计 `≥300ms` 触发淡出（`fade_ms=150ms` 线性 α 1→0）；隐藏/出视口后重捕获阈值 `acquire_thresh=0.90` 且全帧重捕获要求峰值余量 `margin ≥0.03`；连续成功 `≥300ms` 才恢复可见。
- 状态：`TRACKING / PENDING_FADE / HIDDEN / OUT_OF_VIEW / RECOVERING`。预测中心移出帧边界立即 `OUT_OF_VIEW`（立即隐藏）；`HIDDEN/OUT_OF_VIEW` 时做全帧 L3(8x) 扫描 + top-4 峰细化重捕获；`RECOVERING` 在 ROI 内累计 300ms 成功 streak。

合成基准（确定性种子 `0xC0FFEE0012345678` / `0x0BAD5EED9ABCDEF0`，1280×720，60Hz 帧；release 构建）：

| 场景 | 帧数 | 精度 mean / p95 / max (px) | ≤24px 达标率 | 跟踪耗时 avg / p95 (ms) | 关键状态/时序 | 结论 |
| --- | --- | --- | --- | --- | --- | --- |
| `scroll_out_and_return` | 330 | 0.01 / 0.01 / 0.01 (n=225) | 100% | 0.801 / 2.514 | 1.55s PENDING_FADE → 1.70s OUT_OF_VIEW（中心出界即隐藏，hidden_after_out=0ms）→ 2.97s RECOVERING → 3.27s TRACKING；重入后首匹配 150ms、可见恢复 450ms（含 300ms streak）；出视口期间误可见 0 | PASS |
| `window_pan` | 240 | 0.20 / 0.50 / 0.51 | 100% | 0.359 / 0.522 | 全程 TRACKING | PASS |
| `slight_zoom`（1.0↔1.03↔0.98） | 270 | 0.23 / 0.47 / 0.50 | 100% | 0.394 / 0.587 | scale_hits=[42,155,73]（0.97/1.0/1.03 均被选用），matched_min=0.822 | PASS |
| `tab_switch_return` | 300 | 0.01 / 0.01 / 0.01 (n=180) | 100% | 0.940 / 2.772 | 1.50s 切页 → 1.80s HIDDEN（fade_trigger=300ms）→ 1.88s 可见关闭；3.20s 返回 → 首匹配 0ms → 3.50s TRACKING（recover=300ms）；B 页后期误可见 0 | PASS |
| `dynamic_occlusion`（200×160 遮挡 + 移动 banner） | 300 | 0.01 / 0.01 / 0.01 (n=217) | 100% | 0.663 / 2.723 | 1.083s 首失败 → 1.383s HIDDEN（fade_trigger=300ms）→ 1.467s 可见关闭；遮挡物移开后 2.15s 首匹配 → 2.45s TRACKING（recover=300ms）；遮挡后期误可见 0 | PASS |
| `similar_text_rows`（16 行完全相同的字形行，周期 30px，慢滚动） | 270 | 0.01 / 0.01 / 0.01 | 100% | 0.463 / 0.501 | 距离先验使跟踪始终锁定原行 | PASS |
| 同上但 `distance_prior=0`（诊断） | 270 | 118.45 / 150.00 / 150.00 | 9.63% | 0.584 / 0.827 | 相邻重复行跳变 → 证明距离先验必要 | 诊断 |
| `low_contrast_text`（浅色文字，模板 std=3.41） | 270 | 0.16 / 0.33 / 0.33 | 100% | 0.288 / 0.352 | matched_min=0.980 | PASS |

多锚点性能（World A，1280×720，120 帧 60Hz 平滑滚动；release）：

| 锚点 | 有效纹理锚点 | 每帧跟踪 avg / p95 / max (ms) | 每锚点 µs | 帧准备 avg (ms) | 精度 mean / p95 / ≤24px |
| --- | --- | --- | --- | --- | --- |
| 30 | 30 | 9.745 / 13.660 / 15.525 | 324.8 | 11.04 | 0.34 / 0.76 / 100% |
| 50 | 50 | 16.293 / 20.375 / 21.990 | 325.9 | 11.13 | 0.31 / 0.77 / 100% |

- 锚点容量估计（仅跟踪循环，不含合成帧准备；`per_anchor≈325µs`）：30fps 全帧预算(33.3ms) ≈ 102 个锚点；60fps 全帧预算(16.7ms) ≈ 51 个；30fps 半预算(16.7ms) ≈ 51 个。真实产品中捕获帧共享 + 金字塔/积分图共享；本 harness 的 11ms 主要是合成渲染+积分图。
- 精度门槛：全部合成场景 mean ≤6px、p95 ≤16px、≤24px 达标率 ≥98%、状态时序与误可见门槛均满足。

真实 WGC 窗口观测（`track-probe` 默认附带，约 6.4s）：自建 960×540 弹出测试窗口（~40Hz 定时重绘：150px/s 滚动、锚点处 200×160 遮挡物 3.8–4.8s 覆盖后移开、像素 (4,4) 编码 paint counter 用于 ground truth），WGC `CreateForWindow` 捕获 960×540（光标捕获关闭）→ 回调拷贝到 staging 纹理 → BGRA→luma → 同一跟踪器在线运行：

```text
S-8 WGC_TARGET_WINDOW hwnd=0x4F0388 size=960x540 pos=(60,60) popup=true
S-8 WGC_CREATE_FOR_WINDOW=ok size=960x540 cursor_capture=false
S-8 WGC_CAPTURE_STARTED=ok
S-8 WGC_OBSERVATION frames=224 elapsed_s=6.41 fps=34.9 frame_interval_ms avg=28.6 p95=42.2 prep_ms avg=2.83 track_ms avg=0.498 p95=1.651 skipped_frames=0 exit=timeout residual_window=false
S-8 WGC_OBSERVATION_ACCURACY clean_tracked_frames=174 mean_px=0.07 p95_px=0.34 max_px=0.47 pass24_pct=100.00%
S-8 WGC_OBSERVATION_PHASES 0.00s:TRACKING -> 3.81s:PENDING_FADE -> 4.12s:HIDDEN -> 4.91s:RECOVERING -> 5.22s:TRACKING
S-8 WGC_OBSERVATION_TIMING fail_t=3806.8 fade_start_ms=312.3 visible_off_t=4202.5 first_match_t=4912.0 visible_again_t=5224.3 recover_ms=312.3 deep_occlusion_visible_late=0
S-8 WGC_OBSERVATION_RESULT=PASS
```

结论：**PASS**（合成全场景 + 多锚点 + 真实 WGC 自建窗口观测）。已知限制：
- 真实捕获仅验证自建 960×540 弹出窗口（约 35fps、整像素 1:1 渲染）；浏览器/PDF/PPT/IDE 等外部前台窗口、系统缩放/DPI 混合、GPU 合成导致的亚像素模糊未测。
- 轻微缩放仅覆盖 0.97–1.03；更大缩放需扩展尺度模板或尺度估计；隐藏时全帧重捕获每帧约 2.5–3.3ms/锚点（release）；`similar_text` 依赖距离先验（无先验时周期行会跳变）。
- 窗口样式注意：测试窗口使用普通 `WS_POPUP`（无扩展样式）时 `CreateForWindow` 成功；带 `WS_EX_TOPMOST|NOACTIVATE|TOOLWINDOW` 时曾返回 `0x80070057`，产品捕获目标窗口时需注意。
- 合成“文字”采用字形块生成（实心横条文字在 ZNCC 下不同行段相关性可达 ~0.95，会导致误重捕获；已改为字形块 + 重捕获 margin 门槛 0.03）。

### 9.4 S-7 IPC / 崩溃恢复（`ipc-bench` + 内部 `ipc-server`）

命令：`./target/release/guidesense-stage0-spike.exe ipc-bench`（release 构建，本机实测一次代表性输出）：

```text
S-7 HANDSHAKE_BAD_TOKEN rejected=true server_exited=true exit_ok=true
S-7 STARTUP spawn_to_handshake_ms=43.97 server_pid=13948 client_to_server_pid_matches=true
S-7 RTT frames=2000 payload=64B errors=0 min_us=8.5 avg_us=11.1 p50_us=9.3 p95_us=19.4 p99_us=28.0 max_us=58.7 target_p95<=5000us pass=true
S-7 THROUGHPUT_LARGE payload=64KiB(2048 events) frames=256 errors=0 elapsed_ms=8.0 one_way_MBps=2103.4 roundtrip_msg_per_s=32095.9
S-7 THROUGHPUT_SMALL payload=32B(1 event) frames=4000 errors=0 elapsed_ms=44.3 msg_per_s=90282 events_per_s=90282 one_way_MBps=2.89
S-7 FAULT_SHUTDOWN ack=true exit_ok=true exit_ms=2.52 exit_code=Some(0)
S-7 RESTART_AFTER_SHUTDOWN handshake_ms=44.28 ping_ok=true new_server_pid=11984
S-7 FAULT_KILL old_server_pid=11984 old_client_pid=11984 old_exited=true detect_error=true detect_ms=1.92 restart_handshake_ms=43.21 new_server_pid=19272 ping_ok=true
S-7 FAULT_CRASH write_ok=true read_error=true exit_code=Some(0) detect_ms=1.75 restart_handshake_ms=43.29 new_server_pid=7788 old_pid_gone=true ping_ok=true
S-7 FAULT_HANG timeout_detected=true detect_ms=501.0 kill_wait_ms=2.21 worker_unblocked_error=Some(()) exit_code=Some(1) restart_handshake_ms=41.90 new_server_pid=21116 ping_ok=true
S-7 CLEANUP children_spawned=6 children_reaped=6 residual_subprocesses=0
S-7 RESULT=PASS
```

实现概要：
- 命名管道 `\\.\pipe\guidesense-stage0-<parent_pid>-<16hex nonce>`；名称与 u64 session token 由进程内 nonce（时间戳/pid/地址/计数器混合，**非密码学随机**）生成，经环境变量传给子进程（避免命令行可见）；管道使用默认安全描述符（当前用户可访问），单实例 `PIPE_ACCESS_DUPLEX | PIPE_TYPE_BYTE`，128KiB 缓冲。
- 握手：客户端 18 字节 `GSIP | u16 version(1) | u64 token | u32 client_pid`；服务端 11 字节 `GSIP | u16 version | u8 status(0/1) | u32 server_pid`；magic/version/token 任一不符 → status=1 并关闭退出（实测坏 token 被拒绝）。
- 帧：`u8 opcode | u32 req_id | u32 payload_len | payload`；opcode：1=Ping（回显）、2=BatchEvents（32B/事件，返回 u32 count + u64 checksum）、3=Shutdown（ack 后正常退出）、4=Hang（挂起）、5=ExitNow（立即退出模拟崩溃）。
- 父进程故障检测与恢复：请求超时（挂起测试用 500ms `recv_timeout` + 阻塞读工作线程，kill 后读返回错误并 join）或 read/write 错误（kill/崩溃）；随后重新 spawn 子进程 + 连接 + 握手（新 pipe/token），验证新 ping 与 PID 变更；所有子进程显式 `wait()` 回收（`children_spawned=6 == children_reaped=6`，无残留）（输出里 `old_client_pid` 字段实为记录到的子进程 PID）。

结论：**PASS**。RTT p95 19.4µs（目标 ≤5ms，远低于目标）；吞吐 64KiB 帧 ~2103 MB/s（回环内存带宽级）、小消息 ~90k msg/s；kill/崩溃检测 1.8–1.9ms、hang 检测 501ms；重启+握手 ~42–44ms（主要来自 Windows 进程创建）；正常 shutdown 2.5ms；坏 token 拒绝、无残留子进程。
限制（有意不过度实现）：单连接/单实例；字节流同步阻塞读写；无心跳、无服务端重连/多客户端、无消息认证加密；重启耗时含进程启动，生产协议需 CSPRNG token、显式 DACL、版本协商与优雅重启；吞吐为回环本机数值。

### 9.5 S-9 透明覆盖层 IME 与焦点（Electron 最小原型，`ime-spike/`）

- Electron 安装：`ELECTRON_MIRROR=https://npmmirror.com/mirrors/electron/`、`ELECTRON_CUSTOM_DIR="{{ version }}"`、`npm_config_registry=https://registry.npmmirror.com`，`npm install --save-dev electron@33.2.0` 成功（70 包，26s，`node_modules/electron/dist/electron.exe` 188,614,144 字节；`node_modules/` 已 gitignore，`package-lock.json` 提交）。
- 原型：`ime-spike/`（`main.js` / `preload.js` / `renderer.js` / `index.html` / `README.md`）：640×360 透明无边框置顶、初始 `setIgnoreMouseEvents(true, {forward:true})` 且 `focusable=false`；鼠标移到按钮/面板上临时捕获鼠标（`setIgnoreMouseEvents(false)`），移开恢复穿透；点击“输入标注”按钮 → 关闭穿透、`setFocusable(true)` + `focus()`、显示并聚焦输入框（Chromium 原生支持中文 IME composition）；Enter（非 composing）确认提交、Esc 取消；退出输入态恢复穿透并 `focusable=false`。
- 自动化自测（`./node_modules/.bin/electron . --self-test`，约 4s 自动退出；日志 `out/ime-selftest-final.txt`）：**12/12 PASS**：初始 `passThrough=true/focusable=false/focused=false/alwaysOnTop=true`；进入输入态 `passThrough=false/interactive=true/focusable=true/focused=true` 且 DOM `activeElement=ime-input`；模拟 `compositionstart/update/end`（"你好"）+ Enter 提交得到标注 `["你好"]` 并回到穿透；再次进入 + Esc 取消不产生标注；悬停按钮捕获/移开恢复穿透；DOM 点击按钮进入输入态。
- 实测发现（未解决，如实记录）：退出输入态后 `setFocusable(false)` + `win.blur()` 之后 `win.isFocused()` 仍为 true（`IME_SELFTEST_NOTE exit_focus_released=false`），即**底层窗口焦点自动恢复未确认**；正式产品可能需要隐藏/显示窗口或 Win32 `SetForegroundWindow` 等原生手段恢复底层焦点。
- 未自动化/待人工：真实中文输入法（微软拼音等）组合输入候选窗、真实鼠标穿透点击到底层应用、退出后底层应用重新获得焦点——步骤见 `ime-spike/README.md`。

结论：**部分 PASS（有已知限制）**：Electron 安装、窗口穿透/可交互切换、DOM 输入与提交/取消、组合事件处理已自动化验证通过；真实 IME 观感与底层焦点恢复需人工验证。

### 9.6 第二轮总结与遗留

| 项 | 结论 | 关键数字 |
| --- | --- | --- |
| WDA 默认对齐 | PASS | lens/overlay 默认 `skipped (default)`，`--exclude` 对照 ok，回归 PASS |
| S-6 zoom-math | PASS | 推荐 f=10Hz ζ=1.0；稳定 ~116.7ms；过冲 0%；内部锚定误差 0.0000px；边界违规 0 |
| S-8 track-probe | PASS | 合成 7 场景 + 多锚点：mean 0.01–0.23px，≤24px 100%；30/50 锚点 9.7/16.3ms（325µs/锚点）；WGC 观测 mean 0.07px，fade/recover 312ms |
| S-7 ipc-bench | PASS | RTT p50/p95/max 9.3/19.4/58.7µs；2103MB/s；~90k msg/s；重启握手 ~42–44ms；0 残留 |
| S-9 IME spike | 部分 PASS | Electron 26s 安装；自测 12/12；退出后底层焦点恢复待人工/原生方案 |

未完成/待 owner：
1. S-9 真机中文 IME 组合输入 + 底层焦点恢复人工验证（见 `ime-spike/README.md`）。
2. S-8 真实外部窗口（浏览器/PDF/PPT/IDE）跟踪、混合 DPI、遮挡窗口场景；更大缩放范围；多锚点在生产捕获路径下的实测性能。
3. 第 1 节遗留：≥`26100.8038` build 的整屏排除列表、会议共享可见性（S-2）、多屏/混合 DPI 实机（S-5）、真实端到端延迟（S-3）、提权窗口点击穿透（S-4）、居中版 lens 目视复测。
