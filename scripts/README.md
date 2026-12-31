# scripts/ —— 开发、构建与打包脚本

## 目录职责

存放开发、构建、打包与维护用的辅助脚本（后续实现）：

- 开发启动：同时启动 Electron 控制面与 Rust sidecar（开发模式）。
- 构建：TypeScript/React（Vite）构建、Rust sidecar（`cargo build --release`）构建。
- 打包：Windows x64 安装包（NSIS）与便携版产物的生成（候选工具：electron-builder）。
- 资源辅助：图标、安装包资源生成。
- 质量辅助：协议类型同步检查、依赖许可证检查（确保不引入 AGPL 等不兼容许可）、版本号更新。
- 测试辅助：TS 单元走 `pnpm test`（vitest）、Rust 走 `cargo test`（分层门槛见 `tests/README.md`，ADR-0007 决策 7）。
- Spike 辅助：延迟测量、故障注入等一次性实验脚本。

## 边界

- 不包含任何密钥或凭据；不向任何远程服务上传内容。
- 不修改全局 Git 配置；不自动推送远程。
- 脚本应可重复执行，步骤与 `docs/03-路线图.md`、`docs/02-架构设计.md` 的约定一致。
- 脚本由 **agent 直接执行并核对输出**（2026-12-28 修订，见 ADR-0007 决策 5）：沙箱 `pwsh` 可用，agent 负责 `git` / `cargo` / `pnpm` / `npm`；2026-12-29 起 agent 可提交并普通快推（同决策修订），自我约束为不强推、不 `git push --delete`、不 `reset --hard`、不 `clean`、不写仓库外路径，系统级安装与不可逆动作（如 MSVC Build Tools）需 owner 确认。

## 当前状态（2026-12-31 核对）

已有脚本：`dev.mjs`（启动 Electron + Vite + sidecar 的开发编排）、`build-preload.mjs`（esbuild 打包 preload 单文件）、`gen-protocol.mjs`（ts-rs 生成 TS 协议类型）、`check-protocol.mjs`（生成物陈旧检查）。根 `package.json` `scripts`：`dev`、`build`、`build:sidecar`、`build:preload`、`gen:protocol`、`check:protocol`、`typecheck`、`test`、`test:watch`。尚未实现：NSIS/便携打包、许可证检查脚本。

## 后续实现要点

- 脚本语言以 Node.js（`scripts/*.mjs` 或 `.ts`）与少量 shell 为主，兼容 Windows 上的开发环境（Git Bash / PowerShell）。
- 打包配置在实现阶段补充到根目录（如 electron-builder 配置），并产出 NSIS 安装包与便携版；首版不包含自动更新与代码签名步骤。
- 许可证检查脚本在 CI/提交前扫描依赖树，拦截 AGPL 等与 MIT 不兼容的许可证。
- Spike 脚本与正式构建脚本分开存放（例如 `scripts/spike/`），避免实验代码进入发布流程。
