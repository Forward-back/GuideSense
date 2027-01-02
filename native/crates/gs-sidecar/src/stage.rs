//! WP3b：舞台生命周期线程——把 gs-win::capture / gs-win::stage 接进 sidecar。
//!
//! 生命周期（ADR-0007 决策 3，逐条对应协议事件）：
//! - `zoom.enabled.set=true` → 起舞台专用线程：`CapturePipeline::open`（设备+帧池，
//!   **不建会话**）+ 创建隐藏舞台窗口。能力位由 `probe_capture` 探测（无副作用，可注入）。
//! - driver 在 ZOOM_IN 边沿推 `session_wanted=true` → 线程 `start_session(前台窗口 item)`
//!   → 显示窗口 → 首帧 `render_forced` 后记录 `first_frame_ms`（≤150ms 预算，
//!   eprintln `[sidecar]` 日志 + status 快照双出口）。
//! - 回到 IDLE：`stop_session`、舞台隐藏、不轮询不呈现（零帧率），设备/帧池保留。
//! - `zoom.enabled.set=false` 或连接 teardown：请求退出→线程按 stop_session→窗口→管线
//!   顺序自清；控制侧 `recv_timeout(JOIN_TIMEOUT)` 等待，超时 eprintln 后 detach，不悬挂。
//! - 源丢失（前台切换/最小化/`poll_frame` Err）→ 停会话回隐藏，`status.source_lost`
//!   供 driver 转成 view.frame flags 位与 Degrade 事件消息（不弹窗），恢复前台后按
//!   新前台窗口重建会话（决策 2 Plan B 语义）。
//! - 会话建立时登记纹理几何（窗口物理尺寸 + 屏幕原点，GetWindowRect），源矩形按
//!   **纹理坐标平移后**裁剪（gs_win::view::frame_source_rect，§8.2 语义缺陷修复；
//!   原实现把屏幕坐标直接当主显相对坐标用，multi-monitor/非全屏窗口下锚点错位）。
//!
//! 线程模型沿用 gs-win::stage 头注释：舞台窗口消息泵与捕获轮询共用**同一专用线程**串行
//! 执行。panic 兜底在 `StageControl::set_enabled` 的 spawn 包装里（catch_unwind 包住
//! 整个线程体，失败→status 降级+eprintln，库/服务代码零 panic 外溢）。
//! 世代闸门（P1 OCR）：每次 enable 分配单调代；滞留/panic 的旧代线程不得再写共享
//! status——teardown 收尾与完成信号均按代过滤，防覆写新代。
//! 批 6B（ADR-0009）：捕获目标可由控制面显式钉住（`StageControl::set_target`，
//! 0＝沿用上述「自动跟随前台」）。钉住态与「有效目标」判定在 `stage_target.rs`。
//!
//! 依赖说明（P1 修订）：sidecar 不依赖 `windows` crate，gs-win 也不 re-export windows
//! 类型。HWND 经公开元组构造 `HWND(ptr)` / 读取 `.0` 传递——原 transmute_copy 布局桥
//! 全部移除（OCR @61，布局假设不该存在）；像素格式走 `open_bgra_pipeline` 便捷入口。
//! 拿不到的 Win32 函数仍以窄 `extern "system"` 声明（见下方 user32 块）。

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use gs_protocol::ViewState;
use gs_win::capture::{
    primary_monitor, CaptureItem, CapturePipeline, CaptureProbe, GraphicsDevice, SessionOptions,
};
use gs_win::spring::Vec2;
use gs_win::stage::{Stage, StagePlacement};
use gs_win::view::frame_source_rect;

use crate::stage_target;

// ---------------------------------------------------------------------------
// 窄 Win32 FFI（user32 四函数；sidecar 无 windows 依赖的替代）
// ---------------------------------------------------------------------------

const WM_QUIT: u32 = 0x0012;

