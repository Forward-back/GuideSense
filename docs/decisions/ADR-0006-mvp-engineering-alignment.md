# ADR-0006：MVP 开工前工程落地对齐——遮挡门控、协议真相源、崩溃语义、舞台推进、仓库构建链与版本基线

## Status

Accepted（2026-12-28）；**决策 5 的“执行分工”与“spike 原型不进 `native/`”两点已被 `ADR-0007` 决策 5、4 取代**，其余结论仍生效。

关联：`ADR-0002`（标注跟踪生命周期）、`ADR-0003`（Electron + Rust sidecar）、`ADR-0004`（覆盖层与降级）、`ADR-0005`（GNU 工具链回退）、`ADR-0007`（第二轮边界对齐，部分取代本 ADR）；数据来源 `spikes/stage0/RESULTS.md` 第 9 节、`docs/PROGRESS.md` 2026-12-26 与 2026-12-28 章节。

## Context

两轮阶段 0 spike 完成、2026-12-26 的 MVP 交互决策已回写全部文档后，开工前仍有 5 项工程边界未定，逐条会直接影响 M1 骨架的目录结构、模块接口和验收路径：

1. **遮挡误隐**：S-8 实测（`track-probe`，真实 WGC 自建窗口）显示，当覆盖层/工具条像素压住锚点时，失配计时照常推进，标注淡出并在 **312ms** 后恢复。自家 UI 因此会被判定成"内容消失"。
2. **协议无单一真相源**：`ADR-0003` 决策 3 与 `src/shared/README.md` 只写了"共享类型放 `src/shared/`"，而 IPC 消息同时被 Rust（`native/`）与 TypeScript（`src/`）两端使用，双语言手写必然漂移，且漂移是静默的。
3. **崩溃语义未定**：`ARCHITECTURE` 9.4 只规定了 sidecar 重启与钩子重装（S-7 实测重启握手约 42–44ms，整体重启更长），未规定重启期间**正在绘制的标注**该怎么办。
4. **整屏舞台本机不可验证**：本机 build `10.0.26100.6725` 低于 `26100.8038`，S-1 的 `QueryInterface`（IID `bb91f61b-218a-587d-8580-2701a74c0525`）返回 `E_NOINTERFACE`，`windows` 0.101.0 也没有该接口绑定。舞台代码要不要现在写、怎么算验证过，需要定案。
5. **仓库与构建链**：第二轮 spike 代码与 `RESULTS.md` 第 9 节只在 `spike/stage0`（`2593ac6`）上，`main` 停在 `f02e637`（仅第一轮代码、`RESULTS.md` §0–8）；工程布局（单 workspace vs 双项目）、工具链（GNU 开发 vs MSVC 发布）以及"谁来跑命令"（本会话 `pwsh` 沙箱报 `windows-acl workspace grant failed: SetNamedSecurityInfoW failed (Win32 5)`）都未定。

同一日第二轮问答卡补定了第 6 项（版本基线）并确认第 4 项的遗留子项（舞台窗口样式推迟到 M3）。两轮均由 owner 逐项选定，结论如下。

## Decision

### 1. 遮挡处理：前台焦点归属门控（不做弹层白名单，不只调超时）

- sidecar 在逐帧跟踪前判定归属：`GetForegroundWindow()` → `GetWindowThreadProcessId()`，与当前演示（锚点宿主）窗口的 PID 比较。判定结果用于门控失配计时，采样去抖：连续 2 次采样一致才切换门控状态，避免前台抖动导致计时忽走忽停。
- 当**自家 GuideSense 窗口**（工具条、设置、标注覆盖层、整屏舞台、放大镜）或输入法候选窗、系统通知、开始菜单等临时取走前台时：**不推进失配计时**，锚点保持 `TRACKED`、保持最后匹配位置与不透明度。这是"自家工具条压住标注不该让它闪一下"的直接兑现。
- **明确接受的已知限制**：无法区分"被第三方窗口遮挡"与"目标内容真的消失"。第三方窗口盖住锚点仍会按失配淡出，切回后恢复。不实现弹层类型白名单枚举（IME/通知/菜单/自动补全的种类无界），也不把失配阈值放宽到 600–1000ms 作为替代（那只是延后误隐，同时拖慢真实切换的响应）。
- 归属判定是两次 Win32 调用，成本可忽略，不新增 IPC 消息。落地位置见 `docs/ARCHITECTURE.md` 第 7.3 节。

