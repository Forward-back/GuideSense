//! gs-sidecar 消息循环（§9.3 类别处理 + §9.5 生命周期/崩溃语义）。
//!
//! I/O 模型（§9.2.0）：管道句柄为 overlapped，握完后由 gs_win::pipe::Pump 单
//! 线程独占读写；本模块的读走 RingReader（内存 ring），写走 PumpWriter（入队，
//! 三路写者仍以 Arc<Mutex> 串行化——锁保护队列与帧原子性，不再触碰句柄）。
//!
//! 单连接模型：同一时刻仅一个已握手客户端（管道单实例）。每个连接：
//! hello → hello_ack；config.update 存快照并经 health 应答；
//! annotation.render.sync 存最新快照并计数；health 心跳（默认 1s）；
//! shutdown → 应答后整退。EOF/panic：断开本连接，accept 循环继续服务下一个。
//! 本代码不调用 ClipCursor/SetCapture，天然无残留（§11 S-5 教训的 M1 形态）。

use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use gs_protocol::codec::{encode_json_frame, read_frame, Frame};
use gs_protocol::consts::{FLAG_REPLY, PROTOCOL_VERSION};
use gs_protocol::messages::{
    Capabilities, Degrade, DegradeInfo, ErrorCode, Fatal, Health, Hello, HelloAck, SidecarInbound,
    SidecarOutbound, ViewState,
};
use gs_protocol::FrameError;

use gs_win::magnifier;
use gs_win::pipe::{PipeError, PipeServer, ServerConn};

use crate::driver::{self, SharedViewState, Sink};

/// 服务端可配参数（测试会缩短心跳间隔）。
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub health_interval: Duration,
    /// 是否在连接建立时启动 60Hz 驱动线程（stdio transport 关闭）。
    pub driver_enabled: bool,
    pub app_version: String,
    pub windows_edition: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            health_interval: Duration::from_millis(1000),
            driver_enabled: true,
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            windows_edition: "windows-11".to_string(),
        }
    }
}

/// 连接会话内存（快照语义：只存最新的，不回读业务）。
#[derive(Default)]
struct Session {
    hello: Option<Hello>,
    #[allow(dead_code)] // M1 只存快照，语义由控制平面自释义
    config: Option<serde_json::Value>,
    config_version: u64,
    render_seq: u64,
    render_count: u64,
    render_latest: Option<serde_json::Value>,
}

/// sidecar 服务端。
pub struct Server {
    pipe: Option<PipeServer>,
    cfg: ServerConfig,
    /// 全进程停止标志（收到 shutdown 时置位，run 循环退出）。
    stop: Arc<AtomicBool>,
    started: Instant,
    frames_emitted: Arc<AtomicU64>,
    view_state: SharedViewState,
}

/// 服务端错误。
#[derive(Debug)]
pub enum ServeError {
    Pipe(PipeError),
    Frame(FrameError),
}

impl std::fmt::Display for ServeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ServeError::Pipe(e) => write!(f, "pipe: {e}"),
            ServeError::Frame(e) => write!(f, "frame: {e}"),
        }
    }
}

impl From<PipeError> for ServeError {
    fn from(e: PipeError) -> Self {
        ServeError::Pipe(e)
    }
}
impl From<FrameError> for ServeError {
    fn from(e: FrameError) -> Self {
        ServeError::Frame(e)
    }
}

impl Server {
    pub fn new(pipe: PipeServer, cfg: ServerConfig) -> Self {
        Self {
            pipe: Some(pipe),
            cfg,
            stop: Arc::new(AtomicBool::new(false)),
            started: Instant::now(),
            frames_emitted: Arc::new(AtomicU64::new(0)),
            view_state: Arc::new(Mutex::new(ViewState::Idle)),
        }
    }

    /// stdio 兜底构造（无管道；serve_stdio 使用）。
    pub fn stdio(cfg: ServerConfig) -> Self {
        Self {
            pipe: None,
            cfg,
            stop: Arc::new(AtomicBool::new(false)),
            started: Instant::now(),
            frames_emitted: Arc::new(AtomicU64::new(0)),
            view_state: Arc::new(Mutex::new(ViewState::Idle)),
        }
    }