#[link(name = "user32")]
extern "system" {
    fn GetForegroundWindow() -> *mut c_void;
    fn PostMessageW(hwnd: *mut c_void, msg: u32, wparam: *mut c_void, lparam: *mut c_void) -> i32;
    fn GetWindowRect(hwnd: *mut c_void, rect: *mut WinRect) -> i32;
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct WinRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

/// 窗口矩形左上角（物理像素，屏幕坐标；§8.2 坐标换算用）。失败回 (0,0)——单主显
/// 原点即全屏相对，退化为旧语义，无更坏结果。
fn window_rect_origin(hwnd: *mut c_void) -> (i32, i32) {
    let mut r = WinRect::default();
    // SAFETY: WinRect 与 Win32 RECT 逐字段同布局（i32×4，repr(C)）；hwnd 为存活窗口裸句柄。
    let ok = unsafe { GetWindowRect(hwnd, &mut r) };
    if ok == 0 {
        (0, 0)
    } else {
        (r.left, r.top)
    }
}

// HWND 传递终态（P1 OCR）：跨边界一律 usize/裸指针，gs-win 侧新增 raw 构造入口
// （create_for_raw_hwnd / probe_raw / open_bgra_pipeline / hwnd_raw）——transmute 布局桥
// 全灭，且 sidecar 保持零 windows 依赖、gs-win 保持零 windows 类型 re-export。

fn foreground_ptr() -> *mut c_void {
    // SAFETY: GetForegroundWindow 无参数、返回 HWND 或 NULL。
    unsafe { GetForegroundWindow() }
}

/// 当前前台窗口句柄（0 = 没有前台窗口）。
///
/// 公开给集成测试做环境前置判断：无人值守 / 锁屏 / 后台会话里 `GetForegroundWindow`
/// 恒为 0，舞台拿不到可被 WGC 捕获的宿主，真机用例的会话永远建不起来——
/// 那是环境条件而非代码缺陷，测试据此干净跳过。
pub fn foreground_hwnd() -> i64 {
    foreground_ptr() as i64
}

/// 批 6B「有效捕获目标」（i64 形态，与 `session_src` 比对用）：钉住时用钉住句柄，
/// 未钉住时取当前前台窗口——默认未钉住，返回值与 `foreground_ptr() as i64` 逐位相同。
fn effective_target() -> i64 {
    stage_target::proc_target().effective(foreground_ptr() as i64)
}

/// 同上，裸指针形态（`probe_capture` / `try_start` 拿去建 item 与读几何）。
/// 无目标时回 null，调用侧原有的 `is_null()` 分支语义不变。
fn effective_ptr() -> *mut c_void {
    effective_target() as *mut c_void
}

fn post_quit(hwnd: i64) {
    if hwnd != 0 {
        // SAFETY: hwnd 来自本线程创建的 StageWindow（存活至 WM_QUIT 处理或窗口销毁）；
        // PostMessageW 仅入队，不重定向消息。
        unsafe {
            PostMessageW(hwnd as *mut c_void, WM_QUIT, null_mut(), null_mut());
        }
    }
}

// ---------------------------------------------------------------------------
// 能力探测（无副作用；server.rs 的 capture_probe 默认实现）
// ---------------------------------------------------------------------------

/// main.rs 启动时 `set_process_dpi_aware_pm_v2` 的结果（-1 未知 / 0 失败 / 1 成功）。
/// WP3a 实测：非 DPI 感知时 CreateForWindow 拿到 125% 缩放后的错尺寸——探测失败原因要体现这点。
static DPI_AWARE: AtomicI64 = AtomicI64::new(-1);

pub fn note_dpi_aware(aware: bool) {
    DPI_AWARE.store(if aware { 1 } else { 0 }, Ordering::Relaxed);
}

fn dpi_aware_failed() -> bool {
    DPI_AWARE.load(Ordering::Relaxed) == 0
}

/// 探测主监视器捕获可用性（前台窗口不可用时的兜底路径）：临时设备 + CreateForMonitor，
/// 建完即弃，不建帧池/会话。返回 None=可用，Some(原因)=不可用。
fn probe_monitor() -> Option<String> {
    if GraphicsDevice::create(None).is_err() {
        return Some("D3D11 设备创建失败".to_string());
    }
    let hmon = primary_monitor();
    match CaptureItem::create_for_monitor(hmon) {
        Ok(_) => None,
        Err(e) => Some(format!("主监视器 CreateForMonitor 失败: {e:?}")),
    }
}

/// `hello_ack.capabilities.capture` 的默认探测：优先前台窗口（Plan B 即未来真实源），
/// 无前台/前台不可捕获时退回主监视器探测。全程无状态副作用。
pub fn probe_capture() -> CaptureProbe {
    let mut notes: Vec<String> = Vec::new();
    if dpi_aware_failed() {
        notes.push("进程非 DPI 感知（SetProcessDpiAwareness 失败，捕获尺寸可能失真）".to_string());
    }
    // 批 6B：钉住时探测的是「即将被捕获的那个窗口」，否则能力位会说谎（前台是别的窗
    // 而实际要捕的是钉住窗）。未钉住 ⇒ 原前台探测逻辑逐字不变。
    // **但这条在生产里目前不生效**：`ServerConfig::capture_probe` 默认走
    // `probe_capture_cached`（`server.rs:91`），结果冻在进程级 `OnceLock` 里，而 `hello_ack`
    // 发生在握手期——那时控制面还没机会发 `window.target.set`，缓存必然是在 `pinned == 0`
    // 时填的。要让能力位真随目标变化，得把缓存改成按当前目标键控（`RwLock<Option<(i64, CaptureProbe)>>`
    // 并在 `set_target` 时失效）——那是独立语义改动，本批不改口径，只在此登记（见
    // `docs/批次报告/批6-舞台源显式选定.md` 的遗留清单）。
    let fg = effective_ptr();
    if !fg.is_null() {
        let p = CapturePipeline::probe_raw(fg as usize);
        if p.supported {
            return CaptureProbe {
                supported: true,
                reason: None,
            };
        }
        notes.push(format!(
            "前台窗口不可捕获: {}",
            p.reason.as_deref().unwrap_or("未知原因")
        ));
    } else {
        notes.push("无前台窗口".to_string());
    }
    match probe_monitor() {
        None => CaptureProbe {
            supported: true,
            reason: None,
        },
        Some(e) => {
            notes.push(e);
            CaptureProbe {
                supported: false,
                reason: Some(notes.join("；")),
            }
        }
    }
}

/// 进程级探测缓存（lead 指令：probe 含 CreateForWindow，频率应≈0，同一进程内能力稳定；
/// hello_ack 与 zoom.enabled.set 共用这一份结果）。测试注入路径走 ServerConfig.capture_probe，
/// 不经过此缓存。
static CAPTURE_PROBE_CACHE: OnceLock<CaptureProbe> = OnceLock::new();

pub fn probe_capture_cached() -> CaptureProbe {
    CAPTURE_PROBE_CACHE.get_or_init(probe_capture).clone()
}

// ---------------------------------------------------------------------------
// 共享状态：driver（生产）↔ 舞台线程（消费）
// ---------------------------------------------------------------------------

/// driver → 舞台线程的目标态（每次 machine tick 刷新；边沿语义只用于计时戳）。
#[derive(Debug, Clone)]
pub struct SessionRequest {
    /// zoom.enabled.set 的当前值。false 时舞台线程整体退出（连设备都不留）。
    pub enabled: bool,
    /// machine.state != Idle（ZOOM_IN/Hold/ZoomOut 期间为 true）。
    pub session_wanted: bool,
    /// Idle→非 Idle 边沿的墙钟；重建会话时以此为准计 first_frame_ms。
    pub zoom_in_at: Option<Instant>,
    /// machine.zoom.x（弹簧当前倍率）。
    pub scale: f32,
    /// machine.cursor（物理像素，显示器相对坐标由 view 换算兜底）。
    pub cursor: Vec2,
}

impl Default for SessionRequest {
    fn default() -> Self {
        Self {
            enabled: false,
            session_wanted: false,
            zoom_in_at: None,
            scale: 1.0,
            cursor: Vec2 { x: 0.0, y: 0.0 },
        }
    }
}

/// 舞台线程 → server/driver 的状态出口（观测用；进入协议消息时只用现有字段/日志）。
#[derive(Debug, Clone, Default)]
pub struct StageStatus {
    /// 设备+帧池+舞台窗口就绪（决策 3 的“开启”完成态）。
    pub ready: bool,
    pub session_active: bool,
    /// 本代（enabled 周期）首帧呈现耗时；未出帧为 None。
    pub first_frame_ms: Option<f64>,
    /// 源丢失：前台切换/最小化/会话错误，已回 IDLE 隐藏态。
    pub source_lost: bool,
    pub reason: Option<String>,
}

/// 世代闸门：`gen` 为本次 enable 分配的单调代；被新代取代（set_enabled 重开）后，
/// 滞留/苏醒的旧代线程不得再写任何共享状态（含 teardown 收尾段）。
pub type StageLauncher = fn(&StageRuntime, u64);

/// 生效中的缩放参数（批 4：`config.update` 快照 → `snapshot::parse_zoom` → 这里）。
/// 放在 runtime 而不是直接改 machine：driver 独占 `ZoomMachine`，跨线程只能靠这里
/// 交接（与 `note_machine` 的反向 16ms 通道同构）。
#[derive(Debug, Clone, Copy)]
struct StageConfig {
    /// 已应用的快照 version（`None`＝从未收到 `config.update`，用出厂参数）。
    /// 用 `Option` 而不是拿 `0` 当哨兵（OCR 批4 低危）：协议只说 `ConfigUpdate.version`
    /// 自增，没排除 0，一份 `version: 0` 的快照会撞上 `0 <= 0` 被静默丢掉，
    /// 而 driver 的 `seen` 也从 0 起步 ⇒ 整份快照（含触发键）永久丢失。
    version: Option<u64>,
    params: gs_win::state::ZoomParams,
}

impl Default for StageConfig {
    fn default() -> Self {
        Self {
            version: None,
            params: gs_win::state::DEFAULT_ZOOM_PARAMS,
        }
    }
}

/// 舞台线程与外部的共享端。所有锁中毒后继续（服务代码零 panic 外溢）。
pub struct StageRuntime {
    quit: AtomicBool,
    /// 舞台窗口 HWND（i64 存裸指针；0=未建）。teardown 用 PostMessageW(WM_QUIT) 唤醒消息泵。
    hwnd: AtomicI64,
    /// 当前会话的源窗口 HWND（i64；0=无会话）。前台变化检测锚点。
    session_src: AtomicI64,
    /// 单调代数（begin_generation 递增；is_current 判定用）。
    gen: AtomicU64,
    done_rx: Mutex<Option<(u64, Receiver<()>)>>,
    request: Mutex<SessionRequest>,
    status: Mutex<StageStatus>,
    /// 会话纹理几何（§8.2 坐标换算）：宽/高/屏幕原点 x/原点 y，i64 打包；全 0=无会话。
    frame_w: AtomicI64,
    frame_h: AtomicI64,
    frame_ox: AtomicI64,
    frame_oy: AtomicI64,
    cfg: Mutex<StageConfig>,
    /// 强制 Release 请求（批 4）：改触发键时，正按着旧键的那次按压再也等不到
    /// 匹配按钮的 up（钩子只认当前触发键），machine 会卡在 HOLD。server 改键时置位，
    /// driver 下个 tick 喂一次 `MachineEvent::Release` 解开放大。
    release_req: AtomicBool,
}

impl StageRuntime {
    fn new() -> Self {
        Self {
            quit: AtomicBool::new(false),
            hwnd: AtomicI64::new(0),
            session_src: AtomicI64::new(0),
            gen: AtomicU64::new(0),
            done_rx: Mutex::new(None),
            request: Mutex::new(SessionRequest::default()),
            status: Mutex::new(StageStatus::default()),
            frame_w: AtomicI64::new(0),
            frame_h: AtomicI64::new(0),
            frame_ox: AtomicI64::new(0),
            frame_oy: AtomicI64::new(0),
            cfg: Mutex::new(StageConfig::default()),
            release_req: AtomicBool::new(false),
        }
    }

    /// 请求 driver 强制解开放大（改触发键时用）。
    pub fn request_release(&self) {
        self.release_req.store(true, Ordering::SeqCst);
    }

    /// 取走并清除强制 Release 请求（driver 每 tick 调）。
    pub fn take_release(&self) -> bool {
        self.release_req.swap(false, Ordering::SeqCst)
    }

    /// 记录快照里的缩放参数。返回是否**接纳**了这份快照：版本号必须比已记录的大
    /// （Main 单调递增；`None`＝还没应用过任何快照，任何版本都接纳）。重连/重发同
    /// version 或更旧版本一律不接纳——否则重发的「只带部分键」快照会把已生效的参数
    /// 覆盖成出厂值。
    pub fn set_zoom_params(&self, version: u64, params: gs_win::state::ZoomParams) -> bool {
        let mut c = self.cfg.lock().unwrap_or_else(PoisonError::into_inner);
        if c.version.is_some_and(|v| version <= v) {
            return false;
        }
        c.version = Some(version);
        c.params = params;
        true
    }

    /// driver 侧拉取：`seen` 是它上次应用的 version（`None`＝还没应用过）。
    /// 判定用**不等**而非 `>`：store 的版本若回退（进程重启、重放旧快照），
    /// `>` 会让 driver 永远不再拉取；不等即重应用，与 `set_zoom_params` 的接纳规则配套。
    /// 每 tick 一次锁竞争，代价与既有 `note_machine` 同量级。
    pub fn zoom_params_if_changed(
        &self,
        seen: Option<u64>,
    ) -> Option<(u64, gs_win::state::ZoomParams)> {
        let c = self.cfg.lock().unwrap_or_else(PoisonError::into_inner);
        c.version
            .filter(|v| Some(*v) != seen)
            .map(|v| (v, c.params))
    }

    pub fn quit_requested(&self) -> bool {
        self.quit.load(Ordering::Relaxed)
    }

    pub fn snapshot(&self) -> SessionRequest {
        let r = self.request.lock().unwrap_or_else(PoisonError::into_inner);
        r.clone()
    }

    pub fn edit_request<R>(&self, f: impl FnOnce(&mut SessionRequest) -> R) -> R {
        let mut r = self.request.lock().unwrap_or_else(PoisonError::into_inner);
        f(&mut r)
    }

    pub fn edit_status<R>(&self, f: impl FnOnce(&mut StageStatus) -> R) -> R {
        let mut s = self.status.lock().unwrap_or_else(PoisonError::into_inner);
        f(&mut s)
    }

    pub fn status_snapshot(&self) -> StageStatus {
        let s = self.status.lock().unwrap_or_else(PoisonError::into_inner);
        s.clone()
    }

    fn begin_generation(&self) -> (u64, Sender<()>) {
        let g = self.gen.fetch_add(1, Ordering::SeqCst) + 1;
        let (tx, rx) = channel();
        self.quit.store(false, Ordering::Relaxed);
        self.hwnd.store(0, Ordering::Relaxed);
        self.session_src.store(0, Ordering::Relaxed);
        self.clear_frame_geom();
        *self.done_rx.lock().unwrap_or_else(PoisonError::into_inner) = Some((g, rx));
        *self.status.lock().unwrap_or_else(PoisonError::into_inner) = StageStatus::default();
        (g, tx)
    }

    /// 请求线程退出：置 quit + 向舞台窗口投 WM_QUIT（若已建窗）。幂等。
    fn shutdown_signal(&self) {
        self.quit.store(true, Ordering::Relaxed);
        self.edit_request(|r| {
            r.enabled = false;
            r.session_wanted = false;
            r.zoom_in_at = None;
        });
        post_quit(self.hwnd.load(Ordering::Relaxed));
    }

    /// 等待指定代线程的完成信号。返回 true=可安全 join。被新代覆盖或通道不存在
    /// 视为已完成（新代的 begin_generation 重置过一切，旧代收敛与此无关）；
    /// false=超时（调用侧 detach 保流程）。
    fn wait_done(&self, g: u64, timeout: Duration) -> bool {
        let mut slot = self.done_rx.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.as_ref().is_some_and(|(wg, _)| *wg != g) {
            return true;
        }
        match slot.take() {
            Some((_, rx)) => rx.recv_timeout(timeout).is_ok(),
            None => true,
        }
    }

    pub fn is_current(&self, gen: u64) -> bool {
        self.gen.load(Ordering::SeqCst) == gen
    }

    /// 当前会话纹理几何；None=无会话（全 0）。
    pub fn frame_geom(&self) -> Option<(u32, u32, i32, i32)> {
        let w = self.frame_w.load(Ordering::Relaxed);
        let h = self.frame_h.load(Ordering::Relaxed);
        if w <= 0 || h <= 0 {
            return None;
        }
        Some((
            w as u32,
            h as u32,
            self.frame_ox.load(Ordering::Relaxed) as i32,
            self.frame_oy.load(Ordering::Relaxed) as i32,
        ))
    }

    pub fn set_frame_geom(&self, w: u32, h: u32, origin: (i32, i32)) {
        self.frame_w.store(w as i64, Ordering::Relaxed);
        self.frame_h.store(h as i64, Ordering::Relaxed);
        self.frame_ox.store(origin.0 as i64, Ordering::Relaxed);
        self.frame_oy.store(origin.1 as i64, Ordering::Relaxed);
    }

    pub fn clear_frame_geom(&self) {
        self.frame_w.store(0, Ordering::Relaxed);
        self.frame_h.store(0, Ordering::Relaxed);
        self.frame_ox.store(0, Ordering::Relaxed);
        self.frame_oy.store(0, Ordering::Relaxed);
    }

    fn set_hwnd(&self, hwnd: i64) {
        self.hwnd.store(hwnd, Ordering::Relaxed);
    }

    fn set_session_src(&self, src: i64) {
        self.session_src.store(src, Ordering::Relaxed);
    }

    fn session_src_value(&self) -> i64 {
        self.session_src.load(Ordering::Relaxed)
    }
}

struct WorkerSlot {
    thread: Option<JoinHandle<()>>,
    running: bool,
    /// 启停边沿计数（幂等测试断言“重复 set 不重复建/毁”）。
    generation: AtomicU64,
}

/// 舞台控制面：server.rs（zoom.enabled.set / teardown）与 driver.rs（tick 状态推送）共享。
pub struct StageControl {
    rt: Arc<StageRuntime>,
    inner: Mutex<WorkerSlot>,
    launcher: StageLauncher,
}

impl StageControl {
    pub fn new() -> Self {
        Self::with_launcher(run_stage_loop)
    }

    /// 测试注入点：launcher 只跑逻辑不建窗（防单测弹真舞台窗口）。
    pub fn with_launcher(launcher: StageLauncher) -> Self {
        Self {
            rt: Arc::new(StageRuntime::new()),
            inner: Mutex::new(WorkerSlot {
                thread: None,
                running: false,
                generation: AtomicU64::new(0),
            }),
            launcher,
        }
    }

    /// 幂等启停。返回 true=发生了边沿动作。默认 JOIN_TIMEOUT=1500ms 足够 gs-win
    /// 真线程走完 stop_session→DestroyWindow→Drop（实测毫秒级），挂死时 detach 保流程。
    pub fn set_enabled(&self, on: bool) -> bool {
        let mut slot = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.running == on {
            drop(slot);
            if !on {
                // running 已 false：仍幂等清请求态（覆盖 enable 从未起线程的纯状态面）。
                self.rt.edit_request(|r| {
                    r.enabled = false;
                    r.session_wanted = false;
                });
                // @369：纯状态面同样清上代残留——否则 enable 从未起线程时
                // status_snapshot 持续报旧 ready/source_lost/reason。
                self.rt.edit_status(|s| {
                    s.ready = false;
                    s.session_active = false;
                    s.source_lost = false;
                    s.reason = None;
                });
            }
            return false;
        }
        if on {
            let (g, tx) = self.rt.begin_generation();
            self.rt.edit_request(|r| r.enabled = true);
            let rt = self.rt.clone();
            let launcher = self.launcher;
            slot.thread = Some(std::thread::spawn(move || {
                // 库/服务代码零 panic 路径：整个捕获/舞台线程体被 catch_unwind 兜底。
                let caught = catch_unwind(AssertUnwindSafe(|| launcher(&rt, g)));
                // 世代闸门：新代已开时旧代 panic 不再污染其 status。
                if caught.is_err() && rt.is_current(g) {
                    eprintln!("[sidecar] stage 线程 panic，已捕获并降级（不弹窗）");
                    rt.edit_status(|s| {
                        s.source_lost = true;
                        s.reason = Some("stage 线程 panic（已兜底）".to_string());
                    });
                }
                // done 信号走本代私有 channel（begin_generation 起新对），新代覆盖无害。
                let _ = tx.send(());
            }));
            slot.running = true;
            slot.generation.fetch_add(1, Ordering::Relaxed);
            true
        } else {
            slot.running = false;
            let handle = slot.thread.take();
            let g = self.rt.gen.load(Ordering::SeqCst);
            self.rt.shutdown_signal();
            drop(slot);
            if !self.rt.wait_done(g, JOIN_TIMEOUT) {
                eprintln!(
                    "[sidecar] stage 线程未在 {}ms 内退出（WM_QUIT 已投递），detach 继续收尾",
                    JOIN_TIMEOUT.as_millis()
                );
                // handle 直接丢弃 = detach：悬挂线程在 OS 层继续存活，不再阻塞收尾；
                // JoinHandle 的 Drop 不终止线程，无需 mem::forget。
            } else if let Some(h) = handle {
                let _ = h.join();
            }
            true
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.rt.snapshot().enabled
    }

    /// 观测/测试用：当前是否在向舞台请求建会话（enabled ∧ session_wanted）。
    pub fn session_desired(&self) -> bool {
        let r = self.rt.snapshot();
        r.enabled && r.session_wanted
    }

    pub fn generation(&self) -> u64 {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .generation
            .load(Ordering::Relaxed)
    }

    pub fn status_snapshot(&self) -> StageStatus {
        self.rt.status_snapshot()
    }

    /// 落一份 `config.update` 快照里的缩放参数（批 4；server.rs 收到快照时调）。
    /// 返回 version 是否变化——同 version 的重连补发不重复打日志。
    pub fn set_zoom_params(&self, version: u64, params: gs_win::state::ZoomParams) -> bool {
        self.rt.set_zoom_params(version, params)
    }

    /// driver 每 tick 调用：拿到「自己还没应用过」的参数版本与值（批 4）。
    pub fn zoom_params_if_changed(
        &self,
        seen: Option<u64>,
    ) -> Option<(u64, gs_win::state::ZoomParams)> {
        self.rt.zoom_params_if_changed(seen)
    }

    /// 改触发键后请求强制解开放大（server 调；driver 下 tick 消费）。
    pub fn request_release(&self) {
        self.rt.request_release();
    }

    /// driver 每 tick 取走强制 Release 请求。
    pub fn take_release(&self) -> bool {
        self.rt.take_release()
    }

    /// driver tick 每帧调用：把 ZoomMachine 现态推入共享请求。
    /// Idle→非 Idle 边沿刷新 `zoom_in_at`（首帧预算起点=“首按”）；→Idle 清请求。
    pub fn note_machine(&self, state: ViewState, scale: f32, cursor: Vec2) {
        self.rt.edit_request(|r| {
            let wanted = state != ViewState::Idle;
            if wanted && !r.session_wanted {
                r.zoom_in_at = Some(Instant::now());
            } else if !wanted {
                r.zoom_in_at = None;
            }
            r.session_wanted = wanted;
            r.scale = scale;
            r.cursor = cursor;
        });
    }

    /// 连接 teardown / 进程收尾：等价 set_enabled(false)，幂等。
    pub fn shutdown(&self) {
        self.set_enabled(false);
    }
}

impl Default for StageControl {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for StageControl {
    fn drop(&mut self) {
        // 兜底：控制面被丢弃（含 panic  unwind 路径）也要走 WM_QUIT+限时 join。
        let _ = self.set_enabled(false);
    }
}

const POLL: Duration = Duration::from_millis(2);
/// teardown join 预算：真线程收尾（stop_session+DestroyWindow）毫秒级，留大余量。
const JOIN_TIMEOUT: Duration = Duration::from_millis(1500);
/// 会话失败（源丢失/无前台/start_session 错误）后的重建重试间隔。
const RETRY_DELAY: Duration = Duration::from_millis(500);
/// 「无前台窗口」这条降级原因的文案。OCR（批 2 预备）：日志的「同因只打一次」
/// 前判与 `status.reason` 赋值必须同源——改文案时若只改一处，前判失配，
/// 这条日志就退回每 `RETRY_DELAY`（500ms）刷一遍。
const REASON_NO_FOREGROUND: &str = "源丢失：无前台窗口";
const FRAME_POOL_BUFFERS: u32 = 2;
const STAGE_TITLE: &str = "GuideSense Stage";
/// view.frame.flags bit0（WP3b）：捕获源丢失，舞台会话已回隐藏 IDLE。
pub const FLAG_STAGE_SOURCE_LOST: u32 = 1 << 0;

/// 舞台线程默认 launcher：2ms 轮询 [pump_events → 状态迁移 → 帧泵/呈现]。
/// 无会话时不 poll 不 render（决策 3：IDLE 零帧率）；首帧走 render_forced 绕开
/// 100ms 呈现节奏（spike 冒烟同款判据路径）。
/// 世代 `gen` 由 `StageControl::set_enabled` 分配；被新代取代后本线程任何共享写都闭嘴。
pub fn run_stage_loop(rt: &StageRuntime, gen: u64) {
    let mut pipeline: Option<CapturePipeline> = None;
    let mut stage: Option<Stage> = None;
    let mut retry_at: Option<Instant> = None;
    // (首按戳, 会话建立时刻)；首帧 render_forced 成功后置 None。
    let mut pending_first: Option<(Option<Instant>, Instant)> = None;

    loop {
        // 世代闸门：被新代取代（enable 重开撞旧代退出窗口）或 quit → 立刻退出，
        // 绝不触碰新代状态。
        if rt.quit_requested() || !rt.is_current(gen) {
            break;
        }
        if let Some(st) = stage.as_ref() {
            if !st.window().pump_events() {
                eprintln!("[sidecar] stage 窗口收到 WM_QUIT，线程退出");
                break;
            }
        }
        let req = rt.snapshot();
        if !req.enabled {
            break;
        }
        if pipeline.is_none() && retry_at.map_or(true, |t| Instant::now() >= t) {
            match open_parts(rt) {
                Ok((p, s)) => {
                    pipeline = Some(p);
                    stage = Some(s);
                }
                Err(msg) => {
                    eprintln!("[sidecar] stage 建设备/窗口失败: {msg}");
                    rt.edit_status(|s| s.reason = Some(msg));
                    retry_at = Some(Instant::now() + RETRY_DELAY);
                }
            }
        }
        if let (Some(pipe), Some(stg)) = (pipeline.as_mut(), stage.as_mut()) {
            if req.session_wanted && !pipe.has_session() {
                if retry_at.map_or(true, |t| Instant::now() >= t) {
                    try_start(
                        rt,
                        pipe,
                        stg,
                        req.zoom_in_at,
                        &mut pending_first,
                        &mut retry_at,
                    );
                }
            } else if !req.session_wanted && pipe.has_session() {
                // ZOOM_OUT→IDLE：毁会话、隐藏舞台、保留设备/帧池（决策 3）。
                let _ = pipe.stop_session();
                stg.window().set_visible(false);
                // OCR：释放 SRV，防采样帧纹理滞留显存（IDLE 显存预算要求立即归零）。
                stg.release_frame();
                rt.set_session_src(0);
                rt.clear_frame_geom();
                pending_first = None;
                rt.edit_status(|s| s.session_active = false);
                eprintln!("[sidecar] stage session stopped (IDLE, 零帧率)");
            }
            if pipe.has_session() {
                // 批 6B（ADR-0009 决策 1）：**每帧**都要重取，故同样得尊重钉住值——
                // 这里判的是「当前源是否还有效」，钉住时源就是那个 HWND，用户把前台
                // 切去设置页点选窗口不该触发源丢失；改选新句柄则在此判不等 → 走既有
                // source_lost→RETRY_DELAY→try_start 换源链。未钉住 ⇒ 逐帧跟前台，不变。
                let fg = effective_target();
                if fg == 0 || fg != rt.session_src_value() {
                    source_lost(
                        rt,
                        pipe,
                        stg,
                        "源丢失：前台窗口切换/最小化/关闭",
                        &mut pending_first,
                    );
                    retry_at = Some(Instant::now() + RETRY_DELAY);
                } else {
                    match pipe.poll_frame() {
                        Ok(Some(_info)) => {
                            // §8.2：光标屏幕坐标平移到纹理坐标后裁剪（会话建立时已登记
                            // 窗口物理尺寸+原点）；无登记时退化旧语义（单主显无更坏结果）。
                            let (fw, fh, ox, oy) = rt.frame_geom().unwrap_or_else(|| {
                                let (w, h) = stg.window().size();
                                (w, h, 0, 0)
                            });
                            let src = frame_source_rect(req.cursor, req.scale, fw, fh, (ox, oy));
                            let forced = pending_first.is_some();
                            if let Some(tex) = pipe.frame_texture() {
                                if forced {
                                    match stg.render_forced(tex, &src) {
                                        Ok(()) => {
                                            if let Some((zin, started)) = pending_first.take() {
                                                let ms = zin
                                                    .map(|t| t.elapsed().as_secs_f64() * 1000.0)
                                                    .unwrap_or_else(|| {
                                                        started.elapsed().as_secs_f64() * 1000.0
                                                    });
                                                eprintln!("[sidecar] stage first_frame_ms={ms:.1}");
                                                rt.edit_status(|s| s.first_frame_ms = Some(ms));
                                            }
                                        }
                                        Err(e) => {
                                            eprintln!("[sidecar] stage 首帧呈现失败: {e:?}");
                                            retry_at = Some(Instant::now() + RETRY_DELAY);
                                        }
                                    }
                                } else {
                                    stg.mark_dirty();
                                    match stg.render(tex, &src, Instant::now()) {
                                        Ok(_presented) => {}
                                        Err(e) => {
                                            eprintln!("[sidecar] stage 呈现失败: {e:?}");
                                            rt.edit_status(|s| {
                                                s.reason = Some(format!("呈现失败: {e:?}"))
                                            });
                                        }
                                    }
                                }
                            }
                        }
                        Ok(None) => {}
                        Err(e) => {
                            source_lost(
                                rt,
                                pipe,
                                stg,
                                &format!("源丢失：会话轮询失败: {e:?}"),
                                &mut pending_first,
                            );
                            retry_at = Some(Instant::now() + RETRY_DELAY);
                        }
                    }
                }
            }
        }
        std::thread::sleep(POLL);
    }

    // 退出顺序：stop_session 先行 → 窗口(Drop→DestroyWindow) → 管线/设备。
    if let Some(pipe) = pipeline.as_mut() {
        let _ = pipe.stop_session();
    }
    drop(stage);
    drop(pipeline);
    // 世代闸门：新代已开时旧代不得覆写新代状态/几何（begin_generation 已重置一切）。
    if rt.is_current(gen) {
        rt.set_session_src(0);
        rt.set_hwnd(0);
        rt.clear_frame_geom();
        rt.edit_status(|s| {
            s.session_active = false;
            s.ready = false;
        });
        eprintln!("[sidecar] stage 线程收尾完成（stop_session→窗口销毁→设备释放）");
    } else {
        eprintln!("[sidecar] stage 旧代线程收尾（gen {gen} 已被取代，未触碰共享状态）");
    }
}

/// 决策 3“开启=建设备/帧池，不建会话”+ 隐藏舞台窗口（IDLE 不可见）。
fn open_parts(rt: &StageRuntime) -> Result<(CapturePipeline, Stage), String> {
    let pipe = gs_win::capture::open_bgra_pipeline(None, FRAME_POOL_BUFFERS)
        .map_err(|e| format!("CapturePipeline::open: {e:?}"))?;
    let dev = pipe.device();
    let stg = Stage::create(
        &dev.device,
        &dev.context,
        StagePlacement::PrimaryFullscreen,
        STAGE_TITLE,
        None,
    )
    .map_err(|e| format!("Stage::create: {e:?}"))?;
    // create 已改创建即隐藏（gs-win P1）；此处显式隐藏 = 语义等价幂等，保留为契约提醒。
    stg.window().set_visible(false);
    rt.set_hwnd(stg.window().hwnd_raw() as i64);
    rt.edit_status(|s| {
        s.ready = true;
        // @643：建设备失败 reason 前缀实为 "CapturePipeline::open"/"Stage::create"
        // ——原实现清 "stage 建设备" 前缀永不匹配（死代码），改正后重试成功可自愈。
        let stale = s.reason.as_deref().is_some_and(|r| {
            r.starts_with("CapturePipeline::open") || r.starts_with("Stage::create")
        });
        if stale {
            s.reason = None;
        }
    });
    Ok((pipe, stg))
}

fn try_start(
    rt: &StageRuntime,
    pipe: &mut CapturePipeline,
    stg: &mut Stage,
    zoom_in_at: Option<Instant>,
    pending_first: &mut Option<(Option<Instant>, Instant)>,
    retry_at: &mut Option<Instant>,
) {
    // 批 6B：会话**建立**时的目标（与帧循环同源，钉住即锁窗）。null 只可能出现在
    // 未钉住且无前台时 ⇒ 下面的「无前台窗口」重试臂与 REASON_NO_FOREGROUND 文案照旧。
    let fg = effective_ptr();
    if fg.is_null() {
        // 批 2 预备：失败不静默（批 1 OCR 同款口径）。这条原先只写 status 不打日志，
        // `GetForegroundWindow=0`（无交互桌面）时表现为「静默重试 500ms×N 直到超时」，
        // 冒烟/验收只看到 stage_e2e「10s 内未见 start_session_ms 日志」，查不到原因。
        // 同因只打一次：status.reason 已写过就不重复，避免 500ms 重试刷屏。
        let announced = rt
            .status_snapshot()
            .reason
            .as_deref()
            .is_some_and(|r| r.starts_with(REASON_NO_FOREGROUND));
        if !announced {
            eprintln!(
                "[sidecar] stage 无前台窗口（GetForegroundWindow=0）：{RETRY_DELAY:?} 后重试建会话。\
                 交互桌面缺失属环境限制；真机若持续出现请查总开关/前台窗可否被 WGC 捕获"
            );
        }
        *retry_at = Some(Instant::now() + RETRY_DELAY);
        rt.edit_status(|s| {
            s.source_lost = true;
            s.reason = Some(REASON_NO_FOREGROUND.to_string());
        });
        return;
    }
    let opts = SessionOptions::default();
    // OCR：自计时而非复用 zoom_in_at——边沿戳在 500ms 重试链上不刷新，复用会把
    // 重试等待计进管线延迟，虚高误判 150ms 预算（first_frame_ms 仍以边沿为锚）。
    let t_open = Instant::now();
    let started = CaptureItem::create_for_raw_hwnd(fg as usize)
        .and_then(|item| pipe.start_session(&item, &opts));
    let open_ms = t_open.elapsed().as_secs_f64() * 1000.0;
    match started {
        Ok((w, h)) => {
            *retry_at = None;
            rt.set_session_src(fg as i64);
            // §8.2：登记纹理几何（WGC 帧尺寸=窗口矩形尺寸；原点=GetWindowRect 左上）。
            rt.set_frame_geom(w, h, window_rect_origin(fg));
            stg.window().set_visible(true);
            *pending_first = Some((zoom_in_at, Instant::now()));
            rt.edit_status(|s| {
                s.session_active = true;
                s.source_lost = false;
                if s.reason
                    .as_deref()
                    .map_or(false, |r| r.starts_with("源丢失"))
                {
                    s.reason = None;
                }
            });
            eprintln!("[sidecar] stage session started {w}x{h}");
            // 两段打点分离（2026-12-29 E_FAIL 排查后决策）：start_session_ms=
            // 管线自有延迟（本次调用→会话建好，确定性，判 150ms 预算；OCR 修订：
            // 自计时，不受重试链上的旧边沿戳影响）；first_frame_ms=含被摄窗口下次
            // 重绘的内容延迟（第三方大窗口实测 150–210ms，非本库可控，锚=首按边沿）。
            eprintln!("[sidecar] stage start_session_ms={open_ms:.1}");
        }
        Err(e) => {
            *retry_at = Some(Instant::now() + RETRY_DELAY);
            rt.edit_status(|s| {
                s.source_lost = true;
                s.reason = Some(format!("源丢失：start_session 失败: {e:?}"));
            });
            eprintln!("[sidecar] stage start_session 失败: {e:?}");
        }
    }
}

fn source_lost(
    rt: &StageRuntime,
    pipe: &mut CapturePipeline,
    stg: &mut Stage,
    reason: &str,
    pending_first: &mut Option<(Option<Instant>, Instant)>,
) {
    let _ = pipe.stop_session();
    stg.window().set_visible(false);
    stg.release_frame(); // OCR：同 IDLE——立即放掉帧纹理 SRV
    rt.set_session_src(0);
    rt.clear_frame_geom();
    *pending_first = None;
    rt.edit_status(|s| {
        s.session_active = false;
        s.source_lost = true;
        s.reason = Some(reason.to_string());
    });
    eprintln!("[sidecar] stage {reason}");
}

// ---------------------------------------------------------------------------
// 单测（无真机依赖：布局桥接 / 幂等启停 / 会话门 / join 超时不悬挂）
// ---------------------------------------------------------------------------

#[cfg(test)]
#[path = "stage_tests.rs"]
mod tests;
