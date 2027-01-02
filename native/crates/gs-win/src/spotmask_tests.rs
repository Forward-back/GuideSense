//! `spotmask.rs` 的单测（纯计算，无需桌面会话）：压暗填充、洞的形状、软边单调性、
//! 预乘不变式、边界（洞出屏、尺寸非法、dim=0）。

use super::*;

fn buf(w: u32, h: u32) -> Vec<u8> {
    vec![7u8; (w as usize) * (h as usize) * 4]
}

fn alpha(b: &[u8], w: usize, x: usize, y: usize) -> u8 {
    b[(y * w + x) * 4 + 3]
}

#[test]
/// 尺寸或缓冲非法时一律回 0 且不写内存（防越界写）
fn rejects_bad_geometry() {
    let mut b = buf(4, 4);
    let p = MaskParams { center: (2.0, 2.0), radius_phys: 1.0, feather_phys: 0.0, dim_alpha: 128, shape: None };
    assert_eq!(paint_mask(&mut b, 0, 4, &p), 0);
    assert_eq!(paint_mask(&mut b, 4, 0, &p), 0);
    let mut short = vec![0u8; 3];
    assert_eq!(paint_mask(&mut short, 4, 4, &p), 0);
    assert!(b.iter().all(|&v| v == 7), "非法调用不得写缓冲");
}

#[test]
/// dim=0 等于没开聚光：整幅透明，不留脏像素
fn zero_dim_clears_everything() {
    let mut b = buf(6, 6);
    let p = MaskParams { center: (3.0, 3.0), radius_phys: 2.0, feather_phys: 0.0, dim_alpha: 0, shape: None };
    assert_eq!(paint_mask(&mut b, 6, 6, &p), 0);
    assert!(b.iter().all(|&v| v == 0));
}

#[test]
/// 无洞（半径非法）时整幅按 dim 压暗；颜色分量恒 0 = 预乘黑
fn full_dim_when_radius_invalid() {
    let mut b = buf(5, 5);
    let p = MaskParams { center: (2.0, 2.0), radius_phys: 0.0, feather_phys: 0.0, dim_alpha: 200, shape: None };
    let n = paint_mask(&mut b, 5, 5, &p);
    assert_eq!(n, 25);
    for px in b.chunks_exact(4) {
        assert_eq!((&px[0], &px[1], &px[2]), (&0, &0, &0), "压暗必须是纯黑（预乘后 rgb=0）");
        assert_eq!(px[3], 200);
    }
}

#[test]
/// 圆洞：中心完全透明、四角保持压暗，边界外不出现「比 dim 更暗」的像素
fn circle_hole_is_transparent_at_centre_and_dim_at_corners() {
    let w = 32u32;
    let h = 32u32;
    let mut b = buf(w, h);
    let p = MaskParams {
        center: (16.0, 16.0),
        radius_phys: 6.0,
        feather_phys: 0.0,
        dim_alpha: 200,
        shape: None,
    };
    let n = paint_mask(&mut b, w, h, &p);
    let wi = w as usize;
    assert_eq!(alpha(&b, wi, 16, 16), 0, "洞心要完全透明");
    assert_eq!(alpha(&b, wi, 0, 0), 200, "四角保持压暗");
    assert_eq!(alpha(&b, wi, 31, 31), 200);
    assert!(n < w * h, "洞内像素不该计数：{n}");
    assert!(n > w * h / 2, "压暗区应占多数：{n}");
    for px in b.chunks_exact(4) {
        assert!(px[3] <= 200, "压暗不得超过请求值：{}", px[3]);
    }
}

#[test]
/// 软边：沿 +x 方向的 alpha 剖面必须单调不升（中心透明 → 边缘压暗），
/// 且过渡带内出现严格下降（不是 1 位硬边）——这就是「8 位 alpha 软边」的机器可证部分。
fn feather_produces_a_monotonic_gradient() {
    let w = 48u32;
    let h = 48u32;
    let mut b = buf(w, h);
    let p = MaskParams {
        center: (24.0, 24.0),
        radius_phys: 8.0,
        feather_phys: 8.0,
        dim_alpha: 220,
        shape: None,
    };
    paint_mask(&mut b, w, h, &p);
    let wi = w as usize;
    let mut prev = alpha(&b, wi, 24, 24);
    assert_eq!(prev, 0);
    let mut strict = 0;
    for x in 25..48 {
        let a = alpha(&b, wi, x, 24);
        assert!(a >= prev, "剖面在 x={x} 处回升：{a} > {prev}");
        if a > prev {
            strict += 1;
        }
        prev = a;
    }
    assert!(strict >= 3, "过渡带太窄（{strict} 级），软边没生效：剖面 {:?}", profile(&b, wi));
    assert_eq!(prev, 220, "洞外要回到满压暗");
}

