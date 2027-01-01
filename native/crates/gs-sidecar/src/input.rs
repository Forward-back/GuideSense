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

/// WM_XBUTTONDOWN / WM_XBUTTONUP + HIWORD(xbutton) → 事件。按钮号不是 `want` 的返回 None。
/// `msg` 为钩子 `wParam`（消息号）；`hiword` 为 `MSLLHOOKSTRUCT.mouseData` 高位
/// （XBUTTON1=1 / XBUTTON2=2）；`want`= 当前生效的触发键（`zoom.holdButton`，
/// 见 [`hold_button_id`]，默认 XBUTTON2＝出厂 [`HOLD_BUTTON_DEFAULT`]）。
pub fn xbutton_event(msg: u32, hiword: u16, want: u16) -> Option<InputEvent> {
    if hiword != want {
        return None;
    }
    match msg {
        WM_XBUTTONDOWN => Some(InputEvent::Press),
        WM_XBUTTONUP => Some(InputEvent::Release),
        _ => None,
    }
}

/// 触发键的取值口径（与 TS 侧 `src/shared/src/settings.ts` 的
/// `enums["zoom.holdButton"] = ["XBUTTON2","XBUTTON1"]` 对齐：值就是 Win32
/// `MSLLHOOKSTRUCT.mouseData` 高 16 位的按钮号）。
pub const HOLD_BUTTON_XBUTTON1: u16 = XBUTTON1;
pub const HOLD_BUTTON_XBUTTON2: u16 = XBUTTON2;
/// 出厂触发键＝鼠标前进键（PRD FR-05:「默认 XBUTTON2」，docs/01-产品需求文档.md）。
pub const HOLD_BUTTON_DEFAULT: u16 = HOLD_BUTTON_XBUTTON2;

/// 生效中的触发键按钮号（钩子每次回调读一次；`server.rs` 收到 `config.update`
/// 快照时写）。用进程级原子而不是重装钩子：装/摘全局钩子要泵线程握手
/// （见本文件头的生命周期说明），改一个键不值得。
static HOLD_BUTTON: AtomicU32 = AtomicU32::new(HOLD_BUTTON_DEFAULT as u32);

/// 当前触发键按钮号（钩子侧读取）。
pub fn hold_button_id() -> u16 {
    HOLD_BUTTON.load(Ordering::Relaxed) as u16
}

/// 进程级测试串行化锁：`HOLD_BUTTON` 与全局钩子槽都是进程级状态，任何改动它们的
/// 用例（input 自己的、server 的 `config.update` 用例）都必须持有同一把锁，
/// 否则并行用例互相踩。
#[cfg(test)]
pub(crate) fn global_state_test_lock() -> &'static std::sync::Mutex<()> {
    static LK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    &LK
}

/// 设置触发键（`zoom.holdButton`）。只接受 XBUTTON1/XBUTTON2，其它值返回 false
/// 且不改动现值。
pub fn set_hold_button(id: u16) -> bool {
    if id != HOLD_BUTTON_XBUTTON1 && id != HOLD_BUTTON_XBUTTON2 {
        return false;
    }
    HOLD_BUTTON.store(id as u32, Ordering::Relaxed);
    true
}

/// 钩子侧两个门的单一真相源（批 3）：总开关与文字输入焦点。
///
/// 为什么放在本模块而不是各自一份：PRD §8.3/FR-15:267 要求「聚焦期间抑制**所有**
/// GuideSense 快捷键（含临时穿透键、整屏缩放按住键）」——鼠标钩子与键盘钩子必须读到
/// 同一个焦点结论，否则会出现「滚轮不缩放但 Ctrl+Alt+Z 仍生效」这类半抑制状态。
/// `server.rs` 收到 `master.set` / `input.textFocus.set` 时写入（控制平面节奏，非热路径），
/// 钩子回调每帧各读一次（relaxed：只做门判定，不参与跨原子的配对记账）。
static MASTER_ON: AtomicBool = AtomicBool::new(false);
static TEXT_FOCUS: AtomicBool = AtomicBool::new(false);

/// 总开关当前值（钩子门；总开关关时钩子本应已摘，这里留作双保险：绝不吞键）。
pub fn master_on() -> bool {
    MASTER_ON.load(Ordering::Relaxed)
}

/// 设置总开关门（`master.set`）。
pub fn set_master_on(on: bool) {
    MASTER_ON.store(on, Ordering::Relaxed);
}

/// 文字输入焦点当前值（鼠标与键盘钩子共用）。
pub fn text_focus() -> bool {
    TEXT_FOCUS.load(Ordering::Relaxed)
}

/// 设置文字输入焦点门（`input.textFocus.set`）。
pub fn set_text_focus(on: bool) {
    TEXT_FOCUS.store(on, Ordering::Relaxed);
}

