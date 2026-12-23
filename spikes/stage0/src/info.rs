use windows::core::{Interface, PCWSTR};
use windows::Graphics::Capture::GraphicsCaptureSession;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW, HMONITOR, DEVMODEW,
    ENUM_CURRENT_SETTINGS, HDC, MONITORINFO, MONITORINFOEXW,
};
use windows::Win32::System::Registry::{
    RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;

use crate::capture::{create_monitor_capture, primary_monitor};
use crate::excl::IDisplayGraphicsCaptureSession;
use crate::util::{create_rt_graphics, from_wide, hr_string, wide};

const CV_SUBKEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
const MIN_EXCLUSION_BUILD: (u32, u32) = (26100, 8038);

fn reg_string(value: &str) -> Option<String> {
    let sub = wide(CV_SUBKEY);
    let val = wide(value);
    unsafe {
        let mut size = 0u32;
        let rc = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(sub.as_ptr()),
            PCWSTR(val.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        );
        if rc.0 != 0 || size == 0 {
            return None;
        }
        let mut buf = vec![0u16; size as usize / 2 + 1];
        let rc = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(sub.as_ptr()),
            PCWSTR(val.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as _),
            Some(&mut size),
        );
        if rc.0 != 0 {
            return None;
        }
        Some(from_wide(&buf))
    }
}

fn reg_dword(value: &str) -> Option<u32> {
    let sub = wide(CV_SUBKEY);
    let val = wide(value);
    unsafe {
        let mut data = 0u32;
        let mut size = 4u32;
        let rc = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(sub.as_ptr()),
            PCWSTR(val.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as _),
            Some(&mut size),
        );
        if rc.0 != 0 {
            return None;
        }
        Some(data)
    }
}

struct MonitorRecord {
    name: String,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    primary: bool,
    dpi_x: Option<u32>,
    dpi_y: Option<u32>,
    mode: Option<(u32, u32, u32)>,
}

unsafe extern "system" fn enum_mon(
    hmon: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::core::BOOL {
    let list = &mut *(lparam.0 as *mut Vec<HMONITOR>);
    list.push(hmon);
    windows::core::BOOL(1)
}

fn enumerate_monitors() -> Vec<MonitorRecord> {
    let mut handles: Vec<HMONITOR> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(enum_mon),
            windows::Win32::Foundation::LPARAM(&mut handles as *mut _ as isize),
        );
    }
    let mut out = Vec::new();
    for hmon in handles {
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        let ok = unsafe { GetMonitorInfoW(hmon, &mut mi.monitorInfo as *mut MONITORINFO).as_bool() };
        let (name, left, top, width, height, primary) = if ok {
            let r = mi.monitorInfo.rcMonitor;
            (
                from_wide(&mi.szDevice),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                (mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0,
            )
        } else {
            (String::from("<unknown>"), 0, 0, 0, 0, false)
        };
        let mut dpi_x = 0u32;
        let mut dpi_y = 0u32;
        let dpi_ok = unsafe {
            GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
        };
        let mode = unsafe {
            let mut dm = DEVMODEW::default();
            dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
            let dev_ptr = if ok {
                mi.szDevice.as_ptr()
            } else {
                std::ptr::null()
            };
            if EnumDisplaySettingsW(PCWSTR(dev_ptr), ENUM_CURRENT_SETTINGS, &mut dm).as_bool() {
                Some((dm.dmPelsWidth, dm.dmPelsHeight, dm.dmDisplayFrequency))
            } else {
                None
            }
        };
        out.push(MonitorRecord {
            name,
            left,
            top,
            width,
            height,
            primary,
            dpi_x: dpi_ok.then_some(dpi_x),
            dpi_y: dpi_ok.then_some(dpi_y),
            mode,
        });
    }
    out
}

