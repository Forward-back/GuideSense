/**
 * Electron 主进程入口：生命周期 + 模块接线（运行时状态与快照组装在 state.ts，
 * 环境变量解析在 env.ts，托盘在 tray.ts）。
 *
 * 启动序列（whenReady）：读设置 → 建窗口 → 起 sidecar → 注册热键 → 托盘。
 * 退出序列（before-quit）：注销热键 → 销毁全部窗口（topmost 不留）→ 注销 IPC
 * → 发 shutdown 并等优雅退出（超时 kill 兜底）。窗口先死、IPC 后撤：反序会在
 * sidecar.stop() 的等待期留下「renderer 活着、handler 已摘」的空窗，工具条每秒的
 * state.get 会报 No handler registered（批 1）。
 *
 * 缺 sidecar exe 时不 spawn，状态停在 offline——骨架要在没有 native 的情况下也能起 UI。
 */

import { app, Menu } from "electron";
import { existsSync } from "node:fs";
import { SETTING_DEFAULTS } from "@guidesense/shared";
import { dispatchHotkeyAction, registerHotkeys, unregisterHotkeys } from "./hotkeys.js";
import { IPC_CHANNELS, registerIpc } from "./ipc.js";
import { SettingsStore, loadSettingsFrom } from "./settings.js";
import { SidecarSupervisor } from "./sidecar/supervisor.js";
import { createTray } from "./tray.js";
import { resolveToolbarVisibility } from "./toolbar-policy.js";
import { readGsEnv } from "./env.js";
import {
	appState,
	cancelBandReassert,
	buildHotkeyHandlers,
	buildIpcDeps,
	emitState,
	onAnnotationsChanged,
	onScriptStatus,
	onSettingsChanged,
	onSpotShownEdge,
	onWindowInvalidated,
	onWindowList,
	resetSpotEdgeState,
	resetScriptDispatchState,
	t,
	updateSettings,
} from "./state.js";
import { AnnotationHistory } from "./annotation/history.js";
import { WindowsManager } from "./windows.js";
import type { Tray } from "electron";

let tray: Tray | null = null;
let unregisterIpc: (() => void) | null = null;
let quitting = false;

/**
 * 撤掉默认应用菜单后（批 1：Windows 默认英文 File/Edit/View 菜单是视觉缺陷），
 * Ctrl+Shift+I 也随菜单一起没了；dev 构建补一个等价开关，打包构建不装。
 */
function enableDevToolsShortcut(): void {
	app.on("browser-window-created", (_event, win) => {
		win.webContents.on("before-input-event", (event, input) => {
			if (input.type === "keyDown" && input.control && input.shift && input.key.toLowerCase() === "i") {
				win.webContents.toggleDevTools();
				event.preventDefault();
			}
		});
	});
}