    pub fn from_env() -> Result<Self, ServeError> {
        let pipe = PipeServer::from_env()?;
        Ok(Self::new(pipe, ServerConfig::default()))
    }

    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        self.stop.clone()
    }
    pub fn frames_emitted(&self) -> u64 {
        self.frames_emitted.load(Ordering::Relaxed)
    }

    /// 主循环：accept → 服务连接（panic 被捕获，服务不断）→ 直到 stop/shutdown。
    pub fn run_pipe(&self) -> Result<(), ServeError> {
        let pipe = self
            .pipe
            .as_ref()
            .ok_or_else(|| ServeError::Pipe(PipeError::Win32("no pipe transport".into())))?;
        while !self.stop.load(Ordering::Relaxed) {
            match pipe.accept() {
                Ok(conn) => {
                    // panic 安全：本连接崩了只断开连接，不影响后续客户端（§9.5）。
                    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        self.serve_conn(conn)
                    }));
                    match res {
                        Err(_) => eprintln!("[sidecar] connection panicked, dropped"),
                        Ok(Err(e)) => eprintln!("[sidecar] connection ended: {e}"),
                        Ok(Ok(())) => {}
                    }
                    // stop 已置位（shutdown）则退出，否则继续 accept 下一个客户端。
                }
                Err(PipeError::Rejected(st)) => {
                    // token/版本被拒：连接已断，继续等下一个。
                    eprintln!("[sidecar] handshake rejected: {st:?}");
                    continue;
                }
                Err(e) => {
                    eprintln!("[sidecar] accept failed: {e}");
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }
        Ok(())
    }

    /// stdio 兜底：stdin 读帧 / stdout 写帧，同一消息循环（无驱动线程）。
    pub fn serve_stdio(&self) {
        let tx: Sink = Arc::new(Mutex::new(std::io::stdout()));
        let session = Arc::new(Mutex::new(Session::default()));
        let stdin = std::io::stdin();
        let mut rx = stdin.lock();
        let _ = self.message_loop(&mut rx, &tx, &session);
    }

    /// 服务一个已握手连接（泵 + 读循环 + 心跳 + 驱动线程）。
    pub fn serve_conn(&self, conn: ServerConn) -> Result<(), ServeError> {
        // §9.2.0：句柄 I/O 全归 pump 线程；rx/tx 是内存视图，并发同步读/写互卡
        // 在此模型下不可能发生（pipe.rs 回归用例已转绿）。
        let mut pump = conn.into_pump();
        let mut rx = pump.reader();
        let tx: Sink = Arc::new(Mutex::new(pump.writer()));
        let session = Arc::new(Mutex::new(Session::default()));
        // 每连接停止标志：消息循环退出后置位，驱动/心跳线程在下一个检查点收尾。
        let conn_stop = Arc::new(AtomicBool::new(false));

        let mut driver: Option<JoinHandle<()>> = None;
        let heartbeat = Some(self.spawn_heartbeat(tx.clone(), session.clone(), conn_stop.clone()));
        if self.cfg.driver_enabled {
            driver = Some(driver::start_driver(
                tx.clone(),
                self.view_state.clone(),
                self.frames_emitted.clone(),
                conn_stop.clone(),
            ));
        }

        let result = self.message_loop(&mut rx, &tx, &session);

        // 收尾顺序：置停止标志 → join 旁路线程（确保无残留写者）→ 停泵关句柄。
        conn_stop.store(true, Ordering::Relaxed);
        if let Some(h) = heartbeat {
            let _ = h.join();
        }
        if let Some(h) = driver {
            let _ = h.join();
        }
        pump.shutdown();
        result
    }

    fn spawn_heartbeat(
        &self,
        tx: Sink,
        session: Arc<Mutex<Session>>,
        conn_stop: Arc<AtomicBool>,
    ) -> JoinHandle<()> {
        let started = self.started;
        let frames = self.frames_emitted.clone();
        let view_state = self.view_state.clone();
        let interval = self.cfg.health_interval;
        thread::spawn(move || {
            // 周期心跳也占帧序号（从 1 起，与驱动帧同样的 seq>0 约定；应答路径另用 seq=0）。
            let mut seq: u32 = 1;
            loop {
                // 心跳间隔内分段 sleep：连接结束时快速退出。
                let mut waited = Duration::ZERO;
                while waited < interval {
                    if conn_stop.load(Ordering::Relaxed) {
                        return;
                    }
                    thread::sleep(Duration::from_millis(25));
                    waited += Duration::from_millis(25);
                }
                if conn_stop.load(Ordering::Relaxed) {
                    break;
                }
                let h = build_health(&session, &view_state, started, &frames, None);
                if send_outbound(&tx, &SidecarOutbound::Health(h), 0, seq).is_err() {
                    break; // 管道已断
                }
                seq = seq.wrapping_add(1).max(1);
            }
        })
    }

    fn message_loop(
        &self,
        rx: &mut dyn Read,
        tx: &Sink,
        session: &Arc<Mutex<Session>>,
    ) -> Result<(), ServeError> {
        loop {
            let f = match read_frame(rx) {
                Ok(f) => f,
                // 客户端断开（EOF/IO）= 正常收尾，继续服务下一个连接。
                Err(FrameError::Io(_)) | Err(FrameError::UnexpectedEof) => return Ok(()),
                Err(e) => {
                    let fatal = SidecarOutbound::Fatal(Fatal {
                        code: ErrorCode::InvalidJson,
                        message: e.to_string(),
                    });
                    let _ = send_outbound(tx, &fatal, FLAG_REPLY, 0);
                    return Err(e.into());
                }
            };
            let inbound: SidecarInbound = match decode_inbound(&f) {
                Ok(v) => v,
                Err(msg) => {
                    let fatal = SidecarOutbound::Fatal(Fatal {
                        code: ErrorCode::InvalidJson,
                        message: msg,
                    });
                    let _ = send_outbound(tx, &fatal, FLAG_REPLY, f.seq);
                    continue;
                }
            };
            // 握手前置检查：hello 之前只接受 hello。
            let is_hello = matches!(inbound, SidecarInbound::Hello(_));
            if !is_hello
                && session
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .hello
                    .is_none()
            {
                let fatal = SidecarOutbound::Fatal(Fatal {
                    code: ErrorCode::NotHandshaked,
                    message: "message before hello".into(),
                });
                let _ = send_outbound(tx, &fatal, FLAG_REPLY, f.seq);
                continue;
            }
            match inbound {
                SidecarInbound::Hello(msg) => {
                    session.lock().unwrap_or_else(|e| e.into_inner()).hello = Some(msg);
                    let ack = self.hello_ack();
                    let _ = send_outbound(tx, &SidecarOutbound::HelloAck(ack), FLAG_REPLY, f.seq);
                }
                SidecarInbound::ConfigUpdate(msg) => {
                    {
                        let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                        s.config = Some(msg.config);
                        s.config_version = msg.version;
                    }
                    let h = build_health(session, &self.view_state, self.started, &self.frames_emitted, Some(f.seq));
                    send_outbound(tx, &SidecarOutbound::Health(h), FLAG_REPLY, f.seq)?;
                }
                SidecarInbound::AnnotationRenderSync(msg) => {
                    {
                        let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                        // 快照语义：保留最新 seq（旧 seq 不回退），每次 sync 计数。
                        if msg.seq >= s.render_seq {
                            s.render_seq = msg.seq;
                            s.render_latest = serde_json::to_value(&msg.annotations).ok();
                        }
                        s.render_count += 1;
                    }
                    let h = build_health(session, &self.view_state, self.started, &self.frames_emitted, Some(f.seq));
                    send_outbound(tx, &SidecarOutbound::Health(h), FLAG_REPLY, f.seq)?;
                }
                SidecarInbound::Shutdown(_) => {
                    let h = build_health(session, &self.view_state, self.started, &self.frames_emitted, Some(f.seq));
                    send_outbound(tx, &SidecarOutbound::Health(h), FLAG_REPLY, f.seq)?;
                    self.stop.store(true, Ordering::Relaxed);
                    return Ok(());
                }
                other => {
                    // M1 未实装的控制消息：不致命，回 degrade 说明。
                    let d = SidecarOutbound::Degrade(Degrade {
                        feature: gs_protocol::messages::CapabilityId::Capture,
                        reason: ErrorCode::CapabilityUnavailable,
                        detail: format!("M1 未实装 {}", kind_name_of(&other)),
                        suggestion: "等待 M2+ 迁移捕获/标注原语".into(),
                    });
                    send_outbound(tx, &d, FLAG_REPLY, f.seq)?;
                }
            }
        }
    }

    fn hello_ack(&self) -> HelloAck {
        let magnifier_ok = magnifier::initialize_supported();
        HelloAck {
            protocol_version: PROTOCOL_VERSION,
            app_version: self.cfg.app_version.clone(),
            server_pid: std::process::id(),
            capabilities: Capabilities {
                mirror_zoom: true,
                magnifier: magnifier_ok,
                capture: false,
                tracking: false,
            },
            windows_edition: self.cfg.windows_edition.clone(),
            degraded: vec![
                DegradeInfo {
                    feature: gs_protocol::messages::CapabilityId::Capture,
                    reason: ErrorCode::CapabilityUnavailable,
                    detail: "M1 未迁移 WGC/DXGI 捕获".into(),
                },
                DegradeInfo {
                    feature: gs_protocol::messages::CapabilityId::Tracking,
                    reason: ErrorCode::CapabilityUnavailable,
                    detail: "M1 未迁移模板跟踪(S-8)".into(),
                },
            ],
        }
    }
}