fn profile(b: &[u8], wi: usize) -> Vec<u8> {
    (20..48).map(|x| alpha(b, wi, x, 24)).collect()
}

#[test]
/// 多边形洞（菱形顶点）：中心透明、顶点外接方的四角仍压暗；
/// 顶点不足 3 个时回落到圆（不能画出一个空洞，静默等于坏）
fn polygon_hole_and_degenerate_fallback() {
    let w = 40u32;
    let h = 40u32;
    let diamond: Vec<(f32, f32)> = vec![(20.0, 6.0), (34.0, 20.0), (20.0, 34.0), (6.0, 20.0)];
    let mut b = buf(w, h);
    let p = MaskParams {
        center: (20.0, 20.0),
        radius_phys: 14.0,
        feather_phys: 0.0,
        dim_alpha: 180,
        shape: Some(&diamond),
    };
    paint_mask(&mut b, w, h, &p);
    let wi = w as usize;
    assert_eq!(alpha(&b, wi, 20, 20), 0, "菱形中心要透明");
    assert_eq!(alpha(&b, wi, 1, 1), 180, "菱形外接方角落仍压暗");
    assert_eq!(alpha(&b, wi, 20, 2), 180, "菱形上方顶点外仍压暗");

    let mut b2 = buf(w, h);
    let two: Vec<(f32, f32)> = vec![(20.0, 10.0), (30.0, 30.0)];
    let p2 = MaskParams {
        center: (20.0, 20.0),
        radius_phys: 8.0,
        feather_phys: 0.0,
        dim_alpha: 180,
        shape: Some(&two),
    };
    paint_mask(&mut b2, w, h, &p2);
    assert_eq!(alpha(&b2, wi, 20, 20), 0, "退化顶点表要回落成圆洞，不能空挖");
}

#[test]
/// 洞整块在画面外（光标甩到别块显示器时的过渡拍）：保持满幅压暗，不 panic、不越界写
fn hole_offscreen_keeps_full_dim() {
    let w = 24u32;
    let h = 24u32;
    let mut b = buf(w, h);
    let p = MaskParams {
        center: (400.0, -300.0),
        radius_phys: 10.0,
        feather_phys: 6.0,
        dim_alpha: 150,
        shape: None,
    };
    let n = paint_mask(&mut b, w, h, &p);
    assert_eq!(n, w * h, "洞在屏外时整幅都是压暗区");
    let wi = w as usize;
    for y in 0..h as usize {
        for x in 0..w as usize {
            assert_eq!(alpha(&b, wi, x, y), 150, "({x},{y}) 应保持满压暗");
        }
    }
}

#[test]
/// 样式夹取：越界回落区间端点，非有限值（NaN/inf）回落默认——脏参数不得做出全屏透明或全黑
fn style_clamps() {
    let s = SpotStyle { radius_logical: f32::NAN, dim: 9.0, feather_logical: -5.0 };
    let c = s.clamped();
    assert_eq!(c.radius_logical, SPOT_RADIUS_DEFAULT, "NaN 回落默认半径");
    assert_eq!(c.dim, SPOT_DIM_MAX);
    assert_eq!(c.feather_logical, SPOT_FEATHER_MIN);
    let n = SpotStyle { radius_logical: 1e9, dim: f32::NEG_INFINITY, feather_logical: 1e9 };
    let n = n.clamped();
    assert_eq!(n.radius_logical, SPOT_RADIUS_MAX);
    assert_eq!(n.dim, SPOT_DIM_DEFAULT);
    assert_eq!(n.feather_logical, SPOT_FEATHER_MAX);
    assert_eq!(SpotStyle::default().reach_logical(), SPOT_RADIUS_DEFAULT + SPOT_FEATHER_DEFAULT);
}

