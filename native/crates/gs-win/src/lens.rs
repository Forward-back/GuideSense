//! WC_MAGNIFIER 局部放大镜（透镜）——自 spikes/stage0/src/lens.rs 迁移（ADR-0007 决策 4）。
//!
//! 保留的 spike 实测行为（spikes/stage0/RESULTS.md §3 与 §9.1，居中/偏移均 PASS）：
//! - 宿主 `WS_POPUP` + `WS_EX_LAYERED|WS_EX_TRANSPARENT|WS_EX_NOACTIVATE|WS_EX_TOPMOST|WS_EX_TOOLWINDOW`，
//!   `ShowWindow(SW_SHOWNOACTIVATE)`：点击穿透（`WindowFromPoint` 实测 true）、不抢焦点、退出无残留；
//! - 子窗 `WC_MAGNIFIER`（`WS_CHILD|WS_VISIBLE`，镜内显示放大光标时追加 `MS_SHOWMAGNIFIEDCURSOR`）；
//! - `MagSetWindowTransform` 设倍率、`MagSetWindowFilterList(MW_FILTERMODE_EXCLUDE, host)` 排除自身防反馈；
//! - 默认**不设** `WDA_EXCLUDEFROMCAPTURE`（P0：会议共享可见），`exclude_from_capture` 仅作 opt-in；
//! - 光标居中放置 + 工作区/显示器边缘夹取 + 光标锚定源矩形换算
//!   （公式与示例值见 spikes/stage0/README.md「局部放大镜行为」）。
//! - 退出前恢复系统光标（`MagShowSystemCursor(true)`）再 `MagUninitialize`。
//!
//! 产品默认值（docs/01-产品需求文档.md、docs/03-路线图.md、ADR-0007 决策 4）：280×210 逻辑像素、1.75x（可调 1.25–2.5）。
//! spike 的 220×160 / 2x 是 phase-0 原型参数，本模块测试用 spike 实测值锁行为。
//!
//! FFI 链接方式：**直链 windows 0.101**（与 spike 相同——spike 在 x86_64-pc-windows-gnu 上实测
//! 编译、链接、运行通过；所需 feature 全部已在 workspace `windows` 依赖中）。不同于
//! [crate::magnifier] 的动态绑定，那里是为“无显示会话也能探测降级”服务的。
//!
//! 与 spike 的差异（产品化改造）：
//! - 去掉 CLI 参数面、全部 `println!`、`--seconds` 超时与 Esc 轮询、`std::process::exit` 式收尾；
//! - 帧驱动节拍交给上层循环：每次调用 [`Lens::update`] / [`Lens::update_now`] 推进一帧
//!   （spike 实测 `SetTimer(16ms)` 只有约 40Hz，见 RESULTS §9 环境注记，不建议在库内用定时器）；
//! - `MagInitialize`/`MagUninitialize` 与 `MagShowSystemCursor(false)` 恢复改为进程级引用计数，
//!   支持多次开关透镜而不误动全局状态；
//! - 几何（窗口位置、源矩形、边缘夹取、倍率夹取、偏移解析、工作区选择）全部拆为纯函数，
//!   可单测且不触碰 Win32。
//!
//! 线程约定：[`Lens`] 的打开、更新、关闭与 [`pump_messages`] 必须在同一 UI 线程；宿主窗口的
//! `WM_NCHITTEST`/`WM_MOUSEACTIVATE` 穿透依赖该线程持续泵消息，否则点击穿透会失效。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Magnification::{
    MagInitialize, MagSetWindowFilterList, MagSetWindowSource, MagSetWindowTransform,
    MagShowSystemCursor, MagUninitialize, MAGTRANSFORM, MS_SHOWMAGNIFIEDCURSOR,
    MW_FILTERMODE_EXCLUDE, WC_MAGNIFIER,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, IsWindow,
    LoadCursorW, PeekMessageW, RegisterClassExW, SetLayeredWindowAttributes,
    SetWindowDisplayAffinity, SetWindowPos, ShowWindow, TranslateMessage, HTTRANSPARENT,
    HWND_TOPMOST, IDC_ARROW, LWA_ALPHA, MA_NOACTIVATE, MSG, PM_REMOVE, SWP_NOACTIVATE,
    SW_SHOWNOACTIVATE, WDA_EXCLUDEFROMCAPTURE, WINDOW_EX_STYLE, WINDOW_STYLE, WM_MOUSEACTIVATE,
    WM_NCHITTEST, WNDCLASSEXW, WS_CHILD, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
};

/// 产品默认宽度（逻辑像素，PRD §A2）。
pub const DEFAULT_WIDTH_LOGICAL: f32 = 280.0;
/// 产品默认高度（逻辑像素，PRD §A2）。
pub const DEFAULT_HEIGHT_LOGICAL: f32 = 210.0;
/// 产品默认倍率（PRD/ROADMAP）。
pub const DEFAULT_ZOOM: f32 = 1.75;
/// 倍率可调下限（PRD）。
pub const ZOOM_MIN: f32 = 1.25;
/// 倍率可调上限（PRD）。
pub const ZOOM_MAX: f32 = 2.5;

/// 透镜位置模式（迁移自 spike `LensMode`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LensMode {
    /// 默认：宿主窗口以光标为中心（spike 2026-12-24 改版原因：偏移放置导致观众视线错开）。
    Center,
    /// 可选偏移模式：宿主窗口左上角 = 光标 + (dx, dy)（旧行为，越界翻转）。
    Offset(i32, i32),
}

/// 光标显示模式（迁移自 spike `CursorMode`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorMode {
    /// 镜内显示放大光标（`MS_SHOWMAGNIFIEDCURSOR`），隐藏未放大系统光标避免双影。
    Magnified,
    /// 保留系统光标，镜内不画放大光标（偏移模式默认）。
    System,
    /// 两者都显示，仅用于对照观察。
    Both,
}

impl CursorMode {
    /// 子窗口是否带 `MS_SHOWMAGNIFIEDCURSOR`（spike 语义原样保留）。
    pub fn show_magnified(self) -> bool {
        matches!(self, CursorMode::Magnified | CursorMode::Both)
    }

    /// 是否调用 `MagShowSystemCursor(true)`；false 表示隐藏系统光标（spike 语义原样保留）。
    pub fn show_system(self) -> bool {
        matches!(self, CursorMode::System | CursorMode::Both)
    }

    /// 位置模式对应的默认光标模式（spike 实测默认：center→magnified、offset→system）。
    pub fn default_for(mode: LensMode) -> CursorMode {
        match mode {
            LensMode::Center => CursorMode::Magnified,
            LensMode::Offset(_, _) => CursorMode::System,
        }
    }
}

