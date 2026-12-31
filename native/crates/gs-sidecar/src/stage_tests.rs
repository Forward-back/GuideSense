//! stage.rs 的单元测试。
//!
//! 自 stage.rs 尾部整体拆出（AGENTS.md「超 500 行文件触及即拆」：
//! 先按测试/产品分文件，产品侧的按职责拆分随后续批次），内容逐字未改。
use super::*;

/// P1 后布局桥全灭（transmute 清零，跨边界走 raw usize API）。钉 raw 入口的
/// 无效值契约：0 必须在触碰 COM 之前被拒（无需 GPU/COM 即可跑）。
#[test]
fn raw_hwnd_zero_is_rejected() {
    assert!(matches!(
        CaptureItem::create_for_raw_hwnd(0),
        Err(gs_win::capture::CaptureError::Invalid(_))
    ));
    let p = CapturePipeline::probe_raw(0);
    assert!(!p.supported, "probe_raw(0) 不得判可用");
}

/// 无 GPU/无会话副作用的 launcher 替身：轮询 quit、计数启动次数。
fn counting_quit_launcher(rt: &StageRuntime, _g: u64) {
    LAUNCH_COUNT.fetch_add(1, Ordering::SeqCst);
    while !rt.quit_requested() {
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn hang_launcher(_rt: &StageRuntime, _g: u64) {
    std::thread::sleep(Duration::from_secs(3600));
}

static LAUNCH_COUNT: AtomicU64 = AtomicU64::new(0);

/// set_enabled_is_idempotent 专属计数 launcher（独立静态计数，避免并行测试串扰）。
static IDEM_LAUNCHES: AtomicU64 = AtomicU64::new(0);
fn idem_launcher(rt: &StageRuntime, _g: u64) {
    IDEM_LAUNCHES.fetch_add(1, Ordering::SeqCst);
    while !rt.quit_requested() {
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn wait_until(cond: impl Fn() -> bool, budget: Duration) {
    let t = Instant::now();
    while !cond() && t.elapsed() < budget {
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn set_enabled_is_idempotent() {
    let before = IDEM_LAUNCHES.load(Ordering::SeqCst);
    let ctl = StageControl::with_launcher(idem_launcher);
    assert!(ctl.set_enabled(true), "首个 true 是边沿");
    assert!(!ctl.set_enabled(true), "重复 true 不再建线程");
    assert_eq!(ctl.generation(), 1);
    wait_until(
        || IDEM_LAUNCHES.load(Ordering::SeqCst) >= before + 1,
        Duration::from_secs(2),
    );
    assert_eq!(IDEM_LAUNCHES.load(Ordering::SeqCst), before + 1);
    assert!(ctl.is_enabled());

    assert!(ctl.set_enabled(false), "首个 false 是边沿");
    assert!(!ctl.set_enabled(false), "重复 false 无害");
    assert_eq!(ctl.generation(), 1);
    assert!(!ctl.is_enabled());

    // 再 enable：新代线程。
    assert!(ctl.set_enabled(true));
    assert_eq!(ctl.generation(), 2);
    wait_until(
        || IDEM_LAUNCHES.load(Ordering::SeqCst) >= before + 2,
        Duration::from_secs(2),
    );
    assert_eq!(IDEM_LAUNCHES.load(Ordering::SeqCst), before + 2);
    ctl.shutdown();
    assert_eq!(IDEM_LAUNCHES.load(Ordering::SeqCst), before + 2);
}

#[test]
fn teardown_join_timeout_does_not_hang() {
    let ctl = StageControl::with_launcher(hang_launcher);
    ctl.set_enabled(true);
    let t0 = Instant::now();
    ctl.set_enabled(false);
    let elapsed = t0.elapsed();
    // 必须走超时 detach 路径返回（≈JOIN_TIMEOUT），而不是永久 join；且不 panic。
    assert!(
        elapsed >= JOIN_TIMEOUT && elapsed < JOIN_TIMEOUT + Duration::from_millis(800),
        "join 超时 detach 实测 {elapsed:?}"
    );
    // Drop 兜底不得再等（running 已 false）。
    let t1 = Instant::now();
    drop(ctl);
    assert!(t1.elapsed() < Duration::from_millis(100));
}

#[test]
fn zoom_in_without_enable_is_a_noop() {
    let ctl = StageControl::with_launcher(counting_quit_launcher);
    // 未 enable：driver 推 ZOOM_IN 也不得产生建会话意图。
    ctl.note_machine(ViewState::ZoomIn, 2.0, Vec2 { x: 1.0, y: 2.0 });
    assert!(!ctl.session_desired());
    assert_eq!(ctl.generation(), 0);
    // enable 后 driver 下一 tick 重推 → 意图出现。
    ctl.set_enabled(true);
    ctl.note_machine(ViewState::ZoomIn, 2.0, Vec2 { x: 1.0, y: 2.0 });
    assert!(ctl.session_desired());
    let st = ctl.status_snapshot();
    assert_eq!(st.first_frame_ms, None);
    // → Idle：意图清除。
    ctl.note_machine(ViewState::Idle, 1.0, Vec2 { x: 0.0, y: 0.0 });
    assert!(!ctl.session_desired());
    ctl.shutdown();
}

#[test]
fn zoom_in_at_stamped_only_on_edge() {
    let ctl = StageControl::with_launcher(counting_quit_launcher);
    ctl.set_enabled(true);
    ctl.note_machine(ViewState::ZoomIn, 1.5, Vec2 { x: 0.0, y: 0.0 });
    let first = ctl.rt.snapshot().zoom_in_at;
    assert!(first.is_some());
    std::thread::sleep(Duration::from_millis(5));
    ctl.note_machine(ViewState::Hold, 2.0, Vec2 { x: 0.0, y: 0.0 });
    assert_eq!(ctl.rt.snapshot().zoom_in_at, first, "非边沿不得刷新首按戳");
    ctl.note_machine(ViewState::Idle, 1.0, Vec2 { x: 0.0, y: 0.0 });
    assert_eq!(ctl.rt.snapshot().zoom_in_at, None);
    ctl.shutdown();
}

#[test]
fn drop_control_joins_worker() {
    let ctl = StageControl::with_launcher(counting_quit_launcher);
    ctl.set_enabled(true);
    let t0 = Instant::now();
    drop(ctl); // Drop→set_enabled(false)→WM_QUIT→join
    assert!(t0.elapsed() < JOIN_TIMEOUT, "正常线程应在 join 预算内退出");
}

/// 世代闸门：begin_generation 后旧代立即失效；wait_done 按代判定。
#[test]
fn generation_gate_semantics() {
    let rt = StageRuntime::new();
    let (g1, _tx1) = rt.begin_generation();
    let (g2, _tx2) = rt.begin_generation();
    assert_eq!((g1, g2), (1, 2));
    assert!(!rt.is_current(g1));
    assert!(rt.is_current(g2));
    // g1 已被取代：收尾不再等它的信号（true=可安全 join）。
    assert!(rt.wait_done(g1, Duration::from_millis(20)));
    // g2 无人发信号：超时 false（调用侧走 detach 路径）。
    assert!(!rt.wait_done(g2, Duration::from_millis(20)));
}

/// 纹理几何登记（§8.2 坐标换算的数据面）。
#[test]
fn frame_geom_roundtrip_and_clear() {
    let rt = StageRuntime::new();
    assert_eq!(rt.frame_geom(), None);
    rt.set_frame_geom(1280, 720, (-640, 120));
    assert_eq!(rt.frame_geom(), Some((1280, 720, -640, 120)));
    rt.clear_frame_geom();
    assert_eq!(rt.frame_geom(), None);
}

/// @369：enable 从未起线程的纯状态面，set_enabled(false) 必须清残留 status。
#[test]
fn idempotent_disable_resets_status() {
    let ctl = StageControl::with_launcher(counting_quit_launcher);
    // 手工污染 status 面（模拟上代残留），不经过 enable。
    ctl.rt.edit_status(|s| {
        s.ready = true;
        s.source_lost = true;
        s.reason = Some("上代残留".to_string());
    });
    assert!(!ctl.set_enabled(false), "running 已 false = 非边沿");
    let st = ctl.status_snapshot();
    assert!(
        !st.ready && !st.source_lost && st.reason.is_none(),
        "残留应被清: {st:?}"
    );
}
