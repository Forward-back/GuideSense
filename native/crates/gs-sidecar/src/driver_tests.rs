//! driver.rs 的单元测试。
//!
//! 自 driver.rs 尾部整体拆出（AGENTS.md「超 500 行文件触及即拆」：
//! 先按测试/产品分文件，产品侧的按职责拆分随后续批次），内容逐字未改。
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
        None, // 批 3：无键盘钩子通道（本用例不装钩）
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
        None, // 批 3：无键盘钩子通道（本用例不装钩）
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
        None, // 批 3：无键盘钩子通道（本用例不装钩）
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
        None, // 批 3：无键盘钩子通道（本用例不装钩）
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
        None, // 批 3：无键盘钩子通道（本用例不装钩）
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
        None, // 批 3：无键盘钩子通道（本用例不装钩）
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
        None, // 批 3：无键盘钩子通道（本用例不装钩）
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

/// 批 4 收口（OCR 批4 低危：这两条热路径分支原先无测）：`config.update` 的缩放参数
/// 必须真的喂到 `ZoomMachine`，改触发键的强制 Release 兜底必须在输入泵**之后**生效。
#[test]
fn config_params_and_forced_release_reach_machine() {
    let buf = Arc::new(Mutex::new(Cursor::new(Vec::new())));
    let sink: Sink = buf.clone();
    let vs: SharedViewState = Arc::new(Mutex::new(ViewState::Idle));
    let emitted = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let (source, hook) = new_input_pump(64);
    let tx = hook.sender();
    let stage = enabled_stage();
    // 参数在 driver 起来之前就落进舞台：driver 首 tick 的 `zoom_params_if_changed(None)`
    // 就会拉到（version 0 也能被接纳，见 stage.rs 的 `StageConfig::version`）。
    assert!(stage.set_zoom_params(
        1,
        gs_win::state::ZoomParams {
            idle_target: 2.2,
            wheel_min: 1.6,
            wheel_max: 2.8,
            wheel_step: 0.2,
        }
    ));

    let h = start_driver(
        sink,
        vs.clone(),
        emitted.clone(),
        stop.clone(),
        stage.clone(),
        false,
        Some(source),
        None, // 批 3：无键盘钩子通道（本用例不装钩）
    );
    std::thread::sleep(Duration::from_millis(40));

    tx.send(InputEvent::Press).unwrap();
    assert!(
        wait_for_state(&vs, ViewState::ZoomIn, Duration::from_millis(500)),
        "Press → ZoomIn"
    );
    assert!(
        last_target(&buf, ViewState::ZoomIn).is_some_and(|t| (t - 2.2).abs() < 1e-5),
        "按压目标必须用快照里的 2.2（拿到出厂 1.5 = config 没喂到 machine），实得 {:?}",
        last_target(&buf, ViewState::ZoomIn)
    );

    // 滚轮下限同样跟着快照走：1.6 而不是出厂 1.25。
    for _ in 0..20 {
        tx.send(InputEvent::WheelNotch(-1)).unwrap();
    }
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        last_target(&buf, ViewState::Hold).is_some_and(|t| (t - 1.6).abs() < 1e-4),
        "下滚钳到快照下限 1.6，实得 {:?}",
        last_target(&buf, ViewState::Hold)
    );

    // 改触发键的兜底：正按着（HOLD）时 server 置位，本 tick 输入泵之后必须放开。
    stage.request_release();
    assert!(
        wait_for_state(&vs, ViewState::Idle, Duration::from_millis(1200)),
        "request_release 后应经 ZoomOut 收敛到 Idle（兜底排在输入泵之前会漏掉本 tick 的 Press）"
    );
    stop.store(true, Ordering::Relaxed);
    let _ = h.join();
}
