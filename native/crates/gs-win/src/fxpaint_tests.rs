//! [`super`] 的单测：抗锯齿剖面、波瓣几何、波纹寿命、预乘位图写入。
//! 全部纯计算，无窗口、无 Win32。

use super::*;

fn style() -> RingStyle {
    RingStyle::default()
}

#[test]
/// 颜色解析：三种长度、大小写、非法输入
fn parses_hex_colors() {
    assert_eq!(parse_hex_color("#FF9500"), Some([0xFF, 0x95, 0x00, 0xFF]));
    assert_eq!(parse_hex_color("#ff9500"), Some([0xFF, 0x95, 0x00, 0xFF]));
    assert_eq!(parse_hex_color("#abc"), Some([0xAA, 0xBB, 0xCC, 0xFF]));
    // #RRGGBBAA：alpha 由颜色串决定
    assert_eq!(parse_hex_color("#FF950080"), Some([0xFF, 0x95, 0x00, 0x80]));
    assert_eq!(parse_hex_color("  #FF9500  "), Some([0xFF, 0x95, 0x00, 0xFF]));
    for bad in ["red", "", "#", "#12345", "#GGHHII", "#FF95", "#FF95001"] {
        assert_eq!(parse_hex_color(bad), None, "{bad:?} 不该被接受");
    }
}

#[test]
/// 环带剖面：带内满覆盖、带外按 aa 线性衰减到 0、非有限值归零
fn band_coverage_profile_is_monotonic() {
    assert_eq!(band_coverage(0.0, 3.0, 1.0), 1.0);
    assert_eq!(band_coverage(3.0, 3.0, 1.0), 1.0);
    assert_eq!(band_coverage(-3.0, 3.0, 1.0), 1.0);
    assert_eq!(band_coverage(4.0, 3.0, 1.0), 0.0);
    assert!((band_coverage(3.5, 3.0, 1.0) - 0.5).abs() < 1e-6);
    // 抗锯齿带内每一点都必须严格递减（软边的定义）
    let mut prev = 1.0;
    for i in 1..=10 {
        let c = band_coverage(3.0 + i as f32 * 0.1, 3.0, 1.0);
        assert!(c < prev, "覆盖率没有随距离单调下降：{c} >= {prev}");
        prev = c;
    }
    assert_eq!(band_coverage(f32::NAN, 3.0, 1.0), 0.0);
    assert_eq!(band_coverage(1.0, f32::INFINITY, 1.0), 0.0);
}

#[test]
/// 波瓣：frequency 是环上正弦个数（空间），θ=0 处不偏移，且严格按 2π/lobes 周期重复
fn lobes_are_spatial_and_periodic() {
    let st = RingStyle { amplitude: 0.18, lobes: 6.0, ..style() };
    let base = st.center_radius_logical();
    assert!((ring_radius_logical(&st, 0.0, 0.0) - base).abs() < 1e-4);
    let peak = ring_radius_logical(&st, std::f32::consts::FRAC_PI_2 / 6.0, 0.0);
    assert!((peak - base * 1.18).abs() < 1e-3, "波峰应为 +18%：{peak} vs {base}");
    let period = std::f32::consts::TAU / 6.0;
    for k in 0..6 {
        let a = ring_radius_logical(&st, 0.3 + k as f32 * period, 0.0);
        let b = ring_radius_logical(&st, 0.3, 0.0);
        assert!((a - b).abs() < 1e-3, "第 {k} 个波瓣与首瓣不等：{a} vs {b}");
    }
}

#[test]
/// lobes=0 或 amplitude=0 ⇒ 正圆（settings 允许把曲边关掉）
fn flat_when_no_lobes_or_amplitude() {
    let circle = RingStyle { lobes: 0.0, ..style() };
    let base = circle.center_radius_logical();
    for theta in [0.0f32, 0.7, 2.0, 5.0] {
        assert!((ring_radius_logical(&circle, theta, 0.0) - base).abs() < 1e-4);
    }
    let still = RingStyle { amplitude: 0.0, ..style() };
    assert!((ring_radius_logical(&still, 1.0, 0.0) - still.center_radius_logical()).abs() < 1e-4);
}

