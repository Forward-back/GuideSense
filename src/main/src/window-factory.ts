/**
 * 窗口工厂：三个窗口的 BrowserWindow 构造集中在此（windows.ts 只管生命周期与集合）。
 * 加载目标：dev 用编排器注入的 http URL，生产 file:// 到各自 dist/index.html。
 */

import { BrowserWindow } from "electron";
import { join } from "node:path";

// 工具条窗口的宽是「胶囊 + 投影余量」，不是靠预算内容宽度凑出来的：渲染层 .gs-bar 取 width:100%，
// 所以 860 − 左右各 8px 透明带 = 胶囊 844；内容富余由状态区吃掉、不足由渲染层的 @container
// 逐级撤下文字（见 toolbar/src/styles.css），任何语言/状态/DPI/宽度组合都不会重叠或被窗边裁切，
// 于是窗口宽度不再是「渲染正确」的前提。高度 76 = 上 6 + 胶囊 52 + 下 18（投影尾端）。
// 账目见 docs/05-界面设计规范.md §13.2。
export const TOOLBAR_W = 860;
export const TOOLBAR_H = 76;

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
	// 恢复 renderer OS 沙箱（2026-12-29，M2 清单项）。沙箱化 preload 只能 require('electron')
	// 及沙箱白名单内置，故 preload 经 esbuild 打包为单文件（scripts/build-preload.mjs：
	// bundle:true / external:['electron'] / format:cjs），把相对依赖 ./channels.js 内联，
	// 产物即 @guidesense/preload 的 main（out/preload.js）。原"关沙箱"理由（index.js 需
	// require('./channels.js')）已随单文件打包消除。
	sandbox: true,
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
	// 默认整层穿透，**不开 forward**：forward 会向本窗合成 WM_MOUSEMOVE（Electron #54803），
	// Chromium 按 CSS 光标 SetCursor，与底下窗口的 WM_SETCURSOR 每帧互抢 → 光标频闪；
	// 且穿透态 pointerdown 永不达本窗，绘制链路本来就走不通（FR-15 标注态才接管鼠标）。
	// hover 无需 forward：WS_EX_TRANSPARENT 下系统本就把命中与移动给底层窗口。
	win.setIgnoreMouseEvents(true);
	win.once("ready-to-show", () => {
		if (!win.isDestroyed()) win.showInactive();
	});
	loadInto(win, devUrl, "overlay");
	return win;
}

/** toolbar：小尺寸置顶条；拖拽由渲染层 -webkit-app-region: drag 实现。 */
export function createToolbarWindow(workArea: Electron.Rectangle, preloadPath: string, devUrl: string | null): BrowserWindow {
	// 小屏（或高缩放下 workArea 变窄）时按工作区收：胶囊 width:100% 会跟着缩，状态区先截断——
	// 不会溢出屏幕，也不需要重算内容宽度。
	const w = Math.min(TOOLBAR_W, workArea.width);
	const win = new BrowserWindow({
		x: workArea.x + Math.round((workArea.width - w) / 2),
		y: workArea.y + 16, // + 渲染层 #root 的 6px 上余量 ≈ 胶囊顶边落在屏幕上沿 22px 处（与改前一致）
		width: w,
		height: TOOLBAR_H,
		show: false,
		frame: false,
		// Apple 材质档（docs/05-界面设计规范.md §13.1）：窗体透明，胶囊由渲染层自己画，
		// 所以不能再要系统投影——灰带会破坏半透明边缘。同 overlay（:48/:55/:57）的做法。
		transparent: true,
		hasShadow: false,
		alwaysOnTop: true,
		skipTaskbar: true,
		resizable: false,
		maximizable: false,
		minimizable: false,
		backgroundColor: "#00000000",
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
		// Raycast 表面阶梯底色（docs/05-界面设计规范.md §10.4）：开窗前先上底色，消除加载瞬间的白闪
		backgroundColor: "#07080a",
		// 批 1 视觉修复：默认 frame 在 Win11 上是浅色原生标题栏（深色页配一条白），且从没
		// setApplicationMenu → 附带一套英文 File/Edit/View 菜单（已在 index.ts 置 null）。
		// 改成隐藏标题栏 + 深色 caption 按钮叠加层；拖拽区改由渲染层 .titlebar 提供
		// （settings/src/styles.css），docs/05-界面设计规范.md「窗口外壳」同步。
		titleBarStyle: "hidden",
		titleBarOverlay: {
			color: "#07080a",
			symbolColor: "#c9c9d4",
			height: 40,
		},
		webPreferences: baseWebPreferences(preloadPath),
	});
	loadInto(win, devUrl, "settings");
	return win;
}
