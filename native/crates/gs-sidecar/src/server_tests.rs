//! server.rs 的单元测试。
//!
//! 自 server.rs 尾部整体拆出（AGENTS.md「超 500 行文件触及即拆」：
//! 先按测试/产品分文件，产品侧的按职责拆分随后续批次），内容逐字未改。
use super::*;
use std::io::Cursor;

use gs_protocol::messages::{ConfigUpdate, Hello, MasterSet, SidecarInbound, ZoomEnabledSet};

fn probe_ok() -> CaptureProbe {
    CaptureProbe {
        supported: true,
        reason: None,
    }
}

fn probe_bad() -> CaptureProbe {
    CaptureProbe {
        supported: false,
        reason: Some("模拟：无可捕获设备".to_string()),
    }
}

/// 无窗口 fake launcher：只陪跑 quit 轮询（防单测弹真舞台窗口）。
fn idle_launcher(rt: &StageRuntime, _g: u64) {
    while !rt.quit_requested() {
        thread::sleep(Duration::from_millis(2));
    }
}

fn cfg_with(probe: fn() -> CaptureProbe) -> ServerConfig {
    ServerConfig {
        health_interval: Duration::from_millis(50),
        driver_enabled: false,
        capture_probe: probe,
        stage_launcher: idle_launcher,
        ..Default::default()
    }
}

fn hello_msg() -> SidecarInbound {
    SidecarInbound::Hello(Hello {
        protocol_version: 1,
        app_version: "test".into(),
        pid: 0,
        settings: serde_json::json!({}),
    })
}

fn inbound_stream(msgs: &[SidecarInbound]) -> Cursor<Vec<u8>> {
    let mut v = Vec::new();
    for (i, m) in msgs.iter().enumerate() {
        v.extend(encode_json_frame(m.msg_kind(), 0, (i + 1) as u32, m).expect("encode"));
    }
    Cursor::new(v)
}

fn drain_outbound(buf: &Arc<Mutex<Cursor<Vec<u8>>>>) -> Vec<SidecarOutbound> {
    let bytes = buf
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_ref()
        .clone();
    let mut cur = Cursor::new(bytes);
    let mut out = Vec::new();
    while let Ok(f) = read_frame(&mut cur) {
        if let Ok(m) = serde_json::from_slice::<SidecarOutbound>(&f.payload) {
            out.push(m);
        }
    }
    out
}

#[test]
fn hello_ack_probe_supported_flips_capture_and_drops_static_degrade() {
    let srv = Server::stdio(cfg_with(probe_ok));
    let ha = srv.hello_ack();
    assert!(ha.capabilities.capture, "probe 成功 → capture=true");
    // 批 1 后固定两条：Magnifier（未实装）+ Tracking（S-8 未迁移）。
    // 不变式仍是「位=true ⇒ 无同名 degrade 条目」，所以 magnifier/tracking 报 false。
    assert_eq!(ha.degraded.len(), 2, "静态 Capture degrade 条目应消失，仅剩 Magnifier+Tracking");
    assert_eq!(
        ha.degraded[0].feature,
        gs_protocol::messages::CapabilityId::Magnifier
    );
    assert_eq!(
        ha.degraded[1].feature,
        gs_protocol::messages::CapabilityId::Tracking
    );
    // 能力位与实际实现对齐（三轮审查 高2）：magnifier.set 是桩 ⇒ 位必须 false
    assert!(!ha.capabilities.magnifier, "magnifier.set 未实装，能力位不得报 true");
    assert!(ha.capabilities.mirror_zoom, "probe 成功 → 镜像缩放可用");
}

#[test]
fn hello_ack_probe_failed_carries_dynamic_reason() {
    let srv = Server::stdio(cfg_with(probe_bad));
    let ha = srv.hello_ack();
    assert!(!ha.capabilities.capture);
    assert_eq!(ha.degraded.len(), 3, "Capture + Magnifier + Tracking");
    let d = &ha.degraded[0];
    assert_eq!(d.feature, gs_protocol::messages::CapabilityId::Capture);
    assert_eq!(d.reason, ErrorCode::CapabilityUnavailable);
    assert_eq!(d.detail, "模拟：无可捕获设备");
    // probe 失败时镜像缩放也无源可映：capture 条目已说明原因，位一并转 false
    assert!(!ha.capabilities.mirror_zoom, "无捕获源 ⇒ mirror_zoom 不能报 true");
}

