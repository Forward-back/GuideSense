//! S-8 模板匹配跟踪内核（迁移自 spikes/stage0/src/track.rs 第 50–1142 行，ADR-0007 决策 4）。
//!
//! 核心（与 spike 逐字等价）：
//!   - 96×96 逻辑像素模板，3 个尺度 `[0.97, 1.0, 1.03]`，按金字塔层归一化存储。
//!   - 运动自适应搜索 ROI（随预测位移增长）。
//!   - 粗到细匹配：L2(4x) ZNCC 粗搜 → L1(2x) → L0(1x) + 抛物线亚像素。
//!   - 置信度滞回：连续失配 ≥300ms 进入 Hidden 并开始 150ms 淡出；
//!     隐藏/出视口的锚点需连续 ≥300ms 成功匹配才恢复可见。
//!   - Hidden/OutOfView 期间做全帧 L3(8x) 粗扫 + top-4 峰细化重捕获。
//!
//! 与 spike 的差异仅限迁移要求（ADR-0007 决策 4）：
//!   - 零打印：`GS_TRACK_DEBUG_CAND` 门控的调试打印分支全部移除；
//!   - 无 CLI / 无 `std::process::exit` / 无 Win32（合成 harness 与 WGC 观测段不迁，
//!     harness 最小充分集进入 `#[cfg(test)] mod tests`）；
//!   - 输入构造补类型化错误 [`TrackError`]（spike 用 `assert_eq!` 校验缓冲区长度）。
//!
//! Vec2 说明：gs_win::spring::Vec2 为 f32（物理像素弹簧用），跟踪亚像素精度依赖
//! f64 运算（TMPL_HALF=47.5、抛物线偏移等，与 spike 实测行为等价的前提），故不复用，
//! 本模块自带 [`Vec2`]（f64）。

/// 模板边长（逻辑像素）。
const TMPL_SIZE: usize = 96;
/// 96px 块在像素索引坐标下的几何中心。
const TMPL_HALF: f64 = 47.5;
const N_LEVELS: usize = 4;
const LEVEL_M: [usize; N_LEVELS] = [96, 48, 24, 12];

// ---------------- Config / states ----------------

#[derive(Clone, Debug)]
pub struct TrackerConfig {
    pub match_thresh: f32,
    pub acquire_thresh: f32,
    pub acquire_min_margin: f32,
    pub fade_fail_ms: f64,
    pub recover_ms: f64,
    pub fade_ms: f64,
    pub roi_base_px: f64,
    pub roi_speed_gain: f64,
    pub roi_max_px: f64,
    pub distance_prior_per_px: f32,
    pub low_std_eps: f32,
}

impl Default for TrackerConfig {
    fn default() -> Self {
        Self {
            match_thresh: 0.70,
            acquire_thresh: 0.90,
            acquire_min_margin: 0.03,
            fade_fail_ms: 300.0,
            recover_ms: 300.0,
            fade_ms: 150.0,
            roi_base_px: 32.0,
            roi_speed_gain: 2.0,
            roi_max_px: 128.0,
            distance_prior_per_px: 0.0008,
            low_std_eps: 1.0,
        }
    }
}

const SCALES: [f64; 3] = [0.97, 1.0, 1.03];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Tracking,
    PendingFade,
    Hidden,
    OutOfView,
    Recovering,
}

impl Phase {
    /// 稳定标签（供上层日志使用；本模块自身零打印）。
    pub fn label(self) -> &'static str {
        match self {
            Phase::Tracking => "TRACKING",
            Phase::PendingFade => "PENDING_FADE",
            Phase::Hidden => "HIDDEN",
            Phase::OutOfView => "OUT_OF_VIEW",
            Phase::Recovering => "RECOVERING",
        }
    }
}

#[derive(Clone, Debug)]
pub struct StepOutput {
    pub phase: Phase,
    pub alpha: f32,
    pub visible: bool,
    pub matched: bool,
    pub pos: Vec2,
    pub score: f32,
    pub margin: f32,
    pub scale: f64,
    /// 本步搜索路径："none" | "roi" | "full"。
    pub search: &'static str,
}

/// 帧金字塔 / 输入缓冲构造错误。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackError {
    /// 宽高必须为正。
    ZeroDimensions,
    /// 缓冲区长度不足以覆盖 w×h（按给定行跨距）。
    BufferTooSmall,
}

impl std::fmt::Display for TrackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TrackError::ZeroDimensions => write!(f, "frame dimensions must be non-zero"),
            TrackError::BufferTooSmall => {
                write!(f, "input buffer smaller than the requested frame size")
            }
        }
    }
}

impl std::error::Error for TrackError {}

// ---------------- Frame pyramid ----------------

#[derive(Debug)]
pub struct Level {
    pub w: usize,
    pub h: usize,
    pub luma: Vec<f32>,
    isum: Vec<f64>,
    isq: Vec<f64>,
}

impl Level {
    fn from_luma(w: usize, h: usize, luma: Vec<f32>) -> Self {
        let stride = w + 1;
        let mut isum = vec![0.0f64; stride * (h + 1)];
        let mut isq = vec![0.0f64; stride * (h + 1)];
        for y in 0..h {
            let mut row_sum = 0.0f64;
            let mut row_sq = 0.0f64;
            for x in 0..w {
                let v = luma[y * w + x] as f64;
                row_sum += v;
                row_sq += v * v;
                isum[(y + 1) * stride + x + 1] = isum[y * stride + x + 1] + row_sum;
                isq[(y + 1) * stride + x + 1] = isq[y * stride + x + 1] + row_sq;
            }
        }
        Self {
            w,
            h,
            luma,
            isum,
            isq,
        }
    }

    #[inline]
    fn patch_var(&self, x: usize, y: usize, m: usize, n: f64) -> f64 {
        let stride = self.w + 1;
        let sum = self.isum[(y + m) * stride + x + m]
            - self.isum[y * stride + x + m]
            - self.isum[(y + m) * stride + x]
            + self.isum[y * stride + x];
        let sq = self.isq[(y + m) * stride + x + m]
            - self.isq[y * stride + x + m]
            - self.isq[(y + m) * stride + x]
            + self.isq[y * stride + x];
        sq - sum * sum / n
    }

    #[inline]
    fn dot(&self, x: usize, y: usize, m: usize, t: &[f32]) -> f32 {
        let mut dot = 0.0f32;
        for r in 0..m {
            let row = &self.luma[(y + r) * self.w + x..(y + r) * self.w + x + m];
            let trow = &t[r * m..r * m + m];
            for (a, b) in row.iter().zip(trow.iter()) {
                dot += *a * *b;
            }
        }
        dot
    }
}

#[derive(Debug)]
pub struct FramePyramid {
    pub w: usize,
    pub h: usize,
    pub levels: [Level; N_LEVELS],
}

impl FramePyramid {
    /// 由 luma 行缓冲（w×h，行跨距 = w）构建 4 层金字塔。
    pub fn from_luma(luma: &[u8], w: usize, h: usize) -> Result<Self, TrackError> {
        if w == 0 || h == 0 {
            return Err(TrackError::ZeroDimensions);
        }
        // @200 改 `<` 为拒绝多余行 + 精确前缀截断（OCR @198）：len>w*h 时原实现把多余
        // 行也编进金字塔（l0 长度 ≠ w×h，行跨距错位）；len==w×h 为唯一合法满幅输入，
        // 多余部分直接忽略并继续按 w×h 构建。
        if luma.len() < w * h {
            return Err(TrackError::BufferTooSmall);
        }
        let l0: Vec<f32> = luma[..w * h].iter().map(|&v| v as f32).collect();
        let level0 = Level::from_luma(w, h, l0);
        let mut levels: [Option<Level>; N_LEVELS] = [None, None, None, None];
        levels[0] = Some(level0);
        for l in 1..N_LEVELS {
            let pw = levels[l - 1].as_ref().unwrap().w;
            let ph = levels[l - 1].as_ref().unwrap().h;
            let nw = pw / 2;
            let nh = ph / 2;
            let prev = &levels[l - 1].as_ref().unwrap().luma;
            let mut next = vec![0.0f32; nw * nh];
            for y in 0..nh {
                for x in 0..nw {
                    let i00 = prev[(2 * y) * pw + 2 * x];
                    let i01 = prev[(2 * y) * pw + 2 * x + 1];
                    let i10 = prev[(2 * y + 1) * pw + 2 * x];
                    let i11 = prev[(2 * y + 1) * pw + 2 * x + 1];
                    next[y * nw + x] = (i00 + i01 + i10 + i11) * 0.25;
                }
            }
            levels[l] = Some(Level::from_luma(nw, nh, next));
        }
        let [a, b, c, d] = levels;
        Ok(FramePyramid {
            w,
            h,
            levels: [a.unwrap(), b.unwrap(), c.unwrap(), d.unwrap()],
        })
    }

    /// BGRA 行缓冲 → 金字塔（M2 捕获接线桥）。
    ///
    /// `stride_bytes` 为行跨距（字节），≥ w*4；缓冲至少覆盖最后一行的 w*4 字节。
    /// luma 权重 `(b*29 + g*150 + r*77) >> 8` 逐字沿用 spike 的
    /// `capture_surface_luma`（spikes/stage0/src/track.rs:3022，Rec.601 整数近似：
    /// 77/256≈0.301、150/256≈0.586、29/256≈0.113；纯灰像素恒等还原）。
    pub fn from_bgra(
        bgra: &[u8],
        w: usize,
        h: usize,
        stride_bytes: usize,
    ) -> Result<Self, TrackError> {
        if w == 0 || h == 0 {
            return Err(TrackError::ZeroDimensions);
        }
        if stride_bytes < w * 4 {
            return Err(TrackError::BufferTooSmall);
        }
        let need = (h - 1) * stride_bytes + w * 4;
        if bgra.len() < need {
            return Err(TrackError::BufferTooSmall);
        }
        let mut luma = vec![0u8; w * h];
        for y in 0..h {
            let row = &bgra[y * stride_bytes..y * stride_bytes + w * 4];
            let out = &mut luma[y * w..(y + 1) * w];
            for x in 0..w {
                let b = row[x * 4] as u32;
                let g = row[x * 4 + 1] as u32;
                let r = row[x * 4 + 2] as u32;
                out[x] = ((b * 29 + g * 150 + r * 77) >> 8) as u8;
            }
        }
        Self::from_luma(&luma, w, h)
    }
}

// ---------------- Templates ----------------

struct TemplateLevel {
    t: Vec<f32>,
    norm_sq: f64, // sum of squared deviations; 0 => flat
}

struct TemplateSet {
    scale: f64,
    levels: [TemplateLevel; N_LEVELS],
}