### 2. IPC 协议单一真相源：Rust 定义 + ts-rs 生成 TypeScript

- 协议消息、枚举、错误码、能力集合定义在 Rust 侧的协议 crate（`native/crates/gs-protocol`），用 `ts-rs` 的 `#[derive(TS)]` 导出类型；生成物写入 `src/shared/src/protocol/generated/` 并**入库**（克隆后即可 `npm`/`pnpm` 构建，不强制先跑 cargo）。
- 生成物路径实测为 `src/shared/src/protocol/generated/`（shared 包的源码根是 `src/shared/src/`；本 ADR 先前写的 `src/shared/protocol/generated/` 少了一层 `src`，2026-12-28 已按磁盘事实统一）。
- 生成侧两条实施约束（2026-12-28 实测，见 `docs/PROGRESS.md`）：ts-rs 的 `#[ts(ts_rename)]`/默认导出会把 `./X` 与 `.ts` 拼成 `./X..js` 这类双点 import，**修在 `native/crates/gs-protocol/src/bin/gen_ts.rs` 的 binding 配置里**，不在产物或 `src/shared` 侧手改；`gen-ts` 必须幂等（连跑两次 diff 为空），否则陈旧检查不可信。
- 生成与陈旧检查：`cargo run -p gs-protocol --bin gen-ts` 生成；`scripts/check-protocol.ts` 重新生成并与入库版本 diff，不一致即失败（本地脚本与后续 CI 都跑）。
- 控制类 JSON 消息的字段类型由生成类型约束；**热路径定长二进制记录**用 Rust `#[repr(C)]` + `size_of`/`align_of` 单元测试断言布局，TS 侧的 `DataView` 读取器字段偏移与长度来自同一份生成常量，不允许在 TS 里手写第二份偏移表。
- `src/shared/` 的手写类型只 re-export 生成物并补充 UI 侧视图类型；不得重复定义协议消息。
- 备选（未采纳）：TS 手写为准 + 契约测试（漂移仍可能，测试要自建）；JSON Schema/SBE 中间格式生成两端（MVP 阶段引入 codegen 工具链过重）。

### 3. sidecar 崩溃/重启期间：保留标注对象，锚点转"屏幕固定"临时态

- Electron 侧保留全部标注对象与几何/样式/文本，用最后一次 `anchor.update` 的**屏幕位置**继续绘制，不透明度冻结在崩溃前值，标注不再跟随内容（临时态标记 `PINNED_SCREEN`，仅存在于控制面视图状态，不是 sidecar 的锚点状态机状态）。
- 重连握手成功后：sidecar 以最后已知位置为中心重建 ROI 并重新匹配；匹配成功走 `RECOVERING` 淡入回 `TRACKED`；仍失配则按第 1 条门控后的失配规则正常淡出。
- 离线期间命令排队：`annotation.addAnchor` / `annotation.releaseAnchor` / `annotation.restoreAnchor` 入队，重连后按创建顺序重放，并受单会话 50 个上限约束；`annotation.clear` 与 `session.end` **不排队**，立即作用于控制面。
- 崩溃期间 sidecar 侧计时（失配 300ms、宽限 300ms）随连接态挂起，恢复后从零重开，避免"重启期间被算成失配"。
- 工具条/托盘提示"引擎已重启，标注位置待重新对齐"，不弹窗打断讲解。
- 备选（未采纳）：置灰冻结 + 手工"恢复跟踪"（讲者当场被卡）；清空全部标注（一次崩溃赔上一场讲解，损失最大）。

### 4. 整屏舞台：现在写能力门控骨架，本机走降级路径开发与静态验证

