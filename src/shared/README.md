# src/shared/ —— 共享类型、协议与常量

## 目录职责

Electron 主进程、preload 与各渲染进程共用的 TypeScript 定义与常量：

- IPC 消息信封与负载类型（与 sidecar 协议对应的命令、事件、回执）。
- 通道名称常量与 preload API 类型。
- 默认参数常量（MVP 默认值，见 `docs/PRD.md` 与 `docs/decisions/ADR-0003`）：局部放大镜默认倍率 1.75x、范围 1.25x–2.5x、尺寸 280×210 逻辑像素、边框 3px；整屏缩放目标倍率 1.5x、范围 1.25x–2.5x、滚轮步进 0.05x、插值 `f=10Hz ζ=1.0`、淡入淡出 160ms；标注淡出/淡入 150–250ms、滚出视口边距 24px、失配 300ms、恢复宽限期 300ms、锚点模板 96×96 逻辑像素、单会话标注上限 50。
- 配色预设 ID（亮青 `#22D3EE`、珊瑚红 `#FF6B6B`、天蓝 `#4DABF7`、白 `#FFFFFF`）、线宽档位 ID（细 2px / 粗 4px）、标注类型 ID、快捷键与鼠标侧键动作 ID。
- 坐标与单位类型别名（物理像素、逻辑像素、显示器 ID），避免混用。
- 用户可见文案的文案键（i18n key）。

## 边界

- 只包含纯类型、常量与纯函数（如单位换算、默认值表）；无运行时副作用。
- 不依赖 Electron、Node.js 或 React；不读写文件、不发起 IPC。
- 不包含任何用户可见的硬编码长文案（文案放在渲染进程的 i18n 资源中，这里只定义键）。

## 当前状态

**占位，未实现。** 目录中仅有本说明文档，没有源码文件。

## 后续实现要点

- 使用判别联合类型描述 IPC 消息，保证主进程、preload 与渲染进程强类型一致。
- 协议类型以 `native/gs-protocol`（`ts-rs`）为唯一真相源，生成物落 `src/shared/protocol/generated/` 并**入库**；`pnpm gen:protocol` 重新生成、`pnpm check:protocol` 做陈旧检查（ADR-0006 决策 2）。本目录不手写第二份消息类型定义。
- 消息负载需覆盖：`config.update` 的**全量配置快照**、`annotation.render.sync` 的标注几何快照（带单调 `seq`）、`view.frame` 的缩放态字段（ADR-0007 决策 6）。
- 标注绘制的视觉参数（配色、线宽、字号与线端/连接规则）在本目录定义为单一来源，并由 `ts-rs` 导出给 Rust，避免 Electron 1.0x 态与 sidecar 缩放态两套绘制出现观感漂移（ADR-0007 决策 1）。
- 品牌类型（branded type）区分 `PhysicalPx` / `LogicalPx` / `DisplayId`，从类型上防止坐标空间混用。
- 默认参数集中在一处，设置默认值与界面展示均从这里引用。
