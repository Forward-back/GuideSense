//! S-8: annotation tracking prototype (template matching core + synthetic benchmark).
//!
//! Core:
//!   - 96x96 logical-px template (stored normalized per pyramid level, 3 scales).
//!   - Motion-adaptive search ROI (grows with predicted displacement).
//!   - Coarse-to-fine matching: ZNCC at 4x (ROI) -> 2x -> 1x + parabolic subpixel.
//!   - Confidence hysteresis: >=300ms of failed matches starts a 150ms fade-out;
//!     a hidden/out-of-view anchor needs >=300ms of consecutive good matches to
//!     become visible again.
//!   - Re-acquisition runs a full-frame 8x coarse scan (L3) when hidden.
//!
//! Benchmark: deterministic seeded synthetic worlds rendered at 60 fps, plus a
//! short real WGC CreateForWindow observation (own test window).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows::core::{factory, w, Interface, Ref};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DSurface;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Texture2D, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, InvalidateRect, SetDIBitsToDevice, UpdateWindow, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::WinRT::Direct3D11::IDirect3DDxgiInterfaceAccess;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, IsWindow, KillTimer,
    LoadCursorW, PeekMessageW, PostQuitMessage, RegisterClassExW, SetTimer, ShowWindow,
    IDC_ARROW, MSG, PM_REMOVE, SW_SHOWNOACTIVATE, WM_DESTROY, WM_ERASEBKGND, WM_PAINT, WM_QUIT,
    WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::util::{create_rt_graphics, SendSync};

const TMPL_SIZE: usize = 96;
const TMPL_HALF: f64 = 47.5; // geometric center of a 96px patch in pixel-index coords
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
    fn label(self) -> &'static str {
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
    pub search: &'static str,
}

// ---------------- Frame pyramid ----------------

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
        let sum = self.isum[(y + m) * stride + x + m] - self.isum[y * stride + x + m]
            - self.isum[(y + m) * stride + x]
            + self.isum[y * stride + x];
        let sq = self.isq[(y + m) * stride + x + m] - self.isq[y * stride + x + m]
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

pub struct FramePyramid {
    pub w: usize,
    pub h: usize,
    pub levels: [Level; N_LEVELS],
}

