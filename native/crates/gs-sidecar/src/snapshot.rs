//! `config.update` 全量快照的 sidecar 侧解读（批 4）。
//!
//! 协议口径：`SidecarInbound::ConfigUpdate { version, config }` 的 `config` 是
//! `Record<string, unknown>`（`gs-protocol/src/messages.rs` 的 `ConfigUpdate`），
//! 键名点分、**全量替换**语义（docs/02-架构设计.md §9.3）。原先 server.rs 只把快照
//! 存进 `Session.config` 当摆设（`#[allow(dead_code)]`），本文件把它接进热路径。
//!
//! 这里只解读缩放相关的 5 个键；其余键（`capture.* / fx.* / toolbar.* /
//! annotations.*`）由控制平面自释义，sidecar 忽略。`zoom.mirrorEnabled` 属 M3
//! 局部放大镜，本批不消费。
//!
//! 默认值与钳制范围是 TS 侧 `src/shared/src/settings.ts` 之外的**第二道防线**：控制平面
//! 已经 sanitize+clamp，但快照仍是外部输入（旧版 main、手工构造、以后新增来源），
//! 所以「缺键回落 / 越界钳制 / 类型不符弃用」在 sidecar 侧也必须成立。键名、默认值、
//! 范围三者与 `settings.ts` 的漂移由 `tests/settings-schema-drift.test.ts` 拦住。

use crate::input::{HOLD_BUTTON_DEFAULT, HOLD_BUTTON_XBUTTON1, HOLD_BUTTON_XBUTTON2};
use gs_win::state::{ZoomParams, DEFAULT_ZOOM_PARAMS};
use serde_json::{Map, Value};

/// 快照键名（与 `settings.ts` 的 `SettingKey` 一一对应；漂移由测拦住）。
pub const KEY_DEFAULT_SCALE: &str = "zoom.defaultScale";
pub const KEY_MIN_SCALE: &str = "zoom.minScale";
pub const KEY_MAX_SCALE: &str = "zoom.maxScale";
pub const KEY_WHEEL_STEP: &str = "zoom.wheelStep";
pub const KEY_HOLD_BUTTON: &str = "zoom.holdButton";

/// 出厂值（= `SETTING_DEFAULTS`）。
const DEF_DEFAULT_SCALE: f32 = DEFAULT_ZOOM_PARAMS.idle_target;
const DEF_MIN_SCALE: f32 = DEFAULT_ZOOM_PARAMS.wheel_min;
const DEF_MAX_SCALE: f32 = DEFAULT_ZOOM_PARAMS.wheel_max;
const DEF_WHEEL_STEP: f32 = DEFAULT_ZOOM_PARAMS.wheel_step;

/// 允许范围（= `SETTING_RANGES`；越界钳到此区间，与 TS 侧同一口径）。
const RANGE_DEFAULT_SCALE: (f32, f32) = (1.25, 2.5);
const RANGE_MIN_SCALE: (f32, f32) = (1.05, 2.5);
const RANGE_MAX_SCALE: (f32, f32) = (1.05, 4.0);
const RANGE_WHEEL_STEP: (f32, f32) = (0.01, 0.5);

/// 缩放相关的快照读数（本批的全部消费面）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ZoomSnapshot {
    pub params: ZoomParams,
    /// 触发键按钮号（喂 `input::set_hold_button`）
    pub hold_button: u16,
}

