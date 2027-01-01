//! 聚光遮罩层（批 5C C2）：整块显示器的压暗分层窗，洞由 [`crate::spotmask`] 挖。
//!
//! 与 [`crate::fxlayer`] 的关系（owner 第七轮问答卡定案，`docs/04-进度记录.md` 批 5C 段）：
//! - **独立一块层**，不给环层开非正方形尺寸——环层边长有「不超过 `fxpaint::SIDE_MAX_LOGICAL`」
//!   的既有不变式（`fxpaint_tests.rs:116`、`fxctl_tests.rs:60-67`），全屏尺寸天然破它；
//!   而且 5B 已验收的环/波纹路径（含「无效果时整幅透明」）不该被聚光的整幅填充改写。
//! - 尺寸 = **当前显示器整幅**（物理像素），因此必须走 [`crate::layerwin::clamp_span`] 的
//!   宽屏上限（4K 3840×2160、超宽 7680），不能复用环层的 4096 正方形夹取。
//! - Z 序：`docs/02-架构设计.md` §3.3 把聚光与高亮环写在同一层，这里拆成两块窗后必须保证
//!   **压暗在高亮环之下**，否则环会被自己人盖掉。
//!   **`SetWindowPos(HWND_BOTTOM)` 方案已被真机探针证伪**（2027-01-01，
//!   `spotlayer_tests::probe_hwnd_bottom_drops_layer_out_of_topmost_band`）：调用后本层
//!   `WS_EX_TOPMOST` 位被清掉，窗口掉出置顶带、落到所有普通窗口之下——正是 MSDN 那句
//!   「a topmost window … loses its topmost status and is placed at the bottom of all other
//!   windows」的语义，结果是压暗被讲解内容盖住（= 聚光看不见）。
//!   落地口径：本层按 `WS_EX_TOPMOST` 上屏（带顶），随后用 [`SpotLayer::place_below`] 拿
//!   **环的真实句柄**做带内 insert-after（两扇窗同线程持有 ⇒ 无跨进程竞态）。调用点在
//!   `gs-sidecar/src/fxloop.rs`：`fxspot` 每拍上屏后把环句柄交给它，环句柄为 `None`（本拍
//!   还没环）时保持带顶，等下一拍有环再插。首帧/换显示器/上屏失败都会置
//!   [`SpotLayer::take_fresh_show`]，让调用方重做这一步。带内相对次序的最终观感仍是真机目视项。
//! - `ULW` 无部分上传（b127 §口径）⇒ 成本靠「参数与光标未变则不提交」+ 活动期限频 ≤30fps
//!   控制，判定在调用方（`gs-sidecar/src/fxctl.rs`）做，本层只管把缓冲贴上去。
//! - 不加 `WDA_EXCLUDEFROMCAPTURE`（同 [`crate::lens`]：聚光是给观众看的，FR-08 验收要录到）。

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, POINT};

use crate::layerwin::{clamp_span, FxError, LayerWin, SPAN_MAX_WIDE};
use crate::spotmask::{paint_mask_with, MaskParams, MaskScratch};

const SPOT_TITLE: PCWSTR = w!("GuideSense 聚光遮罩");

/// 聚光遮罩层宿主。生命周期与线程约束同 [`crate::fxlayer::FxLayer`]：全部方法在同一线程调用。
pub struct SpotLayer {
    inner: LayerWin,
    /// 显示器左上角（物理屏幕坐标）——提交的 `ptDst` 就是它，尺寸随显示器整幅。
    origin: (i32, i32),
    /// 本层刚「新上屏」（首帧或换显示器后重新可见）＝调用方需要把该压在它之上的层重抬一次。
    /// 由 [`SpotLayer::take_fresh_show`] 取走并清零。
    fresh_show: bool,
    /// 洞网格与模糊临时的复用暂存（每帧分配约 14MB 违反热路径口径，见 [`MaskScratch`]）。
    scratch: MaskScratch,
}

