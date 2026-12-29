# ADR-0007：M1 开工第二轮边界对齐——缩放态标注渲染归属、舞台 Plan B、会话生命周期、spike 复用、执行分工、设置与测试与支持面

## Status

Accepted（2026-12-28）

关联：`ADR-0003`（Electron + Rust sidecar）、`ADR-0004`（覆盖层与降级）、`ADR-0005`（工具链回退）、`ADR-0006`（第一轮工程对齐，其决策 5 的"命令由 owner 执行"由本 ADR **取代**）；数据来源 `spikes/stage0/RESULTS.md`、`docs/PROGRESS.md` 2026-12-28、`docs/M1-bootstrap.md`。

## Context

第一轮对齐（ADR-0006）定下了 6 项工程决策，但仍有 8 项会直接改变目录结构、模块接口或对外承诺的边界没定：

1. **缩放态标注绘制归属**：`ARCHITECTURE` §4.1/§4.2 把标注画在 Electron 透明覆盖层、把舞台画在 sidecar 的 DirectComposition 窗口，两层不同帧驱动（渲染进程 rAF vs sidecar 合成线程）。倍率 >1.0x 时覆盖层内容还要被 DWM 再缩放一次。
2. **S-1 失败后的舞台路线**：本机 build 26100.6725 已确认 `IGraphicsCaptureSession7` QI 返回 `E_NOINTERFACE`；真机补测结果未知，需要预先定 Plan B，否则失败即返工。
3. **舞台捕获会话生命周期**：§8.3 原写"挂起还是按需重建取决于 S-3 实测"，本机测不到，无法继续挂账。
4. **spike 代码复用策略**：第二轮 spike 有可运行的 `WC_MAGNIFIER`、WGC 捕获、模板跟踪、IPC 压测与缩放数学代码。
5. **执行分工**：会话文件沙箱策略已切到 `danger-full-access`，实测 `pwsh` 可用（`git` / `cargo` / `node` 正常，`pnpm` 未安装），ADR-0006 决策 5 的前提失效。
6. **设置持久化与热下发语义**：原文档只写"设置读写（本地 JSON）"，未定路径、格式演进、崩溃/损坏处理与下发粒度。
7. **测试分层门槛**：`tests/` 为空，无 CI，命令在沙箱内本地跑。
8. **对外支持面与安装行为**：PRD 曾承诺 Windows 10/11，但整屏舞台依赖 Win11 24H2+ 能力，且无 Win10 实机可进测试矩阵。

2026-12-28 逐条以问答卡提问，8 项均由 owner 选定，结论如下。

## Decision

### 1. 缩放态标注渲染归属：混合分层（1.0x 走 Electron overlay，>1.0x 走 sidecar 绘制）

- `IDLE` / 倍率 1.0x：标注由 Electron 标注覆盖层绘制（现状路径，保留 canvas/DOM 的文字与交互体验，S-9 的 IME 与穿透切换结论继续有效）。
- 倍率 >1.0x（`ZOOM_IN` / `HOLD` / `ZOOM_OUT`）：标注改由 **sidecar 在舞台合成线程内绘制**，与镜像内容共用同一设备、同一 `V`、同一 `Present`，覆盖层在该期间隐藏或全透明；文字标注用预先缓存的位图（文字内容与样式变更时重建缓存）。
- 触发切换的是**同一个视图变换状态**：sidecar 是权威，切换发生在 `ZOOM_IN` 开始与 `ZOOM_OUT` 到达 1.0x 之后（不在弹簧中途反复横跳）；过渡期允许 ≤1 帧的隐藏/接管，不得出现两层同时绘制同一标注。
- 控制面仍是标注对象的真相源（ID、类型、样式、相对锚点几何、撤销栈），切换时把当前标注对象快照下发给 sidecar：新增 IPC `annotation.render.sync`（全量快照 + `seq`），热路径每帧只发 `anchor.update` 与 `view.frame`；sidecar 只做呈现，不改对象。
- 备选（未采纳）：只保留分层 + 帧对齐缓解（放大态文字二次缩放、两层不同帧在快速平移时仍会露馅）；全部改 sidecar 绘制（`IDLE` 时也画，付出全部文本渲染成本却无收益）。

### 2. 舞台 Plan B：单窗口舞台（per-window 捕获放大）

