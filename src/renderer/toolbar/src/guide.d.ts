/** window.guideSense 最小声明（权威形状在 src/preload/src/channels.ts；同 overlay 包的说明）。 */

import type { Settings } from "@guidesense/shared";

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
	} | null;
	appVersion: string | null;
	windowsEdition: string | null;
	degraded: { feature: string; reason: string; detail: string }[];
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
