# native/ —— Rust sidecar（热路径）

## 目录职责

Rust 原生 sidecar 源码目录，承载 GuideSense 的全部实时热路径能力（单一进程）：

- 全局输入钩子：键盘、鼠标、滚轮低级钩子；快捷键、点击聚类、双击、停留、临时穿透键状态识别。
- 点击缩放状态机：事件驱动的 `ENGAGE → FOLLOW → RELEASE`，暂停/复位/手动倍率。
- 屏幕捕获：舞台捕获（演示屏整屏，排除 GuideSense 自身窗口）与跟踪捕获源（前台窗口内容）。
- 视觉跟踪：锚点模板提取、搜索 ROI 自适应、模板匹配、置信度与滞回、生命周期状态机。
- D3D11 合成：舞台窗口的缩放/平移镜像合成（DirectComposition），以及聚光、光标高亮环、点击波纹等光标特效层。
- 置顶、分层、点击穿透、不激活的覆盖层窗口（舞台窗口、光标特效层）。
- `WC_MAGNIFIER` 局部放大镜。
- 本机命名管道 IPC 服务端：握手、命令处理、逐帧批量事件推送、能力上报与降级事件。
- 能力探测与降级：系统版本/接口探测、运行时失败处理。

## 边界

- 不创建任何业务界面（无菜单、面板、设置或文案）；界面属于 Electron 控制面。
- 不与网络通信；不将捕获帧、模板、屏幕内容或按键内容写入磁盘或日志。
- 不持久化设置；配置由 Electron 经 IPC 下发。
- 不复制 Recordly 或任何 AGPL 代码；只按公开文档与思路独立实现。
- 与 Electron 之间只通过命名管道 JSON/二进制协议交互，协议定义与 `src/shared/` 保持同步。

## 当前状态

**占位，未实现。** 目录中仅有本说明文档；没有 `Cargo.toml`、源码、spike 原型或构建产物。

**工具链现状**：Rust 双工具链均已安装（1.100.1，`D:\DevTools\Rust`）：默认 `stable-x86_64-pc-windows-msvc`，以及用于阶段 0 spike 与早期开发的 `stable-x86_64-pc-windows-gnu`（见 `docs/decisions/ADR-0005-stage0-gnu-toolchain-fallback.md`）。MSVC Build Tools 因微软 CDN 阻塞尚未安装，MSVC 最小链接验证与回切安排见 `docs/PROGRESS.md`。Cargo 使用 USTC sparse 镜像（`D:\DevTools\Rust\cargo\config.toml`）；本机拉取依赖需设置 `NO_PROXY=mirrors.ustc.edu.cn` 绕过失效的 `127.0.0.1` 代理。GNU 阶段需避免引入依赖 MSVC/C++ 构建脚本的 crate，若引入 C/C++ 依赖或出现兼容问题需记录并评估。实现前必须先完成阶段 0 技术 spike（`docs/ROADMAP.md`、`docs/ARCHITECTURE.md` 第 15 节），最终发布构建以 MSVC 为基线。

## 后续实现要点

- 建议使用 Cargo workspace 组织（例如 `native/Cargo.toml` + 模块或子 crate：`ipc`、`hooks`、`capture`、`tracking`、`zoom`、`compositor`、`magnifier`、`win`、`watchdog`、`app`），先以 spike 原型验证关键路径，再收敛为正式结构。
- 依赖：`windows` crate 绑定 Win32/WinRT（D3D11、DirectComposition、Windows.Graphics.Capture、Magnification API、窗口消息）；`windows-capture` crate 作为候选项在 spike 中评估。
- 线程模型遵循 `docs/ARCHITECTURE.md` 第 13 节：钩子线程回调最小化（不分配、不阻塞）、捕获线程、跟踪工作线程（有界队列丢旧帧）、合成/渲染线程、放大镜/窗口消息线程、IPC I/O、看门狗。
- 坐标：内部以物理像素为权威，按 Per-Monitor DPI Aware V2 运行；逻辑尺寸按目标显示器 DPI 换算。
- 故障清理：正常退出与收到 `shutdown`/管道 EOF 时卸载钩子、销毁窗口、`MagUninitialize`；崩溃由操作系统回收窗口与钩子，Electron 负责重启与安全态复位。
- 构建产物为 sidecar 可执行文件，经 Electron 打包为随应用分发的资源；版本与协议版本在握手时校验。
- 性能目标：覆盖层 60fps、局部特效/跟踪 ≤50ms、整屏缩放附加 ≤2 帧、IPC ≤5ms（基线：主流核显办公本 1080p/2K 60Hz）。
