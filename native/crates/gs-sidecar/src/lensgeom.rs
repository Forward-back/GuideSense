//! 放大镜的**纯几何 / 夹紧层**（批 5A 审查拆分，AGENTS.md「文件上限 500、触及即拆」）。
//!
//! 从 `lensctl.rs` 原样搬出：只有常量、两个数据键与四个纯函数——不含任何 Win32 调用与
//! 共享状态，所以「可单测的部分」集中在这里，线程侧（`lensctl.rs`）只留编排。
//! `lensctl.rs` 用 `pub use` 再导出，对外路径不变（`crate::lensctl::clamp_size` 等仍是
//! 既有入口，`server.rs` 与两侧单测无需改引用）。
//!
//! 单位口径：`SIZE_*_LOGICAL` 与 `LensReq` 的宽高是**逻辑像素**（协议 `magnifier.set`
//! 就是这个口径）；`Applied` 与 `clamp_to_monitor` 是**物理像素**，换算在 `plan_key`
//! 里按光标所在屏 DPI 完成。

use gs_win::dpi::{logical_to_physical, monitor_dpi_at};

/// 逻辑尺寸防呆范围（PRD 只给默认 280×210，未给上下限）。
pub const SIZE_MIN_LOGICAL: f32 = 80.0;
/// 逻辑尺寸上限（再大就接近全屏，与「局部」语义不符，且会放大捕获反馈风险）。
///
/// 这只是逻辑值防呆，**不等于安全**：`gs-win/src/lens.rs::plan_frame` 要求宿主尺寸不大于
/// 显示器跨度，故每拍还要按光标所在显示器再夹一次物理尺寸（见 `clamp_to_monitor`）。
/// 1200 逻辑像素在 150% 屏上是 1800 物理像素，已经超出常见 1080p 的高度。
pub const SIZE_MAX_LOGICAL: f32 = 1200.0;
/// 按显示器夹取后仍要保留的最小可辨认边（物理像素）；显示器比它小就退回不夹。
pub const MIN_LENS_PX: i32 = 60;

/// 一帧请求（`magnifier.set` 的落地位，宽高为逻辑像素且已夹紧）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LensReq {
    pub enabled: bool,
    pub zoom: f32,
    pub width_logical: f32,
    pub height_logical: f32,
}

impl Default for LensReq {
    fn default() -> Self {
        Self {
            enabled: false,
            zoom: gs_win::lens::DEFAULT_ZOOM,
            width_logical: gs_win::lens::DEFAULT_WIDTH_LOGICAL,
            height_logical: gs_win::lens::DEFAULT_HEIGHT_LOGICAL,
        }
    }
}

/// 已应用透镜的窗口键：**尺寸或 DPI 变了必须重建窗口**（`Lens` 无 resize API，
/// 源矩形与宿主窗尺寸在 `open` 时定死；`set_zoom` 只改变换矩阵）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Applied {
    pub width_px: i32,
    pub height_px: i32,
    pub dpi: u32,
}

/// 纯函数：逻辑尺寸夹紧，第三项回报是否发生夹紧（越界要能被上层观测到）。
pub fn clamp_size(w: f32, h: f32) -> (f32, f32, bool) {
    let fin = |v: f32| if v.is_finite() { v } else { f32::NAN };
    let (a, b) = (fin(w), fin(h));
    if a.is_nan() || b.is_nan() {
        return (
            gs_win::lens::DEFAULT_WIDTH_LOGICAL,
            gs_win::lens::DEFAULT_HEIGHT_LOGICAL,
            true,
        );
    }
    let cw = a.clamp(SIZE_MIN_LOGICAL, SIZE_MAX_LOGICAL);
    let ch = b.clamp(SIZE_MIN_LOGICAL, SIZE_MAX_LOGICAL);
    (cw, ch, cw != a || ch != b)
}

/// 纯函数：是否需要重建透镜窗口。尺寸/DPI 任一变 → `true`；无变化 → `false`。
pub fn need_reopen(applied: Option<Applied>, want: Applied) -> bool {
    applied != Some(want)
}

/// 纯函数：由光标位置与请求算出透镜窗口的物理键。
/// `cursor` 为 None（取不到光标，极罕见）时回 `None`，本拍跳过。
pub fn plan_key(cursor: Option<(i32, i32)>, req: &LensReq) -> Option<Applied> {
    let (cx, cy) = cursor?;
    let dpi = monitor_dpi_at(cx, cy);
    let (w, h) = logical_to_physical(req.width_logical, req.height_logical, dpi);
    Some(Applied {
        width_px: w as i32,
        height_px: h as i32,
        dpi,
    })
}

/// 纯函数：把物理键夹进当前显示器（`bounds` = `[left, top, right, bottom]`，即
/// `gs_win::lens::Bounds:134`，由 `pick_bounds` 给出）。`bounds` 为 None（枚举不到显示器）
/// 时原样返回，第二项 `false`。
///
/// 上界是显示器跨度；下界取 `MIN_LENS_PX`，但若显示器本身比下界还小（虚拟屏/异常值），
/// 就以显示器尺寸为准而不强加下限——夹出负数比夹出小窗更糟。
pub fn clamp_to_monitor(want: Applied, bounds: Option<[i32; 4]>) -> (Applied, bool) {
    let Some(b) = bounds else {
        return (want, false);
    };
    // Bounds 存的是边缘坐标不是尺寸：负原点副屏（如 [-1920,0,-1280,720]）直接拿 [2]/[3]
    // 当宽度会得到 -1280，把整个夹取判成非法而跳过夹取——跨度必须减出来。
    let (bw, bh) = (b[2] - b[0], b[3] - b[1]);
    if bw <= 0 || bh <= 0 {
        return (want, false);
    }
    let floor_w = MIN_LENS_PX.min(bw);
    let floor_h = MIN_LENS_PX.min(bh);
    let cw = want.width_px.clamp(floor_w, bw);
    let ch = want.height_px.clamp(floor_h, bh);
    (
        Applied {
            width_px: cw,
            height_px: ch,
            dpi: want.dpi,
        },
        cw != want.width_px || ch != want.height_px,
    )
}