fn normalize_level(raw: &[f32], m: usize) -> TemplateLevel {
    let n = raw.len() as f64;
    let mean = raw.iter().map(|&v| v as f64).sum::<f64>() / n;
    let mut dev = vec![0.0f64; raw.len()];
    let mut norm_sq = 0.0f64;
    for (i, &v) in raw.iter().enumerate() {
        let d = v as f64 - mean;
        dev[i] = d;
        norm_sq += d * d;
    }
    let t = if norm_sq > 1e-9 {
        let inv = 1.0 / norm_sq.sqrt();
        dev.iter().map(|&d| (d * inv) as f32).collect()
    } else {
        vec![0.0f32; raw.len()]
    };
    let _ = m;
    TemplateLevel { t, norm_sq }
}

fn downsample_f32(src: &[f32], w: usize, h: usize) -> (usize, usize, Vec<f32>) {
    let nw = w / 2;
    let nh = h / 2;
    let mut out = vec![0.0f32; nw * nh];
    for y in 0..nh {
        for x in 0..nw {
            out[y * nw + x] = (src[(2 * y) * w + 2 * x]
                + src[(2 * y) * w + 2 * x + 1]
                + src[(2 * y + 1) * w + 2 * x]
                + src[(2 * y + 1) * w + 2 * x + 1])
                * 0.25;
        }
    }
    (nw, nh, out)
}

fn sample_bilinear(raw: &[f32], w: usize, h: usize, x: f64, y: f64) -> f32 {
    let x = x.clamp(0.0, (w - 1) as f64);
    let y = y.clamp(0.0, (h - 1) as f64);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let fx = (x - x0 as f64) as f32;
    let fy = (y - y0 as f64) as f32;
    let a = raw[y0 * w + x0];
    let b = raw[y0 * w + x1];
    let c = raw[y1 * w + x0];
    let d = raw[y1 * w + x1];
    (a * (1.0 - fx) + b * fx) * (1.0 - fy) + (c * (1.0 - fx) + d * fx) * fy
}

fn build_template_set(raw: &[f32], scale: f64) -> TemplateSet {
    // raw is 96x96, center at index 47.5. Scaling the template by `scale`
    // matches content that appears `scale` times larger in the frame.
    let scaled: Vec<f32> = if (scale - 1.0).abs() < 1e-9 {
        raw.to_vec()
    } else {
        let mut out = vec![0.0f32; TMPL_SIZE * TMPL_SIZE];
        for r in 0..TMPL_SIZE {
            for c in 0..TMPL_SIZE {
                let sx = TMPL_HALF + (c as f64 - TMPL_HALF) / scale;
                let sy = TMPL_HALF + (r as f64 - TMPL_HALF) / scale;
                out[r * TMPL_SIZE + c] = sample_bilinear(raw, TMPL_SIZE, TMPL_SIZE, sx, sy);
            }
        }
        out
    };
    let mut levels_acc: [Option<TemplateLevel>; N_LEVELS] = [None, None, None, None];
    let mut cur = scaled;
    let mut w = TMPL_SIZE;
    let mut h = TMPL_SIZE;
    for l in 0..N_LEVELS {
        if l > 0 {
            let (nw, nh, next) = downsample_f32(&cur, w, h);
            cur = next;
            w = nw;
            h = nh;
        }
        levels_acc[l] = Some(normalize_level(&cur, LEVEL_M[l]));
    }
    let [a, b, c, d] = levels_acc;
    TemplateSet {
        scale,
        levels: [a.unwrap(), b.unwrap(), c.unwrap(), d.unwrap()],
    }
}

fn extract_raw_template(frame: &FramePyramid, center: Vec2) -> (Vec<f32>, (i32, i32)) {
    let x0 = (center.x - 48.0).round() as i32;
    let y0 = (center.y - 48.0).round() as i32;
    let w = frame.w as i32;
    let h = frame.h as i32;
    let mut raw = vec![236.0f32; TMPL_SIZE * TMPL_SIZE];
    for r in 0..TMPL_SIZE as i32 {
        for c in 0..TMPL_SIZE as i32 {
            let sx = x0 + c;
            let sy = y0 + r;
            if sx >= 0 && sy >= 0 && sx < w && sy < h {
                raw[(r as usize) * TMPL_SIZE + c as usize] =
                    frame.levels[0].luma[(sy as usize) * frame.w + sx as usize];
            }
        }
    }
    (raw, (x0, y0))
}

// ---------------- Matching ----------------

#[derive(Clone, Copy, Debug)]
struct Candidate {
    rank: f32,
    score: f32,
    center: Vec2,
    scale: f64,
    coarse_margin: f32,
}

#[derive(Clone, Copy, Debug)]
struct Located {
    score: f32,
    center: Vec2,
    scale: f64,
    margin: f32,
}

/// Coarse ZNCC candidates at level 2 (4x) within a full-res ROI around `pred`.
/// Returns up to 3 distinct peaks sorted by (score - distance prior).
fn search_roi_candidates(
    frame: &FramePyramid,
    tmpl: &[TemplateSet],
    pred: Vec2,
    half: f64,
    cfg: &TrackerConfig,
) -> Vec<Candidate> {
    let lv = &frame.levels[2];
    let m = LEVEL_M[2];
    let n = (m * m) as f64;
    if lv.w < m || lv.h < m {
        return Vec::new();
    }
    let min_x = ((pred.x - half - TMPL_HALF) / 4.0).ceil() as i32;
    let max_x = ((pred.x + half - TMPL_HALF) / 4.0).floor() as i32;
    let min_y = ((pred.y - half - TMPL_HALF) / 4.0).ceil() as i32;
    let max_y = ((pred.y + half - TMPL_HALF) / 4.0).floor() as i32;
    let min_x = min_x.max(0);
    let max_x = max_x.min((lv.w - m) as i32);
    let min_y = min_y.max(0);
    let max_y = max_y.min((lv.h - m) as i32);
    if min_x > max_x || min_y > max_y {
        return Vec::new();
    }
    let mut all: Vec<Candidate> = Vec::with_capacity(512);
    let primary = tmpl
        .iter()
        .position(|t| (t.scale - 1.0).abs() < 1e-9)
        .unwrap_or(tmpl.len() / 2);
    let mut pos1: Vec<(f32, i32, i32)> = Vec::with_capacity(512);
    for ly in min_y..=max_y {
        for lx in min_x..=max_x {
            let var = lv.patch_var(lx as usize, ly as usize, m, n);
            if var < 1e-6 {
                continue;
            }
            let inv = 1.0 / var.sqrt();
            let dot = lv.dot(lx as usize, ly as usize, m, &tmpl[primary].levels[2].t) as f64;
            let score = (dot * inv) as f32;
            pos1.push((score, lx, ly));
        }
    }
    // Primary scale (1.0): rank all positions with the distance prior.
    let mut max1 = f32::NEG_INFINITY;
    for &(score, lx, ly) in &pos1 {
        if score > max1 {
            max1 = score;
        }
        let cx = lx as f64 * 4.0 + TMPL_HALF;
        let cy = ly as f64 * 4.0 + TMPL_HALF;
        let dist = (((cx - pred.x).powi(2) + (cy - pred.y).powi(2)).sqrt()) as f32;
        all.push(Candidate {
            rank: score - cfg.distance_prior_per_px * dist,
            score,
            center: Vec2::new(cx, cy),
            scale: tmpl[primary].scale,
            coarse_margin: 0.0,
        });
    }
    // Alternate scales: only around the top distinct primary peaks (+/-2 L2 px),
    // since a few-percent scale mismatch moves a peak by <1 L2 px.
    let mut by_score: Vec<(f32, i32, i32)> = pos1.clone();
    by_score.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut anchors: Vec<(i32, i32)> = Vec::new();
    for &(_, lx, ly) in &by_score {
        if anchors
            .iter()
            .all(|&(ax, ay)| (ax - lx).abs() > 2 || (ay - ly).abs() > 2)
        {
            anchors.push((lx, ly));
            if anchors.len() >= 4 {
                break;
            }
        }
    }
    for &(alx, aly) in &anchors {
        for ly in (aly - 2).max(min_y)..=(aly + 2).min(max_y) {
            for lx in (alx - 2).max(min_x)..=(alx + 2).min(max_x) {
                let var = lv.patch_var(lx as usize, ly as usize, m, n);
                if var < 1e-6 {
                    continue;
                }
                let inv = 1.0 / var.sqrt();
                for (si, ts) in tmpl.iter().enumerate() {
                    if si == primary || ts.levels[2].norm_sq <= 1e-9 {
                        continue;
                    }
                    let dot = lv.dot(lx as usize, ly as usize, m, &ts.levels[2].t) as f64;
                    let score = (dot * inv) as f32;
                    if score < max1 - 0.25 {
                        continue;
                    }
                    let cx = lx as f64 * 4.0 + TMPL_HALF;
                    let cy = ly as f64 * 4.0 + TMPL_HALF;
                    let dist = (((cx - pred.x).powi(2) + (cy - pred.y).powi(2)).sqrt()) as f32;
                    all.push(Candidate {
                        rank: score - cfg.distance_prior_per_px * dist,
                        score,
                        center: Vec2::new(cx, cy),
                        scale: ts.scale,
                        coarse_margin: 0.0,
                    });
                }
            }
        }
    }
    pick_distinct(&mut all, 4, 16.0)
}

fn pick_distinct(all: &mut Vec<Candidate>, k: usize, min_dist: f64) -> Vec<Candidate> {
    all.sort_by(|a, b| b.rank.total_cmp(&a.rank));
    let mut out: Vec<Candidate> = Vec::with_capacity(k);
    for c in all.iter() {
        if out.iter().all(|o| o.center.sub(c.center).len() >= min_dist) {
            out.push(*c);
            if out.len() >= k {
                break;
            }
        }
    }
    if out.len() >= 2 {
        let second = out[1].score;
        out[0].coarse_margin = out[0].score - second;
    } else if let Some(o) = out.first_mut() {
        o.coarse_margin = o.score + 2.0;
    }
    out
}

fn level0_subpixel(grid: &[f32; 9], bx_idx: usize, by_idx: usize) -> (f64, f64) {
    let s0 = grid[by_idx * 3 + bx_idx];
    let mut dx = 0.0;
    let mut dy = 0.0;
    if bx_idx > 0 && bx_idx < 2 {
        let sl = grid[by_idx * 3 + bx_idx - 1];
        let sr = grid[by_idx * 3 + bx_idx + 1];
        let denom = sl - 2.0 * s0 + sr;
        if denom < -1e-6 {
            dx = (0.5 * (sl - sr) / denom).clamp(-0.5, 0.5) as f64;
        }
    }
    if by_idx > 0 && by_idx < 2 {
        let su = grid[(by_idx - 1) * 3 + bx_idx];
        let sd = grid[(by_idx + 1) * 3 + bx_idx];
        let denom = su - 2.0 * s0 + sd;
        if denom < -1e-6 {
            dy = (0.5 * (su - sd) / denom).clamp(-0.5, 0.5) as f64;
        }
    }
    (dx, dy)
}

