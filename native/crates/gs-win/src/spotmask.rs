//! 聚光遮罩的像素生成（批 5C C2）：整块画面压暗、按形状挖一个软边洞。
//!
//! 纯计算、可单测、无 Win32——与 [`crate::fxpaint`] 同一层定位；上屏机械在 [`crate::spotlayer`]。
//! 口径（owner 第七轮问答卡，`docs/04-进度记录.md` 批 5C 段）：
//! - **8 位 alpha 软边**，不走 `SetWindowRgn`：聚光层是自绘分层窗，可以 per-pixel alpha；
//!   放大镜是系统磁贴子窗才只能用 1 位硬边区域（见 `shape.rs`）。
//! - 形状真相源仍是 [`crate::shapegeom`]：本模块只吃「已换算到层内物理坐标的顶点表」，
//!   不再解释 `ShapeSpec`，避免同一形状两处解释。顶点为空/不足 3 个一律回落到圆。
//! - 输出像素是**预乘 BGRA**：压暗色是纯黑，预乘后仍是 `(0,0,0,alpha)`，所以挖洞只是改 alpha，
//!   不需要重算颜色；这也让「洞内 alpha=0、洞外 alpha=dim」天然满足 `rgb <= alpha` 的不变式。
//! - 成本：整幅填充 + 洞的包围盒内的扫描线填充与盒式模糊（两遍横 + 两遍竖，近似高斯）。
//!   包围盒之外不逐像素算，所以成本 ≈ 屏幕像素数（填充）+ 洞面积 × 4（模糊）。

/// 聚光样式（由 `fx.style.params` 的 `spotlight` 子对象下发；单位是**逻辑像素**与 0..=1 比例）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpotStyle {
    /// 洞的半径（外接方半宽）。
    pub radius_logical: f32,
    /// 压暗程度：0 = 不压暗，1 = 全黑。默认 0.55 与批 5B 波纹起始透明度同量级。
    pub dim: f32,
    /// 软边宽度（0 = 硬边）。
    pub feather_logical: f32,
}

pub const SPOT_RADIUS_DEFAULT: f32 = 160.0;
pub const SPOT_RADIUS_MIN: f32 = 40.0;
pub const SPOT_RADIUS_MAX: f32 = 800.0;
pub const SPOT_DIM_DEFAULT: f32 = 0.55;
pub const SPOT_DIM_MIN: f32 = 0.0;
pub const SPOT_DIM_MAX: f32 = 0.9;
pub const SPOT_FEATHER_DEFAULT: f32 = 32.0;
pub const SPOT_FEATHER_MIN: f32 = 0.0;
pub const SPOT_FEATHER_MAX: f32 = 160.0;

impl Default for SpotStyle {
    fn default() -> Self {
        Self {
            radius_logical: SPOT_RADIUS_DEFAULT,
            dim: SPOT_DIM_DEFAULT,
            feather_logical: SPOT_FEATHER_DEFAULT,
        }
    }
}

impl SpotStyle {
    /// 夹紧到可用区间（NaN / 非有限值一律回落默认，同 `fxpaint::RingStyle` 的防御口径）。
    pub fn clamped(self) -> Self {
        let fin = |v: f32, lo: f32, hi: f32, def: f32| {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                def
            }
        };
        Self {
            radius_logical: fin(self.radius_logical, SPOT_RADIUS_MIN, SPOT_RADIUS_MAX, SPOT_RADIUS_DEFAULT),
            dim: fin(self.dim, SPOT_DIM_MIN, SPOT_DIM_MAX, SPOT_DIM_DEFAULT),
            feather_logical: fin(self.feather_logical, SPOT_FEATHER_MIN, SPOT_FEATHER_MAX, SPOT_FEATHER_DEFAULT),
        }
    }

    /// 洞的半宽（含软边），逻辑像素——层尺寸按它算，别把洞裁在层外。
    pub fn reach_logical(&self) -> f32 {
        self.radius_logical + self.feather_logical
    }
}

