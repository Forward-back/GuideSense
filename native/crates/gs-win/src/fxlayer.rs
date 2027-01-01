//! 批 5B：光标特效层——一块跟着光标走的 32 位 per-pixel alpha layered 窗口。
//!
//! Win32 机械（类注册、DIB、`UpdateLayeredWindow` 提交、线程与样式位口径）在 [`crate::layerwin`]，
//! 与批 5C 的聚光遮罩层 [`crate::spotlayer`] 共用同一份；形状真相源在 [`crate::fxpaint`]
//! （纯计算、可单测、无 Win32）。本文件只剩「正方形环层」特有的两件事：
//! - 尺寸语义：边长由 [`crate::fxpaint::side_logical`] 算出（调用方负责），夹到正方形上限；
//! - 位置语义：层中心对准光标——`UpdateLayeredWindow` 的 `ptDst` 同时完成移动与更新，
//!   不需要额外 `SetWindowPos`（多个特效实例之间的上下关系由创建/显示顺序决定）。
//!
//! 左键按下沿在此探测：`GetAsyncKeyState(VK_LBUTTON)` 每拍采样做上升沿。鼠标钩子里
//! 不下发 LBUTTON（`gs-sidecar/src/input.rs` 只管 RBUTTON/XBUTTON/滚轮），故批 5B 不改协议、
//! 不碰热路径；采样延迟 ≤ 一个节拍（16ms），满足 FR-06「按下到波纹出现 ≤50ms」。

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_LBUTTON;

pub use crate::layerwin::{FxError, LayerError};

use crate::layerwin::LayerWin;
use crate::fxpaint::{paint, PaintParams};

/// 本层的窗口标题（只进窗口枚举与诊断，不进 UI 文案）。
const FX_TITLE: PCWSTR = w!("GuideSense 光标特效");
/// 正方形环层的边长上限（物理像素）。
pub const SIDE_MAX: u32 = crate::layerwin::SPAN_MAX_SQUARE;
/// 边长下限（与 [`crate::layerwin::SPAN_MIN`] 同值，保留批 5B 的公开名）。
pub const SIDE_MIN: u32 = crate::layerwin::SPAN_MIN;

/// 特效层宿主窗口 + 配套 DIB。`Drop` 按 GDI 引用计数顺序回收。
pub struct FxLayer {
    inner: LayerWin,
}

impl FxLayer {
    /// 建层（`side_phys` 为期望的层边长，物理像素，内部夹到 [`SIDE_MIN`..=`SIDE_MAX`]）。
    pub fn open(side_phys: u32) -> Result<Self, FxError> {
        let side = clamp_side(side_phys);
        Ok(Self { inner: LayerWin::open(side, side, FX_TITLE)? })
    }

    pub fn hwnd(&self) -> windows::Win32::Foundation::HWND {
        self.inner.hwnd()
    }

    /// 当前层边长（物理像素）；0 表示位图已失效。
    pub fn side(&self) -> u32 {
        self.inner.width()
    }

    pub fn is_shown(&self) -> bool {
        self.inner.is_shown()
    }

    /// 最近一次失败原因（成功后不改写，供 `status()` 显示降级说明）。
    pub fn last_error(&self) -> Option<FxError> {
        self.inner.last_error()
    }

    /// 重建位图尺寸（半径/DPI 变化时）。同尺寸直接返回，避免每拍重建 GDI 对象。
    pub fn resize(&mut self, side_phys: u32) -> Result<(), FxError> {
        let side = clamp_side(side_phys);
        self.inner.resize(side, side, SIDE_MAX)
    }

    /// 算一帧并贴到 `cursor`（层中心对准光标）。返回绘制的像素数（0 = 本拍全透明）。
    pub fn paint_at(&mut self, cursor: (i32, i32), params: &PaintParams) -> Result<u32, FxError> {
        let (w, h) = (self.inner.width(), self.inner.height());
        let n = paint(self.inner.buffer_mut(), w, h, params);
        let dest = POINT {
            x: cursor.0 - w as i32 / 2,
            y: cursor.1 - h as i32 / 2,
        };
        self.inner.submit(dest)?;
        Ok(n)
    }

    /// 隐藏层（特效关闭/空闲时）：窗口与位图保留，下一拍可直接复画，避免反复建 GDI 对象。
    pub fn hide(&mut self) {
        self.inner.hide();
    }

    /// 立即销毁（`Drop` 的显式版）。
    pub fn close(self) {
        self.inner.close();
    }

    /// 单测用：造一个「位图未就绪」的层，钉住失败路径的诊断文案（不建窗口，故不依赖桌面）。
    #[cfg(test)]
    pub(crate) fn unready_for_test() -> Self {
        Self { inner: LayerWin::unready_for_test() }
    }
}

/// 左键当前是否按下（`GetAsyncKeyState` 高位 0x8000 = 正按下）。特效线程每拍采样做上升沿。
pub fn left_button_down() -> bool {
    // SAFETY: GetAsyncKeyState 只读异步键盘状态，无副作用，任意线程可调。
    unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) & 0x8000u16 as i16 != 0 }
}

// 与 gs-sidecar/src/keyhook.rs:173 同一口径：本 crate 不为这一个只读调用再开 windows feature。
#[link(name = "user32")]
extern "system" {
    fn GetAsyncKeyState(virtual_key: i32) -> i16;
}

/// 边长夹取（保留批 5B 的公开名，内部走 [`crate::layerwin::clamp_span`]）。
pub fn clamp_side(side_phys: u32) -> u32 {
    crate::layerwin::clamp_span(side_phys, SIDE_MAX)
}

#[cfg(test)]
#[path = "fxlayer_tests.rs"]
mod fxl_tests;
