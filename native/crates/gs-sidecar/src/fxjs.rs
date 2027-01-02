//! 用户特效脚本的沙箱环（批 5C C3-a，PRD FR-06:160「环与波纹支持用户 JS 代码自定义」）。
//!
//! **住在特效线程里**（由 `fxloop.rs` 持有）：QuickJS 的句柄带 `'js` 生命周期、不能跨线程
//! 传递，而特效线程本来就要每拍消费脚本产出——建在控制面线程再传过去只会多一层锁。
//! 主进程只经 `script.set` 投递源码文本（见 `server_fx.rs` 的臂）。
//!
//! 安全边界（owner 第九轮问答卡 2027-01-02 定案，四条全落在这里）：
//! - **无 Node / 无文件**：QuickJS 本体没有 I/O，`std`/`os` 模块在 quickjs-libc 里且从不加载；
//!   宿主也不注入任何函数，脚本能看到的只有 `frame` 的五个入参（`spikes/c3-jsbench/README.md` 实测）。
//! - **单次求值 ≤ [`EVAL_BUDGET_MS`]**：`Runtime::set_interrupt_handler` 读一个共享截止时刻，
//!   超时即中断本次求值。**rquickjs 0.15 没有 `Error::Interrupted` 变体**（中断只表现为
//!   一条 JS 内部异常），所以「是不是超时」由宿主按已耗时判定，不靠错误文本猜。
//! - **连 [`TIMEOUT_TRIP_COUNT`] 拍超时 → 停用**：置 `disabled`，此后不再求值，特效回内置样式。
//! - **正文与报错都不落日志**：`reason` 只经 `script.status` 送设置页（理由见
//!   `gs-protocol/src/script.rs` 模块头），本模块全程零 `eprintln!`。
//!
//! 本批只到「装载 / 校验 / 停用 / 状态回传」，**不接像素**：`tick` 的产出面已解析
//! （[`JsFrame`]）但绘制侧尚未消费，接线随 C3-b/C3-c。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use rquickjs::{Array, CatchResultExt, Context, Ctx, Function, Object, Runtime};

use gs_win::fxpaint::RingStyle;

use crate::fxstyle::{
    ALPHA_MAX, RING_AMPLITUDE_MAX, RING_INNER_RADIUS_MAX, RING_LOBES_MAX, RING_THICKNESS_MAX,
    RING_THICKNESS_MIN,
};

use gs_protocol::script::{
    clamp_reason, ScriptState, ScriptStatus, SCRIPT_REASON_MAX_CHARS, SCRIPT_SOURCE_MAX_BYTES,
};

/// 单次求值的预算（owner 第九轮定案）。特效层 16ms 一拍，8ms 已占半拍——
/// 这是「允许用户脚本跑多重」的上限，不是性能目标。release 档实测日常脚本 0.8–66.6µs
/// （`spikes/c3-jsbench/jsprobe-release.txt`），留了两个数量级余量。
pub const EVAL_BUDGET_MS: u64 = 8;
/// 装载（顶层求值）的预算：解析日常脚本实测 0.1–0.2ms，给 50ms 是放给「顶层写了一坨计算」
/// 的余量；超了按装载失败，不让启动阶段被拖住。
pub const LOAD_BUDGET_MS: u64 = 50;
/// 连续超时达到此数即停用（同批定案）。一次成功求值把计数清零。
pub const TIMEOUT_TRIP_COUNT: u32 = 3;
/// JS 栈上限：默认值对失控递归太宽，压到 1MiB 让它先炸栈（回一条报错）而不是拖垮线程。
const MAX_STACK_BYTES: usize = 1024 * 1024;
/// 堆上限：日常样式脚本用量在几十 KB 量级，8MiB 已很宽；超了是脚本自己的问题（回报错）。
const MEMORY_LIMIT_BYTES: usize = 8 * 1024 * 1024;
/// 一帧最多交回多少个顶点（每个顶点是 x,y 一对）。
pub const MAX_POINTS: usize = 128;

