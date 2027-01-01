/**
 * 跨进程常量：协议约束、默认值与绘制参数换算表。
 * 协议消息结构本身不在这里定义——生成物在 `./protocol/generated/`（定义权在 Rust，见 ARCHITECTURE.md 9.2.1）。
 */

import type { CapabilityId } from "./protocol/index.js";

/** 帧协议魔数与版本（与 gs-protocol 的断言测试一一对应，改一边必须改另一边）。 */
export const PROTOCOL_MAGIC = "GS" as const;
export const PROTOCOL_VERSION = 1;
export const MAX_PAYLOAD_BYTES = 8 * 1024 * 1024;
/** magic(2) + version(1) + type(1) + flags(2) + seq(4) + payloadLen(4) —— ARCHITECTURE.md 9.2。 */
export const HEADER_BYTES = 14;

/** 命名管道名前缀；完整名带随机后缀，仅当前用户可连接（ARCHITECTURE.md 9.1）。 */
export const PIPE_NAME_PREFIX = "guidesense";

/** 心跳与重连退避（ARCHITECTURE.md 9.4）。 */
export const HEARTBEAT_INTERVAL_MS = 1000;
export const RECONNECT_DELAYS_MS = [0, 500, 2000] as const;
export const RECONNECT_WINDOW_MS = 30_000;

/** 快捷键默认值（ARCHITECTURE.md §10 交互）。 */
export const DEFAULT_HOTKEYS = {
  toggleMaster: "Ctrl+Alt+G",
  toggleMirrorZoom: "Ctrl+Alt+Z",
  toggleMagnifier: "Ctrl+Alt+M",
  togglePen: "Ctrl+Alt+P",
  toggleEraser: "Ctrl+Alt+E",
  toggleText: "Ctrl+Alt+T",
  toggleAnnotation: "Ctrl+Alt+A",
  undo: "Ctrl+Alt+U",
  redo: "Ctrl+Alt+R",
  clearLayer: "Ctrl+Alt+Shift+X",
  cycleHighlightMode: "Ctrl+Alt+H"
} as const;

export type HotkeyAction = keyof typeof DEFAULT_HOTKEYS;

/**
 * Rust 键盘钩子会额外上报、但**不参与派发**的动作 id（OCR 批 3 #13）。
 *
 * 它是跨语言契约的一部分：`native/crates/gs-sidecar/src/keydecision.rs` 上报 `"escape"`，
 * `dispatchHotkeyAction` 刻意不派发它（钩子没吞 Esc，应用与渲染层已各自收到原生按键，
 * 主进程再动一次就是双份退出）。以前它只是 hotkeys.ts 里的一个字面量，Rust 侧改名只会
 * 静默退化成「未知动作」告警；放在这里才进得了 `tests/unit/hotkey-actions.test.ts` 的门禁。
 */
export const ESCAPE_ACTION = "escape" as const;

/**
 * sidecar 连接状态清单（批 1 上移到 shared）：真相源原先只在 `src/main/src/sidecar/status.ts`，
 * 渲染层要为每个状态配文案却拿不到可迭代的联合类型（类型在运行时不存在），于是状态文案表写漏
 * 一个状态也不会有人发现。这里给出运行时清单，主进程类型改由它派生，渲染层文案表按它做穷尽检查。
 */
export const SIDECAR_STATUSES = [
  "stopped",
  "starting",
  "online",
  "restarting",
  "offline",
  "rejected"
] as const;

export type SidecarStatusWire = (typeof SIDECAR_STATUSES)[number];

/**
 * 生成物 `CapabilityId`（degrade.feature）的运行时清单：生成物只有类型，i18n 穷尽检查需要值。
 * 两个方向都由编译期钉住：写多/写错 → 数组类型不在 union 内报错；写漏 → 下面的穷尽断言报错。
 */
export const CAPABILITY_IDS = [
  "mirrorZoom",
  "magnifier",
  "capture",
  "tracking",
  "overlay",
  // 批 3：Rust 钩子（鼠标+键盘低级钩子）在场位。false ⇒ globalShortcut 继续兜底快捷键。
  "inputHooks"
] as const satisfies readonly CapabilityId[];

type AssertCapabilityIdsExhaustive = [Exclude<CapabilityId, (typeof CAPABILITY_IDS)[number]>] extends [never] ? true : never;
const _capabilityIdsExhaustive: AssertCapabilityIdsExhaustive = true;
void _capabilityIdsExhaustive;

/** 绘制参数换算表：两层（覆盖层与舞台）共用同一份，避免观感漂移（ARCHITECTURE.md §11 风险表）。 */
export const DRAW_STYLE = {
  palette: ["#FF3B30", "#FF9500", "#FFCC00", "#34C759", "#007AFF", "#AF52DE", "#FFFFFF"] as const,
  lineWidthsLogicalPx: { pen: 4, highlighter: 18, arrow: 5, line: 4, rect: 4, ellipse: 4 } as Record<string, number>,
  fontSizeLogicalPx: { text: 28, label: 18 } as Record<string, number>,
  highlighterAlpha: 0.35,
  fadeOutMs: 300,
  fadeInMs: 300
} as const;

// 批 5B 删除 `RING_DEFAULTS`：全仓零引用（`grep RING_DEFAULTS src/` 只命中定义处），
// 且它的数值与 PRD 打架。特效出厂值的唯一真相源是 `settings.ts` 的
// `SETTING_DEFAULTS["fx.ringParams"]`；sidecar 侧键缺失时的兜底在
// `native/crates/gs-win/src/fxpaint.rs` 的 `RingStyle::default()`，两处数值已对齐 PRD:357。
