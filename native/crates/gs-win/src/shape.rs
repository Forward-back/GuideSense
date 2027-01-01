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

use gs_protocol::{ShapeKind, ShapeSpec};
use windows::Win32::Foundation::{
    GetLastError, SetLastError, HWND, ERROR_INVALID_WINDOW_HANDLE, POINT, WIN32_ERROR,
};
use windows::Win32::Graphics::Gdi::{
    ALTERNATE, CreatePolygonRgn, CreateRoundRectRgn, DeleteObject, HRGN, HGDIOBJ, SetWindowRgn,
};

use crate::shapegeom;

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
    let radius = corner_radius(radius_logical, dpi, w, h);
    if radius <= 0 {
        return clear_region(hwnd);
    }
    // SAFETY: 先清 LastError——Win32 成功路径不保证写它，不清可能拿到上一次调用的残留码。
    unsafe { SetLastError(WIN32_ERROR(0)) };
    // SAFETY: 宽高与半径均为本函数上面算出的正值（半径 ≤ 短边一半）；
    // 第 3/4 参数是椭圆角的两轴，Win32 约定为直径，故传 radius*2。
    let rgn = unsafe { CreateRoundRectRgn(0, 0, w, h, radius * 2, radius * 2) };
    if rgn.0.is_null() {
        return Err(unsafe { GetLastError() }.0);
    }
    // 失败路径（含 `hwnd == 0`）由 `OwnedRgn` 的 Drop 销毁，不必再手写 DeleteObject。
    OwnedRgn::new(rgn).apply_to(hwnd)
}

/// 放大镜的默认形状（批 5A 口径：16 逻辑像素圆角矩形）。批 5C 形状通道用它做回落目标。
pub fn default_magnifier_spec() -> ShapeSpec {
    ShapeSpec {
        kind: ShapeKind::RoundRect,
        corner_radius_logical: DEFAULT_CORNER_RADIUS_LOGICAL,
        star_points: 5,
        star_inner_ratio: 0.5,
        vertices: Vec::new(),
    }
}

/// GDI 区域对象的独占所有权（OCR 批 5C C1：`HRGN` 是 `Copy` 且无 `Drop`，靠注释提醒调用方
/// `DeleteObject` 迟早会漏）。规则只有一条：**没成功交给 `SetWindowRgn` 的区域，离开作用域即销毁**。
///
/// 于是 `build_region` 不再需要「调用方负责销毁」这句口头契约——忘记处理 = `Drop` 兜底；
/// 应用成功 = 本类型放手（系统接管，绝不二次删除）。
pub struct OwnedRgn {
    raw: Option<HRGN>,
}

impl OwnedRgn {
    /// 包一个刚创建、当前无人引用的区域对象（`Create*Rgn` 的非空返回值）。
    fn new(raw: HRGN) -> Self {
        Self { raw: Some(raw) }
    }

    /// 区域句柄（只读；所有权仍在 `self`）。未持有对象时回空句柄。
    pub fn handle(&self) -> HRGN {
        self.raw.unwrap_or_default()
    }

    /// 应用为窗口区域。成功 = 系统接管（本类型放手，不再销毁）；失败 = 所有权留在本类型，
    /// 由 `Drop` 销毁，两条路都不漏。`hwnd == 0`（窗口已关/未建）回 1400 且不做任何调用。
    pub fn apply_to(mut self, hwnd: usize) -> Result<(), u32> {
        if hwnd == 0 {
            return Err(ERROR_INVALID_WINDOW_HANDLE.0);
        }
        let Some(rgn) = self.raw else {
            return Ok(());
        };
        let hwnd = HWND(hwnd as *mut core::ffi::c_void);
        // SAFETY: hwnd 由调用方保证存活；rgn 是本类型创建、尚未移交的区域。
        // `SetWindowRgn` 成功即由系统接管所有权，故成功后置空 `raw`——留着会让 `Drop` 二次
        // `DeleteObject`，而 GDI 句柄值会被复用，二次删除可能误删别人的对象。
        if unsafe { SetWindowRgn(hwnd, Some(rgn), true) } == 0 {
            return Err(unsafe { GetLastError() }.0); // 失败不接管：raw 留着，Drop 负责销毁
        }
        self.raw = None;
        Ok(())
    }
}

