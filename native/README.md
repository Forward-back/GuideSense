# native/ —— Rust sidecar（热路径）

## 目录职责

Rust 原生 sidecar 源码目录，承载 GuideSense 的全部实时热路径能力（单一进程）：

- 全局输入钩子：键盘、鼠标、滚轮低级钩子；快捷键、鼠标侧键按下/释放（默认 `XBUTTON2` 触发整屏缩放）、临时穿透键状态识别。MVP 不做点击聚类、双击、停留等自动启发式。
- 整屏缩放状态机：按键驱动的 `IDLE → ZOOM_IN → HOLD → ZOOM_OUT → IDLE`（按住侧键放大、松开复位），含倍率插值、光标补偿映射与舞台能力探测。
- 屏幕捕获：舞台捕获（演示屏整屏 `CreateForMonitor` + 排除自身窗口；spike S-1 判定不成立时改用前台窗口 `CreateForWindow` 的**单窗口舞台 Plan B**，见 ADR-0007 决策 2）与跟踪捕获源（前台窗口内容）。**会话按视图状态懒建**：进入 `ZOOM_IN` 才创建捕获会话，回到 `IDLE` 释放；D3D11 设备与纹理池在整屏缩放功能开启后常驻（ADR-0007 决策 3）。
- 视觉跟踪：锚点模板提取、搜索 ROI 自适应、模板匹配、置信度与滞回、生命周期状态机。
- D3D11 合成：舞台窗口的缩放/平移镜像合成（DirectComposition）、聚光/高亮环/波纹等光标特效层，以及**倍率 >1.0x 时的标注矢量绘制**（与镜像共用同一视图变换与同一 `Present`；标注对象模型仍在 Electron 控制面，几何经 `annotation.render.sync` 快照下发，见 ADR-0007 决策 1）。
- 置顶、分层、点击穿透、不激活的覆盖层窗口（舞台窗口、光标特效层）。
- `WC_MAGNIFIER` 局部放大镜。
- 本机命名管道 IPC 服务端：握手、命令处理、逐帧批量事件推送、能力上报与降级事件。
- 能力探测与降级：系统版本/接口探测、运行时失败处理。

## 边界

- 不创建任何业务界面（无菜单、面板、设置或文案）；界面属于 Electron 控制面。缩放态绘制标注矢量属于合成职责，不改变“标注对象模型只在控制面”的边界。
- 不与网络通信；不将捕获帧、模板、屏幕内容或按键内容写入磁盘或日志。
- 不持久化设置；配置由 Electron 经 IPC 下发。
- 不复制 Recordly 或任何 AGPL 代码；只按公开文档与思路独立实现。
- 与 Electron 之间只通过命名管道 JSON/二进制协议交互，协议定义与 `src/shared/` 保持同步。

## 当前状态

**M1 骨架已在（分支 `m1/skeleton`，2026-12-28）**：`native/Cargo.toml` 为 workspace，含 `crates/gs-protocol`（帧编解码、`consts.rs` 常量真相源、`handshake`、`kind` 方向门、`#[derive(TS)]` 消息类型 + `--bin gen-ts`）、`crates/gs-win`（管道、钩子、覆盖层窗口、DPI、放大镜、视图/状态机、弹簧）、`crates/gs-sidecar`（`main.rs` + `server.rs` 连接服务）。阶段 0 的 spike 原型仍在仓库根目录 `spikes/stage0/`（Cargo 包 `guidesense-stage0-spike`，不进入产品构建，已冻结为结论存档）。

注意分支位置：`main` 上只有一轮 spike 的 `info` / `capture-probe` / `lens-demo` / `overlay-demo` / `window-capture-demo`（`src/` 下 8 个 `.rs` 文件与 `RESULTS.md` 第 1–8 节）；第二轮的 `zoom-math`（S-6）、`track-probe`（S-8）、`ipc-bench`（S-7）、`overlay-window`、`plan-b-per-window-zoom`、`ime-spike/`（S-9）与 `RESULTS.md` 第 9 节在 `spike/stage0` 分支（提交 `2593ac6`，已推送 origin，**尚未合并进 `main`**）。并回方式为 `git merge --no-ff spike/stage0`（两分支自 `2f16877` 分叉，`--ff-only` 不可行），详见 `docs/PROGRESS.md` 2026-12-28 一节与 ADR-0006 决策 5。

