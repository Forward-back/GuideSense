//! keyhook.rs 的单元测试：决策表（无真机）+ 装/摘钩状态（真机门）。
//!
//! 批 3 验收口径（`docs/04-进度记录.md` 批次表）：「钩子决策表驱动单测 + 装/摘钩状态单测」。

use super::*;
use crate::input::{set_master_on, set_text_focus};

const DOWN: u32 = WM_KEYDOWN;
const UP: u32 = WM_KEYUP;
const SYS_DOWN: u32 = WM_SYSKEYDOWN;
const SYS_UP: u32 = WM_SYSKEYUP;
const VK_SPACE: u32 = 0x20;
const VK_C: u32 = 0x43;

fn sc(action: &'static str, pressed: bool) -> KeyDecision {
    KeyDecision {
        emit: Some(KeyEvent::Shortcut { action, pressed }),
        swallow: true,
        // chord 分支：按下置位、抬起清位（与 keydecision::key_decision 一致）
        mark: if pressed { Mark::Set } else { Mark::Clear },
    }
}

/// 首次按下（按下位未置）的决策——绝大多数用例走这条。
fn dec(msg: u32, vk: u32, ctrl: bool, alt: bool, shift: bool) -> KeyDecision {
    key_decision(msg, vk, ctrl, alt, shift, true, false, false)
}

/// 携带「该 vk 已被记为按下」的决策（auto-repeat / 孤立抬起用）。
fn dec_down(msg: u32, vk: u32, ctrl: bool, alt: bool, shift: bool) -> KeyDecision {
    key_decision(msg, vk, ctrl, alt, shift, true, false, true)
}

/// 动作表逐条钉住（PRD FR-03 默认键表）：命中即「发动作 + 吞」，按下与抬起都吞。
#[test]
fn chord_table_covers_every_default_binding() {
    let want: [(u32, &str); 11] = [
        (0x47, "toggleMaster"),
        (0x41, "toggleAnnotation"),
        (0x50, "togglePen"),
        (0x45, "toggleEraser"),
        (0x54, "toggleText"),
        (0x55, "undo"),
        (0x52, "redo"),
        (0x5A, "toggleMirrorZoom"),
        (0x48, "cycleHighlightMode"),
        (0x4D, "toggleMagnifier"),
        (0x58, "clearLayer"),
    ];
    for (vk, action) in want {
        let shift = action == "clearLayer";
        assert_eq!(
            chord_action(vk, shift),
            Some(action),
            "动作表缺 {action}（vk={vk:#X}）"
        );
        assert_eq!(
            dec(if shift { SYS_DOWN } else { DOWN }, vk, true, true, shift),
            sc(action, true),
            "{action} 按下应吞+上报"
        );
        assert_eq!(
            dec(if shift { SYS_UP } else { UP }, vk, true, true, shift),
            sc(action, false),
            "{action} 抬起应吞+上报（只吞 down 会让应用收到孤立 up）"
        );
    }
}

/// 组合条件：`clearLayer` 必须带 Shift，其余绑定不看 Shift；缺任修饰键一律放行。
#[test]
fn chord_requires_modifiers_and_shift_only_for_clear_layer() {
    assert_eq!(chord_action(0x58, false), None, "Ctrl+Alt+X 未绑任何动作");
    assert_eq!(
        chord_action(0x47, true),
        None,
        "Ctrl+Alt+Shift+G 未绑任何动作"
    );
    // 按住 Shift 改大小写不改变其它绑定
    assert_eq!(dec(DOWN, 0x50, true, true, true), sc("togglePen", true));
    // 少一个修饰键就放行（Ctrl+Z 撤销、Alt+F4 都不该被吞）
    assert_eq!(dec(DOWN, 0x5A, true, false, false), IGNORE);
    assert_eq!(dec(DOWN, 0x5A, false, true, false), IGNORE);
    assert_eq!(
        dec(DOWN, VK_C, true, true, false),
        IGNORE,
        "Ctrl+Alt+C 未绑定：放行"
    );
}

