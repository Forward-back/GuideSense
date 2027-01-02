/**
 * IPC 通道名单 + 线型 DTO——单一权威定义处。
 *
 * 说明（交付偏差，见报告）：任务书要求 IPC_CHANNELS 收在 main/ipc.ts，但 preload 包
 * 无法反向依赖 main（main 依赖 preload 取脚本路径，成环），故常量与跨进程 DTO 定义在
 * preload 包，`src/main/src/ipc.ts` 从这里 import——仍是"单一 const 对象"。
 */

import type { ScriptState, SettingIssue, Settings, WindowInvalidReason, WindowListEntry } from "@guidesense/shared";

export const IPC_CHANNELS = {
	stateGet: "state.get",
	stateChanged: "state.changed",
	annotationCommit: "annotation.commit",
	annotationRemove: "annotation.remove",
	annotationUndo: "annotation.undo",
	annotationRedo: "annotation.redo",
	annotationClearLayer: "annotation.clearLayer",
	toolSet: "tool.set",
	settingsGet: "settings.get",
	settingsSet: "settings.set",
	toolbarVisibility: "toolbar.visibility",
	overlaySetInteractive: "overlay.setInteractive",
	sidecarStatus: "sidecar.status",
	sidecarStatusChanged: "sidecar.status.changed",
	/** 批 5C C3：`script.status` 边沿转发（只推给设置页显示；正文与原因一律不落日志）。 */
	scriptStatusChanged: "script.status.changed",
	/** 批 6B：请求一次候选窗口枚举（invoke）。列表**不在这个 invoke 的返回值里**——
	 * 同步只能带回闸门/在线态，条目要等 sidecar 回 `window.list` 帧，走下面那条推送。 */
	windowList: "window.list",
	/** 批 6B：钉住舞台目标（invoke）。参数 `null` = 取消钉住，回到自动跟随前台窗口。 */
	windowTargetSet: "window.target.set",
	/** 批 6B：`window.list` 边沿转发给设置页。标题只在这一步过界到界面，不得落日志。 */
	windowListChanged: "window.list.changed",
	/** 批 6B：`window.invalidated` 边沿转发（sidecar 已自行回退自动跟随，这里只清 UI 选中态）。 */
	windowInvalidated: "window.invalidated",
	zoomMirrorToggle: "zoom.mirror.toggle",
	magnifierToggle: "magnifier.toggle",
} as const;

export type IpcChannelName = (typeof IPC_CHANNELS)[keyof typeof IPC_CHANNELS];

/** SettingIssue 的再导出别名（index.ts 的返回类型引用它，避免直接吃 shared 的 import 链）。 */
export type SettingIssueLike = SettingIssue;

/** 工具条可切换的绘制工具（eraser=点选删除既有批注）。 */
export type ToolKindDto = "pen" | "highlighter" | "eraser" | "text";

export interface ToolStateDto {
	kind: ToolKindDto;
	color: string;
	lineWidth: number;
}

export interface PointDto {
	x: number;
	y: number;
}

export interface AnnotationDto {
	id: string;
	tool: string;
	points: PointDto[];
	color: string;
	lineWidth: number;
	text?: string;
	fontSize?: number;
	createdAt: number;
}

export type SidecarStatusDto = "stopped" | "starting" | "online" | "restarting" | "offline" | "rejected";

export interface CapabilitiesDto {
	mirrorZoom: boolean;
	magnifier: boolean;
	capture: boolean;
	tracking: boolean;
	// 批 3：输入钩子在场位（与主进程 Capabilities 同步，OCR 批 3 #12）
	inputHooks: boolean;
	/**
	 * 批 5C C3：用户特效脚本沙箱在场（真源 `native/crates/gs-protocol/src/messages.rs` 的
	 * `script_sandbox: Option<bool>`）。**可选**是刻意的：老 sidecar 不带这个键 → `undefined`，
	 * 设置页判据必须是 `=== true` 才开自定义脚本区（OCR 批 5C C3 中危）。
	 */
	scriptSandbox?: boolean;
	/**
	 * 批 6B：显式选定演示窗口在场（真源 `native/crates/gs-protocol/src/messages.rs` 的
	 * `window_target: Option<bool>`）。**可选**同上面 `scriptSandbox`：老 sidecar 缺这个键 →
	 * `undefined`，主进程判据一律 `=== true`（`supervisor.ts` 的 ack 处），设置页据此才显示窗口选择区。
	 */
	windowTarget?: boolean;
}

