//! 集成测试：临时命名管道上完整生命周期（握手对/错 token → hello → config →
//! render.sync → 心跳与驱动帧（含 IDLE 静默断言）→ shutdown）。
//! gnu host 可跑：无显示器依赖，纯管道 + 假想事件源。

use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use gs_protocol::codec::{encode_json_frame, read_frame, Frame};
use gs_protocol::handshake::HandshakeStatus;
use gs_protocol::kind::MsgKind;
use gs_protocol::messages::{
    AnnotationRenderSync, ConfigUpdate, GeometryKind, Hello, Point2d, RenderAnnotation, Shutdown,
    SidecarInbound, SidecarOutbound,
};

use gs_sidecar::{Server, ServerConfig};
use gs_win::pipe::{connect_pipe, PipeServer};

fn test_pipe_name() -> String {
    static NONCE: AtomicU64 = AtomicU64::new(0);
    let n = NONCE.fetch_add(1, Ordering::SeqCst);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .subsec_nanos() as u64;
    format!(
        r"\\.\pipe\guidesense-test-{}-{}-{}",
        std::process::id(),
        t,
        n
    )
}

fn json_frame(msg: &SidecarInbound, seq: u32) -> Vec<u8> {
    encode_json_frame(msg.msg_kind(), 0, seq, msg).expect("encode")
}

fn parse_outbound(f: &Frame) -> Option<SidecarOutbound> {
    if f.kind == MsgKind::ViewFrame.code() {
        return None; // 二进制载荷另行校验
    }
    // 失败时把帧类型与载荷开头抖出来：只报 "missing field `kind`" 无法判断是哪条消息（批 5C C2.5 排障）。
    // 截 120 字节：载荷可能含标注几何，整段抖进 CI 日志不利落。
    Some(
        serde_json::from_slice(&f.payload).unwrap_or_else(|e| {
            let head = String::from_utf8_lossy(&f.payload[..f.payload.len().min(120)]);
            panic!("outbound json: {e} | kind={:#04x} payload_head={head}", f.kind)
        }),
    )
}

/// 读到第一个满足谓词的控制帧（跳过 zoom.state 等其它 JSON 帧与 view.frame）。
fn wait_for(
    conn: &mut impl Read,
    budget: Duration,
    pred: impl Fn(&Frame, &SidecarOutbound) -> bool,
) -> Frame {
    let start = Instant::now();
    loop {
        assert!(start.elapsed() < budget, "等待目标帧超时");
        let f = read_frame(conn).expect("read frame");
        if let Some(msg) = parse_outbound(&f) {
            if pred(&f, &msg) {
                return f;
            }
        }
    }
}