impl Drop for OwnedRgn {
    fn drop(&mut self) {
        if let Some(r) = self.raw.take() {
            // SAFETY: 走到这里说明该区域从未成功应用，对象由本类型创建且无人引用。
            let _ = unsafe { DeleteObject(HGDIOBJ(r.0)) };
        }
    }
}

/// 清除窗口区域（直角矩形 / 尺寸未就绪的过渡态）：恢复整矩形，不产生需要销毁的区域对象。
/// `hwnd == 0` 回 1400 且不做任何调用。
pub fn clear_region(hwnd: usize) -> Result<(), u32> {
    if hwnd == 0 {
        return Err(ERROR_INVALID_WINDOW_HANDLE.0);
    }
    let hwnd = HWND(hwnd as *mut core::ffi::c_void);
    // SAFETY: hwnd 存活；传 NULL 区域 = 恢复整矩形，是 Win32 文档许可的清除方式。
    // 先清 LastError：成功路径不保证写它，不清可能拿到上一次调用的残留码。
    unsafe { SetLastError(WIN32_ERROR(0)) };
    if unsafe { SetWindowRgn(hwnd, None, true) } == 0 {
        return Err(unsafe { GetLastError() }.0);
    }
    Ok(())
}

/// 按形状构造窗口区域，**不**应用（给透镜宿主复用：建窗与改尺寸时都要拿到区域对象）。
///
/// `Ok((Some(rgn), notes))` = 新区域对象，所有权由 [`OwnedRgn`] 管（应用请走 `rgn.apply_to`）；
/// `Ok((None, notes))` = 直角/非法输入，调用方应**清除**区域（见 [`clear_region`]）；
/// `Err(code)` = GDI 错误码。`notes` 是夹紧/忽略/回落的中文诊断话术，可直接进 `Health.notes`。
///
/// `spec == None` 等价于 `default_magnifier_spec()`（批 5A 口径），保证「不发形状消息 = 老行为」。
pub fn build_region(
    w: i32,
    h: i32,
    spec: Option<&ShapeSpec>,
    dpi: u32,
) -> Result<(Option<OwnedRgn>, Vec<String>), u32> {
    let fallback = default_magnifier_spec();
    let s = spec.unwrap_or(&fallback);
    let mut notes = Vec::new();
    let mut radius_logical = s.corner_radius_logical;
    if !matches!(s.kind, ShapeKind::Rect | ShapeKind::RoundRect) {
        let geom = shapegeom::polygon(s, w as f32, h as f32, dpi);
        notes.extend(geom.notes);
        if geom.points.len() >= 3 {
            let pts: Vec<POINT> = shapegeom::points_to_i32(&geom.points)
                .into_iter()
                .map(|(x, y)| POINT { x, y })
                .collect();
            // SAFETY: pts 是本地非空切片，CreatePolygonRgn 只读它；ALTERNATE 是 GDI 默认奇偶填充。
            // 与圆角分支同口径先清 last error：GDI 的失败路径不保证逐个写错误码，不清就会把
            // 上一次调用的残留码报进诊断（OCR 批 5C C1）。
            unsafe { SetLastError(WIN32_ERROR(0)) };
            let rgn = unsafe { CreatePolygonRgn(&pts, ALTERNATE) };
            if rgn.0.is_null() {
                return Err(unsafe { GetLastError() }.0);
            }
            return Ok((Some(OwnedRgn::new(rgn)), notes));
        }
        // 顶点不可用：宁可不裁也不把窗口裁空，回落默认圆角。
        notes.push("形状顶点不足，已回默认圆角矩形".to_string());
        radius_logical = DEFAULT_CORNER_RADIUS_LOGICAL;
    } else if s.kind == ShapeKind::Rect {
        if s.corner_radius_logical > 0.0 {
            notes.push("直角矩形忽略圆角半径".to_string());
        }
        radius_logical = 0.0;
    }
    let r = corner_radius(radius_logical, dpi, w, h);
    if r <= 0 {
        return Ok((None, notes));
    }
    // SAFETY: 先清 LastError——Win32 成功路径不保证写它，不清可能拿到上一次调用的残留码。
    unsafe { SetLastError(WIN32_ERROR(0)) };
    // SAFETY: w/h/r 均为上面算出的正值且 r ≤ 短边一半；第 3/4 参数按 Win32 约定是椭圆角两轴直径。
    let rgn = unsafe { CreateRoundRectRgn(0, 0, w, h, r * 2, r * 2) };
    if rgn.0.is_null() {
        return Err(unsafe { GetLastError() }.0);
    }
    Ok((Some(OwnedRgn::new(rgn)), notes))
}

