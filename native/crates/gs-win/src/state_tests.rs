//! state.rs 的单元测试。
//!
//! 自 state.rs 尾部整体拆出（AGENTS.md「超 500 行文件触及即拆」：
//! 先按测试/产品分文件，产品侧的按职责拆分随后续批次），内容逐字未改。
use super::*;

#[test]
fn transition_table_legality() {
    use ViewState::*;
    assert!(can_transition(Idle, ZoomIn));
    assert!(can_transition(ZoomIn, Hold));
    assert!(can_transition(ZoomIn, ZoomOut));
    assert!(can_transition(Hold, ZoomOut));
    assert!(can_transition(ZoomOut, Idle));
    assert!(can_transition(ZoomOut, ZoomIn));
    assert!(can_transition(ZoomOut, Hold));
    // 非法跳跃
    assert!(!can_transition(Idle, Hold));
    assert!(!can_transition(Idle, ZoomOut));
    assert!(!can_transition(Hold, Idle));
    assert!(!can_transition(Hold, ZoomIn));
    assert!(!can_transition(ZoomIn, Idle));
    assert!(!can_transition(Idle, Idle));
}

#[test]
fn request_rejects_illegal_without_mutation() {
    let mut m = ZoomMachine::new(true);
    assert_eq!(
        m.request(ViewState::Hold),
        Err(TransitionError {
            from: ViewState::Idle,
            to: ViewState::Hold
        })
    );
    assert_eq!(m.state, ViewState::Idle);
}

/// 全生命周期：按压→放大→滚轮→释放→回 1.0→IDLE。
#[test]
fn full_lifecycle() {
    let mut m = ZoomMachine::new(true);
    m.set_cursor(Vec2::new(960.0, 540.0));

    assert!(m.handle(MachineEvent::Press));
    assert_eq!(m.state, ViewState::ZoomIn);
    assert_eq!(m.target_zoom, 1.5);

    assert!(m.handle(MachineEvent::Wheel(1.0)));
    assert_eq!(m.state, ViewState::Hold);
    assert!((m.target_zoom - 1.55).abs() < 1e-6);
    // 上限钳制（PRD 0.05x/格：1.55 → 2.5 需 19 格，跑 30 格必触顶）
    for _ in 0..30 {
        m.handle(MachineEvent::Wheel(1.0));
    }
    assert_eq!(m.target_zoom, ZOOM_WHEEL_MAX);
    // 下限钳制（2.5 → 1.25 需 25 格，跑 40 格必触底）
    for _ in 0..40 {
        m.handle(MachineEvent::Wheel(-1.0));
    }
    assert_eq!(m.target_zoom, ZOOM_WHEEL_MIN);

    assert!(m.handle(MachineEvent::Release));
    assert_eq!(m.state, ViewState::ZoomOut);
    assert_eq!(m.target_zoom, 1.0);

    // 弹簧收敛后自动回 IDLE（≈117ms ≈ 8 ticks 内）
    for _ in 0..30 {
        m.tick_frame();
    }
    assert_eq!(m.state, ViewState::Idle);
    assert!((m.zoom.x - 1.0).abs() < 1e-3);
}

/// 相机两轴都跟随光标（批 1 修复：原先 tick 里只抄了 x 轴，`cam.y` 自 `new()` 起恒 0，
/// 于是 driver 组装的 `view.frame.ty` 永远是 0——线字段写死，语义状态丢垂直平移）。
#[test]
fn cam_tracks_cursor_on_both_axes() {
    let mut m = ZoomMachine::new(true);
    m.set_cursor(Vec2::new(960.0, 540.0));
    assert!(m.handle(MachineEvent::Press));
    m.tick_frame();
    assert_eq!(m.cam.x, 960.0);
    assert_eq!(m.cam.y, 540.0, "y 轴漏抄时这里是 0");

    m.set_cursor(Vec2::new(300.0, 20.0));
    m.tick_frame();
    assert_eq!(m.cam.x, 300.0);
    assert_eq!(m.cam.y, 20.0);

    assert!(m.handle(MachineEvent::Release));
    for _ in 0..30 {
        m.tick_frame();
    }
    assert_eq!(m.state, ViewState::Idle);
    assert_eq!(m.cam.x, 0.0);
    assert_eq!(m.cam.y, 0.0, "回 IDLE 两轴一并清零");
}

