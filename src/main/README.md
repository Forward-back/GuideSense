# src/main/ —— Electron 主进程

## 目录职责

Electron 主进程，是控制面的“大脑”与 sidecar 的管理者：

- 应用生命周期与单实例控制。
- 系统托盘、托盘菜单与状态图标。
- 窗口创建与 Z 序协调：标注覆盖层、工具条、设置窗口。
- 设置读写（本地 JSON 持久化）与校验。
- 标注对象模型、撤销/重做栈、展示会话编排。
- 启动、握手、监控、重启 Rust sidecar；main ↔ sidecar 的 IPC 路由。
- 演示屏选择与多显示器信息管理。
- 将 sidecar 的快捷键与鼠标侧键事件转换为产品命令（进入/退出标注态、隐藏全部标注、整屏缩放按住/松开触发、总开关等）。

## 边界

- 不安装全局输入钩子、不捕获屏幕、不做 D3D 合成、不直接操作 `WC_MAGNIFIER`（均由 sidecar 负责）。
- 不参与逐帧绘制；高频数据只做转发与合批。
- 不把 Node.js 或 Electron API 直接暴露给渲染进程，只通过 `preload` 的类型化桥接。
- 不联网，不写屏幕内容或按键内容到日志或磁盘；诊断日志只写错误码、阶段、计数与耗时（ADR-0006 决策 3）。

## 当前状态

**占位，未实现。** 目录中仅有本说明文档，没有入口文件、构建配置或依赖。

## 后续实现要点

- 入口：`src/main/index.ts`；建议模块划分：
  - `app`（单实例锁、生命周期、开机启动）
  - `tray`（托盘图标、菜单、状态）
  - `windows`（overlay / toolbar / settings 的 BrowserWindow 配置与置顶带 Z 序协调）
  - `settings-store`（schema v1、默认值合并、原子写入、损坏回退）
  - `annotation-store`（标注对象模型、撤销/重做栈、清空二次确认、会话结束清空）
  - `sidecar-client`（启动、命名管道连接、握手、心跳、退避重启、优雅关闭）
  - `ipc-router`（校验渲染进程来源、路由渲染进程与 sidecar 消息）
  - `session`（总开关、标注态、演示屏、降级状态）
  - `log`（诊断日志落盘与轮转）
- 关键行为：
  - 启动 sidecar 并完成 `hello`/`hello_ack` 握手（`protocolVersion` + `sidecarVersion` 不匹配即拒绝并提示整体升级）；能力不足时记录降级原因并通知界面。
  - 维护标注权威状态，覆盖层渲染进程崩溃重载后可按当前状态重建；**倍率 >1.0x 时按视图状态切换标注绘制权**，进入 `ZOOM_IN` 前经 `annotation.render.sync` 下发全量标注快照（带单调 `seq`），回 1.0x 后下发撤销（ADR-0007 决策 1）。
  - 任何设置变更都以**全量配置快照**经 `config.update` 下发（不做字段级增量）；sidecar 重连成功后同样重发全量快照（ADR-0007 决策 6）。
  - 诊断日志写 `%LOCALAPPDATA%\GuideSense\logs\`（`electron.log` / `sidecar.log`，各自轮转保留 5 个）。
  - 开机自启由设置项 `launchAtLogin` 控制，**默认 false**（MVP 不把它作为演示前提）。
  - 维护标注权威状态，覆盖层渲染进程崩溃重载后可按当前状态重建。
  - 退出时先向 sidecar 发送 `shutdown` 并等待清理，超时后强制结束。
  - 所有来自渲染进程的 IPC 请求校验发送者，只接受已知窗口与已知通道。