/// 解读快照。`config` 不是 JSON 对象时返回出厂值（并记一条日志）——全量快照的语义是
/// 「以这份为准」，读不出来的字段一律回落到出厂值，绝不保留上一次的私有状态。
pub fn parse_zoom(config: &Value) -> ZoomSnapshot {
    let Value::Object(map) = config else {
        eprintln!(
            "[sidecar-config] config 不是对象（{}），缩放参数用出厂值",
            type_name(config)
        );
        return factory();
    };
    let mut params = ZoomParams {
        idle_target: number(
            map,
            KEY_DEFAULT_SCALE,
            DEF_DEFAULT_SCALE,
            RANGE_DEFAULT_SCALE,
        ),
        wheel_min: number(map, KEY_MIN_SCALE, DEF_MIN_SCALE, RANGE_MIN_SCALE),
        wheel_max: number(map, KEY_MAX_SCALE, DEF_MAX_SCALE, RANGE_MAX_SCALE),
        wheel_step: number(map, KEY_WHEEL_STEP, DEF_WHEEL_STEP, RANGE_WHEEL_STEP),
    };
    // 单独钳制后仍可能互相矛盾（min 允许到 2.5、max 允许到 1.05）。判据含等号
    // （OCR 批4 中危）：`min == max`（TS 侧两个键各自夹紧、无交叉校验，用户在设置页
    // 填 1.5/1.5 就能下发）会得到零宽区间，`is_valid` 只要求 `min <= max` 拦不住，
    // 此后每一格滚轮都被 `clamp(min,max)` 钉在同一个值——滚轮缩放静默失效且无告警。
    // 零宽区间＝「区间不可用」，整组回落出厂值并告警，让用户至少还有一条能用的边。
    if params.wheel_min >= params.wheel_max {
        eprintln!(
            "[sidecar-config] {}({}) 不小于 {}({})，滚轮区间无宽度，整组回落出厂值",
            KEY_MIN_SCALE, params.wheel_min, KEY_MAX_SCALE, params.wheel_max
        );
        params = DEFAULT_ZOOM_PARAMS;
    }
    // 各键单独钳制后，`defaultScale` 仍可能落到 [min,max] 之外（min=2.0、default=1.25）：
    // 按压目标倍率收进区间，否则按下放大后第一次上滚会直接跳档到 min。
    let tuned = params.idle_target.clamp(params.wheel_min, params.wheel_max);
    if tuned != params.idle_target {
        eprintln!(
            "[sidecar-config] {}({}) 不在 {}–{} 内，按压目标倍率收为 {tuned}",
            KEY_DEFAULT_SCALE, params.idle_target, params.wheel_min, params.wheel_max
        );
        params.idle_target = tuned;
    }
    if !params.is_valid() {
        eprintln!("[sidecar-config] 解析出的缩放参数非法，整组回落出厂值：{params:?}");
        params = DEFAULT_ZOOM_PARAMS;
    }
    ZoomSnapshot {
        params,
        hold_button: hold_button(map),
    }
}

fn factory() -> ZoomSnapshot {
    ZoomSnapshot {
        params: DEFAULT_ZOOM_PARAMS,
        hold_button: HOLD_BUTTON_DEFAULT,
    }
}

/// 数值键：缺失→出厂值；非数字/非有限→告警 + 出厂值；越界→告警 + 钳到范围。
fn number(map: &Map<String, Value>, key: &str, default: f32, range: (f32, f32)) -> f32 {
    let Some(raw) = map.get(key) else {
        return default;
    };
    let Some(v) = raw.as_f64().filter(|f| f.is_finite()) else {
        eprintln!(
            "[sidecar-config] {key} 不是有限数字（{}），用出厂值 {default}",
            type_name(raw)
        );
        return default;
    };
    let clamped = (v as f32).clamp(range.0, range.1);
    if clamped != v as f32 {
        eprintln!(
            "[sidecar-config] {key}={v} 越界，钳到 {clamped}（允许 {}–{}）",
            range.0, range.1
        );
    }
    clamped
}

