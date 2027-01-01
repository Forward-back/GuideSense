//! 形状几何：`ShapeSpec` → 像素空间多边形（批 5C 形状通道，owner 第七轮追加卡 Q4/Q5）。
//!
//! **一个顶点真相源，两种消费方式**：
//! - 放大镜宿主窗：`WC_MAGNIFIER` 是**子窗**，父窗的 layered alpha 不裁子窗，只有
//!   `SetWindowRgn` 会连子窗一起裁 ⇒ 走 `CreatePolygonRgn`，1 位硬边（无抗锯齿）。
//! - 自绘层（特效层 / 聚光遮罩）：整块 8 位 alpha 表面在我们手里 ⇒ 走扫描线填充 + 盒式模糊羽化，
//!   软边有抗锯齿（见 `fxlayer.rs` 的 `UpdateLayeredWindow` 通道）。
//!
//! 顶点一律先归一化到外接方 `[-1, 1]`（右/下为正），再按调用方给的宽高放大到像素坐标，
//! 原点左上。这样同一份 `ShapeSpec` 在任何尺寸下形状比例一致。

use gs_protocol::{ShapeKind, ShapeSpec, SHAPE_VERTICES_MAX};

/// 圆 / 椭圆的近似段数（偶数，保证上下左右对称）。
pub const CIRCLE_SEGMENTS: usize = 72;
/// 圆角矩形每个角抽样的弧段数。
pub const ROUND_RECT_SEG_PER_CORNER: usize = 6;
/// 心形参数方程的采样点数。
pub const HEART_SEGMENTS: usize = 128;
/// 星形角数下界。
pub const STAR_POINTS_MIN: u32 = 3;
/// 星形角数上界。
pub const STAR_POINTS_MAX: u32 = 12;
/// 星形内外径比下界（再小会退化成针）。
pub const STAR_RATIO_MIN: f32 = 0.05;
/// 星形内外径比上界（再大就接近圆，失去星形）。
pub const STAR_RATIO_MAX: f32 = 0.95;

/// 顶点生成结果：像素坐标 + 诊断话术（中文，直接进 `Health.notes` / `Degrade.detail`）。
pub struct Geometry {
    pub points: Vec<(f32, f32)>,
    pub notes: Vec<String>,
}

impl Geometry {
    fn empty(note: String) -> Self {
        Geometry { points: Vec::new(), notes: vec![note] }
    }
}

/// 生成 `spec` 在 `w × h` 像素框内的多边形顶点。
///
/// `radius_logical` / `dpi` 只被 `Rect` / `RoundRect` / `Star` / `Heart` 的圆角化读到吗——
/// 不是：本实现里圆角只作用于 `Rect` / `RoundRect`（GDI 区域对多边形没有圆角概念），
/// 星形与心形的尖角保持尖锐，传进来的半径被忽略并出诊断。
/// 返回空 `points` 表示「不可用」，调用方应回落到默认形状而不是裁出全空窗口。
pub fn polygon(spec: &ShapeSpec, w: f32, h: f32, dpi: u32) -> Geometry {
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return Geometry::empty(format!("形状尺寸非法（{w}×{h}），已回默认形状"));
    }
    let (cx, cy) = (w / 2.0, h / 2.0);
    let (rx, ry) = (w / 2.0, h / 2.0);
    let mut notes = Vec::new();
    // 只有 `Rect` / `RoundRect` 读半径：其余形状是顶点轮廓，GDI 区域对多边形没有圆角概念。
    // 用户传了半径就必须说明它没生效（OCR 批 5C C1：原先静默丢弃，控制面会误以为半径起了作用）。
    // `Rect` 的同类诊断在 `round_rect_points` 内出。
    if !matches!(spec.kind, ShapeKind::Rect | ShapeKind::RoundRect) {
        note_radius_ignored(spec, &mut notes);
    }
    let points = match spec.kind {
        ShapeKind::Rect | ShapeKind::RoundRect => {
            round_rect_points(w, h, spec.corner_radius_logical, dpi, spec.kind, &mut notes)
        }
        ShapeKind::Circle => {
            // 正圆：内切于短边，长边方向留空（放大镜 280×210 下是直径 210 的圆）。
            let r = rx.min(ry);
            ellipse_points(cx, cy, r, r)
        }
        ShapeKind::Ellipse => ellipse_points(cx, cy, rx, ry),
        ShapeKind::Star => star_points(cx, cy, rx, ry, spec, &mut notes),
        ShapeKind::Heart => heart_points(w, h),
        ShapeKind::Polygon => polygon_points(spec, w, h, &mut notes),
    };
    if points.is_empty() {
        notes.push(format!("{:?} 的顶点生成失败，已回默认形状", spec.kind));
    }
    Geometry { points, notes }
}