/// enabled=false 时 Press 无效；关闭时活动状态走 ZOOM_OUT 回收。
#[test]
fn disabled_semantics() {
    let mut m = ZoomMachine::new(false);
    assert!(!m.handle(MachineEvent::Press));
    assert_eq!(m.state, ViewState::Idle);

    let mut m = ZoomMachine::new(true);
    m.handle(MachineEvent::Press);
    assert!(m.handle(MachineEvent::Enabled(false)));
    assert_eq!(m.state, ViewState::ZoomOut);
    assert_eq!(m.target_zoom, 1.0);
}

/// Reset 从任意活动态走 ZOOM_OUT；IDLE 下无动作。
#[test]
fn reset_event() {
    let mut m = ZoomMachine::new(true);
    assert!(!m.handle(MachineEvent::Reset)); // IDLE 无动作
    m.handle(MachineEvent::Press);
    m.handle(MachineEvent::Wheel(1.0)); // HOLD
    assert!(m.handle(MachineEvent::Reset));
    assert_eq!(m.state, ViewState::ZoomOut);
}

/// HOLD 状态必须至少经历 ZOOM_IN（无 Idle→Hold 直达边）。
#[test]
fn hold_requires_zoom_in() {
    let mut m = ZoomMachine::new(true);
    assert!(!m.handle(MachineEvent::Wheel(1.0))); // IDLE 下滚轮无状态效果
    assert_eq!(m.state, ViewState::Idle);
}

/// PRD A3 步进钉：每格 ±0.05x（原 spike 0.25 已收紧）。按住后单格上/下各验一步，
/// 并确认 Wheel(-2.0) 一次走两格 = 0.10。
#[test]
fn wheel_step_is_prd_005() {
    let mut m = ZoomMachine::new(true);
    m.handle(MachineEvent::Press); // target 1.5, ZoomIn
    assert!(m.handle(MachineEvent::Wheel(1.0))); // Hold
    assert!((m.target_zoom - 1.55).abs() < 1e-6, "一格 +0.05");
    assert!(m.handle(MachineEvent::Wheel(-1.0)));
    assert!((m.target_zoom - 1.50).abs() < 1e-6, "回退一格 -0.05");
    assert!(m.handle(MachineEvent::Wheel(-2.0)));
    assert!((m.target_zoom - 1.40).abs() < 1e-6, "两格 -0.10");
}

/// 钳制边界钉：大量正/负格分别停在 2.5 / 1.25，不得越界（PRD A3 范围）。
#[test]
fn wheel_clamps_to_prd_range() {
    let mut m = ZoomMachine::new(true);
    m.handle(MachineEvent::Press);
    m.handle(MachineEvent::Wheel(1.0)); // 进 Hold
    for _ in 0..100 {
        m.handle(MachineEvent::Wheel(1.0));
    }
    assert_eq!(m.target_zoom, ZOOM_WHEEL_MAX);
    for _ in 0..100 {
        m.handle(MachineEvent::Wheel(-1.0));
    }
    assert_eq!(m.target_zoom, ZOOM_WHEEL_MIN);
}

/// M3：倍率会话内记住（PRD:146/:417）。首次按压回默认 1.5；滚轮调出的值成为记忆，
/// 松开→再按压以此为起点；记忆同样受 1.25/2.5 钳制。
#[test]
fn session_target_remembered_across_presses() {
    let mut m = ZoomMachine::new(true);
    m.handle(MachineEvent::Press);
    assert!((m.target_zoom - 1.5).abs() < 1e-6, "首按默认 1.5");
    m.handle(MachineEvent::Wheel(1.0));
    m.handle(MachineEvent::Wheel(1.0)); // 1.5 → 1.60
    assert!((m.target_zoom - 1.60).abs() < 1e-6);
    m.handle(MachineEvent::Release);
    assert_eq!(m.target_zoom, ZOOM_MIN, "松开只回收当前 target");
    for _ in 0..30 {
        m.tick_frame();
    }
    assert_eq!(m.state, ViewState::Idle);
    m.handle(MachineEvent::Press);
    assert!(
        (m.target_zoom - 1.60).abs() < 1e-6,
        "再按压应以上次会话目标 1.60 起，实得 {}",
        m.target_zoom
    );
    m.handle(MachineEvent::Wheel(-1.0));
    assert!((m.target_zoom - 1.55).abs() < 1e-6, "记忆起点上继续 ±0.05");
    // 记忆受钳制：压到下限后，下次按压从 1.25 起（不会掉出 PRD 区间）
    m.handle(MachineEvent::Release);
    for _ in 0..30 {
        m.tick_frame();
    }
    m.handle(MachineEvent::Press); // 回 1.55（记忆）
    for _ in 0..100 {
        m.handle(MachineEvent::Wheel(-1.0)); // 钳到 1.25，记忆同步
    }
    m.handle(MachineEvent::Release);
    for _ in 0..30 {
        m.tick_frame();
    }
    m.handle(MachineEvent::Press);
    assert!((m.target_zoom - ZOOM_WHEEL_MIN).abs() < 1e-6);
}

