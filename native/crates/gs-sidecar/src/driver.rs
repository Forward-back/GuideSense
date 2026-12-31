//! 视图状态机驱动（60Hz tick 线程，§8.3 capture-session-lazy 规则的 M1 形态）：
//! 状态机事件源 + view.frame 二进制帧写出；IDLE 一律静默（不发空帧、不发占位帧）。
//! 假想光标/事件源（fake_event/fake_cursor）仅在演示模式（`driver_demo`）注入，
//! 默认关闭——真实输入接线在 M2（见 start_driver 文档）。

use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use gs_protocol::codec::{encode_binary_frame, encode_json_frame, FrameError};
use gs_protocol::frame_record::ViewFrameRecord;
use gs_protocol::kind::MsgKind;
use gs_protocol::messages::{
    CapabilityId, Degrade, ErrorCode, Fatal, SidecarOutbound, ViewState, ZoomState,
};
use gs_win::spring::Vec2;
use gs_win::state::{MachineEvent, ZoomMachine};

use crate::input::{InputEvent, InputSource};
use crate::stage::{StageControl, FLAG_STAGE_SOURCE_LOST};

/// 共享写出端：任意 transport（管道/stdin-stdout）适配到 Arc<Mutex<dyn Write>>。
pub type Sink = Arc<Mutex<dyn Write + Send>>;

/// 驱动与心跳共享的会话视图状态。
pub type SharedViewState = Arc<Mutex<ViewState>>;

/// 驱动周期（ms）：IDLE 静默 → 按压 → 滚轮 → 释放 → 回收。测试可依赖固定相位。
pub const CYCLE_MS: u64 = 4000;
/// IDLE 相位长度（此区间内保证不产生任何 view.frame）。
pub const IDLE_PHASE_MS: u64 = 800;

fn phase_targets(t_ms: u64) -> (Vec2, Vec2, Vec2) {
    let x = ((t_ms as f64 / 40.0).sin() * 200.0) as f32 + 400.0;
    (
        Vec2 { x, y: 300.0 },
        Vec2 { x: 700.0, y: 300.0 },
        Vec2 { x: 100.0, y: 800.0 },
    )
}

/// 假想光标源：8 字形轨迹（相位见 phase_targets）。
pub fn fake_cursor(t_ms: u64) -> Vec2 {
    let (a, _, _) = phase_targets(t_ms);
    a
}

/// 假想事件序列：返回该 tick 应注入的事件（若有）。
pub fn fake_event(prev_t_ms: u64, t_ms: u64) -> Option<MachineEvent> {
    if prev_t_ms < IDLE_PHASE_MS && t_ms >= IDLE_PHASE_MS {
        Some(MachineEvent::Press)
    } else if prev_t_ms < IDLE_PHASE_MS + 400 && t_ms >= IDLE_PHASE_MS + 400 {
        Some(MachineEvent::Wheel(1.0))
    } else if prev_t_ms < 2000 && t_ms >= 2000 {
        Some(MachineEvent::Release)
    } else {
        None
    }
}

/// 组装一帧记录（display 0；坐标均为物理像素）。
/// `flags`：WP3b 起 bit0=FLAG_STAGE_SOURCE_LOST（view.frame 现有字段，不扩协议）。
pub fn make_record(
    machine: &ZoomMachine,
    frame_seq: u32,
    now: &Instant,
    flags: u32,
) -> ViewFrameRecord {
    ViewFrameRecord {
        frame_seq,
        display_id: 0,
        timestamp_ms: now.elapsed().as_millis() as u64,
        scale: machine.zoom.x,
        tx: machine.cam.x,
        ty: machine.cam.y,
        cursor_x: machine.cursor.x,
        cursor_y: machine.cursor.y,
        flags,
    }
}

/// 泵写通道连续反压的容忍上限（队列目数）。`PUMP_MAX_QUEUE = 2048` 条，每 tick 一次
/// 整帧写出即 1 条；连续跳帧到这个数（tick 16ms ⇒ ≈4s）说明客户端已停止排空，
/// 继续静默跳帧只会让控制面误判健康，故发一条 `Fatal` 让对方走重连。
pub const PUMP_DROP_BUDGET: u32 = 250;

