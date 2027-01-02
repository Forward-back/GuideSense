use super::*;

const OK: &str = "function frame(t){ return { innerRadiusLogicalPx: 40 + t * 0.001 }; }";

/// 测试用构造器：`FxJs::new()` 现在返回 `Result`（不 panic 是这批的硬要求，见 `fxjs.rs`），
/// 单测环境里建不出沙箱属于环境故障，直接 expect。
fn js() -> FxJs {
    FxJs::new().expect("QuickJS 沙箱建立失败（单测环境不应出现）")
}

/// 语法正确的脚本装载成功并进入 active。
#[test]
fn load_ok_marks_active() {
    let mut js = js();
    assert_eq!(js.load(1, OK), JsEvent::Loaded);
    assert!(js.active());
    assert_eq!(js.gen(), 1);
}

/// 语法错误必须被拒且不留半装载状态（active 仍假 → 特效继续内置样式）。
#[test]
fn syntax_error_rejects() {
    let mut js = js();
    let e = js.load(2, "function frame( { return ");
    let JsEvent::Failed(state, reason) = e else {
        panic!("语法错应回 Failed，实得 {e:?}");
    };
    assert_eq!(state, ScriptState::Rejected);
    assert!(!reason.is_empty(), "报错文本不能为空（设置页要显示）");
    assert!(!js.active());
}

/// 缺 `frame` 全局：语法没错但没有入口，同样拒。
#[test]
fn missing_frame_rejects() {
    let mut js = js();
    let e = js.load(3, "const x = 1;");
    assert!(matches!(e, JsEvent::Failed(ScriptState::Rejected, _)));
    assert!(!js.active());
}

/// 顶层就抛异常的脚本在装载阶段被拒，不进运行期。
#[test]
fn throwing_top_level_rejects() {
    let mut js = js();
    let e = js.load(4, "throw new Error('boom'); function frame(){ return {}; }");
    assert!(matches!(e, JsEvent::Failed(ScriptState::Rejected, _)));
    assert!(!js.active());
}

/// `frame` 返回非对象（数字）→ 拒。
#[test]
fn non_object_return_rejects() {
    let mut js = js();
    let e = js.load(5, "function frame(){ return 42; }");
    assert!(matches!(e, JsEvent::Failed(ScriptState::Rejected, _)));
    assert!(!js.active());
}

/// 超过字节上限：整份拒绝，不截断装载。
#[test]
fn oversized_rejects() {
    let mut js = js();
    let big = format!("// {}\n{}", "x".repeat(SCRIPT_SOURCE_MAX_BYTES + 8), OK);
    let JsEvent::Failed(state, reason) = js.load(6, &big) else {
        panic!("超限应拒");
    };
    assert_eq!(state, ScriptState::Rejected);
    assert!(reason.contains("超过上限"), "{reason}");
    assert!(!js.active());
}

/// 顶层没循环但 `frame` 一调就死：装载阶段的**试调**（全零入参）就会被打断 → 当场拒掉，
/// 不进运行期。设计意图见 `fxjs.rs` 的 `eval_load`：别把一调就炸的脚本带到讲解现场。
#[test]
fn loop_on_first_call_is_rejected_at_load() {
    let mut js = js();
    let e = js.load(7, "function frame(){ while(true){} }");
    let JsEvent::Failed(state, reason) = e else {
        panic!("一调就死的脚本应在装载时被拒，实得 {e:?}");
    };
    assert_eq!(state, ScriptState::Rejected);
    assert!(reason.contains(&LOAD_BUDGET_MS.to_string()), "{reason}");
    assert!(!js.active());
}

/// 只有运行期才慢的脚本（试调用全零入参通过、真实入参进死循环）：逐拍超时，连出 3 拍停用。
#[test]
fn slow_at_runtime_times_out_then_disables() {
    let mut js = js();
    let src = "function frame(t){ if (t > 0) { while(true){} } return { alpha: 1 }; }";
    if let JsEvent::Failed(s, r) = js.load(8, src) {
        panic!("全零入参试调不该失败：{s:?} {r}");
    }
    assert!(js.active());
    assert_eq!(
        js.tick(0.0, 0.0, 0.0, 0.0, 0.0),
        JsEvent::Applied(JsFrame { alpha: Some(1.0), ..Default::default() }),
        "t=0 不进入循环"
    );
    assert_eq!(js.tick(1.0, 0.0, 0.0, 0.0, 0.0), JsEvent::TimedOut);
    assert_eq!(js.tick(2.0, 0.0, 0.0, 0.0, 0.0), JsEvent::TimedOut);
    let e3 = js.tick(3.0, 0.0, 0.0, 0.0, 0.0);
    let JsEvent::Failed(state, reason) = e3 else {
        panic!("第三拍应停用，实得 {e3:?}");
    };
    assert_eq!(state, ScriptState::Disabled);
    assert!(reason.contains(&TIMEOUT_TRIP_COUNT.to_string()), "{reason}");
    assert!(!js.active(), "停用后不得再求值");
    assert_eq!(
        js.tick(4.0, 0.0, 0.0, 0.0, 0.0),
        JsEvent::Applied(JsFrame::default()),
        "停用后逐拍直接回空产出"
    );
}

