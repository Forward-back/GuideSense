//! 分层窗口内核（批 5C C2 自 [`crate::fxlayer`] 抽出）：窗口类注册 + top-down 32bpp DIB +
//! `UpdateLayeredWindow(ULW_ALPHA)` 提交。
//!
//! 抽出来的理由是两个消费方共用同一套 Win32 机械，但**只有尺寸语义与画的内容不同**：
//! - [`crate::fxlayer`]：跟随光标的正方形环/波纹层（边长由参数算出，夹到正方形上限）。
//! - [`crate::spotlayer`]：整块显示器的聚光遮罩层（非正方形，宽上限更高）。
//! 复制一份 GDI/DIB/ULW 代码的后果是两条路各自漂移——批 5B 那两个真 bug（`LoadCursorW`
//! 传字符串名、BGRA 分量写反）当时就只修在了一处。
//!
//! 不变的口径（owner 第六/七轮问答卡，`docs/04-进度记录.md` 批 5B / 批 5C 段）：
//! - **per-pixel alpha，不用色键**：层盖在真实演示内容上，任何固定键色都会在内容恰好同色时
//!   漏形；`AC_SRC_ALPHA` + 预乘像素由 DWM 直接合成。像素必须满足 `rgb <= alpha`（预乘），
//!   由调用方的绘制层保证。
//! - 层不吃输入、不抢焦点：`WS_EX_LAYERED|TRANSPARENT|NOACTIVATE|TOOLWINDOW|TOPMOST`，
//!   窗口过程回 `WM_NCHITTEST→HTTRANSPARENT`、`WM_MOUSEACTIVATE→MA_NOACTIVATE`。
//! - 不设 `WDA_EXCLUDEFROMCAPTURE`：与 [`crate::lens`] 同口径——这些层是「给观众看」的能力，
//!   把自己从捕获里排除等于把功能关掉。
//! - `UpdateLayeredWindow` 一次调用替换**整块**表面（无部分上传），所以移动与改尺寸都是全量；
//!   调用方靠「内容没变就不提交」与限频控制成本（批 5C C2 口径）。
//!
//! 线程约束：同 [`crate::lens::Lens`]——窗口与位图属创建线程，全部方法必须在同一线程内调用；
//! 本类型**刻意不写** `unsafe impl Send`，留着等于给后来人开绕过线程亲和契约的口子。

use std::ffi::c_void;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, POINT, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, BLENDFUNCTION, HBITMAP,
    HDC, HGDIOBJ, RGBQUAD,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, ShowWindow, UpdateLayeredWindow, SW_HIDE, SW_SHOWNOACTIVATE,
    ULW_ALPHA, SetWindowPos, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
    // 带内层序维护：见 `place_below`。
    SWP_NOMOVE, SWP_NOACTIVATE, SWP_NOSIZE,
};

// 窗口类注册与窗口过程已按 500 行上限拆到 [`crate::layerclass`]（批 5C C2）。
use crate::layerclass::{register_layer_class, LAYER_CLASS_NAME};

/// 边长下限：小于此值连最小的环/最小的洞都放不下，且 `CreateDIBSection` 收到 0 宽会直接失败。
pub const SPAN_MIN: u32 = 16;
/// 正方形层上限（物理像素）：防误配半径把环层撑到显存/桌面坐标异常的量级。
pub const SPAN_MAX_SQUARE: u32 = 4096;
/// 遮罩层单边上限（物理像素）：要盖得住 4K（3840×2160）与超宽屏（7680），比环层放宽。
pub const SPAN_MAX_WIDE: u32 = 8192;

/// 一次层操作不可用的原因：`code` 为 Win32 错误码（0 = 非 OS 返回值，只读 `why`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayerError {
    pub code: u32,
    pub why: &'static str,
}

/// 批 5B 起的公开名，保持 `gs_win::fxlayer::FxError` 这条路径不变（调用方无需改名）。
pub type FxError = LayerError;

impl LayerError {
    /// 取当前线程 `GetLastError`（仅在 API 返回失败后立即调用才准确）。
    fn last(why: &'static str) -> Self {
        Self { code: last_error_code(), why }
    }
    fn of(err: windows::core::Error, why: &'static str) -> Self {
        Self { code: err.code().0 as u32, why }
    }
    pub fn zero(why: &'static str) -> Self {
        Self { code: 0, why }
    }
}

