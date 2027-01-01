//! 光标特效层的**纯绘制数学**（批 5B / PRD FR-06、验收 A4）。
//!
//! 这里没有任何 Win32 调用：输入是「逻辑像素参数 + 物理中心 + 时间」，输出是**预乘
//! 8 位 alpha 的 BGRA 位图**（`buf` 行主序、每像素 4 字节、自上而下）。分层窗口的建窗与
//! `UpdateLayeredWindow` 在 [`crate::fxlayer`]，线程与节拍在 `gs-sidecar/src/fxctl.rs`
//! （批 5A 的 `lensctl.rs` 同款结构）。拆成纯函数的理由与 `lensgeom.rs` 一样：抗锯齿
//! 剖面、波瓣形状、波纹寿命这些是最容易写错又最难肉眼核对的部分，必须能在无显示会话里跑。
//!
//! **视觉令牌**（数值口径记录在 `docs/05-界面设计规范.md` §特效层，编号 PRD:156-164）：
//! - 高亮环：`fx.ringParams.innerRadiusLogicalPx` 内半径（默认 40）+ `thicknessLogicalPx`
//!   环宽（默认 2）⇒ 中心线半径 = 内半径 + 环宽/2。出厂值对齐 PRD:357 / ARCH:430（批 5B
//!   owner 问答卡：默认参数以 PRD 为准），与 `src/shared/src/settings.ts:52` 保持一致。
//! - `amplitude`（默认 0.02，上限 [`AMPLITUDE_MAX`] = 0.5；中心线半径 41 时约 ±0.8px）＝**空间波瓣**相对起伏：半径按 `R·(1 + amplitude·sin(frequency·θ + phase))`
//!   变化，`frequency`（默认 6）＝环上正弦波瓣个数（不是时间频率）。
//! - `smoothness`（默认 0.6）＝边缘抗锯齿过渡带宽度比例（见 [`aa_width_logical`]）。
//! - 时间呼吸＝PRD:159 的「±2px、约 0.3Hz（3 秒一呼吸）」，是**独立**于 settings 的常量
//!   [`BREATH_AMP_LOGICAL`] / [`BREATH_HZ`]（settings 里没有对应键，v1 不开放配置）。
//! - 点击波纹＝左键上升沿从点击点向外扩散一圈并淡出，时长/距离/环宽 v1 固定为
//!   [`RIPPLE_DURATION_MS`] / [`RIPPLE_DISTANCE_LOGICAL`] / [`RIPPLE_THICKNESS_LOGICAL`]
//!   （PRD:164「实现阶段确定」）。
//! - 颜色 `fx.ringParams.color` 支持 `#RGB` / `#RRGGBB` / `#RRGGBBAA`，解析失败回落
//!   [`DEFAULT_COLOR`]；抗锯齿由逐像素覆盖率（8 位 alpha）实现，**不**走 `SetWindowRgn`
//!   那套 1 位硬边（批 5A 圆角用的区域裁剪在这里不可接受，PRD:159 明确要求平滑边缘）。