/// Refines a coarse center guess: optional L2 local search (radius in L2 px),
/// then L1 +/-2 and L0 +/-1 + parabolic subpixel.
fn refine_from(
    frame: &FramePyramid,
    ts: &TemplateSet,
    center_guess: Vec2,
    l2_radius: i32,
) -> Option<Located> {
    // L2 refine
    let mut center = center_guess;
    if l2_radius > 0 {
        let lv = &frame.levels[2];
        let m = LEVEL_M[2];
        let n = (m * m) as f64;
        let gx = ((center_guess.x - TMPL_HALF) / 4.0).round() as i32;
        let gy = ((center_guess.y - TMPL_HALF) / 4.0).round() as i32;
        let mut best_s = f32::NEG_INFINITY;
        for ly in (gy - l2_radius)..=(gy + l2_radius) {
            if ly < 0 || ly + m as i32 > lv.h as i32 {
                continue;
            }
            for lx in (gx - l2_radius)..=(gx + l2_radius) {
                if lx < 0 || lx + m as i32 > lv.w as i32 {
                    continue;
                }
                let var = lv.patch_var(lx as usize, ly as usize, m, n);
                if var < 1e-6 {
                    continue;
                }
                let dot = lv.dot(lx as usize, ly as usize, m, &ts.levels[2].t) as f64;
                let s = (dot / var.sqrt()) as f32;
                if s > best_s {
                    best_s = s;
                    center = Vec2::new(lx as f64 * 4.0 + TMPL_HALF, ly as f64 * 4.0 + TMPL_HALF);
                }
            }
        }
    }

    // L1 refine +/-2
    let lv1 = &frame.levels[1];
    let m1 = LEVEL_M[1];
    let n1 = (m1 * m1) as f64;
    let g1x = ((center.x - TMPL_HALF) / 2.0).round() as i32;
    let g1y = ((center.y - TMPL_HALF) / 2.0).round() as i32;
    let mut best1 = f32::NEG_INFINITY;
    let mut l1x = g1x;
    let mut l1y = g1y;
    let mut found1 = false;
    for ly in (g1y - 2)..=(g1y + 2) {
        if ly < 0 || ly + m1 as i32 > lv1.h as i32 {
            continue;
        }
        for lx in (g1x - 2)..=(g1x + 2) {
            if lx < 0 || lx + m1 as i32 > lv1.w as i32 {
                continue;
            }
            let var = lv1.patch_var(lx as usize, ly as usize, m1, n1);
            if var < 1e-6 {
                continue;
            }
            let dot = lv1.dot(lx as usize, ly as usize, m1, &ts.levels[1].t) as f64;
            let s = (dot / var.sqrt()) as f32;
            if !found1 || s > best1 {
                best1 = s;
                l1x = lx;
                l1y = ly;
                found1 = true;
            }
        }
    }
    if !found1 {
        return None;
    }
    center = Vec2::new(l1x as f64 * 2.0 + TMPL_HALF, l1y as f64 * 2.0 + TMPL_HALF);

    // L0 refine +/-1 with 3x3 score grid for parabolic subpixel.
    let lv0 = &frame.levels[0];
    let m0 = LEVEL_M[0];
    let n0 = (m0 * m0) as f64;
    let g0x = (center.x - TMPL_HALF).round() as i32;
    let g0y = (center.y - TMPL_HALF).round() as i32;
    let mut grid = [f32::NEG_INFINITY; 9];
    let mut best_i = 0usize;
    let mut best_s = f32::NEG_INFINITY;
    let mut found0 = false;
    for oy in -1i32..=1 {
        for ox in -1i32..=1 {
            let x = g0x + ox;
            let y = g0y + oy;
            let mut s = f32::NEG_INFINITY;
            if x >= 0 && y >= 0 && (x as usize + m0) <= lv0.w && (y as usize + m0) <= lv0.h {
                let var = lv0.patch_var(x as usize, y as usize, m0, n0);
                if var >= 1e-6 {
                    let dot = lv0.dot(x as usize, y as usize, m0, &ts.levels[0].t) as f64;
                    s = (dot / var.sqrt()) as f32;
                }
            }
            let idx = ((oy + 1) * 3 + (ox + 1)) as usize;
            grid[idx] = s;
            if s > best_s {
                best_s = s;
                best_i = idx;
                found0 = true;
            }
        }
    }
    if !found0 {
        return None;
    }
    let bx = best_i % 3;
    let by = best_i / 3;
    let (sdx, sdy) = level0_subpixel(&grid, bx, by);
    let fx = (g0x - 1 + bx as i32) as f64 + sdx + TMPL_HALF;
    let fy = (g0y - 1 + by as i32) as f64 + sdy + TMPL_HALF;
    Some(Located {
        score: best_s,
        center: Vec2::new(fx, fy),
        scale: ts.scale,
        margin: 0.0,
    })
}

/// Full-frame coarse scan at level 3 (8x); refines the top distinct coarse
/// peaks at full resolution and returns the best fine match.
fn search_full(frame: &FramePyramid, tmpl: &[TemplateSet]) -> Option<Located> {
    let lv = &frame.levels[3];
    let m = LEVEL_M[3];
    let n = (m * m) as f64;
    if lv.w < m || lv.h < m {
        return None;
    }
    let mut all: Vec<Candidate> = Vec::with_capacity(16384);
    let primary = tmpl
        .iter()
        .position(|t| (t.scale - 1.0).abs() < 1e-9)
        .unwrap_or(tmpl.len() / 2);
    let mut pos1: Vec<(f32, i32, i32)> = Vec::with_capacity(4096);
    for ly in 0..=(lv.h - m) as i32 {
        for lx in 0..=(lv.w - m) as i32 {
            let var = lv.patch_var(lx as usize, ly as usize, m, n);
            if var < 1e-6 {
                continue;
            }
            let inv = 1.0 / var.sqrt();
            let dot = lv.dot(lx as usize, ly as usize, m, &tmpl[primary].levels[3].t) as f64;
            let score = (dot * inv) as f32;
            pos1.push((score, lx, ly));
        }
    }
    let mut max1 = f32::NEG_INFINITY;
    for &(score, lx, ly) in &pos1 {
        if score > max1 {
            max1 = score;
        }
        all.push(Candidate {
            rank: score,
            score,
            center: Vec2::new(lx as f64 * 8.0 + TMPL_HALF, ly as f64 * 8.0 + TMPL_HALF),
            scale: tmpl[primary].scale,
            coarse_margin: 0.0,
        });
    }
    let mut by_score: Vec<(f32, i32, i32)> = pos1;
    by_score.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut anchors: Vec<(i32, i32)> = Vec::new();
    for &(_, lx, ly) in &by_score {
        if anchors
            .iter()
            .all(|&(ax, ay)| (ax - lx).abs() > 2 || (ay - ly).abs() > 2)
        {
            anchors.push((lx, ly));
            if anchors.len() >= 4 {
                break;
            }
        }
    }
    let max_lx = (lv.w - m) as i32;
    let max_ly = (lv.h - m) as i32;
    for &(alx, aly) in &anchors {
        for ly in (aly - 2).max(0)..=(aly + 2).min(max_ly) {
            for lx in (alx - 2).max(0)..=(alx + 2).min(max_lx) {
                let var = lv.patch_var(lx as usize, ly as usize, m, n);
                if var < 1e-6 {
                    continue;
                }
                let inv = 1.0 / var.sqrt();
                for (si, ts) in tmpl.iter().enumerate() {
                    if si == primary || ts.levels[3].norm_sq <= 1e-9 {
                        continue;
                    }
                    let dot = lv.dot(lx as usize, ly as usize, m, &ts.levels[3].t) as f64;
                    let score = (dot * inv) as f32;
                    if score < max1 - 0.25 {
                        continue;
                    }
                    all.push(Candidate {
                        rank: score,
                        score,
                        center: Vec2::new(lx as f64 * 8.0 + TMPL_HALF, ly as f64 * 8.0 + TMPL_HALF),
                        scale: ts.scale,
                        coarse_margin: 0.0,
                    });
                }
            }
        }
    }
    let peaks = pick_distinct(&mut all, 4, 32.0);
    let top = peaks.first()?.score;
    let mut refined: Vec<Located> = Vec::new();
    for c in &peaks {
        if c.score < top - 0.20 {
            continue;
        }
        let ts = tmpl
            .iter()
            .find(|t| (t.scale - c.scale).abs() < 1e-9)
            .unwrap_or(&tmpl[0]);
        let r = refine_from(frame, ts, c.center, 4);
        if let Some(r) = r {
            refined.push(Located {
                score: r.score,
                center: r.center,
                scale: r.scale,
                margin: 0.0,
            });
        }
    }
    refined.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut best = *refined.first()?;
    let mut second = f32::NEG_INFINITY;
    for r in refined.iter().skip(1) {
        if r.center.sub(best.center).len() >= 16.0 {
            second = second.max(r.score);
        }
    }
    if second.is_finite() {
        best.margin = best.score - second;
    } else {
        // Report coarse peak margin as a fallback diagnostic.
        best.margin = peaks.first().map(|p| p.coarse_margin).unwrap_or(0.0);
    }
    Some(best)
}

// ---------------- Tracker ----------------

/// 跟踪平面坐标（f64，逻辑像素）。
///
/// 与 [`crate::spring::Vec2`]（f32，物理像素弹簧）刻意不同：跟踪的亚像素精度
/// 依赖 f64 中间量，沿用 spike 算术以保证行为等价。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec2 {
    pub x: f64,
    pub y: f64,
}

impl Vec2 {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
    pub fn add(self, o: Vec2) -> Vec2 {
        Vec2::new(self.x + o.x, self.y + o.y)
    }
    pub fn sub(self, o: Vec2) -> Vec2 {
        Vec2::new(self.x - o.x, self.y - o.y)
    }
    pub fn scale(self, k: f64) -> Vec2 {
        Vec2::new(self.x * k, self.y * k)
    }
    pub fn len(self) -> f64 {
        (self.x * self.x + self.y * self.y).sqrt()
    }
}

pub struct Tracker {
    cfg: TrackerConfig,
    tmpl: Vec<TemplateSet>,
    pub phase: Phase,
    pub alpha: f32,
    pub pos: Vec2,
    pub vel: Vec2,
    pub low_texture_template: bool,
    pub template_std: f32,
    last_t: Option<f64>,
    pos_t: f64,
    fail_since: Option<f64>,
    fade_start: Option<f64>,
    success_since: Option<f64>,
    // diagnostics
    pub frames_matched: u64,
    pub frames_failed: u64,
    pub frames_full_search: u64,
    pub frames_out_of_view: u64,
    pub min_matched_score: f32,
    pub max_rejected_score: f32,
    pub scale_hits: [u64; 3],
}

