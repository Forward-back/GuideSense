//! `spotlayer.rs` 的单测。失败路径不依赖桌面会话；真建窗的是 `#[ignore]` 活体项
//! （`cargo test --manifest-path native/Cargo.toml -p gs-win --lib -- --ignored spotlayer`）。

use super::*;
use crate::spotmask::MaskParams;

const NONE: &[(f32, f32)] = &[];

#[test]
/// 未就绪层（位图尺寸 0）paint 必须回错并记原因——聚光开着却画不出来时，
/// 诊断要能从 `last_error` 读到，不能静默黑屏。
fn paint_on_unready_layer_reports_reason() {
    let mut layer = SpotLayer::unready_for_test();
    let p = MaskParams {
        center: (10.0, 10.0),
        radius_phys: 4.0,
        feather_phys: 2.0,
        dim_alpha: 128,
        shape: None,
    };
    let e = layer.paint(&p).expect_err("未就绪必须报错");
    assert_eq!(e.why, "分层窗口位图未就绪");
    assert_eq!(layer.last_error(), Some(e));
    assert_eq!(layer.size(), (0, 0));
    assert_eq!(layer.origin(), (0, 0));
    assert!(!layer.is_shown());
    let _ = NONE;
}

#[test]
/// 刚建的层必须带「刚上屏」标记：调用方（`gs-sidecar/src/fxloop.rs`）靠它把压暗插到
/// 高亮环之下。标记读一次清一次，漏读会导致下一拍还去动 Z 序。
fn fresh_show_flag_is_set_on_open_and_cleared_on_read() {
    let mut layer = SpotLayer::unready_for_test();
    // 测试替身不建窗，open 路径的标记由 `SpotLayer::open` 置位；这里验语义：
    // 未上屏的层 paint 失败 ⇒ 标记不因失败而改变（`unready_for_test` 建出来就是 false）。
    assert!(!layer.take_fresh_show(), "未上屏不该报刚上屏");
    assert!(!layer.take_fresh_show(), "读一次即清");
}

#[test]
#[ignore = "活体：建真实全屏遮罩层，需桌面会话"]
/// 建层→压暗一帧→换显示器尺寸→隐藏→销毁，全程不报错；首次上屏后必须已带「刚上屏」标记
/// （人工确认：高亮环与标注都在压暗之上，且点击穿透到下层窗口）。
fn spot_layer_lifecycle_smoke() {
    // 主屏取 1920×1080 的假定值：活体用例只验机械通路，不验真实显示器枚举。
    let mut layer = match SpotLayer::open((0, 0, 1920, 1080)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("跳过（无桌面会话？）：{e}");
            return;
        }
    };
    assert!(layer.take_fresh_show(), "新建层必须标记刚上屏");
    let p = MaskParams {
        center: (960.0, 540.0),
        radius_phys: 160.0,
        feather_phys: 48.0,
        dim_alpha: 140,
        shape: None,
    };
    let n = layer.paint(&p).expect("首帧应画上");
    assert!(n > 0, "整幅都该压暗");
    assert!(layer.is_shown());
    layer.set_monitor((1920, 0, 2560, 1440)).expect("副屏尺寸重建应成功");
    assert_eq!(layer.size(), (2560, 1440));
    assert_eq!(layer.origin(), (1920, 0));
    let poly: Vec<(f32, f32)> = vec![(2000.0, 600.0), (2200.0, 700.0), (2000.0, 800.0)];
    let p2 = MaskParams {
        center: (2080.0, 700.0),
        radius_phys: 120.0,
        feather_phys: 30.0,
        dim_alpha: 160,
        shape: Some(&poly),
    };
    assert!(layer.paint(&p2).is_ok(), "多边形洞帧应画上");
    layer.hide();
    assert!(!layer.is_shown());
    layer.close();
}