#[test]
/// 呼吸：t=0 偏移 0，四分之一个周期到 +2px，一个周期（约 3.33s）回到 0（PRD:159 3 秒一呼吸）
fn breath_offset_follows_prd_period() {
    assert_eq!(breath_offset_logical(0), 0.0);
    let quarter = (1000.0 / (4.0 * BREATH_HZ as f64)) as u64; // ≈833ms
    assert!((breath_offset_logical(quarter) - BREATH_AMP_LOGICAL).abs() < 0.02);
    let full = (1000.0 / BREATH_HZ as f64) as u64; // ≈3333ms
    assert!(breath_offset_logical(full).abs() < 0.02, "一个周期后应回到 0");
    assert!(breath_offset_logical(quarter * 3) < 0.0, "四分之三周期处应为负偏移");
    for v in [breath_offset_logical(1), breath_offset_logical(12345)] {
        assert!(v.abs() <= BREATH_AMP_LOGICAL + 1e-5);
    }
}

#[test]
/// 波纹半径缓出单调递增并夹到 distance；alpha 从起始值线性淡出到 0
fn ripple_progression_is_monotonic() {
    let st = RippleStyle::default();
    let mut prev = -1.0;
    for i in 0..=20 {
        let p = i as f32 / 20.0;
        let r = ripple_radius_logical(p, st.distance_logical);
        assert!(r > prev, "波纹半径非单调：{r} <= {prev}");
        prev = r;
    }
    assert_eq!(ripple_radius_logical(0.0, st.distance_logical), 0.0);
    assert!((ripple_radius_logical(1.0, st.distance_logical) - st.distance_logical).abs() < 1e-4);
    assert!((ripple_radius_logical(9.0, st.distance_logical) - st.distance_logical).abs() < 1e-4);
    assert_eq!(ripple_radius_logical(f32::NAN, st.distance_logical), 0.0);
    assert!((ripple_alpha(0.0) - RIPPLE_ALPHA_START).abs() < 1e-6);
    assert_eq!(ripple_alpha(1.0), 0.0);
    assert_eq!(ripple_alpha(f32::NAN), 0.0);
    assert!(ripple_alpha(0.5) > ripple_alpha(0.9));
}

#[test]
/// 层边长：环与波纹取大者，含余量；离谱参数被 SIDE_MAX_LOGICAL 夹住，绝不返回 0
fn side_is_bounded_and_positive() {
    let st = RingStyle { inner_radius_logical: 26.0, thickness_logical: 6.0, amplitude: 0.18, ..style() };
    let rp = RippleStyle::default();
    let ring_only = side_logical(&st, None);
    let both = side_logical(&st, Some(&rp));
    assert!(ring_only > 2.0 * (26.0 + 3.0), "环外沿没算进来：{ring_only}");
    assert!(both > ring_only, "波纹应把层撑大：{both} vs {ring_only}");
    let huge = RingStyle { inner_radius_logical: 5000.0, ..style() };
    assert_eq!(side_logical(&huge, Some(&rp)), SIDE_MAX_LOGICAL);
    let zero = RingStyle { inner_radius_logical: 0.0, thickness_logical: 0.0, amplitude: 0.0, ..style() };
    assert!(side_logical(&zero, None) >= 1.0);
    let neg = RingStyle { inner_radius_logical: -50.0, thickness_logical: -5.0, ..style() };
    assert!(side_logical(&neg, None) >= 1.0, "负半径不能让层尺寸为 0 或负数");
}