/// 一次求值交回的参数面（C3-b 接 fxstyle 管线，C3-c 接顶点通道）。
///
/// 标量全 `Option`：脚本可以只返回它想改的字段，缺的走内置值。数值非法（非有限、负数、
/// 越界）当场丢成 `None`——与 `fxstyle.rs` 的夹取哲学一致：宁可少改一个字段，
/// 也绝不让 NaN 进绘制路径。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct JsFrame {
    pub inner_radius: Option<f64>,
    pub thickness: Option<f64>,
    pub amplitude: Option<f64>,
    pub frequency: Option<f64>,
    pub lobes: Option<f64>,
    pub alpha: Option<f64>,
    /// 仅接受 `#RRGGBB` / `#RRGGBBAA`（透明度在**尾部**，同 CSS 8 位写法；与
    /// `gs_win::fxpaint::parse_hex_color` 一致，但不收 `#RGB` 三位简写，见 [`is_hex_color`]）。
    pub color: Option<String>,
    /// x,y 交替的扁平数组（逻辑像素，相对特效中心），长度恒为偶数、≤ [`MAX_POINTS`] * 2。
    pub points: Vec<f32>,
}

/// 装载与逐拍求值的结果。
/// `JsFrame` 含 f64，故本枚举只能 `PartialEq`（不能 `Eq`）——断言一律用 `assert_eq!`。
#[derive(Debug, Clone, PartialEq)]
pub enum JsEvent {
    /// 装载并试调成功。
    Loaded,
    /// 本拍求值成功。
    Applied(JsFrame),
    /// 本拍超 [`EVAL_BUDGET_MS`] 被中断，但尚未达到连击阈值。
    TimedOut,
    /// 装载失败（[`ScriptState::Rejected`]）或运行期异常 / 连续超时（[`ScriptState::Disabled`]）。
    /// 文本已由 sidecar 侧按 [`SCRIPT_REASON_MAX_CHARS`](gs_protocol::script::SCRIPT_REASON_MAX_CHARS)
    /// 截断，**只送设置页，不得落日志**。
    Failed(ScriptState, String),
}

/// 沙箱实例：一个 `Runtime` + 一个 `Context`，只在特效线程上使用。
pub struct FxJs {
    ctx: Context,
    /// 中断门：`0` = 不限；否则为「自 [`Self::base`] 起经过的微秒」阈值。
    deadline_us: Arc<AtomicU64>,
    /// 中断门是否真的触发过——判「超时」的准据：脚本自己抛异常与被打断的错误文本同为
    /// `interrupted` 一类，只看文本会误判；门响只发生在越过 [`Self::deadline_us`] 之后。
    interrupted: Arc<AtomicBool>,
    base: Instant,
    /// 当前脚本对应的 `script.set.gen`，原样回传（对齐「这次报错来自那次保存」）。
    gen: u64,
    timeouts: u32,
    disabled: bool,
    loaded: bool,
}