- 舞台路径由**能力探测**门控：QI `IGraphicsCaptureSession7`（IID `bb91f61b-218a-587d-8580-2701a74c0525`）。探测失败 → 发 `degrade(mirrorZoom, EXCLUSION_LIST_UNSUPPORTED)`，整屏缩放功能开关（`Ctrl+Alt+Z`）置灰并给出原因，自动落回局部放大镜 + 标注 + 光标特效（`ADR-0004` 的降级形态即为本机的默认可运行形态）。
- 本机开发证据分三层，且**不混淆**：
  1. 可自动化验证：状态机 `IDLE → ZOOM_IN → HOLD → ZOOM_OUT → IDLE`、弹簧参数（`f=10Hz, ζ=1.0`）、边缘夹取、坐标与视图变换 `V`、IPC 消息与心跳 —— 单元测试 + S-6 `zoom-math` 原型（PASS：1.0→1.5x 稳定 116.7ms、过冲 0%、锚定误差 0.0000px）。
  2. 可运行但结果受限：以"不排除自身的整屏捕获"模式在非共享场景自测渲染管线，**接受自污染**，只用于验证纹理上传/合成/帧率，不作为 S-1 通过的证据。
  3. 必须换环境才能验：S-1 排除列表端到端、S-3 真实附加延迟 ≤2 帧、S-2 会议共享可见性 —— 发布前在一台 Win11 24H2 build 26100.8038+ / 26H1 的真机补测（ROADMAP 阶段 0 补测清单）。
- 若补测显示排除列表不可用或无法排除跨进程窗口、或会议共享看不到舞台，按 `ROADMAP` 出口条件停下来重评路线并修订 `ADR-0003` / `ADR-0004`。
- 舞台窗口样式（spike 实测有边框/无边框均可穿透，无边框观感不同）不在本 ADR 定案：M3 阶段生成两种样式的对比截图由 owner 目视确认。

### 5. 仓库、分支与构建链

- **分支**：原计划把 `spike/stage0`（`2593ac6`）fast-forward 并回 `main`（`f02e637`）；复核 `.git/logs/HEAD` 后**修正**：两者的父提交同为 `2f16877`，即自该点**已分叉**，`git merge --ff-only` 必然失败。改用 `git merge --no-ff spike/stage0`（`main` 历史上已有同类 merge `cf87fa5`），保留第二轮 spike 代码与 `RESULTS.md` 第 9 节作为可追溯证据，随后删除旁支。此后 `main` 为唯一长期分支，按里程碑开短期分支（`m1/skeleton`、`m2/annotations`、`m3/stage-zoom` …），完成即并回。具体命令、预期输出与冲突处理见 `docs/M1-bootstrap.md` 第 3–4 节。
- **工程布局**：单根 workspace。
  - Node 侧：根 `package.json` 为 pnpm workspace 根，`src/main`、`src/preload`、`src/renderer/overlay|toolbar|settings`、`src/shared` 作为 workspace 包（或 tsconfig project references 分区），Electron 与 Vite 配置放根或 `src/` 下；打包用 electron-builder + NSIS（`ADR-0003`）。
  - Rust 侧：`native/Cargo.toml` 为 Cargo workspace 根，成员 `crates/gs-sidecar`（可执行、热路径编排）、`crates/gs-protocol`（消息定义与 ts-rs 导出）、`crates/gs-win`（钩子/捕获/DXGI/WGC/放大镜绑定）；spike 原型保留在 `spikes/stage0/`，不进 `native/`。**（2026-12-28 第二轮修正：spike 代码按“迁移改造”进入 `native/`，迁移后 `spikes/stage0/` 冻结为结论存档，见 `ADR-0007` 决策 4。）**
  - 根 npm scripts 负责串起来：`dev`（并起 Electron 与 cargo run）、`build:sidecar`、`gen:protocol`、`check:protocol`。
- **工具链**：开发期继续 GNU（`ADR-0005`），MSVC Build Tools 安装与最小链接 smoke 作为 **M1 并行任务**，不阻塞骨架开发。bootstrapper 已下载，安装到计划路径 `D:\DevTools\VS2022\BuildTools`，命令：

  ```text
  vs_buildtools.exe --quiet --wait --norestart --nocache ^
    --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended
  ```

  已知 GNU 遗留问题：GNU 链接产物依赖 `D:\DevTools\Rust\mingw64\bin\*.dll`，切到 MSVC 之前的打包脚本必须显式拷贝这些运行时 DLL，或把发布构建锁定在 MSVC 工具链；此项在 M4 打包前必须关闭。
