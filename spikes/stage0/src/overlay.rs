use std::cell::RefCell;
use std::time::{Duration, Instant};

use windows::core::{w, Result};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreatePen, CreateSolidBrush,
    DeleteDC, DeleteObject, Ellipse, EndPaint, FillRect, GetDC, GetStockObject, InvalidateRect,
    ReleaseDC, SelectObject, SetBkMode, SetTextColor, TextOutW, DEFAULT_GUI_FONT, HBITMAP,
    HBRUSH, HDC, HGDIOBJ, HOLLOW_BRUSH, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetAncestor, GetCursorPos,
    GetForegroundWindow, GetLayeredWindowAttributes, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, IsWindow, KillTimer, LoadCursorW, PostQuitMessage,
    RegisterClassExW, SetLayeredWindowAttributes, SetTimer, SetWindowDisplayAffinity, ShowWindow,
    TranslateMessage, WindowFromPoint, GA_ROOT, GWL_EXSTYLE, GWL_STYLE, HTTRANSPARENT,
    IDC_ARROW, LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_COLORKEY, MA_NOACTIVATE, MSG,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SW_SHOWNOACTIVATE, WDA_EXCLUDEFROMCAPTURE, WM_DESTROY, WM_ERASEBKGND,
    WM_MOUSEACTIVATE, WM_NCHITTEST, WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

// Magic color-key: RGB(1, 2, 3). COLORREF is 0x00BBGGRR.
const KEY_COLOR: u32 = 0x0003_0201;

fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | ((g as u32) << 8) | ((b as u32) << 16))
}

struct Ripple {
    start: Instant,
    x: i32,
    y: i32,
}

struct OverlayState {
    hwnd: HWND,
    deadline: Instant,
    vx: i32,
    vy: i32,
    vw: i32,
    vh: i32,
    mem_dc: HDC,
    mem_bmp: HBITMAP,
    old_bmp: HGDIOBJ,
    key_brush: HBRUSH,
    ticks: u64,
    paints: u64,
    cursor_updates: u64,
    ripples_total: u64,
    last_x: i32,
    last_y: i32,
    left_down: bool,
    ripples: Vec<Ripple>,
    exit_reason: &'static str,
    passthrough: Option<bool>,
    fg_before: isize,
    fg_after: Option<isize>,
}

thread_local! {
    static STATE: RefCell<Option<OverlayState>> = const { RefCell::new(None) };
}

unsafe fn draw_overlay(st: &OverlayState) {
    let hdc = st.mem_dc;
    let full = RECT {
        left: 0,
        top: 0,
        right: st.vw,
        bottom: st.vh,
    };
    FillRect(hdc, &full, st.key_brush);

    let mut pt = POINT::default();
    if GetCursorPos(&mut pt).is_err() {
        return;
    }
    let cx = pt.x - st.vx;
    let cy = pt.y - st.vy;
    let now = Instant::now();

    let hollow = GetStockObject(HOLLOW_BRUSH);

    for r in &st.ripples {
        let age = now.saturating_duration_since(r.start).as_secs_f32();
        if age >= 0.5 {
            continue;
        }
        let p = age / 0.5;
        let radius = (18.0 + p * 84.0) as i32;
        let width = (((1.0 - p) * 5.0).round() as i32).max(1);
        let green = (215.0 - 120.0 * p) as u8;
        let blue = (90.0 * (1.0 - p)) as u8;
        let pen = CreatePen(PS_SOLID, width, rgb(255, green, blue));
        let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
        let old_brush = SelectObject(hdc, hollow);
        let rx = r.x - st.vx;
        let ry = r.y - st.vy;
        let _ = Ellipse(hdc, rx - radius, ry - radius, rx + radius, ry + radius);
        SelectObject(hdc, old_brush);
        SelectObject(hdc, old_pen);
        let _ = DeleteObject(HGDIOBJ(pen.0));
    }

    let pen_outer = CreatePen(PS_SOLID, 6, rgb(255, 176, 32));
    let old_pen = SelectObject(hdc, HGDIOBJ(pen_outer.0));
    let old_brush = SelectObject(hdc, hollow);
    let _ = Ellipse(hdc, cx - 30, cy - 30, cx + 30, cy + 30);
    let pen_inner = CreatePen(PS_SOLID, 2, rgb(255, 255, 255));
    SelectObject(hdc, HGDIOBJ(pen_inner.0));
    let _ = Ellipse(hdc, cx - 20, cy - 20, cx + 20, cy + 20);
    SelectObject(hdc, old_pen);
    let dot = CreateSolidBrush(rgb(255, 176, 32));
    let old_brush_dot = SelectObject(hdc, HGDIOBJ(dot.0));
    let _ = Ellipse(hdc, cx - 4, cy - 4, cx + 4, cy + 4);
    SelectObject(hdc, old_brush_dot);
    SelectObject(hdc, old_brush);
    let _ = DeleteObject(HGDIOBJ(pen_outer.0));
    let _ = DeleteObject(HGDIOBJ(pen_inner.0));
    let _ = DeleteObject(HGDIOBJ(dot.0));

    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, rgb(255, 255, 255));
    let old_font = SelectObject(hdc, GetStockObject(DEFAULT_GUI_FONT));
    let text: Vec<u16> = "GuideSense overlay-demo | Esc to exit"
        .encode_utf16()
        .collect();
    let _ = TextOutW(hdc, 24, 24, &text);
    SelectObject(hdc, old_font);
}