/// `WH_MOUSE_LL` 现在是否在场（批 3 能力位 `capabilities.inputHooks` / `health.inputHooks`
/// 的鼠标那一半，与 `keyhook::key_hook_up()` 取与）。
///
/// 为什么要单独一个原子而不看 `InstalledHook` 是否存在：能力位的契约是「**此刻**可用」
/// （三轮审查 高2 的口径），装过 ≠ 还在——泵线程超时自摘、连接收尾都会把它摘掉。
pub fn mouse_hook_up() -> bool {
    MOUSE_HOOK_UP.load(Ordering::SeqCst)
}

static MOUSE_HOOK_UP: AtomicBool = AtomicBool::new(false);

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

/// 「已吞待配 up」位图的槽位：每个侧键一位（决策表与 `HookCtx` 共用）。
pub const SWALLOW_BIT_XBUTTON1: u8 = 1 << 0;
pub const SWALLOW_BIT_XBUTTON2: u8 = 1 << 1;

/// 侧键消息的按钮号 → 位图槽位。非 1/2（异常 mouseData）返回 0＝不占位。
const fn swallow_bit(hiword: u16) -> u8 {
    match hiword {
        XBUTTON1 => SWALLOW_BIT_XBUTTON1,
        XBUTTON2 => SWALLOW_BIT_XBUTTON2,
        _ => 0,
    }
}

// ---------------------------------------------------------------------------
// 吞放决策表（纯函数，无真机可断言——审查 M4/H2）
// ---------------------------------------------------------------------------

