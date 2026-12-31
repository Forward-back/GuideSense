//! 批 2 真机验收探针：读回窗口扩展样式 + 系统命中测试（`WindowFromPoint`）。
//!
//! 为什么需要它（`docs/04-进度记录.md` 批 1 未验证清单 ①②⑤）：FR-15 标注态
//! 「抬层接管」与「工具条透明余量点击死区」两项，UIA invoke 不走命中测试、
//! `PostMessage` 绕过命中测试，肉眼也难判「这点下去会落到谁」——而
//! `WindowFromPoint` 返回的就是真鼠标会落到的那个窗口，是 OS 级权威判据。
//!
//! 判据写法：
//! - 穿透态：目标窗口 `TRANSPARENT=True`，且点落在它上面时命中**别的**窗口
//!   （消息给底层）＝正常。
//! - 接管态（标注态）：`TRANSPARENT=False`、`NOACTIVATE=False`，点落在覆盖层
//!   绘制区时命中**它自己**＝抬层生效；仍命中底层＝抬层未生效（真 bug）。
//! - 死区：工具条窗口的**透明余量**点（860 宽里按钮之外的空白）命中工具条窗口
//!   本身＝那里会吃点击（死区）；命中底层＝无死区。
//!
//! 读输出时的两个坑（探针已自行处理，知道就好）：
//! - 坐标是**物理像素**（本进程与 sidecar 都跑 Per-Monitor v2）。从截图量的逻辑坐标
//!   要乘以缩放比再传（@125% 下逻辑 860 宽 = 物理 1079）。
//! - `foreground=` 那列只在**有交互桌面的会话**里可信：服务/远程上下文下
//!   `GetForegroundWindow` 恒为 0，此时只能看样式位与命中测试。
//!
//! ```text
//! cargo run -p gs-win --example winprobe -- --list
//! cargo run -p gs-win --example winprobe -- --title GuideSense --point 960,60 --cursor
//! cargo run -p gs-win --example winprobe -- --pid 12345 --point 500,600
//! ```
//!
//! 过滤口径：`--title GuideSense` 一次覆盖覆盖层 / 工具条 / 设置窗（标题取自各页
//! HTML `<title>`：`GuideSense Overlay` / `GuideSense Toolbar` / `GuideSense Settings`）
//! 与舞台窗（`src/stage.rs` 的 `STAGE_TITLE = "GuideSense Stage"`）。三者窗口类名相同，
//! 要精确区分用 `--pid`。

use std::sync::{Mutex, OnceLock};

use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetAncestor, GetClassNameW, GetCursorPos, GetForegroundWindow, GetWindow,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, GA_ROOT, GW_HWNDPREV, GWL_EXSTYLE, IsWindowVisible, WindowFromPoint,
};

/// 匹配到的窗口（hwnd 数值、类名、标题、pid）。`EnumWindows` 回调是 fn 指针
/// 不能捕获闭包，故收集到进程级静态。
static FOUND: OnceLock<Mutex<Vec<(isize, String, String, u32)>>> = OnceLock::new();
/// 本轮匹配条件（同上原因放静态）。
static FILTER: OnceLock<(String, Option<u32>)> = OnceLock::new();

fn found() -> &'static Mutex<Vec<(isize, String, String, u32)>> {
    FOUND.get_or_init(|| Mutex::new(Vec::new()))
}

/// 参数写错就直接失败退出。诊断工具的输出就是验收结论：静默忽略一个 typo
/// （少给参数、写成 `--point 960x`）会让「没命中」被当成验收结果读。
fn hard_err(msg: &str) -> ! {
    eprintln!("winprobe: {msg}");
    std::process::exit(2);
}

