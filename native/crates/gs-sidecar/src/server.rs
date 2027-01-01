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
//!
//! 结构（AGENTS.md 500 行上限）：本文件保留 Server/ServerConfig、消息循环骨架与派发、
//! helper 与测试挂载；连接与握手回程在 `server_conn.rs`，消息臂按功能拆在
//! `server_lens` / `server_fx` / `server_zoom` / `server_degrade`（上下文 `MsgCtx`，出口 `ArmOutcome`）。

use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
#[cfg(test)]
use std::thread;
use std::time::{Duration, Instant};

use gs_protocol::codec::{encode_json_frame, read_frame};
use gs_protocol::consts::{FLAG_REPLY, PROTOCOL_VERSION};
use gs_protocol::messages::{
    ErrorCode, Fatal, Health, Hello, SidecarInbound, SidecarOutbound, ViewState,
};
use gs_protocol::FrameError;

use gs_win::magnifier;
use gs_win::pipe::{PipeError, PipeServer};

use crate::driver::{SharedViewState, Sink};
use crate::fxctl::{self, FxCtl, FxReq};
use crate::input;
use crate::keyhook::{self, KeyCtl};
use crate::lensctl::{self, LensCtl};
#[cfg(test)]
use crate::stage::StageRuntime;
use crate::stage::{self, StageControl};
use gs_win::capture::CaptureProbe;

use crate::server_degrade::decode_inbound;
use crate::{server_degrade, server_fx, server_lens, server_zoom};

/// 降级真值表拆在 `server_degrade.rs`，仍经 `server::` 路径供臂模块、`server_conn.rs` 与测试的 `use super::*` 取用（`decode_inbound`/`kind_name_of` 同文件但不必再导出，只有 `server_degrade` 自己用）。
pub(crate) use crate::server_degrade::{fx_degrade_detail, fx_effective, magnifier_degrade_detail};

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
pub(crate) struct Session {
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
    pub(crate) pipe: Option<PipeServer>,
    pub(crate) cfg: ServerConfig,
    /// 全进程停止标志（收到 shutdown 时置位，run 循环退出）。
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) started: Instant,
    pub(crate) frames_emitted: Arc<AtomicU64>,
    pub(crate) view_state: SharedViewState,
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
}

/// 消息臂的控制流出口（结构重构批）：原臂的 `return Ok(())`（断本连接，`run_pipe`
/// 继续 accept 下一个）与臂末落圈顶两条出口，拆出后以本枚举带回，派发循环统一映射。
pub(crate) enum ArmOutcome {
    Continue,
    Hangup,
}

/// 消息臂共享上下文（结构重构批）：原先被 `message_loop` 臂捕获的局部与影子状态收拢于此，各臂函数只带 `(ctx, seq, msg)` 三参；影子状态用 `&mut` 以便跨帧累计。
pub(crate) struct MsgCtx<'a> {
    pub(crate) tx: &'a Sink,
    pub(crate) session: &'a Arc<Mutex<Session>>,
    pub(crate) stage: &'a Arc<StageControl>,
    pub(crate) lens: &'a Arc<LensCtl>,
    pub(crate) fx: &'a FxCtl,
    pub(crate) key_ctl: &'a mut KeyCtl,
    pub(crate) fx_base: &'a mut FxReq,
    pub(crate) master_on: &'a mut bool,
    pub(crate) view_state: &'a SharedViewState,
    pub(crate) started: Instant,
    pub(crate) frames: &'a AtomicU64,
    pub(crate) cfg: &'a ServerConfig,
}

impl Server {
    pub(crate) fn message_loop(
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
        // 拆出的臂从这里取 tx/session/stage/lens/fx/key_ctl 与两份影子状态（见 MsgCtx）。
        let mut ctx = MsgCtx {
            tx,
            session,
            stage,
            lens,
            fx,
            key_ctl,
            fx_base: &mut fx_base,
            master_on: &mut master_on,
            view_state: &self.view_state,
            started: self.started,
            frames: &self.frames_emitted,
            cfg: &self.cfg,
        };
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
                    eprintln!(
                        "[sidecar] 拒绝帧头版本不匹配的客户端：{v}（服务端 {PROTOCOL_VERSION}）"
                    );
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
            let outcome = match inbound {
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
                        ArmOutcome::Hangup
                    } else {
                        session.lock().unwrap_or_else(|e| e.into_inner()).hello = Some(msg);
                        let ack = self.hello_ack();
                        let _ =
                            send_outbound(tx, &SidecarOutbound::HelloAck(ack), FLAG_REPLY, f.seq);
                        ArmOutcome::Continue
                    }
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
                    ArmOutcome::Continue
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
                    ArmOutcome::Continue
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
                    ArmOutcome::Hangup
                }
                // —— WP3b：舞台生命周期由消息面驱动（协议消息/字段零新增）——
                SidecarInbound::ZoomEnabledSet(msg) => {
                    server_zoom::on_zoom_enabled_set(&mut ctx, f.seq, msg)?
                }
                SidecarInbound::MasterSet(msg) => server_zoom::on_master_set(&mut ctx, f.seq, msg)?,
                SidecarInbound::InputTextFocusSet(msg) => {
                    server_zoom::on_input_text_focus_set(&mut ctx, f.seq, msg)?
                }
                SidecarInbound::MagnifierSet(msg) => {
                    server_lens::on_magnifier_set(&mut ctx, f.seq, msg)?
                }
                SidecarInbound::FxSet(msg) => server_fx::on_fx_set(&mut ctx, f.seq, msg)?,
                SidecarInbound::FxStyleParams(msg) => {
                    server_fx::on_fx_style_params(&mut ctx, f.seq, msg)?
                }
                SidecarInbound::ShapeSet(msg) => server_lens::on_shape_set(&mut ctx, f.seq, msg)?,
                other => server_degrade::on_other(&mut ctx, f.seq, other)?,
            };
            match outcome {
                ArmOutcome::Hangup => return Ok(()),
                ArmOutcome::Continue => continue,
            }
        }
    }
}

pub(crate) fn build_health(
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
pub(crate) fn hooks_up() -> bool {
    input::mouse_hook_up() && keyhook::key_hook_up()
}

/// 出站发送（自动分配头 seq，FLAG 透传；串行化由 Sink 互斥锁保证）。
pub(crate) fn send_outbound(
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
