//! 批 5B：光标特效层——一块跟着光标走的 32 位 per-pixel alpha layered 窗口。
//!
//! 形状真相源在 [`crate::fxpaint`]（纯计算、可单测、无 Win32）；本文件只做 Win32 侧：
//! 建窗、建 top-down 32bpp DIB、把算好的预乘 BGRA 位图 `UpdateLayeredWindow(ULW_ALPHA)` 贴上去。
//! 口径（owner 第六轮问答卡，见 `docs/04-进度记录.md` 批 5B 段）：
//! - **必须 per-pixel alpha，不用色键**：特效盖在真实演示内容上，任何固定键色都会在内容
//!   恰好同色时漏形（把白色环键掉就会在白板/白底 PPT 上打穿）。`AC_SRC_ALPHA` + 预乘像素
//!   由 DWM 直接合成，无二次键控开销。
//! - 层不吃输入、不抢焦点：`WS_EX_TRANSPARENT` 让命中测试透传，`WS_EX_NOACTIVATE` 不夺焦点，
//!   `WS_EX_TOOLWINDOW` 不进 Alt+Tab 与窗口列表（讲解时被切到特效窗是事故），`WS_EX_TOPMOST`
//!   压在内容之上；窗口过程另回 `WM_NCHITTEST→HTTRANSPARENT`、`WM_MOUSEACTIVATE→MA_NOACTIVATE`。
//! - 不设 `WDA_EXCLUDEFROMCAPTURE`：与 [`crate::lens`] 同口径——FR-06 的高亮环是「给观众看」的
//!   能力，把自己从捕获里排除等于把功能关掉。
//! - 层尺寸由调用方按当前参数算好（[`crate::fxpaint::side_logical`] × DPI 并夹上限），
//!   只在半径/倍率变化时重建 DIB；位置每拍随光标更新——`UpdateLayeredWindow` 的 `ptDst`
//!   同时完成移动与更新，不需要额外 `SetWindowPos`。
//! - 左键按下沿在此探测：`GetAsyncKeyState(VK_LBUTTON)` 每拍采样做上升沿。鼠标钩子里
//!   不下发 LBUTTON（`gs-sidecar/src/input.rs` 只管 RBUTTON/XBUTTON/滚轮），故本批不改协议、
//!   不碰热路径；采样延迟 ≤ 一个节拍（16ms），满足 FR-06「按下到波纹出现 ≤50ms」。
//!
//! 线程约束：同 [`crate::lens::Lens`]——窗口与位图属创建线程，`open/resize/paint_at/hide/close`
//! 必须在特效线程内调用。类注册结果只判一次（`OnceLock`），失败不重试成风暴。

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, BLENDFUNCTION, HBITMAP,
    HDC, HGDIOBJ, RGBQUAD,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_LBUTTON;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, LoadCursorW, RegisterClassExW, ShowWindow,
    UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, IDC_ARROW, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA,
    WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::fxpaint::{paint, PaintParams};

/// 特效层窗口类名（独立于透镜类，互不影响注册状态）。
const FX_CLASS_NAME: PCWSTR = w!("GuideSenseFxLayer");
/// 层边长下限：小于此值连最小的环都放不下，且 `CreateDIBSection` 收到 0 宽会直接失败。
const SIDE_MIN: u32 = 16;
/// 层边长上限（物理像素）：防误配半径把层撑到显存/桌面坐标异常的量级。
const SIDE_MAX: u32 = 4096;
/// 类注册结果只判一次；`Err(code)` 为 Win32 错误码。
static CLASS_STATE: OnceLock<Result<(), u32>> = OnceLock::new();

/// 特效层的一次不可用原因：`code` 为 Win32 错误码（0 = 非 OS 返回值，只读 `why`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FxError {
    pub code: u32,
    pub why: &'static str,
}

impl FxError {
    /// 取当前线程 `GetLastError`（仅在 API 返回失败后立即调用才准确）。
    fn last(why: &'static str) -> Self {
        Self { code: last_error_code(), why }
    }
    fn of(err: windows::core::Error, why: &'static str) -> Self {
        Self { code: err.code().0 as u32, why }
    }
    fn zero(why: &'static str) -> Self {
        Self { code: 0, why }
    }
}

