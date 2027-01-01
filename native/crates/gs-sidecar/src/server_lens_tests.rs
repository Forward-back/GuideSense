//! `server.rs` 的**放大镜**相关单测（批 5A 落码 + OCR 审查补口）。
//!
//! 自 `server_tests.rs` 拆出：那个文件加完批 5A 用例已到 608 行，超出 AGENTS.md 的
//! 500 行上限，故把同主题（`magnifier.set` 消费路径）的三条用例集中到这里。
//! 本模块同样是 `server` 的子模块（见 `server.rs` 尾部 `#[path]` 挂载），所以
//! `Server` / `Session` / `Sink` 等服务端私有项照常可见；共享构造器取自
//! `crate::server::tests`（那边已标 `pub(crate)`）。

use super::*;
use std::io::Cursor;

use crate::server::tests::{
    cfg_with, drain_outbound, fx_ctl, hello_msg, idle_launcher, inbound_stream, lens_ctl, probe_ok,
};
use gs_protocol::messages::{MagnifierSet, ShapeKind, ShapeSet, ShapeSpec, ShapeTarget};

/// 放大镜可用性定值（`fn()` 指针不能捕获变量，故用两个具名 fn）：能力门的两条分支
/// 都要能在开发机/CI 上确定性地演，不跟本机有没有 Magnification.dll 变脸色
/// （`ServerConfig::default()` 用的是真实 DLL 探测）。
fn lens_avail() -> bool {
    true
}

fn lens_unavail() -> bool {
    false
}

pub(crate) fn cfg_lens(ok: bool) -> ServerConfig {
    ServerConfig {
        magnifier_probe: if ok { lens_avail } else { lens_unavail },
        ..cfg_with(probe_ok)
    }
}

/// 批 5A：`magnifier.set` 由桩变真消费——on/off 都写进放大镜共享请求并回 health 快照
/// （不再回「M1 未实装」degrade），且**不影响舞台**（WP3b 结论：只有 `zoom.enabled.set`
/// 与 `master.set` 是舞台生命周期边界）。夹取逻辑在 `lensctl_tests.rs` 覆盖，这里断言
/// 的是消息循环把参数原样交到控制面。
#[test]
fn magnifier_set_lands_in_lens_request_and_answers_health() {
    let srv = Server::stdio(cfg_lens(true));
    let stage = Arc::new(StageControl::with_launcher(idle_launcher));
    let lens = lens_ctl();
    let buf: Arc<Mutex<Cursor<Vec<u8>>>> = Arc::new(Mutex::new(Cursor::new(Vec::new())));
    let tx: Sink = buf.clone();
    let session = Arc::new(Mutex::new(Session::default()));
    let mut rx = inbound_stream(&[
        hello_msg(),
        SidecarInbound::MagnifierSet(MagnifierSet {
            enabled: true,
            zoom: 2.0,
            width: 320.0,
            height: 240.0,
        }),
        SidecarInbound::MagnifierSet(MagnifierSet {
            enabled: false,
            zoom: 2.0,
            width: 320.0,
            height: 240.0,
        }),
    ]);
    srv.message_loop(
        &mut rx,
        &tx,
        &session,
        &stage,
        &lens,
        &fx_ctl(),
        &mut crate::keyhook::KeyCtl::detached(),
    )
    .unwrap();
    let req = lens.request();
    assert!(!req.enabled, "最后一条是 off，请求必须落回关闭");
    assert_eq!(
        (req.zoom, req.width_logical, req.height_logical),
        (2.0, 320.0, 240.0),
        "参数要原样写进共享请求（越界夹取在放大镜线程侧）"
    );
    let outs = drain_outbound(&buf);
    assert!(
        !outs.iter().any(|m| matches!(m, SidecarOutbound::Degrade(d)
            if d.detail.contains("未实装 magnifier.set"))),
        "magnifier.set 已实装，不该再回 M1 未实装 degrade"
    );
    assert!(
        outs.iter()
            .any(|m| matches!(m, SidecarOutbound::Health(h) if h.reply_to == Some(2))),
        "on 那条（seq 2）应回 health 快照，得到 {outs:?}"
    );
    assert_eq!(stage.generation(), 0, "magnifier.set 不得起/停舞台线程");
    lens.shutdown();
}