impl FxJs {
    /// 建沙箱：限额与中断门在构造期装好，此后每次求值只改门里的截止时刻。
    ///
    /// **不 panic**：这里在特效线程上被调用，而 `spawn()` 把循环包在 `catch_unwind` 里——
    /// panic 会被吞掉、线程静默退出（`running=false`），设置页永远等不到 `script.status`，
    /// 特效层也不再跟随，且一条诊断都不留（OCR 批 5C C3 中危）。建不出来是**可恢复**失败：
    /// 交回调用方映射成 `Rejected`，让用户看到原因。
    pub fn new() -> Result<Self, String> {
        let rt = Runtime::new().map_err(|e| format!("QuickJS Runtime 建立失败：{e}"))?;
        rt.set_memory_limit(MEMORY_LIMIT_BYTES);
        rt.set_max_stack_size(MAX_STACK_BYTES);
        let base = Instant::now();
        let deadline_us = Arc::new(AtomicU64::new(0));
        let gate = Arc::clone(&deadline_us);
        let fired = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&fired);
        // 签名是 `FnMut() -> bool`（`rquickjs-core/src/runtime.rs:51`），闭包拿不到 `&Runtime`。
        rt.set_interrupt_handler(Some(Box::new(move || {
            let limit = gate.load(Ordering::Relaxed);
            if limit != 0 && base.elapsed().as_micros() as u64 > limit {
                flag.store(true, Ordering::Relaxed);
                true
            } else {
                false
            }
        })));
        let ctx = Context::full(&rt).map_err(|e| format!("QuickJS Context 建立失败：{e}"))?;
        // `Context` 内部持有 `Runtime` 的引用计数所有者（`context/base.rs:9`），
        // 故局部 `rt` 析构后仍可安全使用。
        Ok(Self {
            ctx,
            deadline_us,
            interrupted: fired,
            base,
            // 装载前用 `u64::MAX` 当「还没装载」的占位：它**不是**「协议里的 gen 永不为 0」这种
            // 假设（`ScriptSet.gen` 是任意 `u64`，见 `script.rs:29`），只是占位的 0 会和合法的
            // `gen:0` 撞车，让 `tick` 里「事件代际 == 当前代际」的过滤把刚装载那次的超时吃掉
            // （`mark_timeout` 因此永不累加，停用要 6 拍而不是 3 拍，OCR 批 5C C3 收口轮）。
            // `load()` 会把它换成真代际，占位值在此后不再参与比较。
            gen: u64::MAX,
            timeouts: 0,
            disabled: false,
            loaded: false,
        })
    }

    /// 是否有一份可求值的脚本（装载成功且未停用）。`fxloop` 每圈用它决定要不要 `tick`。
    pub(crate) fn active(&self) -> bool {
        self.loaded && !self.disabled
    }

    pub fn gen(&self) -> u64 {
        self.gen
    }

    /// 连击超时计数（测试与诊断用）。
    pub fn timeouts(&self) -> u32 {
        self.timeouts
    }

    /// 装载并校验脚本。成功后 [`Self::active`] 为真；失败一律 [`ScriptState::Rejected`]
    /// 且不留半成品（`active` 仍为假 → 特效继续走内置样式）。
    ///
    /// 校验三件事：顶层可求值、存在全局 `frame`、**用全零入参试调一次**且返回对象。
    /// 试调是刻意的：语法正确但一调就抛的脚本应在装载时就被拒，而不是等讲解者开讲之后
    /// 才在特效线程里连炸三拍（那时已经晚了，PRD:160 的「出错回退」只能兜住画面）。
    pub fn load(&mut self, gen: u64, source: &str) -> JsEvent {
        self.gen = gen;
        self.loaded = false;
        self.disabled = false;
        self.timeouts = 0;
        if source.len() > SCRIPT_SOURCE_MAX_BYTES {
            return JsEvent::Failed(
                ScriptState::Rejected,
                format!(
                    "脚本 {} 字节，超过上限 {} 字节，未装载",
                    source.len(),
                    SCRIPT_SOURCE_MAX_BYTES
                ),
            );
        }
        let t0 = Instant::now();
        self.set_deadline(LOAD_BUDGET_MS);
        let outcome = self.eval_load(source);
        self.clear_deadline();
        // 中断门响 = 顶层求值或试调被打断；墙钟越过预算是兜底（同 `tick` 的口径）。
        // 装载阶段的中断**不当超时计数**：一调就死的脚本应当场拒掉，不进运行期。
        if self.interrupted.load(Ordering::Relaxed) || t0.elapsed().as_millis() as u64 > LOAD_BUDGET_MS {
            return JsEvent::Failed(
                ScriptState::Rejected,
                format!("脚本装载超过 {LOAD_BUDGET_MS}ms，未装载"),
            );
        }
        match outcome {
            Ok(()) => {
                self.loaded = true;
                JsEvent::Loaded
            }
            Err(msg) => JsEvent::Failed(ScriptState::Rejected, clamp_reason(&msg)),
        }
    }

    /// 求值一拍。入参口径同 `spikes/c3-jsbench/jsprobe.rs:15-19` 的宿主约定：
    /// `t` = 相对毫秒，`dx/dy` = 本拍位移（逻辑像素），`speed` = 速度标量，
    /// `click` = 最近点击强度 0..1。未装载 / 已停用直接回空产出（特效走内置）。
    pub fn tick(&mut self, t: f64, dx: f32, dy: f32, speed: f32, click: f32) -> JsEvent {
        if !self.active() {
            return JsEvent::Applied(JsFrame::default());
        }
        self.set_deadline(EVAL_BUDGET_MS);
        let t0 = Instant::now();
        let out = self.ctx.with(|ctx| {
            let Ok(func) = ctx.globals().get::<&str, Function>("frame") else {
                return Err("全局缺少 frame 函数（脚本被停用）".to_string());
            };
            let obj = match call_frame(&ctx, &func, t, dx, dy, speed, click) {
                Ok(o) => o,
                Err(msg) => return Err(msg),
            };
            Ok(marshal(&obj))
        });
        self.clear_deadline();
        let elapsed_ms = t0.elapsed().as_millis() as u64;
        match out {
            Ok(frame) => {
                self.timeouts = 0;
                JsEvent::Applied(frame)
            }
            // 判据是**已耗时**而非错误文本：中断与脚本自己抛错都是 Exception。
            Err(_msg) if self.interrupted.load(Ordering::Relaxed) || elapsed_ms >= EVAL_BUDGET_MS => {
                self.timeouts += 1;
                if self.timeouts >= TIMEOUT_TRIP_COUNT {
                    self.disabled = true;
                    JsEvent::Failed(
                        ScriptState::Disabled,
                        format!(
                            "连续 {} 拍单次求值超过 {}ms，脚本已停用（回到内置样式）",
                            TIMEOUT_TRIP_COUNT, EVAL_BUDGET_MS
                        ),
                    )
                } else {
                    JsEvent::TimedOut
                }
            }
            Err(msg) => {
                self.disabled = true;
                JsEvent::Failed(
                    ScriptState::Disabled,
                    format!("运行期异常，脚本已停用：{}", clamp_reason(&msg)),
                )
            }
        }
    }

    /// 组一条状态消息（`fxloop` 只在状态沿发，避免每拍刷控制队列）。
    pub fn status(&self, state: ScriptState, reason: Option<String>) -> ScriptStatus {
        ScriptStatus {
            state,
            gen: self.gen,
            reason,
        }
    }

    fn set_deadline(&self, ms: u64) {
        self.interrupted.store(false, Ordering::Relaxed);
        let now_us = self.base.elapsed().as_micros() as u64;
        // 阈值是**绝对时刻**（相对 `base`）：存相对值会让第二次求值拿进程已运行时长当预算。
        self.deadline_us
            .store(now_us.saturating_add(ms.saturating_mul(1000)), Ordering::Relaxed);
    }

    fn clear_deadline(&self) {
        self.deadline_us.store(0, Ordering::Relaxed);
    }

    fn eval_load(&self, source: &str) -> Result<(), String> {
        self.ctx.with(|ctx| {
            // 顶层求值
            if let Err(e) = ctx.eval::<(), _>(source).catch(&ctx) {
                return Err(text2(&e));
            }
            let Ok(func) = ctx.globals().get::<&str, Function>("frame") else {
                return Err("全局应定义 function frame(t, dx, dy, speed, click)".to_string());
            };
            call_frame(&ctx, &func, 0.0, 0.0, 0.0, 0.0, 0.0).map(|_| ())
        })
    }
}