/// 逻辑半径 → 物理像素半径，夹到短边一半（与 `shape::corner_radius` 同口径，浮点版）。
pub fn radius_physical(radius_logical: f32, dpi: u32, w: f32, h: f32) -> f32 {
    if !radius_logical.is_finite() || radius_logical <= 0.0 || w <= 0.0 || h <= 0.0 {
        return 0.0;
    }
    let scale = crate::dpi::scale_from_dpi(dpi);
    if !scale.is_finite() || scale <= 0.0 {
        return 0.0;
    }
    (radius_logical * scale).min(w.min(h) / 2.0)
}

/// 星形 / 心形按顶点成形，区域 API 给多边形加不了圆角：用户传了半径必须说明它没生效
/// （OCR 批 5C C1：原先静默丢弃，控制面会以为半径起了作用）。
fn note_radius_ignored(spec: &ShapeSpec, notes: &mut Vec<String>) {
    if spec.corner_radius_logical.is_finite() && spec.corner_radius_logical > 0.0 {
        notes.push(format!("{:?} 按顶点成形，忽略圆角半径", spec.kind));
    }
}

fn round_rect_points(
    w: f32,
    h: f32,
    radius_logical: f32,
    dpi: u32,
    kind: ShapeKind,
    notes: &mut Vec<String>,
) -> Vec<(f32, f32)> {
    // 直角矩形必须先把半径归零（只出诊断不夹半径会让下面的弧把矩形切出圆角，
    // 与 `ShapeKind::Rect` 的语义相反；测试 rect_is_four_corners 就是抓这条）。
    if kind == ShapeKind::Rect && radius_logical.is_finite() && radius_logical > 0.0 {
        notes.push("直角矩形忽略圆角半径".to_string());
    }
    let r = if kind == ShapeKind::Rect {
        0.0
    } else {
        radius_physical(radius_logical, dpi, w, h)
    };
    if r <= 0.5 {
        return vec![(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)];
    }
    // 顺时针一圈（屏幕坐标 y 向下，参数角 = (cos, sin) 方向）：每段弧的弧心都在 inward 偏移
    // `(r, r)` 处，角度区间必须与所在角配对——写反会把弧画进矩形内部，得到的区域是个凹陷图形
    // 而不是圆角矩形（OCR 批 5C C1：原先四个区间整体偏了 90°）。
    let corners = [
        (r, r, 180.0f32, 270.0),   // 左上：(0, r) → (r, 0)
        (w - r, r, 270.0, 360.0),  // 右上：(w - r, 0) → (w, r)
        (w - r, h - r, 0.0, 90.0), // 右下：(w, h - r) → (w - r, h)
        (r, h - r, 90.0, 180.0),   // 左下：(r, h) → (0, h - r)
    ];
    let mut pts = Vec::with_capacity(4 * (ROUND_RECT_SEG_PER_CORNER + 1));
    // 起点：左上角弧的起点 (0, r) 之前先把上边左端点补上，保证闭合多边形覆盖整边。
    for (ccx, ccy, a0, a1) in corners {
        let step = (a1 - a0) / ROUND_RECT_SEG_PER_CORNER as f32;
        for i in 0..=ROUND_RECT_SEG_PER_CORNER {
            let ang = (a0 + step * i as f32).to_radians();
            pts.push((ccx + r * ang.cos(), ccy + r * ang.sin()));
        }
    }
    dedupe_last(&mut pts);
    pts
}