/// 取窗口文本（标题或类名）。`get` 收 `GetWindowTextW` / `GetClassNameW`。
/// （windows 0.101 的包装是 Rust-ABI `unsafe fn`，不是 `extern "system"`。）
fn text(hwnd: HWND, get: unsafe fn(HWND, &mut [u16]) -> i32) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { get(hwnd, &mut buf) }.max(0) as usize;
    let n = n.min(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

/// `WNDENUMPROC` 要求 `unsafe extern "system" fn(..) -> BOOL`，返回 false 会提前停枚举。
///
/// # Safety
/// 只由 `EnumWindows` 在同一线程同步回调（Win32 契约）；读 `FILTER` 静态、写 `FOUND`
/// 静态（加锁）。`hwnd` 由系统给，且已在本线程内逐个 API 校验可见性。
unsafe extern "system" fn collect(hwnd: HWND, _lparam: LPARAM) -> BOOL {
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        return true.into();
    }
    if unsafe { GetWindowTextLengthW(hwnd) } == 0 {
        return true.into(); // 无标题的中间宿主窗不报（Electron 会有一堆噪音窗）
    }
    let title = text(hwnd, GetWindowTextW);
    let class = text(hwnd, GetClassNameW);
    let (needle, pid_filter) = FILTER.get().map_or(("", None), |(n, p)| (n.as_str(), *p));
    let hit = needle.is_empty()
        || title.to_lowercase().contains(needle)
        || class.to_lowercase().contains(needle);
    if !hit {
        return true.into();
    }
    let mut pid: u32 = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if let Some(want) = pid_filter {
        if pid != want {
            return true.into();
        }
    }
    if let Ok(mut v) = found().lock() {
        v.push((hwnd.0 as isize, class, title, pid));
    }
    true.into()
}

/// 扩展样式：命中的具名位 + 原始值。
fn ex_flags(hwnd: HWND) -> (String, String) {
    let ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    const NAMED: [(&str, u32); 6] = [
        ("LAYERED", 0x0008_0000),
        ("TRANSPARENT", 0x0000_0020),
        ("NOACTIVATE", 0x0800_0000),
        ("TOPMOST", 0x0000_0008),
        ("TOOLWINDOW", 0x0000_0080),
        ("NOREDIRECTIONBITMAP", 0x0020_0000),
    ];
    let mut on = String::new();
    for (name, bit) in NAMED {
        if ex & bit != 0 {
            on.push_str(name);
            on.push(' ');
        }
    }
    (on.trim().to_string(), format!("0x{ex:08X}"))
}

fn rect_of(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    let mut r = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut r) }
        .ok()
        .map(|_| (r.left, r.top, r.right - r.left, r.bottom - r.top))
}