/// 握手版本校验（docs/02-架构设计.md §9 规格）：主版本不符 ⇒ Fatal{VersionMismatch}、
/// 不进入已握手态（后续消息照旧被判 NotHandshaked）、不起舞台。
#[test]
fn hello_protocol_version_mismatch_is_rejected() {
    let srv = Server::stdio(cfg_with(probe_ok));
    let stage = Arc::new(StageControl::with_launcher(idle_launcher));
    let buf: Arc<Mutex<Cursor<Vec<u8>>>> = Arc::new(Mutex::new(Cursor::new(Vec::new())));
    let tx: Sink = buf.clone();
    let session = Arc::new(Mutex::new(Session::default()));
    let mut bad = match hello_msg() {
        SidecarInbound::Hello(h) => h,
        other => panic!("hello_msg 变体漂移：{other:?}"),
    };
    bad.protocol_version = PROTOCOL_VERSION + 99;
    let mut rx = inbound_stream(&[
        SidecarInbound::Hello(bad),
        SidecarInbound::ZoomEnabledSet(ZoomEnabledSet { enabled: true }),
    ]);
    srv.message_loop(&mut rx, &tx, &session, &stage)
        .expect("版本不匹配只关连接，不得报错上抛");
    let outs = drain_outbound(&buf);
    match outs.first().expect("应有应答") {
        SidecarOutbound::Fatal(f) => {
            assert_eq!(f.code, ErrorCode::VersionMismatch);
            assert!(f.message.contains("protocolVersion"), "文案要带字段名：{}", f.message);
        }
        other => panic!("期望 Fatal{{VersionMismatch}}，得到 {other:?}"),
    }
    assert!(session.lock().unwrap().hello.is_none(), "版本不符不得记为已握手");
    assert!(!stage.is_enabled() && stage.generation() == 0, "被拒连接不得起舞台");
}

#[test]
fn zoom_enabled_set_probe_fail_degrades_and_never_starts_stage() {
    let srv = Server::stdio(cfg_with(probe_bad));
    let stage = Arc::new(StageControl::with_launcher(idle_launcher));
    let buf: Arc<Mutex<Cursor<Vec<u8>>>> = Arc::new(Mutex::new(Cursor::new(Vec::new())));
    let tx: Sink = buf.clone();
    let session = Arc::new(Mutex::new(Session::default()));
    let mut rx = inbound_stream(&[
        hello_msg(),
        SidecarInbound::ZoomEnabledSet(ZoomEnabledSet { enabled: true }),
    ]);
    srv.message_loop(&mut rx, &tx, &session, &stage)
        .expect("probe 失败不得影响消息循环存活");
    assert!(!stage.is_enabled(), "probe 失败不得 enable 舞台");
    assert_eq!(stage.generation(), 0, "probe 失败不得起线程");
    let outs = drain_outbound(&buf);
    match outs.last().expect("应有应答") {
        SidecarOutbound::Degrade(d) => {
            assert_eq!(d.feature, gs_protocol::messages::CapabilityId::Capture);
            assert_eq!(d.detail, "模拟：无可捕获设备");
        }
        other => panic!("期望 Degrade，得到 {other:?}"),
    }
}

#[test]
fn zoom_enabled_set_roundtrip_idempotent() {
    let srv = Server::stdio(cfg_with(probe_ok));
    let stage = Arc::new(StageControl::with_launcher(idle_launcher));
    let buf: Arc<Mutex<Cursor<Vec<u8>>>> = Arc::new(Mutex::new(Cursor::new(Vec::new())));
    let tx: Sink = buf.clone();
    let session = Arc::new(Mutex::new(Session::default()));
    let mut rx = inbound_stream(&[
        hello_msg(),
        SidecarInbound::ZoomEnabledSet(ZoomEnabledSet { enabled: true }),
        SidecarInbound::ZoomEnabledSet(ZoomEnabledSet { enabled: true }),
        SidecarInbound::ZoomEnabledSet(ZoomEnabledSet { enabled: false }),
        SidecarInbound::ZoomEnabledSet(ZoomEnabledSet { enabled: false }),
        SidecarInbound::ZoomEnabledSet(ZoomEnabledSet { enabled: true }),
    ]);
    srv.message_loop(&mut rx, &tx, &session, &stage).unwrap();
    assert_eq!(
        stage.generation(),
        2,
        "true,true,false,false,true → 仅两次 enable 边沿建线程"
    );
    assert!(stage.is_enabled());
    stage.shutdown();
    assert!(!stage.is_enabled());
}

