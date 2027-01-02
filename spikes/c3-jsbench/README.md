# spikes/c3-jsbench —— QuickJS 每拍求值成本探针（批 5C C3 立项取数）

只读存档。回答一个问题：**把用户 JS 放进 sidecar 特效线程，每拍求值会不会吃光帧预算**
（AGENTS.md「性能先估后写」）。探针代码在本目录 `jsprobe.rs`。

## 结论（2027-01-02 实测）

| 脚本形态 | 装载 | 单次「求值 + 取回一个标量」 | 占 16ms 一拍 |
| --- | --- | --- | --- |
| 轻（纯算术 + 三元取色） | 0.26ms | **0.8µs** | 0.005% |
| 中（24 点极坐标循环算 lobes） | 0.11ms | **7.1µs** | 0.044% |
| 重（128 点表 + 回传数组，PRD:160「返回控制点」最坏形态） | 0.15ms | **66.6µs** | 0.416% |

- 环境：release 档、`ITERS=20_000`、本机（性能门槛按机型归一，见 `docs/04-进度记录.md`）。
- 判读：三种形态都在第八轮问答卡定的「单次求值 ≤8ms」之内，最坏形态也只占一拍的 0.42%。
  **JS 求值成本不构成立项障碍**；C3 的真实风险在别处——崩溃域（哪一侧进程）、
  死循环防护（`set_interrupt_handler` + 看门狗双保险）、脚本正文的承载通道、
  以及 JS 产出面要不要从「标量参数」扩到「顶点/路径」（本仓特效层无顶点通道）。
- 依 `docs/02-架构设计.md` 的线程模型与 `native/crates/gs-win/src/fxlayer.rs:19-22`
  的「特效层自绘、不走 GPU、不碰缩放帧管道」口径，把沙箱放进特效线程不会污染缩放帧预算；
  但 sidecar 是 `native/crates/gs-sidecar/Cargo.toml:9-15` 里**唯一不依赖 `windows` crate**
  的 crate（Win32 一律经 `gs_win::win` 再导出），新增线程与依赖要按这条既有约束走。

## 复现方法

探针需要 `rquickjs = "0.15.0"` 依赖，正式依赖随 C3-a 代码一起进（提前声明会触发
`cargo::unused_dependencies` 告警，AGENTS.md 门禁要求构建无告警）。临时跑法：

```powershell
cd E:\Self_Projects\GuideSense
corepack pnpm exec cargo --version   # 仅示意；实际用下面两条
cargo add rquickjs -p gs-sidecar
New-Item -ItemType Directory -Force -Path native\crates\gs-sidecar\examples | Out-Null
Copy-Item spikes\c3-jsbench\jsprobe.rs native\crates\gs-sidecar\examples\jsprobe.rs
cargo run --release --manifest-path native/Cargo.toml -p gs-sidecar --example jsprobe
# 取数后回滚，保持工作树干净：
Remove-Item -Force native\crates\gs-sidecar\examples\jsprobe.rs
Remove-Item -Force -Recurse native\crates\gs-sidecar\examples
git checkout -- native/Cargo.toml native/Cargo.lock
```

## 踩过的坑（写 C3 时直接照这里的口径）

1. **`Context::base` 没有 `Math`**：它等价于 `custom::<intrinsic::None>`，只注册「必需」内建
   （rquickjs-core `src/context/base.rs:26-31`），脚本第一次求值就抛 `Exception`。
   C3 若要收窄内建，必须用 `Context::builder().with::<intrinsic::Math>()…` 显式列白名单
   （`src/context/builder.rs:131`），不能用 `base` 当「ECMA 标准子集」。
2. **没有 `Ctx::scope`**：`eval` / `globals` 直接挂在 `Ctx<'js>` 上
   （rquickjs-core `src/context/ctx.rs:164/234`），入口是 `Context::with`（同文件 `:86`）；
   值不能活出该作用域，装载与整轮调用要放在同一个 `with` 里。
3. **`Object::get` 是两个泛型参**：写成 `obj.get::<_, f64>("k")`，单参形式报 E0107。
4. **debug 档慢约 50×**：首次误用 debug 档跑出的数字全部作废（同批放大镜教训，
   见 `docs/04-进度记录.md` 2027-01-02 性能条目）。
5. rquickjs 0.15.0 在本机 **GNU/MinGW 工具链可编译**（`cc 1.17.0` + `find-msvc-tools 0.1.19`
   + `rquickjs-sys 0.15.0`，`cargo build -p gs-sidecar` 32s 通过），无需 MSVC；
   `rust-toolchain.toml` 钉 GNU 且不得加 `--target`。
