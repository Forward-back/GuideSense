/**
 * 主进程内的可变状态与派生广播：settings / windows / annotation / sidecar 单例 + 快照组装。
 * 从 index.ts 拆出——index 只做生命周期与接线，可读写的运行时状态集中在这里。
 */

import { DRAW_STYLE, SETTING_DEFAULTS, translate, type Locale, type SettingIssue } from "@guidesense/shared";
import { IPC_CHANNELS, okIssueWrap, type IpcDeps } from "./ipc.js";
import type { HotkeyHandlers } from "./hotkeys.js";
import type { AppSnapshotDto, SidecarSnapshotDto, ToolStateDto } from "@guidesense/preload/out/channels.js";
import type { AnnotationHistory } from "./annotation/history.js";
import type { SettingsStore } from "./settings.js";
import type { SidecarSupervisor } from "./sidecar/supervisor.js";
import type { WindowsManager } from "./windows.js";

export const appState = {
	store: null as SettingsStore | null,
	windows: null as WindowsManager | null,
	history: null as AnnotationHistory | null,
	sidecar: null as SidecarSupervisor | null,
	/** 当前绘图工具（toolbar 消息驱动，overlay 从快照读）。 */
	tool: {
		kind: "pen",
		color: DRAW_STYLE.palette[0] ?? "#FF3B30",
		lineWidth: DRAW_STYLE.lineWidthsLogicalPx.pen ?? 4,
	} as ToolStateDto,
	/** 用户手动隐藏工具条 ≠ 关掉主开关；enabled=false 时两者都藏。 */
	toolbarUserVisible: true,
};

export function t(key: Parameters<typeof translate>[1]): string {
	const locale: Locale = appState.store?.get()["system.language"] ?? "zh-CN";
	try {
		return translate(locale, key);
	} catch {
		return key; // i18n 缺键回落原文，不崩
	}
}

export function offlineSnapshot(): SidecarSnapshotDto {
	return {
		status: "offline",
		detail: "sidecar not started",
		capabilities: null,
		appVersion: null,
		windowsEdition: null,
		degraded: [],
	};
}

export function buildSnapshot(): AppSnapshotDto {
	const settings = appState.store?.get() ?? SETTING_DEFAULTS;
	return {
		enabled: settings.enabled,
		tool: appState.tool,
		annotations: appState.history?.list() ?? [],
		canUndo: appState.history?.canUndo ?? false,
		canRedo: appState.history?.canRedo ?? false,
		seq: appState.history?.peekSeq() ?? 0,
		sidecar: appState.sidecar?.getSnapshot() ?? offlineSnapshot(),
		settings,
	};
}

export function emitState(): void {
	appState.windows?.broadcast(IPC_CHANNELS.stateChanged, buildSnapshot());
}

/** 批注层任何变化：广播 renderer + 单调 seq 推 sidecar（§4.2 渲染所有权）。 */
export function onAnnotationsChanged(): void {
	if (!appState.history) return;
	const payload = appState.history.toRenderSync();
	appState.sidecar?.sendRenderSync(payload.seq, payload.annotations);
	emitState();
}

export function onSettingsChanged(settings: AppSnapshotDto["settings"]): void {
	if (!appState.windows) return;
	appState.windows.applySettings(settings); // overlay 显隐 + 捕获排除（工具条显隐由 toolbarAllowed 约束）
	appState.sidecar?.sendConfigUpdate(settings as unknown as Record<string, unknown>); // 全量快照（ADR-0007 决策 6）
	appState.sidecar?.sendMaster(settings.enabled);
	// 镜像/放大镜同时走显式消息（native zoom.enabled.set/magnifier.set 即时生效，
	// config.update 只是快照兜底）
	appState.sidecar?.sendZoomEnabled(settings.enabled && settings["zoom.mirrorEnabled"]);
	appState.sidecar?.sendMagnifier(settings.enabled && settings["magnifier.enabled"], settings["magnifier.scale"]);
	emitState();
}

