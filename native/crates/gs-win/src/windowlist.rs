//! 顶层窗口枚举与目标窗状态查询：批 6「显式选定演示窗口」的 Win32 侧
//! （`docs/决策记录/ADR-0009-PlanB舞台源显式选择演示窗口.md` 决策 1/3/4，
//! 条目形状对齐 `native/crates/gs-protocol/src/window.rs` 的 `WindowListEntry`）。
//!
//! 为什么需要它：Plan B 舞台源不再跟随前台窗口，改由用户在设置页候选列表里点选。
//! 列表由 sidecar 出，本模块就是「出列表」的那条机械通路。`EnumWindows` 天然按
//! Z 序自上而下回调，所以返回值第一条通常就是用户此刻正看着的窗，控制面按序渲染即可。
//!
//! 过滤口径（决策 3 的两类处理，别混）：
//! - **剔除**（不进列表）：不可见；标题与进程名都拿不到（无任何标识）；`WS_EX_TOOLWINDOW`
//!   工具窗；**属于本进程的窗口**（`GetWindowThreadProcessId` 的 PID == `GetCurrentProcessId()`）；
//!   DWM cloaked 幽灵窗；`exclude` 里的句柄。
//!   「本进程」用 PID 自判而不是靠调用方传列表——sidecar 忘了传就会把自家覆盖层/工具条/
//!   舞台列给用户选（选了必挂），PID 判据把这条路堵死；`exclude` 只作二次排除（例如主进程
//!   侧另有的宿主窗）。
//! - **保留并带原因**（`WindowInfo::unfit`）：`WS_EX_NOREDIRECTIONBITMAP` →
//!   [`WindowUnfit::NotCapturable`]；客户区宽或高为 0 → [`WindowUnfit::ZeroClient`]。
//!   决策 3 明确「不可捕获但可枚举的窗口保留并标灰给原因」，UI 要显示它们，故**不剔**。
//! - 最小化窗口照常列出（`IsWindowVisible` 对最小化窗为真）：选中一个最小化的窗是合法
//!   意图，[`state`] 报 `Minimized`，调用方按决策补充 4 走「暂停」而非失效。
//! - 几何是**客户区的屏幕矩形**：`GetClientRect` 给宽高、`ClientToScreen` 给客户区左上角的
//!   屏幕坐标。口径必须跟画面一致——sidecar 用 WGC `CreateForWindow` 采到的是**客户区画面**
//!   （不含标题栏与边框），覆盖层再按 `origin`/`size` 把它铺回屏幕；若给 `GetWindowRect`，
//!   上屏画面会整体下移一个标题栏高度、宽高各多一圈边框。需要 DWM 可见边框（含圆角与投影
//!   那圈，`DWMWA_EXTENDED_FRAME_BOUNDS`）时另说，本批不做。
//! - 标题不落日志（决策补充 6），**进程名可以落**（它就是 `name.exe`，不含路径）。
//! - 一次枚举只在打开选择器/点刷新时跑，不在逐帧热路径上；为把判据集中到 [`verdict`]，
//!   每个可见窗固定约 10 次 Win32 调用（含 `GetClientRect`/`ClientToScreen`/`OpenProcess`/
//!   `QueryFullProcessImageNameW`/`CloseHandle`），不做提前短路——桌面顶层窗量级几十到一二百，
//!   可接受。
//!
//! 句柄一律以 `isize` 进出：`HWND` 是本 crate 的布局细节，不外泄给 gs-sidecar，
//! 免得调用方也被迫依赖 `windows` crate。

use windows::core::{BOOL, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClientRect, GetWindowLongPtrW, GetWindowTextW, GetWindowThreadProcessId,
    IsIconic, IsWindow, IsWindowVisible, GWL_EXSTYLE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
    WINDOW_EX_STYLE,
};

/// 候选列表条数上限（协议侧 `WindowList` 的注释引用了这个名字）。
pub const WINDOW_LIST_MAX: usize = 32;

