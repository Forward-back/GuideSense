/**
 * Electron 主进程入口：生命周期 + 模块接线（运行时状态与快照组装在 state.ts，
 * 环境变量解析在 env.ts，托盘在 tray.ts）。
 *
 * 启动序列（whenReady）：读设置 → 建窗口 → 起 sidecar → 注册热键 → 托盘。
 * 退出序列（before-quit）：注销热键 → 发 shutdown 并等优雅退出（超时 kill 兜底）
 * → 销毁全部窗口（topmost 不留）。
 *
 * 缺 sidecar exe 时不 spawn，状态停在 offline——骨架要在没有 native 的情况下也能起 UI。
 */

import { app } from "electron";
import { existsSync } from "node:fs";
import { SETTING_DEFAULTS } from "@guidesense/shared";
import { registerHotkeys, unregisterHotkeys } from "./hotkeys.js";
import { IPC_CHANNELS, registerIpc } from "./ipc.js";
import { SettingsStore, loadSettingsFrom } from "./settings.js";
import { SidecarSupervisor } from "./sidecar/supervisor.js";
import { createTray } from "./tray.js";
import { readGsEnv } from "./env.js";
import {
	appState,
	buildHotkeyHandlers,
	buildIpcDeps,
	emitState,
	onAnnotationsChanged,
	onSettingsChanged,
	t,
	updateSettings,
} from "./state.js";
import { AnnotationHistory } from "./annotation/history.js";
import { WindowsManager } from "./windows.js";
import type { Tray } from "electron";

let tray: Tray | null = null;
let unregisterIpc: (() => void) | null = null;
let quitting = false;

function bootstrap(): void {
	const env = readGsEnv();
	const dir = app.getPath("userData");
	const loaded = loadSettingsFrom(dir);
	appState.store = new SettingsStore(dir, loaded, onSettingsChanged);

	const preloadPath = require.resolve("@guidesense/preload");
	// IPC 注册必须先于建窗：renderer 一加载就 invoke("state.get")，晚注册即
	// "No handler registered for 'state.get'"（2026-12-29 dev 日志实测竞态）。
	appState.history = new AnnotationHistory(onAnnotationsChanged);
	unregisterIpc = registerIpc(buildIpcDeps());
	appState.windows = new WindowsManager({
		preloadPath,
		targets: env.renderers,
		onWindowsChanged: () => appState.sidecar?.registerWindows(),
	});
	appState.windows.create();
	appState.windows.applySettings(appState.store.get());

	appState.windows.setToolbarVisible(appState.store.get().enabled && appState.toolbarUserVisible);

	if (env.sidecarExe && existsSync(env.sidecarExe)) {
		appState.sidecar = new SidecarSupervisor({
			exePath: env.sidecarExe,
			pipeName: env.pipeName,
			token: env.token,
			appVersion: app.getVersion(),
			// 转换合理：Settings 的键名本身就是点式字面量，线格式按 JSON 对象处理
			buildHelloSettings: () =>
				(appState.store?.get() ?? SETTING_DEFAULTS) as unknown as Record<string, unknown>,
			buildWindows: () => appState.windows?.getRegisteredWindows() ?? [],
		});
		appState.sidecar.on("status", (snap) => {
			appState.windows?.broadcast(IPC_CHANNELS.sidecarStatusChanged, snap);
			// 上线（首连或重连）即回放一次当前设置：否则 sidecar 保持默认态，
			// 持久化的 mirror/magnifier 开关联在用户下次改设置前根本不会下发——
			// 表现为工具条按钮“没反应”（stage 不出现）。push 幂等，重连安全。
			if (snap.status === "online") onSettingsChanged(appState.store?.get() ?? SETTING_DEFAULTS);
		});
		appState.sidecar.on("degrade", () => emitState());
		appState.sidecar.start();
	} else {
		console.warn(`[main] sidecar exe 不存在，跳过 spawn: ${env.sidecarExe || "(未设 GS_SIDECAR_EXE)"}`);
	}

	registerHotkeys(buildHotkeyHandlers());
	tray = createTray({
		tr: t,
		toggleMaster: () => updateSettings({ enabled: !(appState.store?.get().enabled ?? false) }),
		openSettings: () => appState.windows?.openSettings(),
		retrySidecar: () => appState.sidecar?.retry(),
		showToolbar: () => appState.windows?.setToolbarVisible(true),
		quit: () => void app.quit(),
	});
	emitState();
}

async function shutdown(): Promise<void> {
	unregisterHotkeys();
	unregisterIpc?.();
	unregisterIpc = null;
	await appState.sidecar?.stop(); // 发 shutdown → 等 1.5s → child.kill() 兜底
	appState.sidecar = null;
	tray?.destroy();
	tray = null;
	appState.windows?.destroyAll();
	appState.windows = null;
	appState.history = null;
	appState.store = null;
}

// ── 生命周期 ───────────────────────────────────────────────────
if (!app.requestSingleInstanceLock()) {
	app.quit();
} else {
	app.on("second-instance", () => appState.windows?.openSettings());

	void app.whenReady().then(() => {
		bootstrap();
	});

	app.on("before-quit", (event) => {
		if (quitting) return;
		quitting = true;
		event.preventDefault();
		void shutdown().finally(() => app.exit(0));
	});

	// 骨架不因窗口关光而退出（关窗=隐藏，托盘 quit 走 app.quit()）
	app.on("window-all-closed", () => {
		/* no-op：M1 不做会话窗 */
	});
}
