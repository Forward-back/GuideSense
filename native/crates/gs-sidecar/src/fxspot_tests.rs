//! `fxspot` 单测：只测**决策**，不弹真层窗。
//!
//! 上屏路径（`SpotLayer::open` / `paint`）需要桌面会话，留给活体项（`docs/04-进度记录.md`
//! 未验证清单：聚光观感、4K 成本）。这里覆盖的是会静默出错的部分：指纹判等、顶点表缓存、
//! 形状降级说明、限频让行。

use super::*;
use gs_protocol::messages::{ShapeKind, ShapeSpec};

fn spec(kind: ShapeKind, vertices: Vec<f32>) -> ShapeSpec {
    ShapeSpec {
        kind,
        corner_radius_logical: 0.0,
        star_points: 5,
        star_inner_ratio: 0.5,
        vertices,
    }
}

#[test]
/// 指纹是「要不要整幅重传」的唯一依据：四个输入任一变化都必须体现为不相等。
fn fingerprint_tracks_every_visible_input() {
    let mon: Bounds = [0, 0, 1920, 1080];
    let base = Fingerprint {
        cursor: (300, 400),
        monitor: mon,
        radius_phys: 200,
        feather_phys: 40,
        dim_alpha: 140,
        shape_gen: 3,
    };
    assert_eq!(base, base);
    assert_ne!(
        Fingerprint {
            cursor: (301, 400),
            ..base
        },
        base,
        "光标移动要重画"
    );
    assert_ne!(
        Fingerprint {
            radius_phys: 201,
            ..base
        },
        base
    );
    assert_ne!(
        Fingerprint {
            feather_phys: 39,
            ..base
        },
        base
    );
    assert_ne!(
        Fingerprint {
            dim_alpha: 141,
            ..base
        },
        base
    );
    assert_ne!(
        Fingerprint {
            shape_gen: 4,
            ..base
        },
        base,
        "换形状必须重画"
    );
    assert_ne!(
        Fingerprint {
            monitor: [0, 0, 2560, 1440],
            ..base
        },
        base,
        "换显示器要重画"
    );
}

#[test]
/// 关层要清掉全部缓存态：形状顶点、显示器记忆、限频位、退避计数。
/// 漏清任何一项都会让「重新开启聚光」的第一帧沿用旧状态（表现为形状或位置错一拍）。
fn close_clears_all_cached_state() {
    let mut painter = SpotPainter::default();
    painter.local = vec![(1.0, 2.0), (3.0, 4.0)];
    painter.local_key = Some((1, 200, 96));
    painter.abs = vec![(9.0, 9.0)];
    painter.monitor = Some([0, 0, 1920, 1080]);
    painter.last = Some(Fingerprint {
        cursor: (1, 1),
        monitor: [0, 0, 1920, 1080],
        radius_phys: 10,
        feather_phys: 5,
        dim_alpha: 100,
        shape_gen: 1,
    });
    painter.fails = 3;
    painter.stalled_gen = Some(7);
    painter.last_submit = Some(Instant::now());
    painter.close();
    assert!(painter.local.is_empty() && painter.abs.is_empty());
    assert_eq!(painter.local_key, None);
    assert_eq!(painter.monitor, None);
    assert!(painter.last.is_none());
    assert_eq!(painter.fails, 0);
    assert_eq!(painter.stalled_gen, None);
    assert!(painter.last_submit.is_none());
    assert!(!painter.is_up());
}

#[test]
/// 顶点表按「形状代际 + 半径」缓存：同键复用，键变了才重算。
fn vertex_cache_keyed_by_shape_and_radius() {
    let mut painter = SpotPainter::default();
    painter.rebuild_local(Some(&spec(ShapeKind::Heart, Vec::new())), 200, 96);
    let n = painter.local.len();
    assert!(n >= 3, "心形应给出顶点表，实际 {n} 个");
    // 同一形状换算两次结果必须一致（缓存命中路径与未命中路径同值，否则尺寸变化时会跳形）。
    let first = painter.local.clone();
    painter.rebuild_local(Some(&spec(ShapeKind::Heart, Vec::new())), 400, 96);
    assert_eq!(
        painter.local.len(),
        first.len(),
        "半径变化只缩放坐标，点数不该变"
    );
    // `rebuild_local` 收的是**半径**，外接方边长 = 2r：这里 r=400 ⇒ 顶点落在 0..=800。
    assert!(
        painter
            .local
            .iter()
            .all(|(x, y)| (0.0..=800.0).contains(x) && (0.0..=800.0).contains(y)),
        "顶点必须落在 2r 外接方内"
    );
    assert!(
        painter.local.iter().any(|(x, _)| *x > 400.0),
        "半径翻倍后形状要真的变大，不能仍是旧尺寸"
    );
}

