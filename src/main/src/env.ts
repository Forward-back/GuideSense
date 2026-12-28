/**
 * 编排脚本（scripts/dev.mjs）注入的 GS_* 环境变量集中解析。
 * 缺省值保证骨架在没有编排器时也能起：pipeName 用 pid 隔离，exe 空则不 spawn。
 */

export interface RendererTargets {
	overlay: string | null;
	toolbar: string | null;
	settings: string | null;
}

export interface GsEnv {
	pipeName: string;
	token: string;
	sidecarExe: string;
	renderers: RendererTargets;
}

export function readGsEnv(): GsEnv {
	return {
		pipeName: process.env.GS_PIPE_NAME ?? `guidesense-${process.pid}`,
		token: process.env.GS_SESSION_TOKEN ?? "",
		sidecarExe: process.env.GS_SIDECAR_EXE ?? "",
		renderers: {
			overlay: process.env.GS_RENDERER_OVERLAY ?? null,
			toolbar: process.env.GS_RENDERER_TOOLBAR ?? null,
			settings: process.env.GS_RENDERER_SETTINGS ?? null,
		},
	};
}