#[test]
/// 空参数不画任何东西，并把缓冲清零（上一帧残留必须抹掉）
fn paint_with_no_effects_clears_buffer() {
    let (w, h) = (40u32, 40u32);
    let mut buf = vec![0x7Fu8; (w * h * 4) as usize];
    let painted = paint(&mut buf, w, h, &PaintParams::default());
    assert_eq!(painted, 0);
    assert!(buf.iter().all(|b| *b == 0), "残留像素未被清零");
}

#[test]
/// 高亮环：中心是洞、环带上有像素、四角透明，且写进去的一律是合法预乘值
fn paint_ring_has_hole_band_and_transparent_corner() {
    let (w, h) = (80u32, 80u32);
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let st = RingStyle { inner_radius_logical: 10.0, thickness_logical: 4.0, amplitude: 0.0, lobes: 0.0, ..style() };
    let params = PaintParams {
        ring: Some(RingFrame { style: st, breath_logical: 0.0, phase: 0.0 }),
        ripples: &[],
        scale: 1.0,
    };
    let painted = paint(&mut buf, w, h, &params);
    assert!(painted > 0, "环没画上");
    assert!(painted < w * h, "环画满了整张位图（coverage 判断失效）：{painted}");
    let px = |x: i64, y: i64| -> (u8, u8, u8, u8) {
        let i = (y * w as i64 + x) as usize * 4;
        (buf[i], buf[i + 1], buf[i + 2], buf[i + 3])
    };
    // 中心 = (39.5, 39.5)，取整 (39,39)：内半径 10 之内应是洞
    assert_eq!(px(39, 39).3, 0, "环中心不该有像素");
    // 环带中心线半径 = 10 + 2 = 12：正右方 (39+12, 39) 应在带内
    assert!(px(51, 39).3 > 200, "环带中心线上覆盖率不足：{}", px(51, 39).3);
    // 内半径 10 之内的点（距中心 5）仍是洞
    assert_eq!(px(44, 39).3, 0, "内孔边缘漏画：{}", px(44, 39).3);
    // 四角远在环外
    for (x, y) in [(0i64, 0i64), (79, 0), (0, 79), (79, 79)] {
        assert_eq!(px(x, y).3, 0, "角上 ({x},{y}) 不该透明以外");
    }
    // 预乘不变式：每个像素的 RGB 不得超过其 alpha（否则 DWM 合成会过亮）
    for chunk in buf.chunks_exact(4) {
        let a = chunk[3] as u32;
        for c in &chunk[..3] {
            assert!(*c as u32 <= a, "非预乘像素：rgb={c} alpha={a}");
        }
    }
}

#[test]
/// 通道序：缓冲是 **BGRA**（自上而下 32bpp DIB + `AC_SRC_ALPHA`），而 `color` 是 RGBA
/// （`parse_hex_color` 的产出）。写反了默认橙 `#FF9500` 会渲成蓝 `#0095FF`，上面那条
/// 「rgb ≤ alpha」的不变式照样成立，抓不到——只能直接点字节序（OCR 批 5B 高危 1）。
fn buffer_bytes_are_bgra_order() {
    let (w, h) = (80u32, 80u32);
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let st = RingStyle {
        inner_radius_logical: 10.0,
        thickness_logical: 4.0,
        amplitude: 0.0,
        lobes: 0.0,
        color: DEFAULT_COLOR,
        ..style()
    };
    let params = PaintParams {
        ring: Some(RingFrame { style: st, breath_logical: 0.0, phase: 0.0 }),
        ripples: &[],
        scale: 1.0,
    };
    assert!(paint(&mut buf, w, h, &params) > 0, "环没画上");
    // 环带中心线上的点（见上一条用例的取样）：alpha 满，橙 = 红高绿中蓝零
    let i = (39i64 * w as i64 + 51) as usize * 4;
    let (b, g, r, a) = (buf[i], buf[i + 1], buf[i + 2], buf[i + 3]);
    assert!(a > 200, "取样点不在环带上：alpha={a}");
    assert!(r > 200, "红通道应是主色：r={r}");
    assert!(b < 30, "蓝通道应接近 0，实得 b={b}（RGB/BGR 写反）");
    assert!(g > 100 && g < r, "绿通道应居中：g={g} r={r}");
}

