//! `fxlayer.rs` 的单测（自该文件拆出：加完用例后 `fxlayer.rs` 到 549 行，超 AGENTS.md 的
//! 500 行上限）。本模块同样是 `fxlayer` 的子模块（见该文件尾部 `#[path]` 挂载），
//! 所以 `clamp_side` / `SIDE_MIN` / `FxLayer` 私有字段照常可见。
//!
//! 两条 `#[ignore]` 用例是**活体**项：要真建 layered 窗口，必须 owner 桌面会话下手工跑
//! （`cargo test --manifest-path native/Cargo.toml -p gs-win -- --ignored fxlayer`）。

use super::*;

#[test]
/// 层边长夹在可用区间：0/过小回到下限，超大夹到上限（防 CreateDIBSection 收 0 宽）
fn side_is_clamped() {
    assert_eq!(clamp_side(0), SIDE_MIN);
    assert_eq!(clamp_side(8), SIDE_MIN);
    assert_eq!(clamp_side(300), 300);
    assert_eq!(clamp_side(99_999), SIDE_MAX);
}

#[test]
/// 错误文案：0 码不写「错误码 0」，非 0 码带数值（降级 detail 直接给用户看）
fn error_display() {
    assert_eq!(FxError::zero("特效层位图未就绪").to_string(), "特效层位图未就绪");
    let e = FxError { code: 1400, why: "特效层窗口句柄无效" };
    assert_eq!(e.to_string(), "特效层窗口句柄无效（Win32 错误码 1400）");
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
/// 未就绪层的 paint_at 必须回错，并把原因记进 last_error（供 status 显示）
fn paint_on_unready_layer_reports_reason() {
    // 不经 open，直接手造一个未就绪实例（位图为空、side=0）——纯逻辑分支，无需桌面会话。
    let mut layer = FxLayer {
        hwnd: HWND::default(),
        mem_dc: HDC::default(),
        bitmap: HBITMAP::default(),
        saved: None,
        bits: std::ptr::null_mut(),
        side: 0,
        buffer: Vec::new(),
        shown: false,
        last_error: None,
    };
    let params = PaintParams::default();
    let e = layer.paint_at((10, 10), &params).expect_err("未就绪必须报错");
    assert_eq!(e.why, "特效层位图未就绪");
    assert_eq!(layer.last_error(), Some(e));
    assert_eq!(layer.side(), 0);
    // hide 在未显示时是无操作，不产生 ShowWindow 调用
    layer.hide();
    assert!(!layer.is_shown());
}

#[test]
#[ignore = "活体：建真实窗口，需桌面会话"]
/// 建层→画一帧→改尺寸→隐藏→销毁全流程不报错（真机手工跑）
fn layer_lifecycle_smoke() {
    let mut layer = match FxLayer::open(120) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("跳过（无桌面会话？）：{e}");
            return;
        }
    };
    let params = PaintParams {
        ring: Some(crate::fxpaint::RingFrame {
            style: crate::fxpaint::RingStyle::default(),
            breath_logical: 0.0,
            phase: 0.0,
        }),
        ripples: &[],
        scale: 1.0,
    };
    let n = layer.paint_at((400, 300), &params).expect("首帧应画上");
    assert!(n > 0);
    assert!(layer.is_shown());
    layer.resize(200).expect("重建尺寸应成功");
    assert_eq!(layer.side(), 200);
    assert!(layer.paint_at((410, 310), &params).is_ok());
    layer.hide();
    assert!(!layer.is_shown());
    layer.close();
}

#[test]
#[ignore = "活体：需桌面会话，人工确认不抢焦点"]
/// 层上屏后不夺前台焦点（真机还应确认点击穿透到下层窗口）
fn layer_does_not_take_foreground() {
    let mut layer = FxLayer::open(240).expect("建层");
    let params = PaintParams {
        ring: Some(crate::fxpaint::RingFrame {
            style: crate::fxpaint::RingStyle::default(),
            breath_logical: 0.0,
            phase: 0.0,
        }),
        ripples: &[],
        scale: 1.0,
    };
    let _ = layer.paint_at((600, 400), &params);
    // SAFETY: 只读取前台窗口句柄。
    let fg = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
    assert_ne!(fg, layer.hwnd(), "特效层抢走了前台焦点");
    layer.close();
}
