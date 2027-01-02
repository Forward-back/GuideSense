/**
 * 侧车监管的对外类型面（从 supervisor.ts 拆出，supervisor 保持精简）。
 * 渲染进程用的是 preload/out/channels.ts 的 SidecarSnapshotDto——两者结构同形，
 * status 事件经 index.ts 直接 broadcast，不做字段映射。
 */

import type { SidecarStatusWire } from "@guidesense/shared";
import type { ScriptState, WindowInvalidatedInfo, WindowListInfo } from "./frames.js";
import type { Capabilities, DegradeInfo, RenderAnnotation, RegisteredWindow } from "./types.js";

/**
 * 最近一次 `script.status`（批 5C C3，下行 0x8B 的收口结果）。
 * 字段即协议里的三态 + 代际 + 说明；**没有** idle/ok：「恢复内置」sidecar 不回帧
 * （`native/crates/gs-sidecar/src/fxloop.rs:104-110` 只丢引擎、清边沿记忆），
 * 「未启用」由设置页按 `fx.script.enabled` 自述。`null` = 这条连接还没回过结果。
 * ⚠ `reason` 可能含脚本源码片段（`script.rs:7`）：只送设置页，**不得进运行日志**。
 */
export interface ScriptStatusInfo {
	state: ScriptState;
	gen: number;
	reason: string | null;
}

/**
 * 状态清单的真相源在 shared（`SIDECAR_STATUSES` 运行时数组）：渲染层要给每个状态配文案，
 * 而联合类型在运行时不存在，写漏一个状态无人察觉（批 1 OCR）。此处派生，不再手写第二份。
 */
export type SidecarStatus = SidecarStatusWire;

export interface SidecarSnapshot {
	status: SidecarStatus;
	detail: string;
	capabilities: Capabilities | null;
	/** hello_ack.appVersion / windowsEdition（native 回报，替代旧草案的 systemVersion）。 */
	appVersion: string | null;
	windowsEdition: string | null;
	degraded: DegradeInfo[];
	/**
	 * 批 5C C3：最近一次脚本装载结果（`null` = 这条连接还没回过）。挂在快照上而不是只走事件，
	 * 是为了让「sidecar 早就报过语法错、用户这才打开设置页」这种情况也能看到原因——
	 * 设置页初值读快照，之后靠 `fxScriptStatus` 事件刷新。换连接时在 supervisor 里清零。
	 */
	scriptStatus: ScriptStatusInfo | null;
	/**
	 * 批 6B：最近一次 `window.list` 快照（`null` = 这条连接还没回过）。口径照 `scriptStatus`：
	 * 挂在快照上而不只走事件，是为了「用户在 sidecar 报过列表之后才打开设置页」也看得到候选；
	 * 设置页初值读快照，之后靠 `windowList` 事件刷新。换连接/换进程在 supervisor 里清零——
	 * **必须清零**：条目里的 `hwnd` 只在发它的那个 sidecar 进程里有意义，旧列表留在快照上，
	 * 新进程起来后用户点一下就钉到一个野句柄。
	 * ⚠ 条目含 `title`（屏幕内容，ADR-0009 补充 6）：这段载荷会进 `state.changed` 的快照，
	 * 但**不得进运行日志**——`index.ts` 那边只打 `count=`/`hwnd=`/`reason=`。
	 */
	windowList: WindowListInfo | null;
	/** 批 6B：最近一次 `window.invalidated`（`null` = 这条连接没报过失效）。只给 UI 清选中态 + 提示原因，
	 *  载荷不含标题，可整份落日志。换连接清零（同上面的理由）。用户一旦重新选目标，
	 *  `supervisor.setWindowTarget()` 会把它清掉——这条通知只对「那一次选定的目标」有意义。 */
	windowInvalidated: WindowInvalidatedInfo | null;
	/**
	 * 批 6B：控制面当前认为钉住的 HWND（`null` = 自动跟随）。真相源是 `Outbox.lastWindowTarget`，
	 * 不是 sidecar 回报——`WindowListEntry` 里**没有** `pinned` 字段（`window.rs:44`），
	 * 设置页要还原「哪个条目是选中态」只能从这里读。
	 * ⚠ 但**失效事件到达时不要按本字段推断 sidecar 的状态**：`window.invalidated` 自带
	 * `current`（sidecar 发完事件后的权威钉住值，判定走 CAS，可能因用户刚改选而保持非 0），
	 * 而本字段是用户意图，故意不随失效清空（清空了用户就不知道刚才选的是哪个）。
	 * 两者不一致时以 `current` 为准；`supervisor.setWindowTarget()` 会连失效通知一起重置，
	 * 所以「新目标 + 旧失效提示」这种组合在快照里已不会出现。
	 */
	windowTarget: number | null;
}