#[test]
/// DPI：150% 下环半径按 scale 外移，同一点在 100% 是洞、150% 落在带内
fn paint_scales_with_dpi() {
    let (w, h) = (120u32, 120u32);
    let st = RingStyle { inner_radius_logical: 10.0, thickness_logical: 3.0, amplitude: 0.0, lobes: 0.0, ..style() };
    let frame = RingFrame { style: st, breath_logical: 0.0, phase: 0.0 };
    let at = |scale: f32, r_logical: i64| -> u8 {
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let p = PaintParams { ring: Some(frame.clone()), ripples: &[], scale };
        paint(&mut buf, w, h, &p);
        let i = ((h as i64 / 2) * w as i64 + (w as i64 / 2) + r_logical) as usize * 4;
        buf[i + 3]
    };
    // 中心线：100% = 11.5px，150% = 17.25px
    assert!(at(1.0, 11) > 200, "100% 时 11px 处应在环带内");
    assert_eq!(at(1.0, 17), 0, "100% 时 17px 处已出环带");
    assert!(at(1.5, 17) > 200, "150% 时 17px 处应在环带内");
}

#[test]
/// 波纹按点击点画（不跟着光标跑）：层中心偏移 (-20,0) 时，环带落在 x-20 处
fn ripple_stays_at_click_point() {
    let (w, h) = (100u32, 100u32);
    let rp = RipplePaint {
        dx_phys: -20.0,
        dy_phys: 0.0,
        radius_logical: 18.0,
        thickness_logical: 3.0,
        aa_logical: 1.0,
        alpha: 0.5,
        color: [0xFF, 0x95, 0x00, 0xFF],
    };
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let params = PaintParams { ring: None, ripples: &[rp], scale: 1.0 };
    let painted = paint(&mut buf, w, h, &params);
    assert!(painted > 0);
    let alpha_at = |x: i64, y: i64| -> u8 {
        let i = (y * w as i64 + x) as usize * 4;
        buf[i + 3]
    };
    let cy = (h as i64 - 1) / 2;
    // 波纹中心 = 50-20 = 30；半径 18 ⇒ x=12 处命中；x=50（层中心）处应为空
    assert!(alpha_at(12, cy) > 0, "点击点侧的波纹环带没画上：{}", alpha_at(12, cy));
    assert_eq!(alpha_at(50, cy), 0, "波纹错位在层中心（没按 dx 偏移）");
    // alpha 0.5 ⇒ 单像素预乘值不超过 128（RIPPLE_ALPHA_START 已在上游夹过，这里核对不溢出）
    for chunk in buf.chunks_exact(4) {
        assert!(chunk[3] <= 128, "波纹 alpha 未被起始不透明度夹住：{}", chunk[3]);
    }
}

#[test]
/// 环与波纹重叠时 alpha 饱和到 255 而不是回绕
fn overlap_saturates_instead_of_wrapping() {
    let (w, h) = (60u32, 60u32);
    let st = RingStyle { inner_radius_logical: 8.0, thickness_logical: 6.0, amplitude: 0.0, lobes: 0.0, color: [0xFF, 0xFF, 0xFF, 0xFF], ..style() };
    let rp = RipplePaint {
        dx_phys: 0.0,
        dy_phys: 0.0,
        radius_logical: 11.0,
        thickness_logical: 6.0,
        aa_logical: 1.0,
        alpha: 1.0,
        color: [0xFF, 0xFF, 0xFF, 0xFF],
    };
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let params = PaintParams {
        ring: Some(RingFrame { style: st, breath_logical: 0.0, phase: 0.0 }),
        ripples: &[rp],
        scale: 1.0,
    };
    paint(&mut buf, w, h, &params);
    let i = ((h as i64 / 2) * w as i64 + (w as i64 / 2) + 11) as usize * 4;
    assert_eq!(buf[i + 3], 255, "环与波纹同点重叠应饱和到 255，不得回绕变透明：{}", buf[i + 3]);
    assert_eq!(buf[i], 255, "预乘蓝通道也该满值");
    for chunk in buf.chunks_exact(4) {
        assert!(chunk[..3].iter().all(|c| *c <= chunk[3]), "叠加后不再是合法预乘值：{chunk:?}");
    }
}

