//! `windowlist.rs` 的单测。
//!
//! 分层口径（`tests/README.md` 的 Rust 侧同规矩）：裁决、标题解码、路径取末段、矩形边长
//! 都是**纯函数**，不依赖桌面会话，常态随 `cargo test -p gs-win --lib` 跑；真枚举/真句柄的
//! 项一律 `#[ignore]`——本仓库的无人值守环境里 `GetForegroundWindow` 可能为 0、桌面上
//! 可能一个窗都没有，跑在这种环境上会把「没窗」误读成「过滤错了」。
//! 活体项跑法：`cargo test --manifest-path native/Cargo.toml -p gs-win --lib -- --ignored windowlist`。

use super::*;

/// 从 7 位判据掩码造一张「假窗口属性表」行（决策 7 要的表驱动）。
fn facts(mask: u32) -> WindowFacts {
    WindowFacts {
        unnamed: mask & 0b000_0001 != 0,
        tool_window: mask & 0b000_0010 != 0,
        own_process: mask & 0b000_0100 != 0,
        excluded: mask & 0b000_1000 != 0,
        cloaked: mask & 0b001_0000 != 0,
        zero_size: mask & 0b010_0000 != 0,
        no_redirect_bitmap: mask & 0b100_0000 != 0,
    }
}

#[test]
/// 全部 128 种判据组合逐个对照独立写出的期望式（剔除优先于标灰，标灰里 `NotCapturable`
/// 优先于 `ZeroClient`）。逐条断言在下一项里点名给出——那张表才是给人读的口径。
fn verdict_covers_every_facts_combination() {
    for mask in 0..128u32 {
        let f = facts(mask);
        let dropped = f.unnamed || f.tool_window || f.own_process || f.excluded || f.cloaked;
        let want = if dropped {
            None
        } else if f.no_redirect_bitmap {
            Some(Some(WindowUnfit::NotCapturable))
        } else if f.zero_size {
            Some(Some(WindowUnfit::ZeroClient))
        } else {
            Some(None)
        };
        assert_eq!(verdict(&f), want, "判据掩码 {mask:07b}");
    }
}

#[test]
/// 逐条点名钉住决策 3 的五种口径（改判据时这里先红，比上面的全表更会说话）。
fn verdict_named_cases_from_adr_0009() {
    // 1) 正常窗口：入选、无原因。
    assert_eq!(verdict(&WindowFacts::default()), Some(None), "干净窗口必须可当选");
    // 2) 工具窗：剔除（不保留、不标灰）。
    assert_eq!(
        verdict(&facts(0b000_0010)),
        None,
        "WS_EX_TOOLWINDOW 要剔掉，不该出现在列表里"
    );
    // 3) 本进程窗：剔除（自家覆盖层/工具条/舞台列给用户选是 bug）。
    assert_eq!(verdict(&facts(0b000_0100)), None, "本进程窗口必须剔掉");
    // 4) NOREDIRECTIONBITMAP：保留并标 NotCapturable（决策 3 末句「标灰给原因」）。
    assert_eq!(
        verdict(&facts(0b100_0000)),
        Some(Some(WindowUnfit::NotCapturable)),
        "不可捕获但可枚举的窗口要留在列表里带原因"
    );
    // 5) 零客户区：保留并标 ZeroClient。
    assert_eq!(
        verdict(&facts(0b010_0000)),
        Some(Some(WindowUnfit::ZeroClient)),
        "零尺寸窗口要留在列表里带原因"
    );
    // 其余三条剔除判据。
    assert_eq!(verdict(&facts(0b000_0001)), None, "无任何标识要剔");
    assert_eq!(verdict(&facts(0b000_1000)), None, "exclude 命中要剔");
    assert_eq!(verdict(&facts(0b001_0000)), None, "cloaked 幽灵窗要剔");
    // 原因冲突时的优先级（结构性原因赢）。
    assert_eq!(
        verdict(&facts(0b110_0000)),
        Some(Some(WindowUnfit::NotCapturable)),
        "同时零尺寸且不可捕获时报 NotCapturable"
    );
    // 剔除判据压过标灰：cloaked + NOREDIRECTIONBITMAP 仍不该进列表。
    assert_eq!(verdict(&facts(0b101_0000)), None, "cloaked 优先于标灰");
}

