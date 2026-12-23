use std::cell::RefCell;
use std::time::{Duration, Instant};

use windows::core::{w, Result};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE};
use windows::Win32::UI::Magnification::{
    MagInitialize, MagSetWindowFilterList, MagSetWindowSource, MagSetWindowTransform,
    MagShowSystemCursor, MagUninitialize, MAGTRANSFORM, MW_FILTERMODE_EXCLUDE, WC_MAGNIFIER,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetAncestor, GetCursorPos,
    GetForegroundWindow, GetMessageW, GetWindowLongPtrW, GetWindowRect, IsWindow, KillTimer,
    LoadCursorW, PostQuitMessage, RegisterClassExW, SetLayeredWindowAttributes, SetTimer,
    SetWindowDisplayAffinity, SetWindowPos, ShowWindow, TranslateMessage, WindowFromPoint,
    GA_ROOT, GWL_EXSTYLE, HTTRANSPARENT, HWND_TOPMOST, IDC_ARROW, LWA_ALPHA, MA_NOACTIVATE, MSG,
    SWP_NOACTIVATE, SW_SHOWNOACTIVATE, WDA_EXCLUDEFROMCAPTURE, WINDOW_EX_STYLE, WM_DESTROY,
    WM_MOUSEACTIVATE, WM_NCHITTEST, WM_TIMER, WNDCLASSEXW, WS_CHILD, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
};

struct LensState {
    host: HWND,
    lens: HWND,
    deadline: Instant,
    host_w: i32,
    host_h: i32,
    zoom: f32,
    ticks: u64,
    updates: u64,
    source_ok: u64,
    source_fail: u64,
    last_x: i32,
    last_y: i32,
    exit_reason: &'static str,
    passthrough: Option<bool>,
    fg_before: isize,
    fg_after: Option<isize>,
}

thread_local! {
    static STATE: RefCell<Option<LensState>> = const { RefCell::new(None) };
}

unsafe fn update_lens(st: &mut LensState) {
    let mut pt = POINT::default();
    if GetCursorPos(&mut pt).is_err() {
        return;
    }
    if pt.x != st.last_x || pt.y != st.last_y || st.ticks == 1 {
        st.last_x = pt.x;
        st.last_y = pt.y;
        st.updates += 1;

        let mut x = pt.x + 24;
        let mut y = pt.y + 24;
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            let wa = mi.rcWork;
            if x + st.host_w > wa.right {
                x = pt.x - 24 - st.host_w;
            }
            if y + st.host_h > wa.bottom {
                y = pt.y - 24 - st.host_h;
            }
            x = x.max(wa.left).min(wa.right - st.host_w);
            y = y.max(wa.top).min(wa.bottom - st.host_h);
        }
        let _ = SetWindowPos(
            st.host,
            Some(HWND_TOPMOST),
            x,
            y,
            st.host_w,
            st.host_h,
            SWP_NOACTIVATE,
        );
    }

    let src_w = (st.host_w as f32 / st.zoom).round() as i32;
    let src_h = (st.host_h as f32 / st.zoom).round() as i32;
    let left = pt.x - src_w / 2;
    let top = pt.y - src_h / 2;
    let rect = RECT {
        left,
        top,
        right: left + src_w,
        bottom: top + src_h,
    };
    if MagSetWindowSource(st.lens, rect).as_bool() {
        st.source_ok += 1;
    } else {
        st.source_fail += 1;
    }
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
        if st.host != hwnd {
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

        update_lens(st);

        if st.ticks == 60 || (st.ticks > 60 && st.passthrough.is_none() && st.ticks % 30 == 0) {
            st.fg_after = Some(GetForegroundWindow().0 as isize);
            let mut r = RECT::default();
            if GetWindowRect(st.host, &mut r).is_ok() {
                let center = POINT {
                    x: (r.left + r.right) / 2,
                    y: (r.top + r.bottom) / 2,
                };
                let hit = WindowFromPoint(center);
                let root = GetAncestor(hit, GA_ROOT);
                let same = !hit.0.is_null() && (hit == st.host || root == st.host);
                st.passthrough = Some(!same);
            }
        }
    });
}

unsafe extern "system" fn lens_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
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

fn boxed_err(msg: impl Into<String>) -> Box<dyn std::error::Error> {
    Box::new(std::io::Error::new(std::io::ErrorKind::Other, msg.into()))
}