fn kind_name_of(v: &SidecarInbound) -> &'static str {
    match v {
        SidecarInbound::MasterSet(_) => "master.set",
        SidecarInbound::MagnifierSet(_) => "magnifier.set",
        SidecarInbound::FxSet(_) => "fx.set",
        SidecarInbound::ZoomEnabledSet(_) => "zoom.enabled.set",
        SidecarInbound::ZoomReset(_) => "zoom.reset",
        SidecarInbound::FxStyleParams(_) => "fx.style.params",
        SidecarInbound::AnnotationAddAnchor(_) => "annotation.addAnchor",
        SidecarInbound::AnnotationReleaseAnchor(_) => "annotation.releaseAnchor",
        SidecarInbound::AnnotationRestoreAnchor(_) => "annotation.restoreAnchor",
        SidecarInbound::AnnotationClear(_) => "annotation.clear",
        SidecarInbound::SessionEnd(_) => "session.end",
        SidecarInbound::InputTextFocusSet(_) => "input.textFocus.set",
        SidecarInbound::WindowsRegister(_) => "windows.register",
        _ => "unknown",
    }
}

/// 入站帧解码：kind → SidecarInbound（payload JSON）。
fn decode_inbound(f: &Frame) -> Result<SidecarInbound, String> {
    let kind = f
        .msg_kind()
        .ok_or_else(|| format!("unknown kind code 0x{:02X}", f.kind))?;
    // 方向门：客户端只能发上行帧（code < 0x80）；is_downstream()==(code>=0x80) 是
    // sidecar→Electron 方向，收到即协议违例（ts 侧集成实测纠正了此前的反向写法）。
    if kind.is_downstream() {
        return Err(format!("kind {kind:?} is not a client-to-server message"));
    }
    serde_json::from_slice::<SidecarInbound>(&f.payload)
        .map_err(|e| format!("payload decode failed: {e}"))
}

