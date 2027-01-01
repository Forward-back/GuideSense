//! 局部放大镜控制面（批 5A / PRD FR-04、验收 A2）。
//!
//! **线程模型**：放大镜自有 UI 线程。`gs-win/src/lens.rs:29-30` 要求
//! `open`/`update`/`close`/`pump_messages` 在同一 UI 线程串行，且点击穿透依赖持续泵消息；
//! 而 `zoom.enabled.set=false` 时舞台线程根本不存在（`gs-sidecar/src/stage.rs:638` 起停条件），
//! 与 FR-04「整屏缩放不可用时放大镜仍可用」冲突 ⇒ 必须自有线程。范式抄
//! `gs-sidecar/src/stage.rs` 的 `StageControl`：共享状态 + 惰性 spawn + `catch_unwind` +
//! join 超时后 detach + `Drop` 兜底，另加 `launcher` 函数指针注入，使单测不弹真窗。
//!
//! **跨边界一律裸句柄**：`gs-sidecar` 零 `windows` 依赖（见 `stage.rs` 的「HWND 传递终态」
//! 注释），圆角裁剪通过 `gs_win::shape::apply_rounded_raw(usize, ...)` 完成——句柄统一用
//! `usize`（对齐 `capture::CaptureItem::create_for_raw_hwnd` 的既有口径，一个 crate 一种裸句柄类型）。
//!
//! **参数来源**：`magnifier.set`（协议 0x04，宽高为**逻辑像素**）。不走
//! `config.update`——控制平面已有显式消息，且 `snapshot.rs:8` 明确 sidecar 不消费
//! `magnifier.*` 键，避免同一参数两处解释。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use gs_win::lens::{
    clamp_zoom, cursor_position, monitor_bounds, pick_bounds, pump_messages, take_quit_request,
    CursorMode, Lens, LensMode, LensOptions,
};
use gs_win::shape::{apply_rounded_raw, DEFAULT_CORNER_RADIUS_LOGICAL};

/// 跟随节拍。spike 实测 `WM_TIMER` 16ms 只有约 40Hz（`lens.rs:22-23`），故用 sleep 循环。
pub const TICK: Duration = Duration::from_millis(16);
/// 关闭态的空转节拍：线程留在原地等下一条命令，避免频繁 spawn/join 与句柄抖动。
pub const IDLE_TICK: Duration = Duration::from_millis(50);
/// `open` 失败后的退避（防止每拍重试刷错误日志与 GDI 调用）。
pub const RETRY_BACKOFF: Duration = Duration::from_millis(300);
/// 连续 `open` 失败上限：到顶即放弃重试，直到控制面再下发一次 `magnifier.set`
/// 或尺寸/DPI 键变化（OCR 批 5A：非交互会话里 `MagInitialize` 可能永久 FALSE，
/// 无上限退避等于每 300ms 一次 GDI 尝试 + 一条诊断，而控制平面毫不知情）。
pub const MAX_OPEN_RETRY: u32 = 5;
/// 变换失败后的重试倒拍数（`TICK` 16ms × 16 ≈ 250ms）：失败期间不再每拍发调用，
/// 也只在失败边沿分配一次诊断字符串（热路径不刷锁不刷堆）。
pub const ZOOM_RETRY_TICKS: u32 = 16;
/// join 等待上限，超时即 detach（对齐 `stage.rs` 的 `JOIN_TIMEOUT` 口径）。
pub const JOIN_TIMEOUT: Duration = Duration::from_millis(1500);

// 纯几何 / 夹紧层（逻辑尺寸范围、`LensReq` / `Applied` 两个数据键与四个纯函数）拆到
// `lensgeom.rs`（AGENTS.md 文件上限 500，本文件加完批 5A 的夹取与放弃态已到 512 行）。
// 这里再导出，`crate::lensctl::*` 的既有引用路径与单测的 `use super::*` 都不受影响。
pub use crate::lensgeom::{
    clamp_size, clamp_to_monitor, need_reopen, plan_key, Applied, LensReq, MIN_LENS_PX,
    SIZE_MAX_LOGICAL, SIZE_MIN_LOGICAL,
};

/// 放大镜线程可见状态（诊断与单测断言用，不进协议）。
#[derive(Debug, Clone, PartialEq)]
pub struct LensStatus {
    pub running: bool,
    pub open: bool,
    pub updates: u64,
    pub applied: Option<Applied>,
    pub last_error: Option<String>,
}

