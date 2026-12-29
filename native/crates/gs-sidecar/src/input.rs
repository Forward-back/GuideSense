//! M2：真实鼠标输入接入。
//!
//! 架构（ADR-0007 之外的 M2 决策，见报告）：
//! - 全局 `WH_MOUSE_LL` 低级鼠标钩子装在**专用泵线程**上：LL 钩子回调在“安装它的
//!   线程”的消息检索期间被系统调用，因此该线程必须自带 `GetMessage/DispatchMessage`
//!   泵（否则回调永不触发）。回调内只做极轻工作：读 `MSLLHOOKSTRUCT`、按共享原子
//!   快照决定是否吞键、`try_send` 领域事件进 `sync_channel`，然后 `CallNextHookEx`。
//! - 事件与“吞键开关”之间通过**共享原子快照**解耦（钩子读、driver 写），不经 driver
//!   回合，保证吞键在钩子侧即时生效（延迟敏感）。
//! - 光标走共享原子快照（`InputCursor`），**不入通道**：`WM_MOUSEMOVE` 频率极高，塞进
//!   cap 有限的通道会挤掉关键的 Press/Wheel。driver 每 tick 读最新光标即可。
//!
//! 生命周期：`install` 阻塞等到钩子安装结果（成功/失败/超时/槽位占用）；`InstalledHook` 的
//! `stop()` 与 `Drop()` 共用 `shutdown()`——`PostThreadMessageW(WM_QUIT)` +
//! `recv_timeout(1500ms)` join，超时 eprintln 后 detach（风格对齐 stage.rs）。unhook 在
//! 泵线程退出路径执行，且只有槽位所有者（`owner_tid` == 泵 tid）才摘钩+清槽；调用侧
//! 超时先置 `cancelled` 再投 WM_QUIT，晚醒的泵自摘钩退出——进程里不留悬挂的全局钩子，
//! 僵尸泵也不会误摘后来者的钩子（审查 H1/M5/L5）。
//!
//! 平台：sidecar 零 `windows` crate 依赖，一律窄 `extern "system"` FFI（同 stage.rs）。

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicIsize, AtomicU32, AtomicU8, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// 领域事件 + 纯解析函数（无真机即可断言）
// ---------------------------------------------------------------------------

/// 钩子产出的领域事件（原始 Win32 消息 → 状态机语义）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputEvent {
    /// 鼠标前进键 X2 按下（仅 XBUTTON2）。
    Press,
    /// 鼠标前进键 X2 松开（仅 XBUTTON2）。
    Release,
    /// 滚轮一格，带符号（正=上/远离用户，负=下）。值 = delta/WHEEL_DELTA 取整。
    WheelNotch(i8),
    /// 光标移动到屏幕物理坐标（仅供单测注入；真机路径走 InputCursor 快照）。
    CursorMove { x: i32, y: i32 },
}

/// WM_XBUTTONDOWN / WM_XBUTTONUP + HIWORD(xbutton) → 事件。非 X2（前进键）返回 None。
/// `msg` 为钩子 `wParam`（消息号）；`hiword` 为 `MSLLHOOKSTRUCT.mouseData` 高位
/// （XBUTTON1=1 / XBUTTON2=2）。
pub fn xbutton_event(msg: u32, hiword: u16) -> Option<InputEvent> {
    if hiword != XBUTTON2 {
        return None;
    }
    match msg {
        WM_XBUTTONDOWN => Some(InputEvent::Press),
        WM_XBUTTONUP => Some(InputEvent::Release),
        _ => None,
    }
}

/// 滚轮 `delta`（HIWORD(mouseData)，i16）→ 格数（±，0=无格）。
/// 高 DPI / 精细滚轮可能单格 < 120，按符号归一到 ±1；普通滚动 |delta|=120·k → ±k。
/// 结果钳制到 i8 域（避免异常 delta 造成溢出）。
pub fn wheel_notch(delta: i16) -> i8 {
    if delta == 0 {
        return 0;
    }
    let d = delta as i32;
    let n = d / WHEEL_DELTA; // 向零截断
    let n = if n == 0 {
        if d > 0 {
            1
        } else {
            -1
        }
    } else {
        n
    };
    n.clamp(-127, 127) as i8
}

// Win32 常量（仅本模块用到的子集；避免拉 windows crate）
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_MOUSEWHEEL: u32 = 0x020A;
const WM_XBUTTONDOWN: u32 = 0x020B;
const WM_XBUTTONUP: u32 = 0x020C;
const WM_QUIT: u32 = 0x0012;
const XBUTTON1: u16 = 1;
const XBUTTON2: u16 = 2;
const WHEEL_DELTA: i32 = 120;
const WH_MOUSE_LL: i32 = 14;
const HC_ACTION: i32 = 0;