pub fn run(args: &[String]) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let seconds = crate::util::seconds_arg(args, 8.0);
    let zoom = crate::util::arg_value(args, "--zoom")
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|z| (1.0..=8.0).contains(z))
        .unwrap_or(2.0);
    let host_w = 220i32;
    let host_h = 160i32;
    let no_exclude = args.iter().any(|a| a == "--no-exclude");
    println!("lens-demo: seconds={seconds:.1} size={host_w}x{host_h} zoom={zoom}x no_exclude={no_exclude}");
    println!("LENS_HOST_SIZE={host_w}x{host_h} ZOOM={zoom}");

    let startup: Result<()> = (|| unsafe {
        if !MagInitialize().as_bool() {
            return Err(windows::core::Error::from_hresult(
                windows::Win32::Foundation::E_FAIL,
            ));
        }
        Ok(())
    })();
    if let Err(e) = startup {
        println!("MAG_INITIALIZE=failed {}", crate::util::hr_string(&e));
        return Err(boxed_err("MagInitialize failed"));
    }
    println!("MAG_INITIALIZE=ok");

    let result: Result<()> = (|| unsafe {
        let hinstance: windows::Win32::Foundation::HINSTANCE = GetModuleHandleW(None)?.into();
        let class_name = w!("GuideSenseLensHost");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(lens_wndproc),
            hInstance: hinstance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            return Err(windows::core::Error::from_thread());
        }

        let fg_before = GetForegroundWindow();
        let host = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
            w!("GuideSense Lens"),
            WS_POPUP,
            0,
            0,
            host_w,
            host_h,
            None,
            None,
            Some(hinstance),
            None,
        )?;
        println!("LENS_HOST_HWND=0x{:X}", host.0 as usize);
        let ex_read = GetWindowLongPtrW(host, GWL_EXSTYLE) as u32;
        println!(
            "LENS_HOST_EXSTYLE=0x{ex_read:08X} layered={} transparent={} noactivate={} topmost={}",
            ex_read & WS_EX_LAYERED.0 != 0,
            ex_read & WS_EX_TRANSPARENT.0 != 0,
            ex_read & WS_EX_NOACTIVATE.0 != 0,
            ex_read & WS_EX_TOPMOST.0 != 0,
        );

        match SetLayeredWindowAttributes(host, COLORREF(0), 255, LWA_ALPHA) {
            Ok(()) => println!("LAYERED_ATTRS=ok (alpha=255)"),
            Err(e) => println!("LAYERED_ATTRS=failed {}", crate::util::hr_string(&e)),
        }
        if no_exclude {
            println!("WDA_EXCLUDEFROMCAPTURE=skipped (--no-exclude)");
        } else {
            match SetWindowDisplayAffinity(host, WDA_EXCLUDEFROMCAPTURE) {
                Ok(()) => println!("WDA_EXCLUDEFROMCAPTURE=ok"),
                Err(e) => println!("WDA_EXCLUDEFROMCAPTURE=failed {}", crate::util::hr_string(&e)),
            }
        }

        let lens = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            WC_MAGNIFIER,
            w!(""),
            WS_CHILD | WS_VISIBLE,
            0,
            0,
            host_w,
            host_h,
            Some(host),
            None,
            Some(hinstance),
            None,
        )?;
        println!("LENS_MAGNIFIER_HWND=0x{:X} (class=Magnifier)", lens.0 as usize);

        let _ = ShowWindow(host, SW_SHOWNOACTIVATE);

        let mut transform = MAGTRANSFORM::default();
        transform.v[0] = zoom;
        transform.v[4] = zoom;
        transform.v[8] = 1.0;
        let transform_ok = MagSetWindowTransform(lens, &mut transform).as_bool();
        println!("MAG_SET_TRANSFORM={transform_ok}");
        let cursor_shown = MagShowSystemCursor(true).as_bool();
        println!("MAG_SHOW_SYSTEM_CURSOR={cursor_shown}");

        let mut filter = [host];
        let filter_ok =
            MagSetWindowFilterList(lens, MW_FILTERMODE_EXCLUDE, filter.len() as i32, filter.as_mut_ptr())
                .as_bool();
        println!("MAG_FILTER_EXCLUDE_SELF={filter_ok}");

        STATE.with(|cell| {
            *cell.borrow_mut() = Some(LensState {
                host,
                lens,
                deadline: Instant::now() + Duration::from_secs_f64(seconds),
                host_w,
                host_h,
                zoom,
                ticks: 0,
                updates: 0,
                source_ok: 0,
                source_fail: 0,
                last_x: i32::MIN,
                last_y: i32::MIN,
                exit_reason: "message_loop_ended",
                passthrough: None,
                fg_before: fg_before.0 as isize,
                fg_after: None,
            });
        });

        let timer_id = SetTimer(Some(host), 1, 16, None);
        println!("TIMER_ID={timer_id}");
        if timer_id == 0 {
            let _ = DestroyWindow(host);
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
        println!("LENS_RUN_ERROR={}", crate::util::hr_string(e));
    }

    let st = STATE.with(|cell| cell.borrow_mut().take());
    if let Some(st) = st {
        unsafe {
            let _ = KillTimer(Some(st.host), 1);
            if IsWindow(Some(st.lens)).as_bool() {
                let _ = DestroyWindow(st.lens);
            }
            let _ = DestroyWindow(st.host);
        }
        let residual = unsafe { IsWindow(Some(st.host)).as_bool() || IsWindow(Some(st.lens)).as_bool() };
        println!("LENS_TICKS={}", st.ticks);
        println!("LENS_CURSOR_UPDATES={}", st.updates);
        println!("MAG_SET_SOURCE ok={} failed={}", st.source_ok, st.source_fail);
        println!("LENS_EXIT_REASON={}", st.exit_reason);
        match st.passthrough {
            Some(v) => println!("LENS_CLICK_THROUGH_WINDOWFROMPOINT={v}"),
            None => println!("LENS_CLICK_THROUGH_WINDOWFROMPOINT=not_measured"),
        }
        match st.fg_after {
            Some(after) => {
                println!("LENS_FOREGROUND_UNCHANGED={}", after == st.fg_before);
                println!("LENS_STOLE_FOCUS={}", after == st.host.0 as isize);
            }
            None => {
                println!("LENS_FOREGROUND_UNCHANGED=not_measured");
                println!("LENS_STOLE_FOCUS=not_measured");
            }
        }
        println!("LENS_RESIDUAL_WINDOW={residual}");
        let pass = !residual && st.ticks > 0 && st.source_ok > 0;
        println!("LENS_DEMO_RESULT={}", if pass { "PASS" } else { "FAIL" });
    } else {
        println!("LENS_DEMO_RESULT=FAIL (no state)");
    }

    unsafe {
        let _ = MagShowSystemCursor(false);
        let _ = MagUninitialize();
    }
    println!("MAG_UNINITIALIZE=done");
    Ok(())
}