/// `zoom.holdButton`：只认 `XBUTTON2` / `XBUTTON1`（值即 Win32 按钮号），其余告警回落。
fn hold_button(map: &Map<String, Value>) -> u16 {
    let Some(raw) = map.get(KEY_HOLD_BUTTON) else {
        return HOLD_BUTTON_DEFAULT;
    };
    match raw.as_str() {
        Some("XBUTTON2") => HOLD_BUTTON_XBUTTON2,
        Some("XBUTTON1") => HOLD_BUTTON_XBUTTON1,
        Some(other) => {
            eprintln!(
                "[sidecar-config] {KEY_HOLD_BUTTON}={other:?} 不是 {:?} 之一，用出厂值",
                ["XBUTTON2", "XBUTTON1"]
            );
            HOLD_BUTTON_DEFAULT
        }
        None => {
            eprintln!(
                "[sidecar-config] {KEY_HOLD_BUTTON} 不是字符串（{}），用出厂值",
                type_name(raw)
            );
            HOLD_BUTTON_DEFAULT
        }
    }
}

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::HOLD_BUTTON_XBUTTON2;

    fn cfg(pairs: &[(&str, Value)]) -> Value {
        let mut m = Map::new();
        for (k, v) in pairs {
            m.insert((*k).to_string(), v.clone());
        }
        Value::Object(m)
    }

    fn num(v: f64) -> Value {
        Value::from(v)
    }

    #[test]
    /// 缺键 / 非对象快照 → 出厂值（全量替换语义）
    fn missing_keys_and_non_object_fall_back_to_factory() {
        let got = parse_zoom(&Value::Object(Map::new()));
        assert_eq!(got.params, DEFAULT_ZOOM_PARAMS);
        assert_eq!(got.hold_button, HOLD_BUTTON_XBUTTON2);
        // 非对象同样回落（全量快照语义：读不出来就用出厂值，不保留私有状态）
        assert_eq!(
            parse_zoom(&Value::Array(vec![])).params,
            DEFAULT_ZOOM_PARAMS
        );
        assert_eq!(parse_zoom(&Value::Null).hold_button, HOLD_BUTTON_XBUTTON2);
    }

    #[test]
    /// 范围内的合法值原样生效
    fn valid_values_pass_through() {
        let got = parse_zoom(&cfg(&[
            (KEY_DEFAULT_SCALE, num(2.0)),
            (KEY_MIN_SCALE, num(1.1)),
            (KEY_MAX_SCALE, num(3.5)),
            (KEY_WHEEL_STEP, num(0.1)),
            (KEY_HOLD_BUTTON, Value::from("XBUTTON1")),
        ]));
        assert_eq!(
            got.params,
            ZoomParams {
                idle_target: 2.0,
                wheel_min: 1.1,
                wheel_max: 3.5,
                wheel_step: 0.1
            }
        );
        assert_eq!(got.hold_button, HOLD_BUTTON_XBUTTON1);
    }

    #[test]
    /// 越界钳到范围端点；类型不符回落出厂值
    fn out_of_range_clamps_and_wrong_type_falls_back() {
        let got = parse_zoom(&cfg(&[
            (KEY_DEFAULT_SCALE, num(9.0)),     // 上界 2.5
            (KEY_MIN_SCALE, num(0.2)),         // 下界 1.05
            (KEY_MAX_SCALE, Value::from("2")), // 字符串 → 出厂值
            (KEY_WHEEL_STEP, num(0.0)),        // 下界 0.01
        ]));
        assert_eq!(got.params.idle_target, 2.5);
        assert_eq!(got.params.wheel_min, 1.05);
        assert_eq!(got.params.wheel_max, DEF_MAX_SCALE);
        assert_eq!(got.params.wheel_step, 0.01);
    }

    #[test]
    /// min ≥ max（含相等）＝区间无宽度 ⇒ 整组回落出厂值，绝不留下零宽区间
    /// （零宽会让每一格滚轮被 clamp 钉在同一值，缩放静默失效）
    fn degenerate_bounds_fall_back_to_factory() {
        let inverted = parse_zoom(&cfg(&[
            (KEY_MIN_SCALE, num(2.5)),
            (KEY_MAX_SCALE, num(1.05)),
        ]));
        assert_eq!(inverted.params, DEFAULT_ZOOM_PARAMS, "min>max 应整组回落");
        let zero_width = parse_zoom(&cfg(&[
            (KEY_MIN_SCALE, num(1.5)),
            (KEY_MAX_SCALE, num(1.5)),
        ]));
        assert_eq!(
            zero_width.params, DEFAULT_ZOOM_PARAMS,
            "min==max 同样无宽度"
        );
        assert!(zero_width.params.is_valid());
    }

    #[test]
    /// `defaultScale` 落在 [min,max] 之外时收进区间：否则按下放大后第一次上滚会跳档
    fn default_scale_moves_into_bounds() {
        let high_floor = parse_zoom(&cfg(&[
            (KEY_DEFAULT_SCALE, num(1.25)),
            (KEY_MIN_SCALE, num(2.0)),
            (KEY_MAX_SCALE, num(3.0)),
        ]));
        assert_eq!(high_floor.params.idle_target, 2.0);
        let low_ceiling = parse_zoom(&cfg(&[
            (KEY_DEFAULT_SCALE, num(2.5)),
            (KEY_MIN_SCALE, num(1.25)),
            (KEY_MAX_SCALE, num(1.6)),
        ]));
        assert_eq!(low_ceiling.params.idle_target, 1.6);
    }

    #[test]
    /// 非 XBUTTON1/XBUTTON2 的触发键回落前进键
    fn unknown_hold_button_falls_back() {
        let got = parse_zoom(&cfg(&[(KEY_HOLD_BUTTON, Value::from("MOUSE5"))]));
        assert_eq!(got.hold_button, HOLD_BUTTON_XBUTTON2);
        let got2 = parse_zoom(&cfg(&[(KEY_HOLD_BUTTON, num(2.0))]));
        assert_eq!(got2.hold_button, HOLD_BUTTON_XBUTTON2);
    }
}