/// 呼吸幅度（逻辑像素，PRD:159「波动 ±2px」）。
pub const BREATH_AMP_LOGICAL: f32 = 2.0;
/// 波瓣相对起伏的上限。PRD:159 的「±2px @ 0.3Hz」指的是**时间呼吸**（`BREATH_AMP_LOGICAL`），
/// 空间波瓣只负责「环不是正圆」，所以默认取 0.02（≈±0.8px），让环边总位移峰值约 ±2.8px
/// （两者同相时），比 PRD 单项口径略大；再放大就明显偏离「克制」的要求。
/// 夹在这里而不是只夹在 `fxstyle.rs`，是为了让脚本通道（批 5C）也无法绕过——
/// 超过 0.5 时 `side_logical` 会需要 300 逻辑像素以上的半尺寸，环会被缓冲边缘切平。
pub const AMPLITUDE_MAX: f32 = 0.5;
/// 呼吸频率（Hz，PRD:159「频率约 0.3Hz，3 秒一呼吸」）。
pub const BREATH_HZ: f32 = 0.3;
/// 抗锯齿过渡带的基准宽度（逻辑像素）。实际带宽再乘 `smoothness` 比例。
pub const AA_BASE_LOGICAL: f32 = 1.5;
/// 波纹寿命（ms）。
pub const RIPPLE_DURATION_MS: u64 = 420;
/// 波纹最大扩散半径（逻辑像素）。
pub const RIPPLE_DISTANCE_LOGICAL: f32 = 96.0;
/// 波纹环带宽度（逻辑像素）。
pub const RIPPLE_THICKNESS_LOGICAL: f32 = 3.0;
/// 波纹起始不透明度（0–1，随后线性淡出到 0）。
pub const RIPPLE_ALPHA_START: f32 = 0.55;
/// 同时在场的波纹上限（超出覆盖最旧的一条，避免长按压时位图里堆满圈）。
pub const MAX_RIPPLES: usize = 4;
/// 特效层边长上限（逻辑像素）。环/波纹半径被用户填大时以此兜住位图尺寸。
pub const SIDE_MAX_LOGICAL: f32 = 600.0;
/// 颜色解析失败时的回落色 = PRD 默认光环色 `#FF9500`。
pub const DEFAULT_COLOR: [u8; 4] = [0xFF, 0x95, 0x00, 0xFF];

/// 高亮环样式（逻辑像素，来自 settings 的 `fx.ringParams`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RingStyle {
    /// 内半径（PRD:156-164 的「内径」）。
    pub inner_radius_logical: f32,
    /// 环带宽度。
    pub thickness_logical: f32,
    /// 波瓣相对起伏（0–0.5）。
    pub amplitude: f32,
    /// 环上波瓣个数（0 = 正圆）。
    pub lobes: f32,
    /// 边缘平滑度（0–1）。
    pub smoothness: f32,
    /// RGBA（A 恒 255，颜色串无 alpha 时）。
    pub color: [u8; 4],
}

impl Default for RingStyle {
    fn default() -> Self {
        Self {
            // 与 `src/shared/src/settings.ts` 的 `SETTING_DEFAULTS["fx.ringParams"]` 同步：
            // PRD:357 / ARCH:430 验收 A4 的「内径约 40 逻辑像素、环厚约 2px、波动 ±2px」。
            inner_radius_logical: 40.0,
            thickness_logical: 2.0,
            amplitude: 0.02,
            lobes: 6.0,
            smoothness: 0.6,
            color: DEFAULT_COLOR,
        }
    }
}

impl RingStyle {
    /// 环带**中心线**半径（逻辑像素）：内半径 + 环宽一半。非法输入归到 0。
    pub fn center_radius_logical(&self) -> f32 {
        let r = self.inner_radius_logical.max(0.0) + self.thickness_logical.max(0.0) / 2.0;
        if r.is_finite() { r } else { 0.0 }
    }

    /// 抗锯齿过渡带宽度（逻辑像素）：基准 ×（0.25 + 0.75·smoothness）。
    /// `smoothness = 0` 仍保留 1/4 带宽——完全硬边就是批 5A 区域裁剪那种毛边，
    /// 而本层的立项理由恰恰是要软边。
    pub fn aa_width_logical(&self) -> f32 {
        let s = self.smoothness.clamp(0.0, 1.0);
        AA_BASE_LOGICAL * (0.25 + 0.75 * s)
    }

    /// 这份样式能不能画：任一几何字段非有限、或环宽 ≤ 0，就一律不画。
    /// 宁可屏幕上什么都不出现，也不要在参数被污染时画出一个中心圆点——那会被讲解者
    /// 误读成「环是正常的」，而实际形状已经全错了。
    pub fn is_paintable(&self) -> bool {
        self.inner_radius_logical.is_finite()
            && self.thickness_logical.is_finite()
            && self.thickness_logical > 0.0
            && self.amplitude.is_finite()
            && self.lobes.is_finite()
            && self.smoothness.is_finite()
    }
}