/// `GetWindowTextW` 的标题缓冲（UTF-16 单元数）。Win32 标题长度没有硬上限，候选列表只
/// 用于人眼挑选，512 单元足够；超长标题在缓冲末尾截断，截在代理对中间时由
/// [`decode_utf16_units`] 丢掉那半个代理（不 panic）。
const TITLE_BUF_UNITS: usize = 512;

/// 进程镜像路径缓冲（UTF-16 单元数）。`MAX_PATH` 是 260，但长路径进程可给到 32K；
/// 这里只取末段文件名，1024 单元足够，超出即当取不到（空串）。
const PATH_BUF_UNITS: usize = 1024;

/// 列出但不可当选的原因。镜像 `gs_protocol::window::WindowUnfitReason`（定义权在协议，
/// 本枚举是本 crate 的无 serde/ts-rs 版本），接线时一行 `match` 映射过去。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowUnfit {
    /// 带 `WS_EX_NOREDIRECTIONBITMAP`：没有重定向位图，`CreateForWindow` 拿不到内容。
    NotCapturable,
    /// 客户区宽/高为 0：此刻没有可捕获的画面（与 [`WindowInfo::size`] 同一口径）。
    ZeroClient,
}

/// 候选列表里的一条。几何是**物理像素**屏幕坐标（进程已 Per-Monitor v2，见 [`crate::dpi`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    /// 句柄数值（`HWND.0`）。不会为 0：零句柄进不了结果。
    pub hwnd: isize,
    /// 窗口标题（非法码元已逐个丢弃）。与 [`WindowInfo::process`] 不会同时为空——
    /// 两个标识都拿不到的窗已被剔除。
    pub title: String,
    /// 进程名，仅 `name.exe`（不含路径，可落日志）。取不到（进程已退出、无权限、
    /// 属于本进程）时为空串。
    pub process: String,
    /// **客户区**左上角的屏幕坐标（`ClientToScreen`）。副屏在主屏左侧时为负——负值合法，别夹到 0。
    pub origin: (i32, i32),
    /// 客户区宽高，与 [`WindowInfo::origin`] 同一口径，也是 WGC 采到的画幅。
    /// 标了 [`WindowUnfit::ZeroClient`] 的条目这里有一维为 0。
    pub size: (u32, u32),
    /// 不可当选原因；`None` = 可正常选为舞台。
    pub unfit: Option<WindowUnfit>,
}

/// 目标窗此刻能不能当舞台源用——ADR-0009 决策 4 的「目标窗口有效性门控」，
/// 取代原 §7.3 的前台归属门控。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowState {
    /// 存活且未最小化：正常推进跟踪与失配计时。
    Live,
    /// 句柄为 0 或 `IsWindow` 为假：窗口已销毁（或句柄在本进程内失效）→ 走源失效链回 `IDLE`。
    Invalid,
    /// `IsIconic` 为真：**暂停**语义。不清源、不等重选，恢复后自动重起会话（决策补充 4）。
    Minimized,
}

/// 查目标窗状态。给 sidecar 的每拍门控用，入参是 [`list_candidates`] 交出去、又经控制面
/// 回传的句柄数值。取不到状态一律按 [`WindowState::Invalid`]（决策 4 的保守分支）。
pub fn state(hwnd: isize) -> WindowState {
    if hwnd == 0 {
        return WindowState::Invalid;
    }
    let h = HWND(hwnd as *mut core::ffi::c_void);
    // SAFETY: `IsWindow` 的契约是对任意值（含无效/已销毁句柄）只返回 FALSE，不解引用入参；
    // 这里已排除 0。句柄数值由控制面从**同一桌面会话**回传，同一会话内 `HWND` 跨进程有效
    // （本模块枚举的就是别的进程的窗，`IsIconic`/`GetClientRect` 同样照用不误）；只有窗口
    // 真的销毁后才返回 FALSE——那正是本判据要抓的情形。
    if !unsafe { IsWindow(Some(h)) }.as_bool() {
        return WindowState::Invalid;
    }
    // SAFETY: 上一行刚确认该句柄在本进程内是一个存在的窗口，`IsIconic` 只需要这个前提。
    if unsafe { IsIconic(h) }.as_bool() {
        return WindowState::Minimized;
    }
    WindowState::Live
}

