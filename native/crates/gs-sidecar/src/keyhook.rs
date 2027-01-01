//! 批 3：全局键盘低级钩子（`WH_KEYBOARD_LL`）与快捷键动作表。
//!
//! 为什么要在 sidecar 里再装一个键盘钩子（`docs/02-架构设计.md` §3.3 目标口径）：
//! `globalShortcut` 拿不到 keyup、注册即全局劫持（文本焦点无从抑制）、与钩子并吞键鼠
//! 会互相干扰；`Esc` 与「按住」语义只有在 LL 钩子侧才能统一识别。
//!
//! 分工（与 `input.rs` 的鼠标钩子对称）：
//! - 本模块只产**已解析动作**（[`KeyEvent`]），不碰缩放状态机：动作经 driver/消息循环
//!   转成下行 `input.shortcut` / `input.passthrough`，由控制平面（Main）决定动作语义。
//! - 抑制条件对鼠标与键盘必须一致（PRD §8.3「聚焦期间抑制所有 GuideSense 快捷键」），
//!   所以两个门（总开关、文字焦点）的**单一真相源在 `input.rs`**，两边读同一对原子，
//!   避免「同一个焦点态两套结论」。
//! - 动作表与决策函数在 `keydecision.rs`（同一件事的无 FFI 那一半：那张表全部可以
//!   无真机断言，且受 AGENTS.md 500 行上限约束）。本模块 re-export，所以
//!   `crate::keyhook::…` 的既有引用路径不变。
//! - 钩子在场与否由总开关驱动（2027-01-01 第六轮问答卡口径：开即装、关即摘），
//!   装/摘由 `server.rs` 在消息循环里执行；本模块只提供装/摘与门快照。
//!
//! 生命周期、泵线程、槽位所有权守卫、超时自摘等全部沿用 `input.rs` 的做法
//! （低级钩子回调只在“安装它的线程”检索消息时被调用，故必须有 `GetMessage` 泵）。
//! 泵脚手架在两个模块里各有一份：抽公共 `hookpump` 是批 5 的待办（见 §docs/04 批 3 条目），
//! 本批不动鼠标热路径，避免为了 DRY 去改已验收的吞放逻辑。
//!
//! 空格临时穿透（PRD FR-15:119）**不在本模块**：它要求「仅标注态吞空格」，而标注态
//! 信号尚未进 sidecar，且覆盖层样式切换的结论要等批 2 真机验收（T2-1/T2-2），
//! 见 `docs/批次报告/批2-真机验收操作卡.md:135`。届时的挂点就是 [`key_decision`] 的
//! 动作表（多一个 `space_active` 入参），本批先把「不吞空格」钉在用例里。

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

// FFI 复用 `input.rs` 的声明：`Msg` 布局与 GetMessageW/TranslateMessage/DispatchMessageW/
// PostThreadMessageW/SetWindowsHookExW 等在同一 crate 里只能有一份签名，两份 `#[link]`
// 块重复声明时链接器按其中一份生成调用（原先正是这里触发
// 「redeclared with a different signature」警告）。
use crate::input::{
    text_focus, CallNextHookEx, DispatchMessageW, GetCurrentThreadId, GetMessageW,
    GetModuleHandleW, HookError, Msg, PostThreadMessageW, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx,
};

// ---------------------------------------------------------------------------
// 动作表与决策在 `keydecision.rs`（无 FFI，可全量断言）；本模块只保留钩子生命周期
// 与 FFI。这里 re-export 是为了让 driver / server / 测试既有引用路径
// （`crate::keyhook::…`）在拆分后不变。
// ---------------------------------------------------------------------------

/// 决策表用例（本模块与 `server_tests` 两处）用同一份「放行」常量比对结论。
/// `#[cfg(test)]`：产品代码不引用它，非测试构建会报 unused。
#[cfg(test)]
pub(crate) use crate::keydecision::IGNORE;
pub use crate::keydecision::{
    chord_action, is_key_down, key_decision, should_swallow, KeyDecision, KeyEvent, Mark,
    LLKHF_ALTDOWN, VK_CONTROL, VK_ESCAPE, VK_SHIFT, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN,
    WM_SYSKEYUP,
};