/// 波纹样式（v1 全部为常量口径，见模块头）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RippleStyle {
    /// 寿命 ms。
    pub duration_ms: u64,
    /// 最大扩散半径（逻辑像素）。
    pub distance_logical: f32,
    /// 环带宽度（逻辑像素）。
    pub thickness_logical: f32,
    /// 颜色（含 alpha 上限）。
    pub color: [u8; 4],
}

impl Default for RippleStyle {
    fn default() -> Self {
        Self {
            duration_ms: RIPPLE_DURATION_MS,
            distance_logical: RIPPLE_DISTANCE_LOGICAL,
            thickness_logical: RIPPLE_THICKNESS_LOGICAL,
            color: DEFAULT_COLOR,
        }
    }
}

/// 解析 `#RGB` / `#RRGGBB` / `#RRGGBBAA`（大小写均可）。失败返回 `None`，调用方回落。
pub fn parse_hex_color(s: &str) -> Option<[u8; 4]> {
    let h = s.trim().strip_prefix('#')?;
    let nib = |c: u8| -> Option<u32> {
        match c {
            b'0'..=b'9' => Some((c - b'0') as u32),
            b'a'..=b'f' => Some((c - b'a') as u32 + 10),
            b'A'..=b'F' => Some((c - b'A') as u32 + 10),
            _ => None,
        }
    };
    let byte_at = |i: usize| -> Option<u8> {
        let hi = nib(h.as_bytes()[i])?;
        let lo = nib(h.as_bytes()[i + 1])?;
        Some((hi << 4 | lo) as u8)
    };
    match h.len() {
        3 => {
            let mut out = [0u8; 4];
            for (i, o) in out.iter_mut().take(3).enumerate() {
                let v = nib(h.as_bytes()[i])?;
                *o = (v << 4 | v) as u8;
            }
            out[3] = 0xFF;
            Some(out)
        }
        6 => {
            let r = byte_at(0)?;
            let g = byte_at(2)?;
            let b = byte_at(4)?;
            Some([r, g, b, 0xFF])
        }
        8 => {
            let r = byte_at(0)?;
            let g = byte_at(2)?;
            let b = byte_at(4)?;
            let a = byte_at(6)?;
            Some([r, g, b, a])
        }
        _ => None,
    }
}

/// 时间呼吸的半径偏移（逻辑像素，正负 [`BREATH_AMP_LOGICAL`]）。`now_ms` 是循环起点以来的毫秒。
pub fn breath_offset_logical(now_ms: u64) -> f32 {
    let t = now_ms as f64 / 1000.0;
    // 0 时刻偏移为 0（首帧不会因为呼吸而比设定内径更大或更小）。
    let s = (2.0 * std::f64::consts::PI * (BREATH_HZ as f64) * t).sin();
    (BREATH_AMP_LOGICAL as f64 * s) as f32
}

/// 角度 `theta` 处的环带中心线半径（逻辑像素）。`breath` 是 [`breath_offset_logical`] 的返回值。
pub fn ring_radius_logical(style: &RingStyle, theta: f32, breath: f32) -> f32 {
    let base = (style.center_radius_logical() + breath).max(0.0);
    let lobes = style.lobes.max(0.0);
    let amp = style.amplitude.clamp(0.0, AMPLITUDE_MAX);
    if lobes == 0.0 || amp == 0.0 {
        return base;
    }
    let wave = (lobes * theta).sin();
    // 波瓣幅度按比例作用于当前半径（含呼吸），保证「相对起伏」语义与 amplitude 名字一致。
    (base * (1.0 + amp * wave)).max(0.0)
}

/// 距环带中心线 `delta`（逻辑像素，可负）处的覆盖率（0–1）。
/// 环带半宽内为 1，向外用 `aa` 带宽线性过渡——两个环带叠加时在 [`paint`] 里做 alpha 上限饱和。
pub fn band_coverage(delta: f32, half_thickness: f32, aa: f32) -> f32 {
    if !delta.is_finite() || !half_thickness.is_finite() || !aa.is_finite() {
        return 0.0;
    }
    let ht = half_thickness.max(0.0);
    let w = aa.max(0.001);
    let d = delta.abs();
    if d <= ht {
        1.0
    } else if d >= ht + w {
        0.0
    } else {
        1.0 - (d - ht) / w
    }
}