/// `Esc`：只报按下、不吞（PRD FR-03:118 仅标注态有效，是否生效由控制平面判定）。
#[test]
fn escape_reports_down_only_and_never_swallows() {
    assert_eq!(
        dec(DOWN, VK_ESCAPE, false, false, false),
        KeyDecision {
            emit: Some(KeyEvent::Shortcut {
                action: "escape",
                pressed: true
            }),
            swallow: false,
            mark: Mark::Keep,
        }
    );
    assert_eq!(dec(UP, VK_ESCAPE, false, false, false), IGNORE);
    assert_eq!(
        dec(SYS_DOWN, VK_ESCAPE, false, false, false),
        dec(DOWN, VK_ESCAPE, false, false, false)
    );
}

/// OCR 批 3 #1/#6 的形状回归：吞键结论由 [`should_swallow`] 给出——有事件必须投成功才吞，
/// `swallow=false` 的事件（`Esc`）照样要投（旧写法 `swallow && match emit` 短路把它吞了），
/// 无事件的吞键（连发/孤立抬起）与投递结果无关。
#[test]
fn should_swallow_requires_a_successful_delivery_only_for_events() {
    let esc = dec(DOWN, VK_ESCAPE, false, false, false);
    assert!(!esc.swallow, "Esc 不吞");
    assert!(esc.emit.is_some(), "Esc 有事件要投");
    assert!(!should_swallow(&esc, true));
    assert!(!should_swallow(&esc, false));

    let chord = dec(DOWN, 0x50, true, true, false);
    assert!(should_swallow(&chord, true), "投递成功才吞");
    assert!(
        !should_swallow(&chord, false),
        "通道满/已摘 ⇒ 不吞，把按键交回应用（不给应用丢键）"
    );

    let repeat = dec_down(DOWN, 0x50, true, true, false);
    assert_eq!(repeat.emit, None, "连发不产出事件");
    assert!(should_swallow(&repeat, false), "无事件的吞键不看投递");
}

/// OCR 批 3 #2：`KBDLLHOOKSTRUCT` 没有 auto-repeat 标志，长按会反复投按下消息。
/// 按下位已置时的再来的按下消息只吞不报——否则「按住 `Ctrl+Alt+P` 一秒」会把
/// togglePen 翻转几十次。
#[test]
fn auto_repeat_swallows_without_emitting() {
    let first = dec(DOWN, 0x50, true, true, false);
    assert_eq!(first.mark, Mark::Set, "首次按下置位");
    for _ in 0..3 {
        let again = dec_down(DOWN, 0x50, true, true, false);
        assert_eq!(
            again,
            KeyDecision {
                emit: None,
                swallow: true,
                mark: Mark::Keep
            },
            "连发：继续吞、不再产出事件"
        );
    }
}

/// OCR 批 3 #7：抬起时修饰键可能已经松开（先松 Ctrl 再松字母），此刻 chord 判不出来。
/// 按下位还在 ⇒ 说明按下曾被吞 ⇒ 抬起也吞并清位，否则孤立 up 漏给前台应用。
#[test]
fn orphan_up_of_swallowed_chord_is_swallowed_by_the_down_bit() {
    let up = dec_down(UP, 0x50, false, false, false);
    assert_eq!(
        up,
        KeyDecision {
            emit: None,
            swallow: true,
            mark: Mark::Clear
        },
        "曾被吞的抬起：吞掉并清按下位"
    );
    // 没被吞过的抬起（正常打字）仍然放行
    assert_eq!(dec(UP, 0x50, false, false, false), IGNORE);
}

/// 两个门（总开关、文字焦点）优先于动作表：一律放行、不产出事件。
#[test]
fn gates_beat_the_chord_table() {
    // 总开关关（钩子本应已摘，双保险）
    assert_eq!(
        key_decision(DOWN, 0x41, true, true, false, false, false, false),
        IGNORE
    );
    // 文字输入焦点：Ctrl+Alt+* 与 Esc 全交回输入框（PRD FR-15:267 / A7）
    assert_eq!(
        key_decision(DOWN, 0x41, true, true, false, true, true, false),
        IGNORE
    );
    assert_eq!(
        key_decision(DOWN, VK_ESCAPE, false, false, false, true, true, false),
        IGNORE
    );
    // 门关时顺手清按下位：门开合之间不能留下「以为还按着」的脏位（否则下次按下被判连发）
    for gate in [
        key_decision(DOWN, 0x41, true, true, false, false, false, true),
        key_decision(DOWN, 0x41, true, true, false, true, true, true),
    ] {
        assert_eq!(gate.emit, None);
        assert!(!gate.swallow);
        assert_eq!(gate.mark, Mark::Clear, "门开合时必须清位");
    }
}