/// 批 5A（OCR 中危）：系统放大镜不可用时，`magnifier.set(true)` 不得假装接受——
/// 必须回 `Degrade{Magnifier}`，且**不能**把 `enabled` 写进共享请求（写了放大镜线程
/// 就会去建一个开不起来的窗，并按 300ms 无上限重试）。
#[test]
fn magnifier_set_degrades_when_capability_unavailable() {
    let srv = Server::stdio(cfg_lens(false));
    let stage = Arc::new(StageControl::with_launcher(idle_launcher));
    let lens = lens_ctl();
    let buf: Arc<Mutex<Cursor<Vec<u8>>>> = Arc::new(Mutex::new(Cursor::new(Vec::new())));
    let tx: Sink = buf.clone();
    let session = Arc::new(Mutex::new(Session::default()));
    let mut rx = inbound_stream(&[
        hello_msg(),
        SidecarInbound::MagnifierSet(MagnifierSet {
            enabled: true,
            zoom: 1.8,
            width: 300.0,
            height: 220.0,
        }),
    ]);
    srv.message_loop(
        &mut rx,
        &tx,
        &session,
        &stage,
        &lens,
        &fx_ctl(),
        &mut crate::keyhook::KeyCtl::detached(),
    )
    .unwrap();
    let outs = drain_outbound(&buf);
    assert!(
        outs.iter().any(|m| matches!(m, SidecarOutbound::Degrade(d)
            if d.feature == gs_protocol::messages::CapabilityId::Magnifier
                && d.detail.contains("不可用"))),
        "放大镜不可用时应回 Magnifier degrade，得到 {outs:?}"
    );
    assert!(!lens.request().enabled, "不可用时不得写进放大镜请求");
    lens.shutdown();
}

/// 心跳边沿判定的真值表（纯函数 `magnifier_degrade_detail`，OCR 批 5A 中危）。
#[test]
fn magnifier_degrade_detail_truth_table() {
    assert_eq!(
        magnifier_degrade_detail(true, false, Some("MagInitialize=FALSE")).as_deref(),
        Some("MagInitialize=FALSE"),
        "要求开 + 未建窗 + 线程留有失败诊断 = 必须上报"
    );
    assert_eq!(
        magnifier_degrade_detail(true, false, None),
        None,
        "参数刚收下、放大镜线程还没轮到建窗（无诊断）时不得误报（16ms 竞态）"
    );
    assert_eq!(
        magnifier_degrade_detail(true, true, Some("陈旧残留")),
        None,
        "窗已建好即视为健康，残留诊断不该反复上报"
    );
    assert_eq!(
        magnifier_degrade_detail(false, false, Some("陈旧残留")),
        None,
        "用户没要求开放大镜，就不该报这条故障"
    );
}