/// 按下位图（OCR 批 3 #2/#7）：`KBDLLHOOKSTRUCT` 不带 auto-repeat 标志，抬起时的修饰键
/// 又可能与按下时不同，所以「这个 vk 此刻是不是被我们按住着」必须由钩子自己记。
/// 4×64 位覆盖 vk 0..255，`Relaxed` 足够（只用于同一回调流内的自洽判断，不跨线程同步）。
static PRESSED_VKS: [AtomicU64; 4] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];

fn vk_is_down(vk: u32) -> bool {
    if vk >= 256 {
        return false;
    }
    PRESSED_VKS[(vk >> 6) as usize].load(Ordering::Relaxed) & (1u64 << (vk & 63)) != 0
}

fn vk_mark(vk: u32, on: bool) {
    if vk >= 256 {
        return;
    }
    let slot = &PRESSED_VKS[(vk >> 6) as usize];
    let bit = 1u64 << (vk & 63);
    if on {
        slot.fetch_or(bit, Ordering::Relaxed);
    } else {
        slot.fetch_and(!bit, Ordering::Relaxed);
    }
}

// 钩子安装与消息泵用的 Win32 常量（决策相关常量在 `keydecision.rs`）
const WH_KEYBOARD_LL: i32 = 13;
const HC_ACTION: i32 = 0;
const WM_QUIT: u32 = 0x0012;
// ---------------------------------------------------------------------------
// 通道：钩子 → 消息循环
// ---------------------------------------------------------------------------

/// 键盘事件接收端（消息循环持有）。`try_recv` 非阻塞抽取，每轮上界 [`POLL_BUDGET`]。
pub struct KeySource {
    rx: Mutex<Receiver<KeyEvent>>,
}

/// 键盘事件发送端（钩子持有）。发送端本身可克隆：总开关反复装/摘时复用同一条通道，
/// 接收端留在消息循环，不随钩子生死。
///
/// 为什么是**有界** `sync_channel`（OCR 批 3 #6，对齐 `input.rs` 鼠标通道口径）：
/// 低级钩子回调里禁分配禁阻塞，无界 `channel` 的 `send` 会在环满时扩容（分配），且
/// driver 一旦卡住就失去背压——事件在内存里无限堆积，钩子却照样吞键，用户按下的东西
/// 两头都拿不到。有界 + `try_send`：满则发送失败，决策侧立刻回退成「不吞键」。
#[derive(Clone)]
pub struct KeySink {
    tx: SyncSender<KeyEvent>,
}

/// 通道容量：快捷键是低频人工输入，64 条 ≈ 连按几十次的余量；driver 每轮（16ms）排空
/// 一次，正常永不触顶。触顶即说明 driver 卡住，此时宁可不吞键也不堆事件。
const CHANNEL_CAP: usize = 64;

pub fn new_key_pump() -> (KeySource, KeySink) {
    let (tx, rx) = sync_channel::<KeyEvent>(CHANNEL_CAP);
    (KeySource { rx: Mutex::new(rx) }, KeySink { tx })
}

/// 每轮消息循环的事件消费上界（与鼠标侧 `input::POLL_BUDGET` 同思路：
/// 一轮里按键事件再多也要给管道帧与心跳留出预算）。
pub const POLL_BUDGET: usize = 32;

/// `WH_KEYBOARD_LL` 现在是否在场（能力位/心跳的键盘那一半，口径同 `input::mouse_hook_up`）。
/// 总开关 off 摘钩后必须转 false——控制平面据此恢复 `globalShortcut` 兜底。
pub fn key_hook_up() -> bool {
    KEY_HOOK_UP.load(Ordering::SeqCst)
}

static KEY_HOOK_UP: AtomicBool = AtomicBool::new(false);