/// M3：Enabled(false) 边沿（zoom.enabled.set 关闭再开）不清记忆。
/// 钉死点：若清成 1.5，关闭时 target=1.0 → 重开按压会得到 1.0 而非 1.6，行为错。
#[test]
fn disable_enable_edge_keeps_session_memory() {
    let mut m = ZoomMachine::new(true);
    m.handle(MachineEvent::Press);
    m.handle(MachineEvent::Wheel(1.0));
    m.handle(MachineEvent::Wheel(1.0)); // 记忆 1.60
    assert!(m.handle(MachineEvent::Enabled(false)));
    assert_eq!(m.state, ViewState::ZoomOut);
    assert_eq!(m.target_zoom, ZOOM_MIN);
    m.handle(MachineEvent::Enabled(true));
    for _ in 0..30 {
        m.tick_frame();
    }
    m.handle(MachineEvent::Press);
    assert!(
        (m.target_zoom - 1.60).abs() < 1e-6,
        "关→开属同会话，记忆 1.60 仍在（且不得是 1.0/被回收值），实得 {}",
        m.target_zoom
    );
}

/// M3：Reset（win.setActive 强制回收）同样不清记忆——回收的是当前 target，
/// 下次按压回到上次会话目标。
#[test]
fn reset_keeps_session_memory() {
    let mut m = ZoomMachine::new(true);
    m.handle(MachineEvent::Press);
    m.handle(MachineEvent::Wheel(2.0)); // 1.60
    assert!(m.handle(MachineEvent::Reset));
    assert_eq!(m.target_zoom, ZOOM_MIN);
    for _ in 0..30 {
        m.tick_frame();
    }
    m.handle(MachineEvent::Press);
    assert!(
        (m.target_zoom - 1.60).abs() < 1e-6,
        "Reset 后重按回到记忆值"
    );
}

/// 批 4：`config.update` 快照参数生效规则（默认倍率/范围/步进 + 会话记忆的优先级）。
#[test]
fn set_params_applies_and_reclamps() {
    let mut m = ZoomMachine::new(true);
    assert_eq!(m.params(), DEFAULT_ZOOM_PARAMS);
    // 没被滚轮改写过 → 记忆跟着新的 defaultScale 走
    assert!(m.set_params(ZoomParams {
        idle_target: 2.0,
        wheel_min: 1.1,
        wheel_max: 3.0,
        wheel_step: 0.2,
    }));
    m.handle(MachineEvent::Press);
    assert!(
        (m.target_zoom - 2.0).abs() < 1e-6,
        "未滚轮时应压到新默认 2.0，实得 {}",
        m.target_zoom
    );
    m.handle(MachineEvent::Wheel(1.0)); // 2.2，记忆被用户改写
    assert!((m.target_zoom - 2.2).abs() < 1e-6);
    // 再改默认：用户调出来的 2.2 优先，只钳进新区间（PRD「会话内记住」>「默认倍率」）
    assert!(m.set_params(ZoomParams {
        idle_target: 1.25,
        wheel_min: 1.1,
        wheel_max: 3.0,
        wheel_step: 0.2,
    }));
    assert!(
        (m.target_zoom - 2.2).abs() < 1e-6,
        "改默认不得覆盖会话记忆，实得 {}",
        m.target_zoom
    );
    // 收窄上界 → 进行中的目标钳下来
    assert!(m.set_params(ZoomParams {
        idle_target: 1.25,
        wheel_min: 1.1,
        wheel_max: 1.8,
        wheel_step: 0.2,
    }));
    assert!(
        (m.target_zoom - 1.8).abs() < 1e-6,
        "上界收窄要钳住进行中的目标，实得 {}",
        m.target_zoom
    );
    // 非法参数（min>max）拒绝且不动现值
    assert!(!m.set_params(ZoomParams {
        idle_target: 1.5,
        wheel_min: 2.5,
        wheel_max: 1.5,
        wheel_step: 0.05,
    }));
    assert_eq!(m.params().wheel_max, 1.8);
    // 同值重复灌入返回 false（server/driver 用它避免重复打日志）
    assert!(!m.set_params(ZoomParams {
        idle_target: 1.25,
        wheel_min: 1.1,
        wheel_max: 1.8,
        wheel_step: 0.2,
    }));
    // 松开回到 1.0 后，改参数不得把 idle 目标抬到 wheel_min
    m.handle(MachineEvent::Release);
    assert_eq!(m.target_zoom, ZOOM_MIN);
    assert!(m.set_params(ZoomParams {
        idle_target: 1.25,
        wheel_min: 1.05,
        wheel_max: 1.8,
        wheel_step: 0.2,
    }));
    assert_eq!(m.target_zoom, ZOOM_MIN, "1.0 是复位态，不属于滚轮区间");
}

