# GuideSense

GuideSense 是一款面向知识型讲解者（教师/培训师、产品经理、技术分享者）的 Windows 桌面实时演示增强工具，用于提升鼠标感知力，并提供锚定在展示内容上的实时标注。

## 当前状态

需求对齐与 MVP 设计决策对齐已完成（2026-12-26）。**M1 工程骨架 2026-12-28 落地、2026-12-29 收口**（`661b5b0`：overlapped 单 IO 线程泵，活体集成 45/45 全绿）；**同日起进入 M2 并完成 P1 迁移波**（`075cc41` / `3171dea` / `d77e4bf`：spike 的 lens/track/capture/stage 迁入 `gs-win`，`gs-sidecar` 完成 M1.5 捕获接线与能力位动态化，Plan B 单窗口舞台会话懒建，真机首帧实测 124.6/149.6/135.6ms ≤150ms 预算）。**2026-12-29 夜收口已提交并推送（HEAD `f86786e`，`origin/m1/skeleton` 同步）**：M2 波次一真实鼠标输入（`3b9e499`，`WH_MOUSE_LL` X2 按住放大 + 滚轮 0.05 步进 + 吞放决策表）、renderer OS 沙箱恢复（`9e18266`）、UI 三页视觉重构（`db86818`）、FR-15 标注态落地与光标频闪根修、工具条二轮几何 860×76（`f86786e`）。门禁：`pnpm typecheck` 0 错、`GS_RUN_INTEGRATION=1 pnpm test` 45/45、`cargo test --workspace` 全绿。**待 owner 真机验收项与 M2 剩余见 [docs/04-进度记录.md](docs/04-进度记录.md)「当前状态速览」与 [docs/03-路线图.md](docs/03-路线图.md) M2 行**；文档治理与协作约定见 [AGENTS.md](AGENTS.md)。

- 已落地：PRD（v0.3）、架构设计（v0.4）、路线图（v0.3）、7 份架构决策记录（ADR）、MIT 许可证、目录骨架、M1 开工引导（[docs/归档/M1开工引导.md](docs/归档/M1开工引导.md)）；Rust 双工具链（`stable-msvc` 为 rustup 默认但缺 `link.exe`，`stable-gnu` 实际可用并由仓库根 `rust-toolchain.toml` 钉住，见 [ADR-0005](docs/决策记录/ADR-0005-阶段0-GNU工具链回退.md)）；阶段 0 两轮 spike 及其数据（`spikes/stage0/`，结论见 [spikes/stage0/RESULTS.md](spikes/stage0/RESULTS.md)）。
- spike 结论：`info`、`capture-probe`、`lens-demo`、`overlay-demo`、`window-capture-demo`、S-6（缩放数学）、S-7（IPC/崩溃恢复）、S-8（标注跟踪）通过；S-1 窗口排除列表在本机 build `10.0.26100.6725` 上不可用（低于 `26100.8038`），整屏舞台改为按能力门控实现、发布前在满足条件的环境补端到端实测，**能力不满足时的 Plan B（单窗口舞台）已跑通并定为首选降级路线**（[ADR-0007](docs/决策记录/ADR-0007-M1边界对齐.md) 决策 2）；S-9（透明覆盖层 IME 与焦点）部分通过，真实中文 IME 输入与底层焦点还原待人工验证。
- 分支状态：两轮 spike 已按 [ADR-0006](docs/决策记录/ADR-0006-MVP开工工程对齐.md) 决策 5 以 `git merge --no-ff spike/stage0` 并回 `main`（合并提交 `cb26967`，`origin/main` 已快进到该提交，`spike/stage0` 本地与远端均已删除）。当前工作分支 `m1/skeleton`，关键提交链（其余为 docs 回填提交）：`6dcc232 feat(m1)`（骨架）、`661b5b0 feat(m1)`（overlapped 单 IO 线程泵与控制面 ack 修复，M1 收口）、`075cc41 feat(p1)`（spike lens/track/capture/stage 迁入 gs-win）、`3171dea feat(m1.5)`（P1 迁移波收口：sidecar 捕获接线、泵推送 P0 修复、性能基线与文档同步）、`d77e4bf fix(m1.5)`（OCR 两轮评审修复批次）、`672f198`（假演示周期默认关）、`3b9e499 feat(input)`（M2 波次一真实鼠标输入）、`9e18266 feat(security)`（renderer OS 沙箱）、`db86818 feat(ui)`（三页视觉重构）、`f86786e feat(app)`（FR-15 标注态 + 频闪根修 + 工具条二轮几何）。`origin/m1/skeleton` 与本地同步，`m1/skeleton` 领先 `main` 25 提交未合入。2026-12-29 起 push 分工为 **agent 提交并 push**（普通快推；见 ADR-0007 修订记录）。
- 第二轮边界对齐（2026-12-28，[ADR-0007](docs/决策记录/ADR-0007-M1边界对齐.md)）已定案 8 项：缩放态标注由 sidecar 舞台合成绘制、S-1 失败改走单窗口舞台 Plan B、捕获会话懒建（首帧 ≤150ms）、spike 代码迁移后目录冻结、**开工命令由 agent 直接执行**、协议与配置 payload 细则、分层测试（自动化门 vs 手工清单）、支持面 Windows 11 x64 与 NSIS per-user 安装。
- 进行中（M2）：已落地真实鼠标输入进缩放状态机、Plan B 单窗口舞台、能力探测与降级徽标、UI 重构、FR-15 标注态；**剩余**：Plan A（`CreateForMonitor` + 排除列表）能力门控、跟踪接入标注生命周期（`track` 接线 + 标注绘制权切换）、空格临时穿透、FR-09 高对比光标、outbox 断线全量重放、owner 真机验收（Z 序抬层/点击死区/热键/频闪/侧键吞放）。打包配置（electron-builder/rebuild）推迟到 M4。控制面依赖已安装（pnpm 12.31.0 经 corepack；Electron 33.2.0 等）。下一步与验收清单见 [docs/04-进度记录.md](docs/04-进度记录.md)「当前状态速览」。
- 仍受阻塞：MSVC Build Tools 安装（微软 CDN 国内节点下载仅约 3.2 KB/s）与 MSVC 最小链接验证；S-2 会议共享可见性、S-3 真实端到端延迟、S-4 提权窗口、S-5 真实双屏/混合 DPI 需要补测环境。

