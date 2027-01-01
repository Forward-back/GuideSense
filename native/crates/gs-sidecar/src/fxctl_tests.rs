//! fxctl 单测：纯换算函数 + 假 launcher 下的线程生命周期（不弹真层窗）。

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread::sleep;
use std::time::Duration;

use serde_json::{json, Value};

use gs_win::lens::release_cursor_hide;
use gs_win::spotmask::SPOT_DIM_DEFAULT;

use crate::fxloop::spot_edge_action;
use crate::fxloop::CursorHold;

use super::*;

/// 假特效线程：只等停止位，不碰任何窗口。
fn fake_loop(shared: &Arc<FxShared>) {
    while !shared.stop.load(Ordering::SeqCst) {
        sleep(Duration::from_millis(5));
    }
}

fn on() -> FxReq {
    FxReq {
        enabled: true,
        ring: true,
        ripple: true,
        ..FxReq::default()
    }
}

#[test]
/// 可见位真值表：总开关 off 或两个特效都 off 都不该有层
fn req_visible_matrix() {
    assert!(!FxReq::default().visible(), "默认全关");
    assert!(
        !FxReq {
            enabled: true,
            ..FxReq::default()
        }
        .visible(),
        "开着总开关但没勾任何特效"
    );
    assert!(FxReq {
        enabled: true,
        ring: true,
        ..FxReq::default()
    }
    .visible());
    assert!(FxReq {
        enabled: true,
        ripple: true,
        ..FxReq::default()
    }
    .visible());
    // 批 5C C2：聚光真绘制了，单独勾它也要跑线程（PRD:158 三者可分别开关）
    assert!(FxReq {
        enabled: true,
        spotlight: true,
        ..FxReq::default()
    }
    .visible());
    assert!(
        !FxReq {
            enabled: false,
            spotlight: true,
            ..FxReq::default()
        }
        .visible(),
        "总开关 off 时任何特效都不该有层"
    );
}

#[test]
/// 节拍选择：环开着、**涟漪开关开着**、或有活波纹时按 `TICK` 跟手，三者全否才降 `IDLE_TICK`。
/// 涟漪那条是修正项（OCR 批 5B 中危 4）：按下沿靠采样发现，只开涟漪时若按 50ms 空闲档走，
/// 一次短点击会被整拍跳过，直接顶到 FR-06 的 ≤50ms 延迟上限。
fn tick_pause_prefers_follow_rate() {
    let ring_on = FxReq {
        enabled: true,
        ring: true,
        ..FxReq::default()
    };
    assert_eq!(tick_pause(&ring_on, 0), TICK);
    let ripple_only = FxReq {
        enabled: true,
        ripple: true,
        ..FxReq::default()
    };
    assert_eq!(
        tick_pause(&ripple_only, 0),
        TICK,
        "涟漪开着就得保持 16ms 采样，否则漏按下沿"
    );
    assert_eq!(
        tick_pause(&ripple_only, 2),
        TICK,
        "波纹还在扩散就得按 16ms 走"
    );
    let off = FxReq {
        enabled: true,
        ..FxReq::default()
    };
    assert_eq!(tick_pause(&off, 0), IDLE_TICK, "三样都没开才该降档");
    // 只开聚光：整幅上传按 16ms 是白烧 CPU，降到 SPOT_TICK（≤30fps，owner 第七轮问答卡）。
    let spot_only = FxReq {
        enabled: true,
        spotlight: true,
        ..FxReq::default()
    };
    assert_eq!(tick_pause(&spot_only, 0), SPOT_TICK);
    assert_eq!(
        tick_pause(&spot_only, 2),
        TICK,
        "有活波纹时按 16ms 跟手优先于聚光限频：波纹是 ≤50ms 的硬指标，聚光慢半拍看不出来"
    );
}

