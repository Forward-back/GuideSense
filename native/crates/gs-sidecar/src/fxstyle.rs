//! 特效样式参数解析（`fx.style.params.params` → `RingStyle` / `RippleStyle`）。
//!
//! 自 `fxctl.rs` 拆出（AGENTS.md 500 行上限）。这里只做**纯数据换算**：不碰窗口、不碰线程、
//! 不读全局态，所以单测无需桌面会话。`fxctl.rs` 用 `pub use crate::fxstyle::*;` 再导出，
//! 服务端与单测沿用 `crate::fxctl::style_from_json` 一条路径即可。
//!
//! **口径**（与放大镜一致，见 `fxctl.rs` 头注）：缺键/类型不符/非有限值一律保留默认并记一条
//! 诊断；越界值夹到端点并记诊断；未知键静默忽略——批 5C 的脚本通道会带自己的键，在这里报错
//! 只会把合法参数一起作废。

use serde_json::Value;

use gs_win::fxpaint::{parse_hex_color, RingStyle, RippleStyle};

/// `fx.style.params.params` 的 JSON 键名（设置页 `fx.ringParams` 的字段名原样透传）。
pub const KEY_INNER_RADIUS: &str = "innerRadiusLogicalPx";
pub const KEY_THICKNESS: &str = "thicknessLogicalPx";
pub const KEY_AMPLITUDE: &str = "amplitude";
pub const KEY_LOBES: &str = "lobes";
/// 设置页用的键名（`fx.ringParams.frequency`）。它的语义是**环上正弦波瓣个数**，
/// 不是时间频率（`gs-win/src/fxpaint.rs:12` 已写明）——所以它与 `lobes` 是同一个字段的
/// 两个名字，`lobes` 是脚本通道的别名，同帧出现时以后者为准。
pub const KEY_FREQUENCY: &str = "frequency";
pub const KEY_SMOOTHNESS: &str = "smoothness";
pub const KEY_COLOR: &str = "color";
pub const KEY_RIPPLE: &str = "ripple";
/// 布尔位：隐藏未放大的系统光标（高亮环接管指针指示）。
pub const KEY_HIDE_SYSTEM_CURSOR: &str = "hideSystemCursor";

/// 单独读隐藏系统光标位（它不是样式，折进 `style_from_json` 会让「样式」函数名不副实）。
/// 缺键返回 `None` = 保持现状；类型不符返回 `Some(false)` 并让调用方记诊断。
pub fn hide_flag_from_json(v: &Value) -> (Option<bool>, Option<String>) {
    let Some(obj) = v.as_object() else { return (None, None) };
    let Some(raw) = obj.get(KEY_HIDE_SYSTEM_CURSOR) else { return (None, None) };
    match raw.as_bool() {
        Some(b) => (Some(b), None),
        None => (
            Some(false),
            Some(format!("{KEY_HIDE_SYSTEM_CURSOR} 不是布尔值，已按关闭处理")),
        ),
    }
}