/// 一帧遮罩的绘制请求。坐标与尺寸都是**物理像素**、层内坐标（层左上角 = 原点）。
pub struct MaskParams<'a> {
    /// 洞中心（通常就是光标位置换算到层内）。
    pub center: (f32, f32),
    /// 洞半径（含形状外接方半宽）。
    pub radius_phys: f32,
    /// 软边宽度。
    pub feather_phys: f32,
    /// 压暗不透明度（0..=255）。
    pub dim_alpha: u8,
    /// 形状顶点（已换算到层内物理坐标；`None` 或不足 3 个 = 圆）。
    pub shape: Option<&'a [(f32, f32)]>,
}

/// 洞网格的**复用暂存**（OCR 批 5C C2 性能条）。
///
/// 一帧遮罩需要两块 `gw*gh` 的 8 位缓冲：洞网格本身，与 `box_blur` 的水平/垂直往返临时。
/// 按帧 `vec![0; n]` 在最坏口径下（`SPOT_RADIUS_MAX` 800 逻辑半径 + 200% DPI + 软边）网格边长
/// 约 3760，即每帧约 14MB 的分配 + 清零，聚光活动期 30fps ⇒ 数百 MB/s 的分配抖动，违反本层
/// 「热路径不分配」的约束（`LayerWin` 的位图缓冲是常驻复用的，遮罩网格没理由每次重开）。
/// 由调用方（[`crate::spotlayer::SpotLayer`]）持有，跨帧复用容量。
#[derive(Default)]
pub struct MaskScratch {
    grid: Vec<u8>,
    tmp: Vec<u8>,
}

impl MaskScratch {
    pub fn new() -> Self {
        Self::default()
    }
}

/// 画一帧遮罩（不持暂存的简便入口，等价于新建一块 [`MaskScratch`] 调 [`paint_mask_with`]）。
/// 每帧调用请走 [`paint_mask_with`]，别用这条——见 [`MaskScratch`] 的分配口径。
pub fn paint_mask(buf: &mut [u8], w: u32, h: u32, p: &MaskParams) -> u32 {
    paint_mask_with(buf, w, h, p, &mut MaskScratch::default())
}

/// 画一帧遮罩：整幅填压暗色，再把洞挖成透明（带软边）。返回非零 alpha 的像素数。
///
/// `buf` 必须是 `w*h*4` 的预乘 BGRA 缓冲（[`crate::layerwin`] 的 CPU 缓冲）；尺寸非法或缓冲
/// 太短一律回 0 且不写内存（同 `fxpaint::paint` 的口径）。
pub fn paint_mask_with(
    buf: &mut [u8],
    w: u32,
    h: u32,
    p: &MaskParams,
    scratch: &mut MaskScratch,
) -> u32 {
    let (w, h) = (w as usize, h as usize);
    let need = w.checked_mul(h).and_then(|n| n.checked_mul(4));
    match need {
        Some(n) if n > 0 && buf.len() >= n && w > 0 && h > 0 => {}
        _ => return 0,
    }
    // 压暗程度为 0：整幅透明（聚光等于没开），不必再算洞。
    if p.dim_alpha == 0 {
        buf[..w * h * 4].fill(0);
        return 0;
    }
    // 整幅压暗：预乘黑 = (0,0,0,dim)。先填满再挖洞，洞外像素一次都不进逐像素分支。
    for px in buf[..w * h * 4].chunks_exact_mut(4) {
        px[0] = 0;
        px[1] = 0;
        px[2] = 0;
        px[3] = p.dim_alpha;
    }
    if !(p.radius_phys.is_finite()) || p.radius_phys <= 0.0 {
        // 半径非法：只压暗不挖洞（宁可看不见洞，也不要画出一个占满屏的洞）。
        return (w * h) as u32;
    }
    let feather = if p.feather_phys.is_finite() { p.feather_phys.max(0.0) } else { 0.0 };
    let reach = p.radius_phys + feather;
    let (x0, y0, x1, y1) = hole_box(w as f32, h as f32, p, reach);
    if x0 >= x1 || y0 >= y1 {
        // 洞整块在屏幕外（光标甩到别块显示器时的过渡拍）：保持全幅压暗。
        return (w * h) as u32;
    }
    let gw = (x1 - x0) as usize;
    let gh = (y1 - y0) as usize;
    // 判据必须与 `hole_box` 一致（OCR 批 5C C2）：只查「点数 ≥3」会让退化顶点表
    // （共线 / 全同点）走进扫描线分支，产不出任何交点 ⇒ 洞彻底消失、整屏全暗，
    // 而 `hole_box` 那边承诺的是「按圆处理」。
    let usable = p.shape.filter(|v| usable_polygon(v));
    // 网格与模糊临时都取自调用方的暂存（容量跨帧复用，只把本帧用到的前缀清零）。
    let n = gw * gh;
    let MaskScratch { grid, tmp } = scratch;
    grid.resize(n, 0);
    grid[..n].fill(0);
    match usable {
        Some(pts) => {
            fill_polygon(grid, gw, gh, pts, (x0 as f32, y0 as f32));
            // 多边形只能先做 1 位填充再模糊（与 `shape.rs` 的 `CreatePolygonRgn` 同一顶点表，
            // 逐像素解析式剖面不适用于任意多边形）。
            if feather > 0.5 {
                let r = (feather * 0.5).round().max(1.0) as usize;
                box_blur_with(grid, tmp, gw, gh, r);
            }
        }
        None => {
            // 圆：直接解析式剖面（`inside` 沿半径线性过渡），比「1 位填充 + 模糊」少两次
            // 全网格扫描，且中心不会因模糊半径而掉到 255 以下（洞心漏光 = 聚光看起来没开）。
            fill_circle(grid, gw, gh, p.center, p.radius_phys, feather, (x0 as f32, y0 as f32));
        }
    }
    let hole_pixels = (gw * gh) as u32;
    let painted = apply_hole(buf, w, p.dim_alpha, grid.as_slice(), gw, gh, x0 as usize, y0 as usize);
    // 返回值口径是「整幅里非零 alpha 的像素数」：包围盒外全部保持压暗，盒内由 apply_hole 计。
    ((w * h) as u32 - hole_pixels) + painted
}