#[test]
fn master_set_off_stops_stage_but_still_degrades() {
    let _lk = crate::input::global_state_test_lock().lock().unwrap_or_else(|e| e.into_inner());
    let srv = Server::stdio(cfg_with(probe_ok));
    let stage = Arc::new(StageControl::with_launcher(idle_launcher));
    let buf: Arc<Mutex<Cursor<Vec<u8>>>> = Arc::new(Mutex::new(Cursor::new(Vec::new())));
    let tx: Sink = buf.clone();
    let session = Arc::new(Mutex::new(Session::default()));
    let mut rx = inbound_stream(&[
        hello_msg(),
        SidecarInbound::ZoomEnabledSet(ZoomEnabledSet { enabled: true }),
        SidecarInbound::MasterSet(MasterSet { enabled: false }),
    ]);
    srv.message_loop(&mut rx, &tx, &session, &stage).unwrap();
    assert!(!stage.is_enabled(), "master.set off 必须一并停舞台");
    let outs = drain_outbound(&buf);
    assert!(
        outs.iter().any(|m| matches!(m, SidecarOutbound::Degrade(d) if d.detail.contains("未实装 master.set"))),
        "master.set 本身仍回 degrade（未实装语义保持）"
    );
}

/// 批 4：`config.update` 的缩放参数与触发键要真的交给舞台控制与钩子，
/// 同 version 重发不重复生效；改触发键要请求解开放大（否则正按着旧键的按压卡 HOLD）。
#[test]
fn config_update_lands_params_hold_button_and_release() {
    let _lk = crate::input::global_state_test_lock().lock().unwrap_or_else(|e| e.into_inner());
    crate::input::set_hold_button(crate::input::HOLD_BUTTON_XBUTTON2);
    let srv = Server::stdio(cfg_with(probe_ok));
    let stage = Arc::new(StageControl::with_launcher(idle_launcher));
    let buf: Arc<Mutex<Cursor<Vec<u8>>>> = Arc::new(Mutex::new(Cursor::new(Vec::new())));
    let tx: Sink = buf.clone();
    let session = Arc::new(Mutex::new(Session::default()));
    let mut rx = inbound_stream(&[
        hello_msg(),
        SidecarInbound::ConfigUpdate(ConfigUpdate {
            version: 7,
            config: serde_json::json!({
                "zoom.defaultScale": 2.0,
                "zoom.minScale": 1.4,
                "zoom.maxScale": 3.0,
                "zoom.wheelStep": 0.1,
                "zoom.holdButton": "XBUTTON1",
            }),
        }),
        SidecarInbound::ConfigUpdate(ConfigUpdate {
            version: 7,
            config: serde_json::json!({ "zoom.defaultScale": 2.0 }),
        }),
        // 更旧版本（重连后 outbox 从 1 重新起算的缩影）：必须整份忽略，
        // 连 Health 的 config_version 也不许被它改写。
        SidecarInbound::ConfigUpdate(ConfigUpdate {
            version: 3,
            config: serde_json::json!({ "zoom.defaultScale": 1.0 }),
        }),
    ]);
    srv.message_loop(&mut rx, &tx, &session, &stage)
        .expect("config.update 不应打断消息循环");
    let (v, p) = stage
        .zoom_params_if_changed(None)
        .expect("config.update 应把参数交给舞台控制");
    assert_eq!(v, 7);
    assert_eq!(
        (p.idle_target, p.wheel_min, p.wheel_max, p.wheel_step),
        (2.0, 1.4, 3.0, 0.1),
        "快照里的四个缩放值应原样到达 machine"
    );
    assert_eq!(
        crate::input::hold_button_id(),
        crate::input::HOLD_BUTTON_XBUTTON1,
        "触发键应切到 XBUTTON1"
    );
    assert!(
        stage.take_release(),
        "改了触发键必须请求 Release，否则正按着旧键的按压把 machine 卡在 HOLD"
    );
    assert!(!stage.take_release(), "请求是一次性的");
    assert!(
        stage.zoom_params_if_changed(Some(7)).is_none(),
        "同 version 重发不得让参数重复生效"
    );
    let outs = drain_outbound(&buf);
    let reported: Vec<u64> = outs
        .iter()
        .filter_map(|m| match m {
            SidecarOutbound::Health(h) => Some(h.config_version),
            _ => None,
        })
        .collect();
    assert!(
        reported.iter().all(|v| *v == 7),
        "Health.config_version 的契约是**已应用**的版本；被忽略的 v3 快照把它写成 3 = 控制面假阳性：{reported:?}"
    );
    assert!(!reported.is_empty(), "每条入站消息都应有 Health 回执");
    crate::input::set_hold_button(crate::input::HOLD_BUTTON_XBUTTON2);
}