/// 本批不吞空格：临时穿透要等标注态信号进 sidecar（批 3 后半，依赖批 2 真机结论）。
#[test]
fn space_is_left_to_the_app_in_this_batch() {
    assert_eq!(dec(DOWN, VK_SPACE, false, false, false), IGNORE);
    assert_eq!(dec(UP, VK_SPACE, false, false, false), IGNORE);
}

/// 普通输入（打字、Ctrl+C、Alt+Tab）一律放行且不产出事件。
#[test]
fn ordinary_input_passes_through() {
    for (msg, vk, ctrl, alt, shift) in [
        (DOWN, 0x43, true, false, false),
        (UP, 0x43, true, false, false),
        (SYS_DOWN, 0x09, false, true, false),
        (DOWN, 0x31, false, false, false),
        (SYS_UP, 0x0A, true, true, false),
    ] {
        assert_eq!(dec(msg, vk, ctrl, alt, shift), IGNORE, "vk={vk:#X} 应放行");
    }
    assert!(!is_key_down(UP));
    assert!(is_key_down(SYS_DOWN));
}

/// 通道消费有上界且 FIFO（消息循环每轮预算有限，按键风暴不能挤占管道帧）。
#[test]
fn key_source_poll_is_bounded_and_fifo() {
    let (src, sink) = new_key_pump();
    for i in 0..(POLL_BUDGET as u32 + 20) {
        sink.tx
            .send(KeyEvent::Shortcut {
                action: if i % 2 == 0 { "undo" } else { "redo" },
                pressed: true,
            })
            .unwrap();
    }
    let got = src.poll_front();
    assert_eq!(got.len(), POLL_BUDGET);
    assert_eq!(
        got.first(),
        Some(&KeyEvent::Shortcut {
            action: "undo",
            pressed: true
        })
    );
    let rest = src.poll_front();
    assert_eq!(rest.len(), 20);
    assert!(src.poll_front().is_empty());
}

/// 装/摘钩状态（真机门，口径同 `input_tests::dropped_hook_converges_and_frees_slot`）：
/// 装成功 → 槽位占用（Busy 守卫，不互踩）→ drop 后槽位释放可再装。
/// 未设 `GS_INPUT_HOOK` 时跳过：默认测试不装全局键盘钩子，避免扰动真实输入。
#[test]
fn install_roundtrip_frees_slot_and_second_install_is_busy_guarded() {
    if std::env::var_os("GS_INPUT_HOOK").is_none() {
        eprintln!("[skip] 未设 GS_INPUT_HOOK，跳过真机键盘钩子装摘");
        return;
    }
    let _g = crate::input::global_state_test_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let (src, sink) = new_key_pump();
    let held = match install(sink.clone()) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("[skip] 键盘钩子安装失败（{e}），跳过：非交互会话/受限环境");
            return;
        }
    };
    // 槽位被占用时第二个实例放弃安装，且不影响第一个
    let second = install(sink.clone());
    assert!(matches!(second, Err(HookError::Busy)));
    drop(held);
    // drop 已收敛：槽位释放，可再装（总开关反复开关走的就是这条路）
    let again = install(sink);
    assert!(again.is_ok(), "drop 后槽位未释放：{:?}", again.err());
    drop(src);
}

/// 门的读写往返（server 与钩子共享的一对原子；批 3 的 textFocus 真消费口径）。
#[test]
fn shared_gates_roundtrip() {
    let _g = crate::input::global_state_test_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let (m0, f0) = (crate::input::master_on(), crate::input::text_focus());
    set_master_on(!m0);
    assert_eq!(crate::input::master_on(), !m0);
    set_text_focus(!f0);
    assert_eq!(crate::input::text_focus(), !f0);
    set_master_on(m0);
    set_text_focus(f0);
}