/// 倍率夹取：有限值夹到 `[ZOOM_MIN, ZOOM_MAX]`；NaN/无穷回落到 [`DEFAULT_ZOOM`]。
pub fn clamp_zoom(zoom: f32) -> f32 {
    if zoom.is_finite() {
        zoom.clamp(ZOOM_MIN, ZOOM_MAX)
    } else {
        DEFAULT_ZOOM
    }
}

/// 解析 "dx,dy" 偏移串（设置/IPC 面；spike `parse_offset` 原样保留，trim 容错）。
pub fn parse_offset(value: &str) -> Option<(i32, i32)> {
    let (a, b) = value.split_once(',')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

/// 放大源尺寸 = 宿主尺寸 / 倍率（四舍五入，下限 1；spike `update_lens` 原样保留）。
/// zoom 非有限或 ≤0 时回退 1:1（OCR @124：`round() as i32` 对 NaN/inf 是饱和垃圾值）。
pub fn source_size(host_w: i32, host_h: i32, zoom: f32) -> (i32, i32) {
    if !zoom.is_finite() || zoom <= 0.0 {
        return (host_w.max(1), host_h.max(1));
    }
    let sw = (host_w as f32 / zoom).round() as i32;
    let sh = (host_h as f32 / zoom).round() as i32;
    (sw.max(1), sh.max(1))
}

/// 夹取边界矩形 `[left, top, right, bottom]`（物理像素，屏幕坐标）。
pub type Bounds = [i32; 4];

/// 选择夹取边界：光标在工作区内用 `rcWork`；在任务栏等非工作区改用 `rcMonitor`，
/// 保证光标始终留在镜内（spike `update_lens` 原样保留）。
pub fn pick_bounds(work: Bounds, monitor: Bounds, cursor: (i32, i32)) -> Bounds {
    let in_work =
        cursor.0 >= work[0] && cursor.0 < work[2] && cursor.1 >= work[1] && cursor.1 < work[3];
    if in_work {
        work
    } else {
        monitor
    }
}

/// 一帧的几何计划（纯计算结果，不含任何 Win32 调用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FramePlan {
    /// 宿主窗口左上角（物理像素，屏幕坐标）。
    pub host_x: i32,
    pub host_y: i32,
    /// 放大源矩形 `[left, top, right, bottom]`（物理像素，屏幕坐标）。
    pub src: Bounds,
    /// 窗口中心 − 光标（spike `LENS_CURSOR_OFFSET` 同义，夹取时为实际偏移）。
    pub cursor_offset: (i32, i32),
    /// 是否“居中且未被夹取”（spike `LENS_CENTERED` 同义）。
    pub centered: bool,
}

/// 计算一帧几何（spike `update_lens` 的位置/源矩形逻辑的纯函数化，行为逐行对应）：
///
/// - Center：`host = cursor - size/2`，有边界时夹取；源矩形按“光标锚定”换算——
///   光标在窗口内的位置 `q` 映射回同一屏幕点，`zoom_x = host_w / src_w` 用**整数化后的
///   有效倍率**，保证窗口被夹取时源矩形随之平移，光标下内容不错位、无黑边。
/// - Offset：`host = cursor + (dx, dy)`，越界时按 spike 规则翻转到另一侧再夹取；
///   源矩形直接以光标为中心 `src_w × src_h`。
/// - `bounds = None`（取不到显示器信息）时跳过夹取，仍产出源矩形（spike `have_bounds=false` 分支）。
///
/// 退化区间（窗口大于边界跨度）时先 `max(left)` 再 `min(right - w)`，min 生效——与 spike
/// 同序；调用方应保证宿主尺寸不大于显示器（见 README 的 280×210 默认）。
pub fn plan_frame(
    mode: LensMode,
    cursor: (i32, i32),
    host_w: i32,
    host_h: i32,
    zoom: f32,
    bounds: Option<Bounds>,
) -> FramePlan {
    let (x, y) = match mode {
        LensMode::Center => {
            let mut x = cursor.0.saturating_sub(host_w / 2);
            let mut y = cursor.1.saturating_sub(host_h / 2);
            if let Some(b) = bounds {
                x = x.max(b[0]).min(b[2] - host_w);
                y = y.max(b[1]).min(b[3] - host_h);
            }
            (x, y)
        }
        LensMode::Offset(ox, oy) => {
            // @188（OCR）：ox/oy 来自用户配置（parse_offset 可解析任意 i32），
            // 加减必须饱和，Debug 构建不再 panic、Release 不再回绕。
            let mut x = cursor.0.saturating_add(ox);
            let mut y = cursor.1.saturating_add(oy);
            if let Some(b) = bounds {
                if x.saturating_add(host_w) > b[2] {
                    x = cursor.0.saturating_sub(ox).saturating_sub(host_w);
                }
                if y.saturating_add(host_h) > b[3] {
                    y = cursor.1.saturating_sub(oy).saturating_sub(host_h);
                }
                x = x.max(b[0]).min(b[2] - host_w);
                y = y.max(b[1]).min(b[3] - host_h);
            }
            (x, y)
        }
    };

    let center_x = x + host_w / 2;
    let center_y = y + host_h / 2;
    let cursor_offset = (center_x - cursor.0, center_y - cursor.1);
    let centered = matches!(mode, LensMode::Center) && cursor_offset == (0, 0);

    let (src_w, src_h) = source_size(host_w, host_h, zoom);
    let (left, top) = match mode {
        LensMode::Center => {
            // 有效倍率用整数化源尺寸（spike zoom_x = host_w / src_w）。
            let zoom_x = host_w as f32 / src_w as f32;
            let zoom_y = host_h as f32 / src_h as f32;
            let qx = (cursor.0 - x) as f32;
            let qy = (cursor.1 - y) as f32;
            (
                cursor.0 - (qx / zoom_x).round() as i32,
                cursor.1 - (qy / zoom_y).round() as i32,
            )
        }
        LensMode::Offset(_, _) => (cursor.0 - src_w / 2, cursor.1 - src_h / 2),
    };

    FramePlan {
        host_x: x,
        host_y: y,
        src: [left, top, left + src_w, top + src_h],
        cursor_offset,
        centered,
    }
}