function bootstrap(): void {
	// 全应用无原生菜单（含设置窗）：三页都是自绘界面，默认菜单只有英文噪声
	Menu.setApplicationMenu(null);
	if (!app.isPackaged) enableDevToolsShortcut();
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

	// 意图与裁决结果分开传：windows 里存意图，显隐用裁决（批 1 OCR：原先把裁决结果当意图存，
	// 总开关关闭时的「显示工具条」会把意图吞掉，之后开总开关工具条再也不出现）。
	appState.windows.setToolbarVisible(
		resolveToolbarVisibility(appState.store.get().enabled, appState.toolbarUserVisible),
		appState.toolbarUserVisible,
	);

	// 批 3：快捷键执行表。两条触发链路（Rust 钩子 → inputShortcut 帧 / globalShortcut）共用同一套，
	// 且在 sidecar 构造之前就绪——订阅要挂在 start() 之前，否则启动竞态会丢掉最早的按键。
	const hotkeyHandlers = buildHotkeyHandlers();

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
			if (snap.status === "online") {
				// 新连接（或新进程）的 `fx.spot.shown` 代际从头计，先清掉上一轮的去重键，
				// 否则第一条边沿会被当成重复丢掉（见 `state.ts` 的 `resetSpotEdgeState`）。
				resetSpotEdgeState();
				// 脚本派发同理：新连接上的 sidecar 没有脚本，`lastScriptWanted` 若还留着上一次的
				// 生效值，`dispatchScript` 会一直早退、这条连接就再也发不出 `script.set`
				// （OCR 批 5C C3 低危）。重连补发目前靠 `Outbox.resend()` 兜着，但那是隐性耦合，
				// 这里显式复位（见 `state.ts` 的 `resetScriptDispatchState`）。
				resetScriptDispatchState();
				onSettingsChanged(appState.store?.get() ?? SETTING_DEFAULTS);
			}
		});
		appState.sidecar.on("degrade", () => emitState());
		// 批 3：sidecar 键盘钩子的快捷键动作走同一套处理器（Rust 是触发源，本进程只执行）。
		// 与 globalShortcut 不双触发：钩子在场时组合键在低级钩子里被吞，RegisterHotKey 收不到。
		appState.sidecar.on("inputShortcut", (action, pressed) => {
			dispatchHotkeyAction(hotkeyHandlers, action, pressed);
		});
		// 批 5C C2.5：压暗层的「亮了/灭了」边沿。特效层与压暗层都在 sidecar 线程里排，
		// 只有它自己知道层是否真建起来了；本进程据此重排 Electron 的置顶带（理由见
		// `state.ts` 的 `onSpotShownEdge`）。重连后层重建会再发一条边沿，不必另设补发。
		appState.sidecar.on("fxSpotShown", (shown, gen) => {
			// 真机 A4 验收的对照点（批 5C C2.5）：看到这条才算走的事件路径，没看到而层序仍正确
			// 就说明还是 120ms 兜底在起作用。日志不落屏幕内容，只有两个状态位。
			console.log(`[main] fx.spot.shown shown=${shown} gen=${gen}`);
			onSpotShownEdge(shown, gen);
		});
		// 批 5C C3：脚本装载结果（`script.status`）只推设置页显示，不做工具条黄点、不弹提示。
		// 日志刻意不打 `reason`——它可能含用户的脚本源码片段（AGENTS.md 安全基线：日志不落屏幕内容）。
		appState.sidecar.on("scriptStatus", (info) => {
			console.log(`[main] script.status state=${info.state} gen=${info.gen}`);
			onScriptStatus(info);
		});
		// 批 6B：候选窗口快照（`window.list`）。日志只有 `count=`/`foregroundHwnd=`/`seq=`——
		// 条目里的 `title` 属屏幕内容范畴，AGENTS.md 安全基线与 ADR-0009 补充 6 都要求不落
		// （`process` 允许落，但这条每收一次列表就一行，够了，不铺）。
		appState.sidecar.on("windowList", (info) => {
			const fg = info.foregroundHwnd; // 0 = sidecar 当下取不到前台窗口
			console.log(`[main] window.list count=${info.windows.length} foregroundHwnd=${fg} seq=${info.seq}`);
			onWindowList(info);
		});
		// 批 6B：钉住的目标没了（`window.invalidated`）。对面已自行回退自动跟随，这里只转发与记日志；
		// 载荷两个字段都是枚举量（句柄 + 原因），没有标题，可以落。
		appState.sidecar.on("windowInvalidated", (info) => {
			console.log(`[main] window.invalidated hwnd=${info.hwnd} reason=${info.reason}`);
			onWindowInvalidated(info);
		});
		appState.sidecar.start();
	} else {
		console.warn(`[main] sidecar exe 不存在，跳过 spawn: ${env.sidecarExe || "(未设 GS_SIDECAR_EXE)"}`);
	}

	registerHotkeys(hotkeyHandlers);
	// exe 缺失时 sidecar 为 null（上面已 warn），globalShortcut 这条链路照旧要注册。
	tray = createTray({
		tr: t,
		toggleMaster: () => updateSettings({ enabled: !(appState.store?.get().enabled ?? false) }),
		openSettings: () => appState.windows?.openSettings(),
		retrySidecar: () => appState.sidecar?.retry(),
		// 托盘「显示工具条」只登记用户意图，显隐仍由总开关裁决（批 1：直调 setToolbarVisible(true)
		// 会绕过 enabled 弹出工具条）。意图单独下传，总开关随后打开时工具条随意图回来。
		showToolbar: () => {
			appState.toolbarUserVisible = true;
			appState.windows?.setToolbarVisible(
				resolveToolbarVisibility(appState.store?.get().enabled ?? false, true),
				true,
			);
			emitState();
		},
		quit: () => void app.quit(),
	});
	emitState();
}

async function shutdown(): Promise<void> {
	unregisterHotkeys();
	cancelBandReassert(); // 聚光层序待办不能活过退出（回调会打到已销毁窗口）
	appState.windows?.destroyAll(); // 先毁 renderer：之后无人再 invoke
	appState.windows = null;
	unregisterIpc?.();
	unregisterIpc = null;
	await appState.sidecar?.stop(); // 发 shutdown → 等 1.5s → child.kill() 兜底
	appState.sidecar = null;
	tray?.destroy();
	tray = null;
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