/// 批 5C C1：`shape.set{target:magnifier}` 真消费——形状写进放大镜共享请求并回 health，
/// 不再落进「M1 未实装」catch-all。区域贴附本身在放大镜线程里异步发生（同 `magnifier.set`
/// 的口径修正），故这里只断言交接与应答。
#[test]
fn shape_set_for_magnifier_lands_and_answers_health() {
    let srv = Server::stdio(cfg_lens(true));
    let stage = Arc::new(StageControl::with_launcher(idle_launcher));
    let lens = lens_ctl();
    let buf: Arc<Mutex<Cursor<Vec<u8>>>> = Arc::new(Mutex::new(Cursor::new(Vec::new())));
    let tx: Sink = buf.clone();
    let session = Arc::new(Mutex::new(Session::default()));
    let star = ShapeSpec {
        kind: ShapeKind::Star,
        corner_radius_logical: 0.0,
        star_points: 5,
        star_inner_ratio: 0.45,
        vertices: Vec::new(),
    };
    let mut rx = inbound_stream(&[
        hello_msg(),
        SidecarInbound::ShapeSet(ShapeSet {
            target: ShapeTarget::Magnifier,
            shape: Some(star.clone()),
        }),
    ]);
    srv.message_loop(
        &mut rx,
        &tx,
        &session,
        &stage,
        &lens,
        &fx_ctl(),
        &mut crate::keyhook::KeyCtl::detached(),
    )
    .unwrap();
    assert_eq!(
        lens.shape().as_ref(),
        Some(&star),
        "形状要原样交到放大镜控制面"
    );
    let outs = drain_outbound(&buf);
    assert!(
        outs.iter()
            .any(|m| matches!(m, SidecarOutbound::Health(h) if h.reply_to == Some(2))),
        "shape.set 应回 health 快照，得到 {outs:?}"
    );
    assert!(
        !outs.iter().any(|m| matches!(m, SidecarOutbound::Degrade(d)
            if d.detail.contains("未实装"))),
        "shape.set 已实装，不该回 M1 未实装 degrade"
    );
    assert_eq!(stage.generation(), 0, "shape.set 不得起停舞台");
    lens.shutdown();
}

/// 明显不可用的多边形（分量少于 6 = 顶点少于 3）必须在请求边界当场拒绝，且**不覆盖**已有形状：
/// 否则控制面收到健康应答，放大镜却悄悄回落到默认圆角，没人知道是哪一步丢的。
#[test]
fn shape_set_rejects_unusable_polygon_and_keeps_previous() {
    let srv = Server::stdio(cfg_lens(true));
    let stage = Arc::new(StageControl::with_launcher(idle_launcher));
    let lens = lens_ctl();
    let keep = ShapeSpec {
        kind: ShapeKind::Heart,
        corner_radius_logical: 0.0,
        star_points: 5,
        star_inner_ratio: 0.5,
        vertices: Vec::new(),
    };
    lens.set_shape(Some(keep.clone()));
    let buf: Arc<Mutex<Cursor<Vec<u8>>>> = Arc::new(Mutex::new(Cursor::new(Vec::new())));
    let tx: Sink = buf.clone();
    let session = Arc::new(Mutex::new(Session::default()));
    let mut rx = inbound_stream(&[
        hello_msg(),
        SidecarInbound::ShapeSet(ShapeSet {
            target: ShapeTarget::Magnifier,
            shape: Some(ShapeSpec {
                kind: ShapeKind::Polygon,
                corner_radius_logical: 0.0,
                star_points: 0,
                star_inner_ratio: 0.0,
                vertices: vec![0.0, 0.0, 1.0],
            }),
        }),
    ]);
    srv.message_loop(
        &mut rx,
        &tx,
        &session,
        &stage,
        &lens,
        &fx_ctl(),
        &mut crate::keyhook::KeyCtl::detached(),
    )
    .unwrap();
    let outs = drain_outbound(&buf);
    assert!(
        outs.iter().any(|m| matches!(m, SidecarOutbound::Degrade(d)
            if d.feature == gs_protocol::messages::CapabilityId::Magnifier
                && d.reason == gs_protocol::messages::ErrorCode::InvalidJson)),
        "少于 3 个顶点应回 Magnifier/InvalidJson degrade，得到 {outs:?}"
    );
    assert_eq!(
        lens.shape().as_ref(),
        Some(&keep),
        "被拒绝的形状不得覆盖上一份"
    );
    lens.shutdown();
}