// ---------------------------------------------------------------------------
// 吞放决策表（纯函数，无真机可断言——审查 M4/H2）
// ---------------------------------------------------------------------------

/// 钩子侧「发什么 / 吞不吞」决策表。
///
/// 参数：`msg`=钩子 wParam 消息号；`hiword`=`MSLLHOOKSTRUCT.mouseData` 高 16 位
/// （XBUTTON 消息=按钮号，WHEEL 消息=delta，按 i16 解释）；`enabled`=zoom.enabled 快照；
/// `wheel_swallow`=machine.state!=Idle 快照；`send_ok`=调用侧 try_send 结果；
/// `x2_swallowed`=此前 X2 down 是否被本钩吞过。
///
/// 返回 `(应投递的事件, 是否吞键, 新的 x2_swallowed 位)`。规则：
/// - X2 down：仅 enabled 发 `Press`；吞 = enabled && send_ok（记账失败必放行——
///   宁可不放大，也不吞浏览器导航）；置位 x2_swallowed。
/// - X2 up：**无条件发 `Release`**（enabled 中途翻转也必须释放，防卡放大态）；
///   吞 = **只看 x2_swallowed 位，不看 enabled**（H2：down 吞了而 up 放行，浏览器
///   收到孤立 up 照样前进）；位无条件清零。up 的放行/投递失败不回滚吞——保护
///   “不触发前进”是 PRD A3 验收项，丢 Release 由 Enabled 边沿/下一次 down 兜底。
/// - WHEEL：仅 enabled && wheel_swallow && notch≠0 发 `WheelNotch`；吞 = send_ok。
/// - 其他一切（X1/中键/左右键/移动/未知消息）：不吞不发——X1 留给 M3 标注。
pub fn swallow_decision(
    msg: u32,
    hiword: u16,
    enabled: bool,
    wheel_swallow: bool,
    send_ok: bool,
    x2_swallowed: bool,
) -> (Option<InputEvent>, bool, bool) {
    match msg {
        WM_XBUTTONDOWN => match xbutton_event(msg, hiword) {
            Some(InputEvent::Press) if enabled => (Some(InputEvent::Press), send_ok, send_ok),
            _ => (None, false, x2_swallowed),
        },
        WM_XBUTTONUP => {
            if xbutton_event(msg, hiword).is_some() {
                (Some(InputEvent::Release), x2_swallowed, false)
            } else {
                (None, false, x2_swallowed)
            }
        }
        WM_MOUSEWHEEL => {
            let notch = wheel_notch(hiword as i16);
            if enabled && wheel_swallow && notch != 0 {
                (Some(InputEvent::WheelNotch(notch)), send_ok, x2_swallowed)
            } else {
                (None, false, x2_swallowed)
            }
        }
        _ => (None, false, x2_swallowed),
    }
}

// ---------------------------------------------------------------------------
// 共享原子快照：driver 写、钩子读
// ---------------------------------------------------------------------------

/// 光标物理坐标快照（x,y 各打包为 i32 存入一个 AtomicI64）。
/// 单独 present 标志：泵收到首个 `WM_MOUSEMOVE` 前不误报 (0,0)。
#[derive(Debug, Default)]
pub struct InputCursor {
    packed: AtomicI64,
    present: AtomicBool,
}

impl InputCursor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self, x: i32, y: i32) {
        let v = ((x as u32 as i64) << 32) | (y as u32 as i64);
        self.packed.store(v, Ordering::Relaxed);
        self.present.store(true, Ordering::Release);
    }

    pub fn get(&self) -> Option<(i32, i32)> {
        if !self.present.load(Ordering::Acquire) {
            return None;
        }
        let v = self.packed.load(Ordering::Relaxed);
        let x = ((v >> 32) as u32) as i32;
        let y = ((v & 0xFFFF_FFFF) as u32) as i32;
        Some((x, y))
    }
}

/// driver 交给 start_driver 的输入端：事件接收 + 快照句柄 + 两个吞键开关。
/// driver 每 tick：`wheel_swallow = state != Idle`、`enabled_flag = stage.is_enabled()`。
pub struct InputSource {
    pub rx: Receiver<InputEvent>,
    pub cursor: Arc<InputCursor>,
    /// 缩放激活（machine.state != Idle）时置位 → 钩子吞掉滚轮（不滚动页面）。
    pub wheel_swallow: Arc<AtomicBool>,
    /// zoom.enabled 开启 → 钩子才吞 X2 / 才发事件。
    pub enabled_flag: Arc<AtomicBool>,
}

/// install 的另一半（发送端 + 快照句柄克隆）。
pub struct HookSink {
    tx: SyncSender<InputEvent>,
    cursor: Arc<InputCursor>,
    enabled_flag: Arc<AtomicBool>,
    wheel_swallow: Arc<AtomicBool>,
}