/// 枚举可见顶层候选窗，**保持 Z 序**（自上而下）。
///
/// - `exclude`：额外剔除的句柄（调用方自己的宿主窗等）。传空即可，不必含 0；
///   本进程窗口由 PID 判据自动剔，不依赖这个参数。
/// - `limit`：软上限，先与 [`WINDOW_LIST_MAX`] 取小。收集到条数即停止枚举（不是「枚举完
///   再截断」），省掉扫完整个桌面的开销。`limit`（夹取后）为 0 时直接返回空表，一个 API 都不调。
///
/// 无桌面会话（服务/远程上下文）下返回空表；这不是错误，UI 侧应显示「未枚举到窗口」。
pub fn list_candidates(exclude: &[isize], limit: usize) -> Vec<WindowInfo> {
    let limit = limit.min(WINDOW_LIST_MAX);
    if limit == 0 {
        return Vec::new();
    }
    // 属性拷进 Collector：`WNDENUMPROC` 是 fn 指针，回调只能拿到一个裸指针，想直接挂
    // 借用引用就得在 `*mut Collector` 上写显式生命周期——多拷一个小 Vec 换掉这层噪音。
    let mut ctx = Collector {
        exclude: exclude.to_vec(),
        // SAFETY: `GetCurrentProcessId` 无入参、恒成功，返回本进程 PID（用作自判据）。
        own_pid: unsafe { GetCurrentProcessId() },
        limit,
        out: Vec::new(),
    };
    let raw = &mut ctx as *mut Collector;
    // SAFETY: `ctx` 在本帧内存活到 `EnumWindows` 返回，回调在返回前于同一线程同步执行完毕，
    // 只读写 `ctx` 指向的字段、不外传该指针；同线程不会有两个枚举并发
    // （同 `spotlayer_tests.rs:103-111` 的 `z_indices` 手法）。
    // 返回值刻意丢弃：`EnumWindows` 为假只表示系统级失败，此时已收集到的部分仍然有效，
    // 选择器宁可少几项也别交空表（到数停枚举那条 FALSE 不算失败，不会走到这）。
    let _ = unsafe { EnumWindows(Some(collect_cb), LPARAM(raw as isize)) };
    ctx.out
}

/// [`verdict`] 的输入：一个窗的全部判据属性（都是已取到的 bool，无句柄、无 Win32 调用），
/// 所以「剔什么/留什么/标什么原因」这条决策可以在无桌面会话下表驱动单测（决策 7）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct WindowFacts {
    /// 标题与进程名都为空 ⇒ 拿不到任何标识。
    pub unnamed: bool,
    pub tool_window: bool,
    pub own_process: bool,
    pub excluded: bool,
    pub cloaked: bool,
    /// 客户区宽/高为 0（保留，标 `ZeroClient`）。
    pub zero_size: bool,
    /// `WS_EX_NOREDIRECTIONBITMAP`（保留，标 `NotCapturable`）。
    pub no_redirect_bitmap: bool,
}