impl Tracker {
    pub fn new(frame: &FramePyramid, anchor_screen: Vec2, cfg: TrackerConfig) -> Self {
        let (raw, _tl) = extract_raw_template(frame, anchor_screen);
        let n = raw.len() as f64;
        let mean = raw.iter().map(|&v| v as f64).sum::<f64>() / n;
        let var = raw.iter().map(|&v| (v as f64 - mean).powi(2)).sum::<f64>() / n;
        let std = var.sqrt() as f32;
        let low_tex = std < cfg.low_std_eps;
        let tmpl: Vec<TemplateSet> = SCALES
            .iter()
            .map(|&s| build_template_set(&raw, s))
            .collect();
        let x0 = (anchor_screen.x - 48.0).round() + TMPL_HALF;
        let y0 = (anchor_screen.y - 48.0).round() + TMPL_HALF;
        let mut tr = Self {
            cfg,
            tmpl,
            phase: Phase::Tracking,
            alpha: 1.0,
            pos: Vec2::new(x0, y0),
            vel: Vec2::new(0.0, 0.0),
            low_texture_template: low_tex,
            template_std: std,
            last_t: None,
            pos_t: 0.0,
            fail_since: None,
            fade_start: None,
            success_since: None,
            frames_matched: 0,
            frames_failed: 0,
            frames_full_search: 0,
            frames_out_of_view: 0,
            min_matched_score: 1.0,
            max_rejected_score: f32::NEG_INFINITY,
            scale_hits: [0; 3],
        };
        if low_tex {
            tr.phase = Phase::Hidden;
            tr.alpha = 0.0;
        }
        tr
    }

    fn scale_index(scale: f64) -> usize {
        let mut best = 0;
        let mut bd = f64::INFINITY;
        for (i, &s) in SCALES.iter().enumerate() {
            let d = (s - scale).abs();
            if d < bd {
                bd = d;
                best = i;
            }
        }
        best
    }

    fn template_for(&self, scale: f64) -> &TemplateSet {
        self.tmpl
            .iter()
            .find(|t| (t.scale - scale).abs() < 1e-9)
            .unwrap_or(&self.tmpl[1])
    }

    fn roi_locate(&self, frame: &FramePyramid, pred: Vec2, half: f64) -> Option<Located> {
        let cands = search_roi_candidates(frame, &self.tmpl, pred, half, &self.cfg);
        if cands.is_empty() {
            return None;
        }
        let top_rank = cands[0].rank;
        let mut best: Option<(f32, f32, Vec2, f64, f32)> = None; // rank, score, center, scale, coarse margin
        let mut second_fine = f32::NEG_INFINITY;
        let mut best_has_second = false;
        for c in &cands {
            if c.rank < top_rank - 0.20 {
                break;
            }
            let ts = self.template_for(c.scale);
            let r = refine_from(frame, ts, c.center, 0);
            let (score, center) = match r {
                Some(r) => (r.score, r.center),
                None => (c.score, c.center),
            };
            let dist = center.sub(pred).len() as f32;
            let rank = score - self.cfg.distance_prior_per_px * dist;
            match &best {
                None => best = Some((rank, score, center, c.scale, c.coarse_margin)),
                Some((b_rank, b_score, b_center, _, _)) => {
                    let sep = center.sub(*b_center).len();
                    if rank > *b_rank {
                        if sep >= 16.0 {
                            second_fine = second_fine.max(*b_score);
                            best_has_second = true;
                        }
                        best = Some((rank, score, center, c.scale, c.coarse_margin));
                    } else if sep >= 16.0 {
                        second_fine = second_fine.max(score);
                        best_has_second = true;
                    }
                }
            }
        }
        best.map(|(_rank, score, center, scale, coarse_margin)| Located {
            score,
            center,
            scale,
            margin: if best_has_second {
                score - second_fine
            } else {
                coarse_margin
            },
        })
    }

    fn full_locate(&self, frame: &FramePyramid) -> Option<Located> {
        search_full(frame, &self.tmpl)
    }

    fn emit(
        &self,
        matched: bool,
        score: f32,
        margin: f32,
        scale: f64,
        search: &'static str,
    ) -> StepOutput {
        let visible = self.alpha >= 0.5;
        StepOutput {
            phase: self.phase,
            alpha: self.alpha,
            visible,
            matched,
            pos: self.pos,
            score,
            margin,
            scale,
            search,
        }
    }

    fn note_matched(
        &mut self,
        pos: Vec2,
        score: f32,
        scale: f64,
        dt: f64,
        update_vel: bool,
        t: f64,
    ) {
        if update_vel {
            let raw_v = pos.sub(self.pos).scale(1.0 / dt.max(1e-3));
            // clamp implausible velocity spikes
            let sp = raw_v.len();
            let v = if sp > 4000.0 {
                raw_v.scale(4000.0 / sp)
            } else {
                raw_v
            };
            self.vel = self.vel.scale(0.5).add(v.scale(0.5));
        }
        self.pos = pos;
        self.pos_t = t;
        if score < self.min_matched_score {
            self.min_matched_score = score;
        }
        let si = Self::scale_index(scale);
        self.scale_hits[si] += 1;
    }

    fn note_rejected(&mut self, score: f32) {
        if score > self.max_rejected_score {
            self.max_rejected_score = score;
        }
    }

    pub fn step(&mut self, frame: &FramePyramid, t: f64) -> StepOutput {
        let dt = match self.last_t {
            Some(lt) => ((t - lt).max(0.0)).min(0.25),
            None => 1.0 / 60.0,
        };
        self.last_t = Some(t);

        if self.low_texture_template {
            // Fail-safe: a flat template cannot be tracked reliably.
            self.phase = Phase::Hidden;
            self.alpha = 0.0;
            return self.emit(false, 0.0, 0.0, 1.0, "none");
        }

        match self.phase {
            Phase::Tracking | Phase::PendingFade => {
                let age = (t - self.pos_t).clamp(0.0, 0.5);
                let pred = self.pos.add(self.vel.scale(age));
                let wf = frame.w as f64;
                let hf = frame.h as f64;
                if pred.x < 0.0 || pred.x > wf || pred.y < 0.0 || pred.y > hf {
                    self.phase = Phase::OutOfView;
                    self.alpha = 0.0;
                    self.fade_start = None;
                    self.fail_since = None;
                    self.success_since = None;
                    self.frames_out_of_view += 1;
                    return self.emit(false, 0.0, 0.0, 1.0, "none");
                }
                let speed = self.vel.len();
                let extra_age = (age - dt).max(0.0);
                let half = (self.cfg.roi_base_px
                    + self.cfg.roi_speed_gain * speed * dt
                    + speed * extra_age)
                    .clamp(self.cfg.roi_base_px, self.cfg.roi_max_px);
                let located = self.roi_locate(frame, pred, half);
                if let Some(loc) = located {
                    if loc.score >= self.cfg.match_thresh {
                        self.note_matched(loc.center, loc.score, loc.scale, dt, true, t);
                        self.fail_since = None;
                        self.fade_start = None;
                        self.success_since = None;
                        self.phase = Phase::Tracking;
                        self.alpha = 1.0;
                        self.frames_matched += 1;
                        return self.emit(true, loc.score, loc.margin, loc.scale, "roi");
                    }
                    self.note_rejected(loc.score);
                } else {
                    self.note_rejected(-2.0);
                }
                // Failure path.
                self.frames_failed += 1;
                let first_fail = *self.fail_since.get_or_insert(t);
                if (t - first_fail) * 1000.0 >= self.cfg.fade_fail_ms - 1e-9 {
                    if self.phase != Phase::Hidden {
                        self.phase = Phase::Hidden;
                        self.fade_start = Some(t);
                        self.success_since = None;
                    }
                    if let Some(fs) = self.fade_start {
                        let a = 1.0 - (t - fs) * 1000.0 / self.cfg.fade_ms;
                        self.alpha = a.clamp(0.0, 1.0) as f32;
                    }
                } else {
                    self.phase = Phase::PendingFade;
                    self.alpha = 1.0;
                }
                let last_score = located.map(|l| l.score).unwrap_or(0.0);
                let last_margin = located.map(|l| l.margin).unwrap_or(0.0);
                let last_scale = located.map(|l| l.scale).unwrap_or(1.0);
                self.emit(false, last_score, last_margin, last_scale, "roi")
            }
            Phase::Hidden | Phase::OutOfView => {
                if let Some(fs) = self.fade_start {
                    let a = 1.0 - (t - fs) * 1000.0 / self.cfg.fade_ms;
                    self.alpha = a.clamp(0.0, 1.0) as f32;
                    if self.alpha <= 0.0 {
                        self.fade_start = None;
                    }
                }
                self.frames_full_search += 1;
                let m = self.full_locate(frame);
                if let Some(m) = m {
                    if m.score >= self.cfg.acquire_thresh && m.margin >= self.cfg.acquire_min_margin
                    {
                        self.pos = m.center;
                        self.pos_t = t;
                        self.vel = Vec2::new(0.0, 0.0);
                        self.success_since = Some(t);
                        self.phase = Phase::Recovering;
                        // OCR @1017：重捕获成功进入 Recovering 时淡入淡出态必须复位——
                        // 取 alpha=0（非 1）：Recovering 的 300ms streak 期间不得可见
                        // （emit 判据 alpha≥0.5），streak 完成转 Tracking 处才拉满；
                        // 同时清 fade_start，防上一轮淡出中途的旧 alpha/计时泄漏。
                        self.alpha = 0.0;
                        self.fade_start = None;
                        self.frames_matched += 1;
                        if m.score < self.min_matched_score {
                            self.min_matched_score = m.score;
                        }
                        return self.emit(true, m.score, m.margin, m.scale, "full");
                    }
                    self.note_rejected(m.score);
                    return self.emit(false, m.score, m.margin, m.scale, "full");
                }
                self.success_since = None;
                self.emit(false, 0.0, 0.0, 1.0, "full")
            }
            Phase::Recovering => {
                let age = (t - self.pos_t).clamp(0.0, 0.5);
                let pred = self.pos.add(self.vel.scale(age));
                let speed = self.vel.len();
                let extra_age = (age - dt).max(0.0);
                let half = (self.cfg.roi_base_px
                    + self.cfg.roi_speed_gain * speed * dt
                    + speed * extra_age)
                    .clamp(self.cfg.roi_base_px, self.cfg.roi_max_px);
                let located = self.roi_locate(frame, pred, half);
                let mut accepted: Option<Located> = None;
                if let Some(loc) = located {
                    if loc.score >= self.cfg.acquire_thresh {
                        accepted = Some(loc);
                    } else {
                        self.note_rejected(loc.score);
                    }
                }
                if let Some(loc) = accepted {
                    self.note_matched(loc.center, loc.score, loc.scale, dt, true, t);
                    self.frames_matched += 1;
                    let started = *self.success_since.get_or_insert(t);
                    if (t - started) * 1000.0 >= self.cfg.recover_ms - 1e-9 {
                        self.phase = Phase::Tracking;
                        self.alpha = 1.0;
                        self.fade_start = None;
                        self.fail_since = None;
                        self.success_since = None;
                        return self.emit(true, loc.score, loc.margin, loc.scale, "roi");
                    }
                    self.emit(true, loc.score, loc.margin, loc.scale, "roi")
                } else {
                    // Lost again before streak completed.
                    self.success_since = None;
                    self.phase = Phase::Hidden;
                    self.alpha = 0.0;
                    self.fade_start = None;
                    self.frames_failed += 1;
                    let (s, mg, sc) = located
                        .map(|l| (l.score, l.margin, l.scale))
                        .unwrap_or((0.0, 0.0, 1.0));
                    self.emit(false, s, mg, sc, "roi")
                }
            }
        }
    }
}

