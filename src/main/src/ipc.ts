/**
 * ipcMain 注册 + 入参校验。所有通道 invoke 化（request/response），
 * 推送通道（state.changed / sidecar.status.changed）由 WindowsManager.broadcast 走。
 * 约束：contextIsolation 开、nodeIntegration 关、无 @electron/remote。
 */

import { ipcMain } from "electron";
import type { SettingIssue, Settings } from "@guidesense/shared";
import {
	IPC_CHANNELS,
	type AppSnapshotDto,
	type IpcResultDto,
	type SidecarSnapshotDto,
	type ToolKindDto,
	type ToolStateDto,
} from "@guidesense/preload/out/channels.js";

export { IPC_CHANNELS };

const TOOL_KINDS: readonly ToolKindDto[] = ["pen", "highlighter", "eraser", "text"];

export interface IpcDeps {
	getSnapshot(): AppSnapshotDto;
	commitAnnotation(raw: unknown): IpcResultDto;
	removeAnnotation(id: unknown): IpcResultDto;
	undo(): IpcResultDto;
	redo(): IpcResultDto;
	clearLayer(): IpcResultDto;
	setTool(patch: unknown): IpcResultDto;
	getSettingsView(): { settings: Settings; issues: SettingIssue[]; backedUpTo?: string };
	updateSettings(partial: unknown): IpcResultDto;
	setToolbarVisible(visible: boolean): void;
	setOverlayInteractive(on: boolean): void; // FR-15 标注态请求（state.setAnnotationMode：含 textFocus 与广播）
	getSidecar(): SidecarSnapshotDto;
	toggleMirrorZoom(): IpcResultDto;
	toggleMagnifier(): IpcResultDto;
}

function expectBoolean(value: unknown, channel: string): boolean {
	if (typeof value !== "boolean") throw new Error(`${channel}: expected boolean, got ${typeof value}`);
	return value;
}

function expectId(value: unknown, channel: string): string {
	if (typeof value !== "string" || value.length === 0 || value.length > 64) {
		throw new Error(`${channel}: expected short string id`);
	}
	return value;
}

function expectObject(value: unknown, channel: string): Record<string, unknown> {
	if (typeof value !== "object" || value === null || Array.isArray(value)) {
		throw new Error(`${channel}: expected object`);
	}
	return value as Record<string, unknown>;
}

export function registerIpc(deps: IpcDeps): () => void {
	ipcMain.handle(IPC_CHANNELS.stateGet, () => deps.getSnapshot());
	ipcMain.handle(IPC_CHANNELS.annotationCommit, (_e, raw: unknown) => deps.commitAnnotation(raw));
	ipcMain.handle(IPC_CHANNELS.annotationRemove, (_e, id: unknown) => deps.removeAnnotation(expectId(id, "annotation.remove")));
	ipcMain.handle(IPC_CHANNELS.annotationUndo, () => deps.undo());
	ipcMain.handle(IPC_CHANNELS.annotationRedo, () => deps.redo());
	ipcMain.handle(IPC_CHANNELS.annotationClearLayer, () => deps.clearLayer());
	ipcMain.handle(IPC_CHANNELS.toolSet, (_e, patch: unknown) => {
		const p = expectObject(patch, "tool.set");
		if (p.kind !== undefined && !TOOL_KINDS.includes(p.kind as ToolKindDto)) {
			return { ok: false, error: `unknown tool: ${String(p.kind)}` };
		}
		if (p.color !== undefined && (typeof p.color !== "string" || !/^#[0-9a-fA-F]{6}$/.test(p.color))) {
			return { ok: false, error: "color must be #rrggbb" };
		}
		if (p.lineWidth !== undefined && (typeof p.lineWidth !== "number" || p.lineWidth <= 0 || p.lineWidth > 200)) {
			return { ok: false, error: "lineWidth out of range" };
		}
		return deps.setTool(p);
	});
	ipcMain.handle(IPC_CHANNELS.settingsGet, () => deps.getSettingsView());
	ipcMain.handle(IPC_CHANNELS.settingsSet, (_e, partial: unknown) => deps.updateSettings(expectObject(partial, "settings.set")));
	ipcMain.handle(IPC_CHANNELS.toolbarVisibility, (_e, v: unknown) => {
		const visible = expectBoolean(v, "toolbar.visibility");
		deps.setToolbarVisible(visible);
		return { ok: true };
	});
	ipcMain.handle(IPC_CHANNELS.overlaySetInteractive, (_e, v: unknown) => {
		const on = expectBoolean(v, "overlay.setInteractive");
		deps.setOverlayInteractive(on);
		return { ok: true };
	});
	ipcMain.handle(IPC_CHANNELS.sidecarStatus, () => deps.getSidecar());
	ipcMain.handle(IPC_CHANNELS.zoomMirrorToggle, () => deps.toggleMirrorZoom());
	ipcMain.handle(IPC_CHANNELS.magnifierToggle, () => deps.toggleMagnifier());

	// 返回注销函数（quit 路径对称清理）
	return () => {
		for (const ch of Object.values(IPC_CHANNELS)) {
			// 推送通道没有 handler，跳过（否则 removeHandler 抛 "No handler registered"）。
			if (
				ch === IPC_CHANNELS.stateChanged ||
				ch === IPC_CHANNELS.sidecarStatusChanged ||
				ch === IPC_CHANNELS.scriptStatusChanged
			) continue;
			ipcMain.removeHandler(ch);
		}
	};
}

export function okIssueWrap(issues: SettingIssue[]): IpcResultDto {
	return issues.length === 0 ? { ok: true } : { ok: true, issues };
}