/// 批 5C C2：聚光真绘制了，`target:spotlight` 的形状要落进特效线程自己的槽，
/// 并回 Health（不是 degrade）。同时验「两个 target 各存各的」——放大镜形状不能被聚光顶掉。
#[test]
fn shape_set_for_spotlight_lands_in_fx_slot() {
    let srv = Server::stdio(cfg_lens(true));
    let stage = Arc::new(StageControl::with_launcher(idle_launcher));
    let lens = lens_ctl();
    let fx = fx_ctl();
    let buf: Arc<Mutex<Cursor<Vec<u8>>>> = Arc::new(Mutex::new(Cursor::new(Vec::new())));
    let tx: Sink = buf.clone();
    let session = Arc::new(Mutex::new(Session::default()));
    let circle = ShapeSpec {
        kind: ShapeKind::Circle,
        corner_radius_logical: 0.0,
        star_points: 5,
        star_inner_ratio: 0.5,
        vertices: Vec::new(),
    };
    let mut rx = inbound_stream(&[
        hello_msg(),
        SidecarInbound::ShapeSet(ShapeSet {
            target: ShapeTarget::Magnifier,
            shape: Some(circle.clone()),
        }),
        SidecarInbound::ShapeSet(ShapeSet {
            target: ShapeTarget::Spotlight,
            shape: Some(circle.clone()),
        }),
    ]);
    srv.message_loop(
        &mut rx,
        &tx,
        &session,
        &stage,
        &lens,
        &fx,
        &mut crate::keyhook::KeyCtl::detached(),
    )
    .unwrap();
    let outs = drain_outbound(&buf);
    assert!(
        !outs.iter().any(|m| matches!(m, SidecarOutbound::Degrade(d)
            if d.feature == gs_protocol::messages::CapabilityId::Overlay)),
        "聚光形状已实装，不该再回 degrade，得到 {outs:?}"
    );
    assert_eq!(
        fx.spot_shape(),
        (Some(circle), 1),
        "聚光形状应落线程槽并换代际"
    );
    assert_eq!(
        lens.shape().as_ref().map(|s| s.kind),
        Some(ShapeKind::Circle),
        "放大镜槽不受影响"
    );
    lens.shutdown();
}

/// 少于 3 个顶点的聚光多边形：当场拒绝、不覆盖上一份、不换代际（线程继续沿用旧形状画）。
#[test]
fn shape_set_for_spotlight_rejects_unusable_polygon() {
    let srv = Server::stdio(cfg_lens(true));
    let stage = Arc::new(StageControl::with_launcher(idle_launcher));
    let lens = lens_ctl();
    let fx = fx_ctl();
    let keep = ShapeSpec {
        kind: ShapeKind::Star,
        corner_radius_logical: 0.0,
        star_points: 6,
        star_inner_ratio: 0.4,
        vertices: Vec::new(),
    };
    fx.set_spot_shape(Some(keep.clone()));
    let buf: Arc<Mutex<Cursor<Vec<u8>>>> = Arc::new(Mutex::new(Cursor::new(Vec::new())));
    let tx: Sink = buf.clone();
    let session = Arc::new(Mutex::new(Session::default()));
    let mut rx = inbound_stream(&[
        hello_msg(),
        SidecarInbound::ShapeSet(ShapeSet {
            target: ShapeTarget::Spotlight,
            shape: Some(ShapeSpec {
                kind: ShapeKind::Polygon,
                corner_radius_logical: 0.0,
                star_points: 5,
                star_inner_ratio: 0.5,
                vertices: vec![0.0, 0.0, 1.0, 1.0],
            }),
        }),
    ]);
    srv.message_loop(
        &mut rx,
        &tx,
        &session,
        &stage,
        &lens,
        &fx,
        &mut crate::keyhook::KeyCtl::detached(),
    )
    .unwrap();
    let outs = drain_outbound(&buf);
    assert!(
        outs.iter().any(|m| matches!(m, SidecarOutbound::Degrade(d)
            if d.feature == gs_protocol::messages::CapabilityId::Overlay
                && d.reason == gs_protocol::messages::ErrorCode::InvalidJson)),
        "退化多边形应回 Overlay/InvalidJson，得到 {outs:?}"
    );
    let (got, gen) = fx.spot_shape();
    assert_eq!(got.as_ref(), Some(&keep), "被拒绝的形状不得覆盖上一份");
    assert_eq!(gen, 1, "拒绝不该换代际（换代际会让线程白重算一次顶点表）");
    lens.shutdown();
}