/// 把 `ShapeSpec` 应用为窗口区域（裸句柄入口；`None` = 默认圆角矩形）。
///
/// 为什么只有区域、没有 alpha：`WC_MAGNIFIER` 是宿主窗的**子窗**，父窗的 layered alpha
/// 不裁子窗，只有 `SetWindowRgn` 会连子窗一起裁（见 `shapegeom` 模块头与 `lens.rs` 窗型）。
/// 代价与批 5A 相同——区域是 1 位硬边、**无抗锯齿**；软边版本只在自绘层（特效层 / 聚光遮罩）成立。
pub fn apply_shape_raw(
    hwnd: usize,
    w: i32,
    h: i32,
    spec: Option<&ShapeSpec>,
    dpi: u32,
) -> Result<Vec<String>, u32> {
    let (rgn, notes) = build_region(w, h, spec, dpi)?;
    match rgn {
        Some(r) => r.apply_to(hwnd)?,
        None => clear_region(hwnd)?,
    }
    Ok(notes)
}

// 区域销毁责任已收进类型：应用走 [`OwnedRgn::apply_to`]，清除走 `clear_region`
// （OCR 批 5C C1——原来靠调用点注释提醒「失败必须 DeleteObject」，容易漏）。
// 用普通注释：写成 `///` 会挂到下面的 `mod tests` 上，变成那个模块的文档。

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

    /// 区域对象现在由 `OwnedRgn` 管，测试里不需要手写 `DeleteObject`：离开作用域即销毁。
    /// 下面几条测仍显式 `drop()` 只是为了把「测到的是同一个对象」写清楚。

    /// 默认形状必须是批 5A 的圆角矩形口径，且半径常量单源。
    #[test]
    fn default_spec_is_round_rect_with_shared_radius() {
        let s = default_magnifier_spec();
        assert_eq!(s.kind, ShapeKind::RoundRect);
        assert_eq!(s.corner_radius_logical, DEFAULT_CORNER_RADIUS_LOGICAL);
        assert!(s.vertices.is_empty());
    }

    /// `None` 与「批 5A 老请求」必须产出同一区域参数：区域非空即视为按默认圆角走通。
    #[test]
    fn build_region_without_spec_creates_round_region() {
        let (rgn, notes) = build_region(350, 262, None, 120).expect("GDI 区域创建应成功");
        let created = rgn.expect("默认圆角应有区域");
        assert!(!created.handle().0.is_null());
        drop(created);
        assert!(notes.is_empty(), "默认形状不该出诊断：{notes:?}");
    }

    /// 直角矩形 = 清除区域（返回 `None`），带半径请求要给出忽略诊断；不能悄悄留旧区域。
    #[test]
    fn build_region_rect_clears_and_reports() {
        let sq = ShapeSpec {
            kind: ShapeKind::Rect,
            corner_radius_logical: 12.0,
            star_points: 5,
            star_inner_ratio: 0.5,
            vertices: Vec::new(),
        };
        let (rgn, notes) = build_region(350, 262, Some(&sq), 120).unwrap();
        assert!(rgn.is_none(), "直角矩形应清除区域");
        assert_eq!(notes, vec!["直角矩形忽略圆角半径".to_string()]);
    }

    /// 顶点不足的多边形不得返回「空区域」把窗口裁没，必须回落默认圆角并说明。
    #[test]
    fn build_region_falls_back_when_polygon_unusable() {
        let bad = ShapeSpec {
            kind: ShapeKind::Polygon,
            corner_radius_logical: 0.0,
            star_points: 0,
            star_inner_ratio: 0.0,
            vertices: vec![0.0, 0.0],
        };
        let (rgn, notes) = build_region(350, 262, Some(&bad), 120).unwrap();
        let created = rgn.expect("回落默认圆角应有区域");
        assert!(!created.handle().0.is_null());
        drop(created);
        assert!(notes.iter().any(|n| n.contains("顶点不足")), "缺回落诊断：{notes:?}");
    }

    /// 非法尺寸一律清除区域（尺寸未就绪时的过渡态），不产生区域对象。
    #[test]
    fn build_region_degenerate_size_clears() {
        for (w, h) in [(0, 262), (350, -1)] {
            let (rgn, _) = build_region(w, h, None, 120).unwrap();
            assert!(rgn.is_none(), "{w}x{h} 不该造区域");
        }
    }

    /// 星形走多边形路径：区域创建成功且无回落诊断。
    #[test]
    fn build_region_star_uses_polygon_path() {
        let star = ShapeSpec {
            kind: ShapeKind::Star,
            corner_radius_logical: 0.0,
            star_points: 5,
            star_inner_ratio: 0.45,
            vertices: Vec::new(),
        };
        let (rgn, notes) = build_region(350, 262, Some(&star), 120).unwrap();
        let created = rgn.expect("星形应有区域");
        assert!(!created.handle().0.is_null());
        // 区域是 GDI 对象，`HRGN` 本身 `Copy` 且无 `Drop`；`OwnedRgn` 负责离开作用域即销毁。
        drop(created);
        assert!(!notes.iter().any(|n| n.contains("顶点不足")), "不该回落：{notes:?}");
    }

    /// 零句柄时三种入口都必须回 1400，不得崩（默认 / 多边形 / 顶点不足的多边形各走一遍）。
    #[test]
    fn shape_entry_rejects_null_handle() {
        assert_eq!(apply_shape_raw(0, 350, 262, None, 120), Err(1400));
        let star = ShapeSpec {
            kind: ShapeKind::Star,
            corner_radius_logical: 0.0,
            star_points: 5,
            star_inner_ratio: 0.45,
            vertices: Vec::new(),
        };
        assert_eq!(apply_shape_raw(0, 350, 262, Some(&star), 120), Err(1400));
        let bad_polygon = ShapeSpec {
            kind: ShapeKind::Polygon,
            corner_radius_logical: 0.0,
            star_points: 0,
            star_inner_ratio: 0.0,
            vertices: vec![0.0, 0.0],
        };
        assert_eq!(apply_shape_raw(0, 350, 262, Some(&bad_polygon), 120), Err(1400));
    }

    /// 零句柄必须是彻底的空操作（透镜已关闭时上层仍会调一次，不得崩、不得误裁他窗）。
    #[test]
    fn null_handle_is_noop() {
        assert_eq!(apply_rounded_raw(0, 350, 262, 16.0, 120), Err(1400));
    }

    /// `OwnedRgn` 的责任闭环：`handle()` 只读不转移，`apply_to(0)` 把所有权移走后由 Drop
    /// 销毁（GDI 对象数不可直接观测，这里钉住错误码与「不 panic」这两条可断言语义）。
    #[test]
    fn owned_region_reads_then_rejects_null_hwnd() {
        let (rgn, _) = build_region(350, 262, None, 120).unwrap();
        let rgn = rgn.expect("默认圆角应有区域");
        assert!(!rgn.handle().0.is_null(), "handle 要能读到刚创建的区域");
        assert!(!rgn.handle().0.is_null(), "只读访问不得转移所有权");
        assert_eq!(rgn.apply_to(0), Err(1400));
    }
}