fn main() {
    // 与 sidecar 同一坐标空间（Per-Monitor v2 ＝ 物理像素）。不设的话本进程是
    // DPI-unaware，`GetWindowRect` / `GetCursorPos` / `WindowFromPoint` 全部返回
    // DPI 虚拟化的逻辑坐标：125% 机器上全屏窗会打成 1536×864，且从截图/日志抄来的
    // 物理坐标会被解释到逻辑空间，命中到另一个窗＝验收结论反过来。
    let _ = gs_win::set_process_dpi_aware_pm_v2();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut needle = String::new();
    let mut pid_filter: Option<u32> = None;
    let mut points: Vec<(i32, i32)> = Vec::new();
    let mut list_only = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--title" => {
                i += 1;
                match args.get(i) {
                    Some(s) => needle = s.to_lowercase(),
                    None => hard_err("--title 需要一个子串参数"),
                }
            }
            "--pid" => {
                i += 1;
                match args.get(i).map(|s| s.parse::<u32>()) {
                    Some(Ok(v)) => pid_filter = Some(v),
                    Some(Err(_)) => hard_err("--pid 需要数字"),
                    None => hard_err("--pid 需要一个参数"),
                }
            }
            "--point" => {
                i += 1;
                let Some(raw) = args.get(i) else {
                    hard_err("--point 需要 x,y 两个坐标");
                };
                let mut it = raw.split([',', 'x']);
                match (it.next(), it.next()) {
                    (Some(xs), Some(ys)) => match (xs.parse::<i32>(), ys.parse::<i32>()) {
                        (Ok(x), Ok(y)) => points.push((x, y)),
                        _ => hard_err(&format!("--point 坐标要整数，收到 {raw:?}")),
                    },
                    _ => hard_err(&format!("--point 要写成 x,y（或 xxy），收到 {raw:?}")),
                }
            }
            "--cursor" => {
                let mut p = POINT::default();
                if unsafe { GetCursorPos(&mut p as *mut POINT) }.is_ok() {
                    points.push((p.x, p.y));
                } else {
                    eprintln!("GetCursorPos 失败（本会话可能无交互桌面）");
                }
            }
            "--list" => list_only = true,
            other => eprintln!("未知参数 {other}（可用 --title/--pid/--point/--cursor/--list）"),
        }
        i += 1;
    }
    if list_only {
        needle.clear();
    }

    let _ = FILTER.set((needle.clone(), pid_filter));
    let _ = unsafe { EnumWindows(Some(collect), LPARAM(0)) };
    let windows = found().lock().map(|v| v.clone()).unwrap_or_default();
    if windows.is_empty() {
        println!(
            "无匹配窗口（title/class 含 {needle:?}，pid={pid_filter:?}）。先跑 --list 看现有什么窗。"
        );
        return;
    }

    let fg = unsafe { GetForegroundWindow() };
    println!(
        "GetForegroundWindow = {}{}",
        fg.0 as isize,
        if fg.0.is_null() {
            "（无前台窗：本会话可能不是交互桌面）"
        } else {
            ""
        }
    );
    println!("匹配 {} 个窗口：", windows.len());
    for (h, class, title, pid) in &windows {
        let hwnd = HWND(*h as *mut _);
        let (flags, raw) = ex_flags(hwnd);
        let (x, y, w, hh) = rect_of(hwnd).unwrap_or((0, 0, 0, 0));
        // 上一个窗（GW_HWNDPREV）＝ Z 序上更靠前的那个窗，用于对照抬层关系
        let prev = unsafe { GetWindow(hwnd, GW_HWNDPREV) }.ok();
        println!(
            "  hwnd={h:#X} pid={pid} 位置={x},{y} 尺寸={w}x{hh} class={class:?} title={title:?}\n\
             \x20   ex={raw} [{flags}] foreground={} 上一个窗 Z 序={:#X}",
            hwnd == fg,
            prev.map_or(0, |p| p.0 as isize),
        );
    }
    if points.is_empty() {
        println!("（未给 --point/--cursor：只列窗口。命中测试需要坐标。）");
        return;
    }
    println!("命中测试（WindowFromPoint＝真鼠标会落到的窗口）：");
    for (x, y) in points {
        let hit = unsafe { WindowFromPoint(POINT { x, y }) };
        if hit.0.is_null() {
            println!("  ({x},{y}) → 无窗口（桌面/壁纸）| MISS 匹配窗");
            continue;
        }
        let hit_class = text(hit, GetClassNameW);
        let hit_title = text(hit, GetWindowTextW);
        let (flags, _) = ex_flags(hit);
        // WindowFromPoint 返回该点最深层窗，Chromium/Electron 内容会命中子窗
        // （Chrome_RenderWidgetHostHWND 等），而 EnumWindows 只枚举顶层窗——不取根窗
        // 就会把「命中自己」读成 MISS，结论正好相反（spikes/stage0/src/overlay.rs:212
        // 同一处理）。
        let root = unsafe { GetAncestor(hit, GA_ROOT) };
        let matched = windows
            .iter()
            .find(|(h, ..)| *h == hit.0 as isize || *h == root.0 as isize);
        let verdict = match matched {
            Some((_, _, t, _)) => format!("HIT 匹配窗（{t:?}）"),
            None => "MISS 匹配窗（点击落到别处）".to_string(),
        };
        println!(
            "  ({x},{y}) → class={hit_class:?} title={hit_title:?} ex=[{flags}] 根窗={:#X} | {verdict}",
            root.0 as isize,
        );
    }
}
