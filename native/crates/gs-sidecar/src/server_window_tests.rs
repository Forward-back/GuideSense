//! 批 6B 窗口目标臂用例（挂在 `server_window.rs` 的 `mod tests`）。
//!
//! 只测纯判据：`windowlist::state`/`list_candidates` 要真桌面（活体用例在
//! `gs-win/src/windowlist.rs` 里以 `#[ignore]` 形式跑），这里不建任何窗口。

use super::{poll_target, target_verdict, WINDOW_STALL_LIMIT};
use gs_protocol::window::WindowInvalidReason;
use gs_win::windowlist::WindowState;

/// 钉住态是**进程级** `AtomicI64`（`stage_target.rs:69` 的 `PROC_TARGET`），凡碰它的用例都要
/// 与 `stage_target_tests.rs` 抢同一把锁串行，否则默认并行下 `proc_target_is_process_wide`
/// 钉住的 `0x55` 会被本文件的用例读到（或反过来），表现为间歇性红。
fn target_lock() -> std::sync::MutexGuard<'static, ()> {
    crate::input::global_state_test_lock().lock().unwrap()
}

#[test]
fn a_dead_hwnd_invalidates_at_once_without_waiting_for_stall() {
    // 句柄都不存在了，不需要观察多久——停滞与否、计数多少都该立刻判 Closed。
    assert!(matches!(
        target_verdict(WindowState::Invalid, false, 0),
        Some(WindowInvalidReason::Closed)
    ));
    assert!(matches!(
        target_verdict(WindowState::Invalid, true, WINDOW_STALL_LIMIT * 4),
        Some(WindowInvalidReason::Closed)
    ));
}

#[test]
fn a_minimized_target_is_paused_not_invalid() {
    // ADR-0009 补充 4：最小化 = 暂停。哪怕连续停滞到超过阈值、判据也不能报失效，
    // 否则用户一最小化演示窗口，选择器就替他把选择清了（回来还得重选）。
    for ticks in [0, 1, WINDOW_STALL_LIMIT, WINDOW_STALL_LIMIT + 10] {
        assert!(
            target_verdict(WindowState::Minimized, true, ticks).is_none(),
            "最小化在 ticks={ticks} 时被判成失效，违反暂停语义"
        );
    }
}

#[test]
fn acquisition_needs_sustained_stall_before_it_is_reported() {
    // 阈值前一拍不报：stage 自己的重试链是 500ms，早报会抢在它前面误判。
    assert!(target_verdict(WindowState::Live, true, WINDOW_STALL_LIMIT - 1).is_none());
    assert!(matches!(
        target_verdict(WindowState::Live, true, WINDOW_STALL_LIMIT),
        Some(WindowInvalidReason::AcquisitionFailed)
    ));
    assert!(matches!(
        target_verdict(WindowState::Live, true, WINDOW_STALL_LIMIT + 1),
        Some(WindowInvalidReason::AcquisitionFailed)
    ));
}

#[test]
fn a_live_target_that_is_producing_is_never_invalid() {
    // 会话正常（stalled=false）时，即便历史计数已经攒过阈值也不该报——计数只在停滞时累加，
    // 这条守住的是「恢复即止」而不是「曾经坏过」。
    assert!(target_verdict(WindowState::Live, false, WINDOW_STALL_LIMIT + 5).is_none());
}

#[test]
fn poll_is_silent_when_no_target_is_pinned() {
    let _g = target_lock();
    // 未钉住（自动跟随前台）时没有「被选中的目标」可判失效，且必须零 Win32 调用：
    // 心跳每秒一拍，自动态是绝大多数时候的常态，白查一次枚举就是持续的额外开销。
    let stage = crate::stage::StageControl::default();
    assert_eq!(stage.target(), 0);
    // wanted=true/active=false 是「最坏」输入：仍不得凭空造出失效事件。
    assert!(poll_target(&stage, true, false).is_none());
    assert_eq!(stage.target(), 0, "未钉住时轮询不该改动目标");
}

#[test]
fn a_dead_pin_invalidates_once_and_reports_the_cleared_target() {
    let _g = target_lock();
    // 不存在的句柄：`IsWindow` 恒假 ⇒ 不需要等停滞，第一拍就该判 Closed（决策 4）。
    let stage = crate::stage::StageControl::default();
    stage.set_target(0x5F_0000);
    let ev = poll_target(&stage, false, false).expect("死句柄应立刻判失效");
    assert_eq!(ev.hwnd, 0x5F_0000);
    assert_eq!(ev.reason, WindowInvalidReason::Closed);
    assert_eq!(ev.current, 0, "事件要带解除后的权威钉住值，别让 UI 靠推断对齐");
    assert_eq!(stage.target(), 0);
    // 回退之后不得连发：同一个坏目标已经被清掉了。
    assert!(poll_target(&stage, false, false).is_none(), "失效事件只该发一次");
}

#[test]
fn the_fallback_only_releases_the_target_it_judged() {
    let _g = target_lock();
    // 竞态口径：心跳判定的是 A，若在判定与解除之间用户改选了 B，解除必须落空——
    // 无条件 `set_target(0)` 会把 B 一起抹掉（再叠一条指向 A 的失效事件，UI 就把合法
    // 选择显示成失效）。CAS 语义由 `clear_target_if` 提供。
    let stage = crate::stage::StageControl::default();
    stage.set_target(0x5F_0001);
    stage.set_target(0x5F_0002); // 用户改选
    assert!(
        !stage.clear_target_if(0x5F_0001),
        "解除只能命中自己判过的那个句柄"
    );
    assert_eq!(stage.target(), 0x5F_0002, "用户的新选择不能被旧的失效判定抹掉");
    assert!(stage.clear_target_if(0x5F_0002), "命中时才解除");
    assert_eq!(stage.target(), 0);
}