impl std::fmt::Display for LayerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.code == 0 {
            write!(f, "{}", self.why)
        } else {
            write!(f, "{}（Win32 错误码 {}）", self.why, self.code)
        }
    }
}

/// 供 [`crate::layerclass`] 复用：类注册失败也要取 Win32 错误码。
pub(crate) fn last_error_code() -> u32 {
    windows::core::Error::from_thread().code().0 as u32
}

/// 夹到 `[SPAN_MIN..=max]`。`max` 由调用方按层的种类给（环层正方形、遮罩层放宽）。
///
/// `max < SPAN_MIN` 不是可夹的区间（调用方把上限算成 0 或多线程下读到半截值时会出现）。
/// 这里刻意**不 panic**：`u32::clamp` 在 `min > max` 时直接 panic，而本函数在建层与
/// 改尺寸路径上，一处参数坏掉会把特效线程整个带走。取「上限优先」——夹到 `max`，
/// 尺寸再小也还能画（`LayerWin::open` 之后靠 `w>0` 的判据兜住），比线程崩掉好。
pub fn clamp_span(v: u32, max: u32) -> u32 {
    if max < SPAN_MIN {
        return max;
    }
    v.clamp(SPAN_MIN, max)
}

/// 分层窗口 + 配套 DIB + CPU 预乘 BGRA 缓冲。`Drop` 按 GDI 引用计数顺序回收
/// （选回旧对象 → 删位图 → 删 DC → 毁窗）。
pub struct LayerWin {
    hwnd: HWND,
    mem_dc: HDC,
    bitmap: HBITMAP,
    /// `SelectObject` 返回的原对象，Drop 时选回，避免删除仍被 DC 选中的位图。
    saved: Option<HGDIOBJ>,
    bits: *mut c_void,
    w: u32,
    h: u32,
    /// CPU 侧预乘 BGRA 缓冲（绘制层的输出目标），`submit` 时整体拷进 DIB。
    buffer: Vec<u8>,
    shown: bool,
    last_error: Option<LayerError>,
}

