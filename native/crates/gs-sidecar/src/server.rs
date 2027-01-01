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
use crate::keyhook::{self, KeyCtl};
use crate::lensctl::{self, LensCtl};
use crate::fxctl::{self, hide_flag_from_json, style_from_json, FxCtl, FxReq};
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
    /// 放大镜线程入口（批 5A；默认 lensctl::run_lens_loop，单测注入无窗 fake
    /// 以免在开发机/CI 上弹真放大镜窗）。
    pub lens_launcher: lensctl::LensLauncher,
    /// 批 5B：光标特效线程入口注入点（单测换 fake，不在 CI 里建真 layered 窗）。
    pub fx_launcher: fxctl::FxLauncher,
    /// 系统放大镜可用性探测（默认 `gs_win::magnifier::initialize_supported`，查
    /// Magnification.dll 导出）。hello_ack 的 `capabilities.magnifier` 位与
    /// `magnifier.set` 的能力门**共用这一处**（OCR 批 5A：二者不得各查各的，否则出现
    /// 「按钮可用但消息被拒」）；单测注入 fake 才能确定性地演两条分支。
    pub magnifier_probe: fn() -> bool,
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
            lens_launcher: lensctl::run_lens_loop,
            fx_launcher: fxctl::run_fx_loop,
            magnifier_probe: magnifier::initialize_supported,
        }
    }
}

/// 连接会话内存（快照语义：只存最新的，不回读业务）。
#[derive(Default)]
struct Session {
    hello: Option<Hello>,
    /// 最近一次 `config.update` 的原样留档（供 status/以后观测）。缩放相关键已在
    /// 批 4 接进热路径（`snapshot::parse_zoom` → StageControl + input 原子），
    /// 其余键（capture.*/fx.*/toolbar.*）仍由控制平面自释义，这里只留档不消费。
    #[allow(dead_code)]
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
        let lens = Arc::new(LensCtl::with_launcher(self.cfg.lens_launcher));
        let fx = Arc::new(FxCtl::with_launcher(self.cfg.fx_launcher));
        let stdin = std::io::stdin();
        let mut rx = stdin.lock();
        // stdio 兜底路径不建 driver 线程，也就不装键盘钩子（批 3）：用一个不会装钩的
        // 空控制器满足消息循环的总开关语义。
        let mut key_ctl = keyhook::KeyCtl::detached();
        let _ = self
            .message_loop(&mut rx, &tx, &session, &stage, &lens, &fx, &mut key_ctl);
        stage.shutdown();
        lens.shutdown();
        fx.shutdown();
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
        // 批 5A：放大镜控制面（自有 UI 线程，独立于舞台线程，见 lensctl.rs 文档）。
        let lens = Arc::new(LensCtl::with_launcher(self.cfg.lens_launcher));
        // 批 5B：光标特效控制面（独立线程 + 自有 layered 窗，见 fxctl.rs 文档）。
        let fx = Arc::new(FxCtl::with_launcher(self.cfg.fx_launcher));

        // M2：真实鼠标输入。仅当显式开启（input_hook）且非演示、且驱动在跑时建通道 +
        // 装全局钩子。默认不装——装 WH_MOUSE_LL 会扰动真实输入，产品侧由 GS_INPUT_HOOK=1 开。
        let mut input_source: Option<InputSource> = None;
        let mut input_hook: Option<InstalledHook> = None;
        let want_hook = self.cfg.input_hook && !self.cfg.driver_demo && self.cfg.driver_enabled;