/// 洞的包围盒（层内像素索引，左闭右开），夹到画面内。多边形按顶点框 + 软边，圆按半径 + 软边。
fn hole_box(w: f32, h: f32, p: &MaskParams, reach: f32) -> (i64, i64, i64, i64) {
    let feather = p.feather_phys.max(0.0);
    let (minx, maxx, miny, maxy) = match p.shape.filter(|v| usable_polygon(v)) {
        Some(pts) => {
            let mut minx = f32::MAX;
            let mut maxx = f32::MIN;
            let mut miny = f32::MAX;
            let mut maxy = f32::MIN;
            for &(x, y) in pts {
                if x.is_finite() && y.is_finite() {
                    minx = minx.min(x);
                    maxx = maxx.max(x);
                    miny = miny.min(y);
                    maxy = maxy.max(y);
                }
            }
            if maxx <= minx || maxy <= miny {
                // 顶点全非法（或退化成一个点）：按圆处理，别让洞凭空消失。
                (p.center.0 - reach, p.center.0 + reach, p.center.1 - reach, p.center.1 + reach)
            } else {
                (minx, maxx, miny, maxy)
            }
        }
        None => (p.center.0 - reach, p.center.0 + reach, p.center.1 - reach, p.center.1 + reach),
    };
    let pad = feather.max(0.0);
    let clamp_x = |v: f32| (v.floor().max(0.0) as i64).min(w.max(0.0) as i64);
    let clamp_y = |v: f32| (v.floor().max(0.0) as i64).min(h.max(0.0) as i64);
    let x0 = clamp_x(minx - pad);
    let y0 = clamp_y(miny - pad);
    let x1 = clamp_x(maxx + pad);
    let y1 = clamp_y(maxy + pad);
    (x0.min(x1), y0.min(y1), x1, y1)
}

