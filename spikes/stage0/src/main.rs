mod capture;
mod excl;
mod info;
mod lens;
mod overlay;
mod util;
mod wincap;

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
