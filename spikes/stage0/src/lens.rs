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
    MagShowSystemCursor, MagUninitialize, MAGTRANSFORM, MS_SHOWMAGNIFIEDCURSOR,
    MW_FILTERMODE_EXCLUDE, WC_MAGNIFIER,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetAncestor, GetCursorPos,
    GetForegroundWindow, GetMessageW, GetWindowLongPtrW, GetWindowRect, IsWindow, KillTimer,
    LoadCursorW, PostQuitMessage, RegisterClassExW, SetLayeredWindowAttributes, SetTimer,
    SetWindowDisplayAffinity, SetWindowPos, ShowWindow, TranslateMessage, WindowFromPoint,
    GA_ROOT, GWL_EXSTYLE, HTTRANSPARENT, HWND_TOPMOST, IDC_ARROW, LWA_ALPHA, MA_NOACTIVATE, MSG,
    SWP_NOACTIVATE, SW_SHOWNOACTIVATE, WDA_EXCLUDEFROMCAPTURE, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_DESTROY,
    WM_MOUSEACTIVATE, WM_NCHITTEST, WM_TIMER, WNDCLASSEXW, WS_CHILD, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LensMode {
    Center,
    Offset(i32, i32),
}

impl LensMode {
    fn label(self) -> &'static str {
        match self {
            LensMode::Center => "center",
            LensMode::Offset(_, _) => "offset",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CursorMode {
    Magnified,
    System,
    Both,
}

impl CursorMode {
    fn label(self) -> &'static str {
        match self {
            CursorMode::Magnified => "magnified",
            CursorMode::System => "system",
            CursorMode::Both => "both",
        }
    }
    fn show_magnified(self) -> bool {
        matches!(self, CursorMode::Magnified | CursorMode::Both)
    }
    fn show_system(self) -> bool {
        matches!(self, CursorMode::System | CursorMode::Both)
    }
}

fn parse_offset(v: &str) -> Option<(i32, i32)> {
    let (a, b) = v.split_once(',')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

struct LensState {
    host: HWND,
    lens: HWND,
    deadline: Instant,
    host_w: i32,
    host_h: i32,
    zoom: f32,
    mode: LensMode,
    cursor_mode: CursorMode,
    ticks: u64,
    updates: u64,
    source_ok: u64,
    source_fail: u64,
    last_x: i32,
    last_y: i32,
    host_x: i32,
    host_y: i32,
    src_left: i32,
    src_top: i32,
    src_right: i32,
    src_bottom: i32,
    centered: bool,
    offset_x: i32,
    offset_y: i32,
    center_updates: u64,
    off_center_updates: u64,
    log_count: u64,
    last_logged_centered: Option<bool>,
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
    let moved = pt.x != st.last_x || pt.y != st.last_y;
    if moved || st.ticks == 1 {
        st.last_x = pt.x;
        st.last_y = pt.y;
        st.updates += 1;

        let mut bounds = RECT::default();
        let mut have_bounds = false;
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            // Keep the lens inside the work area; if the cursor is over the
            // taskbar (outside rcWork), clamp to the monitor instead so the
            // cursor stays inside the clamped lens.
            let in_work = pt.x >= mi.rcWork.left
                && pt.x < mi.rcWork.right
                && pt.y >= mi.rcWork.top
                && pt.y < mi.rcWork.bottom;
            bounds = if in_work { mi.rcWork } else { mi.rcMonitor };
            have_bounds = true;
        }

        let (x, y) = match st.mode {
            LensMode::Center => {
                let mut x = pt.x - st.host_w / 2;
                let mut y = pt.y - st.host_h / 2;
                if have_bounds {
                    x = x.max(bounds.left).min(bounds.right - st.host_w);
                    y = y.max(bounds.top).min(bounds.bottom - st.host_h);
                }
                (x, y)
            }
            LensMode::Offset(ox, oy) => {
                let mut x = pt.x + ox;
                let mut y = pt.y + oy;
                if have_bounds {
                    if x + st.host_w > bounds.right {
                        x = pt.x - ox - st.host_w;
                    }
                    if y + st.host_h > bounds.bottom {
                        y = pt.y - oy - st.host_h;
                    }
                    x = x.max(bounds.left).min(bounds.right - st.host_w);
                    y = y.max(bounds.top).min(bounds.bottom - st.host_h);
                }
                (x, y)
            }
        };
        st.host_x = x;
        st.host_y = y;
        let center_x = x + st.host_w / 2;
        let center_y = y + st.host_h / 2;
        st.offset_x = center_x - pt.x;
        st.offset_y = center_y - pt.y;
        st.centered = matches!(st.mode, LensMode::Center) && st.offset_x == 0 && st.offset_y == 0;
        if st.centered {
            st.center_updates += 1;
        } else {
            st.off_center_updates += 1;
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

    let src_w = ((st.host_w as f32 / st.zoom).round() as i32).max(1);
    let src_h = ((st.host_h as f32 / st.zoom).round() as i32).max(1);
    let (left, top) = match st.mode {
        // Anchor the magnified content under the real cursor: the cursor's
        // window-local position q maps back to the same screen point, so when
        // the host is clamped at a screen edge the source shifts by the clamp
        // amount instead of showing off-screen/black areas.
        LensMode::Center => {
            let zoom_x = st.host_w as f32 / src_w as f32;
            let zoom_y = st.host_h as f32 / src_h as f32;
            let qx = (pt.x - st.host_x) as f32;
            let qy = (pt.y - st.host_y) as f32;
            (
                pt.x - (qx / zoom_x).round() as i32,
                pt.y - (qy / zoom_y).round() as i32,
            )
        }
        LensMode::Offset(_, _) => (pt.x - src_w / 2, pt.y - src_h / 2),
    };
    let rect = RECT {
        left,
        top,
        right: left + src_w,
        bottom: top + src_h,
    };
    st.src_left = left;
    st.src_top = top;
    st.src_right = left + src_w;
    st.src_bottom = top + src_h;
    if MagSetWindowSource(st.lens, rect).as_bool() {
        st.source_ok += 1;
    } else {
        st.source_fail += 1;
    }

    let first_log = st.log_count == 0;
    let transition = st.last_logged_centered != Some(st.centered);
    let heartbeat = st.ticks > 0 && st.ticks % 120 == 0;
    if first_log || transition || heartbeat {
        println!(
            "LENS_POS=({},{}) LENS_CENTER=({},{}) LENS_CURSOR=({},{}) LENS_CENTERED={} LENS_CURSOR_OFFSET=({},{}) LENS_SOURCE=({},{},{},{})",
            st.host_x,
            st.host_y,
            st.host_x + st.host_w / 2,
            st.host_y + st.host_h / 2,
            pt.x,
            pt.y,
            st.centered,
            st.offset_x,
            st.offset_y,
            left,
            top,
            left + src_w,
            top + src_h
        );
        st.log_count += 1;
        st.last_logged_centered = Some(st.centered);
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
    // P0 policy: lens stays visible in meeting/screen share by default (no WDA).
    // --exclude opts into WDA_EXCLUDEFROMCAPTURE for comparison; --no-exclude is
    // kept as a legacy alias that also skips WDA (and cancels --exclude).
    let no_exclude_legacy = args.iter().any(|a| a == "--no-exclude");
    let exclude = args.iter().any(|a| a == "--exclude") && !no_exclude_legacy;
    let mode = if args.iter().any(|a| a == "--offset" || a.starts_with("--offset=")) {
        let v = crate::util::arg_value(args, "--offset")
            .ok_or_else(|| boxed_err("--offset requires dx,dy (e.g. --offset 24,24)"))?;
        match parse_offset(&v) {
            Some((dx, dy)) => LensMode::Offset(dx, dy),
            None => {
                return Err(boxed_err(format!(
                    "invalid --offset value '{v}', expected dx,dy (e.g. --offset 24,24)"
                )))
            }
        }
    } else {
        LensMode::Center
    };
    let cursor_mode = match crate::util::arg_value(args, "--cursor-mode").as_deref() {
        None => match mode {
            LensMode::Center => CursorMode::Magnified,
            LensMode::Offset(_, _) => CursorMode::System,
        },
        Some("magnified") => CursorMode::Magnified,
        Some("system") => CursorMode::System,
        Some("both") => CursorMode::Both,
        Some(other) => {
            return Err(boxed_err(format!(
                "invalid --cursor-mode value '{other}', expected magnified|system|both"
            )))
        }
    };
    let mode_offset = match mode {
        LensMode::Offset(dx, dy) => (dx, dy),
        LensMode::Center => (0, 0),
    };
    println!(
        "lens-demo: seconds={seconds:.1} size={host_w}x{host_h} zoom={zoom}x mode={} offset={},{} cursor_mode={} wda_exclude={exclude}",
        mode.label(),
        mode_offset.0,
        mode_offset.1,
        cursor_mode.label()
    );
    println!(
        "LENS_HOST_SIZE={host_w}x{host_h} ZOOM={zoom} LENS_MODE={} LENS_OFFSET=({},{}) LENS_CURSOR_MODE={}",
        mode.label(),
        mode_offset.0,
        mode_offset.1,
        cursor_mode.label()
    );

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
        if exclude {
            match SetWindowDisplayAffinity(host, WDA_EXCLUDEFROMCAPTURE) {
                Ok(()) => println!("WDA_EXCLUDEFROMCAPTURE=ok"),
                Err(e) => println!("WDA_EXCLUDEFROMCAPTURE=failed {}", crate::util::hr_string(&e)),
            }
        } else if no_exclude_legacy {
            println!("WDA_EXCLUDEFROMCAPTURE=skipped (--no-exclude legacy)");
        } else {
            println!("WDA_EXCLUDEFROMCAPTURE=skipped (default)");
        }

        let mut child_style = WS_CHILD | WS_VISIBLE;
        if cursor_mode.show_magnified() {
            child_style |= WINDOW_STYLE(MS_SHOWMAGNIFIEDCURSOR as u32);
        }
        let lens = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            WC_MAGNIFIER,
            w!(""),
            child_style,
            0,
            0,
            host_w,
            host_h,
            Some(host),
            None,
            Some(hinstance),
            None,
        )?;
        println!(
            "LENS_MAGNIFIER_HWND=0x{:X} (class=Magnifier, MS_SHOWMAGNIFIEDCURSOR={})",
            lens.0 as usize,
            cursor_mode.show_magnified()
        );

        let _ = ShowWindow(host, SW_SHOWNOACTIVATE);

        let mut transform = MAGTRANSFORM::default();
        transform.v[0] = zoom;
        transform.v[4] = zoom;
        transform.v[8] = 1.0;
        let transform_ok = MagSetWindowTransform(lens, &mut transform).as_bool();
        println!("MAG_SET_TRANSFORM={transform_ok}");
        let system_cursor_ok = MagShowSystemCursor(cursor_mode.show_system()).as_bool();
        println!(
            "MAG_SHOW_SYSTEM_CURSOR={system_cursor_ok} (system_cursor_visible={} magnified_cursor_in_lens={})",
            cursor_mode.show_system(),
            cursor_mode.show_magnified()
        );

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
                mode,
                cursor_mode,
                ticks: 0,
                updates: 0,
                source_ok: 0,
                source_fail: 0,
                last_x: i32::MIN,
                last_y: i32::MIN,
                host_x: 0,
                host_y: 0,
                src_left: 0,
                src_top: 0,
                src_right: 0,
                src_bottom: 0,
                centered: false,
                offset_x: 0,
                offset_y: 0,
                center_updates: 0,
                off_center_updates: 0,
                log_count: 0,
                last_logged_centered: None,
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
        println!("LENS_MODE={}", st.mode.label());
        println!("LENS_CURSOR_MODE={}", st.cursor_mode.label());
        println!("LENS_UPDATES_CENTERED={}", st.center_updates);
        println!("LENS_UPDATES_OFF_CENTER={}", st.off_center_updates);
        if st.updates > 0 {
            println!(
                "LENS_LAST_POS=({},{}) LENS_LAST_CURSOR=({},{}) LENS_LAST_CENTERED={} LENS_LAST_CURSOR_OFFSET=({},{}) LENS_LAST_SOURCE=({},{},{},{})",
                st.host_x,
                st.host_y,
                st.last_x,
                st.last_y,
                st.centered,
                st.offset_x,
                st.offset_y,
                st.src_left,
                st.src_top,
                st.src_right,
                st.src_bottom
            );
        }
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
        // Restore the unmagnified system cursor before tearing down the
        // magnifier runtime (we may have hidden it for the magnified cursor).
        let restore_ok = MagShowSystemCursor(true).as_bool();
        println!("MAG_SHOW_SYSTEM_CURSOR_RESTORE={restore_ok}");
        let _ = MagUninitialize();
    }
    println!("MAG_UNINITIALIZE=done");
    Ok(())
}