        let mut driver: Option<JoinHandle<()>> = None;
        let heartbeat = Some(self.spawn_heartbeat(
            tx.clone(),
            session.clone(),
            conn_stop.clone(),
            lens.clone(),
            fx.clone(),
        ));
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
        // 批 3：键盘低级钩子。通道在连接建立时一次创建、由 driver 长期消费，钩子本体
        // 由总开关反复装/摘（`docs/02-架构设计.md` §3.3 第六轮口径「开即装、关即摘」）：
        // 摘钩只是不再产生事件，接收端不随之生死，重复装卸不必重建通道。
        // 与鼠标同一道环境门（`GS_INPUT_HOOK`）：默认不装，避免单测/CI 劫持真实键盘。
        let (key_source, key_sink) = keyhook::new_key_pump();
        // 环境门在这里就落进控制器（OCR 批 3 #3）：`KeyCtl::new` 会报「允许装钩」，
        // 若无条件 `new`，随后收到 `master.set(true)` 就会在单测/CI/`GS_DRIVER=0`/demo
        // 路径上装真钩子——那些路径没有 driver 消费通道，却照样吞键，等于劫持用户键盘。
        // 门关时用 `detached()`：只翻门、永不装钩。
        let mut key_ctl = if want_hook {
            KeyCtl::new(key_sink)
        } else {
            drop(key_sink);
            KeyCtl::detached()
        };
        if want_hook && input::master_on() {
            match key_ctl.enable() {
                Ok(()) => eprintln!("[sidecar] 键盘钩子已安装（WH_KEYBOARD_LL；总开关 off 即摘）"),
                Err(e) => {
                    eprintln!("[sidecar] 键盘钩子安装失败 → 降级静默: {e}");
                    let d = SidecarOutbound::Degrade(Degrade {
                        feature: gs_protocol::messages::CapabilityId::InputHooks,
                        reason: ErrorCode::Win32Error,
                        detail: format!("键盘钩子安装失败: {e}"),
                        suggestion: "控制平面保留 globalShortcut 兜底快捷键".into(),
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
                Some(key_source),
            ));
        }

        let result = self
            .message_loop(&mut rx, &tx, &session, &stage, &lens, &fx, &mut key_ctl);

        // 收尾顺序：置停止标志 → join 心跳/驱动（无残留写者）→ 停钩子（WM_QUIT+限时 join，泵线程内
        // unhook，不悬挂）→ 舞台线程（stop_session 先行，再毁窗口与设备，WP3b）→ 停泵关句柄。
        conn_stop.store(true, Ordering::Relaxed);
        if let Some(h) = heartbeat {
            let _ = h.join();
        }
        if let Some(h) = driver {
            let _ = h.join();
        }
        // 键盘钩子在鼠标钩子之前摘：它的泵线程只发管道帧，驱动已 join，无并发写者。
        key_ctl.disable();
        // OCR 批 3 #4：进程级门随连接复位。`run_pipe` 会继续 accept 下一个客户端，
        // 不复位则下一条连接的握手期就带着上一条会话的 master/focus 去装钩、吞键。
        input::set_master_on(false);
        input::set_text_focus(false);
        if let Some(h) = input_hook {
            h.stop();
        }
        stage.shutdown();
        lens.shutdown();
        fx.shutdown();
        pump.shutdown();
        result
    }

    fn spawn_heartbeat(
        &self,
        tx: Sink,
        session: Arc<Mutex<Session>>,
        conn_stop: Arc<AtomicBool>,
        lens: Arc<LensCtl>,
        fx: Arc<FxCtl>,
    ) -> JoinHandle<()> {
        let started = self.started;
        let frames = self.frames_emitted.clone();
        let view_state = self.view_state.clone();
        let interval = self.cfg.health_interval;
        thread::spawn(move || {
            // 周期心跳也占帧序号（从 1 起，与驱动帧同样的 seq>0 约定；应答路径另用 seq=0）。
            let mut seq: u32 = 1;
            // 放大镜故障是否已上报过：只在边沿推一次 Degrade，恢复后重新武装（OCR 批 5A）。
            let mut mag_bad = false;
            // 特效层建窗失败的边沿上报，同一套口径（批 5B）。
            let mut fx_bad = false;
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
                let st = lens.status();
                match magnifier_degrade_detail(lens.request().enabled, st.open, st.last_error.as_deref())
                {
                    Some(detail) if !mag_bad => {
                        mag_bad = true;
                        eprintln!("[sidecar] 放大镜未生效 → Degrade: {detail}");
                        let d = SidecarOutbound::Degrade(Degrade {
                            feature: gs_protocol::messages::CapabilityId::Magnifier,
                            reason: ErrorCode::Win32Error,
                            detail,
                            suggestion:
                                "关掉再打开放大镜可重试（连续失败 5 次后 sidecar 会暂停自动重试）；整屏缩放与标注不受影响"
                                    .into(),
                        });
                        if send_outbound(&tx, &d, 0, seq).is_err() {
                            return;
                        }
                    }
                    Some(_) => {}
                    None => mag_bad = false,
                }
                // 批 5B：特效层开不起来（非交互会话、DIB 分配失败）同样只在边沿推一次，
                // 否则用户勾了高亮环却看不到任何东西，控制平面还以为特效正常。
                let fs = fx.status();
                match fx_degrade_detail(fx.request().visible(), fs.visible, fs.last_error.as_deref()) {
                    Some(detail) if !fx_bad => {
                        fx_bad = true;
                        eprintln!("[sidecar] 光标特效未生效 → Degrade: {detail}");
                        let d = SidecarOutbound::Degrade(Degrade {
                            feature: gs_protocol::messages::CapabilityId::Overlay,
                            reason: ErrorCode::Win32Error,
                            detail,
                            suggestion:
                                "关掉再打开任一特效可重试（连续失败 5 次后 sidecar 暂停自动重试）；放大镜与整屏缩放不受影响"
                                    .into(),
                        });
                        if send_outbound(&tx, &d, 0, seq).is_err() {
                            return;
                        }
                    }
                    Some(_) => {}
                    None => fx_bad = false,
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
        lens: &Arc<LensCtl>,
        fx: &FxCtl,
        key_ctl: &mut KeyCtl,
    ) -> Result<(), ServeError> {
        // 批 5B：特效请求的影子状态。`fx.set` 只带三个开关、`fx.style.params` 只带样式、
        // `master.set` 只带总开关，三份输入在这里合成一份 `FxReq` 再下发——任何一侧都不
        // 独占状态，也就不会出现「谁后发谁把别人的字段清零」。
        let mut fx_base = FxReq::default();
        let mut master_on = false;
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
                    // 批 4：全量快照接进热路径。缩放参数交给 StageControl（driver 每 tick
                    // 拉取后喂 ZoomMachine），触发键交给 input 的进程级原子（钩子回调
                    // 即时读，不重装钩子）。接纳的快照另留一份在 Session 里供观测。
                    let snap = crate::snapshot::parse_zoom(&msg.config);
                    // 只有版本号前进才应用（缩放参数与触发键一起）：重连重发的旧快照若也
                    // 应用，一份「只带部分键」的快照会把已生效参数覆盖回出厂值。
                    if !stage.set_zoom_params(msg.version, snap.params) {
                        eprintln!(
                            "[sidecar-server] config v{} 不比已应用的更新，忽略该快照",
                            msg.version
                        );
                    } else {
                        let prev_button = crate::input::hold_button_id();
                        if !crate::input::set_hold_button(snap.hold_button) {
                            // parse_zoom 只会给出 XBUTTON1/XBUTTON2；走到这里说明解析跑偏。
                            eprintln!(
                                "[sidecar-server] 触发键 {:?} 无法应用，保持 {prev_button:?}",
                                snap.hold_button
                            );
                        }
                        if prev_button != crate::input::hold_button_id() {
                            // 正按着旧触发键的按压再也等不到匹配的 up（钩子只认新键），
                            // 请求 driver 喂一次 Release，免得 machine 卡在 HOLD（批 4）。
                            stage.request_release();
                        }
                        eprintln!(
                            "[sidecar-server] config v{} 已落：按压 {:.2}x 范围 {:.2}–{:.2}x 步进 {:.2}x 触发键 {:?}",
                            msg.version,
                            snap.params.idle_target,
                            snap.params.wheel_min,
                            snap.params.wheel_max,
                            snap.params.wheel_step,
                            crate::input::hold_button_id()
                        );
                        // 记账必须与「是否应用」同源（OCR 批4 中危）：`Health.config_version`
                        // 的契约是**已应用**的版本（gs-protocol messages.rs 注释）。原先无条件
                        // 记账会让被忽略的旧快照把版本号写成未生效的那一份——Main 进程重启后
                        // outbox 从 1 重新起算时尤其明显：health 报 v1、实际跑 v7 参数，
                        // 控制面/集成测试按 config_version 判「配置已生效」会得假阳性。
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
                SidecarInbound::MasterSet(msg) => {
                    // 批 3：总开关真正接管输入钩子在场（docs/02 §3.3 第六轮口径「开即装、
                    // 关即摘」；PRD FR-03 + §8.3）。语义边界：
                    // - off：摘键盘钩子 + 顺带停舞台（沿用旧语义，避免窗口滞留），并把
                    //   `MASTER_ON` 门置 false —— 鼠标钩子即便还在场也立刻不吞键。
                    //   （OCR 批 3 #8：鼠标钩子那一侧原本从不读 `MASTER_ON`，只读
                    //   `zoom.enabled.set` 的两个门，于是 master off 之后侧键仍被吞；
                    //   现在 `input::hook_proc` 把 `!master_on()` 也并入抑制条件。）
                    // - on：只保证钩子在场，**不动舞台**：缩放启用仍由 `zoom.enabled.set`
                    //   决定，总开关管的是「GuideSense 是否在场拦截输入」。
                    // 应答从「恒回 M1 未实装 degrade」改成 health：`inputHooks` 位就是
                    // 本次操作的结论，控制平面据此决定 globalShortcut 兜底去留。
                    if msg.enabled {
                        master_on = true;
                        input::set_master_on(true);
                        fx.set(fx_effective(&fx_base, true));
                        if let Err(e) = key_ctl.enable() {
                            eprintln!("[sidecar-server] master.set(true) 装键盘钩子失败: {e}");
                            let d = SidecarOutbound::Degrade(Degrade {
                                feature: gs_protocol::messages::CapabilityId::InputHooks,
                                reason: ErrorCode::Win32Error,
                                detail: format!("键盘钩子安装失败: {e}"),
                                suggestion: "控制平面继续用 globalShortcut 兜底该动作".into(),
                            });
                            // flags 0（OCR 批 3 #18）：本臂随后一定用 health 回同一个 seq，
                            // degrade 再带 FLAG_REPLY 就成了「一个 seq 两个应答」。
                            send_outbound(tx, &d, 0, 1)?;
                        }
                    } else {
                        master_on = false;
                        input::set_master_on(false);
                        key_ctl.disable();
                        stage.set_enabled(false);
                        // 批 5A：总开关关 ⇒ 局部放大镜一并隐藏（docs/01-产品需求文档.md:97
                        // 「关即全部停用」）。控制平面其实也会跟着发 magnifier.set(false)，
                        // 这里是 sidecar 侧的兜底：不依赖对端顺序，避免关掉总开关后透镜还挂着。
                        lens.stop();
                        // 特效同一条口径（批 5B）：关层但留线程，重开总开关即刻恢复跟随。
                        fx.stop();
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
                SidecarInbound::InputTextFocusSet(msg) => {
                    // 批 3：真消费。此前这条消息落到 `other` 臂回「M1 未实装」，而
                    // docs/02:37/:157 写的是「只被接收计数」——两头都不实（批 3 记录）。
                    // 写进 `input` 的进程级门：鼠标与键盘钩子下一帧起读到同一结论，
                    // 于是「聚焦期间不吞键、不劫持滚轮、不触发按住键」一次到位
                    // （PRD §8.3 / FR-15:267；已吞待配的侧键 up 仍由决策表补 Release）。
                    input::set_text_focus(msg.focused);
                    let h = build_health(
                        session,
                        &self.view_state,
                        self.started,
                        &self.frames_emitted,
                        Some(f.seq),
                    );
                    send_outbound(tx, &SidecarOutbound::Health(h), FLAG_REPLY, f.seq)?;
                }
                SidecarInbound::MagnifierSet(msg) => {
                    // 批 5A：真消费。此前 off 臂回 degrade、on 臂落 catch-all，两头都是桩。
                    // 参数写进共享请求，放大镜线程下一拍（16ms）建窗/改倍率/关窗；
                    // 舞台不受本消息影响（WP3b 结论保留：zoom.enabled.set 与 master off
                    // 才是舞台生命周期边界）。
                    //
                    // 口径修正（OCR 批 5A 中危）：本拍回的 `Health` **不含放大镜字段**，
                    // 所以它只能说明「参数已收下」，不能当作「窗已建好」——建窗在线程里异步发生。
                    // 两处补口：① 系统放大镜不可用时直接回 `Degrade{Magnifier}`，不假装接受；
                    // ② 运行时建窗失败由心跳线程按边沿推 `Degrade{Magnifier}`（见
                    // `magnifier_degrade_detail`），控制平面由此能区分「放大镜开着」与「以为开着」。
                    if msg.enabled && !(self.cfg.magnifier_probe)() {
                        let d = SidecarOutbound::Degrade(Degrade {
                            feature: gs_protocol::messages::CapabilityId::Magnifier,
                            reason: ErrorCode::CapabilityUnavailable,
                            detail: "系统放大镜不可用（magnification.dll / WC_MAGNIFIER 探测失败）".into(),
                            suggestion: "本机无法启用局部放大镜；整屏缩放与标注不受影响".into(),
                        });
                        send_outbound(tx, &d, FLAG_REPLY, f.seq)?;
                    } else {
                        lens.set_params(msg.enabled, msg.zoom, msg.width, msg.height);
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
                SidecarInbound::FxSet(msg) => {
                    // 批 5B：三个开关落到特效线程的请求槽（真消费点 `fxctl.rs`）。与
                    // magnifier 同口径：本拍回的 `Health` 只说明「参数已收下」，建层在
                    // 线程里异步发生；运行时失败由心跳按边沿推 `Degrade{Overlay}`。
                    fx_base.ring = msg.highlight_ring;
                    fx_base.ripple = msg.ripple;
                    fx_base.spotlight = msg.spotlight;
                    fx.set(fx_effective(&fx_base, master_on));
                    if msg.spotlight {
                        // 聚光本批只做数据面（协议有字段、绘制未实装）。这条在请求边界
                        // 当场说清，不等心跳边沿——用户勾上后半天没反馈最难查。
                        let d = SidecarOutbound::Degrade(Degrade {
                            feature: gs_protocol::messages::CapabilityId::Overlay,
                            reason: ErrorCode::CapabilityUnavailable,
                            detail: "聚光（spotlight）本版本未实装，已忽略该项".into(),
                            suggestion: "高亮环与涟漪照常生效；聚光随批 5C 形状通道一起做".into(),
                        });
                        // flags 0（同 master.set 臂）：随后 Health 才带 FLAG_REPLY，
                        // 一个 seq 挂两个应答会让控制平面误判。
                        send_outbound(tx, &d, 0, 1)?;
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
                SidecarInbound::FxStyleParams(msg) => {
                    // 样式通道 = IPC 全量参数（owner 问答卡口径）。脏键逐条夹取并留话，
                    // 不整帧作废；脚本失败（`error` 非空）回落内置默认并回 Degrade —
                    // 这正是 `gs-protocol/src/messages.rs:236` 注释定的语义。
                    // 脚本失败与脏键要分开说：前者是**整份样式重置**，后者是逐项夹取，
                    // 建议文案不同（OCR 批 5B 中危 5）。`ErrorCode` 里没有「脚本失败」这一码，
                    // 新增要改协议并重生成 TS 类型，代价大于收益，故用 detail/suggestion 区分。
                    let script_failed = msg.error.is_some();
                    let notes = match &msg.error {
                        Some(err) => {
                            fx_base.style = Default::default();
                            fx_base.ripple_style = Default::default();
                            vec![format!("特效脚本失败，已回落内置默认样式: {err}")]
                        }
                        None => {
                            let (ring, ripple, mut notes) = style_from_json(&msg.params);
                            fx_base.style = ring;
                            fx_base.ripple_style = ripple;
                            let (hide, hide_note) = hide_flag_from_json(&msg.params);
                            if let Some(h) = hide {
                                fx_base.hide_system_cursor = h;
                            }
                            notes.extend(hide_note);
                            notes
                        }
                    };
                    fx.set(fx_effective(&fx_base, master_on));
                    if notes.is_empty() {
                        let h = build_health(
                            session,
                            &self.view_state,
                            self.started,
                            &self.frames_emitted,
                            Some(f.seq),
                        );
                        send_outbound(tx, &SidecarOutbound::Health(h), FLAG_REPLY, f.seq)?;
                    } else {
                        let d = SidecarOutbound::Degrade(Degrade {
                            feature: gs_protocol::messages::CapabilityId::Overlay,
                            reason: ErrorCode::InvalidJson,
                            detail: notes.join("；"),
                            suggestion: if script_failed {
                                "脚本这次没给出可用样式，已整份回落内置默认；修好脚本或关掉自定义即恢复".into()
                            } else {
                                "越界的样式项已按默认值处理，其余参数照常生效".into()
                            },
                        });
                        send_outbound(tx, &d, FLAG_REPLY, f.seq)?;
                    }
                }
                SidecarInbound::ShapeSet(msg) => {
                    // 批 5C C1：统一形状消息按 target 分流（owner 第七轮追加卡 Q5）。
                    use gs_protocol::messages::ShapeTarget;
                    match msg.target {
                        ShapeTarget::Magnifier => {
                            // 明显不可用的多边形在请求边界当场拒绝，不等线程下一拍才发现——
                            // 形状留在上一份，控制平面能立刻看到原因（尺寸相关的夹取诊断由线程
                            // 写进 last_error，随心跳上报，理由见 `MagnifierSet` 臂的口径修正）。
                            let unusable = msg.shape.as_ref().is_some_and(|s| {
                                s.kind == gs_protocol::messages::ShapeKind::Polygon
                                    && s.vertices.len() < 6
                            });
                            if unusable {
                                let d = SidecarOutbound::Degrade(Degrade {
                                    feature: gs_protocol::messages::CapabilityId::Magnifier,
                                    reason: ErrorCode::InvalidJson,
                                    detail: "多边形顶点少于 3 个，形状未生效".into(),
                                    suggestion: "vertices 是 x,y 交替的归一化数组，至少 6 个分量".into(),
                                });
                                send_outbound(tx, &d, FLAG_REPLY, f.seq)?;
                            } else {
                                lens.set_shape(msg.shape);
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
                        ShapeTarget::Spotlight => {
                            // 聚光的绘制本批 C2 才落地，形状参数先不接受：存一份没人读的状态
                            // 会让控制平面误以为生效（同 `FxSet` 里 spotlight 的处置口径）。
                            let d = SidecarOutbound::Degrade(Degrade {
                                feature: gs_protocol::messages::CapabilityId::Overlay,
                                reason: ErrorCode::CapabilityUnavailable,
                                detail: "聚光形状本版本未生效（聚光绘制尚未实装）".into(),
                                suggestion: "形状真相源已就绪，随批 5C C2 聚光遮罩一并生效".into(),
                            });
                            send_outbound(tx, &d, FLAG_REPLY, f.seq)?;
                        }
                    }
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
        // 批 1 修正（三轮审查 高2「能力位失真」）：能力位表示「这条能力现在可用」。
        // 批 5A 起 `magnifier.set` 已接放大镜线程（`lensctl.rs`），故 `magnifier` 位改由
        // Magnification.dll 的导出探测裁决：缺 MagInitialize/MagUninitialize 的机器上
        // `WC_MAGNIFIER` 确实开不起来 ⇒ 报 false 并附 degrade 条目。此前恒 false 是因为
        // 消息本身还是桩（`gs_win::magnifier::set_zoom_factor` 那套系统放大镜 FFI 仍未启用，
        // 本批走的是 lens.rs 的 `WC_MAGNIFIER` 路线）。工具条按钮可用性跟着这位走。
        let magnifier_dll_ok = (self.cfg.magnifier_probe)();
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
        if !magnifier_dll_ok {
            degraded.push(DegradeInfo {
                feature: gs_protocol::messages::CapabilityId::Magnifier,
                reason: ErrorCode::CapabilityUnavailable,
                detail: "Magnification.dll 未导出 MagInitialize/MagUninitialize，放大镜不可用".into(),
            });
        }
        degraded.push(DegradeInfo {
            feature: gs_protocol::messages::CapabilityId::Tracking,
            reason: ErrorCode::CapabilityUnavailable,
            detail: "M1 未迁移模板跟踪(S-8)".into(),
        });
        // 批 3：`inputHooks` 位照实报（下方 capabilities），但**握手期不推 degrade 条目**
        // （OCR 批 3 #5）：`master.set` 是握手之后才到的，此刻键盘钩子必然还没装，推这条
        // 会让控制平面的 degrade 台账（`src/main/src/sidecar/degrade.ts` 只 upsert、只有
        // 重连才清空）在整个会话里挂着「输入钩子未在场」的假告警。
        // 真失败另有出口：装钩失败时本文件会单发一条同 feature 的 degrade 帧（startup 与
        // `master.set(true)` 两处），那才是需要提示用户的时刻。
        HelloAck {
            protocol_version: PROTOCOL_VERSION,
            app_version: self.cfg.app_version.clone(),
            server_pid: std::process::id(),
            capabilities: Capabilities {
                // 镜像缩放依赖捕获源：probe 失败时舞台无源可映（capture 条目已说明原因），
                // 位仍报 true 等于让前端在一个空舞台上开缩放。
                mirror_zoom: probe.supported,
                // 批 5A：静态接线完成，可用性由 DLL 探测决定（见上方注释）。
                magnifier: magnifier_dll_ok,
                capture: probe.supported,
                tracking: false,
                input_hooks: hooks_up(),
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
        SidecarInbound::ShapeSet(_) => "shape.set",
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

/// 纯函数（OCR 批 5A 中危）：**要求开着** + **窗未建立** + **线程留有失败诊断** ⇒ 返回要上报的
/// 降级文案，否则 `None`。
///
/// 为何要三个条件一起看：`magnifier.set(true)` 当拍只表示参数已收下，建窗在放大镜线程里
/// 异步发生（下一拍 16ms），所以 `!open` 单独出现多半只是还没轮到；而 `last_error.is_some()`
/// 说明线程真试过并失败了（`MagInitialize` 返回 FALSE、非交互会话等）。心跳按本函数在
/// **边沿**推一次 `Degrade{Magnifier}`，避免「用户以为放大镜开着、屏幕上什么都没有」。
pub(crate) fn magnifier_degrade_detail(
    req_enabled: bool,
    open: bool,
    last_error: Option<&str>,
) -> Option<String> {
    if req_enabled && !open {
        last_error.map(str::to_owned)
    } else {
        None
    }
}

/// 总开关与用户开关合成一份特效请求（批 5B 的唯一合成点）。
///
/// 为什么在消息循环里合成，而不是把 master 位塞进 `FxReq` 让线程自己判：`FxReq` 表达的是
/// 「这一拍该画什么」，总开关表达的是「GuideSense 是否在在场拦截输入」——后者还同时管着
/// 两个钩子与舞台。混进请求会让特效线程变成总开关的第二个执行点，两处读同一原子迟早分叉。
pub(crate) fn fx_effective(base: &FxReq, master_on: bool) -> FxReq {
    FxReq {
        enabled: master_on,
        ..base.clone()
    }
}

/// 特效降级判定（纯函数，与 `magnifier_degrade_detail` 同构）：
/// 只有「按请求该看见」而「线程报没画出来」且留有失败原因时才推 Degrade。
/// `visible` 单独为 false 不算故障——刚下发还没轮到下一拍是常态。
pub(crate) fn fx_degrade_detail(
    want_visible: bool,
    visible: bool,
    last_error: Option<&str>,
) -> Option<String> {
    if want_visible && !visible {
        last_error.map(str::to_owned)
    } else {
        None
    }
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
        input_hooks: hooks_up(),
    }
}

/// `inputHooks` 的唯一算法（hello_ack 与心跳共用，二者不能给出矛盾结论）：
/// 鼠标与键盘两个低级钩子**都**在场才算接管。键盘钩子由总开关装卸，故总开关 off 时
/// 该位自动转 false，Main 恢复 `globalShortcut`（协议里 health 带这位的理由见
/// `gs-protocol/src/messages.rs::Health.input_hooks` 注释）。
fn hooks_up() -> bool {
    input::mouse_hook_up() && keyhook::key_hook_up()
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
#[path = "server_tests.rs"]
pub(crate) mod tests;

/// 放大镜相关用例（`magnifier.set` 三条）单独成文件：`server_tests.rs` 加完批 5A 用例已
/// 超 AGENTS.md 的 500 行上限，共享构造器由 `tests` 以 `pub(crate)` 提供。
#[cfg(test)]
#[path = "server_lens_tests.rs"]
mod lens_tests;

/// 批 5B 的特效用例（`fx.set` / `fx.style.params` 消费链路与降级真值表）拆在外侧文件，
/// 同样是本模块的子模块，故服务端私有项照常可见。
#[cfg(test)]
#[path = "server_fx_tests.rs"]
mod fx_tests;