// 脚本的跨线程信箱（`FxShared::set_script` / `FxCtl::receive_script` / `script.status` 上行）
// 拆在 `fxjsslots.rs`：本文件只管 QuickJS 引擎与装载状态机（AGENTS.md 500 行上限）。
//
// 不设 `Default`：`new()` 会失败（返回 `Result`），`default()` 里藏 `expect` 就是把 panic
// 请回特效线程（见 [`FxJs::new`] 的注释）。

/// 引擎都建不出来时的状态（`fxloop` 用它回设置页——此时没有实例可 `engine.status(...)`）。
/// 口径同 [`FxJs::status`]：`Rejected`、带得上那次保存的 gen、原因按字符夹取。
pub fn rejected_status(gen: u64, reason: String) -> ScriptStatus {
    ScriptStatus {
        state: ScriptState::Rejected,
        gen,
        reason: Some(clamp_reason(&reason)),
    }
}

/// 把一帧脚本产出并到内置样式上（**只覆盖脚本明确给出的字段**，其余保留 `fx.style.params` 的值）。
///
/// `frequency` 在这里没有对应字段：`RingStyle` 里没有频率，波动频率是绘制侧的固定参数
/// （`fxpaint::breath_offset_logical`），要让用户改得先给 `fxpaint` 加一位，属 C3-d 的事。
/// `points`（自定义轮廓顶点）同样不在此消费——顶点要走区域/自绘路径，本批只解析不接线。
pub fn apply_frame(base: RingStyle, f: &JsFrame) -> RingStyle {
    let mut out = base;
    if let Some(v) = f.inner_radius {
        out.inner_radius_logical = v as f32;
    }
    if let Some(v) = f.thickness {
        out.thickness_logical = v as f32;
    }
    if let Some(v) = f.amplitude {
        out.amplitude = v as f32;
    }
    if let Some(v) = f.lobes {
        out.lobes = v as f32;
    }
    if let Some(hex) = &f.color {
        if let Some(rgba) = parse_hex_color(hex) {
            // `alpha` 与颜色里的 AA 二选一：给了 `alpha` 就以它为准（脚本作者显式写的）。
            out.color = match f.alpha {
                Some(a) => [rgba[0], rgba[1], rgba[2], (a.clamp(0.0, 1.0) * 255.0) as u8],
                None => rgba,
            };
            return out;
        }
    }
    if let Some(a) = f.alpha {
        out.color[3] = (a.clamp(0.0, 1.0) * 255.0) as u8;
    }
    out
}

