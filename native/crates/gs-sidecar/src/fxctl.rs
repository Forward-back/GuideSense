//! 光标特效通道（FR-06 / PRD:156-164，验收 A6）。
//!
//! **线程模型**：与放大镜同范式（见 `lensctl.rs` 头注）——自有线程 + 共享态 +
//! 惰性 spawn + `catch_unwind` + join 超时 detach + `launcher` 注入口（单测不弹真窗）。
//! 特效层是 layered 窗，创建/`UpdateLayeredWindow` 必须串行在一处，且跟随光标要求
//! 16ms 级节拍；舞台线程按 `zoom.enabled.set` 启停（`stage.rs:638`），不能借用。
//!
//! **参数来源**：`fx.set`（三开关）+ `fx.style.params`（样式 JSON）。**不走
//! `config.update`**——协议已为这两件事留了显式消息（`gs-protocol/src/messages.rs:215-246`），
//! 一处解释一处消费；`config.update` 只带设置页原文，若在 sidecar 再解析一遍就会有两套口径
//! （与 `lensctl.rs:14-16` 的放大镜口径一致）。
//!
//! **不做的事**：`spotlight`（聚光）本批只记开关位与一条诊断，不绘制——PRD:158 / A4(PRD:357)
//! 要求它与高亮环、波纹可分别开关并保持内置样式，但压暗要覆盖整屏、与放大镜叠层的观感需
//! owner 目视定稿（第七轮问答卡：批 5B 只做环与波纹，聚光随批 5C 形状通道一起做）。
//! 系统光标隐藏不在本模块执行，而是把意愿位交给 `lensctl`（`FxReq::hide_lens_cursor`），
//! 因为 `MagShowSystemCursor` 的引用计数归放大镜管（`gs-win/src/lens.rs:388`）。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use gs_win::dpi::{monitor_dpi_at, scale_from_dpi};
use gs_win::fxlayer::{left_button_down, FxLayer};
use gs_win::lens::{acquire_cursor_hide, cursor_position, release_cursor_hide};
use gs_win::fxpaint::{
    breath_offset_logical, side_logical, PaintParams, RingFrame, Ripple,
    RippleSet, RippleStyle, RingStyle,
};

/// 跟随节拍（与放大镜同口径：spike 实测 `WM_TIMER` 16ms 只能到约 40Hz，故用 sleep 循环）。
pub const TICK: Duration = Duration::from_millis(16);
/// 无特效可画 / 总开关关闭时的空转节拍。
pub const IDLE_TICK: Duration = Duration::from_millis(50);
/// 建层失败后的退避。
pub const RETRY_BACKOFF: Duration = Duration::from_millis(300);
/// 连续建层失败上限：到顶只停止重试并留一条日志，直到控制面再下发一次参数。
pub const MAX_OPEN_RETRY: u32 = 5;
/// join 等待上限，超时即 detach（对齐 `lensctl::JOIN_TIMEOUT`）。
pub const JOIN_TIMEOUT: Duration = Duration::from_millis(1500);

/// 特效线程的请求（`fx.set` + `fx.style.params` 的合并视图，不进协议）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FxReq {
    /// 总开关：false 时线程留着但什么都不画（避免关/开抖动引发 spawn 风暴）。
    pub enabled: bool,
    /// 高亮环（PRD:156）。
    pub ring: bool,
    /// 左键波纹（PRD:159-161）。
    pub ripple: bool,
    /// 聚光：本批不实装，仅留诊断。
    pub spotlight: bool,
    /// 环样式（来自 `fx.style.params`，缺省即内置默认）。
    pub style: RingStyle,
    /// 波纹样式。
    pub ripple_style: RippleStyle,
    /// 是否隐藏未放大的系统光标（高亮环替代它，避免「光标 + 环」双影）。
    /// 走 `lens::acquire_cursor_hide` 的引用计数，与放大镜共享同一决定（见模块头）。
    pub hide_system_cursor: bool,
}

impl Default for FxReq {
    fn default() -> Self {
        Self {
            enabled: false,
            ring: false,
            ripple: false,
            spotlight: false,
            style: RingStyle::default(),
            ripple_style: RippleStyle::default(),
            hide_system_cursor: false,
        }
    }
}