/// 帧编码错误映射回 `io::Error`，**保留错误种类**（三轮审查 中危5 的根因）：
/// 旧实现把 `FrameError` 一律压成 `io::Error::other`，调用方就无法区分「反压」与
/// 「断开」，只能一律 break 退出线程。`FrameError::Io` 原样透传即可。
fn frame_io_error(e: FrameError) -> std::io::Error {
    match e {
        FrameError::Io(io) => io,
        other => std::io::Error::other(other.to_string()),
    }
}

/// 整帧一次写入（一个队列目）。`write_frame` 会写 header 与 payload 两笔，第二笔被拒
/// 即留下孤儿帧头，帧流从此永久错位；泵通道的队满恰好在背压时发生，必须避免。
fn write_bytes(sink: &Sink, bytes: &[u8]) -> std::io::Result<()> {
    let mut w = sink.lock().unwrap_or_else(|e| e.into_inner());
    w.write_all(bytes)
}

/// 写一帧 view.frame（二进制载荷，§9.2）。
pub fn write_view_frame(
    sink: &Sink,
    seq_alloc: &AtomicU32,
    rec: &ViewFrameRecord,
) -> std::io::Result<()> {
    let bytes = rec.to_bytes();
    let seq = seq_alloc.fetch_add(1, Ordering::Relaxed);
    let framed =
        encode_binary_frame(MsgKind::ViewFrame, 0, seq, &bytes).map_err(frame_io_error)?;
    write_bytes(sink, &framed)
}

/// 发一条 zoom.state JSON（状态迁移时同步语义状态给前端）。
pub fn send_zoom_state(
    sink: &Sink,
    seq_alloc: &AtomicU32,
    machine: &ZoomMachine,
    stage: &StageControl,
) -> std::io::Result<()> {
    let msg = ZoomState {
        state: machine.state,
        current_zoom: machine.zoom.x,
        target_zoom: machine.target_zoom,
        // WP3b：enabled 跟随舞台控制面（zoom.enabled.set 已应用且线程存活），不再硬编码 true。
        enabled: stage.is_enabled(),
        held: machine.state == ViewState::Hold,
    };
    let seq = seq_alloc.fetch_add(1, Ordering::Relaxed);
    // 整帧一次写入：理由同 write_view_frame（两笔写被 WouldBlock 截断 = 孤儿帧头）
    let framed = encode_json_frame(MsgKind::ZoomState, 0, seq, &msg).map_err(frame_io_error)?;
    write_bytes(sink, &framed)
}