#[test]
/// 不可用的形状（少于 3 个顶点）不能留下空顶点表而不吭声——空表 = 回落圆，
/// 用户看到圆却以为自己画的是多边形。必须有一条 `take_note` 可取的诊断。
fn degenerate_shape_reports_a_note_and_falls_back_to_circle() {
    let mut painter = SpotPainter::default();
    painter.rebuild_local(
        Some(&spec(ShapeKind::Polygon, vec![0.0, 0.0, 1.0, 1.0])),
        200,
        96,
    );
    assert!(
        painter.local.is_empty(),
        "退化多边形应回空表（由 spotmask 画圆）"
    );
    let note = painter.take_note().expect("退化必须有诊断");
    assert!(
        painter.take_note().is_none(),
        "一条诊断只取一次，不得每帧重复刷"
    );
    assert!(
        note.contains("顶点") || note.contains("失败"),
        "文案不贴合：{note}"
    );
}

#[test]
/// `None`（`shape.set{shape:null}`）= 明确回默认圆：清空顶点表且不报错。
fn null_shape_means_default_circle() {
    let mut painter = SpotPainter::default();
    painter.rebuild_local(Some(&spec(ShapeKind::Star, Vec::new())), 200, 96);
    assert!(!painter.local.is_empty());
    painter.rebuild_local(None, 200, 96);
    assert!(
        painter.local.is_empty(),
        "回默认圆走 spotmask 的圆分支，不该留旧顶点"
    );
    assert!(painter.take_note().is_none(), "回默认是正常语义，不是错误");
}

#[test]
/// 限频常量落在「≤30fps」这一档：太短等于没限，太长会被肉眼看出拖影。
fn submit_interval_is_capped_at_30fps() {
    assert!(
        SPOT_MIN_SUBMIT >= Duration::from_millis(30)
            && SPOT_MIN_SUBMIT <= Duration::from_millis(40),
        "聚光限频应约 33ms，实际 {SPOT_MIN_SUBMIT:?}"
    );
}

#[test]
/// 样式默认值与 `spotmask` 的夹紧区间一致（这里传的是 JSON，越界由 `fxstyle` 夹，
/// 但 `SpotStyle::clamped` 还得再兜一次 NaN，两道都要在）。
fn style_defaults_are_within_clamp_band() {
    let d = SpotStyle::default();
    assert_eq!(d, SpotStyle::default().clamped());
    let nan = SpotStyle {
        radius_logical: f32::NAN,
        dim: f32::NAN,
        feather_logical: f32::NAN,
    };
    assert_eq!(nan.clamped(), d, "NaN 应整体回落默认");
}

#[test]
/// 带内落位标记只在**真的落位成功**后才消失：层还没建起来（只开聚光、或建层退避中）时
/// `place_below` 回 false，此时待办必须留着，否则「压暗盖住环」会一路挂到下次首帧
/// ——`fxloop.rs` 的重试全靠这条（OCR 批 5C C2 中危 3）。
fn band_stays_pending_until_placement_succeeds() {
    let mut painter = SpotPainter::default();
    painter.fresh = true;
    assert!(painter.band_pending());
    assert!(
        !painter.place_below(HWND(std::ptr::null_mut())),
        "没有层就谈不上落位"
    );
    assert!(painter.band_pending(), "落位没成功不得清待办");
    painter.mark_placed();
    assert!(!painter.band_pending());
}

#[test]
/// 形状与代际必须成对读写（OCR 批 5C C2）。写侧按 `i` 交替写「多边形 / 回默认圆」并各递增
/// 一次代际，于是 `shape` 是 `gen` 的纯函数。若读侧能交出 (旧形状, 新代际) 这种从未写下过
/// 的组合，调用方就会按新代际缓存旧顶点表——那次形状变更永久漏更新。
fn spot_shape_and_generation_are_never_torn() {
    // 写成嵌套 `fn` 而不是闭包：两个线程都要用，闭包会被判定借用了本函数作用域。
    fn poly() -> Option<ShapeSpec> {
        Some(spec(ShapeKind::Polygon, vec![0.0, 0.0, 1.0, 0.0, 0.0, 1.0]))
    }
    fn expected(gen: u64) -> Option<ShapeSpec> {
        if gen > 0 && (gen - 1) % 2 == 0 {
            poly()
        } else {
            None
        }
    }
    let shared = std::sync::Arc::new(FxShared::default());
    let writer_shared = std::sync::Arc::clone(&shared);
    let writer = std::thread::spawn(move || {
        for i in 0..800u32 {
            writer_shared.set_spot_shape(if i % 2 == 0 { poly() } else { None });
        }
    });
    let reader_shared = std::sync::Arc::clone(&shared);
    let reader = std::thread::spawn(move || {
        let mut bad = None;
        for _ in 0..6000 {
            let (shape, gen) = reader_shared.spot_shape();
            if shape != expected(gen) {
                bad = Some(format!(
                    "gen={gen} 期望 {:?}，实到 {:?}",
                    expected(gen).map(|s| s.kind),
                    shape.map(|s| s.kind)
                ));
                break;
            }
        }
        bad
    });
    writer.join().unwrap();
    if let Some(why) = reader.join().unwrap() {
        panic!("读到从未写下过的 (形状, 代际) 组合：{why}");
    }
}