impl SpotLayer {
    /// 建层（`monitor` = (left, top, width, height) 物理像素，来自 `EnumDisplayMonitors`）。
    /// 尺寸非法（宽或高 < [`crate::layerwin::SPAN_MIN`]）时夹到下限而不是失败——宁可遮住一小块
    /// 也不要静默不响应聚光开关。
    pub fn open(monitor: (i32, i32, u32, u32)) -> Result<Self, FxError> {
        let w = clamp_span(monitor.2, SPAN_MAX_WIDE);
        let h = clamp_span(monitor.3, SPAN_MAX_WIDE);
        Ok(Self {
            inner: LayerWin::open(w, h, SPOT_TITLE)?,
            origin: (monitor.0, monitor.1),
            // 刚建的层上屏后就是带顶，调用方须把环/标注重抬到它之上。
            fresh_show: true,
            scratch: MaskScratch::new(),
        })
    }

    pub fn hwnd(&self) -> HWND {
        self.inner.hwnd()
    }

    /// 当前层尺寸（物理像素）。
    pub fn size(&self) -> (u32, u32) {
        (self.inner.width(), self.inner.height())
    }

    pub fn origin(&self) -> (i32, i32) {
        self.origin
    }

    pub fn is_shown(&self) -> bool {
        self.inner.is_shown()
    }

    pub fn last_error(&self) -> Option<FxError> {
        self.inner.last_error()
    }

    /// 换显示器 / 分辨率变化：整幅重建位图并更新原点。
    pub fn set_monitor(&mut self, monitor: (i32, i32, u32, u32)) -> Result<(), FxError> {
        let w = clamp_span(monitor.2, SPAN_MAX_WIDE);
        let h = clamp_span(monitor.3, SPAN_MAX_WIDE);
        self.origin = (monitor.0, monitor.1);
        self.inner.resize(w, h, SPAN_MAX_WIDE)?;
        Ok(())
    }

    /// 画一帧并整块上屏。返回遮罩上非零 alpha 的像素数（0 = 本拍不压暗）。
    pub fn paint(&mut self, p: &MaskParams) -> Result<u32, FxError> {
        let (w, h) = self.size();
        let first = !self.inner.is_shown();
        let n = paint_mask_with(self.inner.buffer_mut(), w, h, p, &mut self.scratch);
        // 压暗层不能自己往带底压（见模块头：`HWND_BOTTOM` 会把它踢出置顶带，实测证伪）。
        // 反过来标记「刚上屏」，让调用方把该在上的层重抬到本层之上。
        match self.inner.submit(POINT { x: self.origin.0, y: self.origin.1 }) {
            Ok(()) => {
                self.fresh_show |= first;
                Ok(n)
            }
            Err(e) => {
                // 上屏失败：这一帧根本没贴上去，带内次序也无从谈起——标记**保持为真**，
                // 调用方下一拍照旧重试落位（原实现 `?` 提前返回，把标记留在 false 上，
                // 于是错误层序一直挂到下次首帧，OCR 批 5C C2 中危 3 的另一半）。
                self.fresh_show = true;
                Err(e)
            }
        }
    }

    /// 取走「刚上屏」标记（读一次清一次）。为真时调用方须把该压在压暗之上的层重抬，
    /// 因为本层上屏时落在置顶带顶部——见模块头 Z 序口径。
    pub fn take_fresh_show(&mut self) -> bool {
        std::mem::take(&mut self.fresh_show)
    }

    /// 把本层插到 `above` 之下（置顶带内相对定位）。聚光的正确贴带方式：压暗层要在
    /// 高亮环之下，而 `HWND_BOTTOM` 会把本层踢出置顶带（真机探针证伪，见模块头），
    /// 所以只能拿**真实句柄**做 insert-after。两扇窗同线程持有 ⇒ 无跨进程竞态。
    /// 返回 `false` = 调用失败，只影响层序观感，不改本层可用性。
    pub fn place_below(&mut self, above: HWND) -> bool {
        self.inner.place_below(above)
    }

    pub fn hide(&mut self) {
        self.inner.hide();
    }

    pub fn close(self) {
        self.inner.close();
    }
}

/// 单测用的层（不建窗，钉失败路径诊断）。
#[cfg(test)]
impl SpotLayer {
    pub(crate) fn unready_for_test() -> Self {
        Self {
            inner: LayerWin::unready_for_test(),
            origin: (0, 0),
            fresh_show: false,
            scratch: MaskScratch::new(),
        }
    }
}

#[cfg(test)]
#[path = "spotlayer_tests.rs"]
mod spotlayer_tests;
