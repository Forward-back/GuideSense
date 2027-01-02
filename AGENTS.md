# AGENTS.md — GuideSense 协作入口

GuideSense 是面向知识型讲解者的 Windows 11 桌面实时演示增强工具（Electron + TypeScript 控制面 + Rust sidecar 热路径，命名管道 `GSIP/v1`）。本文件只做路由：按任务读对应规范，细则以各文档为准，不在此重复抄写。

## 1. 核心目录与按任务规范路由

| 路径 | 职责 |
| --- | --- |
| `src/main/` | Electron 主进程：生命周期、托盘、窗口（`window-factory.ts`）、IPC（`ipc.ts`）、全局快捷键（`hotkeys.ts`）、设置、标注模型、sidecar 管理（`sidecar/`） |
| `src/preload/` | 预加载桥（经 `scripts/build-preload.mjs` esbuild 打包为单文件，配合 `sandbox:true`） |
| `src/renderer/` | 三页界面：`overlay`（标注覆盖层）、`toolbar`（浮动工具条）、`settings`；公共样式 `raycast.css` / `apple.css` |
| `src/shared/` | 共享类型与常量；协议生成物在 `src/shared/src/protocol/generated/`（**勿手改**） |
| `native/crates/` | Cargo workspace：`gs-sidecar`（可执行、热路径编排、`input.rs` 鼠标钩子）、`gs-protocol`（协议单一真相源）、`gs-win`（WGC/D3D11/放大镜/跟踪内核/窗口层/管道） |
| `tests/`、`src/main/test/` | TS 单测与活体集成（vitest）；Rust 单测与产品代码同 crate |
| `scripts/` | `dev.mjs`、`build-preload.mjs`、`gen-protocol.mjs`、`check-protocol.mjs`（说明见 `scripts/README.md`） |
| `docs/`、`spikes/stage0/` | 中文结构化文档见下表；spike 存档（只读） |

按任务先读：

| 任务 | 先读 |
| --- | --- |
| 需求、FR 编号、验收脚本 A1–A14 | `docs/01-产品需求文档.md` |
| 职责边界、窗口与 Z 序、状态机、IPC、线程模型、实现现状 | `docs/02-架构设计.md`（先看 §1.1 现状/目标双口径表） |
| 里程碑、剩余待办、阶段 2 | `docs/03-路线图.md` |
| 当前进度、未验证清单、当日结论 | `docs/04-进度记录.md`（12-22~12-28 条目在 `docs/归档/进度记录-2026-12-22至28.md`） |
| UI 视觉令牌、材质、动效、FR-15 标注态交互 | `docs/05-界面设计规范.md` |
| 历史决策与理由 | `docs/决策记录/ADR-0001` ~ `ADR-0007`（中文文件名） |
| 测试分层与门禁 | `tests/README.md` |
| 阶段 0 spike 结论 | `spikes/stage0/RESULTS.md`；M1 开工命令清单为历史存档 `docs/归档/M1开工引导.md` |

旧名对照（历史引用时识别）：PRD → `01-产品需求文档`，ARCHITECTURE → `02-架构设计`，ROADMAP → `03-路线图`，PROGRESS → `04-进度记录`，DESIGN-UI → `05-界面设计规范`，`docs/decisions/` → `docs/决策记录/`，`docs/M1-bootstrap.md` → `docs/归档/M1开工引导.md`。

## 2. 全局协作与发布红线

- **禁止**：强推（`--force` / `--force-with-lease`）、`git push --delete`、`git reset --hard`、`git clean`、写或删仓库外路径、修改全局 Git 配置。
- **分支**：当前工作分支 `m1/skeleton`，里程碑收口才合入 `main`；不直接推 `main`。agent 可自行提交并普通快推（ADR-0007 决策 5，2026-12-29 修订）；系统级安装（如 MSVC Build Tools）与不可逆动作先征得 owner 同意。
- **协议单一真相源**：消息/枚举/错误码定义权在 `native/crates/gs-protocol`；改协议后跑 `corepack pnpm gen:protocol` 并提交 `src/shared/src/protocol/generated/` 生成物；`corepack pnpm check:protocol` 必须无漂移。
- **安全基线**：保持 renderer 沙箱（`sandbox:true`、`contextIsolation`），不关安全开关绕过测试；不引入网络功能、遥测或 AGPL 代码；日志不落屏幕内容与标注内容。
- **文档**：使用结构化中文文件名；新常驻文档放 `docs/`，决策记录放 `docs/决策记录/`，过期过程快照移入 `docs/归档/`；常驻文档只写可核对的事实，改代码导致文档过期时同步修订；边界/架构等需取舍的问题先用问答卡向 owner 确认，再把结论记入 `docs/04-进度记录.md` 并同步对应规范文档。
- **实现口径**：`docs/02-架构设计.md` 为「现状 + 目标」双口径——写代码前确认目标条目是否已实现；未实现的不要假定存在。
- **验证诚实**：UIA invoke、单测、OS 探针不能替代真机鼠标与肉眼项（见 `docs/04-进度记录.md` 验证盲区）；未验证的写入未验证清单，不写成已通过。
- **性能优先当真**：报「卡顿/掉帧/CPU 高」按 bug 对待，先量再判——**先查构建档位与运行环境，再怀疑算法**；性能结论必须有 release 档实测数支撑，无实测不得写「达标」（细则见下方 oil-dev「性能」两条，教训出处 2027-01-02 批 5C：dev 跑 debug 档导致聚光/放大镜假性 479% 超预算）。
- 编码中途按下方 oil-dev 跑快测；收尾或合并前跑一次门禁。

