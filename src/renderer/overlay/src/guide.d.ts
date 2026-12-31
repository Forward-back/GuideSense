/**
 * window.guideSense 的渲染侧最小声明。
 * 渲染包不引用 preload 包（tsconfig references 只有 shared，既有配置不动）；
 * 权威形状在 src/preload/src/channels.ts，字段名漂移会在主进程校验层暴露（骨架可接受，见报告）。
 */

import type { Settings } from "@guidesense/shared";

interface GdPoint {
	x: number;
	y: number;
}

interface GdAnnotation {
	id: string;
	tool: string;
	points: GdPoint[];
	color: string;
	lineWidth: number;
	text?: string;
	fontSize?: number;
	createdAt: number;
}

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
	tool: GdTool;
	annotations: GdAnnotation[];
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
	commitAnnotation(a: GdAnnotation): Promise<GdResult>;
	removeAnnotation(id: string): Promise<GdResult>;
	undo(): Promise<GdResult>;
	redo(): Promise<GdResult>;
	clearLayer(): Promise<GdResult>;
	setTool(p: Partial<GdTool>): Promise<GdResult>;
	getSettings(): Promise<{ settings: Settings }>;
	setSettings(p: Record<string, unknown>): Promise<GdResult>;
	setToolbarVisible(v: boolean): Promise<GdResult>;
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