/// 建一对：`InputSource` 给 driver、`HookSink` 给钩子。
pub fn new_input_pump(cap: usize) -> (InputSource, HookSink) {
    let (tx, rx) = sync_channel::<InputEvent>(cap);
    let cursor = Arc::new(InputCursor::new());
    let enabled_flag = Arc::new(AtomicBool::new(false));
    let wheel_swallow = Arc::new(AtomicBool::new(false));
    let source = InputSource {
        rx,
        cursor: cursor.clone(),
        enabled_flag: enabled_flag.clone(),
        wheel_swallow: wheel_swallow.clone(),
    };
    let sink = HookSink {
        tx,
        cursor,
        enabled_flag,
        wheel_swallow,
    };
    (source, sink)
}

impl HookSink {
    /// 测试注入：克隆发送端手工塞 `InputEvent` 序列（真机路径由钩子消费 `sink.tx`，不 clone）。
    pub fn sender(&self) -> SyncSender<InputEvent> {
        self.tx.clone()
    }
}

impl InputSource {
    /// 每 tick **有界**消费事件（审查 H3）。
    ///
    /// 真机突发（快速滚轮 + 侧键）时，`while try_recv` 全量清空会把单个 tick 拖成 ms 级，
    /// Press/Release 这类状态迁移被迫排队。这里每 tick 最多取 `cap` 条，保持 **FIFO**：
    /// 队头事件最先处理（键序不错位），取不完的留到下一 tick（16ms 级延迟，滚轮增量
    /// 不因乱序丢失）。持续过载时通道触顶，钩子侧 `send_ok=false` 自动放行——丢的是
    /// 记账事件，吞键保证不破（红线见 driver/server 注释）。
    pub fn poll_front(&mut self, cap: usize) -> Vec<InputEvent> {
        let mut batch: Vec<InputEvent> = Vec::with_capacity(cap.min(64));
        while batch.len() < cap {
            match self.rx.try_recv() {
                Ok(ev) => batch.push(ev),
                Err(_) => break,
            }
        }
        batch
    }
}

/// 通道容量：60Hz tick 每 tick 最多消化数十事件，256 足够抗突发；背压时丢事件
/// 但**绝不吞键**（钩子侧 try_send 失败即放行）。
pub const CHANNEL_CAP: usize = 256;

/// 每 tick 事件消费上界（`InputSource::poll_front`）：tick 延迟有界（审查 H3）。
pub const POLL_BUDGET: usize = 64;