export function updateSettings(partial: unknown): ReturnType<IpcDeps["updateSettings"]> {
	if (!appState.store) return { ok: false, error: "settings not ready" };
	const issues: SettingIssue[] = appState.store.update(partial);
	return okIssueWrap(issues);
}

export function setOverlayInteractive(on: boolean): void {
	appState.windows?.setInteractive(on);
	appState.sidecar?.sendTextFocus(on); // 文本态暂停拾取，防镜像抢焦点
}

export function buildHotkeyHandlers(): HotkeyHandlers {
	return {
		toggleMaster: () => updateSettings({ enabled: !(appState.store?.get().enabled ?? false) }),
		toggleMirrorZoom: () => updateSettings({ "zoom.mirrorEnabled": !(appState.store?.get()["zoom.mirrorEnabled"] ?? false) }),
		toggleMagnifier: () => updateSettings({ "magnifier.enabled": !(appState.store?.get()["magnifier.enabled"] ?? false) }),
		togglePen: () => {
			appState.tool.kind = "pen";
			emitState();
		},
		toggleEraser: () => {
			appState.tool.kind = "eraser";
			emitState();
		},
		toggleText: () => {
			appState.tool.kind = "text";
			setOverlayInteractive(true); // 文本态要真正聚焦窗口，IME 才可用
			emitState();
		},
		undo: () => appState.history?.undo(),
		redo: () => appState.history?.redo(),
		clearLayer: () => appState.history?.clearLayer(),
		cycleHighlightMode: () => {
			if (!appState.store) return;
			const cur = appState.store.get();
			const next = !cur["fx.spotlight"]; // 骨架：spotlight 与高亮环二选一轮换
			updateSettings({ "fx.spotlight": next, "fx.highlightRing": !next });
		},
	};
}

export function buildIpcDeps(): IpcDeps {
	return {
		getSnapshot: buildSnapshot,
		commitAnnotation: (raw) => {
			if (!appState.history) return { ok: false, error: "not ready" };
			const r = appState.history.add(raw);
			return r.ok ? { ok: true } : r;
		},
		removeAnnotation: (id) => {
			if (!appState.history || typeof id !== "string") return { ok: false, error: "not ready" };
			return { ok: appState.history.remove(id) };
		},
		undo: () => {
			appState.history?.undo();
			return { ok: true };
		},
		redo: () => {
			appState.history?.redo();
			return { ok: true };
		},
		clearLayer: () => {
			appState.history?.clearLayer();
			return { ok: true };
		},
		setTool: (patch) => {
			const p = patch as Partial<ToolStateDto>;
			if (p.kind !== undefined) appState.tool.kind = p.kind;
			if (p.color !== undefined) appState.tool.color = p.color;
			if (p.lineWidth !== undefined) appState.tool.lineWidth = p.lineWidth;
			if (p.kind === "text") setOverlayInteractive(true);
			else if (appState.tool.kind !== "text") setOverlayInteractive(false);
			emitState();
			return { ok: true };
		},
		getSettingsView: () => ({
			settings: appState.store?.get() ?? SETTING_DEFAULTS,
			issues: appState.store?.initialIssues ?? [],
			...(appState.store?.backedUpTo ? { backedUpTo: appState.store.backedUpTo } : {}),
		}),
		updateSettings,
		setToolbarVisible: (visible) => {
			appState.toolbarUserVisible = visible;
			appState.windows?.setToolbarVisible(visible && (appState.store?.get().enabled ?? false));
		},
		setOverlayInteractive,
		getSidecar: () => appState.sidecar?.getSnapshot() ?? offlineSnapshot(),
		toggleMirrorZoom: () => updateSettings({ "zoom.mirrorEnabled": !(appState.store?.get()["zoom.mirrorEnabled"] ?? false) }),
		toggleMagnifier: () => updateSettings({ "magnifier.enabled": !(appState.store?.get()["magnifier.enabled"] ?? false) }),
	};
}
