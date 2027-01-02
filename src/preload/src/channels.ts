/**
 * IPC 通道名单 + 线型 DTO——单一权威定义处。
 *
 * 说明（交付偏差，见报告）：任务书要求 IPC_CHANNELS 收在 main/ipc.ts，但 preload 包
 * 无法反向依赖 main（main 依赖 preload 取脚本路径，成环），故常量与跨进程 DTO 定义在
 * preload 包，`src/main/src/ipc.ts` 从这里 import——仍是"单一 const 对象"。
 */

import type { ScriptState, SettingIssue, Settings } from "@guidesense/shared";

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
	"toggleMirrorZoom",
	"toggleMagnifier",
] as const;
