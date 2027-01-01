//! server.rs 的单元测试。
//!
//! 自 server.rs 尾部整体拆出（AGENTS.md「超 500 行文件触及即拆」：
//! 先按测试/产品分文件，产品侧的按职责拆分随后续批次），内容逐字未改。
use super::*;
use std::io::Cursor;

use gs_protocol::messages::{
    ConfigUpdate, Hello, MasterSet, SidecarInbound, ZoomEnabledSet,
};
use gs_protocol::messages::{FxSet, FxStyleParams};

use crate::lensctl::{LensCtl, LensShared};

pub(crate) fn probe_ok() -> CaptureProbe {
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
pub(crate) fn idle_launcher(rt: &StageRuntime, _g: u64) {
    while !rt.quit_requested() {
        thread::sleep(Duration::from_millis(2));
    }
}

/// 无窗口 fake 放大镜 launcher（批 5A；防单测在开发机/CI 上弹真放大镜窗）。
fn idle_lens_launcher(sh: &Arc<LensShared>) {
    while !sh.stop.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(2));
    }
}

pub(crate) fn lens_ctl() -> Arc<LensCtl> {
    Arc::new(LensCtl::with_launcher(idle_lens_launcher))
}

pub(crate) fn cfg_with(probe: fn() -> CaptureProbe) -> ServerConfig {
    ServerConfig {
        health_interval: Duration::from_millis(50),
        driver_enabled: false,
        capture_probe: probe,
        stage_launcher: idle_launcher,
        ..Default::default()
    }
}

pub(crate) fn hello_msg() -> SidecarInbound {
    SidecarInbound::Hello(Hello {
        protocol_version: 1,
        app_version: "test".into(),
        pid: 0,
        settings: serde_json::json!({}),
    })
}

pub(crate) fn inbound_stream(msgs: &[SidecarInbound]) -> Cursor<Vec<u8>> {
    let mut v = Vec::new();
    for (i, m) in msgs.iter().enumerate() {
        v.extend(encode_json_frame(m.msg_kind(), 0, (i + 1) as u32, m).expect("encode"));
    }
    Cursor::new(v)
}

pub(crate) fn drain_outbound(buf: &Arc<Mutex<Cursor<Vec<u8>>>>) -> Vec<SidecarOutbound> {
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
    // 批 5A 后静态条目只剩 Tracking（S-8 未迁移）：`magnifier.set` 已接放大镜线程，
    // Magnifier 位改随 Magnification.dll 探测走（缺导出的机器才附 degrade 条目）。
    // 批 3 的 InputHooks 只报能力位、**握手期不推 degrade**（OCR 批 3 #5）：`master.set`
    // 是握手之后才到的，此刻钩子必然还没装，推这条会让 Main 的 degrade 台账（只 upsert、
    // 仅重连清空）整个会话挂着假告警。不变式仍是「位=true ⇒ 无同名 degrade 条目」。
    let dll_ok = magnifier::initialize_supported();
    let mut want = Vec::new();
    if !dll_ok {
        want.push(gs_protocol::messages::CapabilityId::Magnifier);
    }
    want.push(gs_protocol::messages::CapabilityId::Tracking);
    assert_eq!(
        ha.degraded.iter().map(|d| d.feature).collect::<Vec<_>>(),
        want,
        "静态 Capture degrade 条目应消失，Magnifier 仅在 DLL 缺导出时出现"
    );
    assert!(
        !ha.capabilities.input_hooks,
        "单测不装钩子，inputHooks 位必须 false（否则 Main 会撤掉 globalShortcut 兜底）"
    );
    assert!(
        !ha.degraded
            .iter()
            .any(|d| d.feature == gs_protocol::messages::CapabilityId::InputHooks),
        "握手期不得推 InputHooks degrade：真失败由装钩失败那条 degrade 帧负责"
    );
    // 能力位与实际实现对齐（三轮审查 高2）：批 5A 接线后 magnifier 位 = DLL 探测值。
    assert_eq!(
        ha.capabilities.magnifier, dll_ok,
        "magnifier 位必须等于 Magnification.dll 探测值（批 5A 口径）"
    );
    assert_eq!(
        ha.capabilities.magnifier,
        !ha.degraded
            .iter()
            .any(|d| d.feature == gs_protocol::messages::CapabilityId::Magnifier),
        "不变式：位=true ⇒ 不得同时挂同名 degrade 条目"
    );
    assert!(ha.capabilities.mirror_zoom, "probe 成功 → 镜像缩放可用");
}