/// `#RRGGBB` / `#RRGGBBAA` → RGBA：透明度在尾部（同 `gs_win::fxpaint::parse_hex_color`，
/// 即 CSS 的 8 位写法）。**不是** `#AARRGGBB`——那样 `#FF800080` 会被读成「橙色半透明」和
/// 「蓝色不透明」两种完全不同的颜色，脚本作者的直觉与 CSS 一致，故按尾部位序（OCR 批 5C C3 收口轮）。
/// 差异：本函数不收 `#RGB` 三位简写，`marshal` 已用 [`is_hex_color`] 把非全长串挡掉。
fn parse_hex_color(s: &str) -> Option<[u8; 4]> {
    let b = s.as_bytes();
    // 自重入校验：下面的切片按**字节**下标走，非 ASCII 但长度凑巧 7/9 的串（如 `"#aébcd"`）
    // 会切在非字符边界上直接 panic。`marshal` 虽然已经用 [`is_hex_color`] 挡过，但
    // `apply_frame` 是 `pub`、`JsFrame.color` 是裸 `Option<String>`，别的调用方（含单测）
    // 能绕过那道门把特效线程炸掉（OCR 批 5C C3 低危）。
    if !is_hex_color(s) {
        return None;
    }
    let hex = |i: usize, j: usize| u8::from_str_radix(&s[i..j], 16).ok();
    match b.len() {
        7 => Some([hex(1, 3)?, hex(3, 5)?, hex(5, 7)?, 255]),
        9 => Some([hex(1, 3)?, hex(3, 5)?, hex(5, 7)?, hex(7, 9)?]),
        _ => None,
    }
}
/// 调 `frame` 并要求返回对象：非对象按脚本错误处理（绘制侧无法从数字取字段）。
fn call_frame<'js>(
    ctx: &Ctx<'js>,
    func: &Function<'js>,
    t: f64,
    dx: f32,
    dy: f32,
    speed: f32,
    click: f32,
) -> Result<Object<'js>, String> {
    let args = (t, dx as f64, dy as f64, speed as f64, click as f64);
    match func.call::<_, Object>(args).catch(ctx) {
        Ok(o) => Ok(o),
        Err(e) => Err(text2(&e)),
    }
}