// ---------------------------------------------------------------------------
// 窄 Win32 FFI（user32 钩子 + 消息泵；kernel32 线程/模块/错误码）
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct MsLLHookStruct {
    pt: Point,
    mouse_data: u32,
    flags: u32,
    time: u32,
    dw_extra_info: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Msg {
    hwnd: *mut c_void,
    message: u32,
    w_param: usize,
    l_param: isize,
    time: u32,
    pt: Point,
}

#[link(name = "user32")]
extern "system" {
    fn SetWindowsHookExW(
        id_hook: i32,
        lpfn: extern "system" fn(i32, usize, isize) -> isize,
        h_mod: *mut c_void,
        thread_id: u32,
    ) -> *mut c_void;
    fn CallNextHookEx(hhk: *mut c_void, n_code: i32, w_param: usize, l_param: isize) -> isize;
    fn UnhookWindowsHookEx(hhk: *mut c_void) -> i32;
    fn GetMessageW(lp_msg: *mut Msg, hwnd: *mut c_void, min: u32, max: u32) -> i32;
    fn TranslateMessage(lp_msg: *const Msg) -> i32;
    fn DispatchMessageW(lp_msg: *const Msg) -> isize;
    fn PostThreadMessageW(id_thread: u32, msg: u32, w_param: usize, l_param: isize) -> i32;
    fn GetCursorPos(lp_point: *mut Point) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentThreadId() -> u32;
    fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
    fn GetLastError() -> u32;
}

// ---------------------------------------------------------------------------
// 钩子回调上下文（进程级唯一：单连接模型 + input_hook 默认关，不同时装两个）
// ---------------------------------------------------------------------------

/// 回调需要的轻量上下文。`hh` 在安装后回填（CallNextHookEx 首参，Win7+ 虽被忽略仍传）。
struct HookCtx {
    tx: SyncSender<InputEvent>,
    cursor: Arc<InputCursor>,
    enabled_flag: Arc<AtomicBool>,
    wheel_swallow: Arc<AtomicBool>,
    hh: AtomicIsize,
    /// 泵线程 tid：槽位所有权。退出路径与 shutdown 只有 owner 才 unhook+清槽（H1/M5/L5），
    /// 超时 detach 的僵尸泵晚醒后不会摘掉/清空后来者新装的钩子。
    owner_tid: u32,
    /// X2 down 是否被本钩吞过；up 的吞放只看这一位（不看 enabled），并即刻清零（H2 配对）。
    x2_swallowed: bool,
}

static HOOK_CTX: Mutex<Option<HookCtx>> = Mutex::new(None);

fn hook_slot<R>(f: impl FnOnce(&mut Option<HookCtx>) -> R) -> R {
    let mut g = HOOK_CTX.lock().unwrap_or_else(PoisonError::into_inner);
    f(&mut g)
}

/// LL 钩子回调。**运行在泵线程**（安装钩子的线程）。只做：判消息 → 读结构 → 按
/// 原子快照决定吞/放 → try_send。任何“发送失败”一律放行（记账让位于放行）。
extern "system" fn hook_proc(n_code: i32, w_param: usize, l_param: isize) -> isize {
    if n_code != HC_ACTION {
        return passthrough(n_code, w_param, l_param);
    }
    // SAFETY: n_code==HC_ACTION 时 lParam 为指向存活 MSLLHOOKSTRUCT 的合法指针。
    let ms = unsafe { &*(l_param as *const MsLLHookStruct) };
    let hiword = ((ms.mouse_data >> 16) & 0xFFFF) as u16;
    let msg = w_param as u32;

    if let Some(swallow) = hook_slot(|slot| {
        slot.as_mut().map(|ctx| {
            if msg == WM_MOUSEMOVE {
                // 光标只更新快照，永不吞、不进决策表。
                ctx.cursor.set(ms.pt.x, ms.pt.y);
                return false;
            }
            let enabled = ctx.enabled_flag.load(Ordering::Relaxed);
            let ws = ctx.wheel_swallow.load(Ordering::Relaxed);
            // 事件候选与 send_ok 无关（表内 ev 只由 msg/enabled/ws 决定），先取候选再记账；
            // 第二次调用仅让 swallow/bit 消化 send_ok。
            let (cand, _, _) = swallow_decision(msg, hiword, enabled, ws, false, ctx.x2_swallowed);
            let send_ok = match cand {
                Some(ev) => ctx.tx.try_send(ev).is_ok(),
                None => false,
            };
            let (_, swallow, bit) =
                swallow_decision(msg, hiword, enabled, ws, send_ok, ctx.x2_swallowed);
            ctx.x2_swallowed = bit;
            swallow
        })
    }) {
        if swallow {
            return 1; // LRESULT != 0 → 吞掉，事件不再传给下层/应用
        }
    }
    passthrough(n_code, w_param, l_param)
}

fn passthrough(n_code: i32, w_param: usize, l_param: isize) -> isize {
    let hh = hook_slot(|slot| {
        slot.as_ref()
            .map(|c| c.hh.load(Ordering::Relaxed))
            .unwrap_or(0)
    });
    // SAFETY: CallNextHookEx 传本钩子句柄（或 0，Win7+ 忽略）；参数原样透传。
    unsafe { CallNextHookEx(hh as *mut c_void, n_code, w_param, l_param) }
}

// ---------------------------------------------------------------------------
// 安装 / 停止
// ---------------------------------------------------------------------------

/// install 结果状态机（泵线程回填，调用侧轮询）。
const ST_PENDING: u8 = 0;
const ST_OK: u8 = 1;
const ST_FAIL: u8 = 2;
const ST_BUSY: u8 = 3;

#[derive(Debug)]
struct InstallState {
    status: AtomicU8,
    last_error: AtomicU32,
    tid: AtomicU32,
    /// 调用侧已放弃等待（INSTALL_WAIT 超时）：泵线程晚醒装成钩子后必须**自摘**，
    /// 不给进程留悬挂的全局钩子（H1 超时窗口守卫）。
    cancelled: AtomicBool,
}

/// 安装失败原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookError {
    /// SetWindowsHookExW 返回 NULL（附 GetLastError）。
    Win32(u32),
    /// 泵线程在预算内未回填安装结果（非交互会话/卡死）。
    Timeout,
    /// 槽位已被另一条泵持有（单连接模型下不该发生；发生了就放弃安装，不互踩）。
    Busy,
}

impl std::fmt::Display for HookError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HookError::Win32(e) => write!(f, "SetWindowsHookExW 失败 (GetLastError={e})"),
            HookError::Timeout => write!(f, "钩子安装结果等待超时（泵线程未就绪）"),
            HookError::Busy => write!(f, "另一条输入泵已持有钩子槽，本实例放弃安装"),
        }
    }
}

/// 安装等待预算：SetWindowsHookExW 是毫秒级调用，留足非交互会话下的失败余量。
const INSTALL_WAIT: Duration = Duration::from_millis(2000);
/// teardown join 预算：泵线程走 WM_QUIT→UnhookWindowsHookEx；真机毫秒级，超时 detach。
const JOIN_TIMEOUT: Duration = Duration::from_millis(1500);

