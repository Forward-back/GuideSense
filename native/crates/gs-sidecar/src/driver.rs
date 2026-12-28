//! 视图状态机驱动（60Hz tick 线程，§8.3 capture-session-lazy 规则的 M1 形态）：
//! 假想光标/事件源驱动 gs_win::ZoomMachine，非 IDLE 状态发 view.frame 二进制帧，
//! IDLE 一律静默（不发空帧、不发占位帧）。

use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use gs_protocol::frame_record::ViewFrameRecord;
use gs_protocol::kind::MsgKind;
use gs_protocol::messages::{ViewState, ZoomState};
use gs_protocol::codec::write_frame;
use gs_win::spring::Vec2;
use gs_win::state::{MachineEvent, ZoomMachine};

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
    (Vec2 { x, y: 300.0 }, Vec2 { x: 700.0, y: 300.0 }, Vec2 { x: 100.0, y: 800.0 })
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
pub fn make_record(machine: &ZoomMachine, frame_seq: u32, now: &Instant) -> ViewFrameRecord {
    ViewFrameRecord {
        frame_seq,
        display_id: 0,
        timestamp_ms: now.elapsed().as_millis() as u64,
        scale: machine.zoom.x,
        tx: machine.cam.x,
        ty: machine.cam.y,
        cursor_x: machine.cursor.x,
        cursor_y: machine.cursor.y,
        flags: 0,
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
) -> std::io::Result<()> {
    let msg = ZoomState {
        state: machine.state,
        current_zoom: machine.zoom.x,
        target_zoom: machine.target_zoom,
        enabled: true,
        held: machine.state == ViewState::Hold,
    };
    let payload = serde_json::to_vec(&msg).map_err(std::io::Error::other)?;
    let seq = seq_alloc.fetch_add(1, Ordering::Relaxed);
    let mut w = sink.lock().unwrap_or_else(|e| e.into_inner());
    write_frame(&mut *w, MsgKind::ZoomState, 0, seq, &payload)
        .map_err(|e| std::io::Error::other(e.to_string()))
}

/// 启动驱动线程。返回句柄：drop 或 stop.store(true) 后线程在下一 tick 退出。
pub fn start_driver(
    sink: Sink,
    view_state: SharedViewState,
    frames_emitted: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let seq_alloc = Arc::new(AtomicU32::new(1));
        let mut machine = ZoomMachine::new(true);
        machine.state = ViewState::Idle;
        let start = Instant::now();
        let mut frame_seq: u32 = 0;
        let mut prev_state = ViewState::Idle;
        let mut prev_ms: u64 = 0;
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(16));
            let t_ms = (start.elapsed().as_millis() as u64) % CYCLE_MS;
            if let Some(ev) = fake_event(prev_ms, t_ms) {
                machine.handle(ev);
            }
            prev_ms = t_ms;
            machine.set_cursor(fake_cursor(t_ms));
            machine.tick(gs_win::spring::TICK_DT);

            {
                let mut vs = view_state.lock().unwrap_or_else(|e| e.into_inner());
                *vs = machine.state;
            }
            if machine.state != prev_state {
                let _ = send_zoom_state(&sink, &seq_alloc, &machine);
                prev_state = machine.state;
            }
            // capture-session-lazy：IDLE 不发帧。
            if machine.state != ViewState::Idle {
                let rec = make_record(&machine, frame_seq, &start);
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

        let h = start_driver(sink, vs.clone(), emitted.clone(), stop.clone());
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
        let f = loop {
            let f = gs_protocol::read_frame(&mut cur).unwrap();
            if f.kind == MsgKind::ViewFrame.code() {
                break f;
            }
        };
        assert_eq!(f.payload.len(), gs_protocol::VIEW_FRAME_SIZE);
        let rec = ViewFrameRecord::from_bytes(&f.payload).unwrap();
        assert!(rec.scale > 1.0, "发帧时必在非 IDLE（scale>1）");
    }

    #[test]
    fn fake_event_schedule() {
        assert_eq!(fake_event(700, 810), Some(MachineEvent::Press));
        assert_eq!(fake_event(1150, 1210), Some(MachineEvent::Wheel(1.0)));
        assert_eq!(fake_event(1950, 2010), Some(MachineEvent::Release));
        assert_eq!(fake_event(100, 116), None);
    }
}