/// 顶点表是否「能用」：≥3 点、全部有限、且包围盒不退化（面积非零）。
/// 洞的包围盒计算与填充分支共用这一条判据，两边口径不能分叉（OCR 批 5C C2）。
fn usable_polygon(v: &[(f32, f32)]) -> bool {
    if v.len() < 3 || !v.iter().all(|(x, y)| x.is_finite() && y.is_finite()) {
        return false;
    }
    let mut minx = f32::MAX;
    let mut maxx = f32::MIN;
    let mut miny = f32::MAX;
    let mut maxy = f32::MIN;
    for &(x, y) in v {
        minx = minx.min(x);
        maxx = maxx.max(x);
        miny = miny.min(y);
        maxy = maxy.max(y);
    }
    maxx > minx && maxy > miny
}

/// 圆洞：解析式软边剖面。`inside = clamp((radius + feather/2 - d) / feather, 0, 1)`——
/// 半径内侧全透、外侧全暗，过渡带宽正好 `feather`（模糊法会把过渡摊到约 2 倍宽度，
/// 且实心区中心会被拉低，见 `spotmask_tests::feather_produces_a_monotonic_gradient`）。
fn fill_circle(
    grid: &mut [u8],
    gw: usize,
    gh: usize,
    center: (f32, f32),
    radius: f32,
    feather: f32,
    origin: (f32, f32),
) {
    if feather <= 0.5 {
        let r2 = radius * radius;
        for gy in 0..gh {
            let py = origin.1 + gy as f32 + 0.5 - center.1;
            for gx in 0..gw {
                let px = origin.0 + gx as f32 + 0.5 - center.0;
                grid[gy * gw + gx] = if px * px + py * py <= r2 { 255 } else { 0 };
            }
        }
        return;
    }
    let outer = radius + feather * 0.5;
    for gy in 0..gh {
        let py = origin.1 + gy as f32 + 0.5 - center.1;
        let row = &mut grid[gy * gw..gy * gw + gw];
        for (gx, cell) in row.iter_mut().enumerate() {
            let px = origin.0 + gx as f32 + 0.5 - center.0;
            let d = (px * px + py * py).sqrt();
            // t 是 0..=1 的覆盖率（不是 0..=255），写错这个缩放会退化成硬边且不报错。
            let t = (outer - d) / feather;
            *cell = if t <= 0.0 {
                0
            } else if t >= 1.0 {
                255
            } else {
                (t * 255.0 + 0.5) as u8
            };
        }
    }
}

/// 多边形洞：奇偶（even-odd）扫描线填充，与 `CreatePolygonRgn` 的 `ALTERNATE` 模式同口径
/// （`shape.rs:132`），这样放大镜与聚光对同一个顶点表得到同一个「内部」。
fn fill_polygon(grid: &mut [u8], gw: usize, gh: usize, pts: &[(f32, f32)], origin: (f32, f32)) {
    // 空网格直接返回：下面的 `gw - 1` 在 gw==0 时会让 usize 下溢 panic。
    if gw == 0 || gh == 0 {
        return;
    }
    let n = pts.len();
    let mut xs: Vec<f32> = Vec::with_capacity(n / 2 + 2);
    for gy in 0..gh {
        let sy = origin.1 + gy as f32 + 0.5;
        xs.clear();
        for i in 0..n {
            let (x0, y0) = pts[i];
            let (x1, y1) = pts[(i + 1) % n];
            if (y0 <= sy && y1 > sy) || (y1 <= sy && y0 > sy) {
                let t = (sy - y0) / (y1 - y0);
                xs.push(x0 + t * (x1 - x0));
            }
        }
        if xs.len() < 2 {
            continue;
        }
        xs.sort_by(|a, b| a.total_cmp(b));
        let row = &mut grid[gy * gw..gy * gw + gw];
        for pair in xs.chunks_exact(2) {
            // 跨度整段在网格左侧（形状伸出层外）时必须跳过：否则 `max(0.0)` 会把
            // start/end 双双夹成 0，凭空把第 0 列点亮成洞内（OCR 批 5C C2）。
            if pair[1] <= origin.0 {
                continue;
            }
            let start = (pair[0] - origin.0).ceil().max(0.0) as usize;
            let end = (pair[1] - origin.0).floor().max(0.0) as usize;
            if start > end.min(gw - 1) {
                continue;
            }
            for x in row.iter_mut().take(end.min(gw - 1) + 1).skip(start) {
                *x = 255;
            }
        }
    }
}