/// 过滤与标灰的唯一裁决点。
///
/// 返回 `None` = 剔除；`Some(None)` = 入选且可正常当选；`Some(Some(u))` = 入选但带原因
/// （决策 3 的「保留并标灰」）。两条保留原因同时成立时取 `NotCapturable`：它是结构性的
/// （该窗永远采不到，选了就必挂），而 `ZeroClient` 可能只是暂时被压成 0×0——先报更硬的原因，
/// 免得用户看到一个「过会儿就能选」的假希望。
///
/// 可见性判据（`IsWindowVisible`）刻意不在这里：它在 [`probe`] 调用点短路，理由是给
/// 不可见窗去 `OpenProcess` 取进程名纯属浪费、且可能触发安全软件噪音。
pub(crate) fn verdict(f: &WindowFacts) -> Option<Option<WindowUnfit>> {
    if f.unnamed || f.tool_window || f.own_process || f.excluded || f.cloaked {
        return None;
    }
    if f.no_redirect_bitmap {
        return Some(Some(WindowUnfit::NotCapturable));
    }
    if f.zero_size {
        return Some(Some(WindowUnfit::ZeroClient));
    }
    Some(None)
}

/// UTF-16 码元 → String：非法码元（孤立代理）**逐个丢弃**，不 panic、也不塞替换字符——
/// 标题只用于人眼挑选，列表里冒出一个 U+FFFD 比少一个字符更刺眼。合法代理对正常合成。
pub(crate) fn decode_utf16_units(units: &[u16]) -> String {
    core::char::decode_utf16(units.iter().copied())
        .filter_map(|r| r.ok())
        .collect()
}

/// 路径 → 末段文件名（`C:\Windows\System32\notepad.exe` → `notepad.exe`）。
/// 两种分隔符都认（`\\?\` 前缀与 UNC 路径按普通段处理），末尾分隔符先剥掉，
/// 盘符根（`C:\`）退化成 `C:`——反正不是进程名，调用方按空处理也无妨。
pub(crate) fn file_name(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['\\', '/']);
    match trimmed.rfind(['\\', '/']) {
        Some(i) => &trimmed[i + 1..],
        None => trimmed,
    }
}

/// 屏幕矩形的一条边长（`hi - lo`，非正归零）。`lo`/`hi` 都可以是负数——副屏在主屏左侧时
/// 整个矩形落在负半轴，长度仍是正的。
fn extent(lo: i32, hi: i32) -> u32 {
    hi.saturating_sub(lo).max(0) as u32
}

/// 单个窗的探测：属性取齐 → [`verdict`] 裁决 → 组装条目。
fn probe(h: HWND, c: &Collector) -> Option<WindowInfo> {
    // SAFETY: `h` 由 `EnumWindows` 在本次同步回调里给出，Win32 保证此刻该窗口存在；
    // `IsWindowVisible` 只读该窗属性，无副作用。
    if !unsafe { IsWindowVisible(h) }.as_bool() {
        return None;
    }
    let raw = h.0 as isize;
    let (pid, process) = process_of(h, c.own_pid);
    let title = title_of(h);
    let ex = ex_style(h);
    // 拿不到客户区几何 ⇒ 没有可上报的画面矩形（舞台源矩形要靠它换算），直接剔，不进 facts。
    let ((x, y), (w, hg)) = client_geom(h)?;
    // 最小化窗的客户区会被系统压成 0×0（`SIZE_MINIMIZED`），若据此标 `ZeroClient` 就让条目
    // 在 UI 里置灰——可 ADR-0009 补充 4 定的是「最小化 = 暂停，不是不可当选」：选中一个
    // 最小化的窗是合法意图（恢复后自动重起会话），所以这里把 iconic 单独拎出来，不参与尺寸判据。
    // 代价是最小化条目带的 `-32000` 占位矩形没有画面意义，UI 只用标题与进程名，不画它。
    // SAFETY: `h` 由 `EnumWindows` 在本次同步回调里给出，窗口此刻存在；`IsIconic` 只读属性。
    let minimized = unsafe { IsIconic(h) }.as_bool();
    let facts = WindowFacts {
        unnamed: title.is_empty() && process.is_empty(),
        tool_window: has_ex(ex, WS_EX_TOOLWINDOW),
        own_process: pid != 0 && pid == c.own_pid,
        excluded: c.exclude.contains(&raw),
        cloaked: is_cloaked(h),
        // 一套口径：`w`/`hg` 就是客户区宽高，不再另查窗口矩形（避免两套判据打架）。
        zero_size: !minimized && (w == 0 || hg == 0),
        no_redirect_bitmap: has_ex(ex, WS_EX_NOREDIRECTIONBITMAP),
    };
    let unfit = verdict(&facts)?;
    Some(WindowInfo {
        hwnd: raw,
        title,
        process,
        origin: (x, y),
        size: (w, hg),
        unfit,
    })
}