/// 已安装的钩子句柄：持有泵线程。`stop` 与 `Drop` 共用 `shutdown()`——panic 展开或
/// 忘记显式停止时同样收敛，不给进程留悬挂的全局 LL 钩子（审查 H1）。
pub struct InstalledHook {
    state: Arc<InstallState>,
    done_rx: Receiver<()>,
    join: Option<JoinHandle<()>>,
}

impl InstalledHook {
    /// 幂等收敛：投递 WM_QUIT，限时 join 泵线程；超时则 eprintln 后 detach（丢弃
    /// JoinHandle，不悬挂）。泵线程退出路径自行 UnhookWindowsHookEx + 按 owner_tid 清槽。
    /// `stop()` 与 `Drop` 都走这里；重复调用安全（tid 换发一次、join 句柄取走一次）。
    fn shutdown(&mut self) {
        let tid = self.state.tid.swap(0, Ordering::SeqCst);
        if tid != 0 {
            // SAFETY: tid 为泵线程自有 id；PostThreadMessageW 仅入队 WM_QUIT。
            unsafe {
                PostThreadMessageW(tid, WM_QUIT, 0, 0);
            }
        }
        let Some(h) = self.join.take() else {
            return; // 已收敛过
        };
        if self.done_rx.recv_timeout(JOIN_TIMEOUT).is_err() {
            eprintln!(
                "[sidecar] input 钩子线程未在 {}ms 内退出（WM_QUIT 已投递），detach 继续；泵线程按 owner 守卫自行摘钩",
                JOIN_TIMEOUT.as_millis()
            );
            // 丢弃 JoinHandle = detach；悬挂泵线程不会误清他人槽位（owner_tid 守卫）。
        } else {
            let _ = h.join();
        }
    }

    /// 显式停止（等价于 drop；保留方法名以贴合 server/main 的收尾风格）。
    pub fn stop(mut self) {
        self.shutdown();
    }
}