/// 透镜操作错误（类型化，替代 spike 的 boxed error + println）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LensError {
    /// 参数非法（非正尺寸 / NaN 倍率），`open`/`set_zoom` 入口。
    InvalidOptions(String),
    /// `MagInitialize` 失败（Magnification 运行时不可用）。
    MagRuntime,
    /// 窗口类注册失败（附 win32 错误码）。
    RegisterClass(u32),
    /// `CreateWindowExW` 失败（附阶段名与错误码）。
    CreateWindow(&'static str, u32),
    /// 其它 Win32 调用失败（附 API 名与错误码）。
    Win32(&'static str, u32),
    /// `MagSetWindowSource` / `MagSetWindowTransform` 返回 FALSE。
    MagCallFailed(&'static str),
    /// 透镜已关闭（句柄失效后调用）。
    Closed,
}

impl std::fmt::Display for LensError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LensError::InvalidOptions(s) => write!(f, "lens options invalid: {s}"),
            LensError::MagRuntime => {
                write!(f, "MagInitialize failed (magnifier runtime unavailable)")
            }
            LensError::RegisterClass(code) => {
                write!(f, "RegisterClassExW failed (win32 error {code:#010X})")
            }
            LensError::CreateWindow(stage, code) => {
                write!(
                    f,
                    "CreateWindowExW({stage}) failed (win32 error {code:#010X})"
                )
            }
            LensError::Win32(api, code) => write!(f, "{api} failed (win32 error {code:#010X})"),
            LensError::MagCallFailed(api) => write!(f, "{api} returned FALSE"),
            LensError::Closed => write!(f, "lens already closed"),
        }
    }
}

impl std::error::Error for LensError {}

fn win32_err(api: &'static str, e: windows::core::Error) -> LensError {
    LensError::Win32(api, e.code().0 as u32)
}

fn last_win32_err(api: &'static str) -> LensError {
    // Error::from_thread() 在 windows 0.101 是 safe fn，捕获本线程 last-error。
    let code = windows::core::Error::from_thread().code().0 as u32;
    LensError::Win32(api, code)
}

/// 打开透镜的选项（物理像素；逻辑→物理换算用 [crate::dpi]，见 [`LensOptions::at_dpi`]）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LensOptions {
    /// 宿主窗口宽（物理像素）。
    pub width: i32,
    /// 宿主窗口高（物理像素）。
    pub height: i32,
    /// 放大倍率；`open` 时经 [`clamp_zoom`] 夹取。
    pub zoom: f32,
    /// 位置模式。
    pub mode: LensMode,
    /// 光标显示模式。
    pub cursor_mode: CursorMode,
    /// 是否设置 `WDA_EXCLUDEFROMCAPTURE`。P0 决策默认 false（会议共享可见）。
    pub exclude_from_capture: bool,
}

impl Default for LensOptions {
    /// 产品默认：280×210（96 DPI 下逻辑=物理）/ 1.75x / 光标居中 / 镜内放大光标 / 不设 WDA。
    /// 其它 DPI 用 [`LensOptions::at_dpi`] 换算实际物理尺寸。
    fn default() -> Self {
        Self {
            width: DEFAULT_WIDTH_LOGICAL as i32,
            height: DEFAULT_HEIGHT_LOGICAL as i32,
            zoom: DEFAULT_ZOOM,
            mode: LensMode::Center,
            cursor_mode: CursorMode::Magnified,
            exclude_from_capture: false,
        }
    }
}

impl LensOptions {
    /// 按产品默认逻辑尺寸 280×210 在当前 DPI 下的物理像素打开参数
    /// （spike 环境：1920×1080@125%，96→1.0、120→1.25…）。
    pub fn at_dpi(zoom: f32, dpi: u32) -> Self {
        let (w, h) =
            crate::dpi::logical_to_physical(DEFAULT_WIDTH_LOGICAL, DEFAULT_HEIGHT_LOGICAL, dpi);
        Self {
            width: w as i32,
            height: h as i32,
            zoom,
            ..Self::default()
        }
    }

    /// 校验并归一：尺寸必须为正、zoom 必须有限；zoom 夹取到 `[1.25, 2.5]`。
    pub fn canonical(&self) -> Result<Self, LensError> {
        if self.width <= 0 || self.height <= 0 {
            return Err(LensError::InvalidOptions(format!(
                "size {}x{} must be positive",
                self.width, self.height
            )));
        }
        if !self.zoom.is_finite() {
            return Err(LensError::InvalidOptions(format!(
                "zoom {} is not finite",
                self.zoom
            )));
        }
        Ok(Self {
            zoom: clamp_zoom(self.zoom),
            ..*self
        })
    }
}

/// 运行统计（替代 spike 的 `LENS_*` println 汇总，供上层遥测/排障读取）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LensStats {
    /// 已应用的帧数（调用 update/apply_plan 且窗口存活）。
    pub updates: u64,
    /// `MagSetWindowSource` 成功次数（spike PASS 判据之一，居中 158/158、偏移 79/79）。
    pub source_ok: u64,
    /// `MagSetWindowSource` 失败次数。
    pub source_fail: u64,
    /// `SetWindowPos` 失败次数（OCR @664：不再并入 source_fail——source_ok/fail 严格
    /// 对应 MagSetWindowSource，位置失败单独可见，遥测不再混淆两条 API）。
    pub host_fail: u64,
    /// `MagSetWindowTransform` 是否成功。
    pub transform_ok: bool,
    /// `MagSetWindowFilterList`（排除自身）是否成功——false 意味着会出现镜中镜反馈。
    pub filter_ok: bool,
    /// `MagShowSystemCursor` 调用是否成功。
    pub cursor_show_ok: bool,
    /// `SetLayeredWindowAttributes(LWA_ALPHA, 255)` 是否成功。
    pub layered_ok: bool,
    /// WDA 结果：None=未请求（P0 默认），Some(成功与否)。
    pub capture_excluded: Option<bool>,
}

// 进程级 Magnification 运行时引用计数：第一个 Lens::open 调 MagInitialize，
// 最后一个 close 调 MagUninitialize（spike 是单进程一次性 init/uninit，语义等价推广）。
static MAG_REFS: AtomicUsize = AtomicUsize::new(0);
// 正在隐藏系统光标的透镜数；最后一个负责恢复 MagShowSystemCursor(true)。
static CURSOR_HIDERS: AtomicUsize = AtomicUsize::new(0);
// 窗口类每进程注册一次（成功或缓存失败原因；不做 UnregisterClass，类生命周期=进程）。
static CLASS_STATE: OnceLock<Result<(), u32>> = OnceLock::new();

/// WC_MAGNIFIER 透镜句柄。同一 UI 线程内使用；`Drop` 时销毁窗口并恢复全局光标状态。
#[derive(Debug)]
pub struct Lens {
    host: HWND,
    lens: HWND,
    width: i32,
    height: i32,
    zoom: f32,
    mode: LensMode,
    cursor_mode: CursorMode,
    closed: bool,
    holds_mag_ref: bool,
    hid_cursor: bool,
    stats: LensStats,
}