/// 波纹进度（0–1）→ 扩散半径（逻辑像素）。用 `1 - (1-p)^2` 缓出，起手快、收尾慢，
/// 与「点击即响应」的观感要求（ARCH:430 点击→波纹 ≤50ms）一致。
pub fn ripple_radius_logical(progress: f32, distance_logical: f32) -> f32 {
    if !progress.is_finite() || !distance_logical.is_finite() {
        return 0.0;
    }
    let p = progress.clamp(0.0, 1.0);
    let eased = 1.0 - (1.0 - p) * (1.0 - p);
    eased * distance_logical.max(0.0)
}

/// 波纹进度（0–1）→ 不透明度（0–1），从 [`RIPPLE_ALPHA_START`] 线性淡出。
pub fn ripple_alpha(progress: f32) -> f32 {
    if !progress.is_finite() {
        return 0.0;
    }
    let p = progress.clamp(0.0, 1.0);
    RIPPLE_ALPHA_START * (1.0 - p)
}

/// 一条活动波纹（点击时的物理坐标 + 已播进度）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RipplePaint {
    /// 相对位图中心（即当前光标）的物理像素偏移。
    pub dx_phys: f32,
    pub dy_phys: f32,
    /// 当前扩散半径（逻辑像素）。
    pub radius_logical: f32,
    /// 环带宽度（逻辑像素）。
    pub thickness_logical: f32,
    /// 抗锯齿带宽（逻辑像素）。
    pub aa_logical: f32,
    /// 不透明度（0–1）。
    pub alpha: f32,
    pub color: [u8; 4],
}

/// 一帧的绘制输入（全部已换算好，`paint` 自己不再读 settings）。
#[derive(Debug, Clone, Default)]
pub struct PaintParams<'a> {
    /// 高亮环（None = 该效果关闭）。
    pub ring: Option<RingFrame>,
    /// 活动波纹列表。
    pub ripples: &'a [RipplePaint],
    /// 逻辑 → 物理换算系数（DPI/96）。
    pub scale: f32,
}

/// 高亮环一帧的参数。
#[derive(Debug, Clone, Copy)]
pub struct RingFrame {
    pub style: RingStyle,
    /// 呼吸偏移（逻辑像素）。
    pub breath_logical: f32,
    /// 波瓣相位（弧度）。
    pub phase: f32,
}

/// 单条波纹的生命状态。
#[derive(Debug, Clone, Copy)]
pub struct Ripple {
    /// 点击瞬间的光标物理坐标。
    pub x_phys: i32,
    pub y_phys: i32,
    /// 产生时刻（循环内单调毫秒）。
    pub born_ms: u64,
}

/// 波纹集合：固定上限的环形缓冲，超出覆盖最旧一条。纯状态机，时间由调用方喂。
#[derive(Debug, Clone, Default)]
pub struct RippleSet {
    items: [Option<Ripple>; MAX_RIPPLES],
    next: usize,
}

impl RippleSet {
    /// 新波纹挤掉最旧的空位或最旧的一条（`next` 环形推进）。
    pub fn spawn(&mut self, ripple: Ripple) {
        self.items[self.next % MAX_RIPPLES] = Some(ripple);
        self.next = (self.next + 1) % MAX_RIPPLES;
    }

    pub fn clear(&mut self) {
        for slot in self.items.iter_mut() {
            *slot = None;
        }
        self.next = 0;
    }

