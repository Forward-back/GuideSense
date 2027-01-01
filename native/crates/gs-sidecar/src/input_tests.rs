//! input.rs 的单元测试。
//!
//! 自 input.rs 尾部整体拆出（AGENTS.md「超 500 行文件触及即拆」：
//! 先按测试/产品分文件，产品侧的按职责拆分随后续批次），内容逐字未改。
use super::*;

#[test]
fn xbutton_only_forward() {
    assert_eq!(
        xbutton_event(WM_XBUTTONDOWN, XBUTTON2, HOLD_BUTTON_XBUTTON2),
        Some(InputEvent::Press)
    );
    assert_eq!(
        xbutton_event(WM_XBUTTONUP, XBUTTON2, HOLD_BUTTON_XBUTTON2),
        Some(InputEvent::Release)
    );
    // 后退键 X1 一律忽略（不产事件，也不吞）
    assert_eq!(
        xbutton_event(WM_XBUTTONDOWN, XBUTTON1, HOLD_BUTTON_XBUTTON2),
        None
    );
    assert_eq!(
        xbutton_event(WM_XBUTTONUP, XBUTTON1, HOLD_BUTTON_XBUTTON2),
        None
    );
    // 换成后退键做触发键时，同一对消息反过来成立（批 4：zoom.holdButton 的解析面）
    assert_eq!(
        xbutton_event(WM_XBUTTONDOWN, XBUTTON1, HOLD_BUTTON_XBUTTON1),
        Some(InputEvent::Press)
    );
    assert_eq!(
        xbutton_event(WM_XBUTTONDOWN, XBUTTON2, HOLD_BUTTON_XBUTTON1),
        None
    );
    // 其他消息号即便 hiword=XBUTTON2 也不产事件
    assert_eq!(
        xbutton_event(WM_MOUSEWHEEL, XBUTTON2, HOLD_BUTTON_XBUTTON2),
        None
    );
    assert_eq!(
        xbutton_event(WM_MOUSEMOVE, XBUTTON2, HOLD_BUTTON_XBUTTON2),
        None
    );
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

/// M4/H2 + 批 4：吞放决策表全组合钉。核心回归：
/// 1) X2 up 的吞**只看位图里那个按钮号、不看 enabled**——「down 被吞 → 中途 enabled
///    翻 false → up 放行」正是浏览器收到孤立 up 触发前进的事故窗口（审查 H2 窗口 b）。
/// 2) 位图按按钮号分槽（OCR 批4 中危）：改触发键后旧键的 up 仍按自己的位吞（A3 红线），
///    新键的 up 不被旧位误吞。
#[test]
fn swallow_decision_table() {
    use InputEvent::*;
    // 批 4：触发键成了进程级原子，本表按出厂键 XBUTTON2 断言 → 与改键用例互斥
    let _g = hook_test_lock()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    set_hold_button(HOLD_BUTTON_XBUTTON2);
    const UP_D: u16 = 120u16; // wheel delta = +120
    const DN_D: u16 = (-120i16) as u16; // delta = -120
    const B1: u8 = SWALLOW_BIT_XBUTTON1;
    const B2: u8 = SWALLOW_BIT_XBUTTON2;
    const NO: u8 = 0;

    // —— X2 down ——
    // 启用 + 记账成功：发 Press、吞、置位
    assert_eq!(
        dec(WM_XBUTTONDOWN, XBUTTON2, XBUTTON2, true, false, true, NO),
        (Some(Press), true, B2)
    );
    // 启用 + 通道满（send_ok=false）：放行，绝不吞（红线：丢事件不得吞键）
    assert_eq!(
        dec(WM_XBUTTONDOWN, XBUTTON2, XBUTTON2, true, true, false, NO),
        (Some(Press), false, NO)
    );
    // 未启用：不发不吞，位图不动
    assert_eq!(
        dec(WM_XBUTTONDOWN, XBUTTON2, XBUTTON2, false, false, false, B2),
        (None, false, B2)
    );
    // X1 的 down 置自己那一位，不踩 X2 的位（改键窗口里两位可共存）
    assert_eq!(
        dec(WM_XBUTTONDOWN, XBUTTON1, XBUTTON1, true, false, true, B2),
        (Some(Press), true, B1 | B2)
    );

    // —— X2 up：吞只看位 ——
    // 窗口 b：down 曾吞、enabled 已翻 false → up 仍必须吞 + 发 Release + 清位
    assert_eq!(
        dec(WM_XBUTTONUP, XBUTTON2, XBUTTON2, false, false, true, B2),
        (Some(Release), true, NO)
    );
    // 正常配对：enabled 仍 true
    assert_eq!(
        dec(WM_XBUTTONUP, XBUTTON2, XBUTTON2, true, true, true, B2),
        (Some(Release), true, NO)
    );
    // 窗口 a：down 没吞（未启用或通道满）→ up 放行（浏览器自成对，不误伤导航）
    assert_eq!(
        dec(WM_XBUTTONUP, XBUTTON2, XBUTTON2, true, true, true, NO),
        (Some(Release), false, NO)
    );
    // 窗口 c 之外：up 即便 try_send 失败也照吞——PRD A3「不触发前进」优先，
    // 丢掉的 Release 由 Enabled 边沿/下一次 down 兜底
    assert_eq!(
        dec(WM_XBUTTONUP, XBUTTON2, XBUTTON2, true, false, false, B2),
        (Some(Release), true, NO)
    );

    // —— 改键遗留（批 4，OCR 中危）：位图按按钮号各自配对 ——
    // 触发键已被 config.update 改成 XBUTTON1，旧 X2 的 down 曾被吞（B2 还置着）：
    // 这条 X2 up 匹配不上 want，放行 = 浏览器收到孤立 up = PRD A3 红线
    // ⇒ 吞掉并补 Release，且只清自己那一位，B1 留给 X1 的配对。
    assert_eq!(
        dec(WM_XBUTTONUP, XBUTTON2, XBUTTON1, true, true, true, B1 | B2),
        (Some(Release), true, B1)
    );
    // 反向：新键 X1 的 up（want 已是 X1）不被旧 X2 的位误吞——发 Release 但不吞，
    // B2 原样留着等它自己的 up。
    assert_eq!(
        dec(WM_XBUTTONUP, XBUTTON1, XBUTTON1, true, true, true, B2),
        (Some(Release), false, B2)
    );

    // —— 非触发键的侧键：位图为 0 时一律放行（X1 留给 M3 标注） ——
    assert_eq!(
        dec(WM_XBUTTONDOWN, XBUTTON1, XBUTTON2, true, true, true, NO),
        (None, false, NO)
    );
    assert_eq!(
        dec(WM_XBUTTONUP, XBUTTON1, XBUTTON2, true, true, true, NO),
        (None, false, NO)
    );
    // 非 XBUTTON 消息号（中键按下 0x0207）即便 hiword=2 也不算侧键
    assert_eq!(
        dec(0x0207, XBUTTON2, XBUTTON2, true, true, true, B2),
        (None, false, B2)
    );
    // 横向滚轮 WM_MOUSEHWHEEL(0x020E) 不在消费面：绝不吞（PRD 只劫持纵向滚轮）
    assert_eq!(
        dec(0x020E, UP_D, XBUTTON2, true, true, true, NO),
        (None, false, NO)
    );
    // 移动/未知消息一律放行
    assert_eq!(
        dec(WM_MOUSEMOVE, 0, XBUTTON2, true, true, true, B2),
        (None, false, B2)
    );

    // —— WHEEL ——
    // 激活 + 记账成功：发 notch、吞
    assert_eq!(
        dec(WM_MOUSEWHEEL, UP_D, XBUTTON2, true, true, true, B2),
        (Some(WheelNotch(1)), true, B2)
    );
    assert_eq!(
        dec(WM_MOUSEWHEEL, DN_D, XBUTTON2, true, true, true, NO),
        (Some(WheelNotch(-1)), true, NO)
    );
    // 记账失败 → 放行（不吞页面滚动）
    assert_eq!(
        dec(WM_MOUSEWHEEL, UP_D, XBUTTON2, true, true, false, NO),
        (Some(WheelNotch(1)), false, NO)
    );
    // 机器 Idle（wheel_swallow=false）：滚轮照常滚页面，不发不吞
    assert_eq!(
        dec(WM_MOUSEWHEEL, UP_D, XBUTTON2, true, false, true, NO),
        (None, false, NO)
    );
    // enabled=false：即便 wheel_swallow 残留也不劫持
    assert_eq!(
        dec(WM_MOUSEWHEEL, UP_D, XBUTTON2, false, true, true, NO),
        (None, false, NO)
    );
    // delta=0（精细滚轮的微动帧）：无格 → 不发不吞
    assert_eq!(
        dec(WM_MOUSEWHEEL, 0, XBUTTON2, true, true, true, NO),
        (None, false, NO)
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
/// 批 4 起与「改触发键」的用例共用同一把进程级锁（`input::global_state_test_lock`）。
fn hook_test_lock() -> &'static std::sync::Mutex<()> {
    global_state_test_lock()
}

/// 批 4：`zoom.holdButton` 改触发键不重装钩子——钩子每次回调读进程级原子。
#[test]
fn hold_button_switch_takes_effect_without_reinstall() {
    use InputEvent::*;
    let _g = hook_test_lock()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    assert!(set_hold_button(HOLD_BUTTON_XBUTTON1));
    assert_eq!(hold_button_id(), HOLD_BUTTON_XBUTTON1);
    // 后退键成为触发键：down 发 Press 并吞、置位
    assert_eq!(
        dec(WM_XBUTTONDOWN, XBUTTON1, XBUTTON1, true, false, true, 0),
        (Some(Press), true, SWALLOW_BIT_XBUTTON1)
    );
    // 前进键此刻是别人的键：不吞不发（留给标注/M3）
    assert_eq!(
        dec(WM_XBUTTONDOWN, XBUTTON2, XBUTTON1, true, false, true, 0),
        (None, false, 0)
    );
    // up 无条件 Release（H2 口径）
    assert_eq!(
        dec(
            WM_XBUTTONUP,
            XBUTTON1,
            XBUTTON1,
            true,
            true,
            true,
            SWALLOW_BIT_XBUTTON1
        ),
        (Some(Release), true, 0)
    );
    // 非触发键的 up 依旧不吞不发（X1 留给标注；改键卡 HOLD 不由这里兜，
    // 而是 server 改键时 stage.request_release() → driver 喂 Release）
    assert_eq!(
        dec(
            WM_XBUTTONUP,
            XBUTTON2,
            XBUTTON1,
            true,
            true,
            true,
            SWALLOW_BIT_XBUTTON1
        ),
        (None, false, SWALLOW_BIT_XBUTTON1)
    );
    // 位没置位时的孤立 X2 up 不动作（X2 已不是触发键）
    assert_eq!(
        dec(WM_XBUTTONUP, XBUTTON2, XBUTTON1, true, false, true, 0),
        (None, false, 0)
    );
    // 非法按钮号不改现值
    assert!(!set_hold_button(9));
    assert_eq!(hold_button_id(), HOLD_BUTTON_XBUTTON1);
    set_hold_button(HOLD_BUTTON_XBUTTON2);
}

/// 决策表调用包装（批 3 起 `swallow_decision` 多一个 `suppressed` 门）：
/// 既有 26 条用例断言的都是「无文字焦点」的旧口径，统一传 false，
/// 焦点门本身由 `text_focus_gate_*` 用例直调 `swallow_decision` 覆盖。
#[allow(clippy::too_many_arguments)]
fn dec(
    msg: u32,
    hiword: u16,
    want: u16,
    enabled: bool,
    wheel_swallow: bool,
    send_ok: bool,
    swallowed: u8,
) -> (Option<InputEvent>, bool, u8) {
    swallow_decision(
        msg,
        hiword,
        want,
        enabled,
        wheel_swallow,
        send_ok,
        swallowed,
        false,
    )
}

/// 批 3 文字焦点门（PRD §8.3 / FR-15:267）：聚焦期间不触发按住键、不劫持滚轮，
/// 但**已吞待配的 up 必须补 Release 且照吞**——否则浏览器拿到孤立 up（A3 红线），
/// 且缩放机器卡在放大态出不来。
#[test]
fn text_focus_gate_keeps_release_pairing_but_drops_new_presses() {
    let b2 = SWALLOW_BIT_XBUTTON2;
    // 聚焦中按下：不发 Press、不吞、不置位（页面照常收到侧键，用户此刻在打字）
    assert_eq!(
        swallow_decision(
            WM_XBUTTONDOWN,
            XBUTTON2,
            XBUTTON2,
            true,
            false,
            true,
            0,
            true
        ),
        (None, false, 0)
    );
    // 聚焦前的按压遗留：up 仍补 Release + 吞 + 清位
    assert_eq!(
        swallow_decision(WM_XBUTTONUP, XBUTTON2, XBUTTON2, true, true, true, b2, true),
        (Some(InputEvent::Release), true, 0)
    );
    // 聚焦中的滚轮：一律放行给应用滚动内容（不吞不发）
    assert_eq!(
        swallow_decision(WM_MOUSEWHEEL, 120, XBUTTON2, true, true, true, 0, true),
        (None, false, 0)
    );
    // 门快照读写往返（server 写、钩子读的同一对原子）
    let _g = global_state_test_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    set_text_focus(true);
    assert!(text_focus());
    set_text_focus(false);
    assert!(!text_focus());
    set_master_on(true);
    assert!(master_on());
    set_master_on(false);
    assert!(!master_on());
}