#[test]
/// 缓冲太小 / 尺寸为 0 / scale 非有限 ⇒ 安全返回，不越界不 panic
fn guards_against_bad_buffers_and_scale() {
    let mut tiny = vec![0u8; 10];
    assert_eq!(paint(&mut tiny, 40, 40, &PaintParams::default()), 0);
    let mut empty: Vec<u8> = Vec::new();
    assert_eq!(paint(&mut empty, 0, 0, &PaintParams::default()), 0);
    // 小环（中心线半径 5）才落得进 20×20 的缓冲；默认 26 逻辑像素的环整条在画外，
    // 那样测的是「画不满屏」而不是「scale 非法回落」。
    let st = RingStyle {
        inner_radius_logical: 4.0,
        thickness_logical: 2.0,
        amplitude: 0.0,
        lobes: 0.0,
        ..style()
    };
    let mut buf = vec![0u8; (20 * 20 * 4) as usize];
    for scale in [f32::NAN, -1.0, 0.0] {
        let p = PaintParams {
            ring: Some(RingFrame { style: st, breath_logical: 0.0, phase: 0.0 }),
            ripples: &[],
            scale,
        };
        let n = paint(&mut buf, 20, 20, &p);
        assert!(n > 0, "scale={scale} 非法时应回落 1.0 并仍画上环");
    }
}

#[test]
/// 非有限参数（NaN 半径/幅度）不得污染位图或 panic
fn non_finite_style_inputs_are_inert() {
    let mut buf = vec![0u8; (40 * 40 * 4) as usize];
    let st = RingStyle {
        inner_radius_logical: f32::NAN,
        thickness_logical: 6.0,
        amplitude: f32::NAN,
        lobes: f32::NAN,
        smoothness: f32::NAN,
        color: DEFAULT_COLOR,
    };
    let p = PaintParams {
        ring: Some(RingFrame { style: st, breath_logical: 0.0, phase: 0.0 }),
        ripples: &[],
        scale: 1.0,
    };
    let n = paint(&mut buf, 40, 40, &p);
    assert_eq!(n, 0, "非法样式不该画出东西（半径归 0 且带宽为正时应整体落在中心线上）");
    assert!(buf.iter().all(|b| *b == 0));
}

#[test]
/// 波纹集合：上限 4 条、超出覆盖最旧、过期自动回收、偏移相对当前光标
fn ripple_set_lifecycle() {
    let mut set = RippleSet::default();
    assert!(set.is_empty());
    for i in 0..MAX_RIPPLES {
        set.spawn(Ripple { x_phys: i as i32, y_phys: 0, born_ms: 100 * i as u64 });
    }
    assert_eq!(set.len(), MAX_RIPPLES);
    // 第 5 条挤掉最旧的一条（born=0）
    set.spawn(Ripple { x_phys: 99, y_phys: 0, born_ms: 400 });
    assert_eq!(set.len(), MAX_RIPPLES);
    let st = RippleStyle::default();
    let live = set.advance(500, &st, (99, 0));
    assert_eq!(live.len(), MAX_RIPPLES, "500ms 时 100/200/300/400 四条仍在寿命内");
    assert!(live.iter().any(|r| r.dx_phys == 0.0), "最新的应在光标位置（dx=0）");
    // 全部过期后再推进 ⇒ 清空
    let gone = set.advance(10_000, &st, (0, 0));
    assert!(gone.is_empty());
    assert_eq!(set.len(), 0);
}