impl FxReq {
    /// 本拍是否真的需要一块可见的层。
    pub fn visible(&self) -> bool {
        self.enabled && (self.ring || self.ripple)
    }
}

/// 特效线程可见状态（诊断与单测断言用，不进协议）。
#[derive(Debug, Clone, PartialEq)]
pub struct FxStatus {
    pub running: bool,
    pub visible: bool,
    pub frames: u64,
    pub last_painted_px: u64,
    pub last_error: Option<String>,
}

/// 控制面 ↔ 特效线程的共享面。
#[derive(Debug, Default)]
pub struct FxShared {
    // 字段 crate 内可见（同 `lensctl`）：线程与两侧单测都要直接读门位与诊断。
    pub(crate) req: Mutex<FxReq>,
    /// 每次 `set_request` 递增。建层连续失败到上限后，线程靠它判断「控制面是不是又下发了
    /// 新参数」，没有新参数就不再重试建层（见 `run_fx_loop` 的 `stalled_gen`）。
    pub(crate) request_gen: AtomicU64,
    pub(crate) last_error: Mutex<Option<String>>,
    pub(crate) stop: AtomicBool,
    pub(crate) running: AtomicBool,
    pub(crate) visible: AtomicBool,
    pub(crate) frames: AtomicU64,
    pub(crate) last_painted_px: AtomicU64,
}