#[test]
/// 按下沿：只有「松开→按下」放一条，且波纹开关必须开着；按住不放不连发
fn click_edge_only_on_rising_edge() {
    assert!(click_edge(false, true, true));
    assert!(
        !click_edge(true, true, true),
        "按住持续为 down，不得每拍放波纹"
    );
    assert!(!click_edge(false, false, true));
    assert!(!click_edge(true, false, true));
    assert!(!click_edge(false, true, false), "波纹开关关掉就不该放");
}

#[test]
/// 层边长要同时装下环与波纹；关掉波纹后不需要那么大的层
fn needed_side_covers_both_effects() {
    let both = FxReq {
        enabled: true,
        ring: true,
        ripple: true,
        ..FxReq::default()
    };
    let ring_only = FxReq {
        enabled: true,
        ring: true,
        ..FxReq::default()
    };
    let ring_side = gs_win::fxpaint::side_logical(&both.style, None);
    assert!(
        needed_side(&both) > ring_side,
        "波纹最大 96 逻辑像素半径必须被层装下"
    );
    assert_eq!(needed_side(&ring_only), ring_side);
    assert!(
        needed_side(&both) <= gs_win::fxpaint::SIDE_MAX_LOGICAL,
        "别把层开到画不动的尺寸"
    );
}

#[test]
/// 样式 JSON：越界夹取、类型不符保留默认、非法颜色保留原色，且都留诊断
fn style_json_clamps_and_notes() {
    let (ring, ripple, notes) = style_from_json(&json!({
        "innerRadiusLogicalPx": 500,
        "thicknessLogicalPx": 2,
        "amplitude": "很粗",
        "color": "#ff0000",
        "ripple": { "durationMs": 100, "distanceLogicalPx": 30, "color": "red" },
    }));
    let def = RingStyle::default();
    assert_eq!(
        ring.inner_radius_logical, 160.0,
        "500 应夹到上限（上界与层尺寸对齐，见 fxstyle.rs 注释）"
    );
    assert_eq!(ring.thickness_logical, 2.0, "范围内的值照收");
    assert_eq!(ring.amplitude, def.amplitude, "非数字保留默认");
    assert_eq!(ring.color, [0xFF, 0x00, 0x00, 0xFF]);
    assert_eq!(ripple.duration_ms, 120, "波纹寿命夹到下限");
    assert_eq!(ripple.distance_logical, 30.0);
    assert_eq!(ripple.color, def.color, "非法颜色不得改色");
    assert_eq!(notes.len(), 4, "四条诊断：{notes:?}");
    assert!(notes.iter().any(|n| n.contains("innerRadiusLogicalPx")));
    assert!(notes.iter().any(|n| n.contains("amplitude")));
    assert!(notes.iter().any(|n| n.contains("durationMs")));
    assert!(notes.iter().any(|n| n.contains("波纹颜色")));
}

#[test]
/// 颜色/波纹子对象**类型**不对也要点名（OCR 批 5B 低危 11）：静默走默认值会让控制面
/// 收到「样式已生效」的 Health，画出来却是另一个颜色。
fn style_json_names_type_mismatches() {
    let (ring, ripple, notes) = style_from_json(&json!({
        "color": 123,
        "ripple": "整段是字符串",
    }));
    assert_eq!(
        ring.color,
        RingStyle::default().color,
        "非字符串颜色不得改色"
    );
    assert_eq!(ripple.duration_ms, RippleStyle::default().duration_ms);
    assert!(
        notes.iter().any(|n| n.contains("环颜色不是字符串")),
        "{notes:?}"
    );
    assert!(
        notes.iter().any(|n| n.contains("波纹参数不是对象")),
        "{notes:?}"
    );
}