fn ellipse_points(cx: f32, cy: f32, rx: f32, ry: f32) -> Vec<(f32, f32)> {
    let n = CIRCLE_SEGMENTS;
    let mut pts = Vec::with_capacity(n);
    for i in 0..n {
        let ang = std::f32::consts::PI * 2.0 * i as f32 / n as f32;
        pts.push((cx + rx * ang.cos(), cy + ry * ang.sin()));
    }
    pts
}

fn star_points(cx: f32, cy: f32, rx: f32, ry: f32, spec: &ShapeSpec, notes: &mut Vec<String>) -> Vec<(f32, f32)> {
    let raw = spec.star_points;
    let n = raw.clamp(STAR_POINTS_MIN, STAR_POINTS_MAX);
    if raw != n {
        notes.push(format!("星形角数 {raw} 越界，已夹到 {n}"));
    }
    let raw_ratio = spec.star_inner_ratio;
    let ratio = if raw_ratio.is_finite() {
        raw_ratio.clamp(STAR_RATIO_MIN, STAR_RATIO_MAX)
    } else {
        notes.push(format!("星形内外径比非有限值（{raw_ratio}），已按 0.5"));
        0.5
    };
    if raw_ratio.is_finite() && (raw_ratio - ratio).abs() > 1e-6 {
        notes.push(format!("星形内外径比 {raw_ratio} 越界，已夹到 {ratio}"));
    }
    let mut pts = Vec::with_capacity((n * 2) as usize);
    for i in 0..(n * 2) {
        let ang = std::f32::consts::PI * i as f32 / n as f32 - std::f32::consts::FRAC_PI_2;
        let (kx, ky) = if i % 2 == 0 { (1.0, 1.0) } else { (ratio, ratio) };
        pts.push((cx + rx * kx * ang.cos(), cy + ry * ky * ang.sin()));
    }
    pts
}

/// 参数方程心形：先采样原始曲线，再用实测包围盒归一化填满 `w × h`
/// （解析极值不好求，采样后夹框反而准确且可测）。
fn heart_points(w: f32, h: f32) -> Vec<(f32, f32)> {
    let n = HEART_SEGMENTS;
    let mut raw = Vec::with_capacity(n);
    for i in 0..n {
        let t = std::f32::consts::PI * 2.0 * i as f32 / n as f32;
        let x = 16.0 * t.sin().powi(3);
        let y = 13.0 * t.cos() - 5.0 * (2.0 * t).cos() - 2.0 * (3.0 * t).cos() - (4.0 * t).cos();
        raw.push((x, y));
    }
    let (minx, maxx) = raw.iter().fold((f32::MAX, f32::MIN), |a, p| (a.0.min(p.0), a.1.max(p.0)));
    let (miny, maxy) = raw.iter().fold((f32::MAX, f32::MIN), |a, p| (a.0.min(p.1), a.1.max(p.1)));
    let spanx = maxx - minx;
    let spany = maxy - miny;
    if spanx <= 0.0 || spany <= 0.0 {
        return Vec::new();
    }
    raw.into_iter()
        // 屏幕 y 轴向下，曲线 y 轴向上：取反后映射到 [0, h]。
        .map(|(x, y)| ((x - minx) / spanx * w, (maxy - y) / spany * h))
        .collect()
}

fn polygon_points(spec: &ShapeSpec, w: f32, h: f32, notes: &mut Vec<String>) -> Vec<(f32, f32)> {
    let raw = &spec.vertices;
    if raw.len() % 2 != 0 {
        notes.push(format!("顶点分量个数为奇数（{}），已丢弃末项", raw.len()));
    }
    let usable = raw.len() - raw.len() % 2;
    if usable > SHAPE_VERTICES_MAX {
        notes.push(format!("顶点数超过上限 {SHAPE_VERTICES_MAX} 分量，已截断"));
    }
    let limit = usable.min(SHAPE_VERTICES_MAX);
    let mut pts = Vec::with_capacity(limit / 2);
    let mut dropped = 0usize;
    let mut i = 0;
    while i < limit {
        let (nx, ny) = (raw[i], raw[i + 1]);
        i += 2;
        if !nx.is_finite() || !ny.is_finite() {
            dropped += 1;
            continue;
        }
        // 越界的归一化分量夹进 [-1,1]，不静默丢弃：脚本少写一个系数时形状仍可读。
        let (nx, ny) = (nx.clamp(-1.0, 1.0), ny.clamp(-1.0, 1.0));
        pts.push(((nx + 1.0) / 2.0 * w, (ny + 1.0) / 2.0 * h));
    }
    if dropped > 0 {
        notes.push(format!("{} 个非有限顶点分量已丢弃", dropped * 2));
    }
    if pts.len() < 3 {
        notes.push(format!("有效顶点不足 3 个（{}），形状不可用", pts.len()));
        return Vec::new();
    }
    pts
}