- 主路径：显示器捕获（`CreateForMonitor`）+ 排除列表（`IGraphicsCaptureSession7`），能力探测通过才启用。
- Plan B（探测失败或 S-1 真机不通过）：舞台捕获源改为**演示前台窗口**（`CreateForWindow`），把该窗口内容按 `V` 放大到舞台；自家窗口天然不在帧内，不需要排除列表；与跟踪主路径共用捕获管线与窗口矩形换算。
- Plan B 的产品语义收窄：只能放大单个应用窗口，**不承诺**放大桌面/任务栏/多窗口同屏；源窗口最小化或切换前台时按"源丢失"处理（回 `IDLE`，托盘提示原因）。
- 能力探测结果决定 UI：`Ctrl+Alt+Z` 开关旁标注当前舞台形态（整屏镜像 / 单窗口 / 不可用），降级原因可见。
- 备选（未采纳）：DXGI Desktop Duplication + 自家窗口遮盖补丁（递归与黑块难根治、不取光标、成本高）；不做 Plan B 直接永久降级（丢掉核心卖点）。

### 3. 舞台捕获会话生命周期：懒建会话 + 预建设备与纹理池

- `Ctrl+Alt+Z` 开启时即完成：D3D11 设备与上下文、DirectComposition visual 树、`Direct3D11CaptureFramePool`、能力探测（**不建捕获会话**）。
- `ZOOM_IN` 时创建捕获会话并取首帧；`ZOOM_OUT` 回到 1.0x 进入 `IDLE` 时销毁会话、释放帧池缓冲，保留设备与 visual 树。
- 首按延迟预算：首次 `ZOOM_IN` 到首帧呈现 ≤150ms，稳态按下到更新 ≤3 帧；`IDLE` 时舞台窗口隐藏、停止合成与呈现（零帧率开销）。真机 S-3 实测若超 150ms，再评估"会话常驻"或"仅在展示会话期间常驻"两档，不在 M1 提前付出常驻成本。
- 会话创建失败/超时：按决策 2 走 Plan B，两者都不行则降级并给出原因。
- 修订注（2026-12-29，真机复测）：≤150ms 预算的**归属判据改为 `start_session_ms`**（ZOOM_IN 边沿→会话建好，本库确定性延迟）；`first_frame_ms` 含被摄窗口自身重绘延迟（第三方全屏窗口实测 150–210ms，spike 17.9ms 为 16ms 动画小窗口），只作 400ms 冒烟护栏。另实测帧池对象一会话一绑定（Close 后重建会话必须换新池，恒返 E_FAIL），capture.rs 已按此实现。
- 备选（未采纳）：功能开启即常驻会话（响应最快但显存与 WGC 资源长占，笔记本/集显不友好）；仅展示会话期间常驻（需要先在产品里定义"展示会话"起止，多一个概念）。

### 4. spike 代码复用：迁移改造进 `native/`，spike 只当证据

- 允许并把实测过的调用序列搬进产品 crate：`lens-demo`（`WC_MAGNIFIER` 居中 280×210 / 1.75x、`MagSetWindowFilterList` 排除自身）→ `gs-win`；`track-probe`（WGC 前台窗口捕获 + 模板匹配 + 失配计时）→ `gs-win` 跟踪模块；`overlay-window`（`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE` + DirectComposition 样式组合）→ `gs-win` 窗口层；`zoom-math`（临界阻尼弹簧、边缘夹取、锚定不变量）→ `gs-win` 或 `gs-sidecar` 的视图状态机；`ipc-bench`（帧编解码与心跳）→ `gs-protocol`。
- 迁移时必须按产品 crate 边界重组（补错误处理、取消 `std::process::exit` 式的 spike 收尾、加单测），**不保留** spike 的 CLI 参数面与临时打印。
- `spikes/stage0/` 保持原样作为可复现实证，产品代码不得 `import`/path 依赖它（避免第三、四个"真相源"）；两处逻辑若分叉，以 spike 的实测行为为准写测试用例。
- 备选（未采纳）：完全重写（重复踩 `windows` 0.101.0 的 API 细节，正是 spike 花成本验过的东西）；抽公共 crate 给 spike 与产品共用（把 `publish = false` 的临时代码绑进发布链）。