#[test]
fn hello_ack_probe_failed_carries_dynamic_reason() {
    let srv = Server::stdio(cfg_with(probe_bad));
    let ha = srv.hello_ack();
    assert!(!ha.capabilities.capture);
    assert_eq!(
        ha.degraded.len(),
        2 + usize::from(!magnifier::initialize_supported()),
        "Capture + Tracking（Magnifier 仅 DLL 缺导出时才附，批 5A 已接线）"
    );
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
    let lens = lens_ctl();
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
    srv.message_loop(&mut rx, &tx, &session, &stage, &lens, &mut crate::keyhook::KeyCtl::detached())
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
    let lens = lens_ctl();
    let buf: Arc<Mutex<Cursor<Vec<u8>>>> = Arc::new(Mutex::new(Cursor::new(Vec::new())));
    let tx: Sink = buf.clone();
    let session = Arc::new(Mutex::new(Session::default()));
    let mut rx = inbound_stream(&[
        hello_msg(),
        SidecarInbound::ZoomEnabledSet(ZoomEnabledSet { enabled: true }),
    ]);
    srv.message_loop(&mut rx, &tx, &session, &stage, &lens, &mut crate::keyhook::KeyCtl::detached())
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
    let lens = lens_ctl();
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
    srv.message_loop(&mut rx, &tx, &session, &stage, &lens, &mut crate::keyhook::KeyCtl::detached()).unwrap();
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
fn master_set_drives_gate_and_answers_health() {
    let _lk = crate::input::global_state_test_lock().lock().unwrap_or_else(|e| e.into_inner());
    crate::input::set_master_on(false);
    let srv = Server::stdio(cfg_with(probe_ok));
    let stage = Arc::new(StageControl::with_launcher(idle_launcher));
    let lens = lens_ctl();
    let buf: Arc<Mutex<Cursor<Vec<u8>>>> = Arc::new(Mutex::new(Cursor::new(Vec::new())));
    let tx: Sink = buf.clone();
    let session = Arc::new(Mutex::new(Session::default()));
    let mut rx = inbound_stream(&[
        hello_msg(),
        SidecarInbound::ZoomEnabledSet(ZoomEnabledSet { enabled: true }),
        SidecarInbound::MasterSet(MasterSet { enabled: true }),
        SidecarInbound::MasterSet(MasterSet { enabled: false }),
    ]);
    srv.message_loop(&mut rx, &tx, &session, &stage, &lens, &mut crate::keyhook::KeyCtl::detached()).unwrap();
    // on 不得动舞台：三次消息后舞台线程代数仍只有 zoom.enabled.set 那一次
    // （off 只 set_enabled(false)，不新建也不销毁线程，所以代数在循环后仍可读）。
    assert_eq!(
        stage.generation(),
        1,
        "master.set 不得新建/销毁舞台线程（缩放启用仍归 zoom.enabled.set 管）"
    );
    let outs = drain_outbound(&buf);
    // 批 3 契约变更：master.set 不再回「M1 未实装」degrade，改回 health，帧里的
    // inputHooks 位就是本次操作结论（detached 控制器不装钩 ⇒ 必为 false）。
    assert!(
        !outs.iter().any(|m| matches!(m, SidecarOutbound::Degrade(d)
            if d.detail.contains("未实装 master.set"))),
        "master.set 已实装，不该再回 M1 未实装 degrade"
    );
    let healths: Vec<_> = outs
        .iter()
        .filter_map(|m| match m {
            SidecarOutbound::Health(h) => Some(h.clone()),
            _ => None,
        })
        .collect();
    let last = healths.last().unwrap();
    assert_eq!(last.reply_to, Some(4), "最后一条 health 必须回给 off 那条（seq 4），得到 {healths:?}");
    assert!(!last.input_hooks, "detached 控制器不装钩 ⇒ inputHooks 必须 false");
    assert!(!stage.is_enabled(), "master.set off 必须一并停舞台");
    assert!(!crate::input::master_on(), "off 必须落进钩子门");
    crate::input::set_master_on(false);
}

/// 批 5A：`fx.set` / `fx.style.params` 仍未实装，但 degrade 的 feature 必须是 **Overlay**
/// （此前落 catch-all 报 Capture，把特效问题记到捕获台账上——批 1 三轮审查「能力位失真」
/// 的同源问题）。
#[test]
fn fx_messages_degrade_with_overlay_feature() {
    let srv = Server::stdio(cfg_with(probe_ok));
    let stage = Arc::new(StageControl::with_launcher(idle_launcher));
    let lens = lens_ctl();
    let buf: Arc<Mutex<Cursor<Vec<u8>>>> = Arc::new(Mutex::new(Cursor::new(Vec::new())));
    let tx: Sink = buf.clone();
    let session = Arc::new(Mutex::new(Session::default()));
    let mut rx = inbound_stream(&[
        hello_msg(),
        SidecarInbound::FxSet(FxSet {
            highlight_ring: true,
            spotlight: false,
            ripple: true,
        }),
        SidecarInbound::FxStyleParams(FxStyleParams {
            params: serde_json::json!({}),
            error: None,
        }),
    ]);
    srv.message_loop(&mut rx, &tx, &session, &stage, &lens, &mut crate::keyhook::KeyCtl::detached())
        .unwrap();
    let outs = drain_outbound(&buf);
    let degr: Vec<_> = outs
        .iter()
        .filter_map(|m| match m {
            SidecarOutbound::Degrade(d) => Some(d.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        degr.len(),
        2,
        "fx.set 与 fx.style.params 应各回一条 degrade，得到 {outs:?}"
    );
    for d in &degr {
        assert_eq!(
            d.feature,
            gs_protocol::messages::CapabilityId::Overlay,
            "特效类消息的 degrade 必须记在 Overlay 能力上：{}",
            d.detail
        );
        assert!(d.detail.contains("批 5B 未实装"), "文案要点明批次：{}", d.detail);
    }
    lens.shutdown();
}

/// 批 3：`input.textFocus.set` 从「落到 other 臂回 M1 未实装」改为真消费——门写进
/// `input`，鼠标与键盘钩子下一帧读到同一结论（PRD §8.3 / FR-15:267）。
#[test]
fn input_text_focus_set_lands_in_shared_gate() {
    let _lk = crate::input::global_state_test_lock().lock().unwrap_or_else(|e| e.into_inner());
    crate::input::set_text_focus(false);
    let srv = Server::stdio(cfg_with(probe_ok));
    let stage = Arc::new(StageControl::with_launcher(idle_launcher));
    let lens = lens_ctl();
    let buf: Arc<Mutex<Cursor<Vec<u8>>>> = Arc::new(Mutex::new(Cursor::new(Vec::new())));
    let tx: Sink = buf.clone();
    let session = Arc::new(Mutex::new(Session::default()));
    let mut rx = inbound_stream(&[
        hello_msg(),
        SidecarInbound::InputTextFocusSet(gs_protocol::messages::InputTextFocusSet { focused: true }),
        SidecarInbound::InputTextFocusSet(gs_protocol::messages::InputTextFocusSet { focused: false }),
    ]);
    srv.message_loop(&mut rx, &tx, &session, &stage, &lens, &mut crate::keyhook::KeyCtl::detached()).unwrap();
    let outs = drain_outbound(&buf);
    assert!(
        !outs.iter().any(|m| matches!(m, SidecarOutbound::Degrade(d)
            if d.detail.contains("input.textFocus.set"))),
        "textFocus.set 已实装，不该再回 M1 未实装 degrade"
    );
    assert!(
        outs.iter().any(|m| matches!(m, SidecarOutbound::Health(h) if h.reply_to == Some(3))),
        "应回带 reply_to 的 health，得到 {outs:?}"
    );
    assert!(!crate::input::text_focus(), "最后一条 focused=false 应落回门");
}

/// 批 3 跨模块契约：`keyhook` 的决策表读的是 `input` 那一对原子，所以 server 只写
/// `input` 就能同时抑制鼠标与键盘。这里钉住「同一真相源」，防止以后在本模块
/// 另起一份焦点原子（那会变成只抑制鼠标、照吞 Ctrl+Alt+* 的半抑制）。
#[test]
fn keyboard_gate_reads_the_mouse_side_atoms() {
    let _lk = crate::input::global_state_test_lock().lock().unwrap_or_else(|e| e.into_inner());
    crate::input::set_master_on(false);
    crate::input::set_text_focus(false);
    let off = crate::keyhook::key_decision(
        crate::keyhook::WM_KEYDOWN, crate::keyhook::VK_ESCAPE, false, false, false,
        crate::input::master_on(), crate::input::text_focus(),
        false, // 按下位（批 3 决策表第 8 参）：本例只验门，不验连发
    );
    assert_eq!(off, crate::keyhook::IGNORE, "总开关 off ⇒ 连只上报的 Esc 都不产出");
    crate::input::set_master_on(true);
    crate::input::set_text_focus(true);
    let focused = crate::keyhook::key_decision(
        crate::keyhook::WM_KEYDOWN, crate::keyhook::VK_ESCAPE, true, true, false,
        crate::input::master_on(), crate::input::text_focus(),
        false,
    );
    assert_eq!(focused, crate::keyhook::IGNORE, "文本聚焦 ⇒ Ctrl+Alt+* 交回输入框");
    crate::input::set_text_focus(false);
    let live = crate::keyhook::key_decision(
        crate::keyhook::WM_KEYDOWN, crate::keyhook::VK_ESCAPE, false, false, false,
        crate::input::master_on(), crate::input::text_focus(),
        false,
    );
    assert!(live.emit.is_some() && !live.swallow, "门放开后 Esc 只报不吞");
    crate::input::set_master_on(false);
}

/// 批 4：`config.update` 的缩放参数与触发键要真的交给舞台控制与钩子，
/// 同 version 重发不重复生效；改触发键要请求解开放大（否则正按着旧键的按压卡 HOLD）。
#[test]
fn config_update_lands_params_hold_button_and_release() {
    let _lk = crate::input::global_state_test_lock().lock().unwrap_or_else(|e| e.into_inner());
    crate::input::set_hold_button(crate::input::HOLD_BUTTON_XBUTTON2);
    let srv = Server::stdio(cfg_with(probe_ok));
    let stage = Arc::new(StageControl::with_launcher(idle_launcher));
    let lens = lens_ctl();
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
    srv.message_loop(&mut rx, &tx, &session, &stage, &lens, &mut crate::keyhook::KeyCtl::detached())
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