impl Lens {
    /// 打开透镜：初始化运行时（引用计数）→ 注册类 → 建宿主窗 + `WC_MAGNIFIER` 子窗 →
    /// 设变换/光标显示/自身排除。窗口创建类失败返回 Err（并回滚运行时引用）；
    /// `MagSetWindowTransform`/`MagShowSystemCursor`/`MagSetWindowFilterList`/layered/WDA
    /// 失败**不**阻断打开——与 spike 容错一致，结果记入 [`Lens::stats`] 供上层判定。
    ///
    /// 打开后窗口停在 (0,0)，立即调用 [`Lens::update`] / [`Lens::update_now`] 定位首帧。
    pub fn open(options: &LensOptions) -> Result<Lens, LensError> {
        let opts = options.canonical()?;

        // unsafe 不变量：MagInitialize 进程级；fetch_add 返回 0 者为首持有者，
        // 初始化失败则回滚计数并报错，成功路径由 close() 成对递减（引用计数防多实例互踩）。
        if MAG_REFS.fetch_add(1, Ordering::SeqCst) == 0 {
            if !unsafe { MagInitialize() }.as_bool() {
                MAG_REFS.fetch_sub(1, Ordering::SeqCst);
                return Err(LensError::MagRuntime);
            }
        }

        match Self::open_inner(&opts) {
            Ok(lens) => Ok(lens),
            Err(e) => {
                release_mag_ref();
                Err(e)
            }
        }
    }

    fn open_inner(opts: &LensOptions) -> Result<Lens, LensError> {
        // 引用已被 open() 取得；任何 Err 路径不再持有窗口（或已销毁），由调用方归还引用。
        let hinstance: HINSTANCE = match unsafe {
            // unsafe 不变量：None = 宿主 exe 句柄，只读查询；HMODULE→HINSTANCE 同指针，
            // 仅用于 CreateWindow/RegisterClass 的类归属，不拥有生命周期。
            GetModuleHandleW(None)
        } {
            Ok(h) => h.into(),
            Err(e) => return Err(win32_err("GetModuleHandleW", e)),
        };

        let class = CLASS_STATE.get_or_init(|| match register_lens_class(hinstance) {
            Ok(()) => Ok(()),
            Err(code) => Err(code),
        });
        class.clone().map_err(LensError::RegisterClass)?;

        // unsafe 不变量：exstyle 组合是 spike 实测组合（点击穿透/不抢焦点/不激活）；
        // 类已注册；hinstance 来自本进程。host 创建失败即返回，无泄漏。
        let host = match unsafe {
            CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW,
                w!("GuideSenseLensHost"),
                w!("GuideSense Lens"),
                WS_POPUP,
                0,
                0,
                opts.width,
                opts.height,
                None,
                None,
                Some(hinstance),
                None,
            )
        } {
            Ok(h) => h,
            Err(_) => return Err(last_win32_err("CreateWindowExW(host)")),
        };

        // 以下两步是 spike 的“软失败仍继续”路径（LAYERED_ATTRS / WDA 仅记录结果）。
        // unsafe 不变量：host 为本线程刚创建的存活窗口；LWA_ALPHA alpha=255 全不透明，
        // 只为启用分层穿透样式服务。
        let layered_ok =
            unsafe { SetLayeredWindowAttributes(host, COLORREF(0), 255, LWA_ALPHA) }.is_ok();
        // unsafe 不变量：WDA_EXCLUDEFROMCAPTURE 仅影响本窗口的被捕获性（P0 默认不设置，
        // 设置与否由调用方策略决定），对窗口本身无破坏。
        let capture_excluded = if opts.exclude_from_capture {
            Some(unsafe { SetWindowDisplayAffinity(host, WDA_EXCLUDEFROMCAPTURE) }.is_ok())
        } else {
            None
        };