fn build_health(
    session: &Arc<Mutex<Session>>,
    view_state: &SharedViewState,
    started: Instant,
    frames: &AtomicU64,
    reply_to: Option<u32>,
) -> Health {
    let ss = session.lock().unwrap_or_else(|e| e.into_inner());
    let vs = *view_state.lock().unwrap_or_else(|e| e.into_inner());
    Health {
        uptime_ms: started.elapsed().as_millis() as u64,
        reply_to,
        view_state: vs,
        frames_emitted: frames.load(Ordering::Relaxed),
        render_sync_seq: ss.render_seq,
        render_sync_count: ss.render_count,
        config_version: ss.config_version,
    }
}

/// 出站发送（自动分配头 seq，FLAG 透传；串行化由 Sink 互斥锁保证）。
fn send_outbound(
    tx: &Sink,
    msg: &SidecarOutbound,
    flags: u16,
    seq: u32,
) -> Result<(), ServeError> {
    let kind = msg.msg_kind();
    let bytes = encode_json_frame(kind, flags, seq, msg).map_err(ServeError::Frame)?;
    tx.lock()
        .unwrap_or_else(|e| e.into_inner())
        .write_all(&bytes)
        .map_err(|e| ServeError::Frame(FrameError::Io(e)))?;
    Ok(())
}