// 2026-12-29：§9.2.0 overlapped 单线程泵已落地（gs_win::pipe::Pump），本用例按
// 计划解除 ignore，并补上「至少 2 个 seq>0 且无 reply_to 的周期 health 帧真正
// 到达客户端」断言（旧同步 I/O 版这里会因心跳/读循环互卡而挂起——step7 的
// while 循环正是当时的死点）。
#[test]
fn pipe_full_lifecycle() {
    let name = test_pipe_name();
    let token: u64 = 0xDEAD_BEEF_0000_1234;
    let server = Arc::new(Server::new(
        PipeServer::new(name.clone(), token),
        ServerConfig {
            health_interval: Duration::from_millis(250),
            driver_enabled: true,
            driver_demo: true, // 本测试断言帧/心跳 frames_emitted>0，依赖演示周期
            ..Default::default()
        },
    ));
    let srv = server.clone();
    let srv_thread = thread::spawn(move || srv.run_pipe());

    // —— 1. 错误 token：握手 ack=TokenRejected，服务端必须存活并继续 accept ——
    let (bad, ack) =
        connect_pipe(&name, token ^ 0xFFFF_FFFF, Duration::from_secs(5)).expect("bad conn");
    assert_eq!(ack.status, HandshakeStatus::TokenRejected);
    drop(bad);

    // —— 2. 正确 token ——
    let t_conn = Instant::now();
    let (mut conn, ack) = connect_pipe(&name, token, Duration::from_secs(5)).expect("connect");
    assert_eq!(ack.status, HandshakeStatus::Ok);
    assert_eq!(ack.server_pid, std::process::id());

    // —— 3. hello 之前的裸消息必须被 NotHandshaked fatal 拒绝（新实例已 reset 会话）——
    // 注：hello 前的守卫在 serve_conn 新 Session 上生效，先发一条 config.update：
    conn.write_all(&json_frame(
        &SidecarInbound::ConfigUpdate(ConfigUpdate {
            version: 0,
            config: serde_json::json!({}),
        }),
        100,
    ))
    .unwrap();
    let f = wait_for(&mut conn, Duration::from_secs(3), |_, m| {
        matches!(m, SidecarOutbound::Fatal(_))
    });
    assert_eq!(f.kind, MsgKind::Fatal.code());
    assert_eq!(
        f.flags & gs_protocol::consts::FLAG_REPLY,
        gs_protocol::consts::FLAG_REPLY
    );

    // —— 4. hello → hello_ack ——
    conn.write_all(&json_frame(
        &SidecarInbound::Hello(Hello {
            protocol_version: 1,
            app_version: "test".into(),
            pid: std::process::id(),
            settings: serde_json::json!({"theme": "dark"}),
        }),
        1,
    ))
    .unwrap();
    let f = wait_for(&mut conn, Duration::from_secs(3), |f, m| {
        f.kind == MsgKind::HelloAck.code() && matches!(m, SidecarOutbound::HelloAck(_))
    });
    let ha = match parse_outbound(&f).unwrap() {
        SidecarOutbound::HelloAck(ha) => ha,
        other => panic!("期望 hello_ack，得到 {other:?}"),
    };
    assert_eq!(ha.protocol_version, gs_protocol::PROTOCOL_VERSION);
    // 能力位口径（三轮审查 高2）：位表示「现在可用」。镜像缩放的唯一源是 WGC 捕获，
    // 故 mirror_zoom 与 capture 同生共死，不再无条件 true。
    assert_eq!(
        ha.capabilities.mirror_zoom, ha.capabilities.capture,
        "无捕获源时 mirror_zoom 不得报 true"
    );
    assert!(!ha.capabilities.tracking, "M1 tracking 必须为 false");
    // WP3b：capture 位改为启动探测动态填充（各机器结果不同），所以这里不钉 degrade 条数，
    // 只钉不变式：位与同名条目互斥。批 5A 后恒在的静态条目只剩 Tracking（S-8 未迁移）；
    // Magnifier 已接放大镜线程，位随 Magnification.dll 探测走，故只钉互斥。
    use gs_protocol::messages::CapabilityId as Cap;
    let has_degrade = |f| ha.degraded.iter().any(|d| d.feature == f);
    assert_eq!(
        ha.capabilities.capture,
        !has_degrade(Cap::Capture),
        "capture 位与 Capture degrade 条目必须互斥"
    );
    assert_eq!(
        ha.capabilities.magnifier,
        !has_degrade(Cap::Magnifier),
        "批 5A：magnifier 位与 Magnifier degrade 条目必须互斥（真/假随本机 DLL 探测）"
    );
    assert!(
        !ha.capabilities.input_hooks,
        "本用例 remove_var(\"GS_INPUT_HOOK\")，inputHooks 不得报 true（否则 Main 撤掉 globalShortcut 兜底）"
    );
    // 批 3（OCR #5）：握手期不推 InputHooks degrade——`master.set` 是握手之后才到的，
    // 推了会让 Main 的 degrade 台账整个会话挂着假告警。真失败另有 degrade 帧。
    assert!(
        !has_degrade(Cap::InputHooks),
        "握手期不得推 InputHooks degrade 条目"
    );
    if !ha.capabilities.capture {
        let d = ha
            .degraded
            .iter()
            .find(|d| d.feature == Cap::Capture)
            .expect("capture=false 必须携带动态生成的 Capture degrade 条目");
        assert!(
            !d.detail.is_empty(),
            "degrade 必须带探测失败原因（含 DPI 感知状态）"
        );
    }
    assert!(
        has_degrade(Cap::Tracking),
        "Tracking（S-8 未迁移）条目必须恒在"
    );

    // —— 5. config.update → health 应答带 config_version ——
    conn.write_all(&json_frame(
        &SidecarInbound::ConfigUpdate(ConfigUpdate {
            version: 7,
            config: serde_json::json!({"zoom": {"enabled": true}}),
        }),
        2,
    ))
    .unwrap();
    let f = wait_for(
        &mut conn,
        Duration::from_secs(3),
        |_, m| matches!(m, SidecarOutbound::Health(h) if h.reply_to == Some(2) && h.config_version == 7),
    );
    let _ = &f;

    // —— 6. annotation.render.sync ×2 ——
    let ann = RenderAnnotation {
        annotation_id: "a1".into(),
        kind: GeometryKind::Rect,
        points: vec![Point2d { x: 10.0, y: 20.0 }, Point2d { x: 110.0, y: 120.0 }],
        color: "#ff0000ff".into(),
        line_width: 2.0,
        text: Some("步骤 1".into()),
    };
    for seq in [3u32, 4u32] {
        conn.write_all(&json_frame(
            &SidecarInbound::AnnotationRenderSync(AnnotationRenderSync {
                seq: seq as u64,
                annotations: vec![ann.clone()],
            }),
            seq,
        ))
        .unwrap();
        wait_for(
            &mut conn,
            Duration::from_secs(3),
            move |_, m| matches!(m, SidecarOutbound::Health(h) if h.reply_to == Some(seq)),
        );
    }

    // —— 7. 驱动相位：IDLE 静默（首帧不早于 600ms）→ view.frame 40B 可解码 →
    //        zoom.state 广播 → health 计数递增 ——
    let mut view_frames = 0usize;
    let mut engaged_seen = false;
    let mut health_with_frames = 0usize;
    let mut periodic_health = 0usize;
    let mut scale_below_1_during_frame = false;
    let deadline = Instant::now() + Duration::from_secs(6);
    while (view_frames < 5 || !engaged_seen || health_with_frames < 1 || periodic_health < 2)
        && Instant::now() < deadline
    {
        let f = read_frame(&mut conn).expect("read frame");
        match f.msg_kind() {
            Some(MsgKind::ViewFrame) => {
                if view_frames == 0 {
                    assert!(
                        t_conn.elapsed() > Duration::from_millis(600),
                        "IDLE 相位（前 800ms）不应发帧，实测首帧于 {:?}",
                        t_conn.elapsed()
                    );
                }
                assert_eq!(f.payload.len(), gs_protocol::VIEW_FRAME_SIZE);
                let rec = gs_protocol::ViewFrameRecord::from_bytes(&f.payload).expect("record");
                if rec.scale <= 1.0 {
                    scale_below_1_during_frame = true;
                }
                view_frames += 1;
            }
            Some(MsgKind::ZoomState) => engaged_seen = true,
            Some(MsgKind::Health) => {
                if let Some(SidecarOutbound::Health(h)) = parse_outbound(&f) {
                    if h.frames_emitted > 0 {
                        health_with_frames += 1;
                    }
                    if h.reply_to.is_none() && f.seq > 0 {
                        periodic_health += 1;
                    }
                }
            }
            _ => {}
        }
    }
    assert!(view_frames >= 5, "engage 相位应有多帧，实得 {view_frames}");
    assert!(engaged_seen, "状态迁移必须广播 zoom.state");
    assert!(health_with_frames >= 1, "health 必须回报 frames_emitted>0");
    assert!(
        periodic_health >= 2,
        "至少 2 个 seq>0 无 reply_to 的周期 health 应到达（泵存活证明），实得 {periodic_health}"
    );
    assert!(!scale_below_1_during_frame, "发帧时 scale 必 >1.0");
    assert!(server.frames_emitted() >= view_frames as u64);

    // —— 8. shutdown → health ack，服务端线程退出 ——
    conn.write_all(&json_frame(
        &SidecarInbound::Shutdown(Shutdown {
            reason: Some("test-done".into()),
        }),
        99,
    ))
    .unwrap();
    let f = wait_for(&mut conn, Duration::from_secs(3), |f, m| {
        f.kind == MsgKind::Health.code()
            && matches!(m, SidecarOutbound::Health(h) if h.reply_to == Some(99))
    });
    let h = match parse_outbound(&f).unwrap() {
        SidecarOutbound::Health(h) => h,
        other => panic!("期望 health ack，得到 {other:?}"),
    };
    assert!(h.render_sync_count >= 2);
    assert_eq!(h.render_sync_seq, 4);
    drop(conn);

    srv_thread
        .join()
        .expect("server thread")
        .expect("run_pipe ok");
}