fn enumerate_adapters() -> Vec<String> {
    let mut lines = Vec::new();
    unsafe {
        let factory: windows::core::Result<IDXGIFactory1> = CreateDXGIFactory1();
        let factory = match factory {
            Ok(f) => f,
            Err(e) => {
                lines.push(format!("GPU_ENUM_ERROR={}", hr_string(&e)));
                return lines;
            }
        };
        let mut i = 0u32;
        loop {
            match factory.EnumAdapters1(i) {
                Ok(adapter) => {
                    match adapter.GetDesc1() {
                        Ok(desc) => {
                            let software = (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0;
                            lines.push(format!(
                                "GPU[{i}] name=\"{}\" vendor=0x{:04X} device=0x{:04X} vram_mb={} dedicated_sys_mb={} shared_mb={} software={software}",
                                from_wide(&desc.Description),
                                desc.VendorId,
                                desc.DeviceId,
                                desc.DedicatedVideoMemory / (1024 * 1024),
                                desc.DedicatedSystemMemory / (1024 * 1024),
                                desc.SharedSystemMemory / (1024 * 1024),
                            ));
                            let mut o = 0u32;
                            while let Ok(output) = adapter.EnumOutputs(o) {
                                if let Ok(odesc) = output.GetDesc() {
                                    let r = odesc.DesktopCoordinates;
                                    lines.push(format!(
                                        "GPU[{i}].OUTPUT[{o}] name=\"{}\" attached={} rect=({}, {}) {}x{}",
                                        from_wide(&odesc.DeviceName),
                                        odesc.AttachedToDesktop.as_bool(),
                                        r.left,
                                        r.top,
                                        r.right - r.left,
                                        r.bottom - r.top
                                    ));
                                }
                                o += 1;
                            }
                        }
                        Err(e) => lines.push(format!("GPU[{i}] desc_error={}", hr_string(&e))),
                    }
                }
                Err(_) => break,
            }
            i += 1;
            if i > 64 {
                break;
            }
        }
    }
    lines
}

pub fn run(_args: &[String]) -> std::result::Result<(), Box<dyn std::error::Error>> {
    // OS version from registry (ProductName is a legacy field on Windows 11).
    let product = reg_string("ProductName").unwrap_or_else(|| "?".into());
    let edition = reg_string("EditionID").unwrap_or_else(|| "?".into());
    let display_version = reg_string("DisplayVersion").unwrap_or_else(|| "?".into());
    let build_str = reg_string("CurrentBuildNumber").unwrap_or_else(|| "0".into());
    let major = reg_dword("CurrentMajorVersionNumber");
    let minor = reg_dword("CurrentMinorVersionNumber");
    let ubr = reg_dword("UBR").unwrap_or(0);
    let build: u32 = build_str.parse().unwrap_or(0);
    let below_min = (build, ubr) < MIN_EXCLUSION_BUILD;
    println!("WINDOWS_PRODUCT={product} ({edition})");
    println!("WINDOWS_DISPLAY_VERSION={display_version}");
    println!(
        "WINDOWS_VERSION={}.{}.{}.{}",
        major.unwrap_or(0),
        minor.unwrap_or(0),
        build,
        ubr
    );
    println!("WINDOWS_PRODUCTNAME_NOTE=registry ProductName may read Windows 10 on Windows 11");
    println!(
        "OS_BUILD_BELOW_{}_{:04}={below_min}",
        MIN_EXCLUSION_BUILD.0, MIN_EXCLUSION_BUILD.1
    );

    println!("--- displays ---");
    let monitors = enumerate_monitors();
    if monitors.is_empty() {
        println!("DISPLAY_COUNT=0");
    } else {
        println!("DISPLAY_COUNT={}", monitors.len());
    }
    for (i, m) in monitors.iter().enumerate() {
        let scale = m
            .dpi_x
            .map(|d| format!("{:.2}", d as f64 / 96.0))
            .unwrap_or_else(|| "?".into());
        let dpi = match (m.dpi_x, m.dpi_y) {
            (Some(x), Some(y)) => format!("{x}x{y}"),
            _ => "?".into(),
        };
        let mode = match m.mode {
            Some((w, h, hz)) => format!("{w}x{h}@{hz}Hz"),
            None => "?".into(),
        };
        let primary = if m.primary { " (primary)" } else { "" };
        println!(
            "DISPLAY[{i}] name=\"{}\"{} rect=({}, {}) {}x{} mode={} dpi={} scale={}x",
            m.name, primary, m.left, m.top, m.width, m.height, mode, dpi, scale
        );
    }

    println!("--- gpus ---");
    for line in enumerate_adapters() {
        println!("{line}");
    }

    println!("--- wgc probe ---");
    let wgc_supported = GraphicsCaptureSession::IsSupported();
    match &wgc_supported {
        Ok(v) => println!("WGC_IS_SUPPORTED={v}"),
        Err(e) => println!("WGC_IS_SUPPORTED=query_failed {}", hr_string(e)),
    }

    let gfx = match create_rt_graphics(None) {
        Ok(g) => g,
        Err(e) => {
            println!("D3D11_DEVICE=failed {}", hr_string(&e));
            println!("WGC_MONITOR_CAPTURE=skipped (no D3D11 device)");
            println!("DISPLAY_CAPTURE_EXCLUSION=not_probed");
            return Ok(());
        }
    };
    println!("D3D11_DEVICE=ok");

    let hmon = primary_monitor();
    let cap = match create_monitor_capture(&gfx, hmon, 2) {
        Ok(c) => c,
        Err(e) => {
            println!("WGC_MONITOR_CAPTURE=failed {}", hr_string(&e));
            println!("DISPLAY_CAPTURE_EXCLUSION=not_probed (no capture session)");
            return Ok(());
        }
    };
    println!(
        "WGC_MONITOR_ITEM=ok size={}x{}",
        cap.width, cap.height
    );
    println!("WGC_SESSION=ok (Direct3D11CaptureFramePool + CreateCaptureSession)");

    // Runtime probe for IDisplayGraphicsCaptureSession (IID bb91f61b-218a-587d-8580-2701a74c0525).
    let qi: windows::core::Result<IDisplayGraphicsCaptureSession> = cap.session.cast();
    match qi {
        Ok(_) => {
            println!("DISPLAY_CAPTURE_EXCLUSION=supported");
            println!(
                "DISPLAY_CAPTURE_EXCLUSION_REASON=QueryInterface succeeded (IID bb91f61b-218a-587d-8580-2701a74c0525)"
            );
            println!("DISPLAY_CAPTURE_EXCLUSION_PROBE=runtime_qi_ok");
        }
        Err(e) => {
            let is_ni = e.code() == windows::Win32::Foundation::E_NOINTERFACE;
            println!("DISPLAY_CAPTURE_EXCLUSION=unsupported");
            println!(
                "DISPLAY_CAPTURE_EXCLUSION_REASON=QueryInterface(IID bb91f61b-218a-587d-8580-2701a74c0525) failed: {}{}",
                hr_string(&e),
                if is_ni { " [E_NOINTERFACE]" } else { "" }
            );
            if below_min {
                println!("OS_BUILD_BELOW_MIN=os_build_below_26100.8038");
            }
            println!("DISPLAY_CAPTURE_EXCLUSION_PROBE=runtime_qi_attempted");
        }
    }

    let _ = cap.session.Close();
    let _ = cap.pool.Close();
    Ok(())
}