    pub fn len(&self) -> usize {
        self.items.iter().filter(|s| s.is_some()).count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 按 `now_ms` 产出仍在寿命内的波纹（过期即回收），换算成 [`RipplePaint`]。
    /// `cursor` 是当前光标物理坐标（层中心随之移动，波纹要留在点击处）。
    pub fn advance(&mut self, now_ms: u64, style: &RippleStyle, cursor: (i32, i32)) -> Vec<RipplePaint> {
        let mut out = Vec::with_capacity(MAX_RIPPLES);
        let dur = style.duration_ms.max(1);
        for slot in self.items.iter_mut() {
            let Some(r) = *slot else { continue };
            let age = now_ms.saturating_sub(r.born_ms);
            if age > dur {
                *slot = None;
                continue;
            }
            let progress = (age as f32 / dur as f32).clamp(0.0, 1.0);
            out.push(RipplePaint {
                dx_phys: (r.x_phys - cursor.0) as f32,
                dy_phys: (r.y_phys - cursor.1) as f32,
                radius_logical: ripple_radius_logical(progress, style.distance_logical),
                thickness_logical: style.thickness_logical,
                aa_logical: AA_BASE_LOGICAL,
                alpha: ripple_alpha(progress),
                color: style.color,
            });
        }
        out
    }
}

/// 特效层边长（物理像素，奇偶无关，调用方按中心对齐）：
/// 取「环外沿」与「波纹最大外沿」的较大者 ×2，再加呼吸与抗锯齿余量，封顶 [`SIDE_MAX_LOGICAL`]。
pub fn side_logical(style: &RingStyle, ripple: Option<&RippleStyle>) -> f32 {
    let ring_out = style.center_radius_logical()
        + style.thickness_logical.max(0.0) / 2.0
        + style.center_radius_logical() * style.amplitude.clamp(0.0, AMPLITUDE_MAX)
        + BREATH_AMP_LOGICAL;
    let ripple_out = ripple.map_or(0.0, |r| r.distance_logical + r.thickness_logical / 2.0);
    let half = ring_out.max(ripple_out).max(0.0) + AA_BASE_LOGICAL * 2.0;
    (half * 2.0).min(SIDE_MAX_LOGICAL).max(1.0)
}

/// 把一帧画进预乘 BGRA 缓冲。`buf` 长度必须为 `w*h*4`（不足则按较小者裁切，绝不越界）。
/// 返回被写到的非零 alpha 像素数（单测与性能用例都用它断言「没画满屏」）。
///
/// 中心 = 光标（层中心）；`params.scale` 把逻辑像素换算成物理像素。
pub fn paint(buf: &mut [u8], w: u32, h: u32, params: &PaintParams) -> u32 {
    let (w, h) = (w as i64, h as i64);
    let need = (w as usize).saturating_mul(h as usize).saturating_mul(4);
    if buf.len() < need || w <= 0 || h <= 0 {
        return 0;
    }
    let scale = if params.scale.is_finite() && params.scale > 0.0 { params.scale } else { 1.0 };
    // 先清零：上一帧的残留必须抹掉（layered 窗的 alpha=0 区域才是透明的）。
    buf[..need].fill(0);
    let cx = (w - 1) as f32 / 2.0;
    let cy = (h - 1) as f32 / 2.0;
    let mut painted = 0u32;

    // 非有限参数在这里被挡掉（见 `RingStyle::is_paintable`）。
    if let Some(ring) = params.ring.as_ref().filter(|r| r.style.is_paintable()) {
        let st = &ring.style;
        let half_t = st.thickness_logical.max(0.0) / 2.0 * scale;
        let aa = st.aa_width_logical().max(0.0) * scale;
        // 只遍历可能命中的方框：外沿 = 中心线 + 半宽 + 波瓣幅度 + 呼吸 + 带宽。
        // 幅度上界与 `ring_radius_logical`（`:191`）用同一个 `AMPLITUDE_MAX`，别写更宽的 1.0：
        // 那只会让方框比实际画得到的半径宽，白扫一圈像素。
        let r_max = (st.center_radius_logical() + ring.breath_logical).max(0.0)
            * (1.0 + st.amplitude.clamp(0.0, AMPLITUDE_MAX))
            + st.thickness_logical.max(0.0) / 2.0
            + st.aa_width_logical()
            + BREATH_AMP_LOGICAL;
        let r_max = r_max.max(0.0) * scale;
        let x0 = (cx - r_max).max(0.0).floor() as i64;
        let x1 = (cx + r_max).min(w as f32 - 1.0).ceil() as i64;
        let y0 = (cy - r_max).max(0.0).floor() as i64;
        let y1 = (cy + r_max).min(h as f32 - 1.0).ceil() as i64;
        for py in y0..=y1 {
            let dy = py as f32 - cy;
            for px in x0..=x1 {
                let dx = px as f32 - cx;
                let r = (dx * dx + dy * dy).sqrt();
                let theta = dy.atan2(dx);
                let radius = ring_radius_logical(st, theta - ring.phase, ring.breath_logical) * scale;
                let cov = band_coverage(r - radius, half_t, aa);
                if cov <= 0.0 {
                    continue;
                }
                painted += blend_premul(&mut buf[0..need], w, px, py, st.color, cov);
            }
        }
    }

    for rp in params.ripples {
        // 同样只画几何可信的波纹；单条被污染不影响其余。
        let sane = rp.radius_logical.is_finite()
            && rp.thickness_logical.is_finite()
            && rp.thickness_logical > 0.0
            && rp.aa_logical.is_finite()
            && rp.alpha.is_finite()
            && rp.dx_phys.is_finite()
            && rp.dy_phys.is_finite();
        if !sane {
            continue;
        }
        let half_t = rp.thickness_logical.max(0.0) / 2.0 * scale;
        let aa = rp.aa_logical.max(0.0) * scale;
        let rcx = cx + rp.dx_phys;
        let rcy = cy + rp.dy_phys;
        let r_max = rp.radius_logical * scale + half_t + aa;
        let x0 = (rcx - r_max).max(0.0).floor() as i64;
        let x1 = (rcx + r_max).min(w as f32 - 1.0).ceil() as i64;
        let y0 = (rcy - r_max).max(0.0).floor() as i64;
        let y1 = (rcy + r_max).min(h as f32 - 1.0).ceil() as i64;
        if x0 > x1 || y0 > y1 {
            continue;
        }
        let rad = rp.radius_logical * scale;
        let cov_scale = rp.alpha.clamp(0.0, 1.0);
        for py in y0..=y1 {
            let dy = py as f32 - rcy;
            for px in x0..=x1 {
                let dx = px as f32 - rcx;
                let r = (dx * dx + dy * dy).sqrt();
                let cov = band_coverage(r - rad, half_t, aa) * cov_scale;
                if cov <= 0.0 {
                    continue;
                }
                painted += blend_premul(&mut buf[0..need], w, px, py, rp.color, cov);
            }
        }
    }
    painted
}

/// 把 `color × coverage` 以**预乘**方式并入缓冲（同像素叠加时 alpha 饱和到 255）。
/// 返回 1 表示写了非零 alpha。
fn blend_premul(buf: &mut [u8], w: i64, x: i64, y: i64, color: [u8; 4], coverage: f32) -> u32 {
    let a = (coverage.clamp(0.0, 1.0) * color[3] as f32).min(255.0).round() as u8;
    if a == 0 {
        return 0;
    }
    let idx = (y * w + x) as usize * 4;
    let prev_a = buf[idx + 3] as u32;
    let new_a = (prev_a + a as u32).min(255) as u8;
    if new_a == 0 {
        return 0;
    }
    // 预乘值直接相加再夹到 255：环与波纹颜色不同、alpha 也各自独立，
    // 做严格的 src-over 合成需要保留两层，v1 用「相加饱和」足够（重叠像素极少）。
    // `color` 是 RGBA（见 `parse_hex_color`），缓冲是 **BGRA**（自上而下 32bpp DIB +
    // `AC_SRC_ALPHA`），所以RGB 分量要按 `2-k` 反向下标写入；写反了默认色 `#FF9500`
    // 会渲成蓝色 `#0095FF`（OCR 批 5B 高危 1）。A 分量固定在 `idx+3`，不受影响。
    for k in 0..3 {
        let sum = buf[idx + k] as u32 + (color[2 - k] as u32 * a as u32 / 255);
        buf[idx + k] = sum.min(255) as u8;
    }
    buf[idx + 3] = new_a;
    1
}

#[cfg(test)]
#[path = "fxpaint_tests.rs"]
mod tests;