#[test]
/// 波纹进度换算：age=0 半径 0、半程 alpha ≈ 起始一半、过期即从列表消失
fn ripple_advance_maps_progress() {
    let mut set = RippleSet::default();
    set.spawn(Ripple { x_phys: 10, y_phys: -6, born_ms: 1000 });
    let st = RippleStyle::default();
    let half = set.advance(1000 + st.duration_ms / 2, &st, (0, 0)).remove(0);
    assert_eq!(half.dx_phys, 10.0);
    assert_eq!(half.dy_phys, -6.0);
    assert!(half.radius_logical > 0.0 && half.radius_logical < st.distance_logical);
    assert!((half.alpha - RIPPLE_ALPHA_START / 2.0).abs() < 0.05, "半程 alpha={}", half.alpha);
    let last = set.advance(1000 + st.duration_ms, &st, (0, 0)).remove(0);
    assert_eq!(last.alpha, 0.0);
    assert!((last.radius_logical - st.distance_logical).abs() < 1e-3);
    assert!(set.advance(1000 + st.duration_ms + 1, &st, (0, 0)).is_empty(), "寿命外必须回收");
}

#[test]
/// 几何字段被污染（NaN/Inf/零负环宽）⇒ 整条不画，绝不退化成中心圆点
fn unpaintable_styles_draw_nothing() {
    assert!(RingStyle::default().is_paintable());
    let cases = [
        RingStyle { inner_radius_logical: f32::NAN, ..style() },
        RingStyle { inner_radius_logical: f32::INFINITY, ..style() },
        RingStyle { thickness_logical: f32::NAN, ..style() },
        RingStyle { thickness_logical: 0.0, ..style() },
        RingStyle { thickness_logical: -3.0, ..style() },
        RingStyle { amplitude: f32::NAN, ..style() },
        RingStyle { lobes: f32::NAN, ..style() },
        RingStyle { smoothness: f32::NAN, ..style() },
    ];
    for (i, st) in cases.iter().enumerate() {
        assert!(!st.is_paintable(), "第 {i} 项本该判为不可画：{st:?}");
        let mut buf = vec![0xABu8; (40 * 40 * 4) as usize];
        let p = PaintParams {
            ring: Some(RingFrame { style: *st, breath_logical: 0.0, phase: 0.0 }),
            ripples: &[],
            scale: 1.0,
        };
        assert_eq!(paint(&mut buf, 40, 40, &p), 0, "第 {i} 项不该画出像素");
        assert!(buf.iter().all(|b| *b == 0), "第 {i} 项没把缓冲清零（残留会留在屏幕上）");
    }
}

#[test]
/// 单条波纹参数非法只屏蔽它自己，同帧其余波纹照常画
fn bad_ripple_is_skipped_but_others_paint() {
    let good = RipplePaint {
        dx_phys: 0.0,
        dy_phys: 0.0,
        radius_logical: 20.0,
        thickness_logical: 3.0,
        aa_logical: 1.0,
        alpha: 0.5,
        color: [0xFF, 0x95, 0x00, 0xFF],
    };
    let bad = RipplePaint { radius_logical: f32::NAN, ..good };
    let mut buf = vec![0u8; (80 * 80 * 4) as usize];
    let p = PaintParams { ring: None, ripples: &[bad, good], scale: 1.0 };
    assert!(paint(&mut buf, 80, 80, &p) > 0, "合法那条应被画上");
    let mut buf2 = vec![0u8; (80 * 80 * 4) as usize];
    let p2 = PaintParams { ring: None, ripples: &[bad], scale: 1.0 };
    assert_eq!(paint(&mut buf2, 80, 80, &p2), 0, "只剩非法那条时应什么都不画");
}
