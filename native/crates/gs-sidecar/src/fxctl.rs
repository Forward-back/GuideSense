//! 光标特效通道（FR-06 / PRD:156-164，验收 A4）。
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

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use gs_protocol::codec::encode_json_frame;
use gs_protocol::messages::{FxSpotShown, SidecarOutbound};
use gs_protocol::MsgKind;

use crate::driver::{write_bytes, Sink};

use gs_protocol::messages::ShapeSpec;
use gs_win::fxpaint::{side_logical, RingStyle, RippleStyle};
use gs_win::spotmask::SpotStyle;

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

/// 特效线程 → 控制面的上行通道（批 5C C2.5，`fx.spot.shown` 用）。
///
/// 复用驱动线程那套 `Sink`（`Arc<Mutex<dyn Write + Send>>`）与 seq 分配器：同一个管道
/// 只有一把写锁，多开一条写出路径就会让帧交错（`write_bytes` 已保证「一帧一条队列目」，
/// 见 `driver.rs:101-106`）。seq 与驱动/服务器共用分配器，避免两条链路撞号。
/// ——只报「有没有接上」与 seq，不把管道对象塞进 `FxShared` 的调试输出
/// （`Sink` 里是 `dyn Write`，没有 `Debug`，derive 会报 E0277）。
pub struct FxOut {
    pub sink: Sink,
    pub seq: Arc<AtomicU32>,
}

impl std::fmt::Debug for FxOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FxOut")
            .field("sink", &"<pipe sink>")
            .field("seq", &self.seq)
            .finish()
    }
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
    /// 上行通道；`None` = 还没接上管道（`serve()` 之前）或单测里压根不发消息。
    /// 未接时 [`Self::report_spot_shown`] 静默跳过——特效层照画，只是控制面收不到边沿。
    pub(crate) out: Mutex<Option<FxOut>>,
    /// 用户特效脚本源码槽（`script.set`，批 5C C3）。`None`/空串 = 用内置样式。
    /// 与聚光形状同理：带 `String` 不是 `Copy`，不进 [`FxReq`]，靠 [`Self::script_seq`]
    /// 计数让特效线程知道「换脚本了」。**JS 引擎对象不在这里**——`Ctx` 非 `Send`，
    /// `Runtime` 必须在特效线程内建（见 `fxloop.rs` 的 `FxLoop::js`）。
    pub(crate) script: Mutex<(Option<String>, u64)>,
    /// 内部投递计数：每调一次 `set_script` 自增，**与槽在同一把锁里写**，所以「换脚本必然换计数」。
    /// 线程判「要不要重取槽」用它，不用线上 `ScriptSet.gen`（`script.rs:29` 允许 `gen:0`，
    /// 于是 `0` 既像「从没下发过」又可能是真值，哨兵法会永久漏掉那次装载；OCR 批 5C C3 收口轮）。
    /// 槽里那个 `u64` 才是线上 `gen`，只用来让 `script.status` 回指「哪一次保存」。
    pub(crate) script_seq: AtomicU64,
}

impl FxShared {
    /// 接上上行通道（`serve()` 里与驱动线程同时装配）。重复调用以最后一次为准。
    pub fn attach_out(&self, out: FxOut) {
        *self.out.lock().unwrap_or_else(PoisonError::into_inner) = Some(out);
    }