#[test]
/// 空对象 / 非对象 / 缺键的三种口径：缺键静默用默认，非对象要出声
fn style_json_empty_and_bogus() {
    let (ring, ripple, notes) = style_from_json(&json!({}));
    assert_eq!(ring, RingStyle::default());
    assert_eq!(ripple, RippleStyle::default());
    assert!(notes.is_empty(), "缺键不是错误，别刷诊断：{notes:?}");

    let (_, _, notes) = style_from_json(&Value::Null);
    assert!(notes.is_empty(), "null 视为「没带参数」");

    let (ring, _, notes) = style_from_json(&json!(42));
    assert_eq!(ring, RingStyle::default());
    assert_eq!(notes.len(), 1, "非对象得留一条：{notes:?}");

    // NaN/Infinity 到不了 JSON，但字符串与布尔会走同一条「非数字」分支
    let (ring, _, notes) = style_from_json(&json!({ "smoothness": true }));
    assert_eq!(ring.smoothness, RingStyle::default().smoothness);
    assert_eq!(notes.len(), 1);
}

#[test]
/// 生命周期：开→spawn 一次；再开不重复 spawn；关不杀线程；shutdown 后 running 归 false
fn ctl_spawns_once_and_stop_keeps_thread() {
    let ctl = FxCtl::with_launcher(fake_loop);
    assert!(!ctl.is_running(), "构造阶段不该起线程");
    assert!(ctl.set(on()), "关→开边沿应 spawn");
    assert!(!ctl.set(on()), "已运行时不再 spawn");
    assert!(ctl.is_running());
    assert!(!ctl.set(FxReq::default()), "全关不返回 spawn");
    assert!(ctl.is_running(), "关特效只关层，线程留着等下一次");
    ctl.shutdown();
    assert!(
        !ctl.is_running(),
        "shutdown 后 running 必须落地（否则再也起不来）"
    );
    assert!(!ctl.is_visible());
    assert!(ctl.set(on()), "shutdown 后可以重新起线程");
    ctl.shutdown();
}

/// 只勾 spotlight：C2 起要真 spawn（层由线程建），且不再留「未实装」诊断
#[test]
fn spotlight_only_spawns() {
    let ctl = FxCtl::with_launcher(fake_loop);
    let spawned = ctl.set(FxReq {
        enabled: true,
        spotlight: true,
        ..FxReq::default()
    });
    assert!(spawned, "聚光单独开启也必须起线程");
    assert!(ctl.is_running());
    let st = ctl.status();
    assert!(
        st.last_error
            .as_deref()
            .map(|e| !e.contains("未实装"))
            .unwrap_or(true),
        "聚光已实装，不该再有「未实装」诊断：{:?}",
        st.last_error
    );
    ctl.shutdown();
}

#[test]
/// 聚光形状槽：写入即换代际，且同时递增 `request_gen`——建层停在 `stalled_gen` 时，
/// 用户改形状必须能唤醒重试，否则「改了形状层却永不重建」是静默失败。
fn spot_shape_slot_bumps_generations() {
    let shared = FxShared::default();
    assert_eq!(shared.spot_shape(), (None, 0));
    let before = shared.request_gen.load(Ordering::SeqCst);
    let heart = gs_protocol::messages::ShapeSpec {
        kind: gs_protocol::messages::ShapeKind::Heart,
        corner_radius_logical: 0.0,
        star_points: 5,
        star_inner_ratio: 0.5,
        vertices: Vec::new(),
    };
    shared.set_spot_shape(Some(heart));
    let (got, gen) = shared.spot_shape();
    assert_eq!(gen, 1);
    assert_eq!(
        got.map(|s| s.kind),
        Some(gs_protocol::messages::ShapeKind::Heart)
    );
    assert_eq!(shared.request_gen.load(Ordering::SeqCst), before + 1);
    // `None` = 回默认圆，同样要出声（代际 +1），否则线程还按旧顶点表画。
    shared.set_spot_shape(None);
    assert_eq!(shared.spot_shape(), (None, 2));
}