**spike 代码按“迁移改造”进入本目录**（ADR-0007 决策 4）：`lens-demo` → `gs-win` 放大镜模块；`track-probe` 的匹配内核与场景生成 → `gs-win` 跟踪模块与单测夹具；`overlay-window` / `ime-spike` 的窗口样式、穿透与焦点还原 → `gs-win` 窗口层与 Electron 覆盖层；`zoom-math` → 视图状态机；`ipc-bench` → `gs-protocol` 帧编码与基准；`plan-b-per-window-zoom` → 舞台 Plan B。迁移落地后删除 spike 内的重复实现入口，`spikes/stage0/` 冻结为结论存档；**产品构建不依赖 `spikes/` 目录**。

**工具链现状**：Rust 双工具链均已安装（1.100.1，`D:\DevTools\Rust`）：`rustup show` 的 Default host 是 `stable-x86_64-pc-windows-msvc`（active, default），**但 MSVC 的 `link.exe` 尚未安装**（微软 CDN 阻塞，见 `docs/PROGRESS.md`），因此不带覆盖的 `cargo build` 会报 `error: linker 'link.exe' not found`、退出码 101（`serde`/`proc-macro2` 等 build script 全挂）；实际可用的是 `stable-x86_64-pc-windows-gnu`（阶段 0 spike 即用它，见 `docs/decisions/ADR-0005-stage0-gnu-toolchain-fallback.md`）。为此仓库根放了 `rust-toolchain.toml` 钉 `channel = "stable-x86_64-pc-windows-gnu"`：任何目录下 `cargo --manifest-path native/Cargo.toml …` 都走 GNU，产物落 `native/target/debug/`（与 `scripts/dev.mjs` 写死的路径一致）。**不要**改用 `--target x86_64-pc-windows-gnu`——msvc 工具链里没装该 target，而且产物会挪进 `native/target/x86_64-pc-windows-gnu/`。MSVC Build Tools 装好后删除 `rust-toolchain.toml`、复测并回切，安排见 `docs/PROGRESS.md`。Cargo 使用 USTC sparse 镜像（`D:\DevTools\Rust\cargo\config.toml`）；本机拉取依赖需设置 `NO_PROXY=mirrors.ustc.edu.cn` 绕过失效的 `127.0.0.1` 代理。GNU 阶段需避免引入依赖 MSVC/C++ 构建脚本的 crate，若引入 C/C++ 依赖或出现兼容问题需记录并评估。阶段 0 spike 两轮已完成（见 `spikes/stage0/RESULTS.md`）：S-6/S-7/S-8 达标、S-9 主体通过，S-1 受本机 build 限制、S-2/S-3 待外部环境，按 2026-12-26 调整后的门槛可开始 MVP 非整屏部分实现，整屏舞台须按能力门控实现并后补实测。最终发布构建以 MSVC 为基线。

## 后续实现要点

- 建议使用 Cargo workspace 组织（例如 `native/Cargo.toml` + 模块或子 crate：`ipc`、`hooks`、`capture`、`tracking`、`zoom`、`compositor`、`magnifier`、`win`、`watchdog`、`app`），先以 spike 原型验证关键路径，再收敛为正式结构。
- 依赖：`windows` crate 绑定 Win32/WinRT（D3D11、DirectComposition、Windows.Graphics.Capture、Magnification API、窗口消息）；`windows-capture` crate 作为候选项在 spike 中评估。
- 线程模型遵循 `docs/ARCHITECTURE.md` 第 13 节：钩子线程回调最小化（不分配、不阻塞）、捕获线程、跟踪工作线程（有界队列丢旧帧）、合成/渲染线程、放大镜/窗口消息线程、IPC I/O、看门狗。
- 坐标：内部以物理像素为权威，按 Per-Monitor DPI Aware V2 运行；逻辑尺寸按目标显示器 DPI 换算。
- 故障清理：正常退出与收到 `shutdown`/管道 EOF 时卸载钩子、销毁窗口、`MagUninitialize`；崩溃由操作系统回收窗口与钩子，Electron 负责重启与安全态复位。
- 构建产物为 sidecar 可执行文件，经 Electron 打包为随应用分发的资源；版本与协议版本在握手时校验。
- 性能目标：覆盖层 60fps、局部特效/跟踪 ≤50ms、整屏缩放附加 ≤2 帧（舞台呈现稳态 ≤3 帧）、**按下侧键到舞台首帧 ≤150ms**、IPC ≤5ms（基线：主流核显办公本 1080p/2K 60Hz）。
- 单元测试与产品代码同 crate（`#[cfg(test)]`）：视图变换、坐标与 DPI 换算、弹簧、缩放状态机、匹配算法均为纯函数可测；进程级集成用例（握手、心跳、重连重放、`config.update` 全量快照、标注绘制权切换快照往返）见 `tests/README.md`。