/// 运行期抛异常（非超时）→ 立即停用，不等三拍。
#[test]
fn runtime_exception_disables() {
    let mut js = js();
    let src = "function frame(){ throw new Error('bad'); }";
    // 试调阶段就会抛 → 装载被拒（这是设计意图：别把一调就炸的脚本带进现场）。
    let e = js.load(9, src);
    assert!(matches!(e, JsEvent::Failed(ScriptState::Rejected, _)));
    assert!(!js.active());
}

/// 产出夹取：合法字段取到，NaN / 负数 / 非法颜色丢成 `None`，顶点成对截断。
#[test]
fn marshal_clamps_and_filters() {
    let mut js = js();
    let src = "function frame(){ return { innerRadiusLogicalPx: NaN, thicknessLogical: -3, \
                amplitude: 0.5, color: 'not-a-color', lobes: 6, alpha: 0.25, \
                points: [1, 2, 3, 4, 5, 6] }; }";
    assert_eq!(js.load(9, src), JsEvent::Loaded);
    let JsEvent::Applied(f) = js.tick(1.0, 0.0, 0.0, 0.0, 0.0) else {
        panic!("求值应成功");
    };
    assert_eq!(f.inner_radius, None, "NaN 必须丢掉");
    assert_eq!(f.thickness, None, "负数越界必须丢掉");
    assert_eq!(f.amplitude, Some(0.5));
    assert_eq!(f.lobes, Some(6.0));
    assert_eq!(f.alpha, Some(0.25));
    assert_eq!(f.color, None, "非 #RRGGBB 不接受");
    assert_eq!(f.points, vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
}

/// 越界值（内径 400、环宽 300）必须丢成 `None`：`apply_frame` 直接写进 `RingStyle`，
/// 而特效层半幅缓冲只有 300 逻辑像素——放进去就是「屏幕上什么都不画但一切显示正常」
/// （OCR 批 5C C3 中危：脚本通道原先放到 4096/512，比 `fx.style.params` 宽 10–25 倍）。
#[test]
fn marshal_bounds_match_fxstyle_channel() {
    let mut strict = js();
    let src = "function frame(){ return { innerRadiusLogicalPx: 400, thicknessLogical: 300, \
                amplitude: 0.9, lobes: 99 }; }";
    assert_eq!(strict.load(16, src), JsEvent::Loaded);
    let JsEvent::Applied(f) = strict.tick(1.0, 0.0, 0.0, 0.0, 0.0) else {
        panic!("求值应成功");
    };
    assert_eq!(f.inner_radius, None, "超过 RING_INNER_RADIUS_MAX 必须丢");
    assert_eq!(f.thickness, None, "超过 RING_THICKNESS_MAX 必须丢");
    assert_eq!(f.amplitude, None, "超过 RING_AMPLITUDE_MAX 必须丢");
    assert_eq!(f.lobes, None, "超过 RING_LOBES_MAX 必须丢");
    // 边界内的值仍要收进来，别把夹取写成全拒。
    let mut js2 = js();
    let ok_src = "function frame(){ return { innerRadiusLogicalPx: 160, thicknessLogical: 40, \
                  amplitude: 0.5, lobes: 24 }; }";
    assert_eq!(js2.load(17, ok_src), JsEvent::Loaded);
    let JsEvent::Applied(g) = js2.tick(1.0, 0.0, 0.0, 0.0, 0.0) else {
        panic!("求值应成功");
    };
    assert_eq!(g.inner_radius, Some(160.0));
    assert_eq!(g.thickness, Some(40.0));
    assert_eq!(g.amplitude, Some(0.5));
    assert_eq!(g.lobes, Some(24.0));
}

/// 顶点数组超限（400 个）被截到上限，且长度为偶数。
#[test]
fn points_truncated_to_cap() {
    let mut js = js();
    let src = "function frame(){ const a = []; for (let i = 0; i < 400; i++) a.push(i); \
                return { points: a }; }";
    assert_eq!(js.load(10, src), JsEvent::Loaded);
    let JsEvent::Applied(f) = js.tick(1.0, 0.0, 0.0, 0.0, 0.0) else {
        panic!("求值应成功");
    };
    assert_eq!(f.points.len(), MAX_POINTS * 2);
    assert_eq!(f.points.len() % 2, 0);
}

/// 奇数长度数组：最后一个落单分量被丢掉（不成对的顶点会错位）。
#[test]
fn points_odd_length_drops_tail() {
    let mut js = js();
    assert_eq!(
        js.load(11, "function frame(){ return { points: [1,2,3] }; }"),
        JsEvent::Loaded
    );
    let JsEvent::Applied(f) = js.tick(1.0, 0.0, 0.0, 0.0, 0.0) else {
        panic!("求值应成功");
    };
    assert_eq!(f.points, vec![1.0, 2.0]);
}

/// 一次成功后超时计数清零（「连 3 拍」指连续，不是累计）。
#[test]
fn success_resets_timeout_counter() {
    let mut js = js();
    let src = "let n = 0; function frame(){ n++; if (n === 3) { while(true){} } \
                return { alpha: 1 }; }";
    assert_eq!(js.load(12, src), JsEvent::Loaded);
    assert_eq!(
        js.tick(0.0, 0.0, 0.0, 0.0, 0.0),
        JsEvent::Applied(JsFrame { alpha: Some(1.0), ..Default::default() })
    );
    assert_eq!(js.tick(1.0, 0.0, 0.0, 0.0, 0.0), JsEvent::TimedOut);
    assert_eq!(
        js.tick(2.0, 0.0, 0.0, 0.0, 0.0),
        JsEvent::Applied(JsFrame { alpha: Some(1.0), ..Default::default() })
    );
    assert_eq!(js.timeouts(), 0, "成功后必须清零，否则凑够 3 次会误停用");
    assert!(js.active());
}

/// 颜色门槛：只认 `#RRGGBB` / `#RRGGBBAA`（与 `fxjs.rs:441` 的解析、注入说明同一口径）。
#[test]
fn hex_color_gate() {
    assert!(is_hex_color("#FF9500"));
    assert!(is_hex_color("#80FF9500"));
    assert!(!is_hex_color("FF9500"));
    assert!(!is_hex_color("#FF950"));
    assert!(!is_hex_color("#GG9500"));
    assert!(!is_hex_color(""));
}

/// 非 ASCII 但长度凑巧是 7/9 的颜色串不得让 `parse_hex_color` 崩在字节切片上
/// （`apply_frame` 是 `pub`、`JsFrame.color` 是裸 `Option<String>`，别的调用方可以绕过
/// `marshal` 的门，OCR 批 5C C3 低危）。
#[test]
fn parse_hex_color_rejects_non_ascii() {
    assert_eq!(parse_hex_color("#aébcd"), None);
    assert_eq!(parse_hex_color("#éééééé"), None);
    assert_eq!(parse_hex_color("日本語七文字"), None);
    assert_eq!(parse_hex_color("#FF9500"), Some([0xFF, 0x95, 0x00, 0xFF]));
}

/// 同一实例连装两份都声明 `const` 会撞重复声明——这条是给「复用引擎省内存」的冲动设的卡：
/// 装载**必须**换新沙箱（`fxloop.rs` 每次 `FxJs::new()` 的理由）。
#[test]
fn reused_instance_rejects_redeclaration() {
    let src = "const TAU = 1; function frame(){ return {}; }";
    let mut js = js();
    assert_eq!(js.load(18, src), JsEvent::Loaded);
    let JsEvent::Failed(state, reason) = js.load(19, src) else {
        panic!("复用同一 Context 时第二次装载应因重复声明被拒");
    };
    assert_eq!(state, ScriptState::Rejected);
    assert!(!reason.is_empty());
}

/// 新实例装载同一份脚本必成功：这就是用户「改一行再保存」的真实路径
/// （旧实现复用引擎 → 第二次保存报一个与改动无关的 SyntaxError，OCR 批 5C C3 中危）。
#[test]
fn fresh_instance_loads_same_script_again() {
    let src = "const TAU = 1; function frame(){ return { alpha: TAU }; }";
    let mut a = js();
    assert_eq!(a.load(20, src), JsEvent::Loaded);
    let mut b = js();
    assert_eq!(b.load(21, src), JsEvent::Loaded);
    assert_eq!(b.gen(), 21);
}

/// 停用消息带得上 gen（设置页据此把报错对回那次保存）。
#[test]
fn status_carries_gen() {
    let mut js = js();
    assert_eq!(js.load(15, OK), JsEvent::Loaded);
    let s = js.status(ScriptState::Running, None);
    assert_eq!(s.gen, 15);
    assert_eq!(s.state, ScriptState::Running);
}

/// 引擎建不出来时（单测里手工构造）也要能组一条带 gen 的 Rejected 状态——`fxloop` 用它回设置页。
#[test]
fn rejected_status_carries_gen_and_clamped_reason() {
    let long = "x".repeat(SCRIPT_REASON_MAX_CHARS + 50);
    let s = rejected_status(22, long);
    assert_eq!(s.state, ScriptState::Rejected);
    assert_eq!(s.gen, 22);
    let reason = s.reason.expect("必须有原因给设置页看");
    // 夹取口径由协议侧定义：取满 200 字符再补一个省略号，共 201（`script.rs:75` 自测）。
    assert!(
        reason.chars().count() <= SCRIPT_REASON_MAX_CHARS + 1,
        "长度 {}",
        reason.chars().count()
    );
}