export interface SidecarSnapshotDto {
	status: SidecarStatusDto;
	detail: string;
	capabilities: CapabilitiesDto | null;
	/** hello_ack.appVersion（sidecar 版本，非 OS 版本——旧草案 systemVersion 已废弃）。 */
	appVersion: string | null;
	/** "win10" | "win11"。 */
	windowsEdition: string | null;
	/** DegradeInfo 原样透传（feature/reason 为点号消息名/错误码，渲染层按 i18n 提示）。 */
	degraded: DegradeInfoDto[];
	/** 批 5C C3：最近一次脚本装载结果；`null` = 这条连接还没回过（含「没启用脚本」）。 */
	scriptStatus: ScriptStatusDto | null;
	/** 批 6B：这条连接最近一次的候选窗口快照；`null` = 还没回过（含「没请求过」）。 */
	windowList: WindowListDto | null;
	/** 批 6B：最近一次目标失效通知；`null` = 这条连接没失效过。不随「重新选一个」清除，见其定义处。 */
	windowInvalidated: WindowInvalidatedDto | null;
	/** 批 6B：当前钉住的 HWND，`null` = 自动跟随。真相源 `Outbox.lastWindowTarget`（不是 sidecar 回读）。 */
	windowTarget: number | null;
}

export interface DegradeInfoDto {
	feature: string;
	reason: string;
	detail: string;
}

/**
 * 最近一次脚本装载结果（批 5C C3）。三态真相源 `native/crates/gs-protocol/src/script.rs:35`：
 * `running`=生效中、`rejected`=装载失败（画面已回落内置样式）、`disabled`=连续超时被自动停用。
 * **没有 idle/ok**：「未启用」由设置页按 `fx.script.enabled` 自述（回内置时 sidecar 不回帧）。
 * `reason` 可能含脚本源码片段——只渲染给用户看，不得写进任何日志（`script.rs:7`）。
 */
export interface ScriptStatusDto {
	// 用生成物 `ScriptState`（`@guidesense/shared` 再导出）而不是手写三态串：Rust 侧增删变体时
	// 这里要跟着编译报错——DTO 的本意就是镜像线契约（OCR 批 5C C3 低危）。
	state: ScriptState;
	/** 对应哪一次 `script.set`（控制面自增，用于把报错对回那次保存）。 */
	gen: number;
	reason: string | null;
}

/**
 * 候选窗口快照（批 6B，`window.list` 帧的界面侧形状）。条目直接用生成物 `WindowListEntry`
 * （真相源 `native/crates/gs-protocol/src/window.rs:44`）——Rust 侧改字段时这里跟着编译报错。
 * 口径三条：`title` 属屏幕内容范畴，只渲染、**不得写日志**（ADR-0009 补充 6）；`process` 可落日志；
 * `unfit` 非空 = 列出但**不可当选**，UI 置灰给原因而不是过滤掉（ADR-0009 决策 3）。
 * `foregroundHwnd` 为 0 = sidecar 当下取不到前台窗口（此时没有「自动」可标）；
 * `seq` 单调递增，用于丢弃乱序到达的旧快照（同 `annotation.render.sync` 的口径）。
 */
export interface WindowListDto {
	windows: WindowListEntry[];
	foregroundHwnd: number;
	seq: number;
}

/**
 * 钉住目标失效（批 6B，`window.invalidated` 边沿）。sidecar 已经自己回退成自动跟随，
 * 控制面不做补救，只把「哪个句柄、为什么」透给设置页清选中态（`reason` 真相源 `window.rs:90`）。
 */
export interface WindowInvalidatedDto {
	hwnd: number;
	reason: WindowInvalidReason;
}

export interface AppSnapshotDto {
	enabled: boolean;
	/** FR-15 标注态：true=overlay 接收鼠标（绘制/文本），false=整层点击穿透。 */
	annotationMode: boolean;
	tool: ToolStateDto;
	annotations: AnnotationDto[];
	canUndo: boolean;
	canRedo: boolean;
	/** 最近一次 annotation.render.sync 的 seq。 */
	seq: number;
	sidecar: SidecarSnapshotDto;
	settings: Settings;
}

export interface IpcResultDto {
	ok: boolean;
	error?: string;
	issues?: SettingIssue[];
}

/** preload 暴露到 window.guideSense 的方法名清单（与 IPC_CHANNELS 一一对应）。 */
export const RENDERER_METHODS = [
	"getState",
	"onStateChanged",
	"commitAnnotation",
	"removeAnnotation",
	"undo",
	"redo",
	"clearLayer",
	"setTool",
	"getSettings",
	"setSettings",
	"setToolbarVisible",
	"setOverlayInteractive",
	"getSidecarStatus",
	"onSidecarStatus",
	"onScriptStatusChanged",
	// 批 6B：显式选定演示窗口。`requestWindowList`/`setWindowTarget` 是 invoke，
	// 另两个是订阅推送（列表到达、目标失效）。加方法必须同步这里，否则 helper 层放行而桥层拒绝。
	"requestWindowList",
	"setWindowTarget",
	"onWindowListChanged",
	"onWindowInvalidated",
	"toggleMirrorZoom",
	"toggleMagnifier",
] as const;
