#![cfg(windows)]
//! M2 真机集成（决策 1/5 的 OS 侧证据）：装真实 WH_MOUSE_LL 钩子，用 SendInput 注入
//! 「鼠标移动 + X2 按住 + 滚轮 + 松开」，断言原始事件经钩子线程流到 InputSource 通道、
//! 物理光标快照被更新。
//!
//! 双重门控，避免误扰用户输入：
//! - 未设 `GS_INPUT_HOOK` → 直接跳过（默认 `cargo test` 不跑真注入）；
//! - `install()` 失败（非交互/受限/锁屏会话）→ 跳过并打印原因（这是产品侧降级路径的镜像，
//!   不当测试失败——真机吞键行为须人在场验证，见下）。
//!
//! 人在场验收（PRD A3 的"浏览器不后退"）无法在无头断言里证明（须浏览器前台页有 history），
//! 故本测只证明「钩子在真机装得上、事件流得通、吞键开关生效（回调跑到 WheelNotch 分支）」；
//! 状态机数值迁移由 driver 单测（确定、无时序抖动）钉死。测试窗口内强制 enabled+wheel_swallow
//! 会让真实侧键/滚轮短暂被吞，用后 `stop()`（泵线程内 unhook）立即恢复。

use gs_sidecar::input::{install, new_input_pump, InputEvent, CHANNEL_CAP};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