impl std::fmt::Display for FxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.code == 0 {
            write!(f, "{}", self.why)
        } else {
            write!(f, "{}（Win32 错误码 {}）", self.why, self.code)
        }
    }
}

fn last_error_code() -> u32 {
    windows::core::Error::from_thread().code().0 as u32
}

/// 特效层宿主窗口 + 配套 DIB。`Drop` 按 GDI 引用计数顺序回收（选回旧对象→删位图→删 DC→毁窗）。
pub struct FxLayer {
    hwnd: HWND,
    mem_dc: HDC,
    bitmap: HBITMAP,
    /// `SelectObject` 返回的原对象，Drop 时选回，避免删除仍被 DC 选中的位图。
    saved: Option<HGDIOBJ>,
    bits: *mut c_void,
    side: u32,
    /// CPU 侧预乘 BGRA 缓冲（`fxpaint::paint` 的目标），每帧整体拷进 DIB。
    buffer: Vec<u8>,
    shown: bool,
    last_error: Option<FxError>,
}

// **刻意不写 `unsafe impl Send`**：HWND 与位图只在创建线程使用（见模块头线程约束），
// `FxLayer` 全程留在特效线程闭包内，跨线程传的是 `Arc<FxShared>` 而非本类型。留着
// 一个用不上的 `Send` 声明，等于给后来人开了绕过线程亲和契约的口子（OCR 批 5B 中危 7）。