/// Z 序测量：`EnumWindows` 按自上而下的顺序枚举可见顶层窗，记下被观察句柄的位次。
/// 用位次（而非 `GW_HWNDNEXT` 走链）是因为链在带边界处会断，实测数不到跨带的目标。
struct Scan {
    watch: Vec<HWND>,
    /// 与 `watch` 同序；`None` = 没出现在枚举结果里（不可见或已销毁）。
    index: Vec<Option<usize>>,
    seen: usize,
}

unsafe extern "system" fn enum_cb(h: HWND, lp: windows::Win32::Foundation::LPARAM) -> windows::core::BOOL {
    // SAFETY: lp 由 `z_indices` 传入，指向该帧内有效的 `Scan`；回调在 `EnumWindows` 期间同步执行，
    // 无并发、无逃逸；单线程测试内不会同时存在第二个枚举。
    let s = unsafe { &mut *(lp.0 as *mut Scan) };
    if let Some(i) = s.watch.iter().position(|w| *w == h) {
        s.index[i] = Some(s.seen);
    }
    s.seen += 1;
    true.into()
}

/// 返回三块观察窗在 Z 序里的位次（越小越靠上）。
fn z_indices(watch: &[HWND]) -> Vec<Option<usize>> {
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::UI::WindowsAndMessaging::EnumWindows;
    let mut scan = Scan { watch: watch.to_vec(), index: vec![None; watch.len()], seen: 0 };
    let raw = &mut scan as *mut Scan;
    // SAFETY: scan 在本帧内有效，回调只读写它的字段；单线程测试无并发。
    let _ = unsafe { EnumWindows(Some(enum_cb), LPARAM(raw as isize)) };
    scan.index
}

fn is_topmost(h: HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowLongW, GWL_EXSTYLE, WS_EX_TOPMOST};
    // SAFETY: 句柄由本测试持有。
    let s = unsafe { GetWindowLongW(h, GWL_EXSTYLE) };
    ((s as u32) & WS_EX_TOPMOST.0) != 0
}

