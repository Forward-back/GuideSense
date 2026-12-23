use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::core::{factory, Ref, Result};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::{MonitorFromPoint, HMONITOR, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;

use crate::util::{
    arg_value, create_rt_graphics, hr_string, interval_stats, seconds_arg, surface_to_bgra,
    write_bmp, RtGraphics, SendSync,
};

pub fn primary_monitor() -> HMONITOR {
    unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) }
}

pub fn create_monitor_item(hmon: HMONITOR) -> Result<GraphicsCaptureItem> {
    unsafe {
        let interop: IGraphicsCaptureItemInterop =
            factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        interop.CreateForMonitor::<GraphicsCaptureItem>(hmon)
    }
}

pub struct MonitorCapture {
    pub _item: GraphicsCaptureItem,
    pub pool: Direct3D11CaptureFramePool,
    pub session: GraphicsCaptureSession,
    pub width: i32,
    pub height: i32,
}

pub fn create_monitor_capture(
    gfx: &RtGraphics,
    hmon: HMONITOR,
    buffers: i32,
) -> Result<MonitorCapture> {
    let item = create_monitor_item(hmon)?;
    let size = item.Size()?;
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &gfx.rt_device,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        buffers,
        size,
    )?;
    let session = pool.CreateCaptureSession(&item)?;
    Ok(MonitorCapture {
        _item: item,
        pool,
        session,
        width: size.Width,
        height: size.Height,
    })
}

struct FrameEvent {
    at: Instant,
    snapshot: Option<std::result::Result<(u32, u32, Vec<u8>), String>>,
}

pub fn run(args: &[String]) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let seconds = seconds_arg(args, 5.0);
    let out_dir = arg_value(args, "--out").unwrap_or_else(|| "out".to_string());
    let adapter_index = arg_value(args, "--adapter").and_then(|v| v.parse::<u32>().ok());
    let buffers = arg_value(args, "--buffers")
        .and_then(|v| v.parse::<i32>().ok())
        .filter(|n| (1..=16).contains(n))
        .unwrap_or(2);
    let cursor_capture = args.iter().any(|a| a == "--cursor");
    println!(
        "capture-probe: seconds={seconds:.1} out_dir={out_dir} adapter={} buffers={buffers} cursor_capture={cursor_capture}",
        match adapter_index {
            Some(i) => i.to_string(),
            None => "default".to_string(),
        }
    );

    let gfx = create_rt_graphics(adapter_index)?;
    println!("D3D11_DEVICE=ok");

    let hmon = primary_monitor();
    let cap = create_monitor_capture(&gfx, hmon, buffers)?;
    println!("WGC_ITEM=ok size={}x{}", cap.width, cap.height);

    cap.session.SetIsCursorCaptureEnabled(cursor_capture)?;
    let cursor_enabled = cap.session.IsCursorCaptureEnabled().unwrap_or(true);
    println!("CURSOR_CAPTURE_ENABLED={cursor_enabled}");
    match cap.session.SetIsBorderRequired(false) {
        Ok(()) => println!("BORDER_REQUIRED=false (accepted)"),
        Err(e) => println!("BORDER_REQUIRED_REQUEST=false failed: {}", hr_string(&e)),
    }

    let (tx, rx) = mpsc::channel::<FrameEvent>();
    let snap_taken = Arc::new(AtomicBool::new(false));
    let device = SendSync(gfx.device.clone());
    let context = SendSync(gfx.context.clone());
    let tx_handler = tx.clone();
    let handler = TypedEventHandler::new(
        move |sender: Ref<Direct3D11CaptureFramePool>, _args: Ref<windows::core::IInspectable>| {
            let pool = sender.ok()?;
            let frame = match pool.TryGetNextFrame() {
                Ok(f) => f,
                Err(_) => return Ok(()),
            };
            let at = Instant::now();
            let snapshot = if !snap_taken.swap(true, Ordering::SeqCst) {
                Some(match frame.Surface() {
                    Ok(surface) => surface_to_bgra(&device, &context, &surface)
                        .map_err(|e| hr_string(&e)),
                    Err(e) => Err(hr_string(&e)),
                })
            } else {
                None
            };
            let _ = tx_handler.send(FrameEvent { at, snapshot });
            let _ = frame.Close();
            Ok(())
        },
    );
    let token = cap.pool.FrameArrived(&handler)?;

    let start = Instant::now();
    cap.session.StartCapture()?;
    println!("CAPTURE_STARTED=ok");

    let deadline = start + Duration::from_secs_f64(seconds);
    let mut frame_times: Vec<Instant> = Vec::new();
    let mut snapshot: Option<std::result::Result<(u32, u32, Vec<u8>), String>> = None;
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        match rx.recv_timeout(deadline - now) {
            Ok(ev) => {
                frame_times.push(ev.at);
                if let Some(s) = ev.snapshot {
                    snapshot = Some(s);
                }
            }
            Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let elapsed = start.elapsed();

    let _ = cap.pool.RemoveFrameArrived(token);
    let _ = cap.session.Close();
    let _ = cap.pool.Close();
    drop(rx);
    drop(tx);

    let mut intervals_ms: Vec<f64> = Vec::new();
    for w in frame_times.windows(2) {
        intervals_ms.push(w[1].duration_since(w[0]).as_secs_f64() * 1000.0);
    }
    let stats = interval_stats(&intervals_ms);
    let fps = if elapsed.as_secs_f64() > 0.0 {
        frame_times.len() as f64 / elapsed.as_secs_f64()
    } else {
        0.0
    };
    let first_frame_ms = frame_times
        .first()
        .map(|t| t.saturating_duration_since(start).as_secs_f64() * 1000.0);

    println!("FRAME_SIZE={}x{}", cap.width, cap.height);
    println!("ELAPSED_S={:.3}", elapsed.as_secs_f64());
    println!("FRAME_COUNT={}", frame_times.len());
    println!("FPS_ACTUAL={fps:.2}");
    match first_frame_ms {
        Some(ms) => println!("FIRST_FRAME_MS={ms:.2}"),
        None => println!("FIRST_FRAME_MS=none"),
    }
    println!(
        "FRAME_INTERVAL_MS min={:.2} avg={:.2} p95={:.2} max={:.2} (n={})",
        stats.min_ms, stats.avg_ms, stats.p95_ms, stats.max_ms, stats.count
    );

    match snapshot {
        Some(Ok((w, h, pixels))) => {
            let dir = std::path::Path::new(&out_dir);
            std::fs::create_dir_all(dir)?;
            let path = dir.join("capture-probe-first-frame.bmp");
            write_bmp(&path, w, h, &pixels)?;
            println!("SNAPSHOT_BMP={} ({w}x{h}, {} bytes)", path.display(), pixels.len());
        }
        Some(Err(e)) => println!("SNAPSHOT_BMP=skipped ({e})"),
        None => println!("SNAPSHOT_BMP=skipped (no frame received)"),
    }

    let ok = frame_times.len() >= 100;
    println!("CAPTURE_PROBE_RESULT={}", if ok { "PASS" } else { "FAIL" });
    Ok(())
}