/// `CaughtError` 的面向用户摘要：取 Display（`"Error: 消息"`，`result.rs:533`），
/// 丢掉堆栈——栈里可能带脚本行内容，且对讲解者没有价值。
fn text2(e: &rquickjs::CaughtError<'_>) -> String {
    let s = e.to_string();
    match s.split_once('\n') {
        Some((head, _)) => head.to_string(),
        None => s,
    }
}

/// 把返回对象里的已知字段读出并夹取。
fn marshal<'js>(obj: &Object<'js>) -> JsFrame {
    let mut f = JsFrame::default();
    // 范围与 `fx.style.params` 那条通道**同一套常量**（`fxstyle.rs:57-67`）：越界的产出丢成
    // `None`（= 该字段走内置值），而不是夹到端点——脚本给出 400 的内径多半是笔误，
    // 悄悄画成 160 反而让人摸不着头脑，而设置页看到的是「这条产出没被采纳」。
    f.inner_radius = finite(obj, "innerRadiusLogicalPx").filter(|x| (0.0..=RING_INNER_RADIUS_MAX).contains(x));
    f.thickness = finite(obj, "thicknessLogical").filter(|x| (RING_THICKNESS_MIN..=RING_THICKNESS_MAX).contains(x));
    f.amplitude = finite(obj, "amplitude").filter(|x| (0.0..=RING_AMPLITUDE_MAX).contains(x));
    f.frequency = finite(obj, "frequency").filter(|x| (0.0..=RING_LOBES_MAX).contains(x));
    f.lobes = finite(obj, "lobes").filter(|x| (0.0..=RING_LOBES_MAX).contains(x));
    f.alpha = finite(obj, "alpha").filter(|x| (0.0..=ALPHA_MAX).contains(x));
    f.color = obj
        .get::<_, Option<String>>("color")
        .ok()
        .flatten()
        .filter(|s| is_hex_color(s));
    if let Ok(arr) = obj.get::<_, Array>("points") {
        let n = arr.len().min(MAX_POINTS * 2) / 2 * 2;
        let mut pts = Vec::with_capacity(n);
        for i in 0..n / 2 {
            let x = arr.get::<f64>(i * 2).ok().and_then(norm);
            let y = arr.get::<f64>(i * 2 + 1).ok().and_then(norm);
            match (x, y) {
                (Some(x), Some(y)) => {
                    pts.push(x);
                    pts.push(y);
                }
                // 出现非数就停在成对边界：半途截断比拼出错位多边形安全。
                _ => break,
            }
        }
        f.points = pts;
    }
    f
}

/// 非有限数（NaN/±Inf）丢成 `None`；字符串字段转换失败同样 `None`。
fn finite<'js>(obj: &Object<'js>, key: &str) -> Option<f64> {
    obj.get::<_, Option<f64>>(key)
        .ok()
        .flatten()
        .filter(|v| v.is_finite())
}

fn norm(v: f64) -> Option<f32> {
    if v.is_finite() {
        Some(v as f32)
    } else {
        None
    }
}

/// 只接受 `#RRGGBB` / `#RRGGBBAA`（透明度在尾部，同 CSS 8 位写法）：与
/// `gs_win::fxpaint::parse_hex_color` 的取色口径一致，只是不收 `#RGB` 三位简写——
/// 脚本作者的直觉是 CSS，但「少一位」这种宽容会让拼错的串静默变成另一种颜色，
/// 故一律要求全长。长度按字节数判，非 ASCII 串在这里就被挡掉。
/// 不给脚本注入任意颜色字符串（也免得把 CSS 关键字当十六进制解析）。
fn is_hex_color(s: &str) -> bool {
    let b = s.as_bytes();
    (b.len() == 7 || b.len() == 9) && b[0] == b'#' && b[1..].iter().all(u8::is_ascii_hexdigit)
}

#[cfg(test)]
#[path = "fxjs_tests.rs"]
mod tests;