        let mut child_style = WS_CHILD | WS_VISIBLE;
        if opts.cursor_mode.show_magnified() {
            child_style |= WINDOW_STYLE(MS_SHOWMAGNIFIEDCURSOR as u32);
        }
        // unsafe 不变量：WC_MAGNIFIER 是系统预注册类（Magnification.dll 注册）；
        // parent=host 同线程；子窗铺满宿主客户区（0,0,w,h，WS_CHILD 即客户区坐标）。
        let lens = match unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                WC_MAGNIFIER,
                w!(""),
                child_style,
                0,
                0,
                opts.width,
                opts.height,
                Some(host),
                None,
                Some(hinstance),
                None,
            )
        } {
            Ok(c) => c,
            Err(_) => {
                // 回滚：销毁宿主窗（子窗未创建成功，无子窗残留）。
                // unsafe 不变量：host 属本线程且仍存活；DestroyWindow 同步向本线程
                // 投递 NCDESTROY/DESTROY，随后 pump_messages() 处理。
                unsafe {
                    let _ = DestroyWindow(host);
                }
                return Err(last_win32_err("CreateWindowExW(magnifier)"));
            }
        };

        // unsafe 不变量：SW_SHOWNOACTIVATE 不夺前台焦点（spike 实测 LENS_STOLE_FOCUS=false）。
        unsafe {
            let _ = ShowWindow(host, SW_SHOWNOACTIVATE);
        }

        let mut stats = LensStats {
            updates: 0,
            source_ok: 0,
            source_fail: 0,
            host_fail: 0,
            transform_ok: false,
            filter_ok: false,
            cursor_show_ok: false,
            layered_ok,
            capture_excluded,
        };

        let mut transform = MAGTRANSFORM::default();
        transform.v[0] = opts.zoom;
        transform.v[4] = opts.zoom;
        transform.v[8] = 1.0;
        // unsafe 不变量：MAGTRANSFORM 为行主序 3×3，单位齐次坐标（v[8]=1）；lens 为存活子窗。
        stats.transform_ok = unsafe { MagSetWindowTransform(lens, &mut transform) }.as_bool();

        // unsafe 不变量：show_system=false 仅隐藏未放大的系统光标（对 WC_MAGNIFIER 的
        // 放大光标无影响，MS_SHOWMAGNIFIEDCURSOR 仍显示）；恢复责任见 close() 计数。
        stats.cursor_show_ok =
            unsafe { MagShowSystemCursor(opts.cursor_mode.show_system()) }.as_bool();
        let hid_cursor = !opts.cursor_mode.show_system();
        if hid_cursor {
            CURSOR_HIDERS.fetch_add(1, Ordering::SeqCst);
        }

        let mut filter = [host];
        // unsafe 不变量：filter 数组在调用期间存活；EXCLUDE host 使透镜不放大自身窗口
        // （spike 实测 MAG_FILTER_EXCLUDE_SELF=true，无双影自反馈）。
        stats.filter_ok = unsafe {
            MagSetWindowFilterList(
                lens,
                MW_FILTERMODE_EXCLUDE,
                filter.len() as i32,
                filter.as_mut_ptr(),
            )
        }
        .as_bool();

        Ok(Lens {
            host,
            lens,
            width: opts.width,
            height: opts.height,
            zoom: opts.zoom,
            mode: opts.mode,
            cursor_mode: opts.cursor_mode,
            closed: false,
            holds_mag_ref: true,
            hid_cursor,
            stats,
        })
    }

    /// 宿主窗口句柄（上层做圆角/额外样式时用；生命周期归 Lens）。
    pub fn host_handle(&self) -> HWND {
        self.host
    }

    /// 宿主窗口裸句柄（批 5A 跨 crate 边界入口：`gs-sidecar` 零 `windows` 依赖，
    /// 类型取 `usize`，与本 crate 的 `create_for_raw_hwnd(usize)` / `shape::apply_rounded_raw(usize, ..)`
    /// 同一口径（裸句柄只用一种整型）。
    pub fn host_handle_raw(&self) -> usize {
        self.host.0 as usize
    }

    /// WC_MAGNIFIER 子窗句柄。
    pub fn lens_handle(&self) -> HWND {
        self.lens
    }

    /// 当前生效倍率（已夹取）。
    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    /// 打开时的光标显示模式（close 依引用计数恢复系统光标，此处仅供宿主查询）。
    pub fn cursor_mode(&self) -> CursorMode {
        self.cursor_mode
    }

    /// 运行统计。
    pub fn stats(&self) -> LensStats {
        self.stats
    }

    /// 是否已关闭。
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// 用给定光标位置（物理像素）与可选夹取边界推进一帧：算 [`plan_frame`] 并应用
    /// `SetWindowPos` + `MagSetWindowSource`（spike `update_lens` 的 FFI 部分）。
    /// 已关闭时只返回计划、不触碰显示。
    pub fn update(&mut self, cursor: (i32, i32), bounds: Option<Bounds>) -> FramePlan {
        let plan = plan_frame(
            self.mode,
            cursor,
            self.width,
            self.height,
            self.zoom,
            bounds,
        );
        self.apply_plan(&plan);
        plan
    }

    /// 自取系统光标位置与所在显示器边界（工作区/显示器按 [`pick_bounds`] 选择），推进一帧。
    /// `GetCursorPos` 失败（极少见）返回 None。
    pub fn update_now(&mut self) -> Option<FramePlan> {
        let cursor = cursor_position()?;
        let bounds =
            monitor_bounds(cursor).map(|(work, monitor)| pick_bounds(work, monitor, cursor));
        Some(self.update(cursor, bounds))
    }

    /// 应用一帧几何。调用方保证 plan 来自 [`plan_frame`]（或等价的合法矩形）。
    ///
    /// spike 只在光标移动/首帧时 SetWindowPos 但仍每帧 MagSetWindowSource；产品化后
    /// 节拍由上层掌握，这里两者都按调用次数执行。
    pub fn apply_plan(&mut self, plan: &FramePlan) {
        if self.closed {
            return;
        }
        self.stats.updates += 1;
        let rect = RECT {
            left: plan.src[0],
            top: plan.src[1],
            right: plan.src[2],
            bottom: plan.src[3],
        };
        // unsafe 不变量：host/lens 为本线程存活窗口；HWND_TOPMOST + SWP_NOACTIVATE 是
        // spike 实测不抢焦点的置顶方式；坐标即 plan_frame 输出，保证窗口在边界内。
        let pos_ok = unsafe {
            SetWindowPos(
                self.host,
                Some(HWND_TOPMOST),
                plan.host_x,
                plan.host_y,
                self.width,
                self.height,
                SWP_NOACTIVATE,
            )
            .is_ok()
        };
        // unsafe 不变量：lens 为存活的 WC_MAGNIFIER 子窗；rect 为屏幕坐标源矩形，
        // 越界部分由系统留黑——plan_frame 的夹取逻辑负责避免（spike MAG_SET_SOURCE 全 ok）。
        let src_ok = unsafe { MagSetWindowSource(self.lens, rect) }.as_bool();
        if src_ok {
            self.stats.source_ok += 1;
        } else {
            self.stats.source_fail += 1;
        }
        if !pos_ok {
            self.stats.host_fail += 1;
        }
    }

    /// 直接设置放大源矩形（绕过位置模式几何；上层自管布局时用）。
    pub fn set_source(&mut self, rect: Bounds) -> Result<(), LensError> {
        if self.closed {
            return Err(LensError::Closed);
        }
        let r = RECT {
            left: rect[0],
            top: rect[1],
            right: rect[2],
            bottom: rect[3],
        };
        // unsafe 不变量：同 apply_plan 的 MagSetWindowSource 注释。
        if unsafe { MagSetWindowSource(self.lens, r) }.as_bool() {
            self.stats.source_ok += 1;
            Ok(())
        } else {
            self.stats.source_fail += 1;
            Err(LensError::MagCallFailed("MagSetWindowSource"))
        }
    }

    /// 运行时改倍率（[`clamp_zoom`] 夹取后 `MagSetWindowTransform`）。返回生效值。
    /// 注意：新的**源矩形**要再走一次 [`Lens::update`] 才会按新倍率换算。
    pub fn set_zoom(&mut self, zoom: f32) -> Result<f32, LensError> {
        if self.closed {
            return Err(LensError::Closed);
        }
        if !zoom.is_finite() {
            return Err(LensError::InvalidOptions(format!(
                "zoom {zoom} is not finite"
            )));
        }
        let z = clamp_zoom(zoom);
        let mut transform = MAGTRANSFORM::default();
        transform.v[0] = z;
        transform.v[4] = z;
        transform.v[8] = 1.0;
        // unsafe 不变量：同 open_inner 的 MAGTRANSFORM 注释；lens 存活。
        if unsafe { MagSetWindowTransform(self.lens, &mut transform) }.as_bool() {
            self.zoom = z;
            self.stats.transform_ok = true;
            Ok(z)
        } else {
            self.stats.transform_ok = false;
            Err(LensError::MagCallFailed("MagSetWindowTransform"))
        }
    }

    /// 关闭并释放窗口资源：销毁子窗与宿主窗、（作为最后一个隐藏者）恢复系统光标、
    /// 归还 Magnification 运行时引用。幂等，`Drop` 亦走此路径。
    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        let hid = self.hid_cursor;
        self.hid_cursor = false;
        // unsafe 不变量：句柄属本线程；IsWindow 防重复销毁（spike teardown 同款守卫）；
        // 销毁后立刻置 null，本对象不再触碰失效句柄。DestroyWindow 同步投递的
        // WM_DESTROY 由本线程消息泵消化，不影响其它窗口。
        unsafe {
            if IsWindow(Some(self.lens)).as_bool() {
                let _ = DestroyWindow(self.lens);
            }
            if IsWindow(Some(self.host)).as_bool() {
                let _ = DestroyWindow(self.host);
            }
        }
        self.lens = HWND(std::ptr::null_mut());
        self.host = HWND(std::ptr::null_mut());

        if hid && CURSOR_HIDERS.fetch_sub(1, Ordering::SeqCst) == 1 {
            // unsafe 不变量：恢复未放大的系统光标必须发生在 MagUninitialize 之前
            // （spike 收尾顺序原样保留，MAG_SHOW_SYSTEM_CURSOR_RESTORE=true 实测）。
            unsafe {
                let _ = MagShowSystemCursor(true);
            }
        }
        if self.holds_mag_ref {
            self.holds_mag_ref = false;
            release_mag_ref();
        }
    }
}

