# GuideSense

GuideSense 是一款面向知识型讲解者（教师/培训师、产品经理、技术分享者）的 Windows 桌面实时演示增强工具，用于提升鼠标感知力，并提供锚定在展示内容上的实时标注。

## 当前状态

需求对齐已经完成。本仓库目前只包含产品与架构文档、目录骨架和占位 README，**尚无任何业务代码、依赖或可运行的构建**。

- 已落地：初步需求（PRD）、架构设计初稿（ARCHITECTURE）、路线图（ROADMAP）、5 份架构决策记录（ADR）、MIT 许可证、目录骨架。
- 进行中：工具链准备（阶段 0 前置）——Rust 双工具链（`stable-msvc` 与 `stable-gnu`）已安装；阶段 0 spike 与早期开发临时使用 GNU 工具链（见 [ADR-0005](docs/decisions/ADR-0005-stage0-gnu-toolchain-fallback.md)）；MSVC Build Tools 受微软 CDN 下载阻塞尚未安装，MSVC 仍为最终发布基线；详情见 [docs/PROGRESS.md](docs/PROGRESS.md)。
- 未开始：技术 spike、工程实现、依赖安装、打包配置。
- 实现前必须先完成 `docs/ROADMAP.md` 中的阶段 0 技术 spike（可在 GNU 工具链下先行）。

## 文档索引

| 文档 | 内容 |
| --- | --- |
| [docs/PRD.md](docs/PRD.md) | 产品需求文档（v0.1 初稿）：定位、用户与场景、功能与非功能需求、MVP 验收脚本、开放问题 |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | 架构设计初稿：进程职责、窗口与 Z 序、坐标与 DPI、捕获与跟踪、状态机、IPC、降级、性能、spike 清单 |
| [docs/ROADMAP.md](docs/ROADMAP.md) | 路线图：阶段 0 spike、MVP v0.1、二阶段四类优先级、未来项、明确不做/待评估项 |
| [docs/PROGRESS.md](docs/PROGRESS.md) | 进度记录：工具链安装进展、MSVC CDN 阻塞复测、GNU 工具链回退与下一步 |
| [docs/decisions/ADR-0001-scope-live-local-windows.md](docs/decisions/ADR-0001-scope-live-local-windows.md) | ADR：首版范围——现场实时、Windows 10/11、本地单机、知识型讲解者 |
| [docs/decisions/ADR-0002-annotation-tracking-lifecycle.md](docs/decisions/ADR-0002-annotation-tracking-lifecycle.md) | ADR：通用屏幕视觉跟踪锚定与标注生命周期 |
| [docs/decisions/ADR-0003-tech-framework-electron-rust-sidecar.md](docs/decisions/ADR-0003-tech-framework-electron-rust-sidecar.md) | ADR：Electron 控制面 + Rust sidecar 热路径，及 Win11 24H2+ 镜像合成路线 |
| [docs/decisions/ADR-0004-overlay-output-and-degradation.md](docs/decisions/ADR-0004-overlay-output-and-degradation.md) | ADR：置顶覆盖层输出、整屏共享与降级策略 |
| [docs/decisions/ADR-0005-stage0-gnu-toolchain-fallback.md](docs/decisions/ADR-0005-stage0-gnu-toolchain-fallback.md) | ADR：阶段 0 临时使用 GNU 工具链、MSVC 仍为最终发布基线 |

## 目标平台与技术栈摘要

- **首发平台**：Windows 10/11 x64。界面层保持可移植，捕获/跟踪/缩放先做 Windows。
- **整屏跟随缩放**：仅 Windows 11 24H2（build 26100.8038+）/ Windows 11 26H1；更早系统自动降级为局部放大镜 + 聚光/标注。
- **控制面**：Electron + TypeScript + React（Vite），负责托盘、窗口、设置、浮动工具条、标注交互与界面、i18n。
- **热路径**：单一 Rust 原生 sidecar（`windows` crate / D3D11 / DirectComposition / Windows.Graphics.Capture；`windows-capture` crate 作为候选项评估），负责全局输入钩子、点击缩放状态机、屏幕捕获、视觉跟踪、D3D11 合成、置顶点击穿透覆盖层、`WC_MAGNIFIER` 局部放大镜。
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
│  └─ decisions/
│     ├─ ADR-0001-scope-live-local-windows.md
│     ├─ ADR-0002-annotation-tracking-lifecycle.md
│     ├─ ADR-0003-tech-framework-electron-rust-sidecar.md
│     ├─ ADR-0004-overlay-output-and-degradation.md
│     └─ ADR-0005-stage0-gnu-toolchain-fallback.md
├─ src/                         # Electron 控制面（TypeScript）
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
| Git | 已安装 2.54 |
| Rust（stable-msvc） | 已安装 1.100.1（默认工具链），位于 `D:\DevTools\Rust`（`RUSTUP_HOME` / `CARGO_HOME` 已持久化到用户级环境变量） |
| Rust（stable-gnu） | 已安装 1.100.1（`--profile minimal`）；阶段 0 spike 与早期开发临时使用（见 [ADR-0005](docs/decisions/ADR-0005-stage0-gnu-toolchain-fallback.md)） |
| Cargo | 已配置 USTC sparse 镜像（`D:\DevTools\Rust\cargo\config.toml`）；本机拉取依赖需设置 `NO_PROXY=mirrors.ustc.edu.cn` 绕过失效的 `127.0.0.1` 代理 |
| MSVC Build Tools（C++ 工具链） | **未安装**；bootstrapper 已下载到 `D:\DevTools\VS2022\vs_BuildTools.exe`，受微软 CDN 下载速度阻塞；仍为最终发布基线 |

当前仓库没有安装任何依赖，也没有构建脚本。进度、阻塞复测数据与下一步见 `docs/PROGRESS.md`。实现顺序：在 GNU 工具链下完成阶段 0 技术 spike，再开始 MVP v0.1 编码；MSVC Build Tools 安装与 MSVC 最小链接验证列为后续/发布前事项，通过后切回 MSVC 基线。

## 许可证

本项目基于 [MIT License](LICENSE) 开源，版权归 GuideSense contributors 所有（2026）。