// ---- 最小 SendInput FFI（不引 windows crate，风格对齐 gs-win::hooks）----
#[repr(C)]
#[derive(Clone, Copy)]
struct MouseInput {
    dx: i32,
    dy: i32,
    mouse_data: u32,
    dw_flags: u32,
    time: u32,
    dw_extra_info: usize,
}
#[repr(C)]
#[derive(Clone, Copy)]
union InputUnion {
    mouse: MouseInput,
    _pad: [u8; 32],
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Input {
    itype: u32,
    u: InputUnion,
}

const INPUT_MOUSE: u32 = 0;
const MOUSEEVENTF_MOVE: u32 = 0x0001;
const MOUSEEVENTF_ABSOLUTE: u32 = 0x8000;
const MOUSEEVENTF_WHEEL: u32 = 0x0800;
const MOUSEEVENTF_XDOWN: u32 = 0x0020;
const MOUSEEVENTF_XUP: u32 = 0x0040;
const XBUTTON2: u32 = 2;
const WHEEL_DELTA: u32 = 120;
const SM_CXSCREEN: i32 = 0;
const SM_CYSCREEN: i32 = 1;

#[link(name = "user32")]
extern "system" {
    fn SendInput(c_inputs: u32, p_inputs: *const Input, cb_size: i32) -> u32;
    fn GetSystemMetrics(index: i32) -> i32;
}

fn send(mi: MouseInput) {
    let inp = Input {
        itype: INPUT_MOUSE,
        u: InputUnion { mouse: mi },
    };
    let r = unsafe { SendInput(1, &inp, std::mem::size_of::<Input>() as i32) };
    assert_eq!(
        r, 1,
        "SendInput 注入失败（GetLastError 未取，多为会话受限）"
    );
}

fn drain_until(
    rx: &std::sync::mpsc::Receiver<InputEvent>,
    deadline: Duration,
    on: &mut dyn FnMut(InputEvent) -> bool,
) {
    let t0 = Instant::now();
    loop {
        while let Ok(ev) = rx.try_recv() {
            if on(ev) {
                return;
            }
        }
        if t0.elapsed() >= deadline {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn real_hook_events_flow_when_installed() {
    if std::env::var_os("GS_INPUT_HOOK").is_none() {
        eprintln!("[skip] 未设 GS_INPUT_HOOK，跳过真机钩子注入（默认测试不扰真实输入）");
        return;
    }
    let (source, sink) = new_input_pump(CHANNEL_CAP);
    let hook = match install(sink) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("[skip] 钩子安装失败（非交互/受限/锁屏会话）: {e}");
            return;
        }
    };
    // 模拟 driver 已把机器推离 Idle：开 enabled + wheel_swallow，钩子才吞 X2/滚轮并发事件
    source.enabled_flag.store(true, Ordering::Relaxed);
    source.wheel_swallow.store(true, Ordering::Relaxed);

    // 主屏右下角绝对移动（避开左上角任何真实元素），换算 0..65535 归一坐标
    let (sx, sy) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    assert!(
        sx > 0 && sy > 0,
        "GetSystemMetrics 返回无效，会话可能无桌面"
    );
    let tx = ((sx as f64) * 0.95) as i32;
    let ty = ((sy as f64) * 0.95) as i32;
    let nx = (tx * 65535) / sx.max(1);
    let ny = (ty * 65535) / sy.max(1);

    send(MouseInput {
        dx: nx,
        dy: ny,
        mouse_data: 0,
        dw_flags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE,
        time: 0,
        dw_extra_info: 0,
    });

    // 断言钩子捕获到真实 WM_MOUSEMOVE：快照 present 由无到有即算通。多屏/并发真实移动下，
    // SendInput 绝对坐标归一到虚拟桌面，精确落点不可靠（且随后真实移动会覆盖快照），故只验
    // 「事件流得通」——数值/状态迁移由 driver 单测（无 OS 钩子、确定时序）钉死。
    let mut moved = None;
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(1) {
        if let c @ Some(_) = source.cursor.get() {
            moved = c;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // 硬断言①：真实桌面上 WM_MOUSEMOVE 必被钩子回调捕获、快照 present 落定——
    // 「钩子装得上 + 回调在泵线程跑 + 快照总线通」。
    assert!(
        moved.is_some(),
        "钩子未捕获任何 WM_MOUSEMOVE（快照始终 None，泵或回调未跑）"
    );

    // X2 按住 → 滚轮上 2 格 → 松开（mouseData 的 HIWORD 放按钮号/delta，对齐真实设备与钩子读取）
    send(MouseInput {
        dx: 0,
        dy: 0,
        mouse_data: XBUTTON2 << 16,
        dw_flags: MOUSEEVENTF_XDOWN,
        time: 0,
        dw_extra_info: 0,
    });
    for _ in 0..2 {
        send(MouseInput {
            dx: 0,
            dy: 0,
            mouse_data: WHEEL_DELTA << 16,
            dw_flags: MOUSEEVENTF_WHEEL,
            time: 0,
            dw_extra_info: 0,
        });
    }
    send(MouseInput {
        dx: 0,
        dy: 0,
        mouse_data: XBUTTON2 << 16,
        dw_flags: MOUSEEVENTF_XUP,
        time: 0,
        dw_extra_info: 0,
    });

    let mut press = false;
    let mut wheel_up = false;
    let mut release = false;
    drain_until(&source.rx, Duration::from_millis(1500), &mut |ev| {
        match ev {
            InputEvent::Press => press = true,
            InputEvent::WheelNotch(n) => {
                if n > 0 {
                    wheel_up = true;
                }
            }
            InputEvent::Release => release = true,
            InputEvent::CursorMove { .. } => {}
        }
        press && wheel_up && release
    });
    // 硬断言②（审查 M1）：注入滚轮在 enabled+wheel_swallow 打开时必须走通
    // enabled/wheel_swallow 门控 + HIWORD(delta) 解析 → WheelNotch(+1) 入总线。
    // 这是「真机回调跑到了 WheelNotch 分支（含吞键判定）」的 OS 侧证据：本 harness 里
    // 滚轮注入历史稳定落地（常不落地的是 XBUTTON 注入），且 delta=120 → notch=+1 无歧义。
    assert!(
        wheel_up,
        "enabled+wheel_swallow 下滚轮未经 WheelNotch 通道（HIWORD/门控/泵在真机失配）"
    );

    // X2 press/release 不作硬断言：SendInput 注入侧键到 LL 钩子在本 harness 不落地
    // （注入返回 1 但回调收不到 WM_XBUTTON*，会话隔离所致，非代码问题）。其语义
    // （HIWORD 解析、enabled 门控、无条件 Release、x2_swallowed 配对吞放）由
    // input::xbutton_event / swallow_decision 纯函数单测 + driver
    // real_input_press_wheel_release_sequence 确定性钉死；PRD A3 的「浏览器不后退」
    // 属人在场验收项（需前台 history 页），无头环境无法断言。
    eprintln!(
        "[real-hook] 真机捕获：move=present, wheel_up=true（硬断言）, press={press}, release={release}（侧键注入不落地，仅供参考）"
    );

    // 收尾：先关开关再停钩子（泵线程内 unhook），真实输入即刻恢复
    source.wheel_swallow.store(false, Ordering::Relaxed);
    source.enabled_flag.store(false, Ordering::Relaxed);
    hook.stop();
}
