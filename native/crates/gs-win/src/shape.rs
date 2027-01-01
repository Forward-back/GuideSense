//! 放大镜宿主窗口的圆角裁剪（批 5A / PRD FR-04「圆角矩形」）。
//!
//! 口径来源：
//! - `docs/02-架构设计.md` §8.1 写「默认圆角矩形的圆角半径与边缘绘制方式由实现阶段确定」，
//!   owner 2027-01-01 问答卡定为 **16 逻辑像素 + `SetWindowRgn` 裁区域**（见 `docs/04-进度记录.md`）。
//! - 跨边界一律裸句柄（`gs-sidecar` 零 `windows` 依赖、本 crate 零 windows 类型 re-export，
//!   见 `gs-sidecar/src/stage.rs` 的「HWND 传递终态」注释），故这里收裸句柄；类型取 `usize`，
//!   与本 crate 既有的 `capture::CaptureItem::create_for_raw_hwnd(hwnd: usize)`、
//!   `probe_raw(hwnd: usize)` 对齐（OCR 批 5A：一个 crate 只用一种裸句柄类型，
//!   免得 `-1` 之类的哨兵在 `isize`/`usize` 之间悄悄变味）。
//!
//! 区域作用于宿主窗，`WC_MAGNIFIER` 子窗随之被裁剪，四角透明露出桌面。

use windows::Win32::Foundation::{
    GetLastError, SetLastError, HWND, ERROR_INVALID_WINDOW_HANDLE, WIN32_ERROR,
};
use windows::Win32::Graphics::Gdi::{
    CreateRoundRectRgn, DeleteObject, SetWindowRgn, HGDIOBJ,
};

/// 默认圆角半径（逻辑像素）。改这一处即可全局调整放大镜观感。
pub const DEFAULT_CORNER_RADIUS_LOGICAL: f32 = 16.0;

/// 纯函数：逻辑半径 → 物理半径，并夹到 `min(w, h) / 2`。
///
/// 半径超过短边一半时 GDI 会把圆角挤成胶囊/椭圆，观感与「圆角矩形」不符，故硬夹取。
/// 非有限值、零/负尺寸、零/负半径一律回 0（= 直角，调用方据此清除区域）。
pub fn corner_radius(radius_logical: f32, dpi: u32, w: i32, h: i32) -> i32 {
    if !radius_logical.is_finite() || w <= 0 || h <= 0 {
        return 0;
    }
    let scale = crate::dpi::scale_from_dpi(dpi);
    if !scale.is_finite() || scale <= 0.0 {
        return 0;
    }
    let raw = (radius_logical * scale).round() as i64;
    let cap = (std::cmp::min(w, h) / 2) as i64;
    raw.clamp(0, cap) as i32
}

/// 给窗口设圆角区域（裸句柄入口，供 `gs-sidecar` 调用）。
///
/// `Ok(())` = 圆角已应用；`radius <= 0` 走「清除区域」（直角）同样算成功。
/// `Err(code)` = Win32 错误码（`GetLastError`）；`hwnd == 0`（透镜已关闭/未建）直接回
/// `ERROR_INVALID_WINDOW_HANDLE`（1400）且不做任何调用。上层据此把失败原因写进诊断，
/// 而不是只留一句「裁剪失败」（与本 crate 其它入口一致保留错误码：`LensError::RegisterClass(code)`、
/// `win32_err(..)`）。
pub fn apply_rounded_raw(
    hwnd: usize,
    w: i32,
    h: i32,
    radius_logical: f32,
    dpi: u32,
) -> Result<(), u32> {
    if hwnd == 0 {
        return Err(ERROR_INVALID_WINDOW_HANDLE.0);
    }
    let hwnd = HWND(hwnd as *mut core::ffi::c_void);
    let radius = corner_radius(radius_logical, dpi, w, h);
    // 先清LastError：Win32 成功路径不保证写LastError，不清就可能拿到上一次调用的残留码。
    unsafe { SetLastError(WIN32_ERROR(0)) };
    if radius <= 0 {
        // SAFETY: hwnd 由调用方保证为存活窗口（透镜宿主）；传 NULL 区域 = 恢复整矩形，
        // 是 Win32 文档许可的清除方式，不产生需要销毁的区域对象。
        if unsafe { SetWindowRgn(hwnd, None, true) } == 0 {
            return Err(unsafe { GetLastError() }.0);
        }
        return Ok(());
    }
    // SAFETY: 宽高与半径均为本函数上面算出的正值（半径 ≤ 短边一半）；
    // 第 3/4 参数是椭圆角的两轴，Win32 约定为直径，故传 radius*2。
    let rgn = unsafe { CreateRoundRectRgn(0, 0, w, h, radius * 2, radius * 2) };
    if rgn.0.is_null() {
        return Err(unsafe { GetLastError() }.0);
    }
    // SAFETY: hwnd 存活；SetWindowRgn 成功时**接管**区域对象所有权（不得再 DeleteObject），
    // 失败时才由本函数销毁，避免泄漏一个无人引用的 HRGN。
    let ok = unsafe { SetWindowRgn(hwnd, Some(rgn), true) } != 0;
    if !ok {
        let code = unsafe { GetLastError() }.0;
        // SAFETY: SetWindowRgn 失败不接管所有权，此处是我们自己创建的对象。
        // HRGN 与 HGDIOBJ 同为 `*mut c_void` 的新类型，这里只做同布局的句柄种类转换。
        let _ = unsafe { DeleteObject(HGDIOBJ(rgn.0)) };
        return Err(code);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radius_scales_with_dpi() {
        assert_eq!(corner_radius(16.0, 96, 400, 300), 16);
        assert_eq!(corner_radius(16.0, 120, 400, 300), 20);
        assert_eq!(corner_radius(16.0, 144, 400, 300), 24);
    }

    #[test]
    fn radius_clamped_to_half_short_side() {
        // 280×210 @125% → 350×262 物理；半径请求 200 逻辑 = 250 物理 > 131 → 夹到 131
        assert_eq!(corner_radius(200.0, 120, 350, 262), 131);
        assert_eq!(corner_radius(16.0, 96, 20, 400), 10);
    }

    #[test]
    fn degenerate_inputs_mean_square_corners() {
        assert_eq!(corner_radius(f32::NAN, 120, 350, 262), 0);
        assert_eq!(corner_radius(f32::INFINITY, 120, 350, 262), 0);
        assert_eq!(corner_radius(-4.0, 120, 350, 262), 0);
        assert_eq!(corner_radius(16.0, 120, 0, 262), 0);
        assert_eq!(corner_radius(16.0, 120, 350, -1), 0);
    }

    /// 零句柄必须是彻底的空操作（透镜已关闭时上层仍会调一次，不得崩、不得误裁他窗）。
    #[test]
    fn null_handle_is_noop() {
        assert_eq!(apply_rounded_raw(0, 350, 262, 16.0, 120), Err(1400));
    }
}
