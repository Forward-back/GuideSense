mod capture;
mod excl;
mod info;
mod ipc;
mod lens;
mod overlay;
mod track;
mod util;
mod wincap;
mod zoommath;

use std::process::ExitCode;

use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

fn print_help() {
    println!("guidesense-stage0-spike <command> [options]");
    println!();
    println!("Commands:");
    println!("  info                     OS build, displays, DPI, GPUs, WGC + exclusion API probe");
    println!("  capture-probe [--seconds 5] [--out out]");
    println!("                           WGC monitor capture benchmark (frame timing + first-frame BMP)");
    println!("  lens-demo [--seconds 8] [--zoom 2] [--offset dx,dy] [--cursor-mode magnified|system|both]");
    println!("                           Magnification API WC_MAGNIFIER lens centered on the cursor by default");
    println!("  overlay-demo [--seconds 8]");
    println!("                           Topmost click-through overlay with cursor ring / click ripples");
    println!("  window-capture-demo [--seconds 8] [--window-title <title>]");
    println!("                           WGC CreateForWindow + D3D11 scaled render into a topmost viewer");
    println!("  zoom-math                S-6 cursor-anchored zoom state machine + spring simulation (60/120Hz)");
    println!("  track-probe [--no-wgc]   S-8 template tracking core + synthetic benchmark (+ WGC window observation)");
    println!("  ipc-bench                S-7 named-pipe handshake, RTT/throughput, crash-recovery fault injection");
    println!("  ipc-server               Internal child mode for ipc-bench (pipe name/token via env)");
    println!("  help                     Show this help");
}

fn main() -> ExitCode {
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        // 1 ms timer resolution so SetTimer(16ms)/sleep stay smooth (undone on exit).
        let _ = windows::Win32::Media::timeBeginPeriod(1);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("");
    let result: Result<(), Box<dyn std::error::Error>> = match cmd {
        "info" => info::run(&args),
        "capture-probe" => capture::run(&args),
        "lens-demo" => lens::run(&args),
        "overlay-demo" => overlay::run(&args),
        "window-capture-demo" => wincap::run(&args),
        "zoom-math" => zoommath::run(&args),
        "track-probe" => track::run(&args),
        "ipc-bench" => ipc::run(&args),
        "ipc-server" => ipc::server_main(),
        "help" | "-h" | "--help" | "" => {
            print_help();
            Ok(())
        }
        other => {
            eprintln!("unknown command: {other}");
            print_help();
            return ExitCode::from(2);
        }
    };
    unsafe {
        let _ = windows::Win32::Media::timeEndPeriod(1);
    }
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ERROR: {e}");
            ExitCode::FAILURE
        }
    }
}
