//! 批 3：快捷键**动作表与纯决策函数**（`WH_KEYBOARD_LL` 的无 FFI 那一半）。
//!
//! 为什么单独立模块（而不是留在 `keyhook.rs`）：
//! - `keyhook.rs` 的主体是钩子生命周期（装/摘、泵线程、槽位守卫、FFI），本模块是
//!   **协议语义**（哪个组合等于哪个动作、什么时候吞键）。两者的验证手段完全不同：
//!   本模块全部可以无真机断言，钩子生命周期必须真机门。
//! - 动作表是**跨语言契约**的一半：`chord_action` 的动作 id 必须与
//!   `src/shared/src/constants.ts` 的 `DEFAULT_HOTKEYS` 逐字一致，漂移由
//!   `tests/unit/hotkey-actions.test.ts` 文本解析比对钉住。把这张表放在没有 `unsafe`
//!   的文件里，改表时不需要在 FFI 代码里滚来滚去。
//!
//! 门（总开关、文字输入焦点）的**单一真相源在 `input.rs`**：PRD §8.3 要求「聚焦期间
//! 抑制所有 GuideSense 快捷键（含临时穿透键与整屏缩放按住键）」，鼠标钩子与键盘钩子
//! 必须读同一对原子，否则会出现「滚轮不缩放但 `Ctrl+Alt+Z` 仍生效」的半抑制状态。
//! 本模块只把它们当入参，决策函数保持纯函数。

/// 键盘钩子产出的已解析动作。`action` 取控制平面动作 id，与
/// `src/shared/src/constants.ts` 的 `DEFAULT_HOTKEYS` 键名逐一对齐（漂移由
/// `tests/unit/hotkey-actions.test.ts` 门禁钉住）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEvent {
    /// 解析出的快捷键动作（含按下/抬起）。`escape` = 全局 `Esc`（是否生效由控制平面按
    /// 标注态判定，PRD FR-03:118「仅标注态有效」）。
    Shortcut { action: &'static str, pressed: bool },
    /// 临时穿透键（空格）按下/抬起——本批不产出，留给批 3 后半（见 `keyhook.rs` 模块头）。
    Passthrough { pressed: bool },
}

/// 单条按键消息的处理结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyDecision {
    /// 要投递给控制平面的动作（None = 不产出事件）。
    pub emit: Option<KeyEvent>,
    /// 是否吞掉这条消息（true = 不传给下层应用）。
    pub swallow: bool,
    /// 是否更新该 vk 的「按下位」（OCR 批 3 #2/#7：`WH_KEYBOARD_LL` 的 `KBDLLHOOKSTRUCT`
    /// 没有 auto-repeat 标志，长按会反复投 `WM_KEYDOWN`；抬起时的修饰键状态也可能与
    /// 按下时不同。故由钩子侧维护按下位图，用它区分「首次按下 / 连发 / 曾被吞的抬起」）。
    pub mark: Mark,
}

/// 按下位的动作（`Mark::Keep` = 不动）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Keep,
    Set,
    Clear,
}

/// `pub(crate)`：`server_tests` 的门契约测要拿它逐行比对决策。
pub(crate) const IGNORE: KeyDecision = KeyDecision {
    emit: None,
    swallow: false,
    mark: Mark::Keep,
};

// Win32 常量（本模块子集；sidecar 零 windows crate 依赖）
/// 按下类消息：产品侧只用 [`is_key_down`] 判按下分支，抬起常量给决策表用例用。
pub const WM_KEYDOWN: u32 = 0x0100;
#[allow(dead_code)]
pub const WM_KEYUP: u32 = 0x0101;
// 注意不是 0x0102/0x0103：那是 WM_CHAR/WM_DEADCHAR。带 Alt 的组合键走 SYS 分支，
// 认错会把「按住 Alt 的组合」全部漏掉（低级键盘钩子本来也收不到 WM_CHAR）。
pub const WM_SYSKEYDOWN: u32 = 0x0104;
#[allow(dead_code)]
pub const WM_SYSKEYUP: u32 = 0x0105;
pub const VK_SHIFT: i32 = 0x10;
pub const VK_CONTROL: i32 = 0x11;
/// Alt 按下标志：从 `KBDLLHOOKSTRUCT.flags` 读，不用 `GetAsyncKeyState(VK_MENU)`
/// （Alt 组合里该读数不可靠，见 `keyhook.rs::mods`）。
pub const LLKHF_ALTDOWN: u32 = 0x20;

/// 虚拟键码 A–Z（Ctrl+Alt 组合表用；数字/符号键本批不绑）。
const VK_A: u32 = 0x41;
const VK_E: u32 = 0x45;
const VK_G: u32 = 0x47;
const VK_H: u32 = 0x48;
const VK_M: u32 = 0x4D;
const VK_P: u32 = 0x50;
const VK_R: u32 = 0x52;
const VK_T: u32 = 0x54;
const VK_U: u32 = 0x55;
const VK_X: u32 = 0x58;
const VK_Z: u32 = 0x5A;

/// `Esc` 的虚拟键码（控制平面/测试引用，避免裸写 0x1B）。
pub const VK_ESCAPE: u32 = 0x1B;