#[test]
/// 顶点全同（包围盒退化，面积为 0）时必须**回落圆**，不能走进扫描线分支把洞彻底吞掉。
/// OCR 批 5C C2 中危 6：原判据只看「点数 ≥3」，与 `hole_box` 承诺的「按圆处理」分叉——
/// 共线/全同顶点求不出一行交点 ⇒ 网格全 0 ⇒ 整屏全暗，聚光看起来像「黑屏」。
fn degenerate_vertices_fall_back_to_circle() {
    let (w, h) = (40u32, 40u32);
    let mut b = buf(w, h);
    let same: Vec<(f32, f32)> = vec![(20.0, 20.0), (20.0, 20.0), (20.0, 20.0)];
    let p = MaskParams {
        center: (20.0, 20.0),
        radius_phys: 8.0,
        feather_phys: 0.0,
        dim_alpha: 180,
        shape: Some(&same),
    };
    let n = paint_mask(&mut b, w, h, &p);
    assert_eq!(alpha(&b, w as usize, 20, 20), 0, "退化顶点表应回落成圆洞，不能空挖");
    assert!(n < w * h, "退化顶点表不该让整屏全暗：{n}/{}", w * h);
}

#[test]
/// 跨度整段在网格左侧（形状伸出层外）时不得把第 0 列点亮。OCR 批 5C C2 中危 7：
/// 原实现 `(pair[1]-origin.0).max(0.0)` 把 start/end 双双夹成 0 ⇒ 屏幕最左列出现一条
/// alpha=0 的亮线，软边时被 `box_blur` 摊成一条亮带。
/// 构造：L 形——上横 `y∈[5,15]` 铺满 `x∈[-40,40]`（包围盒因此跨过层左缘，洞不会被判为屏外），
/// 竖笔 `y∈[15,40]` 只在 `x∈[-40,-5]`，即竖笔那些行的**全部**交点都在 x<0。
fn span_left_of_grid_does_not_light_first_column() {
    let (w, h) = (48u32, 48u32);
    let pts: Vec<(f32, f32)> = vec![
        (-40.0, 5.0),
        (40.0, 5.0),
        (40.0, 15.0),
        (-5.0, 15.0),
        (-5.0, 40.0),
        (-40.0, 40.0),
    ];
    let mut b = buf(w, h);
    let p = MaskParams {
        center: (0.0, 20.0),
        radius_phys: 16.0,
        feather_phys: 0.0,
        dim_alpha: 200,
        shape: Some(&pts),
    };
    paint_mask(&mut b, w, h, &p);
    let wi = w as usize;
    // 竖笔段（屏坐标 y∈(15,40)）：跨度 [-40,-5] 整体在层左缘之外 ⇒ 第 0 列必须保持压暗。
    for y in 16..34 {
        assert_eq!(alpha(&b, wi, 0, y), 200, "第 0 列第 {y} 行在洞外，不该被夹取错误点亮");
    }
    // 上横段（屏坐标 y∈(5,15)）：跨度 [-40,40] 覆盖第 0 列，确实该挖开（证明走的是多边形分支）。
    for y in 6..13 {
        assert_eq!(alpha(&b, wi, 0, y), 0, "上横段第 {y} 行应在洞内");
    }
}

#[test]
/// 盒式模糊保持极值（全 255 不变、全 0 不变），且把硬边台阶摊开成中间值
fn blur_keeps_extremes_and_spreads_edges() {
    let gw = 16;
    let gh = 4;
    let mut hard = vec![0u8; gw * gh];
    for y in 0..gh {
        for x in 0..gw {
            hard[y * gw + x] = if x < 8 { 255 } else { 0 };
        }
    }
    let mut g = hard.clone();
    box_blur(&mut g, gw, gh, 2);
    assert_eq!(g[3 * gw + 0], 255, "远离边界的实心区要保持满值");
    assert_eq!(g[3 * gw + 15], 0, "远离边界的外侧要保持 0");
    assert!(g[3 * gw + 8] > 0 && g[3 * gw + 8] < 255, "台阶处必须出现中间值：{}", g[3 * gw + 8]);

    let mut all = vec![255u8; gw * gh];
    box_blur(&mut all, gw, gh, 3);
    assert!(all.iter().all(|&v| v == 255), "全域 255 模糊后不得衰减：{}", all[0]);
    let none = vec![0u8; gw * gh];
    let mut none = none;
    box_blur(&mut none, gw, gh, 3);
    assert!(none.iter().all(|&v| v == 0));
}

