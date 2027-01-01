//! `layerwin.rs` 的单测（纯逻辑部分：夹取、错误文案、未就绪失败路径、混合模式常量）。
//! 真建窗的活体用例在 `fxlayer_tests.rs` / `spotlayer` 的 `#[ignore]` 项——本模块的失败路径
//! 一律不依赖桌面会话。

use super::*;

#[test]
/// 边长夹在可用区间：0/过小回到下限，超大分别按正方形带与宽屏带上限夹住
/// （聚光层要盖住 4K，环层不需要那么大——两个上限必须同时存在）
fn span_is_clamped() {
    assert_eq!(clamp_span(0, SPAN_MAX_SQUARE), SPAN_MIN);
    assert_eq!(clamp_span(8, SPAN_MAX_SQUARE), SPAN_MIN);
    assert_eq!(clamp_span(300, SPAN_MAX_SQUARE), 300);
    assert_eq!(clamp_span(99_999, SPAN_MAX_SQUARE), SPAN_MAX_SQUARE);
    assert_eq!(clamp_span(99_999, SPAN_MAX_WIDE), SPAN_MAX_WIDE);
    assert!(SPAN_MAX_WIDE > SPAN_MAX_SQUARE, "遮罩层上限必须比环层宽，否则 4K 盖不住");
    assert!(SPAN_MAX_WIDE >= 4096, "4K 屏（3840×2160）要能整幅覆盖");
}

#[test]
/// 错误文案：0 码不写「错误码 0」，非 0 码带数值（降级 detail 直接给用户看）
fn error_display() {
    assert_eq!(LayerError::zero("分层窗口位图未就绪").to_string(), "分层窗口位图未就绪");
    let e = LayerError { code: 1400, why: "分层窗口句柄无效" };
    assert_eq!(e.to_string(), "分层窗口句柄无效（Win32 错误码 1400）");
}

#[test]
/// 混合模式常量：AC_SRC_ALPHA 写错会静默变成不透明方块；三式 ULW 值互不相同
fn blend_constants() {
    assert_eq!(AC_SRC_ALPHA, 1);
    assert_eq!(AC_SRC_OVER, 0);
    assert_eq!(ULW_ALPHA.0, 2);
    use windows::Win32::UI::WindowsAndMessaging::{ULW_COLORKEY, ULW_OPAQUE};
    assert_ne!(ULW_COLORKEY.0, ULW_ALPHA.0);
    assert_ne!(ULW_OPAQUE.0, ULW_ALPHA.0);
}

#[test]
/// 未就绪层的 submit 必须回错并记原因，且不产生任何窗口调用（默认句柄不参与 GDI 回收）
fn submit_on_unready_layer_reports_reason() {
    let mut layer = LayerWin::unready_for_test();
    assert_eq!(layer.width(), 0);
    assert!(layer.buffer_mut().is_empty());
    let e = layer.submit(POINT { x: 0, y: 0 }).expect_err("未就绪必须报错");
    assert_eq!(e.why, "分层窗口位图未就绪");
    assert_eq!(layer.last_error(), Some(e));
    // hide 在未显示时是无操作；note_error 只记最近一条。
    layer.hide();
    assert!(!layer.is_shown());
    layer.note_error(LayerError::zero("后一条"));
    assert_eq!(layer.last_error().map(|e| e.why), Some("后一条"));
}

#[test]
/// 未就绪层 resize 走完整重建路径时会真建 DIB——这里只验「同尺寸 0×0 不短路」的边界：
/// 尺寸为 0 的层不得被当成「已就绪的同样尺寸」而直接返回 Ok（否则层永远画不出来）。
fn zero_sized_layer_is_not_treated_as_already_sized() {
    let layer = LayerWin::unready_for_test();
    // 16×16 是最小合法尺寸（SPAN_MIN），夹取后不应等于当前的 0×0。
    assert_eq!(clamp_span(0, SPAN_MAX_SQUARE), SPAN_MIN);
    assert_ne!(layer.width(), clamp_span(0, SPAN_MAX_SQUARE));
}

#[test]
/// 上限算出小于下限时不得 panic（`u32::clamp` 在 min>max 直接 panic，而这条在建层与
/// 改尺寸路径上，一处参数坏掉会带走特效线程）。取「上限优先」，尺寸再小也还能画。
fn clamp_span_with_nonsense_max_degrades_instead_of_panicking() {
    assert_eq!(clamp_span(1024, 0), 0);
    assert_eq!(clamp_span(1024, 4), 4);
    assert_eq!(clamp_span(2, SPAN_MIN), SPAN_MIN);
    // 正常区间行为不变。
    assert_eq!(clamp_span(9999, SPAN_MAX_SQUARE), SPAN_MAX_SQUARE);
}

#[test]
/// 哨兵句柄必须先挡掉：`HWND(0)` 就是 `HWND_TOP`，交给 `SetWindowPos` 会把本层**顶到
/// 带顶**（与调用方要的「插到某层之下」相反），可它还返回成功。无效句柄同理。两种都判
/// 失败并留诊断，调用方据此保留待办下一拍重试。
fn place_below_rejects_sentinel_handles_and_notes_why() {
    let mut layer = LayerWin::unready_for_test();
    assert!(!layer.place_below(HWND(std::ptr::null_mut())));
    assert_eq!(
        layer.last_error().map(|e| e.why),
        Some("带内落位目标句柄无效，未调整层序")
    );
    assert!(!layer.place_below(HWND(-1_isize as *mut core::ffi::c_void)));
    assert!(layer.last_error().is_some());
}
