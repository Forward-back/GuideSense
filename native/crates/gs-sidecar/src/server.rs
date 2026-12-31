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
use crate::input::{self, InputSource, InstalledHook};
#[cfg(test)]
use crate::stage::StageRuntime;
use crate::stage::{self, StageControl};
use gs_win::capture::CaptureProbe;

/// 服务端可配参数（测试会缩短心跳间隔）。
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub health_interval: Duration,
    /// 是否在连接建立时启动 60Hz 驱动线程（stdio transport 关闭）。
    pub driver_enabled: bool,
    /// 驱动线程内的假演示周期（4s 一轮 fake_event）——默认关，见 driver.rs 文档；
    /// 产品进程由 `GS_DEMO` 环境变量映射到此字段，进程内测试直接构造。
    pub driver_demo: bool,
    /// M2：是否在驱动启动时装全局鼠标钩子（WH_MOUSE_LL，吞 X2/滚轮）。**默认 false**：
    /// 装全局钩子会扰动真实输入，必须显式开启（产品侧 `GS_INPUT_HOOK=1`；且 demo=true 时
    /// 强制不装，二者语义互斥）。非交互会话装钩子失败 → 发 Degrade + 静默零帧，不 crash。
    pub input_hook: bool,
    pub app_version: String,
    pub windows_edition: String,
    /// 捕获能力探测（默认 stage::probe_capture_cached——进程级缓存一次，lead 指令；
    /// 单测注入 fake 直接看 hello_ack/zoom.enabled.set 联动）。
    pub capture_probe: fn() -> CaptureProbe,
    /// 舞台线程入口（默认 stage::run_stage_loop；单测注入无窗 fake 防真窗口弹出）。
    pub stage_launcher: stage::StageLauncher,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            health_interval: Duration::from_millis(1000),
            driver_enabled: true,
            driver_demo: false,
            input_hook: false,
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            windows_edition: "windows-11".to_string(),
            capture_probe: stage::probe_capture_cached,
            stage_launcher: stage::run_stage_loop,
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
        let stage = Arc::new(StageControl::with_launcher(self.cfg.stage_launcher));
        let stdin = std::io::stdin();
        let mut rx = stdin.lock();
        let _ = self.message_loop(&mut rx, &tx, &session, &stage);
        stage.shutdown();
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
        // WP3b：舞台控制面（driver 推状态 + 消息循环启停共享；线程只在 zoom.enabled.set=true 起）。
        let stage = Arc::new(StageControl::with_launcher(self.cfg.stage_launcher));

        // M2：真实鼠标输入。仅当显式开启（input_hook）且非演示、且驱动在跑时建通道 +
        // 装全局钩子。默认不装——装 WH_MOUSE_LL 会扰动真实输入，产品侧由 GS_INPUT_HOOK=1 开。
        let mut input_source: Option<InputSource> = None;
        let mut input_hook: Option<InstalledHook> = None;
        let want_hook = self.cfg.input_hook && !self.cfg.driver_demo && self.cfg.driver_enabled;

        let mut driver: Option<JoinHandle<()>> = None;
        let heartbeat = Some(self.spawn_heartbeat(tx.clone(), session.clone(), conn_stop.clone()));
        if want_hook {
            let (source, sink) = input::new_input_pump(input::CHANNEL_CAP);
            input_source = Some(source);
            match input::install(sink) {
                Ok(inst) => {
                    input_hook = Some(inst);
                    eprintln!(
                        "[sidecar] 真实鼠标钩子已安装（WH_MOUSE_LL；X2/滚轮吞键开关由 driver 每 tick 反写）"
                    );
                }
                Err(e) => {
                    // 装钩子失败（非交互会话/受限）：发 Degrade，driver 以空通道静默运行
                    // （零帧），不 crash（决策 2 精神：状态可见、不弹窗）。
                    eprintln!("[sidecar] 鼠标钩子安装失败 → 降级静默: {e}");
                    let d = SidecarOutbound::Degrade(Degrade {
                        feature: gs_protocol::messages::CapabilityId::MirrorZoom,
                        reason: ErrorCode::Win32Error,
                        detail: format!("鼠标钩子安装失败: {e}"),
                        suggestion:
                            "确认处于交互式桌面会话（非服务/锁屏）；缩放状态机其余部分不受影响"
                                .into(),
                    });
                    let _ = send_outbound(&tx, &d, 0, 1);
                }
            }
        }
        if self.cfg.driver_enabled {
            driver = Some(driver::start_driver(
                tx.clone(),
                self.view_state.clone(),
                self.frames_emitted.clone(),
                conn_stop.clone(),
                stage.clone(),
                self.cfg.driver_demo,
                input_source,
            ));
        }

        let result = self.message_loop(&mut rx, &tx, &session, &stage);

        // 收尾顺序：置停止标志 → join 心跳/驱动（无残留写者）→ 停钩子（WM_QUIT+限时 join，泵线程内
        // unhook，不悬挂）→ 舞台线程（stop_session 先行，再毁窗口与设备，WP3b）→ 停泵关句柄。
        conn_stop.store(true, Ordering::Relaxed);
        if let Some(h) = heartbeat {
            let _ = h.join();
        }
        if let Some(h) = driver {
            let _ = h.join();
        }
        if let Some(h) = input_hook {
            h.stop();
        }
        stage.shutdown();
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
        stage: &Arc<StageControl>,
    ) -> Result<(), ServeError> {
        loop {
            let f = match read_frame(rx) {
                Ok(f) => f,
                // 客户端断开（EOF/IO）= 正常收尾，继续服务下一个连接。
                Err(FrameError::Io(_)) | Err(FrameError::UnexpectedEof) => return Ok(()),
                // 帧头版本字节不符 = 老客户端。必须报成 VersionMismatch：若落到下面的
                // InvalidJson 兜底，控制面会按「JSON 解析失败」一路退避重连（OCR 批1），
                // 而这条路径才是真实世界里版本不匹配的主入口（帧头版本与 Hello 里的同一个常量）。
                Err(FrameError::BadVersion(v)) => {
                    let fatal = SidecarOutbound::Fatal(Fatal {
                        code: ErrorCode::VersionMismatch,
                        message: format!("frame header version {v} != server {PROTOCOL_VERSION}"),
                    });
                    let _ = send_outbound(tx, &fatal, FLAG_REPLY, 0);
                    eprintln!("[sidecar] 拒绝帧头版本不匹配的客户端：{v}（服务端 {PROTOCOL_VERSION}）");
                    return Ok(());
                }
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
                    // 批 1 补齐（docs/02-架构设计.md §9「协议版本号随握手校验；主版本不匹配时拒绝
                    // 连接」是已定规格未落地）：原先只验帧头版本（codec.rs）与 TS 侧回包
                    // （supervisor.ts 比 ack.protocolVersion），入站 Hello.protocol_version 从不看，
                    // 老客户端连上新服务端会静默按错语义跑。ErrorCode::VersionMismatch 此前全仓未用。
                    if msg.protocol_version != PROTOCOL_VERSION {
                        let fatal = SidecarOutbound::Fatal(Fatal {
                            code: ErrorCode::VersionMismatch,
                            message: format!(
                                "hello protocolVersion {} != server {}",
                                msg.protocol_version, PROTOCOL_VERSION
                            ),
                        });
                        let _ = send_outbound(tx, &fatal, FLAG_REPLY, f.seq);
                        eprintln!(
                            "[sidecar] 拒绝协议版本不匹配的客户端：{}（服务端 {}）",
                            msg.protocol_version, PROTOCOL_VERSION
                        );
                        // 不写 session.hello：语义等价「未握手」。返回 Ok(()) 关掉本连接，
                        // run_pipe 继续 accept 下一个（§9.5：单连接失败不影响服务进程）。
                        return Ok(());
                    }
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
                    let h = build_health(
                        session,
                        &self.view_state,
                        self.started,
                        &self.frames_emitted,
                        Some(f.seq),
                    );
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
                    let h = build_health(
                        session,
                        &self.view_state,
                        self.started,
                        &self.frames_emitted,
                        Some(f.seq),
                    );
                    send_outbound(tx, &SidecarOutbound::Health(h), FLAG_REPLY, f.seq)?;
                }
                SidecarInbound::Shutdown(_) => {
                    let h = build_health(
                        session,
                        &self.view_state,
                        self.started,
                        &self.frames_emitted,
                        Some(f.seq),
                    );
                    send_outbound(tx, &SidecarOutbound::Health(h), FLAG_REPLY, f.seq)?;
                    self.stop.store(true, Ordering::Relaxed);
                    return Ok(());
                }
                // —— WP3b：舞台生命周期由消息面驱动（协议消息/字段零新增）——
                SidecarInbound::ZoomEnabledSet(msg) => {
                    if msg.enabled {
                        // 探测失败 → degrade 报原因；sidecar 存活与其余消息处理不受影响。
                        let probe = (self.cfg.capture_probe)();
                        if probe.supported {
                            stage.set_enabled(true);
                            eprintln!("[sidecar] zoom.enabled.set=true → 舞台线程启动（设备/帧池/隐藏窗口，不建会话）");
                            let h = build_health(
                                session,
                                &self.view_state,
                                self.started,
                                &self.frames_emitted,
                                Some(f.seq),
                            );
                            send_outbound(tx, &SidecarOutbound::Health(h), FLAG_REPLY, f.seq)?;
                        } else {
                            let reason = probe
                                .reason
                                .unwrap_or_else(|| "capture probe failed (no detail)".to_string());
                            eprintln!("[sidecar] zoom.enabled.set rejected: {reason}");
                            let d = SidecarOutbound::Degrade(Degrade {
                                feature: gs_protocol::messages::CapabilityId::Capture,
                                reason: ErrorCode::CapabilityUnavailable,
                                detail: reason,
                                suggestion: "检查 GPU 驱动/前台窗口类型；能力来自进程级探测缓存"
                                    .into(),
                            });
                            send_outbound(tx, &d, FLAG_REPLY, f.seq)?;
                        }
                    } else {
                        stage.set_enabled(false);
                        eprintln!(
                            "[sidecar] zoom.enabled.set=false → 舞台销毁（stop_session→窗口→设备）"
                        );
                        let h = build_health(
                            session,
                            &self.view_state,
                            self.started,
                            &self.frames_emitted,
                            Some(f.seq),
                        );
                        send_outbound(tx, &SidecarOutbound::Health(h), FLAG_REPLY, f.seq)?;
                    }
                }
                SidecarInbound::MasterSet(msg) if !msg.enabled => {
                    // 总开关 off：舞台一并停（避免窗口滞留）；消息本身仍按 M1 语义回 degrade。
                    stage.set_enabled(false);
                    let d = SidecarOutbound::Degrade(Degrade {
                        feature: gs_protocol::messages::CapabilityId::Capture,
                        reason: ErrorCode::CapabilityUnavailable,
                        detail: "M1 未实装 master.set（off 已顺带停舞台）".into(),
                        suggestion: "等待 M2+ 迁移捕获/标注原语".into(),
                    });
                    send_outbound(tx, &d, FLAG_REPLY, f.seq)?;
                }
                SidecarInbound::MagnifierSet(msg) if !msg.enabled => {
                    // WP3b 接线修正（M1 遗留耦合）：magnifier off 曾顺带销毁舞台——
                    // 但放大镜是独立开关，关闭它不应杀掉镜像舞台（zoom.enabled.set=false
                    // 与 master off 才是舞台生命周期边界，见上两臂）。
                    let d = SidecarOutbound::Degrade(Degrade {
                        feature: gs_protocol::messages::CapabilityId::Capture,
                        reason: ErrorCode::CapabilityUnavailable,
                        detail: "M1 未实装 magnifier.set（舞台不受本消息影响）".into(),
                        suggestion: "等待 M2+ 迁移捕获/标注原语".into(),
                    });
                    send_outbound(tx, &d, FLAG_REPLY, f.seq)?;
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
        self.hello_ack_for((self.cfg.capture_probe)())
    }

    /// hello_ack 构造（单测直接传探测结果，绕开进程缓存）。能力位/degraded 联动：
    /// probe 成功 → capture=true 且无 Capture degrade 条目；失败 → capture=false +
    /// 动态 degrade（detail=探测原因，含 DPI 感知状态）。原静态 "M1 未迁移 WGC/DXGI
    /// 捕获" 条目已按探测结果动态化。
    fn hello_ack_for(&self, probe: CaptureProbe) -> HelloAck {
        // 批 1 修正（三轮审查 高2「能力位失真」）：能力位表示「这条能力现在可用」，
        // 不是「相关 DLL 存在」。magnifier.set 是恒回 Unsupported 的桩
        // （gs-win/src/magnifier.rs::set_zoom_factor），故报 false 并附 degrade 条目，
        // 否则工具条放大镜按钮可点、点了只收到一条运行期 degrade，用户以为是自己点坏了。
        // Magnification.dll 的 FFI 探测值降级为 detail 文案素材（区分「DLL 缺导出」与「未实装」）。
        let magnifier_dll_ok = magnifier::initialize_supported();
        if !probe.supported {
            eprintln!(
                "[sidecar] capture 探测失败 → capabilities.capture=false: {}",
                probe.reason.as_deref().unwrap_or("未知原因")
            );
        }
        let mut degraded = Vec::new();
        if !probe.supported {
            degraded.push(DegradeInfo {
                feature: gs_protocol::messages::CapabilityId::Capture,
                reason: ErrorCode::CapabilityUnavailable,
                detail: probe
                    .reason
                    .clone()
                    .unwrap_or_else(|| "WGC/DXGI capture probe failed (no detail)".to_string()),
            });
        }
        degraded.push(DegradeInfo {
            feature: gs_protocol::messages::CapabilityId::Magnifier,
            reason: ErrorCode::CapabilityUnavailable,
            detail: format!(
                "M1 未实装 magnifier.set（Magnification.dll 探测={}）",
                magnifier_dll_ok
            ),
        });
        degraded.push(DegradeInfo {
            feature: gs_protocol::messages::CapabilityId::Tracking,
            reason: ErrorCode::CapabilityUnavailable,
            detail: "M1 未迁移模板跟踪(S-8)".into(),
        });
        HelloAck {
            protocol_version: PROTOCOL_VERSION,
            app_version: self.cfg.app_version.clone(),
            server_pid: std::process::id(),
            capabilities: Capabilities {
                // 镜像缩放依赖捕获源：probe 失败时舞台无源可映（capture 条目已说明原因），
                // 位仍报 true 等于让前端在一个空舞台上开缩放。
                mirror_zoom: probe.supported,
                magnifier: false,
                capture: probe.supported,
                tracking: false,
            },
            windows_edition: self.cfg.windows_edition.clone(),
            degraded,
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
fn send_outbound(tx: &Sink, msg: &SidecarOutbound, flags: u16, seq: u32) -> Result<(), ServeError> {
    let kind = msg.msg_kind();
    let bytes = encode_json_frame(kind, flags, seq, msg).map_err(ServeError::Frame)?;
    tx.lock()
        .unwrap_or_else(|e| e.into_inner())
        .write_all(&bytes)
        .map_err(|e| ServeError::Frame(FrameError::Io(e)))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    use gs_protocol::messages::{Hello, MasterSet, SidecarInbound, ZoomEnabledSet};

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
}