#[test]
/// 聚光样式解析：缺键不动、非对象回默认并出声、越界夹到端点。
fn spot_style_reads_defaults_and_clamps() {
    assert_eq!(spot_style_from_json(&json!({})), (None, Vec::new()));
    assert_eq!(spot_style_from_json(&json!(7)), (None, Vec::new()));
    let (s, notes) = spot_style_from_json(&json!({ "spotlight": "on" }));
    assert_eq!(s, Some(SpotStyle::default()));
    assert_eq!(notes.len(), 1, "非对象要留话：{notes:?}");
    let (s, notes) = spot_style_from_json(
        &json!({ "spotlight": { "radiusLogicalPx": 5000.0, "dim": 3.0, "featherLogicalPx": -4.0 } }),
    );
    let s = s.expect("有对象就该给样式");
    assert_eq!(
        (s.radius_logical, s.dim, s.feather_logical),
        (800.0, 0.9, 0.0)
    );
    assert_eq!(notes.len(), 3, "三项越界各一条诊断：{notes:?}");
    // 非数字保留默认并出声（同环/波纹口径：宁可看到旧参数，也不要特效消失）。
    let (s, notes) = spot_style_from_json(&json!({ "spotlight": { "dim": "lots" } }));
    let s = s.expect("缺键不算没有子对象");
    assert_eq!(s.dim, SPOT_DIM_DEFAULT);
    assert_eq!(notes.len(), 1, "非数字要留话：{notes:?}");
}

#[test]
/// 隐藏系统光标位：缺键不动现状，非布尔按关闭并出声，非对象静默
fn hide_flag_reads_conservatively() {
    assert_eq!(hide_flag_from_json(&json!({})), (None, None));
    assert_eq!(hide_flag_from_json(&json!(7)), (None, None));
    assert_eq!(
        hide_flag_from_json(&json!({ "hideSystemCursor": true })),
        (Some(true), None)
    );
    let (v, note) = hide_flag_from_json(&json!({ "hideSystemCursor": "yes" }));
    assert_eq!(v, Some(false));
    assert!(note.expect("类型不符要留话").contains("hideSystemCursor"));
}

#[test]
/// RAII 持有者必须把计数还回去——本机能不能真的隐藏光标无关紧要，漏还才致命
fn cursor_hold_is_balanced() {
    let before = gs_win::lens::cursor_hide_holders();
    {
        let h = CursorHold::acquire();
        let mid = gs_win::lens::cursor_hide_holders();
        assert!(
            mid == before || mid == before + 1,
            "持有期间计数只可能 +1，实际 {before}→{mid}"
        );
        drop(h);
    }
    assert_eq!(
        gs_win::lens::cursor_hide_holders(),
        before,
        "归还后必须回到原值"
    );
    // 没持有过时 release 不得乱动（否则会把放大镜的隐藏一起恢复）
    release_cursor_hide();
    assert_eq!(gs_win::lens::cursor_hide_holders(), before);
}

#[test]
/// `frequency`（设置页键名）与 `lobes`（脚本别名）落到同一个字段，同帧时 frequency 赢
fn frequency_and_lobes_share_one_field() {
    let (ring, _, notes) = style_from_json(&json!({ "frequency": 8 }));
    assert_eq!(ring.lobes, 8.0, "设置页的 frequency 就是环上波瓣数");
    assert!(notes.is_empty(), "合法值不该留话：{notes:?}");
    let (ring, _, _) = style_from_json(&json!({ "lobes": 3 }));
    assert_eq!(ring.lobes, 3.0, "脚本写 lobes 也认");
    let (ring, _, _) = style_from_json(&json!({ "lobes": 3, "frequency": 9 }));
    assert_eq!(ring.lobes, 9.0, "同帧以设置页键为准，别名不得盖掉用户的值");
    let (ring, _, notes) = style_from_json(&json!({ "frequency": 999 }));
    assert_eq!(ring.lobes, 24.0, "波瓣数夹到 24（再多就画成锯齿了）");
    assert!(
        notes.iter().any(|n| n.contains("frequency")),
        "夹取要留话：{notes:?}"
    );
}