#[test]
/// 非法 UTF-16 逐个丢弃、不 panic（标题码元由第三方应用决定，完全可能是孤立代理）；
/// 合法代理对要合成成一个 `char`。同一函数也用于进程路径解码。
fn decode_drops_invalid_units() {
    // 'A'、孤立高代理 D800、'中'、😀（D83D DE00 合法代理对）
    assert_eq!(
        decode_utf16_units(&[0x0041, 0xD800, 0x4E2D, 0xD83D, 0xDE00]),
        "A中\u{1F600}"
    );
    assert_eq!(decode_utf16_units(&[]), "", "空缓冲不该造出字符");
    assert_eq!(decode_utf16_units(&[0xD800, 0xD800]), "", "两个连续高代理：各判非法，全丢");
    assert_eq!(decode_utf16_units(&[0xDE00]), "", "开头就是孤立低代理：丢");
    assert_eq!(decode_utf16_units(&[0xD83D]), "", "缓冲末尾断在半截代理对上：丢，不能 panic");
    assert_eq!(decode_utf16_units(&[0x4E2D, 0x0000, 0x0042]), "中\0B", "标题里的 NUL 属正文，保留");
}

#[test]
/// 进程名只取末段（ADR-0009 补充 2：日志可落进程名，但路径带用户名，不能进日志）。
fn file_name_takes_last_segment() {
    assert_eq!(file_name(r"C:\Windows\System32\notepad.exe"), "notepad.exe");
    assert_eq!(file_name("C:/Program Files/App/app.exe"), "app.exe");
    assert_eq!(file_name(r"\\tsclient\share\dir\x.exe"), "x.exe");
    assert_eq!(file_name(r"C:\dir\"), "dir", "末尾分隔符先剥掉");
    assert_eq!(file_name("plain.exe"), "plain.exe", "没有分隔符就是它本身");
    assert_eq!(file_name(""), "", "空路径给空名");
    // 与本进程真实路径对一次表（不依赖桌面会话）。
    let exe = std::env::current_exe().expect("测试进程应能取到自身路径");
    let lossy = exe.to_string_lossy();
    let name = file_name(&lossy);
    assert!(name.ends_with(".exe"), "末段应是可执行文件名，得到 {name:?}");
    assert!(!name.contains('\\') && !name.contains('/'), "末段不该再含分隔符");
}

#[test]
/// 客户区几何组装（纯函数，无桌面）。两条口径各自钉住：
/// - 原点直接取 `ClientToScreen` 换算出的屏幕点——副屏在主屏左侧时为负，**必须原样保留**，
///   夹到 0 会把铺回去的画面搬到主屏；
/// - 宽高只认 `right`/`bottom`（`GetClientRect` 的 left/top 恒 0），负值与反向归零，
///   归零后由 `zero_size` 判据标 `ZeroClient` 而不是被剔掉。
fn client_rect_keeps_negative_origin_and_clamps_size() {
    // 常规：客户区 1903x1113，屏幕原点 (8, 31)。
    let cr = RECT { left: 0, top: 0, right: 1903, bottom: 1113 };
    assert_eq!(client_screen_rect(&cr, POINT { x: 8, y: 31 }), ((8, 31), (1903, 1113)));
    // 副屏在主屏左侧：负原点原样出去。
    assert_eq!(client_screen_rect(&cr, POINT { x: -2560, y: 120 }), ((-2560, 120), (1903, 1113)));
    // 零客户区：保留成 0 尺寸，交给 `verdict` 标原因。
    let zero = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    assert_eq!(client_screen_rect(&zero, POINT { x: 10, y: 10 }), ((10, 10), (0, 0)));
    assert_eq!(
        verdict(&WindowFacts { zero_size: true, ..Default::default() }),
        Some(Some(WindowUnfit::ZeroClient)),
        "零客户区要留在列表里带原因"
    );
    // 防御：right/bottom 为负或 left/top 非 0（真机不会这样，纯函数钉住行为）——归零，不出负尺寸。
    assert_eq!(
        client_screen_rect(
            &RECT { left: 4, top: 6, right: -10, bottom: 0 },
            POINT { x: 0, y: 0 }
        ),
        ((0, 0), (0, 0))
    );
    // `extent` 是通用边长算法（`lo`/`hi` 都可负），钉住它自己的边界。
    assert_eq!(extent(-1920, 0), 1920, "负半轴上的跨度仍是正长度");
    assert_eq!(extent(10, 5), 0, "反向不产生负尺寸");
    assert_eq!(extent(i32::MIN, i32::MAX), i32::MAX as u32, "极端跨度走 saturating，不溢出");
}

#[test]
/// 死句柄必须判 `Invalid`，且**不需要桌面会话**就能跑：`IsWindow` 对无效句柄只返回
/// FALSE（Win32 契约）。`state(0)` 走的是纯早退分支，一个 API 都不调。
fn state_reports_invalid_for_dead_handles() {
    assert_eq!(state(0), WindowState::Invalid, "零句柄不是窗口");
    assert_eq!(state(-1), WindowState::Invalid);
    assert_eq!(state(0x1_2345_6789), WindowState::Invalid, "随手编的数不该被判活");
}

#[test]
/// `limit` 为 0（夹取后）是「别枚举」而不是「枚举全部」：直接空表。
/// 上限值本身也钉一下——协议注释 `gs-protocol/src/window.rs:30` 引用了它，改动要同步。
fn limit_zero_short_circuits_and_max_is_pinned() {
    assert_eq!(WINDOW_LIST_MAX, 32, "协议侧注释按 32 写，改这里要同步 gs-protocol");
    assert!(list_candidates(&[], 0).is_empty());
    assert!(list_candidates(&[1, 2, 3], 0).is_empty());
}

#[test]
#[ignore = "活体：真实 EnumWindows，需交互桌面会话（无人值守环境里可能一个窗都没有）"]
/// 真机枚举的机械通路 + 每条候选字段自洽：有标识、尺寸非负、句柄非 0、不越上限，
/// 且没有自家进程窗混进来（`process` 不等于本进程 exe 名）。
/// 无窗环境打印后返回——**不记为通过**（`docs/04-进度记录.md` 验证盲区口径：没验就是没验）。
fn live_candidates_are_sane_and_z_ordered() {
    let v = list_candidates(&[], usize::MAX);
    eprintln!("[windowlist] 传入 usize::MAX ⇒ 枚举到 {} 个候选（上限 {WINDOW_LIST_MAX}）", v.len());
    assert!(v.len() <= WINDOW_LIST_MAX, "limit 夹取失效：{} > {WINDOW_LIST_MAX}", v.len());
    if v.is_empty() {
        eprintln!("[windowlist] 一个窗都没有：本会话大概无交互桌面 ⇒ 未验证，勿写成已通过");
        return;
    }
    let own = file_name(&std::env::current_exe().unwrap().to_string_lossy()).to_lowercase();
    for w in &v {
        assert_ne!(w.hwnd, 0, "候选句柄不该为 0");
        assert!(
            !w.title.is_empty() || !w.process.is_empty(),
            "无标识窗漏过滤：{w:?}"
        );
        assert_ne!(w.process.to_lowercase(), own, "自家进程窗漏过滤：{w:?}");
    }
    // Z 序稳定性：更小上限的那一次必须是这一次的前缀（期间窗口有增减则会红，重跑即可）。
    let top3 = list_candidates(&[], 3);
    let head: Vec<isize> = v.iter().take(top3.len()).map(|w| w.hwnd).collect();
    let got: Vec<isize> = top3.iter().map(|w| w.hwnd).collect();
    assert_eq!(head, got, "两次枚举的 Z 序前缀应一致");
    let mut unfit = [0usize; 2];
    for w in &v {
        match w.unfit {
            Some(WindowUnfit::NotCapturable) => unfit[0] += 1,
            Some(WindowUnfit::ZeroClient) => unfit[1] += 1,
            None => {}
        }
        eprintln!(
            "[windowlist] hwnd={:#X} 客户区={},{} {}x{} unfit={:?} 进程={:?} 标题长度={}",
            w.hwnd, w.origin.0, w.origin.1, w.size.0, w.size.1, w.unfit, w.process, w.title.len()
        );
    }
    eprintln!(
        "[windowlist] 标灰计数 NotCapturable={} ZeroClient={}",
        unfit[0], unfit[1]
    );
}

#[test]
#[ignore = "活体：需要真实候选句柄来验排除与软上限，依赖交互桌面会话"]
/// `exclude` 真被剔掉、`limit` 真封顶。条数刻意不做严格相等断言：两次枚举之间窗口
/// 本就可能增减（动态桌面），这里只钉「不反弹、不越界」这两条稳定语义。
fn live_exclude_and_limit_are_honoured() {
    let all = list_candidates(&[], WINDOW_LIST_MAX);
    let Some(first) = all.first() else {
        eprintln!("[windowlist] 无候选窗 ⇒ 未验证（本会话大概无交互桌面）");
        return;
    };
    let drop = first.hwnd;
    let fewer = list_candidates(&[drop], all.len().max(1));
    assert!(
        fewer.iter().all(|w| w.hwnd != drop),
        "排除句柄 {drop:#X} 仍在结果里：{fewer:?}"
    );
    assert!(fewer.len() <= all.len(), "排除一个后反而更多：{} > {}", fewer.len(), all.len());
    assert!(list_candidates(&[], 1).len() <= 1, "limit=1 必须最多一条");
}

#[test]
#[ignore = "活体：句柄来自真实枚举，且要看前台窗状态，依赖交互桌面会话"]
/// [`state`] 与 [`list_candidates`] 必须自洽：刚枚举出来的窗不该被判 `Invalid`
/// （可见 ⇒ 存在）。前台窗只打印不断言——无人值守会话里它可能恒为 0（简报点名的坑）。
fn live_state_agrees_with_enumeration() {
    for w in list_candidates(&[], 16) {
        let s = state(w.hwnd);
        assert_ne!(s, WindowState::Invalid, "刚枚举到的窗被判失效：{w:?}");
        if s == WindowState::Minimized {
            eprintln!("[windowlist] 最小化窗也在候选里（暂停语义交由调用方）：{:#X}", w.hwnd);
        }
    }
    // SAFETY: 无入参的只读查询；返回 0 表示本会话没有前台窗（无交互桌面时的正常结果）。
    let fg = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
    eprintln!("[windowlist] 前台窗 {:?} 状态 {:?}", fg.0 as isize, state(fg.0 as isize));
}

#[test]
#[ignore = "活体：拿真实句柄对照 GetWindowRect/IsIconic，需要交互桌面会话（无窗环境不记为通过）"]
/// 口径自检，一次性证明客户区矩形**没写反**：同一 hwnd 的客户区矩形必须落在 `GetWindowRect`
/// 之内，且客户区宽高 ≤ 窗口宽高；顺带打印四周内缩（上≈标题栏、左右下≈边框）供批次报告取数。
/// 最小化窗跳过包含性：系统给这类窗的是 -32000 一类占位矩形，与客户区尺寸不同源，硬比会假红。
fn live_client_rect_is_inside_window_rect() {
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
    let v = list_candidates(&[], WINDOW_LIST_MAX);
    if v.is_empty() {
        eprintln!("[windowlist] 无候选窗 ⇒ 口径未验证（本会话大概无交互桌面）");
        return;
    }
    let mut checked = 0usize;
    for w in &v {
        let h = HWND(w.hwnd as *mut core::ffi::c_void);
        let mut r = RECT::default();
        // SAFETY: `r` 是本帧可写的 `RECT`，指针指向它自身且同生命周期；`h` 来自刚结束的枚举。
        if unsafe { GetWindowRect(h, &mut r as *mut RECT) }.is_err() {
            eprintln!("[windowlist] {:#X} 取窗口矩形失败，跳过对照", w.hwnd);
            continue;
        }
        // SAFETY: `h` 同上；`IsIconic` 只读该窗属性、无副作用。
        let iconic = unsafe { IsIconic(h) }.as_bool();
        let (cx, cy) = (w.origin.0 as i64, w.origin.1 as i64);
        let (cw, ch) = (i64::from(w.size.0), i64::from(w.size.1));
        let (l, t, rr, b) = (r.left as i64, r.top as i64, r.right as i64, r.bottom as i64);
        eprintln!(
            "[windowlist] {:#X} 客户区={},{} {}x{} ‖ 窗口={},{} {}x{} ‖ 内缩 左{} 上{} 右{} 下{}{}",
            w.hwnd, cx, cy, cw, ch, l, t, rr - l, b - t,
            cx - l, cy - t, rr - (cx + cw), b - (cy + ch),
            if iconic { " ［最小化：只打印，不比包含性］" } else { "" }
        );
        if iconic {
            continue;
        }
        checked += 1;
        assert!(cw <= rr - l && ch <= b - t, "客户区比窗口还大，口径写反了：{w:?} 窗口矩形 {r:?}");
        assert!(cx >= l && cy >= t, "客户区左上角跑到窗口外面：{w:?} 窗口矩形 {r:?}");
        assert!(
            cx + cw <= rr && cy + ch <= b,
            "客户区右下角超出窗口矩形：{w:?} 窗口矩形 {r:?}"
        );
    }
    assert!(checked >= 1, "非最小化窗一个都没对照上 ⇒ 口径未验证");
    eprintln!("[windowlist] 客户区包含性校验通过：{checked} 个非最小化窗");

    // 参照行：前台窗的四边内缩。无人值守会话里候选窗可能只剩无边框窗（内缩全 0）与最小化
    // 占位窗，看不出「标题栏那一圈」的真实高度；这一行是给批次报告看的证据，刻意不断言
    // （前台窗可能正是自家工具窗，也可能为 0）。
    // SAFETY: 无入参的只读查询；返回 0 表示本会话没有前台窗。
    let fg = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
    let mut wfr = RECT::default();
    let mut fcr = RECT::default();
    let mut fpt = POINT { x: 0, y: 0 };
    // SAFETY: 三个出参都是本帧内可写缓冲（`RECT`/`POINT` 为 POD，指针指向自身且同生命周期）；
    // `fg` 由系统刚给出。`ClientToScreen` 返回 `BOOL`，假 ⇒ 不拿未写入的缓冲去算内缩。
    let ok = (unsafe { GetWindowRect(fg, &mut wfr as *mut RECT) }).is_ok()
        && (unsafe { GetClientRect(fg, &mut fcr as *mut RECT) }).is_ok()
        && (unsafe { ClientToScreen(fg, &mut fpt as *mut POINT) }).as_bool();
    if fg.0 as isize != 0 && ok {
        eprintln!(
            "[windowlist] 参照·前台窗 {:#X} 客户区={},{} {}x{} ‖ 窗口={},{} {}x{} ‖ 内缩 左{} 上{} 右{} 下{}",
            fg.0 as isize,
            fpt.x, fpt.y, fcr.right, fcr.bottom,
            wfr.left, wfr.top, wfr.right - wfr.left, wfr.bottom - wfr.top,
            fpt.x - wfr.left, fpt.y - wfr.top,
            wfr.right - (fpt.x + fcr.right), wfr.bottom - (fpt.y + fcr.bottom)
        );
    } else {
        eprintln!(
            "[windowlist] 参照·前台窗 {:?} 取不到矩形/客户区 ⇒ 该行未验证（不算失败）",
            fg.0 as isize
        );
    }
}
