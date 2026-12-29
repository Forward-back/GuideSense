# GuideSense

GuideSense 是一款面向知识型讲解者（教师/培训师、产品经理、技术分享者）的 Windows 桌面实时演示增强工具，用于提升鼠标感知力，并提供锚定在展示内容上的实时标注。

## 当前状态

需求对齐与 MVP 设计决策对齐已完成（2026-12-26）。**2026-12-28 M1 工程骨架落地，2026-12-29 M1 收口**（分支 `m1/skeleton`）：pnpm workspace 六包 + `native/` Cargo workspace 三 crate（`gs-protocol` / `gs-win` / `gs-sidecar`）+ ts-rs 生成链 + 分层测试骨架 + Electron 三窗口与托盘 + `GSIP/v1` 握手。sidecar 管道 I/O 已按 `docs/ARCHITECTURE.md` §9.2.0 改为 **overlapped 单 IO 线程泵**（`gs-win::pipe::Pump`，心跳与驱动帧经 `PumpWriter` 入队，其它线程不直写句柄），进程级握手/心跳/命令往返/shutdown 集成全部转绿。`pnpm typecheck` / `GS_RUN_INTEGRATION=1 pnpm test`（45/45）/ `cargo build --workspace` / `cargo test --workspace`（44/44）全绿；`pnpm dev` 首起实测通过（sidecar 连接稳定无重启、退出零孤儿，见 `docs/PROGRESS.md` 2026-12-29 收口节）。**2026-12-29 P1 迁移波（ADR-0007 决策 4）已落地**：spike 的放大镜（lens）、模板跟踪（track）、WGC 捕获管线与 D3D11 舞台（capture/stage）迁入 `gs-win`，`gs-sidecar` 完成 M1.5 捕获接线——`capture` 能力位改由启动探测动态填充，`zoom.enabled.set` 驱动舞台线程（会话懒建 / IDLE 零帧率 / 毁会话保设备），真机 e2e 首帧三轮实测 124.6/149.6/135.6ms（预算 ≤150ms）。业务闭环仍属 M2：真实鼠标输入进缩放状态机、舞台内容合成与光标绘制、跟踪接入标注生命周期（见 `docs/PROGRESS.md` 2026-12-29 P1 迁移波节）。

- 已落地：PRD（v0.3）、架构设计（v0.4）、路线图（v0.3）、7 份架构决策记录（ADR）、MIT 许可证、目录骨架、M1 开工引导（[docs/M1-bootstrap.md](docs/M1-bootstrap.md)）；Rust 双工具链（`stable-msvc` 为 rustup 默认但缺 `link.exe`，`stable-gnu` 实际可用并由仓库根 `rust-toolchain.toml` 钉住，见 [ADR-0005](docs/decisions/ADR-0005-stage0-gnu-toolchain-fallback.md)）；阶段 0 两轮 spike 及其数据（`spikes/stage0/`，结论见 [spikes/stage0/RESULTS.md](spikes/stage0/RESULTS.md)）。
- spike 结论：`info`、`capture-probe`、`lens-demo`、`overlay-demo`、`window-capture-demo`、S-6（缩放数学）、S-7（IPC/崩溃恢复）、S-8（标注跟踪）通过；S-1 窗口排除列表在本机 build `10.0.26100.6725` 上不可用（低于 `26100.8038`），整屏舞台改为按能力门控实现、发布前在满足条件的环境补端到端实测，**能力不满足时的 Plan B（单窗口舞台）已跑通并定为首选降级路线**（[ADR-0007](docs/decisions/ADR-0007-m1-boundary-alignment.md) 决策 2）；S-9（透明覆盖层 IME 与焦点）部分通过，真实中文 IME 输入与底层焦点还原待人工验证。
- 分支状态：两轮 spike 已按 [ADR-0006](docs/decisions/ADR-0006-mvp-engineering-alignment.md) 决策 5 以 `git merge --no-ff spike/stage0` 并回 `main`（合并提交 `cb26967`，`origin/main` 已快进到该提交，`spike/stage0` 本地与远端均已删除）。当前工作分支 `m1/skeleton`，关键提交链（其余为 docs 回填提交）：`6dcc232 feat(m1)`（骨架）、`661b5b0 feat(m1)`（overlapped 单 IO 线程泵与控制面 ack 修复，M1 收口）、`075cc41 feat(p1)`（spike lens/track/capture/stage 迁入 gs-win）、`3171dea feat(m1.5)`（P1 迁移波收口：sidecar 捕获接线、泵推送 P0 修复、性能基线与文档同步）、`d77e4bf fix(m1.5)`（OCR 两轮评审修复批次：舞台世代闸门与几何原点、朝向核验、track 恢复语义、FFI 窄边界；验证与挂账见 PROGRESS 同日节）。2026-12-29 起 push 分工改为 **agent 提交并 push**（普通快推；见 ADR-0007 修订记录）。
- 第二轮边界对齐（2026-12-28，[ADR-0007](docs/decisions/ADR-0007-m1-boundary-alignment.md)）已定案 8 项：缩放态标注由 sidecar 舞台合成绘制、S-1 失败改走单窗口舞台 Plan B、捕获会话懒建（首帧 ≤150ms）、spike 代码迁移后目录冻结、**开工命令由 agent 直接执行**、协议与配置 payload 细则、分层测试（自动化门 vs 手工清单）、支持面 Windows 11 x64 与 NSIS per-user 安装。
- 未开始：MVP 业务功能闭环（真实输入驱动的整屏缩放、局部放大镜接线、光标特效、标注与跟踪集成）、打包配置（rebuild/builder 推迟到 M4）。控制面依赖已安装（pnpm 12.31.0 经 corepack；Electron 33.2.0 等，取值全表见 `docs/M1-bootstrap.md` §11）。下一步见 [docs/PROGRESS.md](docs/PROGRESS.md) 2026-12-29 收口节的「下一步」：open-code-review 全量 diff、M2 真实输入与合成层、泵契约 ADR 化、owner 人工验收与 MSVC 安装窗口。
- 仍受阻塞：MSVC Build Tools 安装（微软 CDN 国内节点下载仅约 3.2 KB/s）与 MSVC 最小链接验证；S-2 会议共享可见性、S-3 真实端到端延迟、S-4 提权窗口、S-5 真实双屏/混合 DPI 需要补测环境。