#[test]
/// 批 5C C2.5：聚光边沿判据只在状态变化时报一条（代际不在此算，见 `spot_gen_never_repeats_within_process`）
fn spot_edge_action_reports_only_changes() {
    // 首拍就灭：不发（控制面初始态就是灭的）
    assert_eq!(spot_edge_action(None, false), None);
    // 首拍就亮：报上屏沿
    assert_eq!(spot_edge_action(None, true), Some(true));
    // 静止在亮态：逐拍都不发
    assert_eq!(spot_edge_action(Some(true), true), None);
    // 亮→灭：报灭沿
    assert_eq!(spot_edge_action(Some(true), false), Some(false));
    // 灭态持续：不发
    assert_eq!(spot_edge_action(Some(false), false), None);
    // 再亮：再报一条上屏沿（消费侧靠代际区分「同一次上屏」的重复边沿）
    assert_eq!(spot_edge_action(Some(false), true), Some(true));
}

#[test]
/// 批 5C C2.5（OCR 中危 8）：代际必须**进程级**单调。特效线程被重拉、控制面重连都复用同一段
/// 计数；若是线程局部，重启后会出现两条 `true:1`，主进程去重后把第二条真边沿丢掉（层序再不重排）。
fn spot_gen_never_repeats_within_process() {
    let a = crate::fxloop::next_spot_gen();
    let b = crate::fxloop::next_spot_gen();
    let c = crate::fxloop::next_spot_gen();
    assert!(a < b && b < c, "代际必须严格递增：{a} {b} {c}");
    assert!(a >= 1, "代际从 1 起（0 表示从未上屏）：{a}");
}

#[test]
/// 批 5C C2.5：`fx.spot.shown` 帧的 type 字节、内部 tag、字段名与 seq 取自注入的分配器
fn spot_shown_frame_shape_and_unattached_is_silent() {
    // 未接通道（`serve()` 之前 / 单测）：静默跳过，不 panic 也不记错误
    let shared = FxShared::default();
    shared.report_spot_shown(true, 1);
    assert!(
        shared.status().last_error.is_none(),
        "未接 out 时应静默跳过"
    );

    let buf: Arc<Mutex<std::io::Cursor<Vec<u8>>>> =
        Arc::new(Mutex::new(std::io::Cursor::new(Vec::new())));
    let sink: crate::driver::Sink = buf.clone();
    shared.attach_out(FxOut {
        sink,
        seq: Arc::new(AtomicU32::new(7)),
    });
    shared.report_spot_shown(true, 2);
    shared.report_spot_shown(false, 2);

    let bytes = buf
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_ref()
        .clone();
    let mut cur = std::io::Cursor::new(bytes);
    let frames: Vec<_> = std::iter::from_fn(|| gs_protocol::read_frame(&mut cur).ok()).collect();
    assert_eq!(frames.len(), 2, "两条边沿各一帧");
    for f in &frames {
        assert_eq!(f.kind, MsgKind::FxSpotShown.code(), "type 字节必须是 0x8A");
    }
    assert_eq!(
        frames[0].seq, 7,
        "seq 取自注入的分配器（与驱动/服务器共用，不撞号）"
    );
    assert_eq!(frames[1].seq, 8);
    let v: Value = serde_json::from_slice(&frames[0].payload).unwrap();
    // 内部 tag 必须在载荷里：`client.ts` 的 parseControlIn 是从 payload 取 kind 的
    assert_eq!(v["kind"].as_str(), Some("fx.spot.shown"));
    assert_eq!(v["shown"].as_bool(), Some(true));
    assert_eq!(v["gen"].as_u64(), Some(2));
    let v2: Value = serde_json::from_slice(&frames[1].payload).unwrap();
    assert_eq!(v2["shown"].as_bool(), Some(false));
    assert_eq!(v2["gen"].as_u64(), Some(2));
}
