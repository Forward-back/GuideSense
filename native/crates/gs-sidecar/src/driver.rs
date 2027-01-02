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
use gs_protocol::messages::{InputPassthrough, InputShortcut};
use gs_win::spring::Vec2;
use gs_win::state::{MachineEvent, ZoomMachine};

use crate::input::{InputEvent, InputSource};
use crate::keyhook::{KeyEvent, KeySource};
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
pub(crate) fn write_bytes(sink: &Sink, bytes: &[u8]) -> std::io::Result<()> {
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
    let framed = encode_binary_frame(MsgKind::ViewFrame, 0, seq, &bytes).map_err(frame_io_error)?;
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
    // 载荷必须走 SidecarOutbound 联合（内部 tag `kind`）：裸 ZoomState 缺 `kind`，与
    // `src/main/src/sidecar/types.ts:209 ZoomStateMsg` 的声明不符，且会让任何按联合解析
    // 的读者（tests/pipe_ipc.rs parse_outbound）在此 panic（批 5C C2.5 实测）。
    let framed = encode_json_frame(
        MsgKind::ZoomState,
        0,
        seq,
        &SidecarOutbound::ZoomState(msg),
    )
    .map_err(frame_io_error)?;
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
///
/// `key_input`（批 3）：键盘钩子产出的**已解析动作**，出网为 `input.shortcut` /
/// `input.passthrough`。出网点选在 driver 而不是消息循环：消息循环阻塞在 `read_frame`，
/// 没有周期性检查点，按键风暴时出网帧会无限积压；driver 每 tick 本就有界消费。
pub fn start_driver(
    sink: Sink,
    view_state: SharedViewState,
    frames_emitted: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    stage: Arc<StageControl>,
    demo: bool,
    mut input: Option<InputSource>,
    key_input: Option<KeySource>,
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
        // 批 4：已应用的 config.update version（0＝没收过快照，用出厂参数）。
        // `None` = 还没应用过任何快照（出厂参数在跑）。不用 0 当哨兵：见 stage.rs 的
        // `StageConfig::version` 说明（协议未排除 version 0 的快照）。
        let mut cfg_seen: Option<u64> = None;
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(16));
            let t_ms = (start.elapsed().as_millis() as u64) % CYCLE_MS;
            // 批 4：快照里的缩放参数生效点。每 tick 一次 version 比对（无变化只一次锁读），
            // 变了才喂 machine——`ZoomMachine` 只归本线程所有，跨线程改它没有第二条路。
            if let Some((v, p)) = stage.zoom_params_if_changed(cfg_seen) {
                cfg_seen = Some(v);
                if machine.set_params(p) {
                    eprintln!(
                        "[sidecar-driver] 缩放参数生效（config v{v}）：按压 {:.2}x 范围 {:.2}–{:.2}x 步进 {:.2}x",
                        p.idle_target, p.wheel_min, p.wheel_max, p.wheel_step
                    );
                }
            }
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
            // 批 3：键盘动作出网。刻意排在鼠标输入分支**之外**——鼠标钩子不在场
            // （探测失败/未开 GS_INPUT_HOOK）时，快捷键仍要能出网。
            // 有界消费（POLL_BUDGET/tick）沿用鼠标侧背压口径；写出失败不重试：
            // 快捷键是一次性动作，隔了一 tick 再补发等于在用户没按的时候触发功能。
            if let Some(ks) = key_input.as_ref() {
                for ev in ks.poll_front() {
                    let out = match ev {
                        KeyEvent::Shortcut { action, pressed } => {
                            SidecarOutbound::InputShortcut(InputShortcut {
                                action: action.to_string(),
                                pressed,
                            })
                        }
                        KeyEvent::Passthrough { pressed } => {
                            SidecarOutbound::InputPassthrough(InputPassthrough { pressed })
                        }
                    };
                    let seq = seq_alloc.fetch_add(1, Ordering::Relaxed);
                    match encode_json_frame(out.msg_kind(), 0, seq, &out) {
                        Ok(bytes) => {
                            if let Err(e) = write_bytes(&sink, &bytes) {
                                eprintln!("[sidecar] driver 键盘动作帧写出失败: {e}");
                            }
                        }
                        Err(e) => eprintln!("[sidecar] driver 键盘动作帧编码失败: {e}"),
                    }
                }
            }
            // 改触发键的兜底（批 4）：正按着旧键的那次按压再也等不到匹配按钮的 up
            // （钩子只认当前触发键），server 改键时置位，这里喂一次 Release 解开放大。
            // 必须排在输入泵**之后**（OCR 批4 中危）：否则本 tick 队列里积压的 Press
            // 会在 Release 之后把状态机再推进 HOLD，兜底形同空转。
            if stage.take_release() {
                machine.handle(MachineEvent::Release);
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
#[path = "driver_tests.rs"]
mod tests;
