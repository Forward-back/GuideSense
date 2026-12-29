/**
 * 窗口工厂：三个窗口的 BrowserWindow 构造集中在此（windows.ts 只管生命周期与集合）。
 * 加载目标：dev 用编排器注入的 http URL，生产 file:// 到各自 dist/index.html。
 */

import { BrowserWindow } from "electron";
import { join } from "node:path";

export const TOOLBAR_W = 468;
export const TOOLBAR_H = 52;

type RendererPkg = "overlay" | "toolbar" | "settings";

function rendererDir(pkg: RendererPkg): string {
	// __dirname = src/main/out → up 两级 = src/
	return join(__dirname, "..", "..", "renderer", pkg);
}

function loadInto(win: BrowserWindow, devUrl: string | null, pkg: RendererPkg): void {
	if (devUrl) {
		void win.loadURL(devUrl);
		return;
	}
	void win.loadFile(join(rendererDir(pkg), "dist", "index.html"));
}

const baseWebPreferences = (preload: string): Electron.WebPreferences => ({
	preload,
	contextIsolation: true,
	nodeIntegration: false,
	// 沙箱化 preload 只能 require('electron')，本包 out/index.js 需 require('./channels.js')，
	// 故关沙箱（contextIsolation + nodeIntegration:false 保留；未来若上商店再改为打包单文件 preload）。
	sandbox: false,
});

/** overlay：铺满指定显示器；透明+穿透；默认不吃焦点（文本交互态由 setInteractive 翻转）。 */
export function createOverlayWindow(display: Electron.Display, preloadPath: string, devUrl: string | null): BrowserWindow {
	const win = new BrowserWindow({
		x: display.bounds.x,
		y: display.bounds.y,
		width: display.bounds.width,
		height: display.bounds.height,
		show: false,
		frame: false,
		transparent: true,
		alwaysOnTop: true,
		skipTaskbar: true,
		resizable: false,
		movable: false,
		minimizable: false,
		maximizable: false,
		hasShadow: false,
		focusable: false,
		backgroundColor: "#00000000",
		webPreferences: { ...baseWebPreferences(preloadPath), backgroundThrottling: false }, // §13.3：动画不因后台节流掉帧
	});
	win.setAlwaysOnTop(true, "screen-saver");
	// 默认整层穿透 + forward（hover 事件仍可透传给网页），绘制/文本态由 setInteractive 关闭
	win.setIgnoreMouseEvents(true, { forward: true });
	win.once("ready-to-show", () => {
		if (!win.isDestroyed()) win.showInactive();
	});
	loadInto(win, devUrl, "overlay");
	return win;
}

/** toolbar：小尺寸置顶条；拖拽由渲染层 -webkit-app-region: drag 实现。 */
export function createToolbarWindow(workArea: Electron.Rectangle, preloadPath: string, devUrl: string | null): BrowserWindow {
	const win = new BrowserWindow({
		x: workArea.x + Math.round((workArea.width - TOOLBAR_W) / 2),
		y: workArea.y + 12,
		width: TOOLBAR_W,
		height: TOOLBAR_H,
		show: false,
		frame: false,
		alwaysOnTop: true,
		skipTaskbar: true,
		resizable: false,
		maximizable: false,
		minimizable: false,
		backgroundColor: "#17171a",
		webPreferences: baseWebPreferences(preloadPath),
	});
	win.setAlwaysOnTop(true, "floating");
	win.once("ready-to-show", () => {
		if (!win.isDestroyed()) win.showInactive();
	});
	loadInto(win, devUrl, "toolbar");
	return win;
}

/** settings：普通窗口（不置顶、进任务栏），按需创建。 */
export function createSettingsWindow(preloadPath: string, devUrl: string | null): BrowserWindow {
	const win = new BrowserWindow({
		width: 760,
		height: 600,
		minWidth: 560,
		minHeight: 420,
		show: false,
		skipTaskbar: false,
		title: "GuideSense 设置",
		webPreferences: baseWebPreferences(preloadPath),
	});
	loadInto(win, devUrl, "settings");
	return win;
}