/// 标题（空标题的判定语义：长度 0 或全被丢弃 ⇒ 空串）。
fn title_of(h: HWND) -> String {
    let mut buf = [0u16; TITLE_BUF_UNITS];
    // SAFETY: `buf` 是本帧可写的 `TITLE_BUF_UNITS` 单元缓冲；`GetWindowTextW` 至多写入给定
    // 单元数个 UTF-16 并返回实际长度（不含终止 NUL），不越过切片末尾。
    let n = unsafe { GetWindowTextW(h, &mut buf) };
    let n = n.clamp(0, buf.len() as i32) as usize;
    decode_utf16_units(&buf[..n])
}

/// 客户区的屏幕矩形 → `((origin), (size))`；任一步失败 ⇒ `None`（该窗不进列表）。
///
/// 为什么不用 `GetWindowRect` 再自己减边距：DWM 圆角窗的非客户区边距不等于 SystemMetrics
/// 那个数（左右各 8、上 31 只是 100% 缩放的常见值，缩放与主题一变就偏），且画面本来就不含
/// 标题栏——`GetClientRect` + `ClientToScreen` 是直接给出正确答案的两个 API。
fn client_geom(h: HWND) -> Option<((i32, i32), (u32, u32))> {
    let mut cr = RECT::default();
    // SAFETY: `cr` 是本帧栈上的可写 `RECT`，指针指向它自身且同生命周期；`h` 此刻有效。
    // 该 API 的 left/top 恒 0，right/bottom 即客户区宽高。
    unsafe { GetClientRect(h, &mut cr as *mut RECT) }.ok()?;
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: `pt` 是本帧可写的 `POINT`（两个 `i32`，无填充，与 Win32 `LPPOINT` 布局一致，
    // 64 位下仍是 8 字节）；调用就地读写它，把客户区坐标换算为屏幕坐标。返回值是 BOOL，
    // 假 ⇒ 换算失败（窗已无效一类），按取不到几何处理。坐标有符号，副屏负值原样保留。
    if !unsafe { ClientToScreen(h, &mut pt as *mut POINT) }.as_bool() {
        return None;
    }
    Some(client_screen_rect(&cr, pt))
}

/// 组装几何（纯函数，便于无桌面单测）：原点取换算后的屏幕点，宽高只认 `right`/`bottom`
/// （负值归零）。
fn client_screen_rect(cr: &RECT, pt: POINT) -> ((i32, i32), (u32, u32)) {
    ((pt.x, pt.y), (extent(0, cr.right), extent(0, cr.bottom)))
}

/// 是否被 DWM 隐匿（cloaked）。Win11 上不加这条会列出一堆幽灵窗：别的虚拟桌面、挂起的
/// UWP/商店应用、被 shell 藏起来的窗，`IsWindowVisible` 一律为真，屏幕上却根本不存在。
/// 属性读不到时按**未 cloaked** 处理（DWM 未运行等），宁可多列一项让人自己划走。
fn is_cloaked(h: HWND) -> bool {
    let mut flags: u32 = 0;
    // SAFETY: `flags` 是本帧栈上的 `u32`，末参传它的真实字节数；`DWMWA_CLOAKED` 的出参约定
    // 就是 4 字节无符号位标志（`DWM_CLOAKED_APP`/`_SHELL`/`_INHERITED`）。失败时不读该值。
    let r = unsafe {
        DwmGetWindowAttribute(
            h,
            DWMWA_CLOAKED,
            &mut flags as *mut u32 as *mut core::ffi::c_void,
            core::mem::size_of::<u32>() as u32,
        )
    };
    r.is_ok() && flags != 0
}