impl Drop for Lens {
    fn drop(&mut self) {
        self.close();
    }
}

fn release_mag_ref() {
    // unsafe 不变量：与 open 的 fetch_add 一一配对；计数归零时才 MagUninitialize，
    // 不会拆掉其它存活透镜的运行时（spike 单实例时的等价推广）。
    if MAG_REFS.fetch_sub(1, Ordering::SeqCst) == 1 {
        unsafe {
            let _ = MagUninitialize();
        }
    }
}

/// 特效层（批 5B）用的「隐藏未放大系统光标」持有接口，与透镜共用
/// `MAG_REFS` / `CURSOR_HIDERS` 两份计数。
///
/// 为什么不让调用方直接调 `MagShowSystemCursor`：那是**进程级**开关，放大镜与高亮环
/// 各关各的会互相覆盖——谁后退出就把对方的隐藏一起恢复，讲解者会看到光标突然回来。
/// 计数配对后只有最后一个持有者负责恢复。
///
/// 返回 `false` = magnification 运行时不在场（`MagInitialize`/`MagShowSystemCursor` 失败），
/// 调用方只记诊断，特效本身照画。
pub fn acquire_cursor_hide() -> bool {
    // unsafe 不变量：MagInitialize 幂等由 MAG_REFS 守卫，首个持有者负责初始化；
    // 初始化或隐藏失败一律回滚自己刚加的计数。
    if MAG_REFS.fetch_add(1, Ordering::SeqCst) == 0 && !unsafe { MagInitialize() }.as_bool() {
        MAG_REFS.fetch_sub(1, Ordering::SeqCst);
        return false;
    }
    if CURSOR_HIDERS.fetch_add(1, Ordering::SeqCst) != 0 {
        return true; // 已有透镜把光标藏好了，搭车即可
    }
    if unsafe { MagShowSystemCursor(false) }.as_bool() {
        return true;
    }
    CURSOR_HIDERS.fetch_sub(1, Ordering::SeqCst);
    release_mag_ref();
    false
}

/// 释放一次隐藏持有；最后一个持有者退出时恢复系统光标。幂等性由调用方保证
/// （只在 `acquire_cursor_hide` 成功时调用一次）。
pub fn release_cursor_hide() {
    if CURSOR_HIDERS.load(Ordering::SeqCst) == 0 {
        return; // 从没隐藏过，别把 MagShowSystemCursor(true) 打到别人的放大镜上
    }
    if CURSOR_HIDERS.fetch_sub(1, Ordering::SeqCst) == 1 {
        unsafe {
            let _ = MagShowSystemCursor(true);
        }
    }
    release_mag_ref();
}

/// 当前隐藏系统光标的持有者数（诊断与单测用）。
pub fn cursor_hide_holders() -> usize {
    CURSOR_HIDERS.load(Ordering::SeqCst)
}

fn register_lens_class(hinstance: HINSTANCE) -> Result<(), u32> {
    // unsafe 不变量：进程内恰好执行一次（CLASS_STATE 守卫）；lens_wndproc 是合法
    // extern "system" 函数且无跨线程状态（不碰 thread_local/静态可变数据）。
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(lens_wndproc),
        hInstance: hinstance,
        // unsafe 不变量：LoadCursorW(None, IDC_ARROW) 加载系统共享光标本，不拥有、不销毁。
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
        lpszClassName: w!("GuideSenseLensHost"),
        ..Default::default()
    };
    // unsafe 不变量：WNDCLASSEXW 各字段均合法；类名字符串为 w! 字面量（'static）。
    if unsafe { RegisterClassExW(&wc) } == 0 {
        // spike 用 Error::from_thread() 取 GetLastError；这里只留错误码进类型化错误。
        let code = windows::core::Error::from_thread().code().0 as u32;
        Err(code)
    } else {
        Ok(())
    }
}

/// 宿主窗口过程：命中测试全窗透明（点击穿透）、拒绝激活（不抢焦点）。
/// 与 spike 的差异：WM_DESTROY 不再 `PostQuitMessage`——透镜是 sidecar 主循环里的
/// 一个窗口，退出决定权在宿主，不能因销毁一个辅助窗而终止整个消息循环。
unsafe extern "system" fn lens_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        // 其余消息交给系统默认处理（spike 同款，已实测点击穿透/不抢焦点）。
        // unsafe 不变量：lib.rs 开了 unsafe_op_in_unsafe_fn，本 extern fn 体内需显式块。
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// 取当前系统光标物理坐标（spike `GetCursorPos` 用法保留）。
pub fn cursor_position() -> Option<(i32, i32)> {
    let mut pt = POINT::default();
    // unsafe 不变量：pt 为栈上可写 POINT，系统仅填充坐标。
    if unsafe { GetCursorPos(&mut pt) }.is_err() {
        None
    } else {
        Some((pt.x, pt.y))
    }
}