/// 拒绝韧性 + 连续客户端：3 次错 token 后仍能完整服务正确客户端（§9.5）。
#[test]
fn accept_survives_reject_and_serves_next() {
    let name = test_pipe_name();
    let token = 0x0123_4567_89AB_CDEFu64;
    let server = Arc::new(Server::new(
        PipeServer::new(name.clone(), token),
        ServerConfig {
            driver_enabled: false, // 纯握手/消息层测试
            driver_demo: false,
            ..Default::default()
        },
    ));
    let srv = server.clone();
    let h = thread::spawn(move || srv.run_pipe());

    for _ in 0..3 {
        let (mut c, ack) = connect_pipe(&name, 0, Duration::from_secs(5)).unwrap();
        assert_eq!(ack.status, HandshakeStatus::TokenRejected);
        let _ = c.write_all(b"junk-after-reject");
        drop(c);
    }
    let (mut ok, ack) = connect_pipe(&name, token, Duration::from_secs(5)).unwrap();
    assert_eq!(ack.status, HandshakeStatus::Ok);
    ok.write_all(&json_frame(
        &SidecarInbound::Hello(Hello {
            protocol_version: 1,
            app_version: "t".into(),
            pid: 0,
            settings: serde_json::json!({}),
        }),
        1,
    ))
    .unwrap();
    let f = wait_for(&mut ok, Duration::from_secs(3), |f, m| {
        f.kind == MsgKind::HelloAck.code() && matches!(m, SidecarOutbound::HelloAck(_))
    });
    let _ = f;
    // 未实装消息 → degrade 应答（不致命）。
    ok.write_all(&json_frame(
        &SidecarInbound::SessionEnd(gs_protocol::messages::SessionEnd {}),
        2,
    ))
    .unwrap();
    let f = wait_for(&mut ok, Duration::from_secs(3), |f, m| {
        f.kind == MsgKind::Degrade.code() && matches!(m, SidecarOutbound::Degrade(_))
    });
    let _ = f;
    ok.write_all(&json_frame(
        &SidecarInbound::Shutdown(Shutdown { reason: None }),
        3,
    ))
    .unwrap();
    wait_for(
        &mut ok,
        Duration::from_secs(3),
        |_, m| matches!(m, SidecarOutbound::Health(h) if h.reply_to == Some(3)),
    );
    drop(ok);
    h.join().expect("thread").expect("run ok");
}

