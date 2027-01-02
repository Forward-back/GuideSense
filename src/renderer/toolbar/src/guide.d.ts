/** window.guideSense 最小声明（权威形状在 src/preload/src/channels.ts；同 overlay 包的说明）。 */

import type { Settings, WindowInvalidReason } from "@guidesense/shared";

interface GdTool {
	kind: "pen" | "highlighter" | "eraser" | "text";
	color: string;
	lineWidth: number;
}

interface GdSidecar {
	status: string;
	detail: string;
	capabilities: {
		mirrorZoom: boolean;
		magnifier: boolean;
		capture: boolean;
		tracking: boolean;
		/** 批 3：低级输入钩子在场位（false ⇒ 快捷键由 globalShortcut 兜底）。 */
		inputHooks: boolean;
		/**
		 * 批 6C：舞台源（演示窗口）在场位。声明成可选是重点：老 sidecar 的 hello_ack 不带这个键，
		 * 取到的是 undefined。消费侧一律显式判 `=== true`（同 settings/src/window-picker.tsx:177），
		 * 不写 `?? true`、也不靠裸真值判断——「版本不够没有这个键」与「明确不支持」都得落到不可用，
		 * 而只有 `=== true` 这个形状能让人一眼看出缺键是被算进来的。
		 */
		windowTarget?: boolean;
	} | null;
	appVersion: string | null;
	windowsEdition: string | null;
	degraded: { feature: string; reason: string; detail: string }[];
	/** 钉住的舞台源句柄，null = 未钉住（自动跟随前台）。真相源是 Outbox.lastWindowTarget。 */
	windowTarget?: number | null;
	/**
	 * 最近一次 window.invalidated（批 6C）。主进程推这条的同时已经 emitState
	 * （src/main/src/state.ts:244-247），所以工具条靠现有的 onStateChanged 就能拿到，
	 * 不必另订 onWindowInvalidated。reason 声明成协议 union，但线上仍可能因 sidecar 版本漂移
	 * 到达未知字符串——消费侧（shared 的 stageSourceLabel）按字符串兜底。
	 */
	windowInvalidated?: { hwnd: number; reason: WindowInvalidReason } | null;
}

interface GdSnapshot {
	enabled: boolean;
	/** FR-15 标注态（权威在 preload channels AppSnapshotDto）。 */
	annotationMode: boolean;
	tool: GdTool;
	annotations: unknown[];
	canUndo: boolean;
	canRedo: boolean;
	seq: number;
	sidecar: GdSidecar;
	settings: Settings;
}

interface GdResult {
	ok: boolean;
	error?: string;
}

interface GdApi {
	getState(): Promise<GdSnapshot>;
	onStateChanged(cb: (s: GdSnapshot) => void): () => void;
	setTool(p: Partial<GdTool>): Promise<GdResult>;
	undo(): Promise<GdResult>;
	redo(): Promise<GdResult>;
	clearLayer(): Promise<GdResult>;
	setToolbarVisible(v: boolean): Promise<GdResult>;
	/** FR-15 标注态请求（通道名沿用 overlay.setInteractive）。 */
	setOverlayInteractive(v: boolean): Promise<GdResult>;
	getSidecarStatus(): Promise<GdSidecar>;
	onSidecarStatus(cb: (s: GdSidecar) => void): () => void;
	toggleMirrorZoom(): Promise<GdResult>;
	toggleMagnifier(): Promise<GdResult>;
}

declare global {
	interface Window {
		readonly guideSense: GdApi;
	}
}

export {};