/// 控制面 ↔ 放大镜线程的共享面。
#[derive(Debug, Default)]
pub struct LensShared {
    // 字段 crate 内可见（同 `stage.rs` 的共享态口径）：`run_lens_loop` 与两侧单测都要
    // 直接读门位与诊断，对外 API 仍只走方法。
    pub(crate) req: Mutex<LensReq>,
    pub(crate) applied: Mutex<Option<Applied>>,
    pub(crate) last_error: Mutex<Option<String>>,
    /// 已放弃重试的窗口键（连败到 `MAX_OPEN_RETRY`）；等于当前键时本拍不再尝试建窗。
    pub(crate) giveup: Mutex<Option<Applied>>,
    pub(crate) stop: AtomicBool,
    pub(crate) running: AtomicBool,
    pub(crate) open: AtomicBool,
    pub(crate) updates: AtomicU64,
}

impl LensShared {
    /// 取当前请求快照（锁毒化不影响：值类型，取到即是最近一次写入）。
    pub fn request(&self) -> LensReq {
        *self.req.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 写入新请求，返回旧的 `enabled`（供上层判断启停边沿）。
    pub fn set_request(&self, req: LensReq) -> bool {
        let mut guard = self.req.lock().unwrap_or_else(PoisonError::into_inner);
        let prev = guard.enabled;
        *guard = req;
        prev
    }

    /// 透镜窗口已建好：记录键、置 open。**不清诊断**——诊断的清点在成功建窗处显式
    /// 调 `clear_error`（否则 `note_open` 之后记的非致命项会被抹掉，见 `run_lens_loop`）。
    pub fn note_open(&self, applied: Applied) {
        *self.applied.lock().unwrap_or_else(PoisonError::into_inner) = Some(applied);
        self.open.store(true, Ordering::SeqCst);
    }

    /// 透镜已关闭：键归 None。
    pub fn note_closed(&self) {
        *self.applied.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.open.store(false, Ordering::SeqCst);
    }

    /// 记最近一次失败原因（后写覆盖前写；诊断用，不做累加）。
    pub fn note_error(&self, msg: impl Into<String>) {
        *self.last_error.lock().unwrap_or_else(PoisonError::into_inner) = Some(msg.into());
    }

    /// 清掉陈旧诊断（OCR 批 5A：一次瞬时失败若永不清理，之后健康的透镜也会一直被
    /// 报成「有错误」）。只在建窗成功后调用。
    pub fn clear_error(&self) {
        *self.last_error.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// 当前被放弃重试的键（None = 未放弃）。
    pub fn giveup_key(&self) -> Option<Applied> {
        *self.giveup.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_giveup(&self, key: Option<Applied>) {
        *self.giveup.lock().unwrap_or_else(PoisonError::into_inner) = key;
    }

    /// 累计跟随帧数。
    pub fn bump_updates(&self) {
        self.updates.fetch_add(1, Ordering::Relaxed);
    }

    pub fn status(&self) -> LensStatus {
        LensStatus {
            running: self.running.load(Ordering::SeqCst),
            open: self.open.load(Ordering::SeqCst),
            updates: self.updates.load(Ordering::Relaxed),
            applied: *self.applied.lock().unwrap_or_else(PoisonError::into_inner),
            last_error: self.last_error.lock().unwrap_or_else(PoisonError::into_inner).clone(),
        }
    }
}

/// 放大镜线程入口（`fn` 指针，可被测试替换成无窗 fake）。
pub type LensLauncher = fn(&Arc<LensShared>);

/// 关掉透镜并归还引用计数（`Lens::close` 幂等，`Drop` 亦走同一路径）。
fn close_lens(lens: &mut Option<Lens>, shared: &LensShared) {
    if let Some(mut l) = lens.take() {
        l.close();
    }
    shared.note_closed();
}

/// 放大镜 UI 线程主循环：泵消息 → 按请求开/关/跟随。
///
/// 退出条件：`stop` 置位或泵到过 `WM_QUIT`（外部向透镜窗 PostQuitMessage 的兜底）。
/// 无论怎么走，退出前都关闭透镜——`MagShowSystemCursor(false)` 是进程级的，
/// 线程 panic 时由 `Lens::Drop` + 控制面 `catch_unwind` 兜底恢复。
pub fn run_lens_loop(shared: &Arc<LensShared>) {
    let mut lens: Option<Lens> = None;
    let mut applied: Option<Applied> = None;
    let mut last_zoom = f32::NAN;
    let mut open_fails: u32 = 0;
    let mut zoom_retry_ticks: u32 = 0;
    let mut zoom_err_pending = false;

    while !shared.stop.load(Ordering::SeqCst) && !take_quit_request() {
        let req = shared.request();
        // 每拍先泵：点击穿透/不抢焦点全靠消息被消化（lens.rs:879 注释）。
        pump_messages();

        if !req.enabled {
            if lens.is_some() {
                close_lens(&mut lens, shared);
                applied = None;
            }
            std::thread::sleep(IDLE_TICK);
            continue;
        }

        let cursor = cursor_position();
        let Some(planned) = plan_key(cursor, &req) else {
            std::thread::sleep(IDLE_TICK);
            continue;
        };
        // bounds 每拍算一次：既用于把透镜夹进当前显示器，也直接喂给 `update`。
        let bounds = cursor
            .and_then(|c| monitor_bounds(c).map(|(work, mon)| pick_bounds(work, mon, c)));
        let (want, over_monitor) = clamp_to_monitor(planned, bounds);
        if over_monitor {
            // 只在真的夹了时留诊断（否则每拍分配字符串）。
            shared.note_error(format!(
                "透镜尺寸超出显示器，已按屏幕夹到 {}×{}px",
                want.width_px, want.height_px
            ));
        }
        if shared.giveup_key() == Some(want) {
            // 该键已连败到上限：停在这里等键变化或控制面重新下发，不做重试风暴。
            std::thread::sleep(IDLE_TICK);
            continue;
        }

        if need_reopen(applied, want) {
            close_lens(&mut lens, shared);
            applied = None;
            let opts = LensOptions {
                width: want.width_px,
                height: want.height_px,
                zoom: clamp_zoom(req.zoom),
                mode: LensMode::Center,
                cursor_mode: CursorMode::default_for(LensMode::Center),
                // 放大镜默认对屏幕共享可见（docs/02-架构设计.md §5.5），故不设 WDA。
                exclude_from_capture: false,
            };
            match Lens::open(&opts) {
                Ok(mut l) => {
                    // 首帧立刻定位，避免新开窗口在默认位置闪一下。
                    if let Some(c) = cursor {
                        l.update(c, bounds);
                        shared.bump_updates();
                    }
                    last_zoom = l.zoom();
                    open_fails = 0;
                    zoom_retry_ticks = 0;
                    zoom_err_pending = false;
                    applied = Some(want);
                    shared.note_open(want);
                    shared.clear_error();
                    shared.set_giveup(None);
                    if let Err(code) = apply_rounded_raw(
                        l.host_handle_raw(),
                        want.width_px,
                        want.height_px,
                        DEFAULT_CORNER_RADIUS_LOGICAL,
                        want.dpi,
                    ) {
                        // 圆角失败不致命：放大镜功能正常，只是直角，记诊断不关窗。
                        // 必须排在 `clear_error` 之后，否则会被一起抹掉。
                        shared.note_error(format!(
                            "SetWindowRgn 圆角裁剪失败（GetLastError={code}，放大镜呈直角）"
                        ));
                    }
                }
                Err(e) => {
                    open_fails += 1;
                    shared.note_error(format!("Lens::open 失败（第 {open_fails} 次）：{e}"));
                    if open_fails >= MAX_OPEN_RETRY {
                        eprintln!(
                            "[lens] 连续 {open_fails} 次建窗失败，暂停重试（再发一次 magnifier.set 或改尺寸可恢复）"
                        );
                        shared.set_giveup(Some(want));
                        open_fails = 0;
                    }
                    std::thread::sleep(RETRY_BACKOFF);
                    continue;
                }
            }
        } else if let Some(l) = lens.as_mut() {
            if zoom_retry_ticks > 0 {
                zoom_retry_ticks -= 1;
            } else if (req.zoom - last_zoom).abs() > 1e-3 {
                match l.set_zoom(req.zoom) {
                    // set_zoom 后必须再 update 一次才会按新倍率换算源矩形（lens.rs:706）。
                    Ok(z) => {
                        last_zoom = z;
                        zoom_err_pending = false;
                    }
                    Err(e) => {
                        // 失败按 `ZOOM_RETRY_TICKS` 退避重试，诊断只在边沿写一次：
                        // 每拍 String 分配 + 抢锁会违背本循环的热路径约束（OCR 批 5A）。
                        zoom_retry_ticks = ZOOM_RETRY_TICKS;
                        if !zoom_err_pending {
                            zoom_err_pending = true;
                            shared.note_error(format!(
                                "MagSetWindowTransform 失败：{e}（已按 250ms 退避重试）"
                            ));
                        }
                    }
                }
            }
            if let Some(c) = cursor {
                l.update(c, bounds);
                shared.bump_updates();
            }
        }

        std::thread::sleep(TICK);
    }

    close_lens(&mut lens, shared);
    // 退出前再泵一次，把 DestroyWindow 同步投递的 WM_DESTROY 消化掉。
    pump_messages();
}

/// 控制面句柄（`Server` 持有，生命周期 = 一次连接）。
pub struct LensCtl {
    shared: Arc<LensShared>,
    thread: Mutex<Option<JoinHandle<()>>>,
    launcher: LensLauncher,
}

impl LensCtl {
    /// 生产构造：真实放大镜线程。
    pub fn new() -> Self {
        Self::with_launcher(run_lens_loop)
    }

    /// 注入 launcher（单测用无窗 fake，避免 CI/开发机上弹真放大镜窗）。
    pub fn with_launcher(launcher: LensLauncher) -> Self {
        Self {
            shared: Arc::new(LensShared::default()),
            thread: Mutex::new(None),
            launcher,
        }
    }

    /// 设定放大镜参数（`magnifier.set` 的真消费点）。宽高越界在此夹紧。
    /// 返回 `true` = 本次调用启动了放大镜线程（关→开边沿）。
    pub fn set_params(&self, enabled: bool, zoom: f32, width_logical: f32, height_logical: f32) -> bool {
        let (w, h, clamped) = clamp_size(width_logical, height_logical);
        // 控制面显式下发即重新起算建窗重试：放弃态只压住自动重试，不该挡住用户的下一次请求。
        self.shared.set_giveup(None);
        if clamped {
            self.shared
                .note_error(format!("magnifier 尺寸 {width_logical}×{height_logical} 越界，已夹到 {w}×{h}"));
        }
        let prev = self.shared.set_request(LensReq {
            enabled,
            zoom: clamp_zoom(zoom),
            width_logical: w,
            height_logical: h,
        });
        if !enabled {
            // 线程不退出（下一拍自己关窗），避免关/开抖动导致 spawn 风暴。
            return false;
        }
        if self.shared.running.load(Ordering::SeqCst) {
            return !prev;
        }
        self.spawn();
        true
    }

    fn spawn(&self) {
        self.shared.stop.store(false, Ordering::SeqCst);
        self.shared.running.store(true, Ordering::SeqCst);
        let shared = Arc::clone(&self.shared);
        let launcher = self.launcher;
        let handle = std::thread::spawn(move || {
            // panic 不得让 running 卡在 true（否则再也起不来）。
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| launcher(&shared)));
            if r.is_err() {
                eprintln!("[lens] 放大镜线程异常退出，已停止跟随");
            }
            shared.running.store(false, Ordering::SeqCst);
            shared.open.store(false, Ordering::SeqCst);
        });
        *self.thread.lock().unwrap_or_else(PoisonError::into_inner) = Some(handle);
    }

    /// 关掉放大镜（总开关关闭 / 断开连接时调用）。
    pub fn stop(&self) {
        let req = self.shared.request();
        self.shared.set_request(LensReq {
            enabled: false,
            ..req
        });
    }

    /// 停止线程并 join（超时 detach）。幂等。
    pub fn shutdown(&self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        let handle = self.thread.lock().unwrap_or_else(PoisonError::into_inner).take();
        let Some(h) = handle else { return };
        let deadline = std::time::Instant::now() + JOIN_TIMEOUT;
        while !h.is_finished() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        if h.is_finished() {
            let _ = h.join();
        } else {
            eprintln!("[lens] 放大镜线程 join 超时，detach（透镜窗随进程退出销毁）");
        }
    }

    pub fn is_running(&self) -> bool {
        self.shared.running.load(Ordering::SeqCst)
    }

    pub fn is_open(&self) -> bool {
        self.shared.open.load(Ordering::SeqCst)
    }

    pub fn request(&self) -> LensReq {
        self.shared.request()
    }

    pub fn status(&self) -> LensStatus {
        self.shared.status()
    }
}

impl Default for LensCtl {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for LensCtl {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
#[path = "lensctl_tests.rs"]
mod tests;