impl KeySource {
    /// 非阻塞取一批事件（FIFO，至多 `POLL_BUDGET` 条）。
    pub fn poll_front(&self) -> Vec<KeyEvent> {
        let g = self.rx.lock().unwrap_or_else(PoisonError::into_inner);
        let mut out = Vec::new();
        while out.len() < POLL_BUDGET {
            match g.try_recv() {
                Ok(ev) => out.push(ev),
                Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// FFI：本模块只留 `GetAsyncKeyState` / `GetLastError`。钩子装入、消息泵、线程与模块
// 句柄全部复用 `input.rs` 里提升为 `pub(crate)` 的那一份声明——同一 crate 内重复声明
// 同名 Win32 符号时链接器只按其中一份签名生成调用，两份就是隐患（批 3 建本模块时
// 正是这里触发了 redeclaration 警告）。
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct KbLLHookStruct {
    vk_code: u32,
    scan_code: u32,
    flags: u32,
    time: u32,
    dw_extra_info: usize,
}

#[link(name = "user32")]
extern "system" {
    fn GetAsyncKeyState(virtual_key: i32) -> i16;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetLastError() -> u32;
}

/// 修饰键快照：Ctrl/Shift 用 `GetAsyncKeyState`（高位 = 当前按下），Alt 用钩子结构里的
/// `LLKHF_ALTDOWN` 标志（事件时刻为真；`GetAsyncKeyState(VK_MENU)` 在 Alt 组合里会被系统
/// 提前消费，读数不可靠，故 Alt 不走异步读）。
fn mods(alt_down_flag: bool) -> (bool, bool, bool) {
    // SAFETY: GetAsyncKeyState 只读键盘状态，无副作用。
    let ctrl = unsafe { GetAsyncKeyState(VK_CONTROL) & 0x8000u16 as i16 != 0 };
    // SAFETY: 同上。
    let shift = unsafe { GetAsyncKeyState(VK_SHIFT) & 0x8000u16 as i16 != 0 };
    (ctrl, alt_down_flag, shift)
}

// ---------------------------------------------------------------------------
// 钩子上下文（独立槽位：与鼠标钩子并存，互不覆盖）
// ---------------------------------------------------------------------------

struct KeyHookCtx {
    tx: SyncSender<KeyEvent>,
    hh: AtomicIsize,
    /// 泵线程 tid：只有 owner 才摘钩+清槽（同 input.rs 的 H1/M5/L5 守卫）。
    owner_tid: u32,
}

static KEY_HOOK_CTX: Mutex<Option<KeyHookCtx>> = Mutex::new(None);

fn key_hook_slot<R>(f: impl FnOnce(&mut Option<KeyHookCtx>) -> R) -> R {
    let mut g = KEY_HOOK_CTX.lock().unwrap_or_else(PoisonError::into_inner);
    f(&mut g)
}

extern "system" fn key_hook_proc(n_code: i32, w_param: usize, l_param: isize) -> isize {
    if n_code != HC_ACTION {
        return next_hook(n_code, w_param, l_param);
    }
    // SAFETY: n_code==HC_ACTION 时 lParam 指向存活的 KBDLLHOOKSTRUCT。
    let kb = unsafe { &*(l_param as *const KbLLHookStruct) };
    let msg = w_param as u32;
    let (ctrl, alt, shift) = mods(kb.flags & LLKHF_ALTDOWN != 0);
    // 门快照各读一次：决策表中 master/focus 只影响「要不要处理」，读一次保证
    // 同一条消息的结论自洽（批 4 OCR 的同类教训：两次读数之间被改状态会让结论分叉）。
    let master_on = crate::input::master_on();
    let focus = text_focus();
    let d = key_decision(
        msg,
        kb.vk_code,
        ctrl,
        alt,
        shift,
        master_on,
        focus,
        vk_is_down(kb.vk_code),
    );
    if d.mark != Mark::Keep {
        vk_mark(kb.vk_code, d.mark == Mark::Set);
    }
    // 先投递、再决定吞键（OCR 批 3 #1）：原先写成 `d.swallow && match d.emit {...}`，
    // 短路让 swallow=false 的分支（全局 `Esc`：只报不吞）根本不执行发送，`Esc` 事件
    // 永远到不了控制平面。形状抽成 [`should_swallow`] 以便单测钉住。
    let sent = match d.emit {
        // 有界通道 + try_send（禁分配禁阻塞）：满或槽位已摘即失败 → 不吞，交回应用。
        Some(ev) => key_hook_slot(|slot| {
            slot.as_ref()
                .map(|ctx| ctx.tx.try_send(ev).is_ok())
                .unwrap_or(false)
        }),
        None => false,
    };
    if should_swallow(&d, sent) {
        return 1;
    }
    next_hook(n_code, w_param, l_param)
}

fn next_hook(n_code: i32, w_param: usize, l_param: isize) -> isize {
    let hh = key_hook_slot(|slot| {
        slot.as_ref()
            .map(|c| c.hh.load(Ordering::Relaxed))
            .unwrap_or(0)
    });
    // SAFETY: CallNextHookEx 首参传本钩子句柄（或 0）；参数原样透传。
    unsafe { CallNextHookEx(hh as *mut c_void, n_code, w_param, l_param) }
}

// ---------------------------------------------------------------------------
// 安装 / 停止（语义与 input.rs 的 InstalledHook 一致）
// ---------------------------------------------------------------------------

const ST_PENDING: u8 = 0;
const ST_OK: u8 = 1;
const ST_FAIL: u8 = 2;
const ST_BUSY: u8 = 3;

#[derive(Debug)]
struct InstallState {
    status: AtomicU8,
    last_error: AtomicU32,
    tid: AtomicU32,
    cancelled: AtomicBool,
}

const INSTALL_WAIT: Duration = Duration::from_millis(2000);
const JOIN_TIMEOUT: Duration = Duration::from_millis(1500);

/// 已安装的键盘钩子。`stop()`/`Drop` 共用收敛路径：投递 `WM_QUIT` + 限时 join，
/// 超时 eprintln 后 detach；泵线程退出路径自行 unhook + 按 owner 清槽。
pub struct InstalledKeyHook {
    state: Arc<InstallState>,
    done_rx: Receiver<()>,
    join: Option<JoinHandle<()>>,
}

impl InstalledKeyHook {
    fn shutdown(&mut self) {
        let tid = self.state.tid.swap(0, Ordering::SeqCst);
        if tid != 0 {
            // SAFETY: tid 为泵线程自有 id；只入队 WM_QUIT。
            unsafe {
                PostThreadMessageW(tid, WM_QUIT, 0, 0);
            }
        }
        let Some(h) = self.join.take() else {
            return;
        };
        if self.done_rx.recv_timeout(JOIN_TIMEOUT).is_err() {
            eprintln!(
                "[sidecar] 键盘钩子线程未在 {}ms 内退出（WM_QUIT 已投递），detach 继续；泵线程按 owner 守卫自行摘钩",
                JOIN_TIMEOUT.as_millis()
            );
        } else {
            let _ = h.join();
        }
    }

    pub fn stop(mut self) {
        self.shutdown();
    }
}

impl Drop for InstalledKeyHook {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// 在专用泵线程上安装 `WH_KEYBOARD_LL`。阻塞至多 `INSTALL_WAIT` 等结果：
/// 成功返回句柄；失败/超时/槽位占用返回 `Err`，调用侧转 degrade，**不 crash**。
pub fn install(sink: KeySink) -> Result<InstalledKeyHook, HookError> {
    let state = Arc::new(InstallState {
        status: AtomicU8::new(ST_PENDING),
        last_error: AtomicU32::new(0),
        tid: AtomicU32::new(0),
        cancelled: AtomicBool::new(false),
    });
    let (done_tx, done_rx) = channel::<()>();
    let pump_state = state.clone();

    let join = thread::spawn(move || {
        // SAFETY: GetCurrentThreadId 无参。
        let tid = unsafe { GetCurrentThreadId() };
        pump_state.tid.store(tid, Ordering::SeqCst);
        if key_hook_slot(|slot| slot.is_some()) {
            pump_state.status.store(ST_BUSY, Ordering::SeqCst);
            return;
        }
        // SAFETY: WH_KEYBOARD_LL 全局钩子；hMod 取主模块，threadId=0 表全局。
        let hh = unsafe {
            let hmod = GetModuleHandleW(std::ptr::null());
            SetWindowsHookExW(WH_KEYBOARD_LL, key_hook_proc, hmod, 0)
        };
        if hh.is_null() {
            // SAFETY: GetLastError 读刚才失败的调用码。
            let err = unsafe { GetLastError() };
            pump_state.last_error.store(err, Ordering::SeqCst);
            pump_state.status.store(ST_FAIL, Ordering::SeqCst);
            return;
        }
        key_hook_slot(|slot| {
            *slot = Some(KeyHookCtx {
                tx: sink.tx,
                hh: AtomicIsize::new(hh as isize),
                owner_tid: tid,
            })
        });
        pump_state.status.store(ST_OK, Ordering::SeqCst);
        KEY_HOOK_UP.store(true, Ordering::SeqCst);

        if !pump_state.cancelled.load(Ordering::SeqCst) {
            let mut msg = Msg::default();
            loop {
                // SAFETY: &mut msg 栈上合法；hwnd=NULL 取本线程全部消息（含 PostThreadMessage）。
                let r = unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) };
                if r <= 0 {
                    break; // WM_QUIT 或检索错误：退出并 unhook，不空转
                }
                // SAFETY: msg 刚由 GetMessage 填好。
                unsafe {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }

        let hh_val = key_hook_slot(|slot| match slot.as_mut() {
            Some(ctx) if ctx.owner_tid == tid => {
                let v = ctx.hh.load(Ordering::Relaxed);
                *slot = None;
                v
            }
            _ => 0,
        });
        if hh_val != 0 {
            // SAFETY: hh_val 为本线程装入且仍归本线程所有的句柄。
            unsafe {
                UnhookWindowsHookEx(hh_val as *mut c_void);
            }
            KEY_HOOK_UP.store(false, Ordering::SeqCst);
        }
        let _ = done_tx.send(());
    });

    let t0 = Instant::now();
    loop {
        match state.status.load(Ordering::SeqCst) {
            ST_OK => {
                return Ok(InstalledKeyHook {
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

/// 总开关驱动的键盘钩子在场控制（批 3）。
///
/// 为什么要有这个薄壳：`master.set` 由消息循环处理，而通道（[`KeySink`]）在连接建立时
/// 就交给了 driver 长期消费——装卸只围绕 `Option<InstalledKeyHook>` 做「有则不重装、
/// 无则装」的幂等处理，接收端始终不变，避免「摘钩把通道一起带走、再装时 driver 拿着
/// 断开的旧端」。
pub struct KeyCtl {
    held: Option<InstalledKeyHook>,
    sink: KeySink,
    /// 本路径是否**允许**装钩。`detached()` 报 false：stdio 兜底路径与单测都没有
    /// driver 线程消费通道，装真钩子会当场劫持用户键盘（消息照发、无人消费）。
    /// 于是 `master.set(true)` 在这些路径上只翻门、不装钩。
    permitted: bool,
}

impl KeyCtl {
    pub fn new(sink: KeySink) -> Self {
        Self {
            held: None,
            sink,
            permitted: true,
        }
    }

    /// 「永不装钩」的空控制器：stdio 兜底路径与单测用（没有 driver 线程消费通道时，
    /// 装真钩子只会把按键堆在通道里）。`KeySource` 当场丢弃 → 发送端 disconnected，
    /// 即便误调 `enable()` 也不会往空通道里堆事件。
    pub fn detached() -> Self {
        let (_src, sink) = new_key_pump();
        Self {
            held: None,
            sink,
            permitted: false,
        }
    }

    /// 装钩（已在场则 no-op）。失败原样返回给调用侧转 degrade。
    pub fn enable(&mut self) -> Result<(), HookError> {
        if !self.permitted {
            return Ok(());
        }
        if self.held.is_some() {
            return Ok(());
        }
        let h = install(self.sink.clone())?;
        self.held = Some(h);
        Ok(())
    }

    /// 摘钩（不在场则 no-op）。`stop()` 内含 WM_QUIT + 限时 join，泵线程自行 unhook。
    pub fn disable(&mut self) {
        if let Some(h) = self.held.take() {
            h.stop();
        }
    }
}

#[cfg(test)]
#[path = "keyhook_tests.rs"]
mod tests;