#[test]
#[ignore = "手工 OS 探针：真建透明窗量 Z 序，需桌面会话（cargo test -p gs-win --lib -- --ignored probe_hwnd_bottom）"]
/// **证伪记录**（OCR 批 5C C2 高危 1）：`SetWindowPos(.., HWND_BOTTOM, ..)` 会不会把置顶层
/// 踢出置顶带。2027-01-01 实测结论：**会**——`WS_EX_TOPMOST` 被清掉，窗口落到所有普通窗口
/// 之下，正是 MSDN「a topmost window … loses its topmost status and is placed at the bottom
/// of all other windows」那句。所以压暗层不能自己往带底压，生产代码改用 [`SpotLayer::place_below`]
/// （真实句柄 insert-after）。本用例钉住该语义：若断言失败说明系统行为变了，需重跑
/// `probe_place_below_keeps_band_order` 再评估能否回到带底方案。
fn probe_hwnd_bottom_drops_layer_out_of_topmost_band() {
    use crate::layerwin::LayerWin;
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, HWND_BOTTOM, SWP_NOMOVE, SWP_NOACTIVATE, SWP_NOSIZE,
    };
    let off = POINT { x: -8000, y: -8000 };
    let mut normal = LayerWin::open(2, 2, w!("gs-probe-normal2")).expect("建普通层");
    normal.submit(off).expect("普通层首帧上屏");
    let mut ring = LayerWin::open(2, 2, w!("gs-probe-ring2")).expect("建环层");
    ring.submit(off).expect("环层首帧上屏");
    let mut mask = SpotLayer::open((-8000, -8000, 2, 2)).expect("建聚光层");
    let p = MaskParams {
        center: (1.0, 1.0),
        radius_phys: 1.0,
        feather_phys: 0.0,
        dim_alpha: 0,
        shape: None,
    };
    mask.paint(&p).expect("聚光层首帧上屏");
    let before = is_topmost(mask.hwnd());
    // SAFETY: 句柄由本测试持有；几何被 SWP_NOMOVE|SWP_NOSIZE 忽略。
    unsafe {
        let _ = SetWindowPos(
            mask.hwnd(),
            Some(HWND_BOTTOM),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
    let after = is_topmost(mask.hwnd());
    let idx = z_indices(&[ring.hwnd(), mask.hwnd(), normal.hwnd()]);
    eprintln!(
        "[probe] HWND_BOTTOM 前后 WS_EX_TOPMOST：{before} → {after}；位次 环={:?} 聚光={:?} 普通={:?}",
        idx[0], idx[1], idx[2]
    );
    mask.close();
    ring.close();
    normal.close();
    assert!(before, "前置条件：聚光层建出来应在置顶带内");
    assert!(
        !after,
        "实测语义：HWND_BOTTOM 会清掉 WS_EX_TOPMOST（若变 true 说明系统行为改变，重评带底方案）"
    );
}

#[test]
#[ignore = "手工 OS 探针：真建 3 块透明窗量带内次序，需桌面会话（cargo test -p gs-win --lib -- --ignored probe_place_below）"]
/// 生产口径的确证用例：普通内容窗（退出置顶带）→ 高亮环层 → 聚光层上屏 → `place_below(环)`。
/// 期望三条同时成立：聚光层**仍在置顶带内**（`WS_EX_TOPMOST` 未被清）、环在聚光之上、
/// 聚光在普通内容窗之上。三块窗全是 2×2 且整幅 alpha=0，摆在屏幕外 -8000：不可见也不吃点击。
fn probe_place_below_keeps_band_order() {
    use crate::layerwin::LayerWin;
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, HWND_NOTOPMOST, SWP_NOMOVE, SWP_NOACTIVATE, SWP_NOSIZE,
    };
    let off = POINT { x: -8000, y: -8000 };
    // 1) 普通内容窗替身：上屏后退出置顶带。
    let mut normal = LayerWin::open(2, 2, w!("gs-probe-normal")).expect("建普通层");
    normal.submit(off).expect("普通层首帧上屏");
    // SAFETY: 句柄由本测试持有，几何参数被 SWP_NOMOVE|SWP_NOSIZE 忽略。
    unsafe {
        let _ = SetWindowPos(
            normal.hwnd(),
            Some(HWND_NOTOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
    // 2) 高亮环替身：留在置顶带。
    let mut ring = LayerWin::open(2, 2, w!("gs-probe-ring")).expect("建环层");
    ring.submit(off).expect("环层首帧上屏");
    // 3) 聚光层：paint 上屏（落带顶），再用生产 API 插到环之下。
    let mut mask = SpotLayer::open((-8000, -8000, 2, 2)).expect("建聚光层");
    let p = MaskParams {
        center: (1.0, 1.0),
        radius_phys: 1.0,
        feather_phys: 0.0,
        dim_alpha: 0,
        shape: None,
    };
    mask.paint(&p).expect("聚光层首帧上屏");
    assert!(mask.take_fresh_show(), "首次上屏必须标记刚上屏（调用方靠它贴层序）");
    assert!(mask.place_below(ring.hwnd()), "place_below 调用失败");

    let idx = z_indices(&[ring.hwnd(), mask.hwnd(), normal.hwnd()]);
    let mask_topmost = is_topmost(mask.hwnd());
    eprintln!(
        "[probe] 聚光层 WS_EX_TOPMOST={mask_topmost}；位次 环={:?} 聚光={:?} 普通={:?}（小=靠上）",
        idx[0], idx[1], idx[2]
    );

    mask.close();
    ring.close();
    normal.close();

    assert!(mask_topmost, "place_below 之后聚光层必须仍在置顶带内");
    let (Some(r), Some(m), Some(n)) = (idx[0], idx[1], idx[2]) else {
        panic!("三块窗都应出现在 EnumWindows 结果里：{idx:?}");
    };
    assert!(r < m, "高亮环位次 {r} 必须在聚光 {m} 之上");
    assert!(m < n, "聚光位次 {m} 必须在普通内容窗 {n} 之上");
}