impl FxLayer {
    /// 建层（`side_phys` 为期望的层边长，物理像素，内部夹到 [`SIDE_MIN`..=`SIDE_MAX`]）。
    pub fn open(side_phys: u32) -> Result<Self, FxError> {
        let side = clamp_side(side_phys);
        if let Err(code) = CLASS_STATE.get_or_init(|| register_fx_class()) {
            return Err(FxError { code: *code, why: "特效层窗口类注册失败" });
        }
        // SAFETY: 类已注册（`CLASS_STATE` 为 Ok）；字符串为静态宽字符；不传父窗/菜单/实例。
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW
                    | WS_EX_TOPMOST,
                FX_CLASS_NAME,
                w!("GuideSense 光标特效"),
                WS_POPUP,
                0,
                0,
                side as i32,
                side as i32,
                None,
                None,
                None,
                None,
            )
        }
        .map_err(|e| FxError::of(e, "特效层窗口创建失败"))?;
        // SAFETY: 传 None 表示由系统创建兼容 DC，返回值有效性由 is_invalid 判定。
        let mem_dc = unsafe { CreateCompatibleDC(None) };
        if mem_dc.is_invalid() {
            // SAFETY: hwnd 刚创建，销毁不破坏他人状态；失败路径必须回收，否则每重试漏一个窗口。
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return Err(FxError::last("特效层兼容 DC 创建失败"));
        }
        match Self::build(hwnd, mem_dc, side) {
            Ok(this) => Ok(this),
            Err(e) => {
                unsafe {
                    let _ = DeleteDC(mem_dc);
                    let _ = DestroyWindow(hwnd);
                }
                Err(e)
            }
        }
    }

    /// 在已备好的 DC 上建位图并选入（`open` 与 `resize` 共用，失败不留半初始化状态）。
    fn build(hwnd: HWND, mem_dc: HDC, side: u32) -> Result<Self, FxError> {
        let (bitmap, bits) = create_dib(mem_dc, side)?;
        // SAFETY: bitmap 是刚建好的 DIB 句柄；DC 有效；返回值即原选中对象（可能是占位刷）。
        let saved = unsafe { SelectObject(mem_dc, bitmap.into()) };
        let saved = if saved.is_invalid() { None } else { Some(saved) };
        Ok(Self {
            hwnd,
            mem_dc,
            bitmap,
            saved,
            bits,
            side,
            buffer: vec![0u8; (side as usize) * (side as usize) * 4],
            shown: false,
            last_error: None,
        })
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// 当前层边长（物理像素）；0 表示位图已失效。
    pub fn side(&self) -> u32 {
        self.side
    }

    pub fn is_shown(&self) -> bool {
        self.shown
    }

    /// 最近一次失败原因（成功后不改写，供 `status()` 显示降级说明）。
    pub fn last_error(&self) -> Option<FxError> {
        self.last_error
    }

    /// 重建位图尺寸（半径/DPI 变化时）。同尺寸直接返回，避免每拍重建 GDI 对象。
    pub fn resize(&mut self, side_phys: u32) -> Result<(), FxError> {
        let side = clamp_side(side_phys);
        if side == self.side && self.side > 0 {
            return Ok(());
        }
        // SAFETY: 先把原对象选回，才能删除当前位图（GDI 不允许删除仍被 DC 选中的对象）。
        if let Some(saved) = self.saved.take() {
            unsafe {
                SelectObject(self.mem_dc, saved);
            }
        }
        if self.side > 0 {
            // SAFETY: 该位图由本结构创建且已脱离 DC。
            unsafe {
                let _ = DeleteObject(self.bitmap.into());
            }
        }
        let (bitmap, bits) = match create_dib(self.mem_dc, side) {
            Ok(pair) => pair,
            Err(e) => {
                // 旧位图已删：置为未就绪，本拍跳过，下一拍由调用方重试（不销毁窗口）。
                self.bits = std::ptr::null_mut();
                self.side = 0;
                self.buffer = Vec::new();
                self.last_error = Some(e);
                return Err(e);
            }
        };
        // SAFETY: 新位图选入自有 DC；saved 已在上面取回并重置。
        let saved = unsafe { SelectObject(self.mem_dc, bitmap.into()) };
        self.saved = if saved.is_invalid() { None } else { Some(saved) };
        self.bitmap = bitmap;
        self.bits = bits;
        self.side = side;
        self.buffer = vec![0u8; (side as usize) * (side as usize) * 4];
        self.last_error = None;
        Ok(())
    }

    /// 算一帧并贴到 `cursor`（层中心对准光标）。返回绘制的像素数（0 = 本拍全透明）。
    pub fn paint_at(&mut self, cursor: (i32, i32), params: &PaintParams) -> Result<u32, FxError> {
        if self.side == 0 || self.bits.is_null() {
            let e = FxError::zero("特效层位图未就绪");
            self.last_error = Some(e);
            return Err(e);
        }
        let n = paint(&mut self.buffer, self.side, self.side, params);
        // SAFETY: `bits` 与 `buffer` 同为 side*side*4 字节（同由 `side` 决定），位图存活期由
        // 本结构独占，且此处只写不读、不越界（len 取自 buffer 自身）。
        unsafe {
            std::ptr::copy_nonoverlapping(
                self.buffer.as_ptr(),
                self.bits as *mut u8,
                self.buffer.len(),
            );
        }
        let dest = POINT { x: cursor.0 - self.side as i32 / 2, y: cursor.1 - self.side as i32 / 2 };
        let src = POINT { x: 0, y: 0 };
        let size = SIZE { cx: self.side as i32, cy: self.side as i32 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: mem_dc 当前选中的就是 bits 所属位图；POINT/SIZE/BLENDFUNCTION 均为栈上
        // 平凡值，调用期内有效；像素已是预乘 BGRA（`fxpaint` 保证 rgb<=alpha），符合 AC_SRC_ALPHA 约定。
        let r = unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&dest),
                Some(&size),
                Some(self.mem_dc),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        };
        if let Err(e) = r {
            self.last_error = Some(FxError::of(e, "UpdateLayeredWindow 失败"));
            return Err(self.last_error.unwrap());
        }
        if !self.shown {
            // SAFETY: hwnd 有效；SW_SHOWNOACTIVATE 上屏不夺前台焦点。
            unsafe {
                // 返回值是「窗口是否因此变为可见」，本层不依赖它（可见性由 self.shown 记账）。
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
            self.shown = true;
        }
        Ok(n)
    }

    /// 隐藏层（特效关闭/空闲时）：窗口与位图保留，下一拍可直接复画，避免反复建 GDI 对象。
    pub fn hide(&mut self) {
        if self.shown {
            // SAFETY: hwnd 有效。
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.shown = false;
        }
    }

    /// 立即销毁（`Drop` 的显式版）。
    pub fn close(mut self) {
        self.destroy_inner();
    }

    fn destroy_inner(&mut self) {
        // SAFETY: 顺序固定——选回原对象 → 删位图 → 删 DC → 毁窗；每步都以「本结构是否为未就绪」
        // 判空，重复调用（close 后 Drop）不会二次删除。
        unsafe {
            if let Some(saved) = self.saved.take() {
                SelectObject(self.mem_dc, saved);
            }
            if self.side > 0 && !self.bitmap.is_invalid() {
                let _ = DeleteObject(self.bitmap.into());
            }
            if !self.mem_dc.is_invalid() {
                let _ = DeleteDC(self.mem_dc);
            }
            if !self.hwnd.is_invalid() && !self.hwnd.0.is_null() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
        self.mem_dc = HDC::default();
        self.bitmap = HBITMAP::default();
        self.bits = std::ptr::null_mut();
        self.side = 0;
        self.buffer = Vec::new();
        self.hwnd = HWND::default();
        self.shown = false;
    }
}

impl Drop for FxLayer {
    fn drop(&mut self) {
        self.destroy_inner();
    }
}

/// 左键当前是否按下（`GetAsyncKeyState` 高位 0x8000 = 正按下）。特效线程每拍采样做上升沿。
pub fn left_button_down() -> bool {
    // SAFETY: GetAsyncKeyState 只读异步键盘状态，无副作用，任意线程可调。
    unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) & 0x8000u16 as i16 != 0 }
}