#[test]
/// 预乘不变式：任意像素的 rgb 分量都 ≤ alpha（黑压暗天然满足，但改动颜色时必须仍然成立）
fn premultiplied_invariant_holds() {
    let mut b = buf(40, 24);
    let p = MaskParams {
        center: (20.0, 12.0),
        radius_phys: 7.0,
        feather_phys: 5.0,
        dim_alpha: 210,
        shape: None,
    };
    paint_mask(&mut b, 40, 24, &p);
    for px in b.chunks_exact(4) {
        assert!(px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3], "非预乘像素：{px:?}");
    }
}

/// 性能基线（手工跑，非门禁）：整屏遮罩单帧成本。批 5C 的 4K 成本口径就按这条测。
/// 用法：`cargo test --manifest-path native/Cargo.toml -p gs-win -- --ignored --nocapture`
#[test]
#[ignore]
fn bench_fullscreen_paint() {
    for (w, h) in [(1920u32, 1080u32), (3840u32, 2160u32)] {
        let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
        let mut scratch = MaskScratch::new();
        let diamond: Vec<(f32, f32)> = vec![];
        let p = MaskParams {
            center: (w as f32 * 0.5, h as f32 * 0.5),
            radius_phys: 200.0,
            feather_phys: 40.0,
            dim_alpha: 190,
            shape: None,
        };
        // 预热一次让分配落地。
        paint_mask_with(&mut buf, w, h, &p, &mut scratch);
        let t = std::time::Instant::now();
        const N: u32 = 100;
        for i in 0..N {
            let q = MaskParams {
                center: (
                    w as f32 * 0.5 + (i as f32) * 3.0,
                    h as f32 * 0.5 + (i as f32) * 2.0,
                ),
                radius_phys: p.radius_phys,
                feather_phys: p.feather_phys,
                dim_alpha: p.dim_alpha,
                shape: p.shape,
            };
            paint_mask_with(&mut buf, w, h, &q, &mut scratch);
        }
        let per = t.elapsed().as_micros() as f64 / N as f64;
        eprintln!("{w}x{h}: 单帧 {per:.0}µs（16ms 预算占用 {:.1}%，33ms 占用 {:.1}%）", per / 16000.0 * 100.0, per / 33000.0 * 100.0);
        let _ = &diamond;
    }
}

/// 跨帧复用暂存必须与「每次新分配」逐像素一致，且**上一帧留下的脏数据不得渗进本帧**：
/// `SpotLayer` 把 `MaskScratch` 存在层里反复用（每帧新分配在最坏半径下约 14MB，违反热路径
/// 不分配），这条就是它的安全前提。这里先把暂存撑大并填满非零，再画一帧带软边的多边形洞。
#[test]
fn scratch_reuse_matches_fresh_allocation() {
    let w = 96u32;
    let h = 72u32;
    let diamond: Vec<(f32, f32)> = vec![(48.0, 12.0), (78.0, 36.0), (48.0, 60.0), (18.0, 36.0)];
    let p = MaskParams {
        center: (48.0, 36.0),
        radius_phys: 24.0,
        feather_phys: 9.0,
        dim_alpha: 190,
        shape: Some(&diamond),
    };

    let mut fresh = buf(w, h);
    let n0 = paint_mask(&mut fresh, w, h, &p);

    let mut scratch = MaskScratch::default();
    scratch.grid.resize(256 * 256, 0xA5);
    scratch.tmp.resize(64 * 64, 0x5A);
    let mut reused = buf(w, h);
    let n1 = paint_mask_with(&mut reused, w, h, &p, &mut scratch);

    assert_eq!(n0, n1, "两条路径提交的像素数必须一致");
    assert_eq!(fresh, reused, "复用暂存改变了画面（脏数据渗漏）");
}