/// 批 4：滚轮步进/区间随参数走（出厂值是 PRD 的 0.05x、1.25–2.5）。
#[test]
fn wheel_uses_effective_params() {
    let mut m = ZoomMachine::new(true);
    m.handle(MachineEvent::Press);
    m.handle(MachineEvent::Wheel(1.0));
    let factory = (DEFAULT_ZOOM_PARAMS.idle_target + DEFAULT_ZOOM_PARAMS.wheel_step).max(
        DEFAULT_ZOOM_PARAMS.wheel_min,
    );
    assert!((m.target_zoom - factory).abs() < 1e-6);
    assert!(m.set_params(ZoomParams {
        idle_target: 1.5,
        wheel_min: 1.25,
        wheel_max: 2.5,
        wheel_step: 0.25,
    }));
    m.handle(MachineEvent::Wheel(1.0));
    assert!(
        (m.target_zoom - 1.80).abs() < 1e-6,
        "步进 0.25 要生效（1.55 → 1.80），实得 {}",
        m.target_zoom
    );
    m.handle(MachineEvent::Wheel(-20.0));
    assert!(
        (m.target_zoom - 1.25).abs() < 1e-6,
        "下界用新 wheel_min，实得 {}",
        m.target_zoom
    );
}

/// 批 4（OCR 中危）：`idle_target` 可以合法地落到滚轮区间之外——TS 侧
/// `zoom.defaultScale` 与 `zoom.minScale`/`maxScale` 各自夹紧、无交叉校验
/// （`defaultScale=2.0` + `maxScale=1.5` 能原样下发），而 `ZoomParams::is_valid`
/// 不比较 idle_target。按压目标必须收进区间，否则按下就跳到区间外，
/// 第一格滚轮又被 clamp 拉回 ⇒ 凭空跳档。
#[test]
fn set_params_clamps_idle_target_into_range() {
    let mut m = ZoomMachine::new(true);
    assert!(m.set_params(ZoomParams {
        idle_target: 2.0,
        wheel_min: 1.1,
        wheel_max: 1.5,
        wheel_step: 0.1,
    }));
    m.handle(MachineEvent::Press);
    assert!(
        (m.target_zoom - 1.5).abs() < 1e-6,
        "按压目标要收进 wheel_max，实得 {}",
        m.target_zoom
    );
    m.handle(MachineEvent::Release);
    assert!(m.set_params(ZoomParams {
        idle_target: 1.2,
        wheel_min: 1.1,
        wheel_max: 1.5,
        wheel_step: 0.1,
    }));
    m.handle(MachineEvent::Press);
    assert!(
        m.target_zoom > 1.0 + 1e-6 && m.target_zoom <= 1.5 + 1e-6,
        "会话记忆同样以区间为界，实得 {}",
        m.target_zoom
    );
}
