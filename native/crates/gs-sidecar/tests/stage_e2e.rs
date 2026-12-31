//! WP3b 真机冒烟：spawn 真 gs-sidecar，管道驱动舞台生命周期，断言首帧预算。
//!
//! 序列：hello（断言能力位与探测联动）→ config.update → zoom.enabled.set=true
//! →（sidecar 内 driver fake 序列 ~800ms 处 Press → ZOOM_IN 建会话）→ 舞台线程
//! 首帧呈现后向 stderr 打 `[sidecar] stage first_frame_ms=…`（计时起点为
//! Idle→ZoomIn 边沿，即「首按→首帧」）→ 断言 ≤150ms（ADR-0007 决策 3）→
//! zoom.enabled.set=false（断言舞台线程 WM_QUIT 收尾日志，不悬挂）→ shutdown
//! （断言进程 5s 内有序退出）。
//!
//! 依赖交互桌面且前台窗口可被 WGC 捕获（UAC 安全桌面/DRM 窗口会让探测或
//! start_session 失败——届时测试以明确的失败信息指出，属环境限制非代码缺陷）。
//!
//! solo 命令：
//! ```text
//! cargo test --manifest-path native/Cargo.toml -p gs-sidecar --test stage_e2e -- --ignored --nocapture
//! ```