/// 取光标所在显示器的（工作区, 显示器范围）物理矩形；失败返回 None（spike
/// `MonitorFromPoint(MONITOR_DEFAULTTONEAREST)` + `GetMonitorInfoW` 用法保留）。
pub fn monitor_bounds(cursor: (i32, i32)) -> Option<(Bounds, Bounds)> {
    let pt = POINT {
        x: cursor.0,
        y: cursor.1,
    };
    // unsafe 不变量：只读查询；MONITORINFO.cbSize 已按结构大小填好（API 契约要求）。
    let hmon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(hmon, &mut mi) }.as_bool() {
        let work = [
            mi.rcWork.left,
            mi.rcWork.top,
            mi.rcWork.right,
            mi.rcWork.bottom,
        ];
        let monitor = [
            mi.rcMonitor.left,
            mi.rcMonitor.top,
            mi.rcMonitor.right,
            mi.rcMonitor.bottom,
        ];
        Some((work, monitor))
    } else {
        None
    }
}

/// 上次 `take_quit_request` 以来是否泵到过 WM_QUIT（OCR @865：原实现 Peek 后直接
/// Dispatch 吞掉退出信号，只返回条数——「假成功」，调用方无从得知）。
static QUIT_SEEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 取出并清除 WM_QUIT 记录（pump_messages 置位）。
pub fn take_quit_request() -> bool {
    QUIT_SEEN.swap(false, std::sync::atomic::Ordering::SeqCst)
}