## 文档索引

| 文档 | 内容 |
| --- | --- |
| [AGENTS.md](AGENTS.md) | 协作入口（oil-govern 路由）：任务路由表、红线、常用命令、oil-dev 开发约定 |
| [docs/01-产品需求文档.md](docs/01-产品需求文档.md) | 产品需求文档（原 PRD，v0.3）：定位、用户与场景、功能与非功能需求、MVP 验收脚本、开放问题 |
| [docs/02-架构设计.md](docs/02-架构设计.md) | 架构设计（原 ARCHITECTURE，v0.5）：进程职责、窗口与 Z 序、坐标与 DPI、捕获与跟踪、状态机、IPC、降级、性能、测试分层、spike 清单；2026-12-31 起带「现状 / 目标」双口径 |
| [docs/03-路线图.md](docs/03-路线图.md) | 路线图（原 ROADMAP，v0.4）：阶段 0 spike 状态、MVP 里程碑、二阶段四类优先级、未来项、明确不做/待评估项 |
| [docs/04-进度记录.md](docs/04-进度记录.md) | 进度记录（原 PROGRESS）：当前状态速览 + 2026-12-29 起各批次记录；12-22~12-28 旧条目在 [docs/归档/进度记录-2026-12-22至28.md](docs/归档/进度记录-2026-12-22至28.md) |
| [docs/05-界面设计规范.md](docs/05-界面设计规范.md) | UI 设计系统（原 DESIGN-UI）：Raycast token + Apple 材质层、三页映射、标注态交互模型与验证边界 |
| [docs/归档/M1开工引导.md](docs/归档/M1开工引导.md) | M1 开工引导（归档，v0.2）：环境基线、骨架命令、ts-rs 生成链、失败排查表（历史参考） |
| [spikes/stage0/RESULTS.md](spikes/stage0/RESULTS.md) | 阶段 0 spike 实测数据（冻结存档）：环境、命令、输出、结论与限制 |
| [docs/决策记录/ADR-0001-首版范围与平台.md](docs/决策记录/ADR-0001-首版范围与平台.md) | ADR：首版范围——现场实时、Windows 10/11、本地单机、知识型讲解者 |
| [docs/决策记录/ADR-0002-标注跟踪生命周期.md](docs/决策记录/ADR-0002-标注跟踪生命周期.md) | ADR：通用屏幕视觉跟踪锚定与标注生命周期 |
| [docs/决策记录/ADR-0003-技术框架-Electron控制面与Rust-sidecar.md](docs/决策记录/ADR-0003-技术框架-Electron控制面与Rust-sidecar.md) | ADR：Electron 控制面 + Rust sidecar 热路径，及 Win11 24H2+ 镜像合成路线 |
| [docs/决策记录/ADR-0004-覆盖层输出与降级策略.md](docs/决策记录/ADR-0004-覆盖层输出与降级策略.md) | ADR：置顶覆盖层输出、整屏共享与降级策略 |
| [docs/决策记录/ADR-0005-阶段0-GNU工具链回退.md](docs/决策记录/ADR-0005-阶段0-GNU工具链回退.md) | ADR：阶段 0 临时使用 GNU 工具链、MSVC 仍为最终发布基线 |
| [docs/决策记录/ADR-0006-MVP开工工程对齐.md](docs/决策记录/ADR-0006-MVP开工工程对齐.md) | ADR：MVP 开工前工程落地对齐——遮挡前台门控、协议单一真相源、崩溃语义、舞台能力门控、仓库与构建链、版本基线 |
| [docs/决策记录/ADR-0007-M1边界对齐.md](docs/决策记录/ADR-0007-M1边界对齐.md) | ADR：M1 开工第二轮边界对齐——缩放态绘制归属、舞台 Plan B、会话生命周期、spike 代码迁移、执行分工（2026-12-29 修订：agent 提交并 push）、协议与配置 payload、测试分层、支持面与安装形态 |

