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
	// 批 6B 显式选定演示窗口：`window.list` 是「请求一次枚举」（结果走推送通道 `window.list.changed`
	// 与快照，不在这个 invoke 的返回值里——同步返回只能带回闸门结果，列表要等 sidecar 回帧）；
	// `window.target.set` 的 `null` = 取消钉住回自动跟随。两者都回 `IpcResultDto` 供设置页提示原因。
	requestWindowList(): IpcResultDto;
	setWindowTarget(hwnd: number | null): IpcResultDto;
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

/**
 * 批 6B：钉住目标的入参——正整数 HWND 或 `null`（`null` 是合法值，别当缺失）。
 * 上限 `Number.MAX_SAFE_INTEGER`（2^53-1）：线上字段是 u64，但 JS 超过 2^53 就不再精确，
 * `frames.ts` 的 `windowListFromPayload()` 对 sidecar 下来的条目用的是同一条判据，两边要对称。
 * 非整数也挡掉：`2.5` 只可能是渲染层的 bug，不是「取消钉住」——放行会让一个对不上任何窗口的
 * 数进管线，sidecar 侧只会回「目标无效」，用户看到的是选了没反应。
 * 句柄本身是整数，不含屏幕内容，落日志安全（标题不落，见 `index.ts` 订阅处注释）。
 */
function expectHwndOrNull(value: unknown, channel: string): number | null {
	if (value === null) return null;
	if (typeof value !== "number" || !Number.isInteger(value) || value <= 0 || value > Number.MAX_SAFE_INTEGER) {
		throw new Error(`${channel}: expected positive safe integer or null, got ${typeof value}`);
	}
	return value;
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
	ipcMain.handle(IPC_CHANNELS.windowList, () => deps.requestWindowList());
	ipcMain.handle(IPC_CHANNELS.windowTargetSet, (_e, hwnd: unknown) => {
		// `null` 必须原样传到 deps：取消钉住是显式意图，与「没传参数」不是一回事。
		return deps.setWindowTarget(expectHwndOrNull(hwnd, "window.target.set"));
	});

	// 返回注销函数（quit 路径对称清理）
	return () => {
		for (const ch of Object.values(IPC_CHANNELS)) {
			// 推送通道没有 handler，跳过（否则 removeHandler 抛 "No handler registered"）。
			if (
				ch === IPC_CHANNELS.stateChanged ||
				ch === IPC_CHANNELS.sidecarStatusChanged ||
				ch === IPC_CHANNELS.scriptStatusChanged ||
				ch === IPC_CHANNELS.windowListChanged ||
				ch === IPC_CHANNELS.windowInvalidated
			) continue;
			ipcMain.removeHandler(ch);
		}
	};
}

export function okIssueWrap(issues: SettingIssue[]): IpcResultDto {
	return issues.length === 0 ? { ok: true } : { ok: true, issues };
}
