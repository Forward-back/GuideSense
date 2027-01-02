//! 特效循环里被抽成纯函数的部分（批 5C C3 收口轮）。
//!
//! 只测 [`motion_logical`]：它是脚本 `speed`/`dx`/`dy` 的唯一出处，单位口径一旦错，
//! 用户的快笔脚本就会在不同 DPI 或空转后表现不同，而这类偏差真机目视很难抓——
//! 图层/求值的其余部分需要真实 Win32 会话与 QuickJS，留在 `fxjs_tests.rs` 与真机清单里。

use super::{STALE_GAP_MS, motion_logical};

#[test]
fn first_tick_reports_no_motion() {
    // 首拍没有参照点：给 0，不给「从屏幕原点飞过来」的假位移。
    assert_eq!(motion_logical(None, (1920, 1080), 1000, 0, 1.0), (0.0, 0.0, 0.0));
}

#[test]
fn motion_is_logical_pixels_and_speed_per_second() {
    // 16ms 内走 300 物理像素、1.5× 缩放 → 200 逻辑像素 → 200/16*1000 = 12500 逻辑像素/秒。
    let (dx, dy, speed) = motion_logical(Some((0, 0)), (300, 0), 1016, 1000, 1.5);
    assert_eq!((dx, dy), (200.0, 0.0), "位移必须换算成逻辑像素（脚本侧承诺的单位）");
    assert!((speed - 12500.0).abs() < 0.5, "速度要按每秒算，得到 {speed}");
}

#[test]
fn a_stale_gap_counts_as_still_not_as_a_slow_high_speed() {
    // 空转档/建层退避后一拍可能隔几百毫秒：整段位移必须归零，不能除以一个夹小的 dt
    // 造出假高速（那正是收口轮那条中危的根因）。
    let cur = (500, 500);
    let prev = (0, 0);
    let now = 1000 + STALE_GAP_MS + 1;
    assert_eq!(motion_logical(Some(prev), cur, now, 1000, 1.0), (0.0, 0.0, 0.0));
    // 边界内仍算：恰好等于阈值时保留（阈值本身是「超过」才作废）。
    let ok = motion_logical(Some(prev), cur, 1000 + STALE_GAP_MS, 1000, 1.0);
    assert!(ok.2 > 0.0, "阈值内的位移不该被丢掉，得到 {ok:?}");
}

#[test]
fn a_non_advancing_clock_or_scale_is_still() {
    // `GetTickCount64` 理论不回退，但快照取序颠倒/系统休眠唤醒都可能给到相等或倒退的时间。
    assert_eq!(motion_logical(Some((0, 0)), (300, 0), 1000, 1000, 1.0), (0.0, 0.0, 0.0));
    assert_eq!(motion_logical(Some((0, 0)), (300, 0), 900, 1000, 1.0), (0.0, 0.0, 0.0));
    // scale 拿到 0（DPI 缺失/异常）时按 1 处理，不能把速度炸成 inf。
    let (_, _, speed) = motion_logical(Some((0, 0)), (160, 0), 1016, 1000, 0.0);
    assert!(speed.is_finite() && (speed - 10000.0).abs() < 0.5, "scale=0 要兜成 1，得到 {speed}");
}
