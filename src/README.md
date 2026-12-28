# src/ —— Electron 控制面源码

## 目录职责

`src/` 是 GuideSense 控制面（Electron + TypeScript + React）的源码根目录，承载产品界面与状态编排：

| 目录 | 职责 |
| --- | --- |
| `src/main/` | Electron 主进程：生命周期、托盘、窗口、设置持久化、标注模型与会话编排、sidecar 管理与 IPC 路由 |
| `src/preload/` | 预加载脚本：通过 `contextBridge` 暴露类型化、最小化的窗口 API |
| `src/renderer/` | 渲染进程（React）：`overlay` 标注覆盖层、`toolbar` 浮动工具条、`settings` 设置窗口 |
| `src/shared/` | 共享 TypeScript 类型、IPC 协议定义、默认常量、配色/线宽预设、文案键 |

## 边界

- 只包含控制面代码。屏幕捕获、全局输入钩子、视觉跟踪、D3D11 合成、舞台窗口、光标特效、局部放大镜均位于 `native/` 的 Rust sidecar 中，不在本目录实现；**倍率 >1.0x 时的标注矢量绘制也在 sidecar 合成线程完成**，控制面只在 1.0x 下绘制（ADR-0007 决策 1）。
- 不复制、不引用 Recordly 或任何 AGPL 代码；新增依赖前需确认许可证与 MIT 兼容。
- 渲染进程不得直接访问 Node.js 或 Electron 模块，只能使用 `preload` 暴露的 API。
- 所有用户可见文案集中管理，不散落硬编码；文案键在 `src/shared/` 定义。

## 当前状态

**占位，未实现。** 当前各子目录仅有说明文档；没有安装任何 npm 依赖，没有 TypeScript/Vite/Electron 配置，也没有入口文件。根目录 `package.json` 仅包含元数据（name、version、private、description、license）。

## 后续实现要点

- 技术栈：Electron + TypeScript + React（Vite）。
- 建议结构：`src/main/index.ts`、`src/preload/index.ts`、`src/renderer/{overlay,toolbar,settings}/index.html` 与入口，按窗口拆分为独立渲染入口；共享代码放 `src/shared/`。
- 与 sidecar 的通信：主进程启动并监控 sidecar，通过本机命名管道通信；协议消息类型在 `src/shared/` 定义，与 `native/` 的 Rust 定义保持同步。
- 高频逐帧数据（视图变换、锚点更新）由 main 转发给 overlay 渲染进程，按帧合批，避免触发 React 重渲染。
- 实现顺序遵循 `docs/ROADMAP.md` 的里程碑：阶段 0 spike 两轮已完成（见 `spikes/stage0/RESULTS.md`），M1 工程骨架与阶段 0 剩余项（MSVC 安装、S-2/S-5）并行推进；骨架的文件与命令清单见 `docs/M1-bootstrap.md`。
- 支持面：MVP 对外 Windows 11 x64（Win10 不承诺、只观察安全降级，ADR-0007 决策 8）；安装为 NSIS per-user、免管理员，开机自启默认关闭。
- 单元测试（vitest）与 Rust `cargo test` 从 M1 起接入根脚本；分层门槛见 `tests/README.md`。