impl FramePyramid {
    pub fn from_luma(luma: &[u8], w: usize, h: usize) -> Self {
        assert_eq!(luma.len(), w * h);
        let l0: Vec<f32> = luma.iter().map(|&v| v as f32).collect();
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
        FramePyramid {
            w,
            h,
            levels: [a.unwrap(), b.unwrap(), c.unwrap(), d.unwrap()],
        }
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
    let g0x = ((center.x - TMPL_HALF)).round() as i32;
    let g0y = ((center.y - TMPL_HALF)).round() as i32;
    let mut grid = [f32::NEG_INFINITY; 9];
    let mut best_i = 0usize;
    let mut best_s = f32::NEG_INFINITY;
    let mut found0 = false;
    for oy in -1i32..=1 {
        for ox in -1i32..=1 {
            let x = g0x + ox;
            let y = g0y + oy;
            let mut s = f32::NEG_INFINITY;
            if x >= 0
                && y >= 0
                && (x as usize + m0) <= lv0.w
                && (y as usize + m0) <= lv0.h
            {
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
    if std::env::var("GS_TRACK_DEBUG_CAND").is_ok() {
        println!("    FULL_PEAKS {:?}", peaks.iter().map(|p| (p.score, p.center.x, p.center.y, p.scale)).collect::<Vec<_>>());
    }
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
        if std::env::var("GS_TRACK_DEBUG_CAND").is_ok() {
            println!("    FULL_REFINE coarse=({:.1},{:.1}) s={:.3} -> {:?}", c.center.x, c.center.y, c.score, r.map(|x| (x.score, x.center.x, x.center.y)));
        }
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

#[derive(Clone, Copy, Debug, Default)]
pub struct Vec2 {
    pub x: f64,
    pub y: f64,
}

impl Vec2 {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
    fn add(self, o: Vec2) -> Vec2 {
        Vec2::new(self.x + o.x, self.y + o.y)
    }
    fn sub(self, o: Vec2) -> Vec2 {
        Vec2::new(self.x - o.x, self.y - o.y)
    }
    fn scale(self, k: f64) -> Vec2 {
        Vec2::new(self.x * k, self.y * k)
    }
    fn len(self) -> f64 {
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
        let tmpl: Vec<TemplateSet> = SCALES.iter().map(|&s| build_template_set(&raw, s)).collect();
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
        let dbg = std::env::var("GS_TRACK_DEBUG_CAND").is_ok();
        if dbg {
            println!(
                "    ROI_CANDS pred=({:.1},{:.1}) half={:.1} {:?}",
                pred.x, pred.y, half,
                cands.iter().map(|c| (c.rank, c.score, c.center.x, c.center.y, c.scale)).collect::<Vec<_>>()
            );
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
            if dbg {
                println!("    ROI_REFINE cand=({:.1},{:.1}) cs={:.3} -> fine=({:.1},{:.1}) score={:.3} dist={:.1} rank={:.4}", c.center.x, c.center.y, c.score, center.x, center.y, score, dist, rank);
            }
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

    fn note_matched(&mut self, pos: Vec2, score: f32, scale: f64, dt: f64, update_vel: bool, t: f64) {
        if update_vel {
            let raw_v = pos.sub(self.pos).scale(1.0 / dt.max(1e-3));
            // clamp implausible velocity spikes
            let sp = raw_v.len();
            let v = if sp > 4000.0 { raw_v.scale(4000.0 / sp) } else { raw_v };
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
                    if m.score >= self.cfg.acquire_thresh && m.margin >= self.cfg.acquire_min_margin {
                        self.pos = m.center;
                        self.pos_t = t;
                        self.vel = Vec2::new(0.0, 0.0);
                        self.success_since = Some(t);
                        self.phase = Phase::Recovering;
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

// ---------------- Synthetic world & rendering ----------------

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

pub struct World {
    pub w: usize,
    pub h: usize,
    pub luma: Vec<u8>,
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

fn draw_glyph_row(world: &mut World, rects: &[(i32, i32, i32, i32)], x0: i32, y_top: i32, luma: u8) {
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
            // World coords are integer-offset + fractional scroll -> bilinear.
            let ww = world.w as i32;
            let wh = world.h as i32;
            for y in 0..VIEW_H {
                let wy = scroll.y + y as f64;
                let y0 = wy.floor() as i32;
                let fy = (wy - y0 as f64) as f32;
                let y1 = (y0 + 1).clamp(0, wh - 1);
                let y0c = y0.clamp(0, wh - 1);
                let row_out = &mut out[y * VIEW_W..(y + 1) * VIEW_W];
                let row0 = &world.luma[(y0c as usize) * world.w..(y0c as usize) * world.w + world.w];
                let row1 = &world.luma[(y1 as usize) * world.w..(y1 as usize) * world.w + world.w];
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

fn draw_overlay_rect(
    buf: &mut [u8],
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    base: u8,
    stripe: u8,
) {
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

// ---------------- Scenario harness ----------------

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
    margin: f32,
    scale: f64,
    search: &'static str,
    track_ms: f64,
    gt: Option<Vec2>,
    clean: bool,
    occluded_frac: f64,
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

fn run_scenario(
    name: &'static str,
    cfg: &TrackerConfig,
    worlds: &[World],
    anchor_world: Vec2,
    duration: f64,
    query: &dyn Fn(f64) -> SceneQuery,
) -> Vec<FrameRecord> {
    let rate = 60.0;
    let dt = 1.0 / rate;
    let n = (duration * rate).ceil() as usize;
    let mut luma = Vec::new();

    // Frame 0 to build the template.
    let q0 = query(0.0);
    render_world_frame(&worlds[q0.world], q0.cam, &mut luma);
    let pyr0 = FramePyramid::from_luma(&luma, VIEW_W, VIEW_H);
    let init_screen = q0.cam.screen_of(anchor_world);
    let mut tracker = Tracker::new(&pyr0, init_screen, cfg.clone());
    let template_center_world = q0.cam.world_at(tracker.pos.x, tracker.pos.y);

    println!(
        "S-8 SCENARIO={name} FRAMES={n} DURATION_S={duration:.1} TEMPLATE=96x96 SCALES={SCALES:?} TEMPLATE_STD={:.2} LOW_TEXTURE={}",
        tracker.template_std, tracker.low_texture_template
    );

    let debug = std::env::var("GS_TRACK_DEBUG").is_ok();
    let mut records = Vec::with_capacity(n);
    let mut max_track_ms = 0.0f64;
    let mut track_samples = Vec::with_capacity(n);
    let mut prep_total_ms = 0.0f64;

    for k in 0..n {
        let t = k as f64 * dt;
        let q = query(t);
        let t_prep = Instant::now();
        render_world_frame(&worlds[q.world], q.cam, &mut luma);
        if let Some((x, y, w, h)) = q.overlay.occluder {
            draw_overlay_rect(&mut luma, x.round() as i32, y.round() as i32, w as i32, h as i32, 62, 78);
        }
        if let Some(bx) = q.overlay.banner {
            draw_overlay_rect(&mut luma, bx.round() as i32, 636, 220, 54, 44, 120);
        }
        let pyr = FramePyramid::from_luma(&luma, VIEW_W, VIEW_H);
        prep_total_ms += t_prep.elapsed().as_secs_f64() * 1000.0;

        let t0 = Instant::now();
        let out = tracker.step(&pyr, t);
        let ms = t0.elapsed().as_secs_f64() * 1000.0;

        let gt = if q.anchor_present {
            Some(q.cam.screen_of(template_center_world))
        } else {
            None
        };
        if debug && k < 200 {
            let err = gt.map(|g| out.pos.sub(g).len()).unwrap_or(f64::NAN);
            println!(
                "  DBG k={k} t={t:.3} gt={:?} pos=({:.2},{:.2}) err={err:.2} ph={} vis={} m={} score={:.3} scale={:.2} srch={}",
                gt.map(|g| (g.x, g.y)),
                out.pos.x, out.pos.y, out.phase.label(), out.visible, out.matched, out.score, out.scale, out.search
            );
        }
        let (clean, occ) = match gt {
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
                (fully_inside && occ < 0.02, occ)
            }
            None => (false, 0.0),
        };

        track_samples.push(ms);
        if ms > max_track_ms {
            max_track_ms = ms;
        }
        records.push(FrameRecord {
            t,
            phase: out.phase,
            alpha: out.alpha,
            visible: out.visible,
            matched: out.matched,
            pos: out.pos,
            score: out.score,
            margin: out.margin,
            scale: out.scale,
            search: out.search,
            track_ms: ms,
            gt,
            clean,
            occluded_frac: occ,
        });
    }

    // Accuracy on clean visible matched frames.
    let mut errs: Vec<f64> = Vec::new();
    let mut visible_unmatched_clean = 0u64;
    let mut matched_hidden_clean = 0u64;
    for r in &records {
        if r.clean {
            if r.visible && r.matched {
                if let Some(g) = r.gt {
                    errs.push(r.pos.sub(g).len());
                }
            } else if r.visible && !r.matched {
                visible_unmatched_clean += 1;
            }
            if !r.visible && r.matched {
                matched_hidden_clean += 1;
            }
        }
    }
    let acc = Accuracy::from_errors(&errs);
    let track_stats = stats(&track_samples);
    println!(
        "  ACCURACY frames={} mean_px={:.2} p95_px={:.2} max_px={:.2} PASS_24PX_PCT={:.2}% visible_unmatched_clean={} matched_hidden_clean={}",
        acc.count, acc.mean, acc.p95, acc.max, acc.pass24_pct, visible_unmatched_clean, matched_hidden_clean
    );
    println!(
        "  PERF track_ms avg={:.3} p95={:.3} max={:.3} | frame_prep_ms avg={:.2} | search_full_frames={} out_of_view_phase_frames={}",
        track_stats.avg, track_stats.p95, track_stats.max,
        prep_total_ms / n as f64,
        tracker.frames_full_search, tracker.frames_out_of_view
    );
    println!(
        "  CONF matched_min={:.3} rejected_max={:.3} scale_hits=[{},{},{}] matched={} failed={}",
        tracker.min_matched_score,
        if tracker.max_rejected_score.is_finite() { tracker.max_rejected_score as f64 } else { f64::NAN },
        tracker.scale_hits[0], tracker.scale_hits[1], tracker.scale_hits[2],
        tracker.frames_matched, tracker.frames_failed
    );
    // Phase transition timeline (compressed).
    let mut seq: Vec<String> = Vec::new();
    let mut last_phase: Option<Phase> = None;
    for r in &records {
        if last_phase != Some(r.phase) {
            seq.push(format!("{:.2}s:{}", r.t, r.phase.label()));
            last_phase = Some(r.phase);
        }
    }
    println!("  PHASES {}", seq.join(" -> "));

    records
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

#[derive(Clone, Copy, Debug, Default)]
struct Stats {
    avg: f64,
    p95: f64,
    max: f64,
}

fn stats(samples: &[f64]) -> Stats {
    if samples.is_empty() {
        return Stats::default();
    }
    let mut v = samples.to_vec();
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    Stats {
        avg: v.iter().sum::<f64>() / n as f64,
        p95: v[(((n as f64) - 1.0) * 0.95).round() as usize],
        max: v[n - 1],
    }
}

fn transition_times(records: &[FrameRecord], from_t: f64, to_t: f64) -> (Option<f64>, Option<f64>) {
    let mut first_fail = None;
    let mut first_hidden = None;
    let mut first_match = None;
    let mut first_visible = None;
    for r in records {
        if r.t >= from_t && r.t < to_t {
            if first_fail.is_none() && !r.matched {
                first_fail = Some(r.t);
            }
            if first_hidden.is_none() && matches!(r.phase, Phase::Hidden | Phase::OutOfView) {
                first_hidden = Some(r.t);
            }
        }
        if r.t >= to_t {
            if first_match.is_none() && r.matched {
                first_match = Some(r.t);
            }
            if first_visible.is_none() && r.visible && r.matched {
                first_visible = Some(r.t);
            }
        }
    }
    let _ = (first_fail, first_hidden);
    (first_match, first_visible)
}

fn ms(t: Option<f64>, t0: f64) -> String {
    match t {
        Some(v) => format!("{:.1}", (v - t0) * 1000.0),
        None => "n/a".to_string(),
    }
}

fn scenario_scroll_vertical(cfg: &TrackerConfig, worlds: &[World], anchor_world: Vec2) -> bool {
    let scroll0 = Vec2::new(anchor_world.x - 640.0, anchor_world.y - 360.0);
    let query = move |t: f64| -> SceneQuery {
        let sy = if t < 0.5 {
            scroll0.y
        } else if t < 2.0 {
            scroll0.y + 300.0 * (t - 0.5)
        } else if t < 2.5 {
            scroll0.y + 450.0
        } else if t < 4.0 {
            scroll0.y + 450.0 - 300.0 * (t - 2.5)
        } else {
            scroll0.y
        };
        SceneQuery {
            world: 0,
            cam: CamMap::Translate {
                scroll: Vec2::new(scroll0.x, sy),
            },
            anchor_present: true,
            overlay: OverlaySpec {
                occluder: None,
                banner: None,
            },
        }
    };
    let recs = run_scenario("scroll_out_and_return", cfg, worlds, anchor_world, 5.5, &query);
    // Ground truth out-of-view / re-entry.
    let gt_out = recs.iter().find(|r| r.t > 0.6 && r.gt.map(|g| g.y < 0.0).unwrap_or(false)).map(|r| r.t);
    let reentry = recs
        .iter()
        .find(|r| r.t > 2.5 && r.gt.map(|g| g.y >= 0.0).unwrap_or(false))
        .map(|r| r.t);
    let reacquire = recs.iter().find(|r| r.t > 2.5 && r.matched).map(|r| r.t);
    let visible_again = recs.iter().find(|r| r.t > 2.5 && r.visible && r.matched).map(|r| r.t);
    let hidden_after_out = gt_out.and_then(|to| {
        recs.iter()
            .find(|r| r.t >= to && !r.visible)
            .map(|r| r.t)
    });
    // Visible while ground truth center is far outside the frame -> false visible.
    let false_visible = recs
        .iter()
        .filter(|r| {
            r.visible
                && r.gt
                    .map(|g| g.x < -60.0 || g.x > VIEW_W as f64 + 60.0 || g.y < -60.0 || g.y > VIEW_H as f64 + 60.0)
                    .unwrap_or(false)
        })
        .count();
    let acc_ok = check_accuracy(&recs);
    let recover_delay = match (reacquire, visible_again) {
        (Some(a), Some(b)) => (b - a) * 1000.0,
        _ => f64::NAN,
    };
    let hidden_delay = match (gt_out, hidden_after_out) {
        (Some(a), Some(b)) => (b - a) * 1000.0,
        _ => f64::NAN,
    };
    let timing_ok = false_visible == 0
        && reacquire.is_some()
        && visible_again.is_some()
        && (recover_delay - 300.0).abs() <= 40.0
        && hidden_delay.is_finite()
        && hidden_delay <= 80.0;
    println!(
        "  TIMING out_of_view_t={} hidden_after_out_ms={:.1} reentry_t={} first_match_after_reentry_ms={} visible_again_ms={} recover_streak_ms={:.1} false_visible_outside={}",
        gt_out.map(|v| format!("{v:.2}")).unwrap_or_else(|| "n/a".into()),
        hidden_delay,
        reentry.map(|v| format!("{v:.2}")).unwrap_or_else(|| "n/a".into()),
        ms(reacquire, reentry.unwrap_or(0.0)),
        ms(visible_again, reentry.unwrap_or(0.0)),
        recover_delay,
        false_visible
    );
    let ok = acc_ok && timing_ok;
    println!("  RESULT={}", if ok { "PASS" } else { "FAIL" });
    ok
}

fn check_accuracy(recs: &[FrameRecord]) -> bool {
    let mut errs = Vec::new();
    for r in recs {
        if r.clean && r.visible && r.matched {
            if let Some(g) = r.gt {
                errs.push(r.pos.sub(g).len());
            }
        }
    }
    let acc = Accuracy::from_errors(&errs);
    acc.count > 0 && acc.mean <= 6.0 && acc.p95 <= 16.0 && acc.pass24_pct >= 98.0
}

fn scenario_window_pan(cfg: &TrackerConfig, worlds: &[World], anchor_world: Vec2) -> bool {
    let s0x = anchor_world.x - 640.0;
    let s0y = anchor_world.y - 360.0;
    let query = move |t: f64| -> SceneQuery {
        let (sx, sy) = if t < 0.4 {
            (s0x, s0y)
        } else if t < 1.6 {
            let u = (t - 0.4) / 1.2;
            (s0x + 200.0 * u, s0y + 80.0 * u)
        } else if t < 2.6 {
            let u = (t - 1.6) / 1.0;
            (s0x + 200.0 - 100.0 * u, s0y + 80.0 + 80.0 * u)
        } else if t < 3.6 {
            let u = (t - 2.6) / 1.0;
            (s0x + 100.0 + 150.0 * u, s0y + 160.0 - 20.0 * u)
        } else {
            (s0x + 250.0, s0y + 140.0)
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
    let recs = run_scenario("window_pan", cfg, worlds, anchor_world, 4.0, &query);
    let ok = check_accuracy(&recs) && recs.iter().filter(|r| r.clean && r.visible && r.matched).count() > 200;
    println!("  RESULT={}", if ok { "PASS" } else { "FAIL" });
    ok
}

fn scenario_slight_zoom(cfg: &TrackerConfig, worlds: &[World], anchor_world: Vec2) -> bool {
    let zoom_center = Vec2::new(anchor_world.x + 89.5, anchor_world.y + 29.5);
    let query = move |t: f64| -> SceneQuery {
        let s = if t < 0.4 {
            1.0
        } else if t < 1.2 {
            1.0 + 0.03 * (t - 0.4) / 0.8
        } else if t < 1.8 {
            1.03
        } else if t < 2.8 {
            1.03 - 0.05 * (t - 1.8)
        } else if t < 3.4 {
            0.98
        } else if t < 4.0 {
            0.98 + 0.02 * (t - 3.4) / 0.6
        } else {
            1.0
        };
        SceneQuery {
            world: 0,
            cam: CamMap::Zoom {
                center: zoom_center,
                scale: s,
            },
            anchor_present: true,
            overlay: OverlaySpec {
                occluder: None,
                banner: None,
            },
        }
    };
    let recs = run_scenario("slight_zoom", cfg, worlds, anchor_world, 4.5, &query);
    let ok = check_accuracy(&recs) && recs.iter().filter(|r| r.clean && r.visible && r.matched).count() > 200;
    println!("  RESULT={}", if ok { "PASS" } else { "FAIL" });
    ok
}

fn scenario_tab_switch(cfg: &TrackerConfig, worlds: &[World], anchor_world: Vec2) -> bool {
    let scroll = Vec2::new(anchor_world.x - 640.0, anchor_world.y - 360.0);
    let query = move |t: f64| -> SceneQuery {
        if t < 1.5 {
            SceneQuery {
                world: 0,
                cam: CamMap::Translate { scroll },
                anchor_present: true,
                overlay: OverlaySpec {
                    occluder: None,
                    banner: None,
                },
            }
        } else if t < 3.2 {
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
    };
    let recs = run_scenario("tab_switch_return", cfg, worlds, anchor_world, 5.0, &query);
    let (first_fail, first_hidden) = transition_times(&recs, 1.5, 3.2);
    let switch_fail = recs
        .iter()
        .find(|r| r.t >= 1.5 && !r.matched)
        .map(|r| r.t);
    let switch_hidden = recs
        .iter()
        .find(|r| r.t >= 1.5 && matches!(r.phase, Phase::Hidden | Phase::OutOfView))
        .map(|r| r.t);
    let switch_off = recs
        .iter()
        .find(|r| r.t >= 1.5 && !r.visible)
        .map(|r| r.t);
    let return_match = recs.iter().find(|r| r.t >= 3.2 && r.matched).map(|r| r.t);
    let return_visible = recs
        .iter()
        .find(|r| r.t >= 3.2 && r.visible && r.matched)
        .map(|r| r.t);
    let visible_during_b_late = recs
        .iter()
        .filter(|r| r.t >= 2.1 && r.t < 3.2 && r.visible)
        .count();
    let fade_delay = match (switch_fail, switch_hidden) {
        (Some(a), Some(b)) => (b - a) * 1000.0,
        _ => f64::NAN,
    };
    let recover_delay = match (return_match, return_visible) {
        (Some(a), Some(b)) => (b - a) * 1000.0,
        _ => f64::NAN,
    };
    let acc_ok = check_accuracy(&recs);
    let ok = acc_ok
        && visible_during_b_late == 0
        && (fade_delay - 300.0).abs() <= 40.0
        && (recover_delay - 300.0).abs() <= 40.0
        && return_visible.is_some();
    println!(
        "  TIMING switch_t=1.50 first_fail={} fade_start={} visible_off={} fade_trigger_ms={:.1} return_t=3.20 first_match={} visible_again={} recover_streak_ms={:.1} visible_during_page_b_late={}",
        ms(switch_fail, 1.5),
        ms(switch_hidden, 1.5),
        switch_off.map(|v| format!("{v:.2}")).unwrap_or_else(|| "n/a".into()),
        fade_delay,
        ms(return_match, 3.2),
        ms(return_visible, 3.2),
        recover_delay,
        visible_during_b_late
    );
    let _ = (first_fail, first_hidden);
    println!("  RESULT={}", if ok { "PASS" } else { "FAIL" });
    ok
}

fn scenario_occlusion(cfg: &TrackerConfig, worlds: &[World], anchor_world: Vec2) -> bool {
    let scroll = Vec2::new(anchor_world.x - 640.0, anchor_world.y - 360.0);
    let gt_screen = Vec2::new(640.0 - 0.5, 360.0 - 0.5);
    // Occluder 200x160 covering the 96x96 template fully at (520,260).
    let occluder_x = move |t: f64| -> Option<f64> {
        if t < 0.9 {
            None
        } else if t < 1.1 {
            Some(-200.0 + 720.0 * (t - 0.9) / 0.2)
        } else if t < 2.1 {
            Some(520.0)
        } else if t < 2.3 {
            Some(520.0 - 720.0 * (t - 2.1) / 0.2)
        } else {
            None
        }
    };
    let banner = move |t: f64| -> Option<f64> {
        Some(((t * 260.0) % (VIEW_W as f64 + 220.0)) - 220.0)
    };
    let query = move |t: f64| -> SceneQuery {
        let ox = occluder_x(t);
        SceneQuery {
            world: 0,
            cam: CamMap::Translate { scroll },
            anchor_present: true,
            overlay: OverlaySpec {
                occluder: ox.map(|x| (x, 260.0, 200.0, 160.0)),
                banner: banner(t),
            },
        }
    };
    let recs = run_scenario("dynamic_occlusion", cfg, worlds, anchor_world, 5.0, &query);
    // Deep occlusion window where occluder fully covers template: t in [1.1, 2.1].
    let fail_t = recs.iter().find(|r| r.t > 0.9 && !r.matched).map(|r| r.t);
    let hidden_t = recs
        .iter()
        .find(|r| r.t > 0.9 && matches!(r.phase, Phase::Hidden | Phase::OutOfView))
        .map(|r| r.t);
    let visible_off_t = recs.iter().find(|r| r.t > 0.9 && !r.visible).map(|r| r.t);
    // First re-match after the fade-out (template becomes uncovered as the
    // occluder sweeps away at ~2.14s), then the 300ms recovery streak.
    let hidden_at = hidden_t.unwrap_or(2.2);
    let match_t = recs.iter().find(|r| r.t > hidden_at && r.matched).map(|r| r.t);
    let visible_t = recs
        .iter()
        .find(|r| r.t > hidden_at && r.visible && r.matched)
        .map(|r| r.t);
    // Visible during deep occlusion after the 300ms fade + 150ms fade delay:
    // i.e. t in [1.1 + 0.45, 2.1].
    let deep_visible_late = recs
        .iter()
        .filter(|r| r.t >= 1.55 && r.t < 2.1 && r.visible)
        .count();
    let fade_delay = match (fail_t, hidden_t) {
        (Some(a), Some(b)) => (b - a) * 1000.0,
        _ => f64::NAN,
    };
    let recover_delay = match (match_t, visible_t) {
        (Some(a), Some(b)) => (b - a) * 1000.0,
        _ => f64::NAN,
    };
    // Accuracy only on clean frames (gt inside, no occluder coverage).
    let mut errs = Vec::new();
    for r in &recs {
        if r.clean && r.visible && r.matched {
            if let Some(g) = r.gt {
                errs.push(r.pos.sub(g).len());
            }
        }
    }
    let acc = Accuracy::from_errors(&errs);
    let acc_ok = acc.count > 0 && acc.mean <= 6.0 && acc.p95 <= 16.0 && acc.pass24_pct >= 98.0;
    let ok = acc_ok
        && deep_visible_late == 0
        && (fade_delay - 300.0).abs() <= 50.0
        && visible_t.is_some()
        && (recover_delay - 300.0).abs() <= 50.0;
    let _ = gt_screen;
    println!(
        "  ACC_TIME clean_frames={} mean_px={:.2} p95_px={:.2} pass24={:.2}%",
        acc.count, acc.mean, acc.p95, acc.pass24_pct
    );
    println!(
        "  TIMING fail_t={} fade_start_ms_after_fail={:.1} visible_off_t={} first_match_t={} visible_again_t={} recover_streak_ms={:.1} deep_occlusion_visible_late={}",
        ms(fail_t, 0.0),
        fade_delay,
        ms(visible_off_t, 0.0),
        ms(match_t, 0.0),
        ms(visible_t, 0.0),
        recover_delay,
        deep_visible_late
    );
    println!("  RESULT={}", if ok { "PASS" } else { "FAIL" });
    ok
}

fn scenario_similar_text(cfg: &TrackerConfig, worlds: &[World], _anchor_world: Vec2) -> bool {
    // Identical word rows every 30 px; template covers parts of 3 identical rows.
    let anchor = Vec2::new(1750.0, 500.0);
    let scroll0 = Vec2::new(anchor.x - 640.0, anchor.y - 360.0);
    let query = move |t: f64| -> SceneQuery {
        let sy = if t < 0.4 {
            scroll0.y
        } else if t < 2.0 {
            scroll0.y + 60.0 * (t - 0.4)
        } else if t < 2.4 {
            scroll0.y + 96.0
        } else if t < 4.0 {
            scroll0.y + 96.0 - 60.0 * (t - 2.4)
        } else {
            scroll0.y
        };
        SceneQuery {
            world: 0,
            cam: CamMap::Translate {
                scroll: Vec2::new(scroll0.x, sy),
            },
            anchor_present: true,
            overlay: OverlaySpec {
                occluder: None,
                banner: None,
            },
        }
    };
    let recs = run_scenario("similar_text_rows", cfg, worlds, anchor, 4.5, &query);
    let ok = check_accuracy(&recs) && recs.iter().filter(|r| r.clean && r.visible && r.matched).count() > 200;
    println!("  RESULT={}", if ok { "PASS" } else { "FAIL" });

    // Diagnostic: same frames with no distance prior -> row-jump check.
    let mut cfg0 = cfg.clone();
    cfg0.distance_prior_per_px = 0.0;
    let recs0 = run_scenario("similar_text_rows_NO_PRIOR", &cfg0, worlds, anchor, 4.5, &query);
    let _ = recs0;
    ok
}

fn scenario_low_texture(cfg: &TrackerConfig, worlds: &[World], _anchor_world: Vec2) -> bool {
    let anchor = Vec2::new(1750.0, 1100.0);
    let scroll0 = Vec2::new(anchor.x - 640.0, anchor.y - 360.0);
    let query = move |t: f64| -> SceneQuery {
        let sy = if t < 0.4 {
            scroll0.y
        } else if t < 2.0 {
            scroll0.y + 40.0 * (t - 0.4)
        } else if t < 2.4 {
            scroll0.y + 64.0
        } else if t < 4.0 {
            scroll0.y + 64.0 - 40.0 * (t - 2.4)
        } else {
            scroll0.y
        };
        SceneQuery {
            world: 0,
            cam: CamMap::Translate {
                scroll: Vec2::new(scroll0.x, sy),
            },
            anchor_present: true,
            overlay: OverlaySpec {
                occluder: None,
                banner: None,
            },
        }
    };
    let recs = run_scenario("low_contrast_text", cfg, worlds, anchor, 4.5, &query);
    let ok = check_accuracy(&recs) && recs.iter().filter(|r| r.clean && r.visible && r.matched).count() > 180;
    println!("  RESULT={}", if ok { "PASS" } else { "FAIL" });
    ok
}

// ---------------- Multi-anchor benchmark ----------------

fn multi_anchor_bench(cfg: &TrackerConfig, world: &World) -> (f64, f64, f64, f64, f64) {
    // Scroll timeline keeping anchors in view (120 frames, 2s).
    let scroll_at = |t: f64| -> Vec2 {
        let u = (t / 2.0).clamp(0.0, 1.0);
        let s = u * u * (3.0 - 2.0 * u);
        Vec2::new(120.0 + 140.0 * s, 240.0 + 160.0 * s)
    };
    let anchors_30: Vec<Vec2> = {
        let mut v = Vec::new();
        for row in 0..5 {
            for col in 0..6 {
                v.push(Vec2::new(340.0 + col as f64 * 160.0, 470.0 + row as f64 * 100.0));
            }
        }
        v
    };
    let anchors_50: Vec<Vec2> = {
        let mut v = Vec::new();
        for row in 0..5 {
            for col in 0..10 {
                v.push(Vec2::new(330.0 + col as f64 * 95.0, 470.0 + row as f64 * 100.0));
            }
        }
        v
    };

    let frames = 120usize;
    let rate = 60.0;
    let dt = 1.0 / rate;
    let mut luma = Vec::new();
    let mut results = Vec::new();
    for (n_anchors, anchors) in [(30usize, &anchors_30), (50usize, &anchors_50)] {
        let s0 = scroll_at(0.0);
        render_world_frame(world, CamMap::Translate { scroll: s0 }, &mut luma);
        let pyr0 = FramePyramid::from_luma(&luma, VIEW_W, VIEW_H);
        let mut trackers: Vec<Tracker> = Vec::new();
        let mut base_world: Vec<Vec2> = Vec::new();
        for a in anchors {
            let screen = Vec2::new(a.x - s0.x, a.y - s0.y);
            let tr = Tracker::new(&pyr0, screen, cfg.clone());
            base_world.push(Vec2::new(s0.x + tr.pos.x, s0.y + tr.pos.y));
            trackers.push(tr);
        }
        let mut track_ms_samples = Vec::with_capacity(frames);
        let mut prep_ms_samples = Vec::with_capacity(frames);
        let mut errs: Vec<f64> = Vec::new();
        let mut valid_anchors = 0usize;
        for tr in &trackers {
            if !tr.low_texture_template {
                valid_anchors += 1;
            }
        }
        for k in 0..frames {
            let t = k as f64 * dt;
            let s = scroll_at(t);
            let t0 = Instant::now();
            render_world_frame(world, CamMap::Translate { scroll: s }, &mut luma);
            let pyr = FramePyramid::from_luma(&luma, VIEW_W, VIEW_H);
            prep_ms_samples.push(t0.elapsed().as_secs_f64() * 1000.0);

            let t1 = Instant::now();
            for (i, tr) in trackers.iter_mut().enumerate() {
                let out = tr.step(&pyr, t);
                if k >= 10 && out.visible && out.matched {
                    let gt = base_world[i].sub(s);
                    errs.push(out.pos.sub(gt).len());
                }
            }
            track_ms_samples.push(t1.elapsed().as_secs_f64() * 1000.0);
        }
        let ts = stats(&track_ms_samples);
        let ps = stats(&prep_ms_samples);
        let acc = Accuracy::from_errors(&errs);
        let per_anchor_us = ts.avg * 1000.0 / n_anchors as f64;
        println!(
            "S-8 MULTI_ANCHOR anchors={} valid_textured={} frames={} track_ms_per_frame avg={:.3} p95={:.3} max={:.3} ms_per_anchor_us={:.1} frame_prep_ms avg={:.2} accuracy mean_px={:.2} p95_px={:.2} pass24_pct={:.2}%",
            n_anchors, valid_anchors, frames, ts.avg, ts.p95, ts.max, per_anchor_us, ps.avg, acc.mean, acc.p95, acc.pass24_pct
        );
        results.push((n_anchors, ts.avg, per_anchor_us));
    }
    // Estimate anchor cap from per-anchor cost.
    let (_, avg30, per30) = results[0];
    let (_, avg50, per50) = results[1];
    let per_anchor = (per30 + per50) * 0.5;
    let cap_30fps = (33.3 / (per_anchor / 1000.0)) as u64; // budget for tracking only
    let cap_60fps = (16.7 / (per_anchor / 1000.0)) as u64;
    let cap_30fps_half = ((33.3 * 0.5) / (per_anchor / 1000.0)) as u64;
    println!(
        "S-8 ANCHOR_CAPACITY_ESTIMATE per_anchor_us={:.1} max_anchors_30fps_full_budget={} max_anchors_60fps_full_budget={} max_anchors_30fps_half_budget={} (tracking loop only, excludes frame prep {:.2}ms)",
        per_anchor, cap_30fps, cap_60fps, cap_30fps_half, results[0].1
    );
    let _ = (avg30, avg50);
    (per30, per50, avg30, avg50, per_anchor)
}

// ---------------- Entry ----------------

pub fn run(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let no_wgc = args.iter().any(|a| a == "--no-wgc");
    let cfg = TrackerConfig::default();
    println!(
        "track-probe: template=96x96 scales={SCALES:?} match_thresh={:.2} acquire_thresh={:.2} fade_fail_ms={:.0} fade_ms={:.0} recover_ms={:.0} roi_base_px={:.0} roi_speed_gain={:.1} roi_max_px={:.0} distance_prior_per_px={:.4}",
        cfg.match_thresh, cfg.acquire_thresh, cfg.fade_fail_ms, cfg.fade_ms, cfg.recover_ms,
        cfg.roi_base_px, cfg.roi_speed_gain, cfg.roi_max_px, cfg.distance_prior_per_px
    );
    println!("S-8 ALGORITHM level0=96x96(1x) level1=48x48(2x) level2=24x24(4x) level3=12x12(8x) metric=ZNCC(integral_sum_sumsq+normalized_template_dot) refine=L2->L1(+/-3)->L0(+/-2)+parabolic_subpixel reacquire=full_frame_L3+refine");

    let world_a = build_world(0xC0FF_EE00_1234_5678, 0);
    let world_b = build_world(0x0BAD_5EED_9ABC_DEF0, 1);
    let worlds = [world_a, world_b];
    let anchor_main = Vec2::new(700.0, 480.0);

    let only = crate::util::arg_value(args, "--only");
    let wgc_only = args.iter().any(|a| a == "--wgc-only");
    let want = |name: &str| match &only {
        Some(f) => name.contains(f.as_str()),
        None => true,
    };
    if wgc_only {
        run_wgc_observation(&cfg);
        return Ok(());
    }

    let mut results: Vec<(&'static str, bool)> = Vec::new();
    if want("scroll_out_and_return") {
        results.push(("scroll_out_and_return", scenario_scroll_vertical(&cfg, &worlds, anchor_main)));
    }
    if want("window_pan") {
        results.push(("window_pan", scenario_window_pan(&cfg, &worlds, anchor_main)));
    }
    if want("slight_zoom") {
        results.push(("slight_zoom", scenario_slight_zoom(&cfg, &worlds, anchor_main)));
    }
    if want("tab_switch_return") {
        results.push(("tab_switch_return", scenario_tab_switch(&cfg, &worlds, anchor_main)));
    }
    if want("dynamic_occlusion") {
        results.push(("dynamic_occlusion", scenario_occlusion(&cfg, &worlds, anchor_main)));
    }
    if want("similar_text_rows") {
        results.push(("similar_text_rows", scenario_similar_text(&cfg, &worlds, anchor_main)));
    }
    if want("low_contrast_text") {
        results.push(("low_contrast_text", scenario_low_texture(&cfg, &worlds, anchor_main)));
    }

    if only.is_none() {
        println!("S-8 MULTI_ANCHOR_BENCH world_a 1280x720 view, 120 frames @60Hz, smooth scroll 120..260 x 240..400");
        let _ = multi_anchor_bench(&cfg, &worlds[0]);
    }

    if !no_wgc && only.is_none() {
        run_wgc_observation(&cfg);
    }

    let mut all_ok = true;
    let mut summary = Vec::new();
    for (name, ok) in &results {
        summary.push(format!("{name}={}", if *ok { "PASS" } else { "FAIL" }));
        if !ok {
            all_ok = false;
        }
    }
    println!("S-8 SUMMARY {}", summary.join(" "));
    println!("S-8 RESULT={}", if all_ok { "PASS" } else { "FAIL" });
    Ok(())
}

// ---------------- WGC real-window observation ----------------

const CAP_W: usize = 960;
const CAP_H: usize = 540;
const CAP_ANCHOR_WORLD: Vec2 = Vec2::new(700.0, 480.0);
const CAP_ANCHOR_SCREEN: Vec2 = Vec2::new(480.0, 270.0);

fn cap_timeline(elapsed: f64) -> (Vec2, Option<(f64, f64, f64, f64)>) {
    let sy = if elapsed < 0.6 {
        210.0
    } else if elapsed < 1.8 {
        210.0 + 150.0 * (elapsed - 0.6)
    } else if elapsed < 2.2 {
        390.0
    } else if elapsed < 3.2 {
        390.0 - 150.0 * (elapsed - 2.2)
    } else {
        240.0
    };
    let scroll = Vec2::new(CAP_ANCHOR_WORLD.x - CAP_ANCHOR_SCREEN.x, sy);
    let ay = CAP_ANCHOR_WORLD.y - sy; // anchor screen y
    let ax = CAP_ANCHOR_SCREEN.x;
    let occluder = if elapsed < 3.7 || elapsed >= 4.9 {
        None
    } else if elapsed < 3.8 {
        let x = ax - 100.0 - 300.0 + 3000.0 * (elapsed - 3.7);
        Some((x, ay - 80.0, 200.0, 160.0))
    } else if elapsed < 4.8 {
        Some((ax - 100.0, ay - 80.0, 200.0, 160.0))
    } else {
        let x = ax - 100.0 + 3000.0 * (elapsed - 4.8);
        Some((x, ay - 80.0, 200.0, 160.0))
    };
    (scroll, occluder)
}

fn render_world_region(world: &World, scroll: Vec2, w: usize, h: usize, out: &mut Vec<u8>) {
    out.resize(w * h, 0);
    let ww = world.w as i32;
    let wh = world.h as i32;
    let mut xinfo: Vec<(usize, usize, f32)> = Vec::with_capacity(w);
    for x in 0..w {
        let wx = scroll.x + x as f64;
        let x0 = wx.floor() as i32;
        let fx = (wx - x0 as f64) as f32;
        let x1 = (x0 + 1).clamp(0, ww - 1);
        xinfo.push((x0.clamp(0, ww - 1) as usize, x1 as usize, fx));
    }
    let mut yinfo: Vec<(usize, usize, f32)> = Vec::with_capacity(h);
    for y in 0..h {
        let wy = scroll.y + y as f64;
        let y0 = wy.floor() as i32;
        let fy = (wy - y0 as f64) as f32;
        let y1 = (y0 + 1).clamp(0, wh - 1);
        yinfo.push((y0.clamp(0, wh - 1) as usize, y1 as usize, fy));
    }
    for y in 0..h {
        let (y0, y1, fy) = yinfo[y];
        let row0 = &world.luma[y0 * world.w..(y0 + 1) * world.w];
        let row1 = &world.luma[y1 * world.w..(y1 + 1) * world.w];
        let out_row = &mut out[y * w..(y + 1) * w];
        for x in 0..w {
            let (x0, x1, fx) = xinfo[x];
            let a = row0[x0] as f32;
            let b = row0[x1] as f32;
            let c = row1[x0] as f32;
            let d = row1[x1] as f32;
            let ab = a + (b - a) * fx;
            let cd = c + (d - c) * fx;
            out_row[x] = (ab + (cd - ab) * fy).round().clamp(0.0, 255.0) as u8;
        }
    }
}

fn draw_region_rect(
    buf: &mut [u8],
    w: usize,
    h: usize,
    x: i32,
    y: i32,
    rw: i32,
    rh: i32,
    base: u8,
    stripe: u8,
) {
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + rw).min(w as i32);
    let y1 = (y + rh).min(h as i32);
    for yy in y0..y1 {
        for xx in x0..x1 {
            let r = ((xx - x) / 10 + (yy - y) / 10) % 2;
            buf[(yy as usize) * w + xx as usize] = if r == 0 { base } else { stripe };
        }
    }
}

#[derive(Clone, Copy)]
struct PaintEntry {
    counter: u64,
    at: Instant,
    scroll: Vec2,
    occluder: Option<(f64, f64, f64, f64)>,
}

struct CapPaintState {
    hwnd: HWND,
    world: Arc<World>,
    start: Instant,
    counter: u64,
    paints: u64,
    luma: Vec<u8>,
    bgra: Vec<u8>,
    table: Arc<Mutex<VecDeque<PaintEntry>>>,
}

thread_local! {
    static CAP_PAINT: RefCell<Option<CapPaintState>> = const { RefCell::new(None) };
}

unsafe fn cap_paint(hwnd: HWND) {
    CAP_PAINT.with(|cell| {
        let mut br = match cell.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return,
        };
        let st = match br.as_mut() {
            Some(s) => s,
            None => return,
        };
        if st.hwnd != hwnd {
            return;
        }
        let elapsed = st.start.elapsed().as_secs_f64();
        let (scroll, occ) = cap_timeline(elapsed);
        let mut luma = std::mem::take(&mut st.luma);
        render_world_region(&st.world, scroll, CAP_W, CAP_H, &mut luma);
        if let Some((ox, oy, ow, oh)) = occ {
            draw_region_rect(
                &mut luma,
                CAP_W,
                CAP_H,
                ox.round() as i32,
                oy.round() as i32,
                ow as i32,
                oh as i32,
                62,
                78,
            );
        }
        let counter = st.counter;
        let mut bgra = std::mem::take(&mut st.bgra);
        bgra.resize(CAP_W * CAP_H * 4, 255);
        for i in 0..CAP_W * CAP_H {
            let v = luma[i];
            let p = &mut bgra[i * 4..i * 4 + 4];
            p[0] = v;
            p[1] = v;
            p[2] = v;
            p[3] = 255;
        }
        // Encode paint counter (low byte) + magic in pixel (4,4): B=0xA5 G=0x5A R=counter.
        let idx = (4 * CAP_W + 4) * 4;
        bgra[idx] = 0xA5;
        bgra[idx + 1] = 0x5A;
        bgra[idx + 2] = (counter & 0xFF) as u8;
        bgra[idx + 3] = 255;

        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: CAP_W as i32,
                biHeight: -(CAP_H as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [Default::default()],
        };
        let _ = SetDIBitsToDevice(
            hdc,
            0,
            0,
            CAP_W as u32,
            CAP_H as u32,
            0,
            0,
            0,
            CAP_H as u32,
            bgra.as_ptr() as *const core::ffi::c_void,
            &bmi,
            DIB_RGB_COLORS,
        );
        let _ = EndPaint(hwnd, &ps);
        st.luma = luma;
        st.bgra = bgra;
        st.counter += 1;
        st.paints += 1;
        if let Ok(mut t) = st.table.lock() {
            t.push_back(PaintEntry {
                counter,
                at: Instant::now(),
                scroll,
                occluder: occ,
            });
            while t.len() > 256 {
                t.pop_front();
            }
        };
    });
}

unsafe extern "system" fn cap_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            cap_paint(hwnd);
            LRESULT(0)
        }
        WM_TIMER => {
            let _ = InvalidateRect(Some(hwnd), None, false);
            let _ = UpdateWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

struct CapShared {
    context: SendSync<windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext>,
    staging: SendSync<ID3D11Texture2D>,
}

struct CapFrameMsg {
    at: Instant,
    luma: Vec<u8>,
    counter_low: u8,
    magic_ok: bool,
}

fn lookup_paint(
    table: &Arc<Mutex<VecDeque<PaintEntry>>>,
    counter_low: u8,
    at: Instant,
) -> Option<PaintEntry> {
    let t = table.lock().ok()?;
    for e in t.iter().rev() {
        if (e.counter & 0xFF) as u8 != counter_low {
            continue;
        }
        if let Some(age) = at.checked_duration_since(e.at) {
            if age < std::time::Duration::from_secs(1) {
                return Some(*e);
            }
        }
    }
    None
}

fn wgc_observation_inner(cfg: &TrackerConfig) -> Result<(), String> {
    let world = Arc::new(build_world(0xC0FF_EE00_1234_5678, 0));
    let gfx = create_rt_graphics(None).map_err(|e| format!("D3D11 create: {}", crate::util::hr_string(&e)))?;
    let table: Arc<Mutex<VecDeque<PaintEntry>>> = Arc::new(Mutex::new(VecDeque::new()));

    let mut created_hwnd: Option<HWND> = None;
    let result: Result<(), String> = (|| unsafe {
        let hinstance: windows::Win32::Foundation::HINSTANCE = GetModuleHandleW(None)
            .map_err(|e| format!("GetModuleHandleW: {}", crate::util::hr_string(&e)))?
            .into();
        let class = w!("GuideSenseTrackTarget");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(cap_wndproc),
            hInstance: hinstance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class,
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            return Err("RegisterClassExW failed".into());
        }
        let hwnd = CreateWindowExW(
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
            class,
            w!("GuideSense Track Target"),
            WS_POPUP,
            60,
            60,
            CAP_W as i32,
            CAP_H as i32,
            None,
            None,
            Some(hinstance),
            None,
        )
        .map_err(|e| format!("CreateWindowExW: {}", crate::util::hr_string(&e)))?;
        created_hwnd = Some(hwnd);
        let start = Instant::now();
        CAP_PAINT.with(|cell| {
            *cell.borrow_mut() = Some(CapPaintState {
                hwnd,
                world: world.clone(),
                start,
                counter: 0,
                paints: 0,
                luma: Vec::new(),
                bgra: Vec::new(),
                table: table.clone(),
            });
        });
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = UpdateWindow(hwnd);
        let timer_id = SetTimer(Some(hwnd), 1, 16, None);
        if timer_id == 0 {
            return Err("SetTimer failed".into());
        }
        println!(
            "S-8 WGC_TARGET_WINDOW hwnd=0x{:X} size={}x{} pos=(60,60) popup=true",
            hwnd.0 as usize, CAP_W, CAP_H
        );
        // Warm up so the first paints land before capture starts.
        let mut msg = MSG::default();
        let warm_end = Instant::now() + std::time::Duration::from_millis(300);
        while Instant::now() < warm_end {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = windows::Win32::UI::WindowsAndMessaging::TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }

        // WGC CreateForWindow.
        let interop: IGraphicsCaptureItemInterop =
            factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().map_err(|e| {
                format!("WGC interop: {}", crate::util::hr_string(&e))
            })?;
        let item: GraphicsCaptureItem = interop
            .CreateForWindow(hwnd)
            .map_err(|e| format!("CreateForWindow: {}", crate::util::hr_string(&e)))?;
        let size = item
            .Size()
            .map_err(|e| format!("item.Size: {}", crate::util::hr_string(&e)))?;
        if size.Width as usize != CAP_W || size.Height as usize != CAP_H {
            return Err(format!("unexpected capture size {}x{}", size.Width, size.Height));
        }
        println!(
            "S-8 WGC_CREATE_FOR_WINDOW=ok size={}x{} cursor_capture=false",
            size.Width, size.Height
        );

        // Staging texture + shared context.
        let tex_desc = D3D11_TEXTURE2D_DESC {
            Width: CAP_W as u32,
            Height: CAP_H as u32,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging: Option<ID3D11Texture2D> = None;
        gfx.device
            .CreateTexture2D(&tex_desc, None, Some(&mut staging))
            .map_err(|e| format!("CreateTexture2D staging: {}", crate::util::hr_string(&e)))?;
        let staging = staging.ok_or_else(|| "staging texture none".to_string())?;
        let shared = Arc::new(Mutex::new(CapShared {
            context: SendSync(gfx.context.clone()),
            staging: SendSync(staging),
        }));

        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &gfx.rt_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            size,
        )
        .map_err(|e| format!("CreateFreeThreaded: {}", crate::util::hr_string(&e)))?;
        let session: GraphicsCaptureSession = pool
            .CreateCaptureSession(&item)
            .map_err(|e| format!("CreateCaptureSession: {}", crate::util::hr_string(&e)))?;
        let _ = session.SetIsCursorCaptureEnabled(false);

        // Reset timeline/table so tracker time ~ capture time.
        CAP_PAINT.with(|cell| {
            if let Some(st) = cell.borrow_mut().as_mut() {
                st.start = Instant::now();
                st.counter = 0;
                st.paints = 0;
            }
        });
        if let Ok(mut t) = table.lock() {
            t.clear();
        }

        let (tx, rx) = mpsc::channel::<CapFrameMsg>();
        let tx_h: Sender<CapFrameMsg> = tx.clone();
        let shared_h = shared.clone();
        let handler = TypedEventHandler::new(
            move |sender: Ref<Direct3D11CaptureFramePool>,
                  _args: Ref<windows::core::IInspectable>| {
                let pool = sender.ok()?;
                let frame = match pool.TryGetNextFrame() {
                    Ok(f) => f,
                    Err(_) => return Ok(()),
                };
                let at = Instant::now();
                if let Ok(surface) = frame.Surface() {
                    let _ = capture_surface_luma(&surface, &shared_h, at, &tx_h);
                }
                let _ = frame.Close();
                Ok(())
            },
        );
        let token = pool
            .FrameArrived(&handler)
            .map_err(|e| format!("FrameArrived: {}", crate::util::hr_string(&e)))?;
        let cap_start = Instant::now();
        session
            .StartCapture()
            .map_err(|e| format!("StartCapture: {}", crate::util::hr_string(&e)))?;
        println!("S-8 WGC_CAPTURE_STARTED=ok");

        let mut tracker: Option<Tracker> = None;
        let mut template_center_world = Vec2::new(0.0, 0.0);
        let mut t0: Option<Instant> = None;
        let mut frames: Vec<WgcFrameRec> = Vec::new();
        let mut arrival_times: Vec<Instant> = Vec::new();
        let mut prep_ms: Vec<f64> = Vec::new();
        let mut track_ms: Vec<f64> = Vec::new();
        let mut skipped_lookup = 0u64;
        let deadline = cap_start + std::time::Duration::from_millis(6400);
        let mut exit_reason = "timeout";

        while Instant::now() < deadline {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    exit_reason = "wm_quit";
                    break;
                }
                let _ = windows::Win32::UI::WindowsAndMessaging::TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            while let Ok(cm) = rx.try_recv() {
                if !cm.magic_ok {
                    skipped_lookup += 1;
                    continue;
                }
                let entry = match lookup_paint(&table, cm.counter_low, cm.at) {
                    Some(e) => e,
                    None => {
                        skipped_lookup += 1;
                        continue;
                    }
                };
                let t_prep = Instant::now();
                let pyr = FramePyramid::from_luma(&cm.luma, CAP_W, CAP_H);
                prep_ms.push(t_prep.elapsed().as_secs_f64() * 1000.0);
                if tracker.is_none() {
                    let tr = Tracker::new(&pyr, CAP_ANCHOR_SCREEN, cfg.clone());
                    template_center_world = entry.scroll.add(tr.pos);
                    t0 = Some(cm.at);
                    tracker = Some(tr);
                }
                let tr = tracker.as_mut().unwrap();
                let t = cm.at
                    .checked_duration_since(t0.unwrap())
                    .map(|d| d.as_secs_f64())
                    .unwrap_or(0.0);
                let t1 = Instant::now();
                let out = tr.step(&pyr, t);
                track_ms.push(t1.elapsed().as_secs_f64() * 1000.0);
                arrival_times.push(cm.at);
                let gt = Vec2::new(
                    template_center_world.x - entry.scroll.x,
                    template_center_world.y - entry.scroll.y,
                );
                let occ_frac = entry
                    .occluder
                    .map(|r| coverage_fraction(r, gt))
                    .unwrap_or(0.0);
                let inside = gt.x >= 56.0
                    && gt.x <= CAP_W as f64 - 56.0
                    && gt.y >= 56.0
                    && gt.y <= CAP_H as f64 - 56.0;
                frames.push(WgcFrameRec {
                    t,
                    phase: out.phase,
                    visible: out.visible,
                    matched: out.matched,
                    pos: out.pos,
                    score: out.score,
                    gt,
                    clean: inside && occ_frac < 0.02,
                    occ_frac,
                    scale: out.scale,
                });
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }

        let _ = pool.RemoveFrameArrived(token);
        let _ = session.Close();
        let _ = pool.Close();
        drop(rx);
        drop(tx);
        drop(handler);

        // Cleanup window.
        let _ = KillTimer(Some(hwnd), 1);
        let _ = DestroyWindow(hwnd);
        let residual = IsWindow(Some(hwnd)).as_bool();
        CAP_PAINT.with(|cell| {
            *cell.borrow_mut() = None;
        });

        let elapsed_s = cap_start.elapsed().as_secs_f64();
        let intervals_ms: Vec<f64> = arrival_times
            .windows(2)
            .map(|w| w[1].duration_since(w[0]).as_secs_f64() * 1000.0)
            .collect();
        let iv = stats(&intervals_ms);
        let prep = stats(&prep_ms);
        let trk = stats(&track_ms);
        println!(
            "S-8 WGC_OBSERVATION frames={} elapsed_s={:.2} fps={:.1} frame_interval_ms avg={:.1} p95={:.1} prep_ms avg={:.2} track_ms avg={:.3} p95={:.3} skipped_frames={} exit={} residual_window={}",
            frames.len(),
            elapsed_s,
            frames.len() as f64 / elapsed_s.max(1e-6),
            iv.avg, iv.p95, prep.avg, trk.avg, trk.p95, skipped_lookup, exit_reason, residual
        );

        let mut errs = Vec::new();
        for r in &frames {
            if r.clean && r.visible && r.matched {
                errs.push(r.pos.sub(r.gt).len());
            }
        }
        let acc = Accuracy::from_errors(&errs);
        println!(
            "S-8 WGC_OBSERVATION_ACCURACY clean_tracked_frames={} mean_px={:.2} p95_px={:.2} max_px={:.2} pass24_pct={:.2}%",
            acc.count, acc.mean, acc.p95, acc.max, acc.pass24_pct
        );
        // Phase timeline.
        let mut seq: Vec<String> = Vec::new();
        let mut last: Option<Phase> = None;
        for r in &frames {
            if last != Some(r.phase) {
                seq.push(format!("{:.2}s:{}", r.t, r.phase.label()));
                last = Some(r.phase);
            }
        }
        println!("S-8 WGC_OBSERVATION_PHASES {}", seq.join(" -> "));

        // Occlusion timing: occluder covers anchor at 3.8..4.8 (sweeps 3.7-3.8 / 4.8-4.9).
        let fail_t = frames.iter().find(|r| r.t > 3.5 && !r.matched).map(|r| r.t);
        let hidden_t = frames
            .iter()
            .find(|r| r.t > 3.5 && matches!(r.phase, Phase::Hidden | Phase::OutOfView))
            .map(|r| r.t);
        let off_t = frames.iter().find(|r| r.t > 3.5 && !r.visible).map(|r| r.t);
        let match_t = frames.iter().find(|r| r.t > 4.6 && r.matched).map(|r| r.t);
        let vis_t = frames
            .iter()
            .find(|r| r.t > 4.6 && r.visible && r.matched)
            .map(|r| r.t);
        let deep_visible_late = frames
            .iter()
            .filter(|r| {
                r.occ_frac > 0.95
                    && fail_t.map(|f| r.t >= f + 0.45).unwrap_or(false)
                    && r.t < 4.8
                    && r.visible
            })
            .count();
        let fade_ms = match (fail_t, hidden_t) {
            (Some(a), Some(b)) => (b - a) * 1000.0,
            _ => f64::NAN,
        };
        let rec_ms = match (match_t, vis_t) {
            (Some(a), Some(b)) => (b - a) * 1000.0,
            _ => f64::NAN,
        };
        println!(
            "S-8 WGC_OBSERVATION_TIMING fail_t={} fade_start_ms={:.1} visible_off_t={} first_match_t={} visible_again_t={} recover_ms={:.1} deep_occlusion_visible_late={}",
            ms(fail_t, 0.0),
            fade_ms,
            ms(off_t, 0.0),
            ms(match_t, 0.0),
            ms(vis_t, 0.0),
            rec_ms,
            deep_visible_late
        );
        let acc_ok = acc.count > 50 && acc.mean <= 6.0 && acc.p95 <= 16.0 && acc.pass24_pct >= 98.0;
        let ok = acc_ok
            && frames.len() >= 100
            && !residual
            && deep_visible_late == 0
            && fade_ms.is_finite()
            && (fade_ms - 300.0).abs() <= 80.0
            && vis_t.is_some()
            && rec_ms.is_finite()
            && (rec_ms - 300.0).abs() <= 80.0;
        println!("S-8 WGC_OBSERVATION_RESULT={}", if ok { "PASS" } else { "FAIL" });
        Ok(())
    })();

    if result.is_err() || created_hwnd.is_some() {
        unsafe {
            if let Some(h) = created_hwnd {
                let _ = KillTimer(Some(h), 1);
                if IsWindow(Some(h)).as_bool() {
                    let _ = DestroyWindow(h);
                }
            }
        }
        CAP_PAINT.with(|cell| {
            *cell.borrow_mut() = None;
        });
    }
    result.map_err(|e| {
        println!("S-8 WGC_OBSERVATION=SKIPPED reason=\"{e}\"");
        e
    })
}

struct WgcFrameRec {
    t: f64,
    phase: Phase,
    visible: bool,
    matched: bool,
    pos: Vec2,
    score: f32,
    gt: Vec2,
    clean: bool,
    occ_frac: f64,
    scale: f64,
}

unsafe fn capture_surface_luma(
    surface: &IDirect3DSurface,
    shared: &Arc<Mutex<CapShared>>,
    at: Instant,
    tx: &Sender<CapFrameMsg>,
) -> windows::core::Result<()> {
    let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
    let sh = match shared.lock() {
        Ok(g) => g,
        Err(_) => return Ok(()),
    };
    let src: ID3D11Texture2D = access.GetInterface()?;
    sh.context.CopyResource(&sh.staging.0, &src);
    let mut mapped = Default::default();
    sh.context
        .Map(&sh.staging.0, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
    let mut luma = vec![0u8; CAP_W * CAP_H];
    let mut counter_low = 0u8;
    let mut magic_ok = false;
    {
        let base = mapped.pData as *const u8;
        for y in 0..CAP_H {
            let row = base.add(y * mapped.RowPitch as usize);
            for x in 0..CAP_W {
                let b = *row.add(x * 4);
                let g = *row.add(x * 4 + 1);
                let r = *row.add(x * 4 + 2);
                if x == 4 && y == 4 {
                    counter_low = r;
                    magic_ok = b == 0xA5 && g == 0x5A;
                }
                luma[y * CAP_W + x] =
                    ((b as u32 * 29 + g as u32 * 150 + r as u32 * 77) >> 8) as u8;
            }
        }
    }
    sh.context.Unmap(&sh.staging.0, 0);
    drop(sh);
    let _ = tx.send(CapFrameMsg {
        at,
        luma,
        counter_low,
        magic_ok,
    });
    Ok(())
}

fn run_wgc_observation(cfg: &TrackerConfig) {
    if let Err(_) = wgc_observation_inner(cfg) {
        // Reason already printed as WGC_OBSERVATION=SKIPPED.
    }
}

// ---------------- Entry ----------------