/// 回归钉（2026-12-29 用户要求"把循环关掉"）：演示周期默认关——`driver_demo=false` 时
/// 即使连接完整且收到 zoom.enabled.set=true，也不得注入 fake 4s 周期：窗口内 0 帧
/// view.frame、`frames_emitted` 恒 0（心跳照常到达，证明驱动线程在跑而非没跑）。
#[test]
fn demo_off_means_no_frames() {
    // 回归钉的前提是**进程环境**里根本没有 GS_DEMO：若外层 shell 恰好设了它，
    // cargo test 会把它继承给子进程，"demo off" 名不副实（审查 L3）。
    std::env::remove_var("GS_DEMO");
    std::env::remove_var("GS_INPUT_HOOK");
    let name = test_pipe_name();
    let token: u64 = 0xFEED_0000_2468_AC01;
    let server = Arc::new(Server::new(
        PipeServer::new(name.clone(), token),
        ServerConfig {
            driver_enabled: true,
            driver_demo: false,
            health_interval: Duration::from_millis(200), // 加速采样 frames_emitted
            ..Default::default()
        },
    ));
    let srv = server.clone();
    let t = thread::spawn(move || srv.run_pipe());

    let (mut conn, ack) = connect_pipe(&name, token, Duration::from_secs(5)).expect("connect");
    assert_eq!(ack.status, HandshakeStatus::Ok);
    conn.write_all(&json_frame(
        &SidecarInbound::Hello(Hello {
            protocol_version: 1,
            app_version: "t".into(),
            pid: 0,
            settings: serde_json::json!({}),
        }),
        1,
    ))
    .unwrap();
    wait_for(&mut conn, Duration::from_secs(3), |f, m| {
        f.kind == MsgKind::HelloAck.code() && matches!(m, SidecarOutbound::HelloAck(_))
    });
    conn.write_all(&json_frame(
        &SidecarInbound::ZoomEnabledSet(gs_protocol::messages::ZoomEnabledSet { enabled: true }),
        2,
    ))
    .unwrap();

    // 2.5s 窗口覆盖假周期 Press@800ms 边沿（开着演示此时早已发帧）。
    let deadline = Instant::now() + Duration::from_millis(2500);
    let mut healths = 0usize;
    while Instant::now() < deadline {
        let f = read_frame(&mut conn).expect("read");
        if f.kind == MsgKind::ViewFrame.code() {
            panic!("演示周期关闭时不应出现 view.frame");
        }
        if f.kind == MsgKind::Health.code() {
            healths += 1;
        }
    }
    assert!(healths >= 2, "心跳应正常流动，实得 {healths}");
    assert_eq!(
        server.frames_emitted(),
        0,
        "演示周期关 → frames_emitted 必为 0"
    );

    conn.write_all(&json_frame(
        &SidecarInbound::Shutdown(Shutdown { reason: None }),
        3,
    ))
    .unwrap();
    wait_for(
        &mut conn,
        Duration::from_secs(3),
        |_, m| matches!(m, SidecarOutbound::Health(h) if h.reply_to == Some(3)),
    );
    drop(conn);
    t.join().expect("thread").expect("run ok");
}
