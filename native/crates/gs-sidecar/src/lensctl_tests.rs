//! `lensctl` 单测：纯函数 + 注入无窗 fake launcher（真机放大镜验证归 owner 人工清单，
//! 见 docs/批次报告/ 批 5A 报告）。范式对齐 gs-win/lens.rs 的「只算不画」路径。

use super::*;

/// 无窗 fake：每 5ms 一拍，按请求记 open/更新，50 拍后自行退出。
fn fake_launcher(shared: &Arc<LensShared>) {
    for _ in 0..50 {
        if shared.stop.load(Ordering::SeqCst) {
            break;
        }
        let req = shared.request();
        if req.enabled {
            shared.note_open(Applied {
                width_px: 350,
                height_px: 262,
                dpi: 120,
            });
            shared.bump_updates();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    shared.note_closed();
}

fn ctl() -> LensCtl {
    LensCtl::with_launcher(fake_launcher)
}

fn wait_open(c: &LensCtl, want: bool) -> bool {
    for _ in 0..100 {
        if c.is_open() == want {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    c.is_open() == want
}

// ---- 纯函数 ----

#[test]
fn default_request_matches_prd_and_settings() {
    // PRD FR-04 / settings.ts 出厂值同源：关、1.75x、280×210 逻辑像素。
    let r = LensReq::default();
    assert!(!r.enabled);
    assert_eq!(r.zoom, 1.75);
    assert_eq!(r.width_logical, 280.0);
    assert_eq!(r.height_logical, 210.0);
}

#[test]
fn clamp_size_bounds_and_passthrough() {
    assert_eq!(clamp_size(280.0, 210.0), (280.0, 210.0, false));
    assert_eq!(clamp_size(10.0, 210.0), (80.0, 210.0, true));
    assert_eq!(clamp_size(280.0, 9999.0), (280.0, 1200.0, true));
    // 非有限值一律回落默认（不能让 NaN 进 CreateWindowExW）。
    assert_eq!(
        clamp_size(f32::NAN, 400.0),
        (280.0, 210.0, true),
        "NaN 宽度必须回落默认尺寸"
    );
    assert_eq!(
        clamp_size(300.0, f32::INFINITY),
        (280.0, 210.0, true),
        "Inf 高度必须回落默认尺寸"
    );
}

#[test]
fn reopen_only_when_window_key_changes() {
    let k = Applied {
        width_px: 350,
        height_px: 262,
        dpi: 120,
    };
    assert!(need_reopen(None, k), "首次必须建窗");
    assert!(!need_reopen(Some(k), k), "同键不得重建（避免每拍闪烁）");
    assert!(
        need_reopen(
            Some(k),
            Applied {
                width_px: 350,
                height_px: 262,
                dpi: 144
            }
        ),
        "跨屏 DPI 变了要按新物理尺寸重建"
    );
    assert!(
        need_reopen(
            Some(k),
            Applied {
                width_px: 400,
                height_px: 262,
                dpi: 120
            }
        ),
        "尺寸变了要重建"
    );
}

#[test]
fn plan_key_needs_cursor_and_yields_positive_px() {
    assert_eq!(plan_key(None, &LensReq::default()), None);
    let k = plan_key(Some((100, 100)), &LensReq::default()).expect("有光标即有键");
    assert!(k.width_px > 0 && k.height_px > 0);
    assert!((96..=480).contains(&k.dpi));
    // 逻辑尺寸 × 缩放 = 物理尺寸（±1px 容差，round 语义）。
    let scale = gs_win::dpi::scale_from_dpi(k.dpi);
    assert!((k.width_px as f32 - 280.0 * scale).abs() <= 1.0);
    assert!((k.height_px as f32 - 210.0 * scale).abs() <= 1.0);
}

// ---- 控制面 / 线程 ----

#[test]
fn set_params_off_does_not_spawn_thread() {
    let c = ctl();
    let edge = c.set_params(false, 1.75, 280.0, 210.0);
    assert!(!edge, "关闭不该启动线程");
    assert!(!c.is_running());
    assert!(!c.request().enabled);
}

#[test]
fn set_params_on_spawns_once_and_records_request() {
    let c = ctl();
    assert!(c.set_params(true, 2.0, 300.0, 200.0), "关→开应返回 true");
    assert!(c.is_running());
    let r = c.request();
    assert!(r.enabled);
    assert_eq!(r.zoom, 2.0);
    assert_eq!(r.width_logical, 300.0);
    // 第二次同向调用不得再启动线程。
    assert!(
        !c.set_params(true, 2.5, 320.0, 220.0),
        "已在运行时应只改参数，不再 spawn"
    );
    assert!(wait_open(&c, true), "fake 线程应按请求置 open");
    assert_eq!(c.request().zoom, 2.5, "运行中改倍率应写入请求");
    assert!(c.status().updates > 0, "跟随帧应累加");
    c.shutdown();
    assert!(!c.is_running());
    assert!(!c.is_open());
}

#[test]
fn stop_closes_lens_but_keeps_thread_available() {
    let c = ctl();
    assert!(c.set_params(true, 1.75, 280.0, 210.0));
    assert!(wait_open(&c, true));
    c.stop();
    assert!(!c.request().enabled);
    assert!(wait_open(&c, false), "stop 后 fake 线程应置 closed");
    // stop 不销毁线程语义：running 仍可为 true（fake 自行退出后为 false），不得 panic。
    c.shutdown();
}

#[test]
fn clamped_size_is_reported_in_status() {
    let c = ctl();
    assert!(c.set_params(true, 1.75, 20.0, 210.0));
    assert_eq!(c.request().width_logical, 80.0, "越界宽度应夹紧到下限");
    let err = c.status().last_error.unwrap_or_default();
    assert!(err.contains("越界"), "夹紧应留诊断：{err}");
    c.shutdown();
}

#[test]
fn shutdown_is_idempotent_and_drop_is_safe() {
    let c = ctl();
    assert!(c.set_params(true, 1.75, 280.0, 210.0));
    c.shutdown();
    c.shutdown();
    drop(c);
}

/// 注入会 panic 的 launcher：running 必须归位，否则后续永远起不来（一次 panic 报废整个能力）。
fn panic_launcher(_shared: &Arc<LensShared>) {
    panic!("fake lens panic");
}

#[test]
fn launcher_panic_clears_running_flag() {
    let c = LensCtl::with_launcher(panic_launcher);
    assert!(c.set_params(true, 1.75, 280.0, 210.0));
    for _ in 0..200 {
        if !c.is_running() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!c.is_running(), "panic 后 running 必须归 false");
    assert!(!c.is_open());
    // 归位后还能重新拉起（能力不被一次 panic 永久报废）。
    let c2 = ctl();
    assert!(c2.set_params(true, 1.75, 280.0, 210.0));
    c2.shutdown();
    c.shutdown();
}

fn applied(w: i32, h: i32, dpi: u32) -> Applied {
    Applied {
        width_px: w,
        height_px: h,
        dpi,
    }
}

/// 批 5A（OCR 中危）：逻辑上限 80..1200 之外还必须按**当前显示器跨度**再夹一次——
/// `gs-win/src/lens.rs` 的 `plan_frame` 要求宿主不大于显示器，否则夹取式
/// `x.max(b[0]).min(b[2] - host_w)` 会让 min 胜出、把窗推到屏外（黑边 / 看不见光标）。
#[test]
fn monitor_span_clamps_oversized_lens() {
    let want = applied(1800, 1350, 144);
    // 1080p 屏：宽 1800 放得下不动，高 1350 → 1080
    let (c, changed) = clamp_to_monitor(want, Some([0, 0, 1920, 1080]));
    assert_eq!((c.width_px, c.height_px), (1800, 1080), "跨度是上界");
    assert!(changed, "夹过必须算变更，否则窗口尺寸停在越界值上");
    assert_eq!(c.dpi, 144, "dpi 属于重建键，夹尺寸不得顺手改它");
    // 小屏：两边都夹
    let (c2, _) = clamp_to_monitor(want, Some([0, 0, 800, 600]));
    assert_eq!((c2.width_px, c2.height_px), (800, 600));
    // 无 bounds（cursor==0 / Enum 失败）或非法跨度：原样返回
    assert_eq!(
        clamp_to_monitor(want, None),
        (want, false),
        "无跨度信息不改计划"
    );
    assert_eq!(
        clamp_to_monitor(want, Some([0, 0, 0, 0])),
        (want, false),
        "非法跨度不改计划"
    );
    // 显示器比 MIN_LENS_PX 还小：夹到屏幕，不夹出比屏幕更大的窗
    let (c3, ch3) = clamp_to_monitor(applied(120, 120, 96), Some([0, 0, 100, 90]));
    assert_eq!((c3.width_px, c3.height_px), (100, 90));
    assert!(ch3);
    // 负原点副屏：上界取跨度，不是取右边缘坐标
    let (c4, _) = clamp_to_monitor(want, Some([-1920, 0, -1280, 720]));
    assert_eq!((c4.width_px, c4.height_px), (640, 720), "跨度 = 640×720");
}

/// 诊断账是「最后写的人赢」：`note_open` **不清**错误（否则它之后记的圆角等非致命
/// 诊断会被抹掉），清理必须走显式 `clear_error()`；放弃态可设可解。
#[test]
fn error_bookkeeping_is_last_write_and_clearable() {
    let s = LensShared::default();
    assert!(s.status().last_error.is_none());
    s.note_error("一次瞬时失败");
    assert_eq!(s.status().last_error.as_deref(), Some("一次瞬时失败"));
    s.note_open(applied(350, 262, 120));
    assert!(
        s.status().last_error.is_some(),
        "note_open 不得清诊断：建窗成功后还会记圆角等条目"
    );
    s.clear_error();
    assert_eq!(s.status().last_error, None, "clear_error 才是清账入口");
    assert_eq!(s.giveup_key(), None);
    s.set_giveup(Some(applied(350, 262, 120)));
    assert_eq!(
        s.giveup_key().map(|k| (k.width_px, k.height_px)),
        Some((350, 262))
    );
    s.set_giveup(None);
    assert_eq!(s.giveup_key(), None, "放弃态可解除");
}

/// 显式下发（开关 / 参数）必须解除放弃态：否则连续失败之后，用户再怎么点开关都没反应。
#[test]
fn set_params_clears_giveup_so_user_can_retry() {
    let c = ctl();
    c.shared.set_giveup(Some(applied(350, 262, 120)));
    assert!(c.shared.giveup_key().is_some());
    assert!(c.set_params(true, 1.75, 280.0, 210.0));
    assert_eq!(
        c.shared.giveup_key(),
        None,
        "用户显式下发必须重新武装建窗重试（`magnifier.set` / config 路径）"
    );
    c.shutdown();
}