## 目标平台与技术栈摘要

- **首发平台**：Windows x64，界面层保持可移植。**MVP 对外支持面为 Windows 11**（Win10 不做承诺、只验证不会崩不会坏，见 ADR-0007 决策 8）。
- **整屏缩放**：仅 Windows 11 24H2（build 26100.8038+）/ Windows 11 26H1；能力不满足时**先降级为单窗口舞台 Plan B**（只放大前台窗口，spike 已跑通），再降级为局部放大镜 + 聚光/标注。
- **控制面**：Electron + TypeScript + React（Vite），负责托盘、窗口、设置、浮动工具条、标注交互与界面、i18n。
- **热路径**：单一 Rust 原生 sidecar（`windows` crate / D3D11 / DirectComposition / Windows.Graphics.Capture；`windows-capture` crate 作为候选项评估），负责全局输入钩子、按键驱动的整屏缩放状态机（按住鼠标侧键放大、松开复位）、屏幕捕获、视觉跟踪、D3D11 合成、置顶点击穿透覆盖层、`WC_MAGNIFIER` 局部放大镜。
- **进程间通信**：Electron 与 sidecar 通过本机命名管道 IPC，目标往返延迟 ≤5ms。
- **输出方式**：透明置顶覆盖层叠在真实桌面之上；会议软件共享“整个屏幕”即可看到全部效果。共享单个窗口时覆盖层不会出现。
- **数据与隐私**：纯本地单机、离线可用、无账号、无后端、无遥测。
- **界面语言**：简体中文（文案集中管理，预留 i18n 结构）。
- **交付形态**：Windows x64 安装包（NSIS）+ 便携版；首版无自动更新、无代码签名。

## 仓库结构