impl FxShared {
    pub fn request(&self) -> FxReq {
        *self.req.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 写入新请求，返回旧的 `enabled`（供上层判断启停边沿）。
    pub fn set_request(&self, req: FxReq) -> bool {
        let mut guard = self.req.lock().unwrap_or_else(PoisonError::into_inner);
        let prev = guard.enabled;
        *guard = req;
        self.request_gen.fetch_add(1, Ordering::SeqCst);
        prev
    }

    pub fn note_frame(&self, painted_px: u32) {
        self.frames.fetch_add(1, Ordering::Relaxed);
        self.last_painted_px.store(painted_px as u64, Ordering::Relaxed);
        self.visible.store(true, Ordering::SeqCst);
    }

    pub fn note_hidden(&self) {
        self.visible.store(false, Ordering::SeqCst);
    }

    pub fn note_error(&self, msg: impl Into<String>) {
        *self.last_error.lock().unwrap_or_else(PoisonError::into_inner) = Some(msg.into());
    }

    pub fn clear_error(&self) {
        *self.last_error.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    pub fn status(&self) -> FxStatus {
        FxStatus {
            running: self.running.load(Ordering::SeqCst),
            visible: self.visible.load(Ordering::SeqCst),
            frames: self.frames.load(Ordering::Relaxed),
            last_painted_px: self.last_painted_px.load(Ordering::Relaxed),
            last_error: self.last_error.lock().unwrap_or_else(PoisonError::into_inner).clone(),
        }
    }
}

/// 特效线程入口（`fn` 指针，可被测试替换成无窗 fake）。
pub type FxLauncher = fn(&Arc<FxShared>);

/// 本拍该等多久：有东西可画按 `TICK` 跟手，没东西可画降到 `IDLE_TICK`。
/// 涟漪**开关开着**就必须保持 `TICK`：按下沿靠采样发现，若只等活着的波纹才算忙，
/// 一次短点击会被 50ms 空闲档整跳掉，直接顶到 FR-06 的 ≤50ms 延迟上限（OCR 批 5B 中危 4）。
pub fn tick_pause(req: &FxReq, live_ripples: usize) -> Duration {
    if req.ring || req.ripple || live_ripples > 0 {
        TICK
    } else {
        IDLE_TICK
    }
}

/// 按下沿判定：仅在「松开→按下」这一拍放一条波纹，且波纹开关必须开着。
pub fn click_edge(prev_down: bool, now_down: bool, ripple_on: bool) -> bool {
    ripple_on && now_down && !prev_down
}

/// 层边长（逻辑像素）：环与波纹都要装得下。
pub fn needed_side(req: &FxReq) -> f32 {
    let ripple = if req.ripple { Some(&req.ripple_style) } else { None };
    side_logical(&req.style, ripple)
}

/// 样式参数解析拆在 `fxstyle.rs`（本文件加完解析已到 525 行，超 500 行上限）。
/// 用 `pub use` 再导出：`crate::fxctl::style_from_json` 等既有路径与单测的 `use super::*` 不变。
pub use crate::fxstyle::*;

/// 「隐藏系统光标」的 RAII 持有者：`Drop` 归还引用计数，线程 panic 也不会把
/// 用户的光标永久藏掉（`acquire_cursor_hide` 是进程级开关，漏还一次就没人恢复）。
struct CursorHold;

impl CursorHold {
    fn acquire() -> Option<Self> {
        acquire_cursor_hide().then_some(CursorHold)
    }
}

impl Drop for CursorHold {
    fn drop(&mut self) {
        release_cursor_hide();
    }
}

/// 特效线程主循环：读请求 → 跟随光标 → 画一帧 → 睡一拍。
///
/// 退出条件：`stop` 置位。退出前一定关层（层是 GDI + layered 窗资源）。
pub fn run_fx_loop(shared: &Arc<FxShared>) {
    let mut layer: Option<FxLayer> = None;
    let mut ripples = RippleSet::default();
    let mut prev_down = false;
    // 建层连续失败计数。**刻意不给初值**：每次进入建层分支都会先归零（`:246`），
    // 写 `= 0` 反而是一条永不读取的赋值（编译器 dead initialization 警告）。
    let mut open_fails: u32;
    // 建层彻底失败时记下的 `request_gen`：等于当前代际就不再重试，等新参数出现。
    let mut stalled_gen: Option<u64> = None;
    // 持有态用 RAII（见 `CursorHold`），退出/panic 都由 Drop 归还。
    let mut holding_cursor: Option<CursorHold> = None;
    let t0 = std::time::Instant::now();

    while !shared.stop.load(Ordering::SeqCst) {
        let req = shared.request();
        let cursor = cursor_position();
        if !req.visible() || cursor.is_none() {
            if cursor.is_none() && req.visible() {
                // 极少见（会话被断开时系统光标取不到）：留一条诊断，别静默变透明。
                shared.note_error("GetCursorPos 失败，特效暂停跟随");
            }
            if let Some(l) = layer.take() {
                l.close();
            }
            holding_cursor.take();
            ripples.clear();
            prev_down = false;
            shared.note_hidden();
            std::thread::sleep(IDLE_TICK);
            continue;
        }
        let c = cursor.expect("刚判过非 None");
        let now_ms = t0.elapsed().as_millis() as u64;
        let dpi = monitor_dpi_at(c.0, c.1);
        let scale = scale_from_dpi(dpi);
        let side = (needed_side(&req) * scale).round().max(1.0) as u32;

        // 建层 / 改尺寸：层已经存在时走 resize（保留窗口与类，只换 DIB）。
        // 顺序很关键：光标隐藏必须排在建层**之后**（OCR 批 5B 高危 2）——先藏再建层的话，
        // 建层失败会留下「系统光标被藏、屏幕上又什么都没画」的状态，比不画特效严重得多。
        if layer.is_none() {
            let gen = shared.request_gen.load(Ordering::SeqCst);
            if stalled_gen == Some(gen) {
                // 已达上限且控制面没再下发参数：安静地等，不再刷建层尝试。
                std::thread::sleep(IDLE_TICK);
                continue;
            }
            open_fails = 0;
            stalled_gen = None;
            match FxLayer::open(side) {
                Ok(l) => {
                    layer = Some(l);
                    shared.clear_error();
                }
                Err(e) => {
                    open_fails += 1;
                    shared.note_error(format!("FxLayer::open 失败（第 {open_fails} 次）：{e}"));
                    if open_fails >= MAX_OPEN_RETRY {
                        stalled_gen = Some(gen);
                        eprintln!(
                            "[fx] 连续 {MAX_OPEN_RETRY} 次建层失败，暂停重试（再发一次 fx.set 可恢复）"
                        );
                    }
                    std::thread::sleep(RETRY_BACKOFF);
                    continue;
                }
            }
        } else if let Some(l) = layer.as_mut() {
            if l.side() != side {
                if let Err(e) = l.resize(side) {
                    shared.note_error(format!("特效层改尺寸失败：{e}"));
                    std::thread::sleep(RETRY_BACKOFF);
                    continue;
                }
            }
        }

        // 光标隐藏位：层已经在画了才动全局 Mag 开关，且只在需要时持有一份引用，
        // 翻转时才动计数（热路径不刷 Mag API）。
        if req.hide_system_cursor && holding_cursor.is_none() {
            holding_cursor = CursorHold::acquire();
            if holding_cursor.is_none() {
                shared.note_error("MagShowSystemCursor(false) 失败，系统光标仍在（特效照画）");
            }
        } else if !req.hide_system_cursor && holding_cursor.is_some() {
            holding_cursor.take();
        }

        let down = left_button_down();
        if click_edge(prev_down, down, req.ripple) {
            ripples.spawn(Ripple { x_phys: c.0, y_phys: c.1, born_ms: now_ms });
        }
        prev_down = down;

        let live = ripples.advance(now_ms, &req.ripple_style, c);
        let params = PaintParams {
            ring: req.ring.then(|| RingFrame {
                style: req.style,
                breath_logical: breath_offset_logical(now_ms),
                phase: 0.0,
            }),
            ripples: &live,
            scale,
        };
        if let Some(l) = layer.as_mut() {
            match l.paint_at(c, &params) {
                Ok(px) => shared.note_frame(px),
                Err(e) => {
                    shared.note_error(format!("UpdateLayeredWindow 失败：{e}"));
                    shared.note_hidden();
                }
            }
        }
        std::thread::sleep(tick_pause(&req, live.len()));
    }

    if let Some(l) = layer.take() {
        l.close();
    }
    holding_cursor.take();
    shared.note_hidden();
}

/// 控制面句柄（`Server` 持有，生命周期 = 一次连接）。
pub struct FxCtl {
    shared: Arc<FxShared>,
    thread: Mutex<Option<JoinHandle<()>>>,
    launcher: FxLauncher,
}

impl FxCtl {
    pub fn new() -> Self {
        Self::with_launcher(run_fx_loop)
    }

    /// 注入 launcher（单测用无窗 fake，避免开发机/CI 弹真层窗）。
    pub fn with_launcher(launcher: FxLauncher) -> Self {
        Self {
            shared: Arc::new(FxShared::default()),
            thread: Mutex::new(None),
            launcher,
        }
    }

    /// 设定特效参数（`fx.set` / `fx.style.params` 的真消费点）。
    /// 返回 `true` = 本次调用启动了特效线程（关→开边沿）。
    pub fn set(&self, req: FxReq) -> bool {
        let prev = self.shared.set_request(req);
        // 聚光未实装这条诊断与可见性无关：高亮环开着时勾了聚光，同样要留下「没画」的记录，
        // 否则控制平面只会看到「特效正常」而不知道少了一种效果。
        if req.spotlight {
            self.shared.note_error("spotlight（聚光）本版本未实装，已忽略");
        }
        if !req.visible() {
            // 线程不退出（下一拍自己关层），避免关/开抖动导致 spawn 风暴。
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
                eprintln!("[fx] 特效线程异常退出，已停止跟随");
            }
            shared.running.store(false, Ordering::SeqCst);
            shared.visible.store(false, Ordering::SeqCst);
        });
        *self.thread.lock().unwrap_or_else(PoisonError::into_inner) = Some(handle);
    }

    /// 关掉特效（总开关 off / 断开连接时调用）；线程留着等下一次开启。
    pub fn stop(&self) {
        let req = self.shared.request();
        self.shared.set_request(FxReq { enabled: false, ..req });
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
            eprintln!("[fx] 特效线程 join 超时，detach（层窗随进程退出销毁）");
        }
    }

    pub fn is_running(&self) -> bool {
        self.shared.running.load(Ordering::SeqCst)
    }

    pub fn is_visible(&self) -> bool {
        self.shared.visible.load(Ordering::SeqCst)
    }

    pub fn request(&self) -> FxReq {
        self.shared.request()
    }

    pub fn status(&self) -> FxStatus {
        self.shared.status()
    }
}

impl Default for FxCtl {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for FxCtl {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
#[path = "fxctl_tests.rs"]
mod tests;
