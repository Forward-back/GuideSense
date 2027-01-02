//! 批 5C C3 预算探针：QuickJS 在**本仓库热路径节拍**下到底多贵。
//!
//! 用途（AGENTS.md「性能先估后写」——C3 立项时唯一能拿到 JS 侧真实成本的手段）：
//! 用三种由轻到重的用户脚本形态，量「一次求值 + 一次取回标量参数」的 µs，
//! 对照特效线程 `fxctl.rs:35` 的 `TICK = 16ms` 与第八轮问答卡定的「单次求值 ≤8ms」。
//!
//! **必须 release 档跑**，debug 档慢约 50 倍（见 `docs/04-进度记录.md` 2027-01-02 性能条目）：
//! `cargo run --release --manifest-path native/Cargo.toml -p gs-sidecar --example jsprobe`
//!
//! 探针不装钩子、不建窗、不碰管道：它只回答「解释执行本身占多少拍预算」。
//! 脚本原文是本文件里的字面量，不涉及用户内容，可安全落日志。

use std::time::Instant;

/// 宿主交给脚本的定长输入（第八轮第 3 问口径：时间、光标位移、波纹事件）。
const INPUT_PRELUDE: &str = "\
// 宿主注入的定长输入：t=相对毫秒，dx/dy=光标本拍位移（逻辑像素），
// speed=光标速度标量，click=最近一次点击的归一化强度 0..1，button=键号。
";

/// 轻：纯算术 + 一次条件取色——「调半径与颜色」这一类日常写法。
const SCRIPT_LIGHT: &str = "\
function frame(t, dx, dy, speed, click) {
  return {
    innerRadiusLogicalPx: 40 + 6 * Math.sin(t * 0.002),
    amplitude: 0.02 + 0.01 * Math.cos(t * 0.001),
    color: click > 0.5 ? '#FF9500' : '#5AC8FA'
  };
}
";

/// 中：24 点循环算 lobes 形态——「按极坐标自己算一圈」的日常上限。
const SCRIPT_MEDIUM: &str = "\
function frame(t, dx, dy, speed, click) {
  const n = 24;
  let sum = 0;
  for (let i = 0; i < n; i++) {
    const a = (i / n) * Math.PI * 2;
    sum += Math.sin(a * 6 + t * 0.003) * Math.cos(a * 2 - t * 0.001);
  }
  const r = 40 + (sum / n) * 8 + Math.min(30, speed * 0.05);
  return { innerRadiusLogicalPx: r, lobes: 6, thicknessLogical: 2, amplitude: 0.03 };
}
";

/// 重：每拍算 128 点表并回数组——PRD:160「返回控制点」的最坏形态（也是本仓热路径
/// **没有**顶点通道的东西，量出来是给「产出面收窄」那张决策卡用的数字）。
const SCRIPT_HEAVY: &str = "\
function frame(t, dx, dy, speed, click) {
  const n = 128;
  const pts = new Array(n * 2);
  let acc = 0;
  for (let i = 0; i < n; i++) {
    const a = (i / n) * Math.PI * 2;
    const rr = 40 + 10 * Math.sin(a * 8 + t * 0.004) + 4 * Math.cos(a * 3 - t * 0.002);
    pts[i * 2] = Math.cos(a) * rr;
    pts[i * 2 + 1] = Math.sin(a) * rr;
    acc += rr;
  }
  return { points: pts, innerRadiusLogicalPx: acc / n, thicknessLogical: 2, alpha: 0.8 };
}
";

const ITERS: u32 = 20_000;

/// 建一个上下文、装载 `body`，跑 `ITERS` 次 `frame(t,1,2,3,0.7)` 并取回一个标量，返回单次 µs。
fn measure(label: &str, body: &str) {
    let runtime = rquickjs::Runtime::new().expect("runtime");
    // 内建档位实测坑：`Context::base` 等价于 `custom::<intrinsic::None>`
    // （rquickjs-core `src/context/base.rs:26-31`），只注册「必需」内建，**连 `Math` 都没有**，
    // 探针脚本第一次求值就抛 Exception。C3 若要收窄内建必须用
    // `Context::builder().with::<intrinsic::Math>()…` 显式列白名单；本探针取 `full`
    // （全部标准内建；QuickJS 的文件/网络在 quickjs-libc 的 `std` 模块里，未加载即不存在）。
    let context = rquickjs::Context::full(&runtime).expect("context");
    // `eval`/`globals` 挂在 `Ctx<'js>` 上（`Context::with` 给的句柄，见同文件 :86），
    // 值不能活出作用域，所以装载与整轮调用都在同一个 `with` 里——真实沙箱线程同形态。
    context
        .with(|ctx| {
            let total = INPUT_PRELUDE.to_string() + body;
            let started = Instant::now();
            ctx.eval::<(), _>(total.as_str()).expect("脚本装载应成功");
            let load_ms = started.elapsed().as_secs_f64() * 1000.0;

            let func: rquickjs::Function = ctx.globals().get("frame").expect("全局应有 frame");
            let t0 = Instant::now();
            let mut sink = 0.0_f64;
            for i in 0..ITERS {
                let v: rquickjs::Object = func
                    .call((i as f64, 1.0_f64, 2.0_f64, 3.0_f64, 0.7_f64))
                    .expect("调用应成功");
                // 宿主真正要做的事：从返回对象里取回标量（这一步也计入拍预算）
                sink += v.get::<_, f64>("innerRadiusLogicalPx").unwrap_or(0.0);
            }
            let per_call_us = t0.elapsed().as_secs_f64() * 1_000_000.0 / ITERS as f64;
            println!(
                "  {:<5} 装载 {:>7.2}ms｜单次求值+取回 {:>7.1}µs｜占 16ms 拍 {:>5.3}%｜8ms 预算的 {:>6.2}x（sink {:.0}）",
                label,
                load_ms,
                per_call_us,
                per_call_us / 16_000.0 * 100.0,
                per_call_us / 8_000.0,
                sink
            );
            Ok::<(), rquickjs::Error>(())
        })
        .expect("with 作用域内不应出错");
}

fn main() {
    println!(
        "jsprobe：QuickJS 每拍求值成本探针｜档={}｜iters={}",
        if cfg!(debug_assertions) { "DEBUG（数值不可用于判预算）" } else { "release" },
        ITERS
    );
    if cfg!(debug_assertions) {
        println!("!! 这是 debug 档，请改用 --release 跑（AGENTS.md 性能取数条）");
    }
    measure("轻", SCRIPT_LIGHT);
    measure("中", SCRIPT_MEDIUM);
    measure("重", SCRIPT_HEAVY);
}