/// 把样式 JSON 折进内置默认，返回 `(环样式, 波纹样式, 诊断)`。
///
/// 口径：缺键/类型不符/非有限值一律**保留默认并记一条诊断**（讲解者宁可看到旧参数，
/// 也不要看到特效消失）；越界值夹到端点并记诊断。未知键静默忽略——脚本通道（批 5C）
/// 会带自己的键，在这里报错只会把合法参数一起作废。
pub fn style_from_json(v: &Value) -> (RingStyle, RippleStyle, Vec<String>) {
    let mut ring = RingStyle::default();
    let mut ripple = RippleStyle::default();
    let mut notes: Vec<String> = Vec::new();
    let Some(obj) = v.as_object() else {
        if !v.is_null() {
            notes.push("fx.style.params 不是对象，已用内置默认样式".to_string());
        }
        return (ring, ripple, notes);
    };
    // 上界与特效层尺寸对齐（OCR 批 5B 低危 14）：`fxpaint::side_logical` 的半尺寸上限是 300
    // 逻辑像素，最坏组合（内径 160 → 中心线 161、环宽 40 取半 20、幅度 0.5 → +80.5、呼吸 2、
    // 抗锯齿余量约 3）约 266，仍装得下。放到 200/1.0 时最坏要 380+，环会被缓冲边缘切成
    // 直线弧，而且**没有任何诊断**——用户只看到一个被切平的环。
    read_clamped(obj, KEY_INNER_RADIUS, 0.0, 160.0, &mut ring.inner_radius_logical, &mut notes);
    read_clamped(obj, KEY_THICKNESS, 1.0, 40.0, &mut ring.thickness_logical, &mut notes);
    read_clamped(obj, KEY_AMPLITUDE, 0.0, 0.5, &mut ring.amplitude, &mut notes);
    read_clamped(obj, KEY_LOBES, 0.0, 24.0, &mut ring.lobes, &mut notes);
    read_clamped(obj, KEY_FREQUENCY, 0.0, 24.0, &mut ring.lobes, &mut notes);
    // 设置页（settings.ts:56）与 PRD:159 用的是 frequency，所以它必须排在 lobes 之后：
    // 同帧两者都在时以 frequency 为准，别让别名把用户改的值盖掉。
    read_clamped(obj, KEY_SMOOTHNESS, 0.0, 1.0, &mut ring.smoothness, &mut notes);
    if let Some(v) = obj.get(KEY_COLOR) {
        // 类型不符也要留话（OCR 批 5B 低危 11）：静默走默认色会让控制面收到「样式已生效」
        // 的 Health，画出来却是另一个颜色。
        match v.as_str() {
            Some(s) => match parse_hex_color(s) {
                Some(c) => ring.color = c,
                None => notes.push(format!("环颜色 {s:?} 不是 #RGB/#RRGGBB(#AA)，已保留原色")),
            },
            None => notes.push(format!("环颜色不是字符串（{v}），已保留原色")),
        }
    }
    if let Some(v) = obj.get(KEY_RIPPLE) {
        let Some(rp) = v.as_object() else {
            notes.push(format!("波纹参数不是对象（{v}），已保留原样式"));
            return (ring, ripple, notes);
        };
        let mut dur = ripple.duration_ms as f32;
        read_clamped(rp, "durationMs", 120.0, 2000.0, &mut dur, &mut notes);
        ripple.duration_ms = dur as u64;
        read_clamped(
            rp,
            "distanceLogicalPx",
            8.0,
            300.0,
            &mut ripple.distance_logical,
            &mut notes,
        );
        read_clamped(
            rp,
            "thicknessLogicalPx",
            1.0,
            20.0,
            &mut ripple.thickness_logical,
            &mut notes,
        );
        if let Some(v) = rp.get(KEY_COLOR) {
            match v.as_str() {
                Some(s) => match parse_hex_color(s) {
                    Some(c) => ripple.color = c,
                    None => notes.push(format!("波纹颜色 {s:?} 非法，已保留原色")),
                },
                None => notes.push(format!("波纹颜色不是字符串（{v}），已保留原色")),
            }
        }
    }
    (ring, ripple, notes)
}

/// 读一个可选的有限数并夹到 `[lo, hi]`；缺键/非数/非有限则不动 `out`。
fn read_clamped(
    map: &serde_json::Map<String, Value>,
    key: &str,
    lo: f32,
    hi: f32,
    out: &mut f32,
    notes: &mut Vec<String>,
) {
    let Some(raw) = map.get(key) else { return };
    let Some(num) = raw.as_f64() else {
        notes.push(format!("{key} 不是数字，已保留默认 {}", *out));
        return;
    };
    let v = num as f32;
    if !v.is_finite() {
        notes.push(format!("{key} 非有限值，已保留默认 {}", *out));
        return;
    }
    let clamped = v.clamp(lo, hi);
    if clamped != v {
        notes.push(format!("{key}={v} 越界，已夹到 {clamped}"));
    }
    *out = clamped;
}