unsafe fn paint(hwnd: HWND) {
    STATE.with(|cell| {
        let mut borrow = match cell.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return,
        };
        let st = match borrow.as_mut() {
            Some(s) => s,
            None => return,
        };
        if st.hwnd != hwnd {
            return;
        }
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        draw_overlay(st);
        let _ = BitBlt(hdc, 0, 0, st.vw, st.vh, Some(st.mem_dc), 0, 0, SRCCOPY);
        let _ = EndPaint(hwnd, &ps);
        st.paints += 1;
    });
}

unsafe fn on_timer(hwnd: HWND) {
    STATE.with(|cell| {
        let mut borrow = match cell.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return,
        };
        let st = match borrow.as_mut() {
            Some(s) => s,
            None => return,
        };
        if st.hwnd != hwnd {
            return;
        }
        st.ticks += 1;

        if ((GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16) & 0x8000) != 0 {
            st.exit_reason = "esc_key";
            PostQuitMessage(0);
            return;
        }
        if Instant::now() >= st.deadline {
            st.exit_reason = "timeout";
            PostQuitMessage(0);
            return;
        }

        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            let moved = pt.x != st.last_x || pt.y != st.last_y || st.ticks == 1;
            if moved {
                st.last_x = pt.x;
                st.last_y = pt.y;
                st.cursor_updates += 1;
            }
            let down = ((GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16) & 0x8000) != 0;
            if down && !st.left_down {
                st.ripples.push(Ripple {
                    start: Instant::now(),
                    x: pt.x,
                    y: pt.y,
                });
                st.ripples_total += 1;
            }
            st.left_down = down;
            st.ripples
                .retain(|r| r.start.elapsed().as_secs_f32() < 0.5);
            if moved || !st.ripples.is_empty() {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }

            if st.ticks == 60
                || (st.ticks > 60 && st.passthrough.is_none() && st.ticks % 30 == 0)
            {
                let hit = WindowFromPoint(pt);
                let root = GetAncestor(hit, GA_ROOT);
                let same = !hit.0.is_null() && (hit == st.hwnd || root == st.hwnd);
                st.passthrough = Some(!same);
                st.fg_after = Some(GetForegroundWindow().0 as isize);
            }
        }
    });
}