    /// 报一次聚光压暗层的上屏/下屏边沿（`fx.spot.shown`，0x8A）。
    ///
    /// 只在**边沿**上调（特效线程 16–33ms 一拍，逐拍发就是每秒 30 条控制帧）。
    /// 返回是否**已经写进上行队列**：写失败不 panic（为一条边沿停掉特效线程不成比例），
    /// 但调用方**不能**把这条边沿当成已送达——`fxloop.rs` 只在返回 `true` 时才消费边沿状态，
    /// 下一拍自然重试（OCR 批 5C C2.5 中危 3）。写失败也不走 `note_error`：那条通道是
    /// **图层**故障槽，会被 `server_degrade.rs` 升成用户可见的 `Degrade{Overlay}`，
    /// 而「管道满了」跟图层好坏无关，只打日志（同 `zoom.rs` 的泵错误口径）。
    pub fn report_spot_shown(&self, shown: bool, gen: u64) -> bool {
        // 先把两个 Arc 取出来再放锁：写出可能阻塞（管道反压），抱着 `out` 的锁写会让
        // 控制面下一次 `attach_out` 一起卡住。
        let (sink, seq_alloc) = {
            let guard = self.out.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(out) = guard.as_ref() else { return false };
            (out.sink.clone(), out.seq.clone())
        };
        let seq = seq_alloc.fetch_add(1, Ordering::Relaxed);
        let msg = SidecarOutbound::FxSpotShown(FxSpotShown { shown, gen });
        let framed = match encode_json_frame(MsgKind::FxSpotShown, 0, seq, &msg) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("[fx] fx.spot.shown 编码失败：{e}");
                return false;
            }
        };
        if let Err(e) = write_bytes(&sink, &framed) {
            eprintln!("[fx] fx.spot.shown 上行失败：{e}");
            return false;
        }
        true
    }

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
        self.last_painted_px
            .store(painted_px as u64, Ordering::Relaxed);
        self.visible.store(true, Ordering::SeqCst);
    }

    pub fn note_hidden(&self) {
        self.visible.store(false, Ordering::SeqCst);
    }

    pub fn note_error(&self, msg: impl Into<String>) {
        *self
            .last_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(msg.into());
    }

    /// 写入聚光形状（`None` = 回默认圆）。同时递增 `request_gen`：建层彻底失败停在
    /// `stalled_gen` 时，改形状也算「控制面又下发了新参数」，否则用户改了形状层却永不重建。
    pub fn set_spot_shape(&self, shape: Option<ShapeSpec>) {
        {
            // 形状与代际必须**同一把锁内**一起改（OCR 批 5C C2）：解锁后再递增代际，
            // 与 [`Self::spot_shape`] 的「clone → 载入代际」正好能交错，交出
            // (旧形状, 新代际) 这种从未存在过的组合——调用方按新代际缓存顶点表，
            // 这次形状变更就永久漏更新（直到用户再改一次形状）。
            let mut slot = self
                .spot_shape
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *slot = shape;
            self.spot_shape_gen.fetch_add(1, Ordering::SeqCst);
        }
        self.request_gen.fetch_add(1, Ordering::SeqCst);
    }

    /// 读聚光形状 + 当前形状代际。锁中毒也要给值（毒锁下槽内数据仍是上一次完整写入）。
    pub fn spot_shape(&self) -> (Option<ShapeSpec>, u64) {
        // 守卫存活期内取代际，与 `set_spot_shape` 配对；锁外取会拿到错配的一对（见上）。
        let slot = self
            .spot_shape
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let gen = self.spot_shape_gen.load(Ordering::SeqCst);
        (slot.clone(), gen)
    }

    pub fn clear_error(&self) {
        *self
            .last_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }

    pub fn status(&self) -> FxStatus {
        FxStatus {
            running: self.running.load(Ordering::SeqCst),
            visible: self.visible.load(Ordering::SeqCst),
            frames: self.frames.load(Ordering::Relaxed),
            last_painted_px: self.last_painted_px.load(Ordering::Relaxed),
            last_error: self
                .last_error
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        }
    }

    // 脚本槽的三个方法（`set_script` / `script` / `report_script_status`）写在 `fxjs.rs`
    // 里（同 crate 可对 `FxShared` 做 inherent impl）：本文件加完聚光接线已逼近 500 行上限，
    // 而脚本这条通道自成一件事。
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
    let ripple = if req.ripple {
        Some(&req.ripple_style)
    } else {
        None
    };
    side_logical(&req.style, ripple)
}

/// 特效线程主循环拆在 `fxloop.rs`（本文件加完聚光接线会超 500 行上限），同样 `pub use` 再导出。
pub use crate::fxloop::*;
/// 样式参数解析拆在 `fxstyle.rs`（本文件加完解析已到 525 行，超 500 行上限）。
/// 用 `pub use` 再导出：`crate::fxctl::style_from_json` 等既有路径与单测的 `use super::*` 不变。
pub use crate::fxstyle::*;

/// 控制面句柄（`Server` 持有，生命周期 = 一次连接）。
pub struct FxCtl {
    /// `pub(crate)`：批 5C C3 的脚本投递/读取方法写在 `fxjs.rs`（本文件已到 500 行预算边上，
    /// 同 crate 可对 `FxCtl` 另起 inherent impl）。线程句柄、launcher、`stop` 仍只归本模块。
    pub(crate) shared: Arc<FxShared>,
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

    /// `pub(crate)`：`fxjs.rs` 的脚本投递也要拉线程（只发过脚本、还没开过任何特效时，
    /// 装载与状态回传都得靠它）。
    pub(crate) fn spawn(&self) {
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
        self.shared.set_request(FxReq {
            enabled: false,
            ..req
        });
    }

    /// 停止线程并 join（超时 detach）。幂等。
    pub fn shutdown(&self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        let handle = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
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

    /// 接上/更换上行通道（批 5C C2.5，`fx.spot.shown` 用）。装配点在 `server_conn.rs`：
    /// 每条连接建好 `tx` 后调一次，连接结束随 `Sink` 丢弃——**下一轮连接必须重新 attach**，
    /// 否则线程会往已销毁的管道写（`report_spot_shown` 只记一条 error，不影响特效本身）。
    pub fn attach_out(&self, out: FxOut) {
        self.shared.attach_out(out);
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