impl Drop for InstalledHook {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// 在专用泵线程上安装 `WH_MOUSE_LL` 全局钩子。阻塞至多 `INSTALL_WAIT` 等安装结果：
/// - 成功 → 返回 `InstalledHook`（泵持续派发钩子回调）。
/// - 失败（SetWindowsHookExW 为 NULL / 超时）→ 返回 `Err`，调用侧转 Degrade，
///   **不得 crash**；泵线程随即退出（未装成功时不进入泵循环）。
pub fn install(sink: HookSink) -> Result<InstalledHook, HookError> {
    let state = Arc::new(InstallState {
        status: AtomicU8::new(ST_PENDING),
        last_error: AtomicU32::new(0),
        tid: AtomicU32::new(0),
        cancelled: AtomicBool::new(false),
    });
    let (done_tx, done_rx) = channel::<()>();
    let pump_state = state.clone();
    let seed_cursor = sink.cursor.clone();

    let join = thread::spawn(move || {
        // 泵线程先登记自身 tid，使 stop() 的 PostThreadMessageW 可靠命中。
        // SAFETY: GetCurrentThreadId 无参、返回调用线程 id。
        let tid = unsafe { GetCurrentThreadId() };
        pump_state.tid.store(tid, Ordering::SeqCst);
        // 单槽模型：槽位被别的泵持有就直接放弃（不覆盖、不互踩——审查 M5/L5）。
        if hook_slot(|slot| slot.is_some()) {
            pump_state.status.store(ST_BUSY, Ordering::SeqCst);
            return;
        }

        // SAFETY: WH_MOUSE_LL 全局钩子，hMod 取本进程主模块（GetModuleHandleW(NULL)），
        // threadId=0 表全局；回调为上方 extern "system" fn，随进程存活。
        let hh = unsafe {
            let hmod = GetModuleHandleW(std::ptr::null());
            SetWindowsHookExW(WH_MOUSE_LL, hook_proc, hmod, 0)
        };
        if hh.is_null() {
            // SAFETY: GetLastError 读刚才失败的调用码。
            let err = unsafe { GetLastError() };
            pump_state.last_error.store(err, Ordering::SeqCst);
            pump_state.status.store(ST_FAIL, Ordering::SeqCst);
            return; // 未装钩子：不进泵，直接收尾
        }

        hook_slot(|slot| {
            *slot = Some(HookCtx {
                tx: sink.tx,
                cursor: sink.cursor,
                enabled_flag: sink.enabled_flag,
                wheel_swallow: sink.wheel_swallow,
                hh: AtomicIsize::new(hh as isize),
                owner_tid: tid,
                x2_swallowed: false,
            })
        });
        // L2：泵起来先种子一次当前真实光标，driver 第一 tick 就有合法坐标，
        // 不必等首次 WM_MOUSEMOVE（首按相机不再退化到 (0,0)）。
        // SAFETY: pt 为栈上合法 POINT；GetCursorPos 失败（无桌面会话）则跳过。
        let mut pt = Point::default();
        if unsafe { GetCursorPos(&mut pt) } != 0 {
            seed_cursor.set(pt.x, pt.y);
        }
        pump_state.status.store(ST_OK, Ordering::SeqCst);

        // H1 超时窗口：调用侧可能已放弃（`cancelled`）并已投递 WM_QUIT。此时不得进泵，
        // 直接走下方退出路径自摘——进程里不留悬挂的全局 LL 钩子。
        if !pump_state.cancelled.load(Ordering::SeqCst) {
            // 消息泵：LL 回调在 GetMessage 检索期间被系统调用，必须有此循环。
            let mut msg = Msg::default();
            loop {
                // SAFETY: &mut msg 为栈上合法 MSG；hwnd=NULL 取本线程所有消息（含 PostThreadMessage）。
                let r = unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) };
                if r == 0 {
                    break; // WM_QUIT
                }
                if r == -1 {
                    break; // 检索错误：退出并 unhook，不空转
                }
                // SAFETY: msg 刚由 GetMessage 填好，ReadMessage 语义。
                unsafe {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }

        // 退出路径：仅**槽位所有者**摘钩+清槽（H1/M5/L5）——超时 detach 留下的僵尸泵
        // 晚醒时，槽里可能已是后来者新装的钩子，绝不能替它摘掉或清空。
        let hh_val = hook_slot(|slot| match slot.as_mut() {
            Some(ctx) if ctx.owner_tid == tid => {
                let v = ctx.hh.load(Ordering::Relaxed);
                *slot = None;
                v
            }
            _ => 0,
        });
        if hh_val != 0 {
            // SAFETY: hh_val 为本线程装入且仍归本线程所有的钩子句柄；unhook 后失效。
            unsafe {
                UnhookWindowsHookEx(hh_val as *mut c_void);
            }
        }
        let _ = done_tx.send(());
    });

    // 等安装结果（泵线程回填 status）。
    let t0 = Instant::now();
    loop {
        match state.status.load(Ordering::SeqCst) {
            ST_OK => {
                return Ok(InstalledHook {
                    state,
                    done_rx,
                    join: Some(join),
                })
            }
            ST_FAIL => {
                let err = state.last_error.load(Ordering::SeqCst);
                let _ = join.join();
                return Err(HookError::Win32(err));
            }
            ST_BUSY => {
                let _ = join.join();
                return Err(HookError::Busy);
            }
            _ => {
                if t0.elapsed() > INSTALL_WAIT {
                    // 先置 cancelled（泵线程装成后看到它就自摘、不进泵），再尽量投递 WM_QUIT。
                    // 两头盖住「泵已装钩但句柄没交出去」的悬挂窗口（审查 H1）。
                    state.cancelled.store(true, Ordering::SeqCst);
                    let tid = state.tid.load(Ordering::SeqCst);
                    if tid != 0 {
                        // SAFETY: 仅入队 WM_QUIT。
                        unsafe {
                            PostThreadMessageW(tid, WM_QUIT, 0, 0);
                        }
                    }
                    return Err(HookError::Timeout);
                }
                thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

// XBUTTON1 仅用于文档/完整性；未在本模块匹配处消费——显式消费避免 unused 警告。
const _: u16 = XBUTTON1;

// ---------------------------------------------------------------------------
// 单测：纯解析函数（无真机、无窗口）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xbutton_only_forward() {
        assert_eq!(
            xbutton_event(WM_XBUTTONDOWN, XBUTTON2),
            Some(InputEvent::Press)
        );
        assert_eq!(
            xbutton_event(WM_XBUTTONUP, XBUTTON2),
            Some(InputEvent::Release)
        );
        // 后退键 X1 一律忽略（不产事件，也不吞）
        assert_eq!(xbutton_event(WM_XBUTTONDOWN, XBUTTON1), None);
        assert_eq!(xbutton_event(WM_XBUTTONUP, XBUTTON1), None);
        // 其他消息号即便 hiword=XBUTTON2 也不产事件
        assert_eq!(xbutton_event(WM_MOUSEWHEEL, XBUTTON2), None);
        assert_eq!(xbutton_event(WM_MOUSEMOVE, XBUTTON2), None);
    }

    #[test]
    fn wheel_notch_step_and_sign() {
        assert_eq!(wheel_notch(0), 0);
        assert_eq!(wheel_notch(120), 1);
        assert_eq!(wheel_notch(-120), -1);
        assert_eq!(wheel_notch(240), 2);
        assert_eq!(wheel_notch(-360), -3);
        // 精细滚轮单格 < 120 归一到 ±1
        assert_eq!(wheel_notch(60), 1);
        assert_eq!(wheel_notch(-30), -1);
        // 异常大 delta 钳到 i8 域，不溢出
        assert_eq!(wheel_notch(32760), 127);
        assert_eq!(wheel_notch(-32760), -127);
    }

    #[test]
    fn cursor_snapshot_roundtrip() {
        let c = InputCursor::new();
        assert_eq!(c.get(), None, "未收到移动前不得报坐标");
        c.set(1920, 1080);
        assert_eq!(c.get(), Some((1920, 1080)));
        // 负坐标（副显左）无损回读
        c.set(-640, 120);
        assert_eq!(c.get(), Some((-640, 120)));
        c.set(0, 0);
        assert_eq!(c.get(), Some((0, 0)), "present 后 (0,0) 也是合法值");
    }

    /// M4/H2：吞放决策表全组合钉。核心回归：X2 up 的吞**只看 x2_swallowed 位、不看
    /// enabled**——「down 被吞 → 中途 enabled 翻 false → up 放行」正是浏览器收到孤立
    /// up 触发前进的事故窗口（审查 H2 窗口 b）。
    #[test]
    fn swallow_decision_table() {
        use InputEvent::*;
        const UP_D: u16 = 120u16; // wheel delta = +120
        const DN_D: u16 = (-120i16) as u16; // delta = -120

        // —— X2 down ——
        // 启用 + 记账成功：发 Press、吞、置位
        assert_eq!(
            swallow_decision(WM_XBUTTONDOWN, XBUTTON2, true, false, true, false),
            (Some(Press), true, true)
        );
        // 启用 + 通道满（send_ok=false）：放行，绝不吞（红线：丢事件不得吞键）
        assert_eq!(
            swallow_decision(WM_XBUTTONDOWN, XBUTTON2, true, true, false, false),
            (Some(Press), false, false)
        );
        // 未启用：不发不吞，位不动
        assert_eq!(
            swallow_decision(WM_XBUTTONDOWN, XBUTTON2, false, false, false, false),
            (None, false, false)
        );

        // —— X2 up：吞只看位 ——
        // 窗口 b：down 曾吞、enabled 已翻 false → up 仍必须吞 + 发 Release + 清位
        assert_eq!(
            swallow_decision(WM_XBUTTONUP, XBUTTON2, false, false, true, true),
            (Some(Release), true, false)
        );
        // 正常配对：enabled 仍 true
        assert_eq!(
            swallow_decision(WM_XBUTTONUP, XBUTTON2, true, true, true, true),
            (Some(Release), true, false)
        );
        // 窗口 a：down 没吞（未启用或通道满）→ up 放行（浏览器自成对，不误伤导航）
        assert_eq!(
            swallow_decision(WM_XBUTTONUP, XBUTTON2, true, true, true, false),
            (Some(Release), false, false)
        );
        // 窗口 c 之外：up 即便 try_send 失败也照吞——PRD A3「不触发前进」优先，
        // 丢掉的 Release 由 Enabled 边沿/下一次 down 兜底
        assert_eq!(
            swallow_decision(WM_XBUTTONUP, XBUTTON2, true, false, false, true),
            (Some(Release), true, false)
        );

        // —— X1 / 其他按钮：永不吞、不影响配对位 ——
        assert_eq!(
            swallow_decision(WM_XBUTTONDOWN, XBUTTON1, true, true, true, true),
            (None, false, true)
        );
        assert_eq!(
            swallow_decision(WM_XBUTTONUP, XBUTTON1, true, true, true, true),
            (None, false, true)
        );
        // 非 XBUTTON 消息号（中键按下 0x0207）即便 hiword=2 也不算侧键
        assert_eq!(
            swallow_decision(0x0207, XBUTTON2, true, true, true, true),
            (None, false, true)
        );
        // 横向滚轮 WM_MOUSEHWHEEL(0x020E) 不在消费面：绝不吞（PRD 只劫持纵向滚轮）
        assert_eq!(
            swallow_decision(0x020E, UP_D, true, true, true, false),
            (None, false, false)
        );
        // 移动/未知消息一律放行
        assert_eq!(
            swallow_decision(WM_MOUSEMOVE, 0, true, true, true, true),
            (None, false, true)
        );

        // —— WHEEL ——
        // 激活 + 记账成功：发 notch、吞
        assert_eq!(
            swallow_decision(WM_MOUSEWHEEL, UP_D, true, true, true, false),
            (Some(WheelNotch(1)), true, false)
        );
        assert_eq!(
            swallow_decision(WM_MOUSEWHEEL, DN_D, true, true, true, false),
            (Some(WheelNotch(-1)), true, false)
        );
        // 记账失败 → 放行（不吞页面滚动）
        assert_eq!(
            swallow_decision(WM_MOUSEWHEEL, UP_D, true, true, false, false),
            (Some(WheelNotch(1)), false, false)
        );
        // 机器 Idle（wheel_swallow=false）：滚轮照常滚页面，不发不吞
        assert_eq!(
            swallow_decision(WM_MOUSEWHEEL, UP_D, true, false, true, false),
            (None, false, false)
        );
        // enabled=false：即便 wheel_swallow 残留也不劫持
        assert_eq!(
            swallow_decision(WM_MOUSEWHEEL, UP_D, false, true, true, false),
            (None, false, false)
        );
        // delta=0（精细滚轮的微动帧）：无格 → 不发不吞
        assert_eq!(
            swallow_decision(WM_MOUSEWHEEL, 0, true, true, true, false),
            (None, false, false)
        );
    }

    /// H3：`poll_front` 有界 + FIFO——单 tick 封顶 POLL_BUDGET，余量留到下一包，
    /// 顺序不错位，空通道不阻塞。
    #[test]
    fn poll_front_is_bounded_and_fifo() {
        let (mut src, sink) = new_input_pump(CHANNEL_CAP);
        let tx = sink.sender();
        // POLL_BUDGET+3 格滚轮，最后压一条 Press（队尾=最新）
        for i in 0..(POLL_BUDGET + 3) {
            let n = if i % 2 == 0 { 1 } else { -1 };
            tx.try_send(InputEvent::WheelNotch(n)).unwrap();
        }
        tx.try_send(InputEvent::Press).unwrap();

        let first = src.poll_front(POLL_BUDGET);
        assert_eq!(first.len(), POLL_BUDGET, "单包必须封顶");
        assert_eq!(first[0], InputEvent::WheelNotch(1), "FIFO：首条是最早的");
        assert!(
            !first.contains(&InputEvent::Press),
            "封顶时最新队尾应留到下一包"
        );

        let second = src.poll_front(POLL_BUDGET);
        assert_eq!(
            second,
            vec![
                InputEvent::WheelNotch(1),
                InputEvent::WheelNotch(-1),
                InputEvent::WheelNotch(1),
                InputEvent::Press
            ],
            "剩余按原序出队"
        );
        let third = src.poll_front(POLL_BUDGET);
        assert!(third.is_empty(), "空通道立即返回，不阻塞 tick");
    }

    /// H1：`InstalledHook` 被 drop（忘记 stop / panic 展开）时同样收敛：泵线程退出、
    /// 摘钩、清槽——证据是随后再次 install 能拿到槽（Busy 守卫会拦住未清的槽）。
    /// 无交互桌面（install 失败）时跳过并打印原因。两个真机测试共享进程级单槽，
    /// 用本地锁串行化，避免并行互踩造成假失败。
    #[test]
    fn dropped_hook_converges_and_frees_slot() {
        let _g = hook_test_lock()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (_src, sink) = new_input_pump(CHANNEL_CAP);
        let h = match install(sink) {
            Ok(h) => h,
            Err(e) => {
                eprintln!("[input] 无交互桌面（{e}），跳过 drop 收敛断言");
                return;
            }
        };
        drop(h); // 不走 stop()
        let (_src2, sink2) = new_input_pump(CHANNEL_CAP);
        match install(sink2) {
            Ok(h2) => h2.stop(), // stop 与 Drop 双路径再各走一遍（幂等性顺带覆盖）
            Err(e) => panic!("drop 后槽位未释放（{e:?}）——InstalledHook::Drop 未收敛泵"),
        }
    }

    /// M5/L5：槽位被活钩持有时，第二个 install 必须 Busy 失败而不是覆盖/互踩。
    /// 第一个句柄仍在作用域内 → 泵必然存活。无交互桌面时跳过。
    #[test]
    fn second_install_busy_guard() {
        let _g = hook_test_lock()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (_src, sink) = new_input_pump(CHANNEL_CAP);
        let _h = match install(sink) {
            Ok(h) => h,
            Err(e) => {
                eprintln!("[input] 无交互桌面（{e}），跳过 Busy 守卫断言");
                return;
            }
        };
        let (_src2, sink2) = new_input_pump(CHANNEL_CAP);
        match install(sink2) {
            Err(HookError::Busy) => {}
            Err(other) => panic!("第二个 install 应报 Busy，实得 {other:?}"),
            Ok(dup) => {
                dup.stop();
                panic!("Busy 守卫失效：两个钩子同槽");
            }
        }
    }

    /// 真机钩子测试串行化锁（进程级；两个用例都会装全局钩子，不能并行）。
    fn hook_test_lock() -> &'static std::sync::Mutex<()> {
        static LK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        &LK
    }
}