// 与 gs-sidecar/src/keyhook.rs:173 同一口径：本 crate 不为这一个只读调用再开 windows feature。
#[link(name = "user32")]
extern "system" {
    fn GetAsyncKeyState(virtual_key: i32) -> i16;
}

fn clamp_side(side_phys: u32) -> u32 {
    side_phys.clamp(SIDE_MIN, SIDE_MAX)
}

/// 建 top-down 32bpp DIB（负高度 = 第一行即最上行，[`crate::fxpaint`] 的 y 直接是屏幕方向）。
fn create_dib(mem_dc: HDC, side: u32) -> Result<(HBITMAP, *mut c_void), FxError> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: side as i32,
            biHeight: -(side as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        bmiColors: [RGBQUAD::default(); 1],
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    // SAFETY: `info` 与结构声明一致（BI_RGB、32bpp、无调色板、biSize 已填）；`&mut bits`
    // 在调用期内独占；位图内存由系统分配，删除位图即失效——故本 crate 不跨位图删除使用 bits。
    let hbmp = unsafe {
        CreateDIBSection(Some(mem_dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)
    }
    .map_err(|e| FxError::of(e, "CreateDIBSection 失败"))?;
    if bits.is_null() {
        // SAFETY: 分配失败时句柄仍可能有效，必须回收，否则每次重试漏一个 GDI 对象。
        unsafe {
            let _ = DeleteObject(hbmp.into());
        }
        return Err(FxError::zero("CreateDIBSection 返回空指针"));
    }
    Ok((hbmp, bits))
}

fn register_fx_class() -> Result<(), u32> {
    // SAFETY: `IDC_ARROW` 是系统预定义光标的 MAKEINTRESOURCE 值（与 `lens.rs:847`、
    // `stage.rs:373` 同一写法）——传字符串名 `"IDC_ARROW"` 不是合法资源名，会直接失败。
    // 光标加载失败不阻断注册：退默认光标（`unwrap_or_default`），特效层本身不吃光标形状。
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
        lpfnWndProc: Some(fx_wndproc),
        hInstance: instance.into(),
        hCursor: cursor,
        hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH::default(),
        lpszClassName: FX_CLASS_NAME,
        ..Default::default()
    };
    // SAFETY: `lpfnWndProc` 为无状态 extern "system" 函数；`lpszClassName` 指向静态字符串；
    // `wc` 在调用期内有效。
    let atom = unsafe { RegisterClassExW(&wc) };
    if atom == 0 {
        let code = last_error_code();
        // 1410 = ERROR_CLASS_ALREADY_EXISTS：同进程重复注册（重启特效线程）视作成功。
        if code == 1410 {
            return Ok(());
        }
        return Err(code);
    }
    Ok(())
}

/// 特效层窗口过程：透传输入、不画背景，其余交默认处理（与 [`crate::lens`] 同口径，
/// 不投 `PostQuitMessage`——退出由调用方的 stop 标志驱动，消息泵只负责排干队列）。
unsafe extern "system" fn fx_wndproc(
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


#[cfg(test)]
#[path = "fxlayer_tests.rs"]
mod fxl_tests;