/// 扩展样式原始位（`GetWindowLongPtrW` 失败返回 0，即「所有具名位都没置」，保守可接受）。
fn ex_style(h: HWND) -> u32 {
    // SAFETY: `h` 此刻有效；该调用只读样式，无副作用。
    (unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) }) as u32
}

fn has_ex(style: u32, bit: WINDOW_EX_STYLE) -> bool {
    style & bit.0 != 0
}

/// `(pid, 进程名)`。本进程窗不取名字（反正按 `own_process` 剔掉，省一次 `OpenProcess`）；
/// 任何一步失败都给空串，绝不 panic——第三方进程的镜像路径本就可能因权限拿不到。
fn process_of(h: HWND, own_pid: u32) -> (u32, String) {
    let mut pid: u32 = 0;
    // SAFETY: `&mut pid` 指向本帧的 4 字节可写整数；`GetWindowThreadProcessId` 传非空 out
    // 参数时写它，句柄此刻有效。返回值（线程 id）不需要。
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    if pid == 0 || pid == own_pid {
        return (pid, String::new());
    }
    (pid, process_name(pid))
}

/// 进程镜像路径的末段文件名；取不到给空串。
fn process_name(pid: u32) -> String {
    // `PROCESS_QUERY_LIMITED_INFORMATION`（非 `PROCESS_QUERY_INFORMATION`）：对受保护进程与
    // 64 位进程在 32 位调用方下也能成功，且不需要 `PROCESS_VM_READ`。
    // SAFETY: 三个参数都是本帧内的可写缓冲/长度，`chars` 进出都是单元容量（Win32 约定），
    // `PWSTR` 指向 `buf` 首元素；句柄成功返回后立即在下方关闭，不跨线程使用。
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return String::new();
    };
    let mut buf = [0u16; PATH_BUF_UNITS];
    let mut chars = buf.len() as u32;
    let path = match unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut chars,
        )
    } {
        Ok(()) => {
            let n = (chars as usize).min(buf.len());
            decode_utf16_units(&buf[..n])
        }
        // 失败时 `chars` 被改写成「需要的长度」，不能拿去切缓冲——直接当取不到。
        Err(_) => String::new(),
    };
    // SAFETY: `handle` 是本函数上面 `OpenProcess` 成功返回、尚未关闭的句柄。
    let _ = unsafe { CloseHandle(handle) };
    file_name(&path).to_string()
}

/// `EnumWindows` 回调不能捕获环境，收集状态放调用帧上的结构，指针经 `LPARAM` 传入
/// （同 `spotlayer_tests.rs:84-100` 的先例）。
struct Collector {
    exclude: Vec<isize>,
    own_pid: u32,
    limit: usize,
    out: Vec<WindowInfo>,
}

/// # Safety
/// 只由 [`list_candidates`] 经 `EnumWindows` 调用：`lparam` 必须指向调用帧内有效的
/// [`Collector`]，回调在 `EnumWindows` 返回前于同一线程同步执行完（不逃逸、无并发）；
/// `hwnd` 由系统给出，回调期间该窗口有效。
unsafe extern "system" fn collect_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: 前提见本函数 `# Safety`——指针由 `list_candidates` 传入，指向仅本线程访问、
    // 且活到本次枚举结束的 Collector。
    let c = unsafe { &mut *(lparam.0 as *mut Collector) };
    if c.out.len() >= c.limit {
        return false.into(); // 到数即停：`WNDENUMPROC` 返回 FALSE 让 `EnumWindows` 提前结束
    }
    if let Some(w) = probe(hwnd, c) {
        c.out.push(w);
    }
    true.into()
}

#[cfg(test)]
#[path = "windowlist_tests.rs"]
mod windowlist_tests;
