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

## 7. 人工验证步骤（待 owner 执行，尚未进行）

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
