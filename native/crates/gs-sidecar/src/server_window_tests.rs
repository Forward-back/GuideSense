//! 批 6B 窗口目标臂用例（挂在 `server_window.rs` 的 `mod tests`）。
//!
//! 只测纯判据：`windowlist::state`/`list_candidates` 要真桌面（活体用例在
//! `gs-win/src/windowlist.rs` 里以 `#[ignore]` 形式跑），这里不建任何窗口。

use super::{poll_target, target_verdict, WINDOW_STALL_LIMIT};
use gs_protocol::window::WindowInvalidReason;
use gs_win::windowlist::WindowState;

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
    // 未钉住（自动跟随前台）时没有「被选中的目标」可判失效，且必须零 Win32 调用：
    // 心跳每秒一拍，自动态是绝大多数时候的常态，白查一次枚举就是持续的额外开销。
    let stage = crate::stage::StageControl::default();
    assert_eq!(stage.target(), 0);
    // wanted=true/active=false 是「最坏」输入：仍不得凭空造出失效事件。
    assert!(poll_target(&stage, true, false).is_none());
    assert_eq!(stage.target(), 0, "未钉住时轮询不该改动目标");
}