/// 相邻重复点去掉（多边形弧段首尾相接处会重合，GDI 无所谓但扫描线会算重）。
fn dedupe_last(pts: &mut Vec<(f32, f32)>) {
    let mut i = 1;
    while i < pts.len() {
        if (pts[i].0 - pts[i - 1].0).abs() < 1e-4 && (pts[i].1 - pts[i - 1].1).abs() < 1e-4 {
            pts.remove(i);
        } else {
            i += 1;
        }
    }
    if pts.len() > 1 {
        let (fx, fy) = pts[0];
        let (lx, ly) = *pts.last().unwrap();
        if (fx - lx).abs() < 1e-4 && (fy - ly).abs() < 1e-4 {
            pts.pop();
        }
    }
}

/// 浮点顶点 → GDI 整数顶点（`CreatePolygonRgn` 用）。
pub fn points_to_i32(pts: &[(f32, f32)]) -> Vec<(i32, i32)> {
    pts.iter().map(|(x, y)| (x.round() as i32, y.round() as i32)).collect()
}

/// 顶点是否全部落在 `[0, w] × [0, h]` 内（含 1e-3 容差）。测试与调用方防御用。
pub fn points_in_box(pts: &[(f32, f32)], w: f32, h: f32) -> bool {
    pts.iter().all(|(x, y)| *x >= -1e-3 && *x <= w + 1e-3 && *y >= -1e-3 && *y <= h + 1e-3)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(kind: ShapeKind) -> ShapeSpec {
        ShapeSpec {
            kind,
            corner_radius_logical: 16.0,
            star_points: 5,
            star_inner_ratio: 0.45,
            vertices: vec![],
        }
    }

    #[test]
    fn rect_is_four_corners() {
        let g = polygon(&spec(ShapeKind::Rect), 200.0, 100.0, 96);
        assert_eq!(g.points.len(), 4, "{:?}", g.points);
        assert!(points_in_box(&g.points, 200.0, 100.0));
        // 直角矩形不夹半径，但要出诊断（半径被忽略这件事必须可见）。
        assert!(g.notes.iter().any(|n| n.contains("忽略圆角半径")), "{:?}", g.notes);
    }

    #[test]
    fn round_rect_radius_follows_dpi_and_clamps() {
        assert_eq!(radius_physical(16.0, 96, 400.0, 300.0), 16.0);
        assert_eq!(radius_physical(16.0, 120, 400.0, 300.0), 20.0);
        // 短边一半是硬上界（280×210 @120% 请求 400 逻辑 → 夹到 105）
        assert_eq!(radius_physical(400.0, 120, 350.0, 210.0), 105.0);
        assert_eq!(radius_physical(f32::NAN, 120, 350.0, 210.0), 0.0);
        assert_eq!(radius_physical(-3.0, 120, 350.0, 210.0), 0.0);
        let g = polygon(&spec(ShapeKind::RoundRect), 350.0, 210.0, 120);
        assert!(g.points.len() > 8, "圆角矩形应有多段弧点: {}", g.points.len());
        assert!(points_in_box(&g.points, 350.0, 210.0));
    }

    /// 弧区间写反（整体偏 90°）时点仍然**在盒子内**，`points_in_box` 抓不到——但圆角矩形必须
    /// 贴住四条边，且每段弧落在自己的角象限里。这条测试就是钉住那个偏移缺陷（OCR 批 5C C1）。
    #[test]
    fn round_rect_arcs_hug_edges_and_quadrants() {
        let w = 350.0f32;
        let h = 210.0f32;
        let g = polygon(&spec(ShapeKind::RoundRect), w, h, 120);
        let r = radius_physical(16.0, 120, w, h);
        assert!(r > 0.5, "默认半径要能生效，否则本测试没有意义: {r}");
        let min_x = g.points.iter().map(|p| p.0).fold(f32::INFINITY, f32::min);
        let max_x = g.points.iter().map(|p| p.0).fold(f32::NEG_INFINITY, f32::max);
        let min_y = g.points.iter().map(|p| p.1).fold(f32::INFINITY, f32::min);
        let max_y = g.points.iter().map(|p| p.1).fold(f32::NEG_INFINITY, f32::max);
        assert!(min_x.abs() < 1e-2, "左边界没贴 0（min_x={min_x}）");
        assert!((max_x - w).abs() < 1e-2, "右边界没贴 w（max_x={max_x}）");
        assert!(min_y.abs() < 1e-2, "上边界没贴 0（min_y={min_y}）");
        assert!((max_y - h).abs() < 1e-2, "下边界没贴 h（max_y={max_y}）");
        for &(x, y) in &g.points {
            let tl = x <= r + 1e-2 && y <= r + 1e-2;
            let tr = x >= w - r - 1e-2 && y <= r + 1e-2;
            let br = x >= w - r - 1e-2 && y >= h - r - 1e-2;
            let bl = x <= r + 1e-2 && y >= h - r - 1e-2;
            assert!(
                tl || tr || br || bl,
                "顶点 ({x}, {y}) 既不在角象限内，说明弧心与角度区间配对错了: {:?}",
                g.points
            );
        }
    }

    /// 星形 / 心形是顶点轮廓，圆角半径对它们无效，但**必须出诊断**；没传半径时不该有这条噪音。
    #[test]
    fn vertex_shapes_report_ignored_radius() {
        for kind in [ShapeKind::Star, ShapeKind::Heart, ShapeKind::Ellipse, ShapeKind::Circle] {
            let g = polygon(&spec(kind), 200.0, 200.0, 96);
            assert!(
                g.notes.iter().any(|n| n.contains("忽略圆角半径")),
                "{kind:?} 传了半径却没有忽略诊断: {:?}",
                g.notes
            );
            let mut s = spec(kind);
            s.corner_radius_logical = 0.0;
            let g = polygon(&s, 200.0, 200.0, 96);
            assert!(
                !g.notes.iter().any(|n| n.contains("忽略圆角半径")),
                "{kind:?} 没传半径不该报忽略: {:?}",
                g.notes
            );
        }
    }

    #[test]
    fn zero_radius_degenerates_to_rect() {
        let mut s = spec(ShapeKind::RoundRect);
        s.corner_radius_logical = 0.0;
        let g = polygon(&s, 200.0, 100.0, 96);
        assert_eq!(g.points.len(), 4);
    }

    #[test]
    fn circle_is_inscribed_in_short_side() {
        let g = polygon(&spec(ShapeKind::Circle), 280.0, 210.0, 96);
        assert_eq!(g.points.len(), CIRCLE_SEGMENTS);
        let minx = g.points.iter().map(|p| p.0).fold(f32::MAX, f32::min);
        let maxx = g.points.iter().map(|p| p.0).fold(f32::MIN, f32::max);
        let miny = g.points.iter().map(|p| p.1).fold(f32::MAX, f32::min);
        let maxy = g.points.iter().map(|p| p.1).fold(f32::MIN, f32::max);
        assert!((maxx - minx - 210.0).abs() < 3.0, "直径应≈短边: {}", maxx - minx);
        assert!((maxy - miny - 210.0).abs() < 3.0);
        assert!((minx - 35.0).abs() < 3.0, "应水平居中: {minx}");
    }

    #[test]
    fn ellipse_fills_box() {
        let g = polygon(&spec(ShapeKind::Ellipse), 280.0, 210.0, 96);
        let minx = g.points.iter().map(|p| p.0).fold(f32::MAX, f32::min);
        let maxx = g.points.iter().map(|p| p.0).fold(f32::MIN, f32::max);
        assert!(minx.abs() < 1e-3 && (maxx - 280.0).abs() < 1.0);
    }

    #[test]
    fn star_point_count_and_clamps() {
        let g = polygon(&spec(ShapeKind::Star), 200.0, 200.0, 96);
        assert_eq!(g.points.len(), 10, "五角星应 10 顶点");
        assert!(points_in_box(&g.points, 200.0, 200.0));
        // 顶角朝上：第一个顶点 y 最小
        let top = g.points[0];
        assert!(top.1 < 1.0, "首顶点应在顶部: {top:?}");
        let mut s = spec(ShapeKind::Star);
        s.star_points = 99;
        let g2 = polygon(&s, 200.0, 200.0, 96);
        assert_eq!(g2.points.len(), (STAR_POINTS_MAX * 2) as usize);
        assert!(g2.notes.iter().any(|n| n.contains("角数")), "{:?}", g2.notes);
        s.star_points = 1;
        s.star_inner_ratio = f32::NAN;
        let g3 = polygon(&s, 200.0, 200.0, 96);
        assert_eq!(g3.points.len(), (STAR_POINTS_MIN * 2) as usize);
        assert!(g3.notes.iter().any(|n| n.contains("非有限值")));
    }

    #[test]
    fn heart_fills_box_and_points_down() {
        let g = polygon(&spec(ShapeKind::Heart), 200.0, 200.0, 96);
        assert_eq!(g.points.len(), HEART_SEGMENTS);
        assert!(points_in_box(&g.points, 200.0, 200.0));
        // 心形下端是尖：最底点的 x 应接近中线
        let bottom = g.points.iter().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
        assert!((bottom.0 - 100.0).abs() < 2.0, "底部尖应居中: {bottom:?}");
        // 顶部两瓣：最高点应在中线两侧
        let top = g.points.iter().min_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
        assert!((top.0 - 100.0).abs() > 20.0, "顶部应有瓣: {top:?}");
    }

    #[test]
    fn polygon_truncates_caps_and_drops_odd_tail() {
        let mut s = spec(ShapeKind::Polygon);
        // 奇数分量 + 越界分量 + 非有限值混合
        s.vertices = vec![0.0, -1.0, 1.0, 0.0, 0.0];
        let g = polygon(&s, 100.0, 100.0, 96);
        assert!(g.notes.iter().any(|n| n.contains("奇数")), "{:?}", g.notes);
        // 5 个分量 → 丢掉奇数尾 → 只剩 2 点 → 少于 3 判不可用（返回空顶点，不返回半成品）。
        assert!(g.notes.iter().any(|n| n.contains("不足 3 个")));
        assert!(g.points.is_empty(), "顶点不足 3 必须判不可用，实际 {:?}", g.points);

        let mut s2 = spec(ShapeKind::Polygon);
        s2.vertices = (0..(SHAPE_VERTICES_MAX + 40)).map(|i| (i as f32 * 0.01).sin()).collect();
        let g2 = polygon(&s2, 100.0, 100.0, 96);
        assert!(g2.notes.iter().any(|n| n.contains("截断")), "{:?}", g2.notes);
        assert!(g2.points.len() <= SHAPE_VERTICES_MAX / 2);

        let mut s3 = spec(ShapeKind::Polygon);
        s3.vertices = vec![0.0, 0.0, 5.0, -5.0, -1.0, 1.0, 0.0, 0.0];
        let g3 = polygon(&s3, 100.0, 100.0, 96);
        // 越界分量夹进框内，不丢点
        assert!(points_in_box(&g3.points, 100.0, 100.0), "{:?}", g3.points);
        assert!(g3.notes.iter().all(|n| !n.contains("丢弃")), "{:?}", g3.notes);
    }

    #[test]
    fn invalid_box_yields_empty_geometry_with_note() {
        for (w, h) in [(0.0f32, 100.0), (-5.0, 100.0), (f32::NAN, 100.0)] {
            let g = polygon(&spec(ShapeKind::Circle), w, h, 96);
            assert!(g.points.is_empty());
            assert!(!g.notes.is_empty());
        }
    }

    #[test]
    fn integer_conversion_rounds_and_preserves_order() {
        let pts = vec![(0.4, 1.6), (99.5, 2.0)];
        assert_eq!(points_to_i32(&pts), vec![(0, 2), (100, 2)]);
    }
}
