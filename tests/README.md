# tests/ —— 测试策略与用例目录

## 目录职责

存放 GuideSense 的自动化测试与测试资产，覆盖四个层次：

1. **单元测试**：TypeScript 控制面（标注模型与撤销/重做、设置存储、坐标换算、文案键完整性）与 Rust sidecar（缩放状态机、锚点生命周期状态机、ROI 计算、IPC 编解码）。
2. **集成测试**：Electron main ↔ sidecar 命名管道握手与消息往返、崩溃重启流程、配置文件读写与损坏回退、能力探测与降级判定。
3. **界面与交互测试**：标注覆盖层（绘制、文字输入、穿透/标注态切换）、工具条、设置窗口（候选方案：Playwright / Electron 自动化驱动）。
4. **跟踪质量与性能测试**：锚点跟踪精度测试集（浏览器、PDF、PPT、Word、IDE 等场景下的滚动、窗口移动、轻微缩放、切换标签页、动态内容）；性能基线（帧率、延迟、空闲 CPU）。

此外维护 `docs/PRD.md` 第 7 章 MVP 验收脚本（A1–A14）的执行清单与结果记录。

## 边界

- 测试不随产品发布。
- 测试不要求管理员权限，不访问网络，不依赖真实用户数据；测试素材使用自制或公开无敏感内容的文档/网页。
- 不包含 AGPL 项目的代码或素材（仅可在文档中引用其公开思路）。
- 测试框架已定（ADR-0007 决策 7）：TS 侧 **vitest**、Rust 侧 **`cargo test`**，已接入根脚本：`pnpm test` 跑 vitest；Rust 侧 `cargo test --manifest-path native/Cargo.toml --workspace`（工具链由仓库根 `rust-toolchain.toml` 钉 GNU，**不要**加 `--target`，见 `docs/M1-bootstrap.md` 10.2.1）。

## 当前状态

**M1 骨架已在（分支 `m1/skeleton`，2026-12-28）**：`vitest 5.1.2` + `vitest.config.ts`，`tests/unit/i18n.test.ts`（文案键完整性）、`tests/integration/sidecar.test.ts`（活体 sidecar 握手/命令/退出，默认跳过）；控制面单测另置于 `src/main/test/`（`frames`、`settings`、`annotationHistory`）。Rust 侧单测与产品代码同 crate：`gs-protocol` 15、`gs-win` 25（含管道互卡复现）、`gs-sidecar` lib 2 + `native/crates/gs-sidecar/tests/pipe_ipc.rs`。当前门：`pnpm typecheck` / `pnpm test` / `cargo build` / `cargo test --workspace` 全绿；**`GS_RUN_INTEGRATION=1 pnpm test` 未绿**（3 failed，管道同步 I/O 互卡所致，见下）。

## 两条刻意挂起的用例（overlapped 泵落地的回归门）

命名管道同一实例上，挂起的同步 `ReadFile` 会把并发同步 `WriteFile` 卡死（实测：写线程既不返回 Ok 也不返回 Err；`DuplicateHandle` 的第二个句柄同样无效 —— 约束见 `docs/ARCHITECTURE.md` §9.2.0）。当前 `serve_conn` 仍是同步多线程版本，所以：

- `native/crates/gs-win/src/pipe.rs` → `pipe::tests::concurrent_read_write_same_pipe`：`#[ignore]`，跑它是复现根因（**红是预期**）。
  `cargo test --manifest-path native/Cargo.toml -p gs-win --lib -- --ignored`
- `native/crates/gs-sidecar/tests/pipe_ipc.rs` → `pipe_full_lifecycle`：`#[ignore]`，不 ignore 时它不失败而是**挂起**（心跳抢 `tx` 锁后卡进 `WriteFile`，`serve_conn` 的 `join()` 永不返回）。
  `cargo test --manifest-path native/Cargo.toml -p gs-sidecar --test pipe_ipc -- --ignored --nocapture`

二者用 `#[ignore]` 而非删除或放宽断言，是为了让 `cargo test --workspace` 立即可当门禁。**overlapped 泵落地后必须去掉这两个 `#[ignore]` 并让它们转绿**，且 `pipe_full_lifecycle` 需补「≥2 个 `seq > 0` 且无 `reply_to` 的 health 帧到达客户端」+ shutdown ack + 线程/进程回收断言；同一提交里 TS 侧 `$env:GS_RUN_INTEGRATION = "1"; pnpm test` 必须一起转绿。

活体集成门：`$env:GS_RUN_INTEGRATION = "1"; pnpm test`（拉起 `native/target/debug/gs-sidecar.exe`；exe 不存在时用例自行跳过，先跑 `pnpm build:sidecar`）。

## 后续实现要点

- 建议目录：`tests/unit/`、`tests/integration/`、`tests/e2e/`、`tests/tracking/`（测试素材与指标）、`tests/perf/`、`tests/acceptance/`（PRD 演示脚本清单）。
- 单元测试候选工具：TypeScript 侧 vitest 等；Rust 侧使用 `cargo test`；引入前确认许可证与 MIT 兼容。
- 跟踪质量测试以 spike S-8 定标的指标为基准：位置偏差容差（建议 ≤24 逻辑像素）、失配淡出约 300ms、恢复宽限期约 300ms、淡出动画 150–250ms；记录每种场景的通过率。
- 故障注入用例：强制结束 sidecar、挂起 sidecar、结束主进程、钩子失效、配置文件损坏、捕获会话丢失；验证无残留窗口/钩子/卡键与重启恢复。
- 性能测试在基线硬件（主流核显办公本、16GB、1080p/2K 60Hz）上记录帧率、附加延迟、局部特效延迟、IPC 延迟与空闲 CPU。
- 验收测试记录 A1–A14 的逐步结果（含降级机与双屏/混合 DPI 环境）。

## 自动化门与手工清单（2026-12-28 已定，ADR-0007 决策 7）

**进自动化门（改动即跑，失败即阻塞）**：

1. Rust 纯函数单测（与产品代码同 crate）：视图变换、坐标与 DPI 换算、弹簧参数、缩放状态机、锚点匹配算法。
2. TS 单元（vitest）：设置 schema 与迁移、标注对象模型与撤销/重做栈、文案键完整性。
3. 少量进程级集成：拉起真实 `gs-sidecar.exe` 验证 `GSIP/v1` 握手、心跳、断线重连与命令重放、`config.update` 全量快照往返、**标注绘制权来回切换**（进出放大 20 次，断言无两层同绘、快照 `seq` 单调）。

**不进自动化门，作为手工清单记在 `docs/PROGRESS.md`**：golden 图像比对、会议软件可见性矩阵（腾讯会议/钉钉/飞书/Zoom/Teams）、真实中文 IME 长句与候选词、双屏混合 DPI 手动矩阵、端到端帧时间回归。理由：这些项依赖人工观察或多设备环境，写成断言的维护成本高于收益；但它们仍是 M2/M4/M5 的退出条件。

跟踪质量测试复用 spike 夹具：`spikes/stage0/src/track_probe.rs` 的场景生成（滚动、遮挡、窗口移动、DPI 变化）迁入 `gs-win` 后作为单测夹具（ADR-0007 决策 4）。
