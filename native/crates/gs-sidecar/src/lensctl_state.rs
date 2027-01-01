//! 放大镜控制面的共享状态层（自 `lensctl.rs` 拆出，AGENTS.md 文件上限 500）。
//!
//! 这里只放「控制面 ↔ 放大镜线程」之间传话的那份数据：请求槽、已应用键、诊断、
//! 放弃态、形状通道，以及 `status()` 组装。线程本体（`run_lens_loop`）与窗口句柄
//! 生命周期仍在 `lensctl.rs`；纯几何/夹紧在 `lensgeom.rs`。
//!
//! 拆分的判据是**变更原因**：加一个诊断字段或一项请求只动本文件；改跟随节拍、
//! 建窗重试策略只动 `lensctl.rs`；改尺寸夹取只动 `lensgeom.rs`。
//! `lensctl.rs` 用 `pub use` 再导出，对外路径不变（`crate::lensctl::LensShared` 等仍是唯一入口）。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use gs_protocol::ShapeSpec;
use gs_win::lens::Lens;

use crate::lensgeom::{Applied, LensReq};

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
    /// 批 5C 形状通道：控制面下发的放大镜外形（`None` = 默认圆角矩形，即批 5A 行为）。
    /// 单独存而不塞进 `LensReq`：`ShapeSpec` 带 `Vec`，而请求体是 `Copy`、每拍解引用取值。
    pub(crate) shape: Mutex<Option<ShapeSpec>>,
    /// 形状代次（每次 `set_shape` 自增）。线程只比世代，变化时才重贴区域——稳态零分配。
    pub(crate) shape_gen: AtomicU64,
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
        *self
            .last_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(msg.into());
    }

    /// 清掉陈旧诊断（OCR 批 5A：一次瞬时失败若永不清理，之后健康的透镜也会一直被
    /// 报成「有错误」）。只在建窗成功后调用。
    pub fn clear_error(&self) {
        *self
            .last_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// 当前被放弃重试的键（None = 未放弃）。
    pub fn giveup_key(&self) -> Option<Applied> {
        *self.giveup.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_giveup(&self, key: Option<Applied>) {
        *self.giveup.lock().unwrap_or_else(PoisonError::into_inner) = key;
    }

    /// 写入新形状并推进代次；返回值只表示内容是否与上一份不同（供上层诊断，不决定是否重贴）。
    /// 毒化锁取内层值：形状是普通数据，读到最近一次写入即可（同 `request` 口径）。
    pub fn set_shape(&self, spec: Option<ShapeSpec>) -> bool {
        let mut guard = self.shape.lock().unwrap_or_else(PoisonError::into_inner);
        let changed = *guard != spec;
        *guard = spec;
        drop(guard);
        // 同值也抬代次是有意的：一次 `shape.set` 就是一次「请贴这个形状」的请求。上一次贴附
        // 若瞬时失败（`SetWindowRgn` 会），控制面重发同值必须能重试；只在真变化时抬会让失败
        // 永久维持原形（OCR 批 5C C1）。代价是一次 GDI 调用，由用户操作驱动，不在每拍热路径。
        self.shape_gen.fetch_add(1, Ordering::SeqCst);
        changed
    }

    /// 取当前形状（建窗与换代时贴区域用）。
    pub fn shape_snapshot(&self) -> Option<ShapeSpec> {
        self.shape
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn shape_gen(&self) -> u64 {
        self.shape_gen.load(Ordering::SeqCst)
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
            last_error: self
                .last_error
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        }
    }
}

/// 放大镜 UI 线程入口（`fn` 指针，可被测试替换成无窗 fake）。
pub type LensLauncher = fn(&Arc<LensShared>);

/// 关掉透镜并归还引用计数（`Lens::close` 幂等，`Drop` 亦走同一路径）。
pub(crate) fn close_lens(lens: &mut Option<Lens>, shared: &LensShared) {
    if let Some(mut l) = lens.take() {
        l.close();
    }
    shared.note_closed();
}