impl LayerWin {
    /// 建层（`w`/`h` 为期望尺寸，物理像素，各自夹到 `[SPAN_MIN..=SPAN_MAX_WIDE]`；
    /// 正方形层由调用方自己传 `SPAN_MAX_SQUARE` 上限的 [`clamp_span`] 结果）。
    pub fn open(w: u32, h: u32, title: PCWSTR) -> Result<Self, LayerError> {
        if let Err(code) = register_layer_class() {
            return Err(LayerError { code, why: "分层窗口类注册失败" });
        }
        let w = clamp_span(w, SPAN_MAX_WIDE);
        let h = clamp_span(h, SPAN_MAX_WIDE);
        // SAFETY: 类已注册（`register_layer_class` 返回 Ok，注册态由 [`crate::layerclass`] 的
        // `OnceLock` 保证只判一次）；字符串为静态宽字符；不传父窗/菜单/实例。
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW
                    | WS_EX_TOPMOST,
                LAYER_CLASS_NAME,
                title,
                WS_POPUP,
                0,
                0,
                w as i32,
                h as i32,
                None,
                None,
                None,
                None,
            )
        }
        .map_err(|e| LayerError::of(e, "分层窗口创建失败"))?;
        // SAFETY: 传 None 表示由系统创建兼容 DC，返回值有效性由 is_invalid 判定。
        let mem_dc = unsafe { CreateCompatibleDC(None) };
        if mem_dc.is_invalid() {
            // SAFETY: hwnd 刚创建，销毁不破坏他人状态；失败路径必须回收，否则每重试漏一个窗口。
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return Err(LayerError::last("分层窗口兼容 DC 创建失败"));
        }
        match Self::build(hwnd, mem_dc, w, h) {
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
    fn build(hwnd: HWND, mem_dc: HDC, w: u32, h: u32) -> Result<Self, LayerError> {
        let (bitmap, bits) = create_dib(mem_dc, w, h)?;
        // SAFETY: bitmap 是刚建好的 DIB 句柄；DC 有效；返回值即原选中对象（可能是占位刷）。
        let saved = unsafe { SelectObject(mem_dc, bitmap.into()) };
        let saved = if saved.is_invalid() { None } else { Some(saved) };
        Ok(Self {
            hwnd,
            mem_dc,
            bitmap,
            saved,
            bits,
            w,
            h,
            buffer: vec![0u8; (w as usize) * (h as usize) * 4],
            shown: false,
            last_error: None,
        })
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// 当前宽（物理像素）；0 表示位图已失效（`resize` 失败后的过渡态）。
    pub fn width(&self) -> u32 {
        self.w
    }

    pub fn height(&self) -> u32 {
        self.h
    }

    pub fn is_shown(&self) -> bool {
        self.shown
    }

    /// 最近一次失败原因（成功后不改写，供上层 `status()` 显示降级说明）。
    pub fn last_error(&self) -> Option<LayerError> {
        self.last_error
    }

    /// 记录一条来自层外机械（如 Z 序调整）的失败原因，口径与内部失败一致：只记最近一条。
    pub fn note_error(&mut self, err: LayerError) {
        self.last_error = Some(err);
    }

    /// 绘制目标缓冲（预乘 BGRA，长度 `w*h*4`）。绘制层只写它，提交由 `submit` 完成。
    pub fn buffer_mut(&mut self) -> &mut [u8] {
        &mut self.buffer
    }

    /// 重建位图尺寸（显示器切换 / DPI 变化 / 半径变化时）。同尺寸直接返回，避免每拍重建 GDI 对象。
    pub fn resize(&mut self, w: u32, h: u32, max: u32) -> Result<(), LayerError> {
        let w = clamp_span(w, max);
        let h = clamp_span(h, max);
        if w == self.w && h == self.h && self.w > 0 {
            return Ok(());
        }
        // SAFETY: 先把原对象选回，才能删除当前位图（GDI 不允许删除仍被 DC 选中的对象）。
        if let Some(saved) = self.saved.take() {
            unsafe {
                SelectObject(self.mem_dc, saved);
            }
        }
        if self.w > 0 {
            // SAFETY: 该位图由本结构创建且已脱离 DC。
            unsafe {
                let _ = DeleteObject(self.bitmap.into());
            }
        }
        let (bitmap, bits) = match create_dib(self.mem_dc, w, h) {
            Ok(pair) => pair,
            Err(e) => {
                // 旧位图已删：置为未就绪，本拍跳过，下一拍由调用方重试（不销毁窗口）。
                self.bits = std::ptr::null_mut();
                self.w = 0;
                self.h = 0;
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
        self.w = w;
        self.h = h;
        self.buffer = vec![0u8; (w as usize) * (h as usize) * 4];
        self.last_error = None;
        Ok(())
    }

    /// 把 CPU 缓冲整块拷进 DIB 并以 `dest`（屏幕物理坐标，层左上角）提交上屏。
    /// 首次提交顺带 `SW_SHOWNOACTIVATE` 上屏（不夺前台焦点）。
    pub fn submit(&mut self, dest: POINT) -> Result<(), LayerError> {
        if self.w == 0 || self.bits.is_null() {
            let e = LayerError::zero("分层窗口位图未就绪");
            self.last_error = Some(e);
            return Err(e);
        }
        // SAFETY: `bits` 与 `buffer` 同为 w*h*4 字节（同由 w/h 决定），位图存活期由本结构独占，
        // 且此处只写不读、不越界（len 取自 buffer 自身）。
        unsafe {
            std::ptr::copy_nonoverlapping(
                self.buffer.as_ptr(),
                self.bits as *mut u8,
                self.buffer.len(),
            );
        }
        let src = POINT { x: 0, y: 0 };
        let size = SIZE { cx: self.w as i32, cy: self.h as i32 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: mem_dc 当前选中的就是 bits 所属位图；POINT/SIZE/BLENDFUNCTION 均为栈上
        // 平凡值，调用期内有效；像素已是预乘 BGRA（绘制层保证 rgb<=alpha），符合 AC_SRC_ALPHA 约定。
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
            let err = LayerError::of(e, "UpdateLayeredWindow 失败");
            self.last_error = Some(err);
            return Err(err);
        }
        if !self.shown {
            // SAFETY: hwnd 有效；SW_SHOWNOACTIVATE 上屏不夺前台焦点。
            unsafe {
                // 返回值是「窗口是否因此变为可见」，本层不依赖它（可见性由 self.shown 记账）。
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
            self.shown = true;
        }
        Ok(())
    }

    /// 隐藏层（能力关闭/空闲时）：窗口与位图保留，下一拍可直接复画，避免反复建 GDI 对象。
    pub fn hide(&mut self) {
        if self.shown {
            // SAFETY: hwnd 有效。
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.shown = false;
        }
    }

    /// 把本层插到 `above` **之下**（置顶带内相对定位：不动几何、不激活、不改 topmost 属性）。
    ///
    /// 这是聚光压暗层唯一的贴带写法：2027-01-01 真机探针
    /// （`spotlayer_tests::probe_hwnd_bottom_drops_layer_out_of_topmost_band`）实测
    /// `SetWindowPos(.., HWND_BOTTOM, ..)` 会把 `WS_EX_TOPMOST` 清掉，压暗直接掉出置顶带、
    /// 被讲解内容盖住。传**真实句柄**做 insert-after 不走那条路径，且两扇窗同线程持有，
    /// 没有跨进程竞态。返回 `false` = 调用失败（层序是尽力项，失败只影响观感）。
    pub fn place_below(&mut self, above: HWND) -> bool {
        // 哨兵值必须先挡掉：`HWND(0)` 正是 `HWND_TOP`，`SetWindowPos` 会把它当合法入参
        // 并把本层**顶到带顶**——与调用方想要的完全相反，可它还返回成功，调用方无从分辨。
        // 句柄无效（`DestroyWindow` 之后、或调用方还没建环层）同理，判失败让调用方保留
        // 待办下一拍重试（`gs-sidecar/src/fxloop.rs`）。
        if above.0.is_null() || above.is_invalid() {
            self.note_error(LayerError::zero("带内落位目标句柄无效，未调整层序"));
            return false;
        }
        // SAFETY: 两个句柄都由本 crate 持有且未销毁；SWP_NOMOVE|SWP_NOSIZE 忽略几何参数，
        // SWP_NOACTIVATE 不夺前台焦点。
        let ok = unsafe {
            SetWindowPos(
                self.hwnd,
                Some(above),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
            .is_ok()
        };
        if !ok {
            // 层序是尽力项，不改本层可用性；但失败必须留在 `last_error` 里，
            // 否则 `note_error` 的文档承诺没人兑现，控制面看到的仍是上一次的成功态。
            self.note_error(LayerError::last("聚光层带内落位失败"));
        }
        ok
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
            if self.w > 0 && !self.bitmap.is_invalid() {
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
        self.w = 0;
        self.h = 0;
        self.buffer = Vec::new();
        self.hwnd = HWND::default();
        self.shown = false;
    }
}

impl Drop for LayerWin {
    fn drop(&mut self) {
        self.destroy_inner();
    }
}

#[cfg(test)]
impl LayerWin {
    /// 单测用：未就绪态（尺寸为 0、`bits` 空、默认句柄），钉住失败路径的诊断文案，
    /// 不建窗口所以不依赖桌面会话。`destroy_inner` 的判空条件对它全部为假，Drop 安全。
    pub(crate) fn unready_for_test() -> Self {
        Self {
            hwnd: HWND::default(),
            mem_dc: HDC::default(),
            bitmap: HBITMAP::default(),
            saved: None,
            bits: std::ptr::null_mut(),
            w: 0,
            h: 0,
            buffer: Vec::new(),
            shown: false,
            last_error: None,
        }
    }
}

/// 建 top-down 32bpp DIB（负高度 = 第一行即最上行，绘制层的 y 直接是屏幕方向）。
fn create_dib(mem_dc: HDC, w: u32, h: u32) -> Result<(HBITMAP, *mut c_void), LayerError> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32),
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
    let hbmp = unsafe { CreateDIBSection(Some(mem_dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) }
        .map_err(|e| LayerError::of(e, "CreateDIBSection 失败"))?;
    if bits.is_null() {
        // SAFETY: 分配失败时句柄仍可能有效，必须回收，否则每次重试漏一个 GDI 对象。
        unsafe {
            let _ = DeleteObject(hbmp.into());
        }
        return Err(LayerError::zero("CreateDIBSection 返回空指针"));
    }
    Ok((hbmp, bits))
}

#[cfg(test)]
#[path = "layerwin_tests.rs"]
mod layerwin_tests;
