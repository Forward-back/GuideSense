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
//! **聚光**（PRD:158 / A4）自批 5C C2 起真绘制：开关位在这里，跟随与上屏节奏在
//! [`crate::fxspot`]（层机械在 `gs-win::spotlayer`，像素在 `gs-win::spotmask`）。它与环/波纹
//! 各自一层——聚光要盖整屏，环只跟光标一小块，合成一层会让整屏成本按环的节拍重传。
//! 系统光标隐藏不在本模块执行，而是把意愿位交给 `lensctl`（`FxReq::hide_lens_cursor`），
//! 因为 `MagShowSystemCursor` 的引用计数归放大镜管（`gs-win/src/lens.rs:388`）。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use gs_win::fxpaint::{side_logical, RingStyle, RippleStyle};
use gs_win::spotmask::SpotStyle;
use gs_protocol::messages::ShapeSpec;

/// 跟随节拍（与放大镜同口径：spike 实测 `WM_TIMER` 16ms 只能到约 40Hz，故用 sleep 循环）。
pub const TICK: Duration = Duration::from_millis(16);
/// 无特效可画 / 总开关关闭时的空转节拍。
pub const IDLE_TICK: Duration = Duration::from_millis(50);
/// 只开聚光时的节拍。`UpdateLayeredWindow` 是整幅上传，按 16ms 跟手会把 CPU 花在
/// 人眼分辨不出的精度上（owner 第七轮问答卡：活动期限频，先按 ≤30fps 起，实测后再定档）。
pub const SPOT_TICK: Duration = Duration::from_millis(33);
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
    /// 聚光开关（PRD:158）。样式在 [`FxReq::spot`]，形状在 `FxShared::spot_shape`。
    pub spotlight: bool,
    /// 聚光样式（`fx.style.params` 的 `spotlight` 子对象，缺省即内置默认）。
    pub spot: SpotStyle,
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
            spot: SpotStyle::default(),
            style: RingStyle::default(),
            ripple_style: RippleStyle::default(),
            hide_system_cursor: false,
        }
    }
}

impl FxReq {
    /// 本拍是否真的需要一块可见的层。
    ///
    /// 三个开关任一为真都要跑：聚光自 C2 起真上屏（`docs/01-产品需求文档.md` FR-08 要求它与
    /// 高亮环、波纹可分别开关）。
    pub fn visible(&self) -> bool {
        self.enabled && (self.ring || self.ripple || self.spotlight)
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
    /// 聚光形状（`shape.set{target:spotlight}`）。`ShapeSpec` 带 `Vec`，不是 `Copy`，
    /// 塞不进 [`FxReq`]，所以单独一槽 + 代际号：特效线程只在代际变化时重算顶点表。
    pub(crate) spot_shape: Mutex<Option<ShapeSpec>>,
    pub(crate) spot_shape_gen: AtomicU64,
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

    /// 写入聚光形状（`None` = 回默认圆）。同时递增 `request_gen`：建层彻底失败停在
    /// `stalled_gen` 时，改形状也算「控制面又下发了新参数」，否则用户改了形状层却永不重建。
    pub fn set_spot_shape(&self, shape: Option<ShapeSpec>) {
        {
            // 形状与代际必须**同一把锁内**一起改（OCR 批 5C C2）：解锁后再递增代际，
            // 与 [`Self::spot_shape`] 的「clone → 载入代际」正好能交错，交出
            // (旧形状, 新代际) 这种从未存在过的组合——调用方按新代际缓存顶点表，
            // 这次形状变更就永久漏更新（直到用户再改一次形状）。
            let mut slot = self.spot_shape.lock().unwrap_or_else(PoisonError::into_inner);
            *slot = shape;
            self.spot_shape_gen.fetch_add(1, Ordering::SeqCst);
        }
        self.request_gen.fetch_add(1, Ordering::SeqCst);
    }

    /// 读聚光形状 + 当前形状代际。锁中毒也要给值（毒锁下槽内数据仍是上一次完整写入）。
    pub fn spot_shape(&self) -> (Option<ShapeSpec>, u64) {
        // 守卫存活期内取代际，与 `set_spot_shape` 配对；锁外取会拿到错配的一对（见上）。
        let slot = self.spot_shape.lock().unwrap_or_else(PoisonError::into_inner);
        let gen = self.spot_shape_gen.load(Ordering::SeqCst);
        (slot.clone(), gen)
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
    } else if req.spotlight {
        SPOT_TICK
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
/// 特效线程主循环拆在 `fxloop.rs`（本文件加完聚光接线会超 500 行上限），同样 `pub use` 再导出。
pub use crate::fxloop::*;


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

    /// 写聚光形状（`shape.set{target:spotlight}` 的消费点）。形状带顶点表、不是 `Copy`，
    /// 因此不进 [`FxReq`]，单独一槽由线程侧按代际取用（见 [`FxShared::spot_shape`]）。
    pub fn set_spot_shape(&self, shape: Option<ShapeSpec>) {
        self.shared.set_spot_shape(shape);
    }

    /// 读当前聚光形状 + 代际（单测断言用；线程侧走 [`FxShared::spot_shape`]）。
    pub fn spot_shape(&self) -> (Option<ShapeSpec>, u64) {
        self.shared.spot_shape()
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