/// 钩子侧「发什么 / 吞不吞」决策表。
///
/// 参数：`msg`=钩子 wParam 消息号；`hiword`=`MSLLHOOKSTRUCT.mouseData` 高 16 位
/// （XBUTTON 消息=按钮号，WHEEL 消息=delta，按 i16 解释）；`want`=**本次消息用的触发键**
/// （调用侧读一次 `hold_button_id()` 传进来：批 4 的触发键是进程级原子，
/// 同一帧消息调两次决策表之间若被 `set_hold_button` 改了键，两次结论会分叉——
/// 事件已投但键没吞，浏览器拿到完整 X2 down/up 就是 A3 红线）；
/// `enabled`=zoom.enabled 快照；
/// `wheel_swallow`=machine.state!=Idle 快照；`send_ok`=调用侧 try_send 结果；
/// `swallowed`=**已吞待配 up 的侧键位图**（[`SWALLOW_BIT_XBUTTON1`] / [`SWALLOW_BIT_XBUTTON2`]）。
/// `suppressed`=文字输入焦点门（批 3，PRD §8.3）：true 时不劫持滚轮、不触发按住键，
/// 但**已吞待配的 up 仍要补 `Release` 并吞掉**（否则浏览器拿到孤立 up＝A3 红线，
/// 且机器卡在放大态）。
///
/// 返回 `(应投递的事件, 是否吞键, 新的位图)`。规则：
/// - X2 down：仅 enabled 发 `Press`；吞 = enabled && send_ok（记账失败必放行——
///   宁可不放大，也不吞浏览器导航）；按按钮号置位。
/// - X2 up：**无条件发 `Release`**（enabled 中途翻转也必须释放，防卡放大态）；
///   吞 = **只看这个按钮号的位，不看 enabled**（H2：down 吞了而 up 放行，浏览器
///   收到孤立 up 照样前进）；该位清零。up 的放行/投递失败不回滚吞——保护
///   “不触发前进”是 PRD A3 验收项，丢 Release 由 Enabled 边沿/下一次 down 兜底。
/// - 位图按按钮号分槽（批 4，OCR 中危）：改触发键后旧键的 up 不再匹配 `want`，
///   若只记一个 bool，旧键 up 会放行（孤立 up＝A3 红线），或反过来把新键的 up 当成
///   旧键吞掉。位图让每个侧键各自配对：`want` 不匹配但自己的位还置着 ⇒ 照样吞 +
///   补 `Release`；`want` 匹配而位没置（正常放行的按压）⇒ 发 `Release` 但不吞。
///   因此 `set_hold_button` 改键时**不**清位图——清了就是把旧键那次已吞的按压
///   的 up 放给浏览器。
/// - WHEEL：仅 enabled && wheel_swallow && notch≠0 发 `WheelNotch`；吞 = send_ok。
/// - 其他一切（X1/中键/左右键/移动/未知消息）：不吞不发——X1 留给 M3 标注。
pub fn swallow_decision(
    msg: u32,
    hiword: u16,
    want: u16,
    enabled: bool,
    wheel_swallow: bool,
    send_ok: bool,
    swallowed: u8,
    suppressed: bool,
) -> (Option<InputEvent>, bool, u8) {
    let bit = swallow_bit(hiword);
    if suppressed {
        return match msg {
            WM_XBUTTONUP if swallowed & bit != 0 => {
                (Some(InputEvent::Release), true, swallowed & !bit)
            }
            _ => (None, false, swallowed),
        };
    }
    match msg {
        WM_XBUTTONDOWN => match xbutton_event(msg, hiword, want) {
            Some(InputEvent::Press) if enabled => {
                let mask = if send_ok { swallowed | bit } else { swallowed };
                (Some(InputEvent::Press), send_ok, mask)
            }
            _ => (None, false, swallowed),
        },
        WM_XBUTTONUP => {
            let pending = swallowed & bit;
            if xbutton_event(msg, hiword, want).is_some() || pending != 0 {
                (Some(InputEvent::Release), pending != 0, swallowed & !bit)
            } else {
                (None, false, swallowed)
            }
        }
        WM_MOUSEWHEEL => {
            let notch = wheel_notch(hiword as i16);
            if enabled && wheel_swallow && notch != 0 {
                (Some(InputEvent::WheelNotch(notch)), send_ok, swallowed)
            } else {
                (None, false, swallowed)
            }
        }
        _ => (None, false, swallowed),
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

// `pub(crate)`：`keyhook.rs` 的泵线程复用同一个 MSG 布局与本模块的
// GetMessageW/TranslateMessage/DispatchMessageW 声明（同一 crate 里重复声明同名
// user32 符号且类型不同，链接器会按其中一份的签名生成调用）。
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct Msg {
    hwnd: *mut c_void,
    message: u32,
    w_param: usize,
    l_param: isize,
    time: u32,
    pt: Point,
}

#[link(name = "user32")]
extern "system" {
    pub(crate) fn SetWindowsHookExW(
        id_hook: i32,
        lpfn: extern "system" fn(i32, usize, isize) -> isize,
        h_mod: *mut c_void,
        thread_id: u32,
    ) -> *mut c_void;
    pub(crate) fn CallNextHookEx(
        hhk: *mut c_void,
        n_code: i32,
        w_param: usize,
        l_param: isize,
    ) -> isize;
    pub(crate) fn UnhookWindowsHookEx(hhk: *mut c_void) -> i32;
    pub(crate) fn GetMessageW(lp_msg: *mut Msg, hwnd: *mut c_void, min: u32, max: u32) -> i32;
    pub(crate) fn TranslateMessage(lp_msg: *const Msg) -> i32;
    pub(crate) fn DispatchMessageW(lp_msg: *const Msg) -> isize;
    pub(crate) fn PostThreadMessageW(
        id_thread: u32,
        msg: u32,
        w_param: usize,
        l_param: isize,
    ) -> i32;
    fn GetCursorPos(lp_point: *mut Point) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    pub(crate) fn GetCurrentThreadId() -> u32;
    pub(crate) fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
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
    /// 已吞待配 up 的侧键位图（见 `swallow_decision`）。
    swallowed: u8,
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
    // 触发键每帧只读一次（OCR 批4 中危：两次决策表调用之间被改键会让结论分叉）。
    let want = hold_button_id();

    if let Some(swallow) = hook_slot(|slot| {
        slot.as_mut().map(|ctx| {
            if msg == WM_MOUSEMOVE {
                // 光标只更新快照，永不吞、不进决策表。
                ctx.cursor.set(ms.pt.x, ms.pt.y);
                return false;
            }
            let enabled = ctx.enabled_flag.load(Ordering::Relaxed);
            let ws = ctx.wheel_swallow.load(Ordering::Relaxed);
            // 抑制门每帧读一次（批 3；OCR 批 3 #8 把总开关也并进来）：与 want 同理，
            // 两次决策之间被改状态会让结论分叉。总开关 off 时鼠标钩子必须与键盘钩子
            // 一样立刻停吞（`server.rs` 的 `master.set` 注释就是这么承诺的），否则
            // `zoom.enabled.set(true)` 仍在场时侧键会被继续吞掉。
            let suppressed = text_focus() || !master_on();
            // 事件候选与 send_ok 无关（表内 ev 只由 msg/enabled/ws 决定），先取候选再记账；
            // 第二次调用仅让 swallow/bit 消化 send_ok。
            let (cand, _, _) = swallow_decision(
                msg,
                hiword,
                want,
                enabled,
                ws,
                false,
                ctx.swallowed,
                suppressed,
            );
            let send_ok = match cand {
                Some(ev) => ctx.tx.try_send(ev).is_ok(),
                None => false,
            };
            let (_, swallow, bit) = swallow_decision(
                msg,
                hiword,
                want,
                enabled,
                ws,
                send_ok,
                ctx.swallowed,
                suppressed,
            );
            ctx.swallowed = bit;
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
                swallowed: 0,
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
        MOUSE_HOOK_UP.store(true, Ordering::SeqCst);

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
            // 只在本线程真的摘掉钩子时清零：所有权不匹配（晚醒泵）时 hh_val==0，
            // 槽里是后来者的钩子，能力位必须仍报 true。
            MOUSE_HOOK_UP.store(false, Ordering::SeqCst);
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
#[path = "input_tests.rs"]
mod tests;