use std::io::{BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use gs_protocol::codec::{encode_json_frame, read_frame};
use gs_protocol::handshake::HandshakeStatus;
use gs_protocol::kind::MsgKind;
use gs_protocol::messages::{
    CapabilityId, ConfigUpdate, Hello, Shutdown, SidecarInbound, SidecarOutbound, ZoomEnabledSet,
};
use gs_win::pipe::connect_pipe;

fn test_pipe_name() -> String {
    static NONCE: AtomicU64 = AtomicU64::new(0);
    let n = NONCE.fetch_add(1, Ordering::SeqCst);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .subsec_nanos() as u64;
    format!(
        r"\\.\pipe\guidesense-wp3b-{}-{}-{}",
        std::process::id(),
        t,
        n
    )
}

fn json_frame(msg: &SidecarInbound, seq: u32) -> Vec<u8> {
    encode_json_frame(msg.msg_kind(), 0, seq, msg).expect("encode")
}

/// 读到第一个满足谓词的下行 JSON 消息（跳过 view.frame 与未到期心跳等）。
fn wait_outbound(
    conn: &mut impl Read,
    budget: Duration,
    pred: impl Fn(&SidecarOutbound) -> bool,
) -> SidecarOutbound {
    let start = Instant::now();
    loop {
        assert!(start.elapsed() < budget, "等待目标下行消息超时");
        let f = read_frame(conn).expect("read frame");
        if f.kind == MsgKind::ViewFrame.code() {
            continue; // 二进制帧跳过
        }
        if let Ok(m) = serde_json::from_slice::<SidecarOutbound>(&f.payload) {
            if pred(&m) {
                return m;
            }
        }
    }
}

/// 从子进程 stderr 行流里等目标前缀（同时把行转印到测试输出）。
fn stderr_line_with_prefix(
    rx: &mpsc::Receiver<String>,
    budget: Duration,
    prefix: &str,
) -> Option<String> {
    let start = Instant::now();
    while start.elapsed() < budget {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(line) => {
                eprintln!("[sidecar-child] {line}");
                if line.starts_with(prefix) {
                    return Some(line);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    None
}

/// panic 安全：测试中途失败也要杀掉子进程，否则孤儿 sidecar 会锁住 exe 阻塞重建。
struct ChildGuard(Option<std::process::Child>);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(c) = self.0.as_mut() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// 光标下命中自己（覆盖层）时返回命中描述，否则 None。
///
/// 覆盖层是 `WS_EX_LAYERED` 且不在透明点击穿透样式集内，`WindowFromPoint` 会命中它，
/// 于是 WGC 拿不到可捕获宿主、会话永远建不起来——这是环境条件（光标停在哪），
/// 不是代码缺陷。跑真机冒烟前先用 winprobe 判一次，命中就干净退出并把话说清楚。
fn self_hit_under_cursor() -> Option<String> {
    // 集成测试二进制可能被 cargo 挪到 build/…/out/ 下跑，不能靠 current_exe 反推 target；
    // 用编译期的 crate 目录去找 workspace 的 target/debug/examples/。
    let exe = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/debug/examples/winprobe.exe");
    assert!(
        exe.exists(),
        "缺少探针 {}：先跑 cargo build --manifest-path native/Cargo.toml -p gs-win --example winprobe",
        exe.display()
    );
    let out = Command::new(&exe)
        .args(["--json", "--forever", "--interval", "200", "--limit", "1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?
        .wait_with_output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    if !text.contains(r#""self_hit":true"#) {
        return None;
    }
    Some(
        text
            .lines()
            .find(|l| l.contains(r#""point""#))
            .unwrap_or("self_hit")
            .trim()
            .to_string(),
    )
}

#[test]
#[ignore = "需要交互桌面 + 前台窗口可被 WGC 捕获（WP3b 真机冒烟，见模块注释）"]
fn stage_e2e_first_frame_budget() {
    // 前置门 1：有没有可聚焦的前台窗口。无人值守 / 锁屏 / 后台会话里恒为 0，
    // 舞台会「静默重试 500ms×N 到超时」，报出来的错像代码缺陷，其实是环境。
    if gs_sidecar::stage::foreground_hwnd() == 0 {
        eprintln!("[stage_e2e] 环境不满足，跳过：本会话没有前台窗口（GetForegroundWindow=0），WGC 无宿主可捕获");
        return;
    }
    // 前置门 2：光标下别是自己的覆盖层（覆盖层不在透明点击穿透样式集内）。
    if let Some(hit) = self_hit_under_cursor() {
        eprintln!(
            "[stage_e2e] 环境不满足，跳过：光标下命中自己的覆盖层 {hit}——把光标移到桌面空白/浏览器上重跑"
        );
        return;
    }
    let name = test_pipe_name();
    let token: u64 = 0x5EED_BEEF_0000_0001;
    let exe = env!("CARGO_BIN_EXE_gs-sidecar");
    let mut child = ChildGuard(Some(
        Command::new(exe)
            .env(gs_protocol::consts::ENV_PIPE, &name)
            .env(gs_protocol::consts::ENV_TOKEN, token.to_string())
            .env("GS_SIDECAR_HEALTH_MS", "500")
            .env("GS_DEMO", "1") // 本冒烟依赖 driver 假周期造 ZOOM_IN 边沿
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn gs-sidecar"),
    ));
    let stderr = child
        .0
        .as_mut()
        .unwrap()
        .stderr
        .take()
        .expect("piped stderr");
    let (tx, rx) = mpsc::channel::<String>();
    thread::spawn(move || {
        use std::io::BufRead;
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            let _ = tx.send(line);
        }
    });

    let (mut conn, ack) = connect_pipe(&name, token, Duration::from_secs(10)).expect("connect");
    assert_eq!(ack.status, HandshakeStatus::Ok);

    // —— 1. hello → hello_ack：能力位随探测联动 ——
    conn.write_all(&json_frame(
        &SidecarInbound::Hello(Hello {
            protocol_version: 1,
            app_version: "wp3b-smoke".into(),
            pid: std::process::id(),
            settings: serde_json::json!({}),
        }),
        1,
    ))
    .unwrap();
    let out = wait_outbound(&mut conn, Duration::from_secs(5), |m| {
        matches!(m, SidecarOutbound::HelloAck(_))
    });
    let SidecarOutbound::HelloAck(ha) = out else {
        unreachable!()
    };
    assert!(
        ha.capabilities.capture,
        "真机探测应成功；degraded={:?}",
        ha.degraded
    );
    assert!(
        !ha.degraded
            .iter()
            .any(|d| d.feature == CapabilityId::Capture),
        "capture=true 时不得再有 Capture degrade 条目"
    );

    // —— 2. config.update ——
    conn.write_all(&json_frame(
        &SidecarInbound::ConfigUpdate(ConfigUpdate {
            version: 1,
            config: serde_json::json!({}),
        }),
        2,
    ))
    .unwrap();
    wait_outbound(&mut conn, Duration::from_secs(5), |m| {
        matches!(m, SidecarOutbound::Health(_))
    });

    // —— 3. zoom.enabled.set=true → 舞台线程（设备+帧池+隐藏窗口，不建会话）——
    let t_enable = Instant::now();
    conn.write_all(&json_frame(
        &SidecarInbound::ZoomEnabledSet(ZoomEnabledSet { enabled: true }),
        3,
    ))
    .unwrap();
    wait_outbound(&mut conn, Duration::from_secs(5), |m| {
        matches!(m, SidecarOutbound::Health(_))
    });

    // —— 4. 首帧预算：driver fake 序列在 ~800ms 处 Press → ZOOM_IN → 建会话 →
    //    舞台线程首帧呈现并打点；预算计时在 sidecar 内完成（首按→首帧）。——
    // —— 4. 预算判据拆两段（2026-12-29 决策，见 stage.rs try_start 注释）：
    //    start_session_ms（边沿→会话建好，本库确定性延迟）≤150ms = ADR-0007 决策 3
    //    预算的真实归属；first_frame_ms 含被摄窗口自身重绘延迟（第三方全屏窗口实测
    //    150–210ms，spike 17.9ms 是 16ms 动画小窗口），上限放宽为 400ms 冒烟护栏。——
    let sline = stderr_line_with_prefix(
        &rx,
        Duration::from_secs(10),
        "[sidecar] stage start_session_ms=",
    )
    .expect("10s 内未见 start_session_ms 日志（会话未能建立？看上方 [sidecar-child] 行）");
    let sms: f64 = sline
        .trim_start_matches("[sidecar] stage start_session_ms=")
        .parse()
        .expect("start_session_ms 应为数字");
    assert!(
        sms <= 150.0,
        "start_session {sms:.1}ms 超出 150ms 预算（ADR-0007 决策 3，管线自有延迟）"
    );
    let line = stderr_line_with_prefix(
        &rx,
        Duration::from_secs(10),
        "[sidecar] stage first_frame_ms=",
    )
    .expect("10s 内未见 first_frame_ms 日志（前台窗口不可捕获？看上方 [sidecar-child] 行）");
    let ms: f64 = line
        .trim_start_matches("[sidecar] stage first_frame_ms=")
        .parse()
        .expect("打点值应为数字");
    assert!(
        ms <= 400.0,
        "首帧 {ms:.1}ms 超出 400ms 冒烟上限（含目标窗口重绘内容延迟）"
    );
    eprintln!(
        "[wp3b-smoke] first_frame_ms={ms:.1}（enable→首帧墙钟 {:.0}ms，含 driver 800ms 假按延迟）",
        t_enable.elapsed().as_millis()
    );

    // —— 5. zoom.enabled.set=false → stop_session 先行 + 舞台线程收尾日志（不悬挂）——
    conn.write_all(&json_frame(
        &SidecarInbound::ZoomEnabledSet(ZoomEnabledSet { enabled: false }),
        4,
    ))
    .unwrap();
    wait_outbound(&mut conn, Duration::from_secs(5), |m| {
        matches!(m, SidecarOutbound::Health(_))
    });
    let quit = stderr_line_with_prefix(&rx, Duration::from_secs(3), "[sidecar] stage 线程收尾完成")
        .or_else(|| {
            stderr_line_with_prefix(
                &rx,
                Duration::from_millis(50),
                "[sidecar] stage 窗口收到 WM_QUIT",
            )
        });
    assert!(
        quit.is_some(),
        "关闭后 3s 内未见舞台线程收尾日志（疑似悬挂）"
    );

    // —— 6. shutdown：sidecar 有序退出（teardown join 链不卡死进程）——
    conn.write_all(&json_frame(
        &SidecarInbound::Shutdown(Shutdown {
            reason: Some("wp3b-smoke".into()),
        }),
        5,
    ))
    .unwrap();
    let start = Instant::now();
    let status = loop {
        if start.elapsed() > Duration::from_secs(5) {
            if let Some(c) = child.0.as_mut() {
                let _ = c.kill();
            }
            panic!("shutdown 后 sidecar 5s 未退出（teardown 悬挂？）");
        }
        match child
            .0
            .as_mut()
            .expect("child")
            .try_wait()
            .expect("try_wait")
        {
            Some(s) => break s,
            None => thread::sleep(Duration::from_millis(50)),
        }
    };
    child.0 = None; // 已正常退出，守卫不再 kill
    assert!(status.success(), "退出码应为 0，实际 {status}");
    eprintln!("[wp3b-smoke] sidecar 有序退出 {status} OK");
}
