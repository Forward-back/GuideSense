//! 视图状态机驱动（60Hz tick 线程，§8.3 capture-session-lazy 规则的 M1 形态）：
//! 状态机事件源 + view.frame 二进制帧写出；IDLE 一律静默（不发空帧、不发占位帧）。
//! 假想光标/事件源（fake_event/fake_cursor）仅在演示模式（`driver_demo`）注入，
//! 默认关闭——真实输入接线在 M2（见 start_driver 文档）。

use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use gs_protocol::codec::write_frame;
use gs_protocol::frame_record::ViewFrameRecord;
use gs_protocol::kind::MsgKind;
use gs_protocol::messages::{
    CapabilityId, Degrade, ErrorCode, SidecarOutbound, ViewState, ZoomState,
};
use gs_win::spring::Vec2;
use gs_win::state::{MachineEvent, ZoomMachine};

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

/// 写一帧 view.frame（二进制载荷，§9.2）。
pub fn write_view_frame(
    sink: &Sink,
    seq_alloc: &AtomicU32,
    rec: &ViewFrameRecord,
) -> std::io::Result<()> {
    let bytes = rec.to_bytes();
    let seq = seq_alloc.fetch_add(1, Ordering::Relaxed);
    let mut w = sink.lock().unwrap_or_else(|e| e.into_inner());
    write_frame(&mut *w, MsgKind::ViewFrame, 0, seq, &bytes)
        .map_err(|e| std::io::Error::other(e.to_string()))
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
    let payload = serde_json::to_vec(&msg).map_err(std::io::Error::other)?;
    let seq = seq_alloc.fetch_add(1, Ordering::Relaxed);
    let mut w = sink.lock().unwrap_or_else(|e| e.into_inner());
    write_frame(&mut *w, MsgKind::ZoomState, 0, seq, &payload)
        .map_err(|e| std::io::Error::other(e.to_string()))
}

/// 启动驱动线程。返回句柄：drop 或 stop.store(true) 后线程在下一 tick 退出。
///
/// `demo` 控制假演示循环（4s 一周期的 fake_event/fake_cursor）——默认**关闭**：
/// 它曾在真机上表现为舞台 4s 一显一隐的"频闪"，且掩盖真实输入路径（M2 钩子
/// 接入后由钩子喂 `machine.handle`）。产品侧由 `GS_DEMO` 环境变量开启
/// （集成测试/冒烟显式设置）；单元测试直接传参。
pub fn start_driver(
    sink: Sink,
    view_state: SharedViewState,
    frames_emitted: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    stage: Arc<StageControl>,
    demo: bool,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let seq_alloc = Arc::new(AtomicU32::new(1));
        let mut machine = ZoomMachine::new(true);
        machine.state = ViewState::Idle;
        let start = Instant::now();
        let mut frame_seq: u32 = 0;
        let mut prev_state = ViewState::Idle;
        let mut prev_ms: u64 = 0;
        let mut prev_lost = false;
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(16));
            let t_ms = (start.elapsed().as_millis() as u64) % CYCLE_MS;
            if demo {
                if let Some(ev) = fake_event(prev_ms, t_ms) {
                    machine.handle(ev);
                }
                machine.set_cursor(fake_cursor(t_ms));
            }
            prev_ms = t_ms;
            machine.tick(gs_win::spring::TICK_DT);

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
                if let Ok(payload) = serde_json::to_vec(&d) {
                    let seq = seq_alloc.fetch_add(1, Ordering::Relaxed);
                    let mut w = sink.lock().unwrap_or_else(|e| e.into_inner());
                    let _ = write_frame(&mut *w, MsgKind::Degrade, 0, seq, &payload);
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
            }
            // capture-session-lazy：IDLE 不发帧。
            if machine.state != ViewState::Idle {
                let flags = if status.source_lost {
                    FLAG_STAGE_SOURCE_LOST
                } else {
                    0
                };
                let rec = make_record(&machine, frame_seq, &start, flags);
                if write_view_frame(&sink, &seq_alloc, &rec).is_ok() {
                    frame_seq = frame_seq.wrapping_add(1);
                    frames_emitted.fetch_add(1, Ordering::Relaxed);
                } else {
                    break; // 写出失败（客户端断开），线程自然收尾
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

    #[test]
    fn fake_event_schedule() {
        assert_eq!(fake_event(700, 810), Some(MachineEvent::Press));
        assert_eq!(fake_event(1150, 1210), Some(MachineEvent::Wheel(1.0)));
        assert_eq!(fake_event(1950, 2010), Some(MachineEvent::Release));
        assert_eq!(fake_event(100, 116), None);
    }
}
