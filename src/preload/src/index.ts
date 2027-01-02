/**
 * 桥接层：contextBridge 暴露最小类型化 API（contextIsolation 开、nodeIntegration 关）。
 * 所有方法都是 ipcRenderer.invoke 的薄包装——参数校验在主进程做，这里只守通道名。
 */

import { contextBridge, ipcRenderer, type IpcRendererEvent } from "electron";
import {
	IPC_CHANNELS,
	type AnnotationDto,
	type AppSnapshotDto,
	type IpcResultDto,
	type SettingIssueLike,
	type ScriptStatusDto,
	type SidecarSnapshotDto,
	type ToolStateDto,
	type WindowInvalidatedDto,
	type WindowListDto,
} from "./channels.js";

type Unsub = () => void;

function on(channel: string, cb: (payload: unknown) => void): Unsub {
	const listener = (_e: IpcRendererEvent, payload: unknown): void => cb(payload);
	ipcRenderer.on(channel, listener);
	return () => ipcRenderer.removeListener(channel, listener);
}

const api = {
	getState: (): Promise<AppSnapshotDto> => ipcRenderer.invoke(IPC_CHANNELS.stateGet),
	onStateChanged: (cb: (s: AppSnapshotDto) => void): Unsub => on(IPC_CHANNELS.stateChanged, (p) => cb(p as AppSnapshotDto)),

	commitAnnotation: (a: AnnotationDto): Promise<IpcResultDto> => ipcRenderer.invoke(IPC_CHANNELS.annotationCommit, a),
	removeAnnotation: (id: string): Promise<IpcResultDto> => ipcRenderer.invoke(IPC_CHANNELS.annotationRemove, id),
	undo: (): Promise<IpcResultDto> => ipcRenderer.invoke(IPC_CHANNELS.annotationUndo),
	redo: (): Promise<IpcResultDto> => ipcRenderer.invoke(IPC_CHANNELS.annotationRedo),
	clearLayer: (): Promise<IpcResultDto> => ipcRenderer.invoke(IPC_CHANNELS.annotationClearLayer),
	setTool: (patch: Partial<ToolStateDto>): Promise<IpcResultDto> => ipcRenderer.invoke(IPC_CHANNELS.toolSet, patch),

	getSettings: (): Promise<{
		settings: AppSnapshotDto["settings"];
		issues: SettingIssueLike[];
		backedUpTo?: string;
	}> =>
		ipcRenderer.invoke(IPC_CHANNELS.settingsGet),
	setSettings: (partial: Record<string, unknown>): Promise<IpcResultDto> =>
		ipcRenderer.invoke(IPC_CHANNELS.settingsSet, partial),

	setToolbarVisible: (visible: boolean): Promise<IpcResultDto> =>
		ipcRenderer.invoke(IPC_CHANNELS.toolbarVisibility, visible),
	setOverlayInteractive: (interactive: boolean): Promise<IpcResultDto> =>
		ipcRenderer.invoke(IPC_CHANNELS.overlaySetInteractive, interactive),

	getSidecarStatus: (): Promise<SidecarSnapshotDto> => ipcRenderer.invoke(IPC_CHANNELS.sidecarStatus),
	onSidecarStatus: (cb: (s: SidecarSnapshotDto) => void): Unsub =>
		on(IPC_CHANNELS.sidecarStatusChanged, (p) => cb(p as SidecarSnapshotDto)),

	/** 批 5C C3：脚本装载结果边沿（`script.status`）。设置页据此显示「生效中/装载失败/已停用+原因」。 */
	onScriptStatusChanged: (cb: (i: ScriptStatusDto) => void): Unsub =>
		on(IPC_CHANNELS.scriptStatusChanged, (p) => cb(p as ScriptStatusDto)),

	// 批 6B 显式选定演示窗口。返回值只表示「请求已受理 / 意图已登记」（`IpcResultDto`）：
	// 列表内容走 `onWindowListChanged` 的推送，钉住态可从快照的 `windowTarget` 复核。
	// 校验（正整数或 null）在主进程 `ipc.ts` 的 `expectHwndOrNull`，这里只守通道名（文件头口径）。
	requestWindowList: (): Promise<IpcResultDto> => ipcRenderer.invoke(IPC_CHANNELS.windowList),
	setWindowTarget: (hwnd: number | null): Promise<IpcResultDto> =>
		ipcRenderer.invoke(IPC_CHANNELS.windowTargetSet, hwnd),
	/** 候选窗口快照到达（`window.list`）。标题在此过界到界面——只渲染，别写日志（ADR-0009 补充 6）。 */
	onWindowListChanged: (cb: (i: WindowListDto) => void): Unsub =>
		on(IPC_CHANNELS.windowListChanged, (p) => cb(p as WindowListDto)),
	/** 钉住的目标已失效（`window.invalidated`）：sidecar 已回退自动跟随，设置页据此清选中态并说明原因。 */
	onWindowInvalidated: (cb: (i: WindowInvalidatedDto) => void): Unsub =>
		on(IPC_CHANNELS.windowInvalidated, (p) => cb(p as WindowInvalidatedDto)),

	toggleMirrorZoom: (): Promise<IpcResultDto> => ipcRenderer.invoke(IPC_CHANNELS.zoomMirrorToggle),
	toggleMagnifier: (): Promise<IpcResultDto> => ipcRenderer.invoke(IPC_CHANNELS.magnifierToggle),
};

export type GuideSenseApi = typeof api;

contextBridge.exposeInMainWorld("guideSense", api);