## 3. 常用入口命令

pnpm 由 corepack 提供，shim 在 `%LOCALAPPDATA%\pnpm-shim`，新 shell 若找不到 `pnpm` 先执行 `$env:PATH="$env:LOCALAPPDATA\pnpm-shim;"+$env:PATH`（`scripts/dev.mjs` 已为子进程注入）。Rust 工具链由 `rust-toolchain.toml` 钉在 GNU，**不要**加 `--target`。

```text
corepack pnpm dev                # 开发编排：Electron + Vite + sidecar（main 日志需 ELECTRON_ENABLE_LOGGING=1）
corepack pnpm typecheck          # tsc -b
corepack pnpm test               # vitest run（默认跳过活体集成）
corepack pnpm build              # tsc -b + build-preload
corepack pnpm build:sidecar      # cargo build -p gs-sidecar（活体集成前需先跑）
corepack pnpm gen:protocol       # ts-rs 生成 TS 协议类型
corepack pnpm check:protocol     # 协议生成物陈旧检查
cargo test --manifest-path native/Cargo.toml --workspace
```

## 开发约定（oil-dev）

- 快测：`corepack pnpm exec vitest run {target}`；`cargo test --manifest-path native/Cargo.toml -p {crate}`
- 重测：`GS_RUN_INTEGRATION=1 corepack pnpm test`（先 `corepack pnpm build:sidecar`）；`cargo test --manifest-path native/Cargo.toml --workspace -- --ignored`（手工性能/烟雾用例）
- 门禁：`corepack pnpm typecheck`、`corepack pnpm check:protocol`、`corepack pnpm test`、`cargo test --manifest-path native/Cargo.toml --workspace`、`corepack pnpm build`（改 renderer 时另跑 `overlay`/`toolbar`/`settings` 三页 `build`）
- 提交前审查：门禁全绿后、提交前跑一次 OCR——`ocr review --audience agent -b "<本批背景与约束>" --output results/review/ocr-<批次号>.txt`，逐条核实发现（分「已复现 / 存疑」），高/中危落地并补回归测后再提交；纯文档批次可跳过。
- 性能取数：逐帧/像素热路径的数值一律在 **release 档** 取——`cargo test --manifest-path native/Cargo.toml -p gs-win --release --lib bench -- --ignored --nocapture`（现有基准 `native/crates/gs-win/src/spotmask_tests.rs:bench_fullscreen_paint`）。debug 档慢约 **50×**（同帧遮罩 1080p：debug 76718µs vs release 1549µs），debug 数值一律不得作判据；dev 默认已是 release（`scripts/dev.mjs`，`GS_SIDECAR_DEBUG=1` 才回 debug），报数前先确认运行中的档位在日志里对得上。
- 性能先估后写：新增或改动像素/逐帧路径前，先按 **1080p 与 4K 两档**估算单帧 µs 与整幅上传的内存带宽（`UpdateLayeredWindow` = 全屏幅面 × 提交频率），对照 16ms/33ms 预算给出数字；每批真机目视验收必须附 sidecar CPU 实测（PRD 门槛 ≤8% 全机）与环境（档位/分辨率/系统缩放/显卡），采样法见 `docs/批次报告/批5C-真机目视操作卡.md` §5。静止态采到的数不能当满载数；没采到就写未验证清单。
- 高风险：`native/crates/**`、`src/main/src/sidecar/**`、`src/main/src/ipc.ts`、`src/main/src/hotkeys.ts`、`src/main/src/window-factory.ts`、`scripts/**`
- 禁改：`src/shared/src/protocol/generated/`、`spikes/stage0/`
- 重构建：`native/`、`src/renderer/`
- 文件上限：`500`