/// 非阻塞泵本线程消息队列（Translate + Dispatch 到清空，返回处理条数）。
/// 透镜宿主窗口的点击穿透依赖持续泵消息；上层主循环每帧调用一次即可，
/// 不要为此在库内起定时器（spike 实测 `WM_TIMER` 16ms 只有约 40Hz）。
pub fn pump_messages() -> u32 {
    let mut n = 0u32;
    loop {
        let mut msg = MSG::default();
        // unsafe 不变量：PeekMessageW 仅出队本线程消息，PM_REMOVE 保证不重复处理；
        // None = 不按窗口过滤（与 lens 同线程的其它窗口一并消化）。
        if !(unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }).as_bool() {
            break;
        }
        n += 1;
        if msg.message == windows::Win32::UI::WindowsAndMessaging::WM_QUIT {
            QUIT_SEEN.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        // SAFETY: msg 刚由 PeekMessageW 填充且未处理。
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- 测试专用：构造“已关闭”的 Lens 句柄走错误路径，绝不创建真实窗口、
    // 绝不调用任何影响显示的 Mag*/CreateWindow API（真机透镜验证属 owner 人工清单）。----
    fn closed_lens() -> Lens {
        Lens {
            host: HWND(std::ptr::null_mut()),
            lens: HWND(std::ptr::null_mut()),
            width: 220,
            height: 160,
            zoom: 2.0,
            mode: LensMode::Center,
            cursor_mode: CursorMode::Magnified,
            closed: true,
            holds_mag_ref: false,
            hid_cursor: false,
            stats: LensStats {
                updates: 0,
                source_ok: 0,
                source_fail: 0,
                host_fail: 0,
                transform_ok: false,
                filter_ok: false,
                cursor_show_ok: false,
                layered_ok: false,
                capture_excluded: None,
            },
        }
    }

    // ---- spike 实测值锁定（RESULTS.md §3 / README「局部放大镜行为」）----

    /// RESULTS.md §3 居中样例：cursor=(747,776)、220×160、2x →
    /// LENS_POS=(637,696)、LENS_SOURCE=(692,736,802,816)、CENTERED=true、OFFSET=(0,0)。
    #[test]
    fn center_frame_matches_spike_sample() {
        let p = plan_frame(LensMode::Center, (747, 776), 220, 160, 2.0, None);
        assert_eq!((p.host_x, p.host_y), (637, 696));
        assert_eq!(p.src, [692, 736, 802, 816]);
        assert_eq!(p.cursor_offset, (0, 0));
        assert!(p.centered);
    }

    /// RESULTS.md §3 末帧样例：cursor=(133,640) → POS=(23,560)、SOURCE=(78,600,188,680)。
    #[test]
    fn center_frame_matches_spike_last_sample() {
        let p = plan_frame(LensMode::Center, (133, 640), 220, 160, 2.0, None);
        assert_eq!((p.host_x, p.host_y), (23, 560));
        assert_eq!(p.src, [78, 600, 188, 680]);
        assert!(p.centered);
    }

    /// RESULTS.md §3 偏移样例：cursor=(119,640)、offset(24,24) → POS=(143,664)、
    /// SOURCE=(64,600,174,680)、LENS_CURSOR_OFFSET=(134,104)、CENTERED=false。
    #[test]
    fn offset_frame_matches_spike_sample() {
        let p = plan_frame(LensMode::Offset(24, 24), (119, 640), 220, 160, 2.0, None);
        assert_eq!((p.host_x, p.host_y), (143, 664));
        assert_eq!(p.src, [64, 600, 174, 680]);
        assert_eq!(p.cursor_offset, (134, 104));
        assert!(!p.centered);
    }

    /// README 边缘夹取语义：底边夹取后 cursor_offset.y 为负（窗口中心在光标上方）、
    /// 源矩形仍按整数化倍率锚定光标（光标下内容不错位）。
    #[test]
    fn center_clamped_bottom_keeps_cursor_anchor() {
        let b: Bounds = [0, 0, 1536, 864]; // spike 机 1920×1080@125% 物理
        let p = plan_frame(LensMode::Center, (700, 820), 220, 160, 2.0, Some(b));
        assert_eq!(p.host_y, b[3] - 160); // 夹到底
        assert_eq!(p.cursor_offset.1, p.host_y + 80 - 820);
        assert!(p.cursor_offset.1 < 0);
        assert!(!p.centered);
        // zoom_x = 220/110 = 2：qx=0 → src 顶 = cursor.y - round(qy/2)
        assert_eq!(
            p.src[1],
            820 - ((820 - p.host_y) as f32 / 2.0).round() as i32
        );
    }

    /// README 左边夹取样例（LENS_CURSOR_OFFSET=(1,0) 型）：窗口贴左边界时偏移 +1、
    /// 纵向未夹取为 0，centered=false。
    #[test]
    fn center_clamped_left_reports_one_pixel_offset() {
        let b: Bounds = [0, 0, 1536, 864];
        let p = plan_frame(LensMode::Center, (109, 400), 220, 160, 2.0, Some(b));
        assert_eq!((p.host_x, p.host_y), (0, 320));
        assert_eq!(p.cursor_offset, (1, 0));
        assert!(!p.centered);
    }

    /// 偏移模式越界翻转（spike update_lens Offset 分支）：贴右边时镜像到光标左侧。
    #[test]
    fn offset_flips_at_right_edge() {
        let b: Bounds = [0, 0, 200, 100];
        let p = plan_frame(LensMode::Offset(24, 0), (150, 50), 100, 40, 2.0, Some(b));
        // 174 + 100 > 200 → x = 150 - 24 - 100 = 26；y = 50 + 0 = 50（未越界）。
        assert_eq!((p.host_x, p.host_y), (26, 50));
        assert!(!p.centered);
    }

    /// 取不到显示器信息（bounds=None）时不夹取——spike `have_bounds=false` 分支。
    #[test]
    fn no_bounds_skips_clamping() {
        let p = plan_frame(LensMode::Center, (-50, -50), 220, 160, 2.0, None);
        assert_eq!((p.host_x, p.host_y), (-160, -130));
    }

    /// 退化区间（窗口大于边界跨度）：max→min 后者生效，与 spike 同序（记录现状）。
    #[test]
    fn degenerate_bounds_window_larger_than_span_follows_spike_order() {
        let b: Bounds = [0, 0, 100, 100];
        let p = plan_frame(LensMode::Center, (50, 50), 200, 200, 2.0, Some(b));
        assert_eq!((p.host_x, p.host_y), (-100, -100));
    }

    #[test]
    fn source_size_rounds_with_floor_one() {
        assert_eq!(source_size(220, 160, 2.0), (110, 80));
        assert_eq!(source_size(280, 210, 1.75), (160, 120)); // 产品默认整除
        assert_eq!(source_size(280, 210, 1.25), (224, 168));
        assert_eq!(source_size(10, 10, 64.0), (1, 1)); // 下限 1（spike max(1)）
    }

    #[test]
    fn clamp_zoom_bands_and_nan() {
        assert_eq!(clamp_zoom(1.0), ZOOM_MIN);
        assert_eq!(clamp_zoom(3.0), ZOOM_MAX);
        assert_eq!(clamp_zoom(1.75), 1.75);
        assert_eq!(clamp_zoom(f32::NAN), DEFAULT_ZOOM);
    }

    #[test]
    fn parse_offset_accepts_trimmed_and_rejects_shapes() {
        assert_eq!(parse_offset("24,24"), Some((24, 24)));
        assert_eq!(parse_offset(" -2, 7 "), Some((-2, 7)));
        assert_eq!(parse_offset(""), None);
        assert_eq!(parse_offset("24"), None);
        assert_eq!(parse_offset("a,b"), None);
        assert_eq!(parse_offset("1,2,3"), None);
        assert_eq!(parse_offset("24,"), None);
    }

    #[test]
    fn cursor_mode_defaults_and_flags() {
        assert_eq!(
            CursorMode::default_for(LensMode::Center),
            CursorMode::Magnified
        );
        assert_eq!(
            CursorMode::default_for(LensMode::Offset(24, 24)),
            CursorMode::System
        );
        assert!(CursorMode::Magnified.show_magnified() && !CursorMode::Magnified.show_system());
        assert!(!CursorMode::System.show_magnified() && CursorMode::System.show_system());
        assert!(CursorMode::Both.show_magnified() && CursorMode::Both.show_system());
    }

    /// 工作区选择（spike rcWork/rcMonitor 规则）：任务栏区域（工作区外）改用显示器范围。
    #[test]
    fn pick_bounds_taskbar_uses_monitor_rect() {
        let work: Bounds = [0, 0, 1536, 824]; // 底边让出任务栏
        let monitor: Bounds = [0, 0, 1536, 864];
        assert_eq!(pick_bounds(work, monitor, (700, 500)), work);
        assert_eq!(pick_bounds(work, monitor, (700, 850)), monitor);
        // 边界值：rcWork 不含 right/bottom（spike 比较为 < right / < bottom）。
        assert_eq!(pick_bounds(work, monitor, (700, 824)), monitor);
        assert_eq!(pick_bounds(work, monitor, (1536, 500)), monitor);
    }

    // ---- 选项校验与错误路径（不触碰任何窗口/显示 API）----

    #[test]
    fn canonical_clamps_and_rejects() {
        let o = LensOptions {
            zoom: 9.0,
            ..LensOptions::default()
        };
        assert_eq!(o.canonical().unwrap().zoom, ZOOM_MAX);
        let bad_size = LensOptions {
            width: 0,
            ..LensOptions::default()
        };
        assert!(matches!(
            bad_size.canonical(),
            Err(LensError::InvalidOptions(_))
        ));
        let bad_zoom = LensOptions {
            zoom: f32::NAN,
            ..LensOptions::default()
        };
        assert!(matches!(
            bad_zoom.canonical(),
            Err(LensError::InvalidOptions(_))
        ));
        // spike phase-0 参数经默认路径仍受 PRD 区间夹取。
        assert_eq!(clamp_zoom(2.0), 2.0);
    }

    #[test]
    fn at_dpi_scales_logical_default_size() {
        // 产品默认 280×210 逻辑：@125% → 350×263 物理（0.25→远离零舍入进位）。
        let o = LensOptions::at_dpi(1.75, 120);
        assert_eq!((o.width, o.height), (350, 263));
        assert_eq!(LensOptions::default().width, 280);
    }

    #[test]
    fn closed_lens_rejects_display_calls() {
        let mut l = closed_lens();
        assert!(matches!(
            l.set_source([0, 0, 10, 10]),
            Err(LensError::Closed)
        ));
        assert!(matches!(l.set_zoom(1.5), Err(LensError::Closed)));
        assert!(l.is_closed());
        assert_eq!(l.stats().source_fail, 0); // 未触碰 MagSetWindowSource
    }

    #[test]
    fn closed_lens_update_plans_without_touching_display() {
        let mut l = closed_lens(); // 220×160 / 2.0 / Center
        let p = l.update((747, 776), None);
        assert_eq!((p.host_x, p.host_y), (637, 696));
        let s = l.stats();
        assert_eq!((s.updates, s.source_ok, s.source_fail), (0, 0, 0));
    }

    #[test]
    fn close_is_idempotent_on_null_handles() {
        // 已关闭 + null 句柄：close() 直接返回；Drop 路径无 IsWindow/DestroyWindow 调用。
        let mut l = closed_lens();
        l.close();
        l.close();
        assert!(l.is_closed());
    }

    #[test]
    fn error_display_has_code_and_message() {
        let e = LensError::CreateWindow("host", 5);
        let s = e.to_string();
        assert!(
            s.contains("CreateWindowExW(host)") && s.contains("0x00000005"),
            "{s}"
        );
        assert_eq!(LensError::Closed.to_string(), "lens already closed");
    }
}