```text
GuideSense/
├─ AGENTS.md                    # 协作入口：文档路由、红线、命令、oil-dev 开发约定
├─ docs/
│  ├─ 01-产品需求文档.md
│  ├─ 02-架构设计.md
│  ├─ 03-路线图.md
│  ├─ 04-进度记录.md
│  ├─ 05-界面设计规范.md
│  ├─ 决策记录/                 # ADR-0001 ~ ADR-0007（中文名）
│  └─ 归档/                     # M1开工引导.md、进度记录-2026-12-22至28.md
├─ src/                         # Electron 控制面（pnpm workspace）
│  ├─ main/                     # 主进程：生命周期、托盘、窗口、设置、标注模型、sidecar 监督
│  ├─ preload/                  # 类型化 contextBridge（esbuild 单文件打包）
│  ├─ renderer/{overlay,toolbar,settings}/  # 三页 React 渲染层 + raycast.css/apple.css
│  └─ shared/                   # 共享类型、常量、文案键、协议生成物（generated/ 勿手改）
├─ native/                      # Rust sidecar（Cargo workspace）
│  └─ crates/{gs-protocol,gs-win,gs-sidecar}/
├─ spikes/stage0/               # 阶段 0 spike（冻结存档，结论见 RESULTS.md）
├─ tests/{unit,integration}/    # TS 单元与活体集成用例
├─ scripts/                     # dev / build-preload / gen-protocol / check-protocol
└─ results/, logs/              # 性能数据与运行日志（视需要）
```

各子目录职责与边界见对应目录下的 `README.md` 与 `docs/02-架构设计.md` 第 16 节。

## 开发环境现状

| 工具 | 状态 |
| --- | --- |
| Node.js | 已安装 v24.14.1 |
| npm | 已安装 11.11.0 |
| pnpm | **已安装 12.31.0**（corepack shim 落 `%LOCALAPPDATA%\pnpm-shim`，不在默认 PATH；每个新 shell 需前置该目录，`scripts/dev.mjs` 已自动注入子进程 PATH）。根 `package.json` 用 `packageManager` 钉住 |
| Electron | **已安装 33.2.0** 进 `node_modules`（pnpm 12 需 `pnpm approve-builds electron esbuild` 才会落 `dist/electron.exe`；`allowBuilds` 已写入 `pnpm-workspace.yaml`）。主进程必须 `tsc` 预编译（内置 Node 20.18.0） |
| `windows` crate | spike 实测版本 **0.101.0**（`spikes/stage0/Cargo.toml`）；M1 基线沿用 |
| Git | 已安装 2.54 |
| Rust（stable-msvc） | 已安装 1.100.1（默认工具链），位于 `D:\DevTools\Rust`（`RUSTUP_HOME` / `CARGO_HOME` 已持久化到用户级环境变量） |
| Rust（stable-gnu） | 已安装 1.100.1（`--profile minimal`）；阶段 0 spike 与早期开发临时使用（见 [ADR-0005](docs/决策记录/ADR-0005-阶段0-GNU工具链回退.md)） |
| Cargo | 已配置 USTC sparse 镜像（`D:\DevTools\Rust\cargo\config.toml`）；本机拉取依赖需设置 `NO_PROXY=mirrors.ustc.edu.cn` 绕过失效的 `127.0.0.1` 代理 |
| MSVC Build Tools（C++ 工具链） | **未安装**；bootstrapper 已下载到 `D:\DevTools\VS2022\vs_BuildTools.exe`，受微软 CDN 下载速度阻塞；仍为最终发布基线 |

控制面依赖已安装（pnpm 12.31.0 / Electron 33.2.0 / esbuild / TypeScript / Vitest），根 `package.json` 提供 `dev`/`build`/`build:sidecar`/`build:preload`/`gen:protocol`/`check:protocol`/`typecheck`/`test`；`native/` 为 Cargo workspace（GNU 工具链由 `rust-toolchain.toml` 钉住，MSVC 安装后删除并复测）。阶段 0 spike 代码位于 `spikes/stage0/`（冻结存档，不进入产品构建）。当前任务与门禁见 [docs/04-进度记录.md](docs/04-进度记录.md)「当前状态速览」与 [docs/03-路线图.md](docs/03-路线图.md)；协作约定与快测/重测分层见 [AGENTS.md](AGENTS.md)。

## 许可证

本项目基于 [MIT License](LICENSE) 开源，版权归 GuideSense contributors 所有（2026）。