// ---------------- Tests: synthetic world harness (ported from spike) ----------------

#[cfg(test)]
mod tests {
    use super::*;

    // ---- 合成世界（移植自 spike 1146–1451 行，去掉打印与 WGC 段） ----

    struct Rng(u64);

    impl Rng {
        fn new(seed: u64) -> Self {
            Rng(seed ^ 0x9E37_79B9_7F4A_7C15)
        }
        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn range(&mut self, lo: i32, hi: i32) -> i32 {
            if hi <= lo {
                return lo;
            }
            lo + (self.next_u64() % (hi - lo) as u64) as i32
        }
    }

    struct World {
        w: usize,
        h: usize,
        luma: Vec<u8>,
    }

    impl World {
        fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, v: u8) {
            let x0 = x.max(0) as usize;
            let y0 = y.max(0) as usize;
            let x1 = (x + w).min(self.w as i32).max(0) as usize;
            let y1 = (y + h).min(self.h as i32).max(0) as usize;
            if x0 >= x1 || y0 >= y1 {
                return;
            }
            for yy in y0..y1 {
                let row = &mut self.luma[yy * self.w + x0..yy * self.w + x1];
                row.fill(v);
            }
        }
    }

    fn gen_glyph_row(rng: &mut Rng, x0: i32, x1: i32, h: i32) -> Vec<(i32, i32, i32, i32)> {
        // Returns (dx, dy, w, h) glyph-like blocks relative to the row's x0 / top.
        let mut rects = Vec::new();
        let mut x = x0;
        while x < x1 {
            let glyphs = rng.range(2, 8);
            for _ in 0..glyphs {
                let gw = rng.range(5, 10);
                if x + gw > x1 {
                    break;
                }
                match rng.range(0, 4) {
                    0 => rects.push((x - x0, 0, gw, h)),
                    1 => {
                        let top_h = (h * 2 / 3).max(4);
                        rects.push((x - x0, 0, gw, top_h));
                        rects.push((x - x0, top_h + 2, gw, (h - top_h - 2).max(2)));
                    }
                    2 => {
                        rects.push((x - x0, 0, (gw / 2).max(2), h));
                        rects.push((x - x0, 0, gw, (h / 2).max(3)));
                    }
                    _ => {
                        rects.push((x - x0, 2, gw, h - 2));
                        rects.push((x - x0, 0, gw.min(4), 2));
                    }
                }
                x += gw + rng.range(2, 4);
            }
            x += rng.range(6, 11);
        }
        rects
    }

    fn draw_glyph_row(
        world: &mut World,
        rects: &[(i32, i32, i32, i32)],
        x0: i32,
        y_top: i32,
        luma: u8,
    ) {
        for &(dx, dy, w, h) in rects {
            world.fill(x0 + dx, y_top + dy, w, h, luma);
        }
    }

    fn build_world(seed: u64, variant: u8) -> World {
        const W: usize = 2600;
        const H: usize = 1800;
        let base = if variant == 0 { 236u8 } else { 229u8 };
        let mut world = World {
            w: W,
            h: H,
            luma: vec![base; W * H],
        };
        let mut rng = Rng::new(seed);

        // Title bar.
        world.fill(0, 0, W as i32, 56, if variant == 0 { 205 } else { 198 });
        let mut x = if variant == 0 { 290 } else { 120 };
        world.fill(x, 18, rng.range(90, 180), 20, 40);
        x += 200;
        while x < 900 {
            let ww = rng.range(30, 110);
            world.fill(x, 22, ww, 12, 70);
            x += ww + 14;
        }

        // Sidebar.
        if variant == 0 {
            world.fill(0, 56, 260, (H - 56) as i32, 218);
            for k in 0..22 {
                let y = 76 + k * 52;
                if k == 4 {
                    world.fill(8, y, 244, 44, 198);
                }
                world.fill(20, y, 28, 28, if k % 3 == 0 { 88 } else { 118 });
                world.fill(62, y + 6, rng.range(110, 190), 9, 58);
                world.fill(62, y + 22, rng.range(70, 150), 8, 96);
            }
        } else {
            world.fill(W as i32 - 260, 56, 260, (H - 56) as i32, 212);
            for k in 0..22 {
                let y = 76 + k * 52;
                world.fill(W as i32 - 240, y, 28, 28, 100);
                world.fill(W as i32 - 200, y + 6, rng.range(110, 190), 9, 52);
                world.fill(W as i32 - 200, y + 22, rng.range(70, 150), 8, 90);
            }
        }

        // Main text rows.
        let text_x0 = if variant == 0 { 300 } else { 80 };
        let text_x1 = if variant == 0 { 1440 } else { 2200 };
        for i in 0..32 {
            let y_top = 90 + i * 30;
            if i % 8 == 7 {
                continue;
            }
            let bold = i == 0 || i == 9 || i == 11;
            let h = if bold { 14 } else { 12 };
            let luma = if bold { 34 } else { rng.range(46, 76) as u8 };
            let end = text_x1 - rng.range(0, 120) * (i % 3) as i32;
            let rects = gen_glyph_row(&mut rng, text_x0, end, h);
            draw_glyph_row(&mut world, &rects, text_x0, y_top, luma);
        }

        // Right-side similar-rows region (identical rows every 30 px).
        if variant == 0 {
            world.fill(1500, 300, 920, 500, 238);
            // One identical glyph row pattern replicated 16 times (period 30 px).
            let mut row_rng = Rng::new(seed ^ 0x5151_1E55);
            let row_rects = gen_glyph_row(&mut row_rng, 1520, 2390, 11);
            for k in 0..16 {
                let y_top = 320 + k * 30;
                draw_glyph_row(&mut world, &row_rects, 1520, y_top, 52);
            }

            // Low-contrast text region (pale text on light background).
            world.fill(1500, 880, 920, 540, 236);
            for k in 0..14 {
                let y_top = 900 + k * 32;
                let rects = gen_glyph_row(&mut rng, 1520, 2380, 10);
                draw_glyph_row(&mut world, &rects, 1520, y_top, 227);
            }
            world.fill(1500, 880, 920, 2, 228);
            world.fill(1500, 1418, 920, 2, 228);
        } else {
            // Variant B: large blocks + different text so page B is unrelated.
            for k in 0..6 {
                let bx = 80 + k * 380;
                world.fill(bx, 1100, 340, 520, 150 + (k as u8) * 12);
                for j in 0..8 {
                    world.fill(bx + 20, 1130 + j * 58, rng.range(120, 300), 22, 60);
                }
            }
        }

        // Bottom graphic panels on page A for texture richness.
        if variant == 0 {
            for p in 0..3 {
                let px = 300 + p * 390;
                let py = 1100;
                world.fill(px, py, 360, 460, 224);
                world.fill(px, py, 360, 2, 150);
                world.fill(px, py + 458, 360, 2, 150);
                world.fill(px, py, 2, 460, 150);
                world.fill(px + 358, py, 2, 460, 150);
                for j in 0..12 {
                    let yy = py + 30 + j * 34;
                    world.fill(px + 20, yy, rng.range(60, 300), 12, 80);
                }
            }
        }
        world
    }

    #[derive(Clone, Copy, Debug)]
    enum CamMap {
        Translate { scroll: Vec2 },
        Zoom { center: Vec2, scale: f64 },
    }

    const VIEW_W: usize = 1280;
    const VIEW_H: usize = 720;
    const VIEW_CX: f64 = (VIEW_W as f64 - 1.0) * 0.5;
    const VIEW_CY: f64 = (VIEW_H as f64 - 1.0) * 0.5;

    impl CamMap {
        fn world_at(&self, sx: f64, sy: f64) -> Vec2 {
            match *self {
                CamMap::Translate { scroll } => Vec2::new(scroll.x + sx, scroll.y + sy),
                CamMap::Zoom { center, scale } => Vec2::new(
                    center.x + (sx - VIEW_CX) / scale,
                    center.y + (sy - VIEW_CY) / scale,
                ),
            }
        }
        fn screen_of(&self, world: Vec2) -> Vec2 {
            match *self {
                CamMap::Translate { scroll } => Vec2::new(world.x - scroll.x, world.y - scroll.y),
                CamMap::Zoom { center, scale } => Vec2::new(
                    VIEW_CX + (world.x - center.x) * scale,
                    VIEW_CY + (world.y - center.y) * scale,
                ),
            }
        }
    }

    fn render_world_frame(world: &World, cam: CamMap, out: &mut Vec<u8>) {
        out.resize(VIEW_W * VIEW_H, 0);
        match cam {
            CamMap::Translate { scroll } => {
                let ww = world.w as i32;
                let wh = world.h as i32;
                for y in 0..VIEW_H {
                    let wy = scroll.y + y as f64;
                    let y0 = wy.floor() as i32;
                    let fy = (wy - y0 as f64) as f32;
                    let y1 = (y0 + 1).clamp(0, wh - 1);
                    let y0c = y0.clamp(0, wh - 1);
                    let row_out = &mut out[y * VIEW_W..(y + 1) * VIEW_W];
                    let row0 =
                        &world.luma[(y0c as usize) * world.w..(y0c as usize) * world.w + world.w];
                    let row1 =
                        &world.luma[(y1 as usize) * world.w..(y1 as usize) * world.w + world.w];
                    for x in 0..VIEW_W {
                        let wx = scroll.x + x as f64;
                        let x0 = wx.floor() as i32;
                        let fx = (wx - x0 as f64) as f32;
                        let x1 = (x0 + 1).clamp(0, ww - 1);
                        let x0c = x0.clamp(0, ww - 1);
                        let a = row0[x0c as usize] as f32;
                        let b = row0[x1 as usize] as f32;
                        let c = row1[x0c as usize] as f32;
                        let d = row1[x1 as usize] as f32;
                        let v = (a + (b - a) * fx) + ((c + (d - c) * fx) - (a + (b - a) * fx)) * fy;
                        row_out[x] = v.round().clamp(0.0, 255.0) as u8;
                    }
                }
            }
            CamMap::Zoom { .. } => {
                for y in 0..VIEW_H {
                    let row_out = &mut out[y * VIEW_W..(y + 1) * VIEW_W];
                    for x in 0..VIEW_W {
                        let wp = cam.world_at(x as f64, y as f64);
                        let v = sample_world_bilinear(world, wp.x, wp.y);
                        row_out[x] = v.round().clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }
    }

    fn sample_world_bilinear(world: &World, x: f64, y: f64) -> f32 {
        let x = x.clamp(0.0, (world.w - 1) as f64);
        let y = y.clamp(0.0, (world.h - 1) as f64);
        let x0 = x.floor() as usize;
        let y0 = y.floor() as usize;
        let x1 = (x0 + 1).min(world.w - 1);
        let y1 = (y0 + 1).min(world.h - 1);
        let fx = (x - x0 as f64) as f32;
        let fy = (y - y0 as f64) as f32;
        let a = world.luma[y0 * world.w + x0] as f32;
        let b = world.luma[y0 * world.w + x1] as f32;
        let c = world.luma[y1 * world.w + x0] as f32;
        let d = world.luma[y1 * world.w + x1] as f32;
        (a + (b - a) * fx) + ((c + (d - c) * fx) - (a + (b - a) * fx)) * fy
    }

    fn draw_overlay_rect(buf: &mut [u8], x: i32, y: i32, w: i32, h: i32, base: u8, stripe: u8) {
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(VIEW_W as i32);
        let y1 = (y + h).min(VIEW_H as i32);
        for yy in y0..y1 {
            for xx in x0..x1 {
                let r = ((xx - x) / 10 + (yy - y) / 10) % 2;
                buf[(yy as usize) * VIEW_W + xx as usize] = if r == 0 { base } else { stripe };
            }
        }
    }

    #[derive(Clone, Copy, Debug)]
    struct OverlaySpec {
        occluder: Option<(f64, f64, f64, f64)>, // x,y,w,h in screen px (fractional ok)
        banner: Option<f64>,                    // x position of moving banner
    }

    struct SceneQuery {
        world: usize,
        cam: CamMap,
        anchor_present: bool,
        overlay: OverlaySpec,
    }

    #[derive(Clone, Debug)]
    struct FrameRecord {
        t: f64,
        phase: Phase,
        alpha: f32,
        visible: bool,
        matched: bool,
        pos: Vec2,
        score: f32,
        search: &'static str,
        gt: Option<Vec2>,
        clean: bool,
    }

    fn coverage_fraction(rect: (f64, f64, f64, f64), gt: Vec2) -> f64 {
        let (rx, ry, rw, rh) = rect;
        let tx0 = gt.x - 48.0;
        let tx1 = gt.x + 48.0;
        let ty0 = gt.y - 48.0;
        let ty1 = gt.y + 48.0;
        let ix0 = tx0.max(rx);
        let ix1 = tx1.min(rx + rw);
        let iy0 = ty0.max(ry);
        let iy1 = ty1.min(ry + rh);
        let iw = (ix1 - ix0).max(0.0);
        let ih = (iy1 - iy0).max(0.0);
        (iw * ih) / (96.0 * 96.0)
    }

    struct ScenarioResult {
        records: Vec<FrameRecord>,
        frames_full_search: u64,
        frames_out_of_view: u64,
    }

    /// spike run_scenario 去掉计时与打印后的等价移植（sim 时钟 60Hz）。
    fn run_scenario(
        cfg: &TrackerConfig,
        worlds: &[&World],
        anchor_world: Vec2,
        duration: f64,
        query: &dyn Fn(f64) -> SceneQuery,
    ) -> ScenarioResult {
        let rate = 60.0;
        let dt = 1.0 / rate;
        let n = (duration * rate).ceil() as usize;
        let mut luma = Vec::new();

        let q0 = query(0.0);
        render_world_frame(worlds[q0.world], q0.cam, &mut luma);
        let pyr0 = FramePyramid::from_luma(&luma, VIEW_W, VIEW_H).unwrap();
        let init_screen = q0.cam.screen_of(anchor_world);
        let mut tracker = Tracker::new(&pyr0, init_screen, cfg.clone());
        let template_center_world = q0.cam.world_at(tracker.pos.x, tracker.pos.y);

        let mut records = Vec::with_capacity(n);
        for k in 0..n {
            let t = k as f64 * dt;
            let q = query(t);
            render_world_frame(worlds[q.world], q.cam, &mut luma);
            if let Some((x, y, w, h)) = q.overlay.occluder {
                draw_overlay_rect(
                    &mut luma,
                    x.round() as i32,
                    y.round() as i32,
                    w as i32,
                    h as i32,
                    62,
                    78,
                );
            }
            if let Some(bx) = q.overlay.banner {
                draw_overlay_rect(&mut luma, bx.round() as i32, 636, 220, 54, 44, 120);
            }
            let pyr = FramePyramid::from_luma(&luma, VIEW_W, VIEW_H).unwrap();
            let out = tracker.step(&pyr, t);

            let gt = if q.anchor_present {
                Some(q.cam.screen_of(template_center_world))
            } else {
                None
            };
            let clean = match gt {
                Some(g) => {
                    let occ = q
                        .overlay
                        .occluder
                        .map(|r| coverage_fraction(r, g))
                        .unwrap_or(0.0);
                    let fully_inside = g.x >= 56.0
                        && g.x <= VIEW_W as f64 - 56.0
                        && g.y >= 56.0
                        && g.y <= VIEW_H as f64 - 56.0;
                    fully_inside && occ < 0.02
                }
                None => false,
            };
            records.push(FrameRecord {
                t,
                phase: out.phase,
                alpha: out.alpha,
                visible: out.visible,
                matched: out.matched,
                pos: out.pos,
                score: out.score,
                search: out.search,
                gt,
                clean,
            });
        }
        ScenarioResult {
            records,
            frames_full_search: tracker.frames_full_search,
            frames_out_of_view: tracker.frames_out_of_view,
        }
    }

    #[derive(Clone, Debug, Default)]
    struct Accuracy {
        count: usize,
        mean: f64,
        p95: f64,
        max: f64,
        pass24_pct: f64,
    }

    impl Accuracy {
        fn from_errors(errs: &[f64]) -> Self {
            if errs.is_empty() {
                return Self::default();
            }
            let mut v = errs.to_vec();
            v.sort_by(|a, b| a.total_cmp(b));
            let n = v.len();
            let mean = v.iter().sum::<f64>() / n as f64;
            let p95 = v[(((n as f64) - 1.0) * 0.95).round() as usize];
            let pass = v.iter().filter(|&&e| e <= 24.0).count() as f64 / n as f64 * 100.0;
            Self {
                count: n,
                mean,
                p95,
                max: v[n - 1],
                pass24_pct: pass,
            }
        }
    }

    /// spike check_accuracy 的容差（RESULTS 9.3 精度门槛）：
    /// mean ≤ 6px、p95 ≤ 16px、≤24px 达标率 ≥ 98%。
    fn clean_matched_accuracy(recs: &[FrameRecord]) -> Accuracy {
        let mut errs = Vec::new();
        for r in recs {
            if r.clean && r.visible && r.matched {
                if let Some(g) = r.gt {
                    errs.push(r.pos.sub(g).len());
                }
            }
        }
        Accuracy::from_errors(&errs)
    }

    fn spike_tolerance_ok(acc: &Accuracy) -> bool {
        acc.count > 0 && acc.mean <= 6.0 && acc.p95 <= 16.0 && acc.pass24_pct >= 98.0
    }

    // spike 种子：world A = 0xC0FFEE0012345678 variant 0，world B = 0x0BAD5EED9ABCDEF0 variant 1。
    const SEED_A: u64 = 0xC0FF_EE00_1234_5678;
    const SEED_B: u64 = 0x0BAD_5EED_9ABC_DEF0;
    // spike anchor_main（RESULTS 9.3 场景锚点，世界坐标）。
    const ANCHOR: Vec2 = Vec2 { x: 700.0, y: 480.0 };

    // build_world 在 debug 下开销较大，跨测试用 OnceLock 共享一份。
    fn world_a() -> &'static World {
        static W: std::sync::OnceLock<World> = std::sync::OnceLock::new();
        W.get_or_init(|| build_world(SEED_A, 0))
    }
    fn world_b() -> &'static World {
        static W: std::sync::OnceLock<World> = std::sync::OnceLock::new();
        W.get_or_init(|| build_world(SEED_B, 1))
    }

    fn scroll_query(scroll: Vec2) -> SceneQuery {
        SceneQuery {
            world: 0,
            cam: CamMap::Translate { scroll },
            anchor_present: true,
            overlay: OverlaySpec {
                occluder: None,
                banner: None,
            },
        }
    }

    // ---- a) 合成平移场景：稳定 matched，位置误差在 spike 容差内 ----
    // 复现 spike `window_pan` PASS（RESULTS 9.3：mean 0.20 / p95 0.50 / ≤24px 100%、全程 TRACKING）。
    // 时长按 ~10s 测试预算压缩为对角平移段（spike 4.0s → 1.05s，debug 单帧≈100ms），
    // 容差判据与滞回门限不变。
    #[test]
    fn translate_scene_tracks_within_spike_tolerance() {
        let worlds = [world_a()];
        let s0x = ANCHOR.x - 640.0;
        let s0y = ANCHOR.y - 360.0;
        let query = move |t: f64| -> SceneQuery {
            let (sx, sy) = if t < 0.2 {
                (s0x, s0y)
            } else if t < 0.7 {
                let u = (t - 0.2) / 0.5;
                (s0x + 200.0 * u, s0y + 80.0 * u)
            } else {
                let u = (t - 0.7) / 0.35;
                (s0x + 200.0 - 100.0 * u, s0y + 80.0 + 80.0 * u)
            };
            SceneQuery {
                world: 0,
                cam: CamMap::Translate {
                    scroll: Vec2::new(sx, sy),
                },
                anchor_present: true,
                overlay: OverlaySpec {
                    occluder: None,
                    banner: None,
                },
            }
        };
        let res = run_scenario(&TrackerConfig::default(), &worlds, ANCHOR, 1.05, &query);
        let acc = clean_matched_accuracy(&res.records);
        let clean_matched = res
            .records
            .iter()
            .filter(|r| r.clean && r.visible && r.matched)
            .count();
        assert!(
            spike_tolerance_ok(&acc),
            "accuracy outside spike tolerance: {acc:?}"
        );
        // Accuracy.max 一致性：分位序必须单调（统计器自检，纯确定性 sim）。
        assert!(acc.max >= acc.p95, "accuracy stats inconsistent: {acc:?}");
        // spike window_pan 关键状态：全程 TRACKING（平移段不触发失配计时）。
        assert!(
            clean_matched >= res.records.len() - 8,
            "tracker not stably matched: {clean_matched}/{}",
            res.records.len()
        );
        assert!(
            res.records.iter().all(|r| r.phase == Phase::Tracking),
            "unexpected phase in pan scenario"
        );
        assert_eq!(res.frames_full_search, 0);
        // 平移场景不应产生出界帧（ScenarioResult 计数器贯通断言）。
        assert_eq!(res.frames_out_of_view, 0);
    }

    /// CamMap::Zoom 数学守护：screen_of ∘ world_at = id（M2 缩放验收 sim 的前置）。
    #[test]
    fn cam_map_zoom_roundtrip_and_view_center() {
        let cam = CamMap::Zoom {
            center: Vec2::new(500.0, 400.0),
            scale: 1.6,
        };
        let w = Vec2::new(620.0, 350.0);
        let s = cam.screen_of(w);
        let back = cam.world_at(s.x, s.y);
        assert!((back.x - w.x).abs() < 1e-9 && (back.y - w.y).abs() < 1e-9);
        // 视口中心 ⇄ 相机中心（Zoom 语义）。
        let c = cam.screen_of(Vec2::new(500.0, 400.0));
        assert!((c.x - VIEW_CX).abs() < 1e-9 && (c.y - VIEW_CY).abs() < 1e-9);
    }

    // ---- b) 失配 → PendingFade → Hidden（300ms）→ 淡出 → 全画面重捕找回 ----
    // 复现 spike `tab_switch_return` PASS（RESULTS 9.3：fade_trigger=300ms、
    // hidden(1.80s)→可见关闭(1.88s)≈80ms——alpha 在 150ms 淡出中点越过 0.5 的可见判据、
    // B 页后期误可见 0、返回首匹配 0ms 且 search=full、recover=300ms）。
    // 脚本时间轴按 ~10s 测试预算压缩（切页 0.1s / 返回 0.583s，spike 为 1.5s / 3.2s），
    // 滞回门限（300ms fade / 150ms fade / 300ms recover）与 spike 判据逐字一致。
    #[test]
    fn mismatch_enters_hidden_and_full_rescan_recovers() {
        let worlds = [world_a(), world_b()];
        let scroll = Vec2::new(ANCHOR.x - 640.0, ANCHOR.y - 360.0);
        let query = move |t: f64| -> SceneQuery {
            if t < 0.1 {
                scroll_query(scroll)
            } else if t < 0.583 {
                SceneQuery {
                    world: 1,
                    cam: CamMap::Translate {
                        scroll: Vec2::new(300.0, 420.0),
                    },
                    anchor_present: false,
                    overlay: OverlaySpec {
                        occluder: None,
                        banner: None,
                    },
                }
            } else {
                scroll_query(scroll)
            }
        };
        let cfg = TrackerConfig::default();
        let res = run_scenario(&cfg, &worlds, ANCHOR, 0.983, &query);
        let recs = &res.records;

        let fail_t = recs.iter().find(|r| r.t >= 0.1 && !r.matched).map(|r| r.t);
        let hidden_t = recs
            .iter()
            .find(|r| r.t >= 0.1 && matches!(r.phase, Phase::Hidden | Phase::OutOfView))
            .map(|r| r.t);
        let (fail_t, hidden_t) = (
            fail_t.expect("first mismatch frame after page switch"),
            hidden_t.expect("Hidden phase entered after mismatch"),
        );
        // 失配计时行为（spike TIMING 判据）：fail→Hidden 恰好 fade_fail_ms=300ms（±1 帧）。
        let fade_delay = (hidden_t - fail_t) * 1000.0;
        assert!(
            (fade_delay - cfg.fade_fail_ms).abs() <= 40.0,
            "fade trigger delay {fade_delay:.1}ms not ~300ms"
        );
        // Hidden 之前是 PendingFade 且仍可见（alpha=1）。
        let pending = recs.iter().find(|r| r.phase == Phase::PendingFade).unwrap();
        assert!(pending.visible && pending.alpha >= 0.999);
        // Hidden 后越过可见判据（alpha<0.5）≈ 淡出中点 75ms：spike 实测 1.80s→1.88s ≈80ms。
        let visible_off = recs
            .iter()
            .find(|r| r.t >= hidden_t && !r.visible)
            .expect("fade-out never reaches invisible");
        let fade_to_off = (visible_off.t - hidden_t) * 1000.0;
        assert!(
            (fade_to_off - cfg.fade_ms * 0.5).abs() <= 40.0,
            "fade-out took {fade_to_off:.1}ms not ~{}ms (alpha crosses 0.5 at half fade)",
            (cfg.fade_ms * 0.5) as i64
        );
        // B 页后期不得误可见（spike visible_during_page_b_late == 0）。
        let late_b_visible = recs
            .iter()
            .filter(|r| r.t >= 0.5 && r.t < 0.583 && r.visible)
            .count();
        assert_eq!(late_b_visible, 0, "false visible during page B");
        // 重捕走全画面搜索（search="full" 计数 > 0 且找回那帧 search=full）。
        assert!(
            res.frames_full_search > 0,
            "no full-frame rescan while hidden"
        );
        let return_match = recs
            .iter()
            .find(|r| r.t >= 0.583 && r.matched)
            .expect("anchor not re-acquired after return");
        assert_eq!(return_match.search, "full");
        assert!(return_match.score >= cfg.acquire_thresh);
        let return_visible = recs
            .iter()
            .find(|r| r.t >= 0.583 && r.visible && r.matched)
            .expect("not visible again after re-acquisition");
        let recover_delay = (return_visible.t - return_match.t) * 1000.0;
        assert!(
            (recover_delay - cfg.recover_ms).abs() <= 40.0,
            "recover streak {recover_delay:.1}ms not ~300ms"
        );
        // 找回后精度回到 spike 容差。
        let acc = clean_matched_accuracy(recs);
        assert!(spike_tolerance_ok(&acc), "accuracy after recovery: {acc:?}");
    }

    // ---- b') 预测中心出界 → 立即 OutOfView → 全画面重捕找回 ----
    // 复现 spike `scroll_out_and_return` 的关键状态（hidden_after_out≈0ms、重入 RECOVERING），
    // 用 3 帧 + 速度注入做确定性的最小复现（连续滚动长场景不在 ~10s 预算内移植）。
    #[test]
    fn out_of_view_hides_immediately_and_recovers_by_full_search() {
        let scroll_a = Vec2::new(ANCHOR.x - 640.0, ANCHOR.y - 360.0);
        let scroll_b = Vec2::new(300.0, 420.0);
        let mut luma = Vec::new();
        render_world_frame(world_a(), CamMap::Translate { scroll: scroll_a }, &mut luma);
        let pyr_a = FramePyramid::from_luma(&luma, VIEW_W, VIEW_H).unwrap();
        render_world_frame(world_b(), CamMap::Translate { scroll: scroll_b }, &mut luma);
        let pyr_b = FramePyramid::from_luma(&luma, VIEW_W, VIEW_H).unwrap();

        let cfg = TrackerConfig::default();
        let mut tr = Tracker::new(
            &pyr_a,
            CamMap::Translate { scroll: scroll_a }.screen_of(ANCHOR),
            cfg.clone(),
        );
        let out0 = tr.step(&pyr_a, 0.0);
        assert!(out0.matched && out0.phase == Phase::Tracking);

        // 注入超界速度（模拟快速滚动把预测中心推出帧顶）。
        tr.vel = Vec2::new(0.0, -9000.0);
        // 0.6s 后步进步：age=(t-pos_t).clamp(0,0.5)=0.5s → pred.y=360-4500 < 0 → 当帧 OutOfView。
        let out1 = tr.step(&pyr_b, 0.6);
        assert_eq!(out1.phase, Phase::OutOfView);
        // spike 判据 hidden_after_out ≤ 80ms：出界当帧即 alpha=0。
        assert_eq!(out1.alpha, 0.0);
        assert!(!out1.visible);
        assert_eq!(out1.search, "none");
        assert_eq!(tr.frames_out_of_view, 1);

        // OutOfView 期间执行全画面重捕（页 B 上找不到锚点，不误恢复可见）。
        let out2 = tr.step(&pyr_b, 0.6 + 1.0 / 60.0);
        assert_eq!(out2.search, "full");
        assert!(!out2.matched && !out2.visible);
        assert!(tr.frames_full_search >= 1);

        // 回到页 A：全画面重捕找回 → Recovering → 300ms streak 后 Tracking。
        let out3 = tr.step(&pyr_a, 0.6 + 2.0 / 60.0);
        assert_eq!(out3.phase, Phase::Recovering);
        assert!(out3.matched);
        assert_eq!(out3.search, "full");
        let t0 = 0.6 + 2.0 / 60.0;
        let mut visible_out = None;
        for k in 1..30 {
            let out = tr.step(&pyr_a, t0 + k as f64 / 60.0);
            if out.visible {
                visible_out = Some((k, out));
                break;
            }
        }
        let (k, v) = visible_out.expect("recovery streak never completes");
        assert_eq!(v.phase, Phase::Tracking);
        // recover_ms=300ms：300/16.67 ≈ 18 帧。
        assert!((k as f64 / 60.0) * 1000.0 >= cfg.recover_ms - 1e-6);
        assert!((k as f64 / 60.0) * 1000.0 <= cfg.recover_ms + 40.0);
    }

    // ---- c) 确定性算法面回归（替代墙钟耗时断言）----

    #[test]
    fn pyramid_geometry_matches_spike_constants() {
        let luma = vec![128u8; VIEW_W * VIEW_H];
        let pyr = FramePyramid::from_luma(&luma, VIEW_W, VIEW_H).unwrap();
        assert_eq!(TMPL_SIZE, 96);
        assert_eq!(LEVEL_M, [96, 48, 24, 12]);
        assert_eq!(SCALES, [0.97, 1.0, 1.03]);
        assert_eq!(
            [
                pyr.levels[0].w,
                pyr.levels[1].w,
                pyr.levels[2].w,
                pyr.levels[3].w
            ],
            [1280, 640, 320, 160]
        );
        assert_eq!(
            [
                pyr.levels[0].h,
                pyr.levels[1].h,
                pyr.levels[2].h,
                pyr.levels[3].h
            ],
            [720, 360, 180, 90]
        );
        // 均匀帧上所有层 patch 方差为零 → 粗搜候选为空（var<1e-6 门）。
        let tmpl: Vec<TemplateSet> = SCALES
            .iter()
            .map(|&s| build_template_set(&[3.0f32; TMPL_SIZE * TMPL_SIZE], s))
            .collect();
        let cfg = TrackerConfig::default();
        let cands = search_roi_candidates(&pyr, &tmpl, Vec2::new(640.0, 360.0), 32.0, &cfg);
        assert!(cands.is_empty(), "uniform frame must yield no candidates");
        assert!(search_full(&pyr, &tmpl).is_none());
    }

    #[test]
    fn roi_grid_shape_and_candidate_caps_are_deterministic() {
        let scroll = Vec2::new(ANCHOR.x - 640.0, ANCHOR.y - 360.0);
        let mut luma = Vec::new();
        render_world_frame(world_a(), CamMap::Translate { scroll }, &mut luma);
        let pyr = FramePyramid::from_luma(&luma, VIEW_W, VIEW_H).unwrap();
        let cfg = TrackerConfig::default();
        let mut tr = Tracker::new(
            &pyr,
            CamMap::Translate { scroll }.screen_of(ANCHOR),
            cfg.clone(),
        );
        let _ = tr.step(&pyr, 0.0);

        // ROI 网格边界公式（spike 380–387 行）：静止 + half=roi_base_px=32 时
        // L2 网格 x∈[141,156]、y∈[71,86]（16×16 格）。
        let pred = Vec2::new(640.0, 360.0);
        let half = cfg.roi_base_px;
        let min_x = ((pred.x - half - TMPL_HALF) / 4.0).ceil() as i32;
        let max_x = ((pred.x + half - TMPL_HALF) / 4.0).floor() as i32;
        let min_y = ((pred.y - half - TMPL_HALF) / 4.0).ceil() as i32;
        let max_y = ((pred.y + half - TMPL_HALF) / 4.0).floor() as i32;
        assert_eq!((min_x, max_x, min_y, max_y), (141, 156, 71, 86));

        let cands = search_roi_candidates(&pyr, &tr.tmpl, pred, half, &cfg);
        // pick_distinct(…, k=4, min_dist=16.0) 上限与间距不变量。
        assert!(!cands.is_empty() && cands.len() <= 4);
        for (i, a) in cands.iter().enumerate() {
            // 粗候选中心必须落在 L2 量化格点：(c - 47.5) 是 4 的整数倍。
            assert_eq!(((a.center.x - TMPL_HALF) / 4.0).fract(), 0.0);
            assert_eq!(((a.center.y - TMPL_HALF) / 4.0).fract(), 0.0);
            for b in cands.iter().skip(i + 1) {
                assert!(a.center.sub(b.center).len() >= 16.0 - 1e-9);
            }
        }
        // 排序按 rank 单调不增。
        for w in cands.windows(2) {
            assert!(w[0].rank >= w[1].rank);
        }
    }

    #[test]
    fn pick_distinct_and_subpixel_gate_behaviors() {
        let c = |rank: f32, x: f64, y: f64| Candidate {
            rank,
            score: rank,
            center: Vec2::new(x, y),
            scale: 1.0,
            coarse_margin: 0.0,
        };
        // k=4 截断 + 16px 间距过滤 + margin 语义。
        let mut all = vec![
            c(0.9, 0.0, 0.0),
            c(0.88, 3.0, 1.0), // too close to first, must be dropped
            c(0.8, 100.0, 0.0),
            c(0.7, 0.0, 100.0),
            c(0.6, 100.0, 100.0),
            c(0.5, 200.0, 200.0), // beyond k → not taken
        ];
        let out = pick_distinct(&mut all, 4, 16.0);
        assert_eq!(out.len(), 4);
        assert_eq!(out[0].center.x, 0.0);
        assert!((out[0].coarse_margin - (0.9 - 0.8)).abs() < 1e-6);
        let mut solo = vec![c(0.42, 0.0, 0.0)];
        let out = pick_distinct(&mut solo, 4, 16.0);
        assert_eq!(out.len(), 1);
        assert!((out[0].coarse_margin - (0.42 + 2.0)).abs() < 1e-6);

        // 抛物线亚像素：f(x) = -2x² + 0.6x（顶点 +0.15）→ dx = +0.15。
        let f = |x: f64| (-2.0 * x * x + 0.6 * x) as f32;
        let mut grid = [0.0f32; 9];
        for (i, xv) in [-1.0f64, 0.0, 1.0].iter().enumerate() {
            grid[3 + i] = f(*xv);
        }
        let (dx, dy) = level0_subpixel(&grid, 1, 1);
        assert!((dx - 0.15).abs() < 1e-5);
        assert_eq!(dy, 0.0);
        // 边界格（bx=0/2）不做水平拟合。
        let (dx0, _) = level0_subpixel(&grid, 0, 1);
        assert_eq!(dx0, 0.0);
        // 夹取：极端非对称 → |dx| ≤ 0.5。
        let mut extreme = [0.0f32; 9];
        extreme[3] = -100.0;
        extreme[4] = 0.0;
        extreme[5] = -0.1;
        let (dxe, _) = level0_subpixel(&extreme, 1, 1);
        assert!(dxe.abs() <= 0.5 + 1e-9);
    }

    #[test]
    fn low_texture_anchor_fails_safe_hidden() {
        let luma = vec![200u8; VIEW_W * VIEW_H];
        let pyr = FramePyramid::from_luma(&luma, VIEW_W, VIEW_H).unwrap();
        let cfg = TrackerConfig::default();
        let mut tr = Tracker::new(&pyr, Vec2::new(640.0, 360.0), cfg);
        assert!(tr.low_texture_template);
        assert_eq!(tr.phase, Phase::Hidden);
        let out = tr.step(&pyr, 0.0);
        assert!(!out.matched);
        assert_eq!(out.phase, Phase::Hidden);
        assert_eq!(out.alpha, 0.0);
        assert_eq!(out.search, "none");
        assert_eq!(tr.frames_full_search, 0);
    }

    // ---- from_bgra 桥单测 ----

    #[test]
    fn from_bgra_rec601_integer_weights() {
        // 单像素红/绿/蓝：spike 权重 (b*29 + g*150 + r*77) >> 8。
        let cases: [([u8; 4], u8); 4] = [
            ([0, 0, 255, 255], 76),  // red   -> 255*77>>8
            ([0, 255, 0, 255], 149), // green -> 255*150>>8
            ([255, 0, 0, 255], 28),  // blue  -> 255*29>>8
            (
                [40, 80, 200, 255],
                ((40u32 * 29 + 80 * 150 + 200 * 77) >> 8) as u8,
            ),
        ];
        for (i, (px, want)) in cases.iter().enumerate() {
            let buf = [px[0], px[1], px[2], px[3]];
            let pyr = FramePyramid::from_bgra(&buf, 1, 1, 4).unwrap();
            assert_eq!(pyr.levels[0].luma[0], *want as f32, "case {i}: {px:?}");
        }
    }

    #[test]
    fn from_bgra_gray_identity_and_stride() {
        // 纯灰（b=g=r=v）恒等还原：29+150+77 = 256 → (v*256)>>8 == v。
        // 于是 from_bgra(灰度转 BGRA) 与 from_luma 逐层等价（含带行跨距的缓冲）。
        let w = 40;
        let h = 24;
        let stride = w * 4 + 16; // 带 padding 的行跨距
        let mut gray = vec![0u8; w * h];
        for (i, v) in gray.iter_mut().enumerate() {
            *v = (i * 7 + i / w * 3) as u8;
        }
        let mut bgra = vec![0u8; stride * h];
        for y in 0..h {
            for x in 0..w {
                let v = gray[y * w + x];
                let o = y * stride + x * 4;
                bgra[o] = v;
                bgra[o + 1] = v;
                bgra[o + 2] = v;
                bgra[o + 3] = 255;
            }
        }
        let a = FramePyramid::from_bgra(&bgra, w, h, stride).unwrap();
        let b = FramePyramid::from_luma(&gray, w, h).unwrap();
        for l in 0..N_LEVELS {
            assert_eq!(a.levels[l].luma, b.levels[l].luma, "level {l} mismatch");
        }
    }

    #[test]
    fn from_bgra_rejects_bad_input() {
        assert_eq!(
            FramePyramid::from_bgra(&[], 0, 1, 4).unwrap_err(),
            TrackError::ZeroDimensions
        );
        // 行跨距小于 w*4。
        assert_eq!(
            FramePyramid::from_bgra(&[0u8; 64], 4, 4, 8).unwrap_err(),
            TrackError::BufferTooSmall
        );
        // 缓冲短于最后一行。
        assert_eq!(
            FramePyramid::from_bgra(&[0u8; 12], 2, 3, 8).unwrap_err(),
            TrackError::BufferTooSmall
        );
        assert_eq!(
            FramePyramid::from_luma(&[0u8; 3], 2, 2,).unwrap_err(),
            TrackError::BufferTooSmall
        );
        assert_eq!(
            FramePyramid::from_luma(&[0u8; 4], 0, 2).unwrap_err(),
            TrackError::ZeroDimensions
        );
    }

    // ---- 性能门（口径与判据史见下，勿静默改动）----
    // CI 不做墙钟断言；本测试默认跳过，手动验证时在 release 下运行：
    //   cargo test --release --manifest-path native/Cargo.toml -p gs-win --lib track -- --ignored
    // 判据：window_pan 平移场景 Tracker::step 平均耗时 ≤ 400µs/帧（不含金字塔构建，与 spike 口径一致）。
    // 环境锚定（2026-12-29 归因闭环，WP2 对照实验）：同码重编译 spike 原二进制今日实测
    // 465–499µs，移植版 443–460µs——400µs 锚的是 2026-12-23 spike 测量环境（当时 359µs，见
    // spikes/stage0/RESULTS.md §9.3；今日机器为平衡电源计划，漂移量级吻合未逐一证实）。
    // 绝对值红 ≠ 内核回退；复判
    // 流程 = 空闲态对照重测 spike 原码。历史口径本不自洽（spike p95=522µs 亦记 PASS，
    // 现行断言取 avg）；M2 perf 基线拟改机内标定归一化门（machine_factor）。
    #[test]
    #[ignore = "release-only perf gate; run: cargo test --release -p gs-win --lib track -- --ignored"]
    fn perf_gate_step_budget_release_only() {
        let s0x = ANCHOR.x - 640.0;
        let s0y = ANCHOR.y - 360.0;
        let query = move |t: f64| -> SceneQuery {
            let u = t / 2.0;
            SceneQuery {
                world: 0,
                cam: CamMap::Translate {
                    scroll: Vec2::new(s0x + 200.0 * u, s0y + 80.0 * u),
                },
                anchor_present: true,
                overlay: OverlaySpec {
                    occluder: None,
                    banner: None,
                },
            }
        };
        let rate = 60.0;
        // 240 帧与 spike window_pan 同口径（90 帧实测均值反而更高，warmup 摊销假设已排除）。
        let n = 240usize;
        let mut luma = Vec::new();
        let mut total = std::time::Duration::ZERO;
        let mut tracker: Option<Tracker> = None;
        for k in 0..n {
            let t = k as f64 / rate;
            let q = query(t);
            render_world_frame(world_a(), q.cam, &mut luma);
            let p = FramePyramid::from_luma(&luma, VIEW_W, VIEW_H).unwrap();
            if tracker.is_none() {
                tracker = Some(Tracker::new(
                    &p,
                    q.cam.screen_of(ANCHOR),
                    TrackerConfig::default(),
                ));
            }
            let tr = tracker.as_mut().unwrap();
            let t0 = std::time::Instant::now();
            let out = tr.step(&p, t);
            total += t0.elapsed();
            assert!(out.matched, "frame {k} not matched in perf scenario");
        }
        let avg_us = total.as_secs_f64() * 1e6 / n as f64;
        assert!(
            avg_us <= 400.0,
            "single-anchor avg step {avg_us:.1}us > 400us"
        );
    }
}
