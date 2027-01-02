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
use gs_win::spotmask::{
    SpotStyle, SPOT_DIM_MAX, SPOT_DIM_MIN, SPOT_FEATHER_MAX, SPOT_FEATHER_MIN, SPOT_RADIUS_MAX,
    SPOT_RADIUS_MIN,
};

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
/// 聚光子对象（批 5C C2）。设置页目前只有 `fx.spotlight` 布尔开关，没有数值控件；
/// 键名与环/波纹同风格，供脚本通道（批 5C C3）与后续设置项使用。
pub const KEY_SPOT: &str = "spotlight";
pub const KEY_SPOT_RADIUS: &str = "radiusLogicalPx";
pub const KEY_SPOT_DIM: &str = "dim";
pub const KEY_SPOT_FEATHER: &str = "featherLogicalPx";
/// 布尔位：隐藏未放大的系统光标（高亮环接管指针指示）。
pub const KEY_HIDE_SYSTEM_CURSOR: &str = "hideSystemCursor";

/// 单独读隐藏系统光标位（它不是样式，折进 `style_from_json` 会让「样式」函数名不副实）。
/// 缺键返回 `None` = 保持现状；类型不符返回 `Some(false)` 并让调用方记诊断。
pub fn hide_flag_from_json(v: &Value) -> (Option<bool>, Option<String>) {
    let Some(obj) = v.as_object() else {
        return (None, None);
    };
    let Some(raw) = obj.get(KEY_HIDE_SYSTEM_CURSOR) else {
        return (None, None);
    };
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
/// 环参数可表示的范围，**两条通道共用**：`fx.style.params`（这里）与用户脚本 `frame()` 的产出
/// （`fxjs::marshal`）。上界与特效层缓冲对齐（OCR 批 5B 低危 14 的推导）：`fxpaint::side_logical`
/// 的半尺寸上限 300 逻辑像素，最坏组合（内径 160 → 中心线 161、环宽 40 取半 20、幅度 0.5 → +80.5、
/// 呼吸 2、抗锯齿余量约 3）约 266 仍装得下。脚本通道曾放到 4096/512，`apply_frame` 直接写进
/// `RingStyle`，超界的环中心线落在缓冲之外 → 屏幕上什么都不画，而 `health.frames` 照跳、
/// 设置页显示「生效中」——正是下方注释说不许出现的静默形态（OCR 批 5C C3 中危）。
pub(crate) const RING_INNER_RADIUS_MAX: f64 = 160.0;
pub(crate) const RING_THICKNESS_MIN: f64 = 1.0;
pub(crate) const RING_THICKNESS_MAX: f64 = 40.0;
pub(crate) const RING_AMPLITUDE_MAX: f64 = 0.5;
pub(crate) const RING_LOBES_MAX: f64 = 24.0;
/// 脚本产出的 `alpha` 与颜色 AA 都是 0..1，不算额外约束，写在这里只为两条通道同一处取值。
pub(crate) const ALPHA_MAX: f64 = 1.0;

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
    read_clamped(
        obj,
        KEY_INNER_RADIUS,
        0.0,
        RING_INNER_RADIUS_MAX as f32,
        &mut ring.inner_radius_logical,
        &mut notes,
    );
    read_clamped(
        obj,
        KEY_THICKNESS,
        RING_THICKNESS_MIN as f32,
        RING_THICKNESS_MAX as f32,
        &mut ring.thickness_logical,
        &mut notes,
    );
    read_clamped(
        obj,
        KEY_AMPLITUDE,
        0.0,
        RING_AMPLITUDE_MAX as f32,
        &mut ring.amplitude,
        &mut notes,
    );
    read_clamped(obj, KEY_LOBES, 0.0, RING_LOBES_MAX as f32, &mut ring.lobes, &mut notes);
    read_clamped(obj, KEY_FREQUENCY, 0.0, RING_LOBES_MAX as f32, &mut ring.lobes, &mut notes);
    // 设置页（settings.ts:56）与 PRD:159 用的是 frequency，所以它必须排在 lobes 之后：
    // 同帧两者都在时以 frequency 为准，别让别名把用户改的值盖掉。
    read_clamped(
        obj,
        KEY_SMOOTHNESS,
        0.0,
        1.0,
        &mut ring.smoothness,
        &mut notes,
    );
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

/// 单独读聚光样式（同 [`hide_flag_from_json`] 的理由：它是另一族参数，不该混进环/波纹的
/// 三元组返回，否则既有调用点与单测都要跟着改签名）。
///
/// 返回 `None` = 本帧 JSON 里没有 `spotlight` 对象 ⇒ 调用方保持现状；出现但内容不合法时
/// 返回**夹紧后的默认值 + 诊断**，让控制面至少知道「你传的聚光参数我没全收」。
pub fn spot_style_from_json(v: &Value) -> (Option<SpotStyle>, Vec<String>) {
    let Some(obj) = v.as_object() else {
        return (None, Vec::new());
    };
    let Some(raw) = obj.get(KEY_SPOT) else {
        return (None, Vec::new());
    };
    let Some(sp) = raw.as_object() else {
        return (
            Some(SpotStyle::default()),
            vec![format!(
                "{KEY_SPOT} 不是对象（{raw}），已用内置默认聚光样式"
            )],
        );
    };
    let mut spot = SpotStyle::default();
    let mut notes = Vec::new();
    // 上下界一律引 `spotmask` 的公开常量（OCR 批 5C C2）：这里再抄一份字面量，改一处忘另一处
    // 就会出现两套口径——解析层说「没越界、不记诊断」，`SpotStyle::clamped()` 却静默夹掉。
    read_clamped(
        sp,
        KEY_SPOT_RADIUS,
        SPOT_RADIUS_MIN,
        SPOT_RADIUS_MAX,
        &mut spot.radius_logical,
        &mut notes,
    );
    read_clamped(
        sp,
        KEY_SPOT_DIM,
        SPOT_DIM_MIN,
        SPOT_DIM_MAX,
        &mut spot.dim,
        &mut notes,
    );
    read_clamped(
        sp,
        KEY_SPOT_FEATHER,
        SPOT_FEATHER_MIN,
        SPOT_FEATHER_MAX,
        &mut spot.feather_logical,
        &mut notes,
    );
    (Some(spot.clamped()), notes)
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