export interface SupervisorDeps {
	exePath: string;
	pipeName: string;
	/** GS_SESSION_TOKEN 原值（十六进制或十进制字符串）；GSIP 层换算为 u64。 */
	token: string;
	appVersion: string;
	/** hello 载荷易变部分：每次连接现取（设置可能已变）。 */
	buildHelloSettings: () => Record<string, unknown>;
	/** 当前应注册的窗口集（hwnd 数值化；显示器变化时由 index 触发 registerWindows）。 */
	buildWindows: () => RegisteredWindow[];
}

export interface SupervisorEvents {
	status: [SidecarSnapshot];
	renderSync: [annotations: RenderAnnotation[]];
	degrade: [feature: string, reason: string];
	/**
	 * 批 3：sidecar 低级键盘钩子解析出的快捷键动作（`input.shortcut`）。
	 * `action` 是控制平面动作 id（与 shared `DEFAULT_HOTKEYS` 键名一致，漂移由
	 * `tests/unit/hotkey-actions.test.ts` 钉住）；`pressed` 是**边沿标记**（true=按下、
	 * false=抬起，Rust 按下与抬起都上报，抬起留着是为了让消费侧能配对状态）。「只在按下沿
	 * 触发动作」是消费侧 `hotkeys.dispatchHotkeyAction` 的判断，本层不做语义裁决。
	 */
	inputShortcut: [action: string, pressed: boolean];
	/**
	 * 批 5C C2.5：sidecar 报告聚光压暗层上屏/下屏（`fx.spot.shown` 的边沿）。
	 * `shown` = 层当前是否已上屏并开始绘制；`gen` = 上屏代际（sidecar 进程内单调，
	 * 重启归 1）。层序重排的判定在消费侧（`state.onSpotShownEdge`），本层只转发。
	 */
	fxSpotShown: [shown: boolean, gen: number];
	/**
	 * 批 5C C3：sidecar 回报脚本装载结果（`script.status` 0x8B 的边沿）。与 `fxSpotShown`
	 * 同口径——本层只收口字段并转发，「怎么显示、要不要提示用户」由消费侧（设置页）决定。
	 * 只在状态**变化**时到一条（`fxjs.rs` 的边沿口径），不会每拍刷。
	 * 消费点：`index.ts` 订阅后 ① 原样 broadcast 到 `script.status.changed`，② `emitState()`
	 * 让快照里的 `scriptStatus` 也跟着走一遍（设置页两条路都能拿到，不挑时机）。
	 */
	scriptStatus: [info: ScriptStatusInfo];
	/**
	 * 批 6B：候选窗口快照到达（`window.list` 0x8C 的应答）。只在用户请求时来一条（按需快照，
	 * 非每拍），本层只收口字段并转发，「怎么排、置灰哪些、显示什么文案」由设置页决定。
	 * 消费点同 `scriptStatus`：`index.ts` 订阅后 ① broadcast 到 `window.list.changed`
	 * 给已打开的设置页，② `emitState()` 让快照里的 `windowList` 再走一遍。
	 */
	windowList: [info: WindowListInfo];
	/**
	 * 批 6B：钉住目标失效（`window.invalidated` 0x8D 的边沿）。sidecar 侧已经自己回退自动跟随后
	 * 才发这一条，所以本层**不做**任何补救动作（不重发 `window.target.set`、不清钉住意图），
	 * 只转发——清了会让用户的下一次「改回原来那个窗口」丢掉上下文。
	 */
	windowInvalidated: [info: WindowInvalidatedInfo];
}