/// 盒式模糊（横竖各两遍 ≈ 高斯），一维滑窗和，O(n) 每遍。
/// 两次水平 + 两次垂直的盒式模糊（近高斯）。**只给单测用**的自分配临时版；
/// 生产路径走 [`box_blur_with`]（临时由 [`MaskScratch`] 提供），理由见那里。
#[cfg(test)]
fn box_blur(grid: &mut [u8], gw: usize, gh: usize, r: usize) {
    let mut tmp = vec![0u8; gw * gh];
    box_blur_with(grid, &mut tmp, gw, gh, r);
}

/// 同 [`box_blur`]，临时缓冲由调用方持有并复用（`blur_h`/`blur_v` 写满每一格，故无需清零）。
fn box_blur_with(grid: &mut [u8], tmp: &mut Vec<u8>, gw: usize, gh: usize, r: usize) {
    if r == 0 || gw == 0 || gh == 0 {
        return;
    }
    tmp.resize(gw * gh, 0);
    blur_h(grid, tmp, gw, gh, r);
    blur_v(tmp, grid, gw, gh, r);
    blur_h(grid, tmp, gw, gh, r);
    blur_v(tmp, grid, gw, gh, r);
}

fn blur_h(src: &[u8], dst: &mut [u8], gw: usize, gh: usize, r: usize) {
    let window = (r * 2 + 1) as u32;
    for y in 0..gh {
        let row = &src[y * gw..y * gw + gw];
        let out = &mut dst[y * gw..y * gw + gw];
        // 边缘复制式滑窗：窗口恒为 `2r+1` 项，越界一侧按端点值重复计入，
        // 这样实心区模糊后仍是 255（既不会因为边界项缺失而衰减，也不会因少减而下溢）。
        let mut acc: u32 = 0;
        for j in 0..=2 * r {
            acc += row[j.saturating_sub(r).min(gw - 1)] as u32;
        }
        for x in 0..gw {
            out[x] = (acc / window) as u8;
            acc += row[(x + r + 1).min(gw - 1)] as u32;
            // 滑出窗口的是 `x - r`；负下标在复制语义下等于 row[0]，故取饱和下标（初值已含
            // 全部复制项，这里同步减掉，`acc` 不会下溢）。
            acc -= row[x.saturating_sub(r)] as u32;
        }
    }
}

fn blur_v(src: &[u8], dst: &mut [u8], gw: usize, gh: usize, r: usize) {
    let window = (r * 2 + 1) as u32;
    for x in 0..gw {
        let mut acc: u32 = 0;
        for j in 0..=2 * r {
            acc += src[j.saturating_sub(r).min(gh - 1) * gw + x] as u32;
        }
        for y in 0..gh {
            dst[y * gw + x] = (acc / window) as u8;
            acc += src[(y + r + 1).min(gh - 1) * gw + x] as u32;
            acc -= src[y.saturating_sub(r) * gw + x] as u32;
        }
    }
}

/// 把洞的覆盖率网格折算成 alpha 写回缓冲：`alpha = dim * (1 - inside)`。返回非零 alpha 像素数。
fn apply_hole(
    buf: &mut [u8],
    w: usize,
    dim: u8,
    grid: &[u8],
    gw: usize,
    gh: usize,
    ox: usize,
    oy: usize,
) -> u32 {
    let mut painted = 0u32;
    for gy in 0..gh {
        let row_start = (oy + gy) * w * 4 + ox * 4;
        for gx in 0..gw {
            let inside = grid[gy * gw + gx] as u32;
            let alpha = ((dim as u32 * (255 - inside)) + 127) / 255;
            let px = &mut buf[row_start + gx * 4..row_start + gx * 4 + 4];
            // 预乘黑：颜色分量恒 0，只改 alpha。
            px[3] = alpha as u8;
            if alpha > 0 {
                painted += 1;
            }
        }
    }
    painted
}

#[cfg(test)]
#[path = "spotmask_tests.rs"]
mod spotmask_tests;