## 文档索引

| 文档 | 内容 |
| --- | --- |
| [docs/PRD.md](docs/PRD.md) | 产品需求文档（v0.3）：定位、用户与场景、功能与非功能需求、MVP 验收脚本、开放问题 |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | 架构设计（v0.4）：进程职责、窗口与 Z 序、坐标与 DPI、捕获与跟踪、状态机、IPC 与协议真相源、遮挡门控、降级、性能、测试分层、spike 清单与实测结论 |
| [docs/ROADMAP.md](docs/ROADMAP.md) | 路线图（v0.3）：阶段 0 spike 状态、阶段 0 出口条件、MVP v0.1 功能清单与里程碑、二阶段四类优先级、未来项、明确不做/待评估项 |
| [docs/PROGRESS.md](docs/PROGRESS.md) | 进度记录：工具链安装与阻塞复测、GNU 工具链回退、两轮阶段 0 spike 结果、P0 与 MVP 设计决策对齐、开工前工程落地决策、下一步 |
| [docs/M1-bootstrap.md](docs/M1-bootstrap.md) | M1 开工引导（v0.2）：环境基线、文档提交、并回 spike 分支、pnpm/Cargo 骨架、ts-rs 生成链、分层测试骨架、MSVC 并行安装、一次性验证与失败排查（命令由 agent 执行） |
| [spikes/stage0/RESULTS.md](spikes/stage0/RESULTS.md) | 阶段 0 spike 实测数据：环境、命令、输出、结论与限制（`main` 上为第一轮第 1–8 节；第二轮第 9 节在 `spike/stage0` 分支） |
| [docs/decisions/ADR-0001-scope-live-local-windows.md](docs/decisions/ADR-0001-scope-live-local-windows.md) | ADR：首版范围——现场实时、Windows 10/11、本地单机、知识型讲解者 |
| [docs/decisions/ADR-0002-annotation-tracking-lifecycle.md](docs/decisions/ADR-0002-annotation-tracking-lifecycle.md) | ADR：通用屏幕视觉跟踪锚定与标注生命周期 |
| [docs/decisions/ADR-0003-tech-framework-electron-rust-sidecar.md](docs/decisions/ADR-0003-tech-framework-electron-rust-sidecar.md) | ADR：Electron 控制面 + Rust sidecar 热路径，及 Win11 24H2+ 镜像合成路线 |
| [docs/decisions/ADR-0004-overlay-output-and-degradation.md](docs/decisions/ADR-0004-overlay-output-and-degradation.md) | ADR：置顶覆盖层输出、整屏共享与降级策略 |
| [docs/decisions/ADR-0005-stage0-gnu-toolchain-fallback.md](docs/decisions/ADR-0005-stage0-gnu-toolchain-fallback.md) | ADR：阶段 0 临时使用 GNU 工具链、MSVC 仍为最终发布基线 |
| [docs/decisions/ADR-0006-mvp-engineering-alignment.md](docs/decisions/ADR-0006-mvp-engineering-alignment.md) | ADR：MVP 开工前工程落地对齐——遮挡前台门控、协议单一真相源、崩溃语义、舞台能力门控、仓库与构建链、版本基线 |
| [docs/decisions/ADR-0007-m1-boundary-alignment.md](docs/decisions/ADR-0007-m1-boundary-alignment.md) | ADR：M1 开工第二轮边界对齐——缩放态绘制归属、舞台 Plan B、会话生命周期、spike 代码迁移、执行分工（2026-12-29 修订：agent 提交并 push）、协议与配置 payload、测试分层、支持面与安装形态 |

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
├─ .gitignore
├─ LICENSE
├─ README.md
├─ package.json                 # 仅元数据，无依赖/脚本/构建配置
├─ docs/
│  ├─ PRD.md
│  ├─ ARCHITECTURE.md
│  ├─ ROADMAP.md
│  ├─ PROGRESS.md
│  ├─ M1-bootstrap.md           # 开工命令清单与失败排查（agent 执行）
│  └─ decisions/
│     ├─ ADR-0001-scope-live-local-windows.md
│     ├─ ADR-0002-annotation-tracking-lifecycle.md
│     ├─ ADR-0003-tech-framework-electron-rust-sidecar.md
│     ├─ ADR-0004-overlay-output-and-degradation.md
│     ├─ ADR-0005-stage0-gnu-toolchain-fallback.md
│     ├─ ADR-0006-mvp-engineering-alignment.md
│     └─ ADR-0007-m1-boundary-alignment.md
├─ spikes/
│  └─ stage0/                   # 阶段 0 技术 spike（Cargo 项目，GNU 工具链；第二轮在 spike/stage0 分支）
│     ├─ Cargo.toml
│     ├─ README.md              # 子命令用法与构建方式
│     └─ RESULTS.md             # 实测数据、结论与限制
├─ src/                         # Electron 控制面（TypeScript，占位）
│  ├─ README.md
│  ├─ main/                     # Electron 主进程
│  ├─ preload/                  # 预加载脚本与类型化桥接
│  ├─ renderer/                 # 渲染进程（React）
│  │  ├─ README.md
│  │  ├─ overlay/README.md      # 标注覆盖层
│  │  ├─ toolbar/README.md      # 浮动工具条
│  │  └─ settings/README.md     # 设置窗口
│  └─ shared/README.md          # 共享类型、协议定义、常量、文案键
├─ native/README.md             # Rust sidecar（热路径）
├─ tests/README.md              # 测试策略与用例目录
└─ scripts/README.md            # 开发、构建、打包脚本
```

各子目录的职责、边界与后续实现要点见对应目录下的 `README.md`。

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
| Rust（stable-gnu） | 已安装 1.100.1（`--profile minimal`）；阶段 0 spike 与早期开发临时使用（见 [ADR-0005](docs/decisions/ADR-0005-stage0-gnu-toolchain-fallback.md)） |
| Cargo | 已配置 USTC sparse 镜像（`D:\DevTools\Rust\cargo\config.toml`）；本机拉取依赖需设置 `NO_PROXY=mirrors.ustc.edu.cn` 绕过失效的 `127.0.0.1` 代理 |
| MSVC Build Tools（C++ 工具链） | **未安装**；bootstrapper 已下载到 `D:\DevTools\VS2022\vs_BuildTools.exe`，受微软 CDN 下载速度阻塞；仍为最终发布基线 |

当前控制面仓库没有安装任何依赖，也没有构建脚本；阶段 0 spike 代码位于 `spikes/stage0/`（独立的 Cargo 项目，使用 GNU 工具链构建，不进入产品构建）。进度、阻塞复测数据与下一步见 `docs/PROGRESS.md`；开工命令按 `docs/M1-bootstrap.md` 逐节执行（文档提交 → `merge --no-ff spike/stage0` 并回 → `m1/skeleton` → pnpm/Cargo 骨架 → ts-rs 生成链 → MSVC 并行安装）。实现顺序：在 GNU 工具链下继续 MVP v0.1 编码（整屏舞台按能力门控），MSVC Build Tools 安装与 MSVC 最小链接验证列为 M1 并行任务，通过后切回 MSVC 基线并复验阶段 0 结论。

## 许可证

本项目基于 [MIT License](LICENSE) 开源，版权归 GuideSense contributors 所有（2026）。