unsafe extern "system" fn overlay_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_TIMER => {
            on_timer(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn run(args: &[String]) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let seconds = crate::util::seconds_arg(args, 8.0);
    // P0 policy: overlay stays visible in meeting/screen share by default (no WDA).
    // --exclude opts into WDA_EXCLUDEFROMCAPTURE for comparison; --no-exclude is
    // kept as a legacy alias that also skips WDA (and cancels --exclude).
    let no_exclude_legacy = args.iter().any(|a| a == "--no-exclude");
    let exclude = args.iter().any(|a| a == "--exclude") && !no_exclude_legacy;
    println!("overlay-demo: seconds={seconds:.1} wda_exclude={exclude}");

    let result: Result<()> = (|| unsafe {
        let hinstance: windows::Win32::Foundation::HINSTANCE = GetModuleHandleW(None)?.into();
        let class_name = w!("GuideSenseOverlay");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(overlay_wndproc),
            hInstance: hinstance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            return Err(windows::core::Error::from_thread());
        }

        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        println!("VIRTUAL_SCREEN=({vx}, {vy}) {vw}x{vh}");

        let fg_before = GetForegroundWindow();
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
            w!("GuideSense Overlay"),
            WS_POPUP,
            vx,
            vy,
            vw,
            vh,
            None,
            None,
            Some(hinstance),
            None,
        )?;
        println!("OVERLAY_HWND=0x{:X}", hwnd.0 as usize);

        let ex_read = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let style_read = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        println!(
            "OVERLAY_EXSTYLE=0x{ex_read:08X} layered={} transparent={} noactivate={} topmost={} toolwindow={}",
            ex_read & WS_EX_LAYERED.0 != 0,
            ex_read & WS_EX_TRANSPARENT.0 != 0,
            ex_read & WS_EX_NOACTIVATE.0 != 0,
            ex_read & WS_EX_TOPMOST.0 != 0,
            ex_read & WS_EX_TOOLWINDOW.0 != 0,
        );
        println!(
            "OVERLAY_STYLE=0x{style_read:08X} popup={}",
            style_read & WS_POPUP.0 != 0
        );

        SetLayeredWindowAttributes(hwnd, COLORREF(KEY_COLOR), 255, LWA_COLORKEY)?;
        let mut cr_key = COLORREF(0);
        let mut alpha = 0u8;
        let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
        match GetLayeredWindowAttributes(hwnd, Some(&mut cr_key), Some(&mut alpha), Some(&mut flags)) {
            Ok(()) => println!(
                "LAYERED_ATTRS=ok colorkey=0x{:06X} alpha={alpha} flags=0x{:X} colorkey_flag={}",
                cr_key.0, flags.0, flags.0 & LWA_COLORKEY.0 != 0
            ),
            Err(e) => println!("LAYERED_ATTRS=readback_failed {}", crate::util::hr_string(&e)),
        }
        if exclude {
            match SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) {
                Ok(()) => println!("WDA_EXCLUDEFROMCAPTURE=ok"),
                Err(e) => println!("WDA_EXCLUDEFROMCAPTURE=failed {}", crate::util::hr_string(&e)),
            }
        } else if no_exclude_legacy {
            println!("WDA_EXCLUDEFROMCAPTURE=skipped (--no-exclude legacy)");
        } else {
            println!("WDA_EXCLUDEFROMCAPTURE=skipped (default)");
        }

        let screen_dc = GetDC(None);
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let mem_bmp = CreateCompatibleBitmap(screen_dc, vw, vh);
        let old_bmp = SelectObject(mem_dc, HGDIOBJ(mem_bmp.0));
        let key_brush = CreateSolidBrush(COLORREF(KEY_COLOR));
        ReleaseDC(None, screen_dc);
        println!(
            "BACKBUFFER=mem_dc=0x{:X} bmp=0x{:X} size={}x{}",
            mem_dc.0 as usize, mem_bmp.0 as usize, vw, vh
        );

        STATE.with(|cell| {
            *cell.borrow_mut() = Some(OverlayState {
                hwnd,
                deadline: Instant::now() + Duration::from_secs_f64(seconds),
                vx,
                vy,
                vw,
                vh,
                mem_dc,
                mem_bmp,
                old_bmp,
                key_brush,
                ticks: 0,
                paints: 0,
                cursor_updates: 0,
                ripples_total: 0,
                last_x: i32::MIN,
                last_y: i32::MIN,
                left_down: false,
                ripples: Vec::new(),
                exit_reason: "message_loop_ended",
                passthrough: None,
                fg_before: fg_before.0 as isize,
                fg_after: None,
            });
        });

        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let timer_id = SetTimer(Some(hwnd), 1, 16, None);
        println!("TIMER_ID={timer_id}");
        if timer_id == 0 {
            STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().take() {
                    let _ = DeleteObject(HGDIOBJ(st.mem_bmp.0));
                    let _ = DeleteDC(st.mem_dc);
                    let _ = DeleteObject(HGDIOBJ(st.key_brush.0));
                }
            });
            let _ = DestroyWindow(hwnd);
            return Err(windows::core::Error::from_thread());
        }

        let mut msg = MSG::default();
        loop {
            let ret = GetMessageW(&mut msg, None, 0, 0);
            if ret.0 == 0 || ret.0 == -1 {
                if ret.0 == -1 {
                    println!("GETMESSAGE_ERROR={}", windows::core::Error::from_thread().code().0);
                }
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        Ok(())
    })();

    if let Err(e) = &result {
        println!("OVERLAY_RUN_ERROR={}", crate::util::hr_string(e));
    }

    let st = STATE.with(|cell| cell.borrow_mut().take());
    if let Some(st) = st {
        unsafe {
            let _ = KillTimer(Some(st.hwnd), 1);
            let _ = DestroyWindow(st.hwnd);
        }
        println!(
            "OVERLAY_TICKS={} PAINTS={} CURSOR_UPDATES={} RIPPLES={}",
            st.ticks, st.paints, st.cursor_updates, st.ripples_total
        );
        println!("OVERLAY_EXIT_REASON={}", st.exit_reason);
        match st.passthrough {
            Some(v) => println!("OVERLAY_CLICK_THROUGH_WINDOWFROMPOINT={v}"),
            None => println!("OVERLAY_CLICK_THROUGH_WINDOWFROMPOINT=not_measured"),
        }
        match st.fg_after {
            Some(after) => {
                println!("OVERLAY_FOREGROUND_UNCHANGED={}", after == st.fg_before);
                println!("OVERLAY_STOLE_FOCUS={}", after == st.hwnd.0 as isize);
            }
            None => {
                println!("OVERLAY_FOREGROUND_UNCHANGED=not_measured");
                println!("OVERLAY_STOLE_FOCUS=not_measured");
            }
        }
        let residual = unsafe { IsWindow(Some(st.hwnd)).as_bool() };
        println!("OVERLAY_RESIDUAL_WINDOW={residual}");
        unsafe {
            SelectObject(st.mem_dc, st.old_bmp);
            let _ = DeleteObject(HGDIOBJ(st.mem_bmp.0));
            let _ = DeleteDC(st.mem_dc);
            let _ = DeleteObject(HGDIOBJ(st.key_brush.0));
        }
        let pass = !residual && st.ticks > 0 && st.paints > 0;
        println!("OVERLAY_DEMO_RESULT={}", if pass { "PASS" } else { "FAIL" });
    } else {
        println!("OVERLAY_DEMO_RESULT=FAIL (no state)");
    }
    Ok(())
}