/// 启动驱动线程。返回句柄：drop 或 stop.store(true) 后线程在下一 tick 退出。
///
/// `demo` 控制假演示循环（4s 一周期的 fake_event/fake_cursor）——默认**关闭**：
/// 它曾在真机上表现为舞台 4s 一显一隐的"频闪"，且掩盖真实输入路径。产品侧由
/// `GS_DEMO` 环境变量开启（集成测试/冒烟显式设置）；单元测试直接传参。
///
/// `input`（M2）：真实鼠标输入端。`Some(src)` 且非 demo 时每 tick：
/// ① `stage.is_enabled()` 边沿 → `MachineEvent::Enabled`；② `InputSource::poll_front`
/// （POLL_BUDGET 条/tick、FIFO 保序，审查 H3）消费 Press/Release/WheelNotch/CursorMove；
/// ③ 用 `src.cursor` 快照刷光标。tick 后反写
/// `src.wheel_swallow`（state!=Idle）与 `src.enabled_flag`（stage.is_enabled()）供钩子
/// 决定吞键。传 `None`（demo 或无钩子连接）时完全走旧路径（零输入事件 → 零帧）。
pub fn start_driver(
    sink: Sink,
    view_state: SharedViewState,
    frames_emitted: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    stage: Arc<StageControl>,
    demo: bool,
    mut input: Option<InputSource>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let seq_alloc = Arc::new(AtomicU32::new(1));
        // demo：假想源要求 machine 恒 enabled（无视 stage）——否则“舞台未 enable→无帧”
        // 之外的演示发帧旧测试失效；非 demo：enabled 由 stage.is_enabled() 边沿驱动。
        let enabled0 = if demo { true } else { stage.is_enabled() };
        let mut machine = ZoomMachine::new(enabled0);
        machine.state = ViewState::Idle;
        let start = Instant::now();
        let mut frame_seq: u32 = 0;
        let mut prev_state = ViewState::Idle;
        let mut prev_ms: u64 = 0;
        let mut prev_lost = false;
        let mut prev_enabled = enabled0;
        let mut prev_target = machine.target_zoom;
        // 连续跳帧计数（写出反压）；写出成功即归零。
        let mut drops: u32 = 0;
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(16));
            let t_ms = (start.elapsed().as_millis() as u64) % CYCLE_MS;
            if demo {
                if let Some(ev) = fake_event(prev_ms, t_ms) {
                    machine.handle(ev);
                }
                machine.set_cursor(fake_cursor(t_ms));
            } else if let Some(src) = input.as_mut() {
                // ① enabled 边沿先于按键处理：关闭时走现有 Release/Enabled(false) 回收，
                // 保证禁用瞬间不再放大（X2 吞键也在钩子侧随之停）。
                let en = stage.is_enabled();
                if en != prev_enabled {
                    machine.handle(MachineEvent::Enabled(en));
                    prev_enabled = en;
                }
                // ② 有界消费钩子事件（POLL_BUDGET 上限，FIFO 保序）：突发时把余量留给
                // 下一 tick，tick 延迟有界（审查 H3）；通道触顶时钩子侧自行放行不吞。
                for ev in src.poll_front(crate::input::POLL_BUDGET) {
                    match ev {
                        InputEvent::Press => {
                            machine.handle(MachineEvent::Press);
                        }
                        InputEvent::Release => {
                            machine.handle(MachineEvent::Release);
                        }
                        InputEvent::WheelNotch(n) => {
                            // 仅缩放激活（非 Idle）时消费：喂现有 Wheel 语义（0.05x 步进 +
                            // ZoomIn→Hold 迁移 + 1.25/2.5 钳制，见 gs-win state.rs）。
                            if machine.state != ViewState::Idle {
                                machine.handle(MachineEvent::Wheel(n as f32));
                            }
                        }
                        InputEvent::CursorMove { x, y } => {
                            machine.set_cursor(Vec2 {
                                x: x as f32,
                                y: y as f32,
                            });
                        }
                    }
                }
                // ③ 光标快照（真机路径）：最新物理坐标覆盖通道值（WM_MOUSEMOVE 高频，
                // 走原子快照而非通道，见 input.rs）。
                if let Some((x, y)) = src.cursor.get() {
                    machine.set_cursor(Vec2 {
                        x: x as f32,
                        y: y as f32,
                    });
                }
            }
            prev_ms = t_ms;
            machine.tick(gs_win::spring::TICK_DT);

            // 真实输入：tick 后反写吞键开关（用收敛后的最新 state/enabled，钩子下次读取即生效）。
            if let Some(src) = input.as_ref() {
                src.wheel_swallow
                    .store(machine.state != ViewState::Idle, Ordering::Relaxed);
                src.enabled_flag
                    .store(stage.is_enabled(), Ordering::Relaxed);
            }

            // WP3b：把 machine 现态推入舞台共享控制面（Idle→非Idle 边沿刷首按戳；
            // →Idle 清会话意图，舞台线程据此毁会话保设备、IDLE 零帧率）。
            stage.note_machine(machine.state, machine.zoom.x, machine.cursor);
            let status = stage.status_snapshot();
            if status.source_lost && !prev_lost {
                // 源丢失边沿：用现有 degrade 消息把原因带出（ADR 决策 2：不弹窗，状态可见）。
                let d = SidecarOutbound::Degrade(Degrade {
                    feature: CapabilityId::Capture,
                    reason: ErrorCode::CapabilityUnavailable,
                    detail: status
                        .reason
                        .clone()
                        .unwrap_or_else(|| "stage capture source lost".to_string()),
                    suggestion: "前台窗口恢复后将自动重建捕获会话".into(),
                });
                // 同热路径一样的队列，同样必须整帧一次写入（OCR 批1：原先两笔写且吞掉错误，
                // 头进队、载荷被拒就永久错位，而这条正是「源丢失」的唯一对外信号）。
                let seq = seq_alloc.fetch_add(1, Ordering::Relaxed);
                match encode_json_frame(MsgKind::Degrade, 0, seq, &d) {
                    Ok(bytes) => {
                        if let Err(e) = write_bytes(&sink, &bytes) {
                            eprintln!("[sidecar] driver 源丢失 degrade 帧写出失败: {e}");
                        }
                    }
                    Err(e) => eprintln!("[sidecar] driver 源丢失 degrade 帧编码失败: {e}"),
                }
            }
            prev_lost = status.source_lost;

            {
                let mut vs = view_state.lock().unwrap_or_else(|e| e.into_inner());
                *vs = machine.state;
            }
            if machine.state != prev_state {
                let _ = send_zoom_state(&sink, &seq_alloc, &machine, &stage);
                prev_state = machine.state;
            } else if machine.target_zoom != prev_target {
                // M2：目标倍率在状态不变时也会变（Hold 期间每格滚轮），同步广播供前端
                // 显示最新 target（低频：仅目标变化时发，弹簧 current 变化不广播）。
                let _ = send_zoom_state(&sink, &seq_alloc, &machine, &stage);
            }
            prev_target = machine.target_zoom;
            // capture-session-lazy：IDLE 不发帧。
            if machine.state != ViewState::Idle {
                let flags = if status.source_lost {
                    FLAG_STAGE_SOURCE_LOST
                } else {
                    0
                };
                let rec = make_record(&machine, frame_seq, &start, flags);
                match write_view_frame(&sink, &seq_alloc, &rec) {
                    Ok(()) => {
                        frame_seq = frame_seq.wrapping_add(1);
                        frames_emitted.fetch_add(1, Ordering::Relaxed);
                        drops = 0;
                    }
                    // 反压 ≠ 断开：客户端停读时泵队列先堆到 PUMP_MAX_QUEUE(2048 条 ≈17s)，
                    // 旧代码在这里一律 break ⇒ 驱动线程永久退出且无日志，而心跳线程独立照发
                    // health、view_state 冻结在最后一次快照，控制面维持 online——TS 看门狗只判
                    // 「入站静默」，看不见这个故障（docs/04 三轮审查 中危5）。
                    // 现在：跳帧 + 下一 tick 自然重试（tick=16ms 即有界退避，不额外 sleep）。
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        drops += 1;
                        if drops == 1 || drops % 60 == 0 {
                            eprintln!("[sidecar] driver 泵队列满，跳帧（连续 {drops} 次）");
                        }
                        if drops >= PUMP_DROP_BUDGET {
                            eprintln!("[sidecar] driver 连续跳帧 {drops} 次，判写出链路死亡，退出并通知控制面重连");
                            let f = SidecarOutbound::Fatal(Fatal {
                                code: ErrorCode::Internal,
                                message: "driver 写出通道持续反压，视图线程已退出".to_string(),
                            });
                            let seq = seq_alloc.fetch_add(1, Ordering::Relaxed);
                            match encode_json_frame(MsgKind::Fatal, 0, seq, &f) {
                                Ok(bytes) => {
                                    // 队列此时仍是满的，一次写极可能再次 WouldBlock ⇒ 有界重试。
                                    // 真送不到也不静默吞掉：留日志，且对端靠心跳静默看门狗兜底
                                    // （client.ts health-silence → close → 重连）。
                                    let mut sent = false;
                                    for _ in 0..20 {
                                        if write_bytes(&sink, &bytes).is_ok() {
                                            sent = true;
                                            break;
                                        }
                                        thread::sleep(Duration::from_millis(10));
                                    }
                                    if !sent {
                                        eprintln!(
                                            "[sidecar] driver Fatal 帧 200ms 内未能送达（泵队列持续满），\
                                             依赖对端 health 静默看门狗重连"
                                        );
                                    }
                                }
                                Err(e) => eprintln!("[sidecar] driver Fatal 帧编码失败: {e}"),
                            }
                            break;
                        }
                    }
                    // BrokenPipe / 其它 = 真断开：语义同旧代码，线程收尾，由控制面重连。
                    Err(_) => break,
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// 无显示器可测：把 Sink 换成内存 Cursor，跑一个完整周期，断言
    /// IDLE 相位 0 帧、非 IDLE 相位有帧、帧字节可解码。
    #[test]
    fn driver_idle_quiet_and_engaged_emits() {
        let buf = Arc::new(Mutex::new(Cursor::new(Vec::new())));
        let sink: Sink = buf.clone();
        let vs: SharedViewState = Arc::new(Mutex::new(ViewState::Idle));
        let emitted = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));

        let h = start_driver(
            sink,
            vs.clone(),
            emitted.clone(),
            stop.clone(),
            Arc::new(StageControl::new()),
            true, // 本测试测的正是演示周期发帧路径
            None,
        );
        // 等过一个完整周期再停
        std::thread::sleep(Duration::from_millis(CYCLE_MS + 300));
        stop.store(true, Ordering::Relaxed);
        let _ = h.join();

        assert!(emitted.load(Ordering::Relaxed) > 0, "非 IDLE 相位必须发帧");
        let guard = buf.lock().unwrap();
        let bytes = guard.get_ref();
        assert!(!bytes.is_empty());
        // 解到第一个 view.frame（其前可能有 zoom.state 广播帧）
        let mut cur = Cursor::new(bytes.clone());
        let mut first_zoom_state: Option<Vec<u8>> = None;
        let f = loop {
            let f = gs_protocol::read_frame(&mut cur).unwrap();
            if f.kind == MsgKind::ViewFrame.code() {
                break f;
            }
            if f.kind == MsgKind::ZoomState.code() && first_zoom_state.is_none() {
                first_zoom_state = Some(f.payload.clone());
            }
        };
        assert_eq!(f.payload.len(), gs_protocol::VIEW_FRAME_SIZE);
        let rec = ViewFrameRecord::from_bytes(&f.payload).unwrap();
        assert!(rec.scale > 1.0, "发帧时必在非 IDLE（scale>1）");
        // WP3b：未发 zoom.enabled.set → zoom.state.enabled 必须 false（不再硬编码 true）；
        // 舞台未运行也不得有源丢失标志。
        let zs: ZoomState =
            serde_json::from_slice(&first_zoom_state.expect("首帧前应已广播 zoom.state"))
                .expect("zoom.state 载荷");
        assert!(!zs.enabled, "舞台未 enable → zoom.state.enabled=false");
        assert_eq!(rec.flags & FLAG_STAGE_SOURCE_LOST, 0);
    }

    #[test]
    fn source_lost_flag_reaches_record() {
        let mut machine = ZoomMachine::new(true);
        machine.state = ViewState::ZoomIn;
        let now = Instant::now();
        let rec = make_record(&machine, 3, &now, FLAG_STAGE_SOURCE_LOST);
        assert_eq!(rec.flags, FLAG_STAGE_SOURCE_LOST);
    }

    /// 反压必须与断开**可区分**（批 1 修复 中危5）：旧实现把 `FrameError` 一律压成
    /// `io::Error::other`，调用方只能「任何写失败都 break」⇒ 泵队列满（客户端短暂停读）
    /// 会让驱动线程永久退出且无日志。现在 `WouldBlock` 原样透传，且整帧一次写入不留半帧。
    #[test]
    fn write_view_frame_preserves_wouldblock_and_is_atomic() {
        struct SinkProbe {
            fail: bool,
            buf: Vec<u8>,
        }
        impl Write for SinkProbe {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                if self.fail {
                    return Err(std::io::Error::from(std::io::ErrorKind::WouldBlock));
                }
                self.buf.extend_from_slice(data);
                Ok(data.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let mut machine = ZoomMachine::new(true);
        machine.set_cursor(Vec2 { x: 960.0, y: 540.0 });
        machine.handle(MachineEvent::Press);
        machine.tick_frame();
        let rec = make_record(&machine, 3, &Instant::now(), 0);

        // ① 反压：kind 必须是 WouldBlock（驱动据此跳帧重试，而非退出线程）
        let failing: Sink = Arc::new(Mutex::new(SinkProbe {
            fail: true,
            buf: Vec::new(),
        }));
        let seq = Arc::new(AtomicU32::new(1));
        let e = write_view_frame(&failing, &seq, &rec).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::WouldBlock);

        // ② 成功路径：缓冲里恰好一个完整帧，可被 read_frame 干净解到末尾
        let ok_buf = Arc::new(Mutex::new(SinkProbe {
            fail: false,
            buf: Vec::new(),
        }));
        let ok: Sink = ok_buf.clone();
        write_view_frame(&ok, &seq, &rec).expect("写入应成功");
        let guard = ok_buf.lock().unwrap();
        let mut cur = Cursor::new(guard.buf.clone());
        let f = gs_protocol::read_frame(&mut cur).expect("应解出一帧");
        assert_eq!(f.kind, MsgKind::ViewFrame.code());
        assert_eq!(
            cur.position() as usize,
            guard.buf.len(),
            "帧后不得留残字节（孤儿帧头 = 帧流永久错位）"
        );
    }

    #[test]
    fn fake_event_schedule() {
        assert_eq!(fake_event(700, 810), Some(MachineEvent::Press));
        assert_eq!(fake_event(1150, 1210), Some(MachineEvent::Wheel(1.0)));
        assert_eq!(fake_event(1950, 2010), Some(MachineEvent::Release));
        assert_eq!(fake_event(100, 116), None);
    }

    // ---- M2 真实输入注入（无 OS 钩子：手工塞 InputEvent 通道）----
    use crate::input::{new_input_pump, InputEvent};
    use crate::stage::StageRuntime;

    /// 无窗口 fake launcher：只陪跑 quit 轮询（防单测弹真舞台窗口，同 server 测试）。
    fn idle_launcher(rt: &StageRuntime, _g: u64) {
        while !rt.quit_requested() {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn enabled_stage() -> Arc<StageControl> {
        let s = Arc::new(StageControl::with_launcher(idle_launcher));
        s.set_enabled(true);
        s
    }

    /// 从 sink 缓冲解出全部 zoom.state（按序）。
    fn zoom_states(buf: &Arc<Mutex<Cursor<Vec<u8>>>>) -> Vec<ZoomState> {
        let bytes = buf
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_ref()
            .clone();
        let mut cur = Cursor::new(bytes);
        let mut out = Vec::new();
        while let Ok(f) = gs_protocol::read_frame(&mut cur) {
            if f.kind == MsgKind::ZoomState.code() {
                if let Ok(zs) = serde_json::from_slice::<ZoomState>(&f.payload) {
                    out.push(zs);
                }
            }
        }
        out
    }

    /// 末条某状态的 zoom.state 的 target_zoom（广播随事件推进，取最后一次）。
    fn last_target(buf: &Arc<Mutex<Cursor<Vec<u8>>>>, st: ViewState) -> Option<f32> {
        zoom_states(buf)
            .into_iter()
            .rev()
            .find(|z| z.state == st)
            .map(|z| z.target_zoom)
    }

    fn wait_for_state(vs: &SharedViewState, want: ViewState, budget: Duration) -> bool {
        let t0 = Instant::now();
        while t0.elapsed() < budget {
            if *vs.lock().unwrap_or_else(|e| e.into_inner()) == want {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    /// Press→Wheel×2→Release 全链路（demo=false + 注入通道）：状态序列 + target 值。
    #[test]
    fn real_input_press_wheel_release_sequence() {
        let buf = Arc::new(Mutex::new(Cursor::new(Vec::new())));
        let sink: Sink = buf.clone();
        let vs: SharedViewState = Arc::new(Mutex::new(ViewState::Idle));
        let emitted = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (source, hook) = new_input_pump(64);
        let tx = hook.sender();
        let stage = enabled_stage();

        let h = start_driver(
            sink,
            vs.clone(),
            emitted.clone(),
            stop.clone(),
            stage.clone(),
            false,
            Some(source),
        );
        std::thread::sleep(Duration::from_millis(40)); // enabled0 落地一 tick

        tx.send(InputEvent::Press).unwrap();
        assert!(
            wait_for_state(&vs, ViewState::ZoomIn, Duration::from_millis(500)),
            "Press → ZoomIn"
        );
        assert!(emitted.load(Ordering::Relaxed) > 0, "非 Idle 相位必须发帧");
        // Press 后 target=1.5
        assert!(
            last_target(&buf, ViewState::ZoomIn).is_some_and(|t| (t - 1.5).abs() < 1e-5),
            "Press → target 1.5，实得 {:?}",
            last_target(&buf, ViewState::ZoomIn)
        );

        // 两格向上（PRD 0.05/格：1.5 → 1.60，对齐任务点名的 Hold 且 target=1.60）
        for _ in 0..2 {
            tx.send(InputEvent::WheelNotch(1)).unwrap();
        }
        assert!(
            wait_for_state(&vs, ViewState::Hold, Duration::from_millis(500)),
            "Wheel → Hold"
        );
        std::thread::sleep(Duration::from_millis(120)); // 让两格在同一/相邻 tick 全部落地
        assert!(
            last_target(&buf, ViewState::Hold).is_some_and(|t| (t - 1.60).abs() < 1e-4),
            "两格滚轮后 target=1.60（0.05 步进），实得 {:?}",
            last_target(&buf, ViewState::Hold)
        );

        // 松开 → ZoomOut → 弹簧收敛 → Idle
        tx.send(InputEvent::Release).unwrap();
        assert!(
            wait_for_state(&vs, ViewState::Idle, Duration::from_millis(900)),
            "Release → …→ Idle"
        );
        stop.store(true, Ordering::Relaxed);
        let _ = h.join();

        let states: Vec<ViewState> = zoom_states(&buf).iter().map(|z| z.state).collect();
        assert!(states.contains(&ViewState::ZoomIn));
        assert!(states.contains(&ViewState::Hold));
        assert!(states.contains(&ViewState::ZoomOut));
        assert!(states.contains(&ViewState::Idle));
    }

    /// 滚轮钳制经驱动链路：大量上格停在 2.5，大量下格停在 1.25（PRD A3 范围）。
    #[test]
    fn real_input_wheel_clamps() {
        let buf = Arc::new(Mutex::new(Cursor::new(Vec::new())));
        let sink: Sink = buf.clone();
        let vs: SharedViewState = Arc::new(Mutex::new(ViewState::Idle));
        let emitted = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (source, hook) = new_input_pump(64);
        let tx = hook.sender();
        let stage = enabled_stage();

        let h = start_driver(
            sink,
            vs.clone(),
            emitted.clone(),
            stop.clone(),
            stage.clone(),
            false,
            Some(source),
        );
        std::thread::sleep(Duration::from_millis(40));
        tx.send(InputEvent::Press).unwrap();
        assert!(
            wait_for_state(&vs, ViewState::ZoomIn, Duration::from_millis(500)),
            "Press → ZoomIn"
        );

        for _ in 0..50 {
            tx.send(InputEvent::WheelNotch(1)).unwrap();
        }
        std::thread::sleep(Duration::from_millis(160));
        assert!(
            last_target(&buf, ViewState::Hold).is_some_and(|t| (t - 2.5).abs() < 1e-5),
            "上界钳制 2.5，实得 {:?}",
            last_target(&buf, ViewState::Hold)
        );

        for _ in 0..80 {
            tx.send(InputEvent::WheelNotch(-1)).unwrap();
        }
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            last_target(&buf, ViewState::Hold).is_some_and(|t| (t - 1.25).abs() < 1e-5),
            "下界钳制 1.25，实得 {:?}",
            last_target(&buf, ViewState::Hold)
        );

        stop.store(true, Ordering::Relaxed);
        let _ = h.join();
    }

    /// IDLE 下的滚轮事件被忽略（未先 Press）：不发帧、状态不动。
    #[test]
    fn real_input_wheel_ignored_while_idle() {
        let buf = Arc::new(Mutex::new(Cursor::new(Vec::new())));
        let sink: Sink = buf.clone();
        let vs: SharedViewState = Arc::new(Mutex::new(ViewState::Idle));
        let emitted = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (source, hook) = new_input_pump(64);
        let tx = hook.sender();
        let stage = enabled_stage();

        let h = start_driver(
            sink,
            vs.clone(),
            emitted.clone(),
            stop.clone(),
            stage.clone(),
            false,
            Some(source),
        );
        std::thread::sleep(Duration::from_millis(60));
        for _ in 0..5 {
            tx.send(InputEvent::WheelNotch(1)).unwrap();
        }
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(
            *vs.lock().unwrap_or_else(|e| e.into_inner()),
            ViewState::Idle,
            "未 Press 时滚轮不得激活状态机"
        );
        assert_eq!(emitted.load(Ordering::Relaxed), 0, "IDLE 零帧");
        stop.store(true, Ordering::Relaxed);
        let _ = h.join();
    }

    /// 回归钉扩展：demo=false + input=None → 跑过假周期边沿（>CYCLE_MS）仍零帧、零 zoom.state。
    #[test]
    fn demo_false_no_input_zero_frames() {
        let buf = Arc::new(Mutex::new(Cursor::new(Vec::new())));
        let sink: Sink = buf.clone();
        let vs: SharedViewState = Arc::new(Mutex::new(ViewState::Idle));
        let emitted = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let stage = enabled_stage();

        let h = start_driver(
            sink,
            vs.clone(),
            emitted.clone(),
            stop.clone(),
            stage.clone(),
            false,
            None,
        );
        std::thread::sleep(Duration::from_millis(CYCLE_MS + 200));
        assert_eq!(emitted.load(Ordering::Relaxed), 0, "无输入无假周期 → 零帧");
        assert!(
            zoom_states(&buf).is_empty(),
            "无状态变化 → 无 zoom.state 广播"
        );
        stop.store(true, Ordering::Relaxed);
        let _ = h.join();
    }

    /// 回归钉扩展：demo=false + 空通道（Some 但从不 send）→ 零帧（钩子失败静默态等价）。
    #[test]
    fn demo_false_empty_channel_zero_frames() {
        let buf = Arc::new(Mutex::new(Cursor::new(Vec::new())));
        let sink: Sink = buf.clone();
        let vs: SharedViewState = Arc::new(Mutex::new(ViewState::Idle));
        let emitted = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (source, _hook) = new_input_pump(16);
        let stage = enabled_stage();

        let h = start_driver(
            sink,
            vs.clone(),
            emitted.clone(),
            stop.clone(),
            stage.clone(),
            false,
            Some(source),
        );
        std::thread::sleep(Duration::from_millis(CYCLE_MS + 200));
        assert_eq!(emitted.load(Ordering::Relaxed), 0, "空通道 → 零帧");
        stop.store(true, Ordering::Relaxed);
        let _ = h.join();
    }

    /// enabled=false 中途翻转：已放大态（ZoomIn）时关开关 → 走 ZOOM_OUT 回收，不卡放大。
    #[test]
    fn real_input_disable_mid_zoom_reverts() {
        let buf = Arc::new(Mutex::new(Cursor::new(Vec::new())));
        let sink: Sink = buf.clone();
        let vs: SharedViewState = Arc::new(Mutex::new(ViewState::Idle));
        let emitted = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (source, hook) = new_input_pump(64);
        let tx = hook.sender();
        let stage = enabled_stage();

        let h = start_driver(
            sink,
            vs.clone(),
            emitted.clone(),
            stop.clone(),
            stage.clone(),
            false,
            Some(source),
        );
        std::thread::sleep(Duration::from_millis(40));
        tx.send(InputEvent::Press).unwrap();
        assert!(wait_for_state(
            &vs,
            ViewState::ZoomIn,
            Duration::from_millis(500)
        ));

        stage.set_enabled(false); // zoom.enabled.set=false 边沿
        assert!(
            wait_for_state(&vs, ViewState::Idle, Duration::from_millis(900)),
            "中途关闭 → 回收至 Idle"
        );
        stop.store(true, Ordering::Relaxed);
        let _ = h.join();
    }
}