### 5. 执行分工（取代 ADR-0006 决策 5 的相应段落）：agent 直接执行命令

- 会话文件沙箱已切到 `danger-full-access` 且审批关闭；实测 `pwsh` 可用：`git status` 正常、`cargo 1.100.1`、`node v24.14.1`、`pnpm` **未安装**（已确认事实，不再列为猜测）。
- 因此 `docs/M1-bootstrap.md` 的 §1–§9 由 agent 自己执行，包括 `git commit`、`git merge --no-ff spike/stage0`、`git branch -d`、`corepack enable` 安装 pnpm、`pnpm install`、`cargo build/test`、起 Electron 观察。
- 自我约束（对 owner 的承诺，2026-12-29 修订）：写入范围只限仓库 `E:\Self_Projects\GuideSense` 与既有工具链目录 `D:\DevTools\`；**agent 可提交并 push**（普通快推，取代原文「不执行 git push」，经 owner 问答卡确认）；仍**不执行**强推、`git push --delete`、`git reset --hard`、`clean -fd`、任何仓库外删除；系统级安装（MSVC Build Tools）动作先说明再单独征得同意。
- MSVC Build Tools 安装属系统级安装（`Start-Process vs_buildtools.exe`），仍需 owner 明确点头，不在"一条龙"默认授权内。

### 6. 设置持久化：控制面单写 + 全量快照下发

- 位置：`%APPDATA%\GuideSense\settings.json`（自建目录名，不跟 Electron 默认 `userData` 名走，便于卸载清理与便携版共用）。
- 格式：顶层 `schemaVersion`（整数）+ 分组字段；写入用"临时文件 + `rename` 原子替换"；解析失败或版本不识别时把坏文件改名为 `settings.json.bad-<时间戳>` 并回落默认值，托盘轻提示，不弹窗打断。
- 下发：控制面每次改动向 sidecar 发 **全量快照** `config.update`（带 `seq`）；sidecar 侧按字段 diff 后才动对应子系统（倍率变化只调放大镜，不重装钩子），保证"全量"不等于"全量重配"。
- 重连语义：sidecar 重启/崩溃恢复后，控制面先重发一份全量 `config.update`，再重放排队的 `annotation.*`（ADR-0006 决策 3），顺序固定。
- 备选（未采纳）：单项增量下发（要维护 seq 差量与丢包补发，MVP 配置量不需要）；sidecar 侧持久化（两份真相，违反 §1 原则 6）。

### 7. 测试分层：Rust 纯函数 + TS 单元 + 少量进程级集成

- 必测（无真机依赖）：坐标与 DPI 换算、视图变换 `V` 与边缘夹取、缩放弹簧与状态机迁移、前台归属门控（假 `foregroundPid` 序列）、协议编解码与 ts-rs 生成一致性、设置读写与 schema 迁移、标注对象模型与撤销栈。
- 工具：`cargo test`（`gs-protocol` / `gs-win` 纯函数 / `gs-sidecar` 状态机）+ Vitest 或 `node:test` 跑 TS 单元与快照；一条 `pnpm test` 串起来。
- 少量进程级集成：本机起 sidecar 与管道，验证握手/心跳/崩溃重连 + `config.update` 重放（不需要显示器捕获）。
- **不进自动化门**：像素级 golden 图像对比、会议软件可见性、真实 IME 候选窗、双屏混合 DPI、性能帧时间回归 —— 全部挂进 `docs/PROGRESS.md` 的人工补测清单。
- 无 CI：门槛以本地脚本为准，`pnpm check:protocol` 与 `pnpm test`、`cargo test` 必须绿才算完成一个 M1 子任务。

### 8. 支持面与安装行为

- 对外支持面收窄为 **Windows 11**（MVP 只在 Win11 实测；Win10 不做兼容承诺，能力探测仍会安全降级，但文档与安装包不宣称支持）。`ADR-0001` 的"Windows 10/11"表述随之修订。
- 安装：NSIS **per-user**（`currentUser`）安装，无需管理员；`D:\DevTools` 一类的构建工具链与运行时无关注册表写入。
- 开机自启：**默认关闭**，设置里可开；总开关 `Ctrl+Alt+G` 的状态在会话间记忆（上一次为开则启动后恢复为开，但不自动抢焦点/不弹界面）。
- 日志：sidecar 与主进程各自写 `%LOCALAPPDATA%\GuideSense\logs\`，滚动保留 5 个文件；日志不落屏幕内容与标注文字，只落事件、耗时与错误码（对齐 PRD 隐私要求）。
- 不签名：MVP 不做代码签名（无证书），README 记录 SmartScreen 提示与"per-user 安装免管理员"的取舍。
- 备选（未采纳）：保留 Win10/11 双承诺（无 Win10 实机，等于未验证承诺）；机器级安装 + 默认自启（需管理员，与"最小权限"冲突）。

## Consequences

### 正面

- 放大态的标注与镜像内容像素级同步，消除二次缩放导致的文字发虚与快速平移时的一帧错位。
- 舞台路线有了不依赖新 build 的退路（单窗口舞台），S-1 失败不再等于整屏卖点归零。
- 会话生命周期与延迟预算变成可判定条目，S-3 补测有明确通过线。
- M1 不用从零趟 Win32 API 坑，spike 的实测调用有归宿（迁进 `native/`）也有隔离（产品不依赖 `spikes/`）。
- 命令由 agent 直接执行，构建/测试/观察闭环在同一轮里完成；破坏性与远端动作仍留在 owner 手里。
- 设置、测试门槛、支持面、安装行为第一次变成可验收的硬指标，`docs` 与 PRD 的对外口径一致。

### 负面 / 代价

- 标注出现两套渲染路径（canvas 与 sidecar 矢量/位图），样式一致性需要额外回归；过渡期可能出现 ≤1 帧的接管缝隙。
- sidecar 需要文本渲染与位图缓存（`IDWriteTextFactory` 一类），M2 工作量上升；`annotation.render.sync` 消息与 `seq` 语义要进协议。
- Plan B 的"单窗口舞台"带来第二套舞台源选择逻辑与"源丢失"分支，能力矩阵说明要进设置界面与 README。
- spike 与产品在窗口期内共存两份相似代码，读代码的人需要靠文档分辨哪份是权威（本 ADR 决策 4 即为此）。
- 支持面改成 Win10 不承诺，会缩小可安装人群。
- 无 CI 时"必须绿"只靠本地纪律，容易松动。

### 需要后续验证

- 两套标注渲染路径在同一批样式（6 种标注 + 中文字体）下的视觉一致性，由 owner 目视判定（M2 末）。
- 切换瞬间是否出现可感知闪烁（M3 真机 + 录屏帧计数）。
- `ZOOM_IN` 首次到首帧实测延迟，对照 ≤150ms 预算（S-3）。
- Plan B 单窗口舞台在 PPT 放映/浏览器全屏/IDE 全屏三种宿主下的行为（源丢失、窗口重排、DPI 变化）。
- per-user 安装在无管理员、公司策略限制脚本的机器上的可用性。

## Alternatives Considered

- 分层渲染 + 帧对齐补偿（决策 1 备选）；sidecar 全权绘制（决策 1 备选）。
- DXGI Desktop Duplication 遮盖补丁；不做 Plan B 直接永久降级（决策 2 备选）。
- 会话常驻 / 仅展示会话期间常驻（决策 3 备选）。
- spike 完全重写；抽公共 crate 复用（决策 4 备选）。
- 全部命令仍由 owner 手跑；agent 只跑构建不碰 git 分支（决策 5 备选）。
- 单项增量下发；sidecar 侧持久化（决策 6 备选）。
- golden screenshot diff 作为门槛；不写自动化测试（决策 7 备选）。
- 保留 Win10 承诺；机器级安装 + 默认自启（决策 8 备选）。

## 修订记录

- **2026-12-29（owner 问答卡确认）**：
  1. 决策 5 执行分工修订——**agent 提交并 push**（普通快推）解禁；强推、`--delete`、`reset --hard`、`clean`、仓库外删除、系统级安装仍需 owner 同意的约束不变。原「不执行 git push」条目作废。
  2. 环境事实补注——「`pwsh` 可用」仅在会话文件策略为 `danger-full-access` 时成立；`workspace-write` 沙箱下工作区 ACL 授权仍会失败（`SetNamedSecurityInfoW failed (Win32 5)`），`cua_run_code` 同症状。2026-12-28 的可用记录按此限定理解。
