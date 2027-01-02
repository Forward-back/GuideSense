//! 连接建立与握手回程（自 `server.rs` 拆出，AGENTS.md 500 行上限）。
//!
//! 本文件仍是 `impl Server` 块：`run_pipe` 的 accept 循环、`serve_conn`（泵 + 驱动线程 +
//! 鼠标/键盘钩子接线 + 收尾顺序）、`serve_stdio` 兜底、心跳线程 `spawn_heartbeat`、
//! 以及 `hello_ack` 的构造。I/O 模型与单连接语义见 `server.rs` 头注释；消息循环本体在
//! `crate::server`，本文件负责把它挂上连接并善后。方法体逐字搬移，行为与拆分前一致。

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use gs_protocol::consts::PROTOCOL_VERSION;
use gs_protocol::messages::{
    Capabilities, Degrade, DegradeInfo, ErrorCode, HelloAck, SidecarOutbound,
};
use gs_win::capture::CaptureProbe;
use gs_win::pipe::{PipeError, ServerConn};

use crate::driver::{self, Sink};
use crate::fxctl::{FxCtl, FxOut};
use crate::input::{self, InputSource, InstalledHook};
use crate::keyhook::{self, KeyCtl};
use crate::lensctl::LensCtl;
use crate::server::{
    build_health, fx_degrade_detail, hooks_up, magnifier_degrade_detail, send_outbound, ServeError,
    Server, Session,
};
use crate::stage::StageControl;

impl Server {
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
        // 批 5C C2.5：给特效线程接上上行通道，`fx.spot.shown` 才发得出去（`FxCtl` 每条连接
        // 新建一份，故不存在「旧连接的 sink 被写第二次」的跨连接问题）。seq 自建即可：
        // driver 的分配器不外露（`driver.rs:168`），本帧只做事件通知，不参与任何去重口径。
        fx.attach_out(FxOut {
            sink: tx.clone(),
            seq: Arc::new(AtomicU32::new(1)),
        });
        let stdin = std::io::stdin();
        let mut rx = stdin.lock();
        // stdio 兜底路径不建 driver 线程，也就不装键盘钩子（批 3）：用一个不会装钩的
        // 空控制器满足消息循环的总开关语义。
        let mut key_ctl = keyhook::KeyCtl::detached();
        let _ = self.message_loop(&mut rx, &tx, &session, &stage, &lens, &fx, &mut key_ctl);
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
        // 批 5C C2.5：同 `serve_stdio`——特效线程要能上报「压暗层亮了/灭了」，主进程据此
        // 重排标注层与工具条（事件驱动，取代原来只在设置提交时排一次）。
        fx.attach_out(FxOut {
            sink: tx.clone(),
            seq: Arc::new(AtomicU32::new(1)),
        });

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
            stage.clone(),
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

        let result = self.message_loop(&mut rx, &tx, &session, &stage, &lens, &fx, &mut key_ctl);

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
        stage: Arc<StageControl>,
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
                match magnifier_degrade_detail(
                    lens.request().enabled,
                    st.open,
                    st.last_error.as_deref(),
                ) {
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
                match fx_degrade_detail(
                    fx.request().visible(),
                    fs.visible,
                    fs.last_error.as_deref(),
                ) {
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
                // 批 6B（ADR-0009 决策 4）：钉住目标失效 → 回退自动 + 一次事件。
                // 与放大镜/特效同一套「只在边沿推」写法；这里天然只报一次（`poll_target` 用
                // CAS 把目标清成 0），所以不需要额外的 latch。停滞计数由 `poll_target` 自持。
                //
                // 判据必须用 `session_desired()`（按住触发键、想要会话）**不是** `ready`：
                // `ready` 只表示设备/帧池/舞台窗口已开，`zoom.enabled.set=true` 后连 IDLE 也恒
                // 为 true，用它当「想要会话」会把「用户选好了目标、这一阵没按住放大」判成
                // 采集失败，约 3 秒后无故清掉用户的选择（批 6 OCR 的 critical，已复现）。
                let session_active = stage.status_snapshot().session_active;
                if let Some(ev) = crate::server_window::poll_target(
                    &stage,
                    stage.session_desired(),
                    session_active,
                ) {
                    eprintln!(
                        "[sidecar] 钉住舞台目标失效 → WindowInvalidated: {:?}",
                        ev.reason
                    );
                    if send_outbound(&tx, &SidecarOutbound::WindowInvalidated(ev), 0, seq).is_err() {
                        return;
                    }
                }
                let h = build_health(&session, &view_state, started, &frames, None);
                if send_outbound(&tx, &SidecarOutbound::Health(h), 0, seq).is_err() {
                    break; // 管道已断
                }
                seq = seq.wrapping_add(1).max(1);
            }
        })
    }

    pub(crate) fn hello_ack(&self) -> HelloAck {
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
                detail: "Magnification.dll 未导出 MagInitialize/MagUninitialize，放大镜不可用"
                    .into(),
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
                // 批 5C C3：QuickJS 随本 crate 无条件编入（`Cargo.toml` 的 `rquickjs`），
                // 没有运行期探测——能起来就支持。真正的把关在设置页：拿不到这个位（老 sidecar）
                // 一律按 false 处理，不发送 `script.set`。
                // `Some(true)`：本版本随 QuickJS 编入。控制面（`script-panel.tsx`）只在明确读到
                // `true` 时才开自定义脚本区，`undefined`/`false` 一律按不可用隐藏（OCR 批 5C C3 中危）。
                script_sandbox: Some(true),
                // 批 6B：本批只落 **stage 侧**钉住数据面（`stage_target.rs` + 三处读取点），
                // `window.list.req` / `window.target.set` 的 message_loop 臂与枚举还没接，
                // 照实报 false——控制面按 `=== true` 才发上行 `window.*`（老 sidecar 收到
                // 未知 kind 会 Fatal 断连）。臂落地时由那一批翻成 `Some(true)`。
                // 批 6B 落地：`window.list.req`/`window.target.set` 两臂已进 message_loop
                // （`server_window.rs`），钉住目标的失效回退由心跳轮询驱动 ⇒ 报 true。
                window_target: Some(true),
            },
            windows_edition: self.cfg.windows_edition.clone(),
            degraded,
        }
    }
}
