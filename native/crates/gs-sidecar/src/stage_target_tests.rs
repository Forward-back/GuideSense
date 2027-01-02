//! `stage_target.rs` 的纯逻辑单测（无真机/无桌面依赖，5 条 + 1 条 `#[ignore]` 真机）。
//!
//! 进程级 `PROC_TARGET` 的用例与 `input::HOLD_BUTTON` 同规矩：共用
//! `input::global_state_test_lock()` 串行化，避免并行用例互踩进程级原子。

use super::*;

fn proc_guard() -> std::sync::MutexGuard<'static, ()> {
    crate::input::global_state_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// 默认 0＝自动跟随前台（本批改动前的行为口径）。
#[test]
fn default_is_auto() {
    let t = StageTarget::new();
    assert_eq!(t.target(), 0, "默认钉住值必须是 0");
    assert!(!t.is_pinned());
    // 未钉住时有效目标＝前台原值，包括前台为 0（无交互桌面）。
    assert_eq!(t.effective(0xABCD), 0xABCD);
    assert_eq!(t.effective(0), 0);
}

/// set 后 `is_pinned()`/`target()` 正确，且有效目标不再随前台漂移。
#[test]
fn set_target_pins() {
    let t = StageTarget::new();
    t.set_target(0x1234);
    assert!(t.is_pinned());
    assert_eq!(t.target(), 0x1234);
    assert_eq!(t.effective(0x9999), 0x1234, "已钉住时不得跟随前台");
    assert_eq!(t.effective(0), 0x1234, "前台为 0 但已钉住 ⇒ 仍用钉住句柄");
    // 改选另一个窗口＝直接覆盖，无需先解除。
    t.set_target(0x4321);
    assert_eq!((t.target(), t.effective(0x9999)), (0x4321, 0x4321));
}

/// `set_target(0)` 解除钉住，回自动。
#[test]
fn set_target_zero_unpins() {
    let t = StageTarget::new();
    t.set_target(0x1234);
    t.set_target(0);
    assert!(!t.is_pinned(), "0 必须表示解除钉住");
    assert_eq!(t.target(), 0);
    assert_eq!(t.effective(0x9999), 0x9999, "钉住为 0 且前台有效 ⇒ 用前台");
    assert_eq!(t.effective(0), 0);
}

/// 「有效目标」纯函数的表驱动边界（含两条指定边界与负值句柄透传）。
#[test]
fn effective_hwnd_table() {
    let cases: &[(i64, i64, i64)] = &[
        (0, 0, 0),               // 无钉住、无前台 ⇒ 无目标（走原「无前台窗口」重试臂）
        (0, 0x2000, 0x2000),     // 钉住为 0 且前台有效 ⇒ 前台
        (0x1000, 0, 0x1000),     // 前台为 0 但已钉住 ⇒ 钉住
        (0x1000, 0x2000, 0x1000), // 二者都有效 ⇒ 钉住优先（不随前台漂移）
        (-1, 0x2000, -1),        // 非 0 一律按「已钉住」透传，有效性由下发方校验
    ];
    for &(pinned, fg, want) in cases {
        assert_eq!(
            effective_hwnd(pinned, fg),
            want,
            "effective_hwnd({pinned:#x}, {fg:#x})"
        );
    }
}

/// 进程级实例：不同 `StageControl`（不同连接）看到同一份钉住态，且 `set_target(0)` 复位。
#[test]
fn proc_target_is_process_wide() {
    let _g = proc_guard();
    let a = crate::stage::StageControl::new();
    let b = crate::stage::StageControl::new();
    a.set_target(0x55);
    assert!(b.is_pinned(), "钉住态必须跨控制面实例可见（重连不丢）");
    assert_eq!(b.target(), 0x55);
    assert_eq!(proc_target().effective(0x77), 0x55);
    b.set_target(0);
    assert!(!a.is_pinned());
    assert_eq!(proc_target().effective(0x77), 0x77, "解除后恢复跟随前台");
}

/// 真机用例：钉住后切走前台，舞台不得再打「源丢失：前台窗口切换」；解除后恢复跟随。
///
/// 需要**交互桌面 + 可被 WGC 捕获的前台窗口 + GPU**，还要人工 Alt+Tab 切前台，
/// 故必须 `#[ignore]`：agent/CI 上下文里 `GetForegroundWindow()` 恒 0
/// （见 `docs/04-进度记录.md` 2027-01-02 关于 `stage_e2e_first_frame_budget` 的定罪），
/// 会话根本建不起来，属环境限制而非代码缺陷。owner 桌面手工跑：
/// ```text
/// cargo test --manifest-path native/Cargo.toml -p gs-sidecar --lib -- --ignored --nocapture
/// ```
#[test]
#[ignore = "需交互桌面与真机前台窗口（agent/CI 里 GetForegroundWindow 恒 0），且要人工切前台目视日志"]
fn pinned_target_survives_foreground_switch() {
    let _g = proc_guard();
    let fg = crate::stage::foreground_hwnd();
    assert_ne!(fg, 0, "环境前置：无交互前台窗口，真机用例无法进行");
    proc_target().set_target(fg);
    assert!(proc_target().is_pinned());
    // 目视核对：把别的窗口切到前台后，sidecar 日志不得再出现
    // 「[sidecar] stage 源丢失：前台窗口切换/最小化/关闭」，会话继续。
    let eff = proc_target().effective(crate::stage::foreground_hwnd());
    assert_eq!(eff, fg, "已钉住时有效目标必须仍是钉住句柄");
    proc_target().set_target(0);
    assert!(!proc_target().is_pinned());
}