- **执行分工**（**已被 `ADR-0007` 决策 5 取代**）：原记录为本会话 agent 沙箱 `pwsh` 不可用（`sandbox-local: windows-acl workspace grant failed: Win32Error: SetNamedSecurityInfoW failed (Win32 5): grantWrite(E:\Self_Projects\GuideSense)`），故 `git` / `cargo` / `pnpm` / `npm` 由 owner 执行。2026-12-28 第二轮复测该报错不再出现，`pwsh` 可用，命令改由 **agent 直接执行并核对**；agent 自我约束为不 `git push`、不 `reset --hard`、不 `clean`、不写仓库外路径，系统级安装与不可逆动作仍需 owner 确认。

### 6. 版本基线：锁定 spike 实测组合，升级推迟到发布前显式重测

- M1 起锁定 **Electron `33.2.0`** 与 **`windows` crate `0.101.0`**，即本仓库已实测通过的组合（`spikes/stage0/ime-spike/` 用 Electron 33.2.0 通过透明置顶/点击穿透与模拟 IME 自测 12/12；第二轮 spike 的 `Cargo.toml` 为 `guidesense-stage0-spike` + `windows = "0.101.0"`）。
- 理由：M1 的风险预算应当花在产品骨架（钩子、管道、舞台状态机）上，而不是同时变动两个会直接改变窗口与 Win32 绑定行为的变量。Electron 大版本跨越会影响透明窗口、DPI 与 TSF 焦点语义；`windows` crate 跨版本存在 API 面与 IID 组织方式的移动，第一轮 smoke 用过 `0.61.3`，与 `0.101.0` 不可视为等价。
- 代价（明确接受）：Electron 33 落后当前稳定版若干个大版本，Chromium/V8 的安全更新缺失；发布前必须升级。
- 升级策略：**不做顺手升级**。把「Electron 升级到届时最新稳定 + `windows` crate 保持或上调，并重跑 `spikes/stage0` 的 `overlay-window` 与 `ime-spike`」列为 **M4 发布前的显式任务**（见 `docs/M1-bootstrap.md` 第 11 节）。
- 未选备选：直接上最新稳定（少一次回归但需重跑 S-4/S-9 结论，M1 期间引入两个未验证变量）；由 owner 现场查版本再定（多一轮往返，已并入 `docs/M1-bootstrap.md` 第 1 节的环境基线检查）。

## Consequences

### 正面

- 误隐从"每次拖动工具条都可能发生"降为"仅第三方遮挡时发生"，且规则可在单元测试中用假的 foreground PID 复现。
- 协议漂移从运行期静默失败变成构建期显式失败（`check:protocol`）。
- 引擎崩溃不再让讲解者丢标注，MVP 的"不打断投屏"原则得到兑现。
- 整屏舞台代码可以现在写、现在测（分层证据），不等新机器；本机就能给出可演示的降级形态。
- M1 有确定的起点 commit、目录布局与命令清单，跨语言分工明确。

### 负面 / 代价

- 前台归属门控依赖 Win32 前台语义：全屏独占应用、锁屏/会话切换、`AllowSetForegroundWindow` 受限场景需要额外的保守分支（失去前台一律停计时），代码路径增加。
- ts-rs 引入 codegen 步骤；Rust 端改消息后忘跑生成会被 `check:protocol` 拦下，但仍是额外纪律。
- "屏幕固定"临时态会让崩溃后的标注短暂错位（内容仍在滚动时），是可见但不致命的观感代价。
- 本机对舞台的验证只到逻辑层，S-1/S-2/S-3 的真机风险仍然挂着（`PROGRESS` 补测清单）。
- GNU/MSVC 双工具链窗口期内的打包产物需要额外处理运行时 DLL。
- ~~命令由 owner 执行会拉长每次构建/测试的反馈回路。~~ 已由 `ADR-0007` 决策 5 消除：agent 直接执行命令。

### 需要后续验证

- 真实中文 IME 候选窗与焦点还原（S-9 余项）是否与门控规则协同正确。
- 双屏混合 DPI 下的放大镜与舞台（S-5 / S-4 余项）。
- 真实会议软件的可见性与 WDA 策略（S-2）。
- MSVC 下 `windows` crate 与 D3D11/WGC 路径的重新编译与性能复验。
- Electron 从 33.2.0 升级到发布目标大版本后，透明置顶/点击穿透与 IME 焦点还原需重跑（M4 前）。