/// `Ctrl+Alt(+Shift)` 组合 → 动作 id（PRD FR-03 默认键表）。
/// `clearLayer` 是唯一带 Shift 的绑定（`Ctrl+Alt+Shift+X`），其余组合按**物理 Shift
/// 不参与判定**：按住 Shift 调大小写不该改变动作，故 `shift` 只用于区分 `X` 的两条绑定。
pub fn chord_action(vk: u32, shift: bool) -> Option<&'static str> {
    match vk {
        VK_G if !shift => Some("toggleMaster"),
        VK_A => Some("toggleAnnotation"),
        VK_P => Some("togglePen"),
        VK_E => Some("toggleEraser"),
        VK_T => Some("toggleText"),
        VK_U => Some("undo"),
        VK_R => Some("redo"),
        VK_Z => Some("toggleMirrorZoom"),
        VK_H => Some("cycleHighlightMode"),
        VK_M => Some("toggleMagnifier"),
        VK_X if shift => Some("clearLayer"),
        _ => None,
    }
}

/// 按下类消息（`WM_KEYDOWN`/`WM_SYSKEYDOWN`；组合键走 SYS 分支，两者都要认）。
pub fn is_key_down(msg: u32) -> bool {
    msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN
}

/// 由「决策 + 投递结果」得出最终是否吞键（钩子侧与单测共用，OCR 批 3 #1/#6 的形状）：
/// **有事件时必须投递成功才吞**——投递失败意味着通道已满或槽位已摘，此刻把按键交回应用
/// 比吞掉更好（原先 `d.swallow && match d.emit {...}` 的短路写法让 `swallow=false` 的
/// 分支（`Esc`）连发送都不执行）；无事件的吞键（连发、孤立抬起）不依赖投递结果。
pub fn should_swallow(d: &KeyDecision, sent: bool) -> bool {
    if d.emit.is_some() {
        d.swallow && sent
    } else {
        d.swallow
    }
}

/// 键盘钩子决策表（纯函数，全参数传入；`down` = 该 vk 此刻是否已被钩子记为按下）。
///
/// 抑制优先级（PRD §8.3 / FR-11 / FR-15:267）：
/// 1. 总开关关或文字输入焦点 → 一律放行：`Ctrl+Alt+*`、`Esc` 都交回应用/输入框
///    （`Esc` 取消输入归渲染层，`Enter` 不经本钩子）。总开关这一路是双保险——钩子本应
///    已摘，但 `master.set` 与装钩之间、以及 stdio 兜底路径都可能带着钩子跑，绝不吞键、
///    绝不发动作。此路顺手 `Clear` 按下位，免得门开合之间留下「以为还按着」的脏位。
/// 2. `Esc` → 只报按下、**不吞**（非标注态时它是应用自己的键）。
/// 3. 连发（`down` 已置位且又是按下消息）→ 继续吞、**不再产出事件**：`WH_KEYBOARD_LL`
///    的 `KBDLLHOOKSTRUCT` 没有 auto-repeat 标志，长按 `Ctrl+Alt+P` 会反复投按下消息，
///    不区分就会把「切换画笔」翻转几十次。
/// 4. `Ctrl+Alt(+Shift)` 命中动作表 → 发动作 + 吞（按下与抬起都吞：只吞 down 会让应用
///    收到孤立 up，部分应用会卡在该键的半按下状态）。按下置位、抬起清位。
/// 5. 抬起消息但 chord 已不成立（先松了 Ctrl/Alt 再松字母）而按下位还在 → 说明按下曾被
///    我们吞掉，抬起也吞并清位，否则孤立 up 漏给前台应用。
/// 6. 其余 → 放行且不产出事件（用户正常输入）。
pub fn key_decision(
    msg: u32,
    vk: u32,
    ctrl: bool,
    alt: bool,
    shift: bool,
    master_on: bool,
    focus: bool,
    down: bool,
) -> KeyDecision {
    if !master_on || focus {
        return KeyDecision {
            emit: None,
            swallow: false,
            mark: if down { Mark::Clear } else { Mark::Keep },
        };
    }
    let pressed = is_key_down(msg);
    if vk == VK_ESCAPE {
        return if pressed {
            KeyDecision {
                emit: Some(KeyEvent::Shortcut {
                    action: "escape",
                    pressed: true,
                }),
                swallow: false,
                mark: Mark::Keep,
            }
        } else {
            IGNORE
        };
    }
    if pressed && down {
        // 规则 3：auto-repeat 连发
        return KeyDecision {
            emit: None,
            swallow: true,
            mark: Mark::Keep,
        };
    }
    if ctrl && alt {
        if let Some(action) = chord_action(vk, shift) {
            return KeyDecision {
                emit: Some(KeyEvent::Shortcut { action, pressed }),
                swallow: true,
                mark: if pressed { Mark::Set } else { Mark::Clear },
            };
        }
    }
    if !pressed && down {
        return KeyDecision {
            emit: None,
            swallow: true,
            mark: Mark::Clear,
        };
    }
    IGNORE
}
