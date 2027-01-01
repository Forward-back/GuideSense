//! 分层窗口类的一次性注册与窗口过程（批 5C C2 自 [`crate::layerwin`] 拆出）。
//!
//! 拆出来的唯一理由是 500 行上限（`AGENTS.md` 开发约定「超 500 行文件触及即拆」），
//! 不是想给 `LayerWin` 加接缝：类名、窗口过程、注册状态三样天然是一件事——
//! 窗口过程只在注册那一刻被写进 `WNDCLASSEXW`，注册状态又决定「能不能建窗」，
//! 分开两处就会各说各话。窗口对象的其余机械（DIB、提交、尺寸）留在 [`crate::layerwin`]。
//!
//! 不变口径（细节见 [`crate::layerwin`] 模块头）：
//! - 类只注册一次，结果存 `OnceLock`；同进程重复注册（特效线程重启）拿到
//!   `ERROR_CLASS_ALREADY_EXISTS`(1410) 按成功处理，否则线程一重启层就再也建不出来。
//! - 窗口过程回 `WM_NCHITTEST → HTTRANSPARENT`、`WM_MOUSEACTIVATE → MA_NOACTIVATE`：
//!   层不吃输入、不抢焦点。样式位（`WS_EX_TRANSPARENT|NOACTIVATE`）已经挡掉大部分路径，
//!   这两条是兜底——Chromium 侧的频闪教训见 `docs/04-进度记录.md` 批 1 段。
//! - 不投 `PostQuitMessage`：退出由调用方的 stop 标志驱动，消息泵只负责排干队列。

use std::sync::OnceLock;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::HBRUSH;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, LoadCursorW, RegisterClassExW, CS_HREDRAW, CS_VREDRAW, IDC_ARROW, WNDCLASSEXW,
};

use crate::layerwin::last_error_code;

/// 两类层共用的窗口类名（独立于透镜类，互不影响注册状态）。
pub(crate) const LAYER_CLASS_NAME: PCWSTR = w!("GuideSenseFxLayer");

/// 同进程重复注册（重启特效线程时类还在）＝成功，不是失败。
const ERROR_CLASS_ALREADY_EXISTS: u32 = 1410;

/// 类注册结果只判一次；`Err(code)` 为 Win32 错误码。
static CLASS_STATE: OnceLock<Result<(), u32>> = OnceLock::new();

/// 注册（或复用已注册的）层窗口类。返回 `Err(code)` 时调用方不得建窗。
pub(crate) fn register_layer_class() -> Result<(), u32> {
    // `get_or_init` 给的是 `&Result`，注册只在进程内发生一次，克隆成本为零。
    CLASS_STATE.get_or_init(|| {
        // SAFETY: `IDC_ARROW` 是系统预定义光标的 MAKEINTRESOURCE 值（与 `lens.rs:847`、
        // `stage.rs:373` 同一写法）——传字符串名 `"IDC_ARROW"` 不是合法资源名，会直接失败
        // （批 5B OCR 实测踩过）。光标加载失败不阻断注册：退默认光标，这类层不吃光标形状。
        let (cursor, instance) = unsafe {
            let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
            match GetModuleHandleW(None) {
                Ok(h) => (cursor, h),
                Err(e) => return Err(e.code().0 as u32),
            }
        };
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(layer_wndproc),
            hInstance: instance.into(),
            hCursor: cursor,
            hbrBackground: HBRUSH::default(),
            lpszClassName: LAYER_CLASS_NAME,
            ..Default::default()
        };
        // SAFETY: `lpfnWndProc` 为无状态 extern "system" 函数；`lpszClassName` 指向静态字符串；
        // `wc` 在调用期内有效。
        let atom = unsafe { RegisterClassExW(&wc) };
        if atom == 0 {
            let code = last_error_code();
            if code == ERROR_CLASS_ALREADY_EXISTS {
                return Ok(());
            }
            return Err(code);
        }
        Ok(())
    }).clone()
}

unsafe extern "system" fn layer_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    const WM_MOUSEACTIVATE: u32 = 0x0021;
    const WM_NCHITTEST: u32 = 0x0084;
    const MA_NOACTIVATE: isize = 3;
    const HTTRANSPARENT: isize = -1;
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE),
        WM_NCHITTEST => LRESULT(HTTRANSPARENT),
        // SAFETY: 默认处理对本类消息集是安全的；参数原样转发。
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
