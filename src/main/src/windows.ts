/**
 * 三窗口管理（ADR-0007 决策 1/4：仅 overlay/toolbar/settings 三个窗口，无会话窗概念）。
 * overlay 每显示器一个（§4.4 多屏：镜像跟光标屏，批注层铺满每块屏），
 * display-metrics-changed（含跨屏拖拽 DPI 变化）时 reconcile 重建/挪位。
 */

import { BrowserWindow, screen } from "electron";
import type { Settings } from "@guidesense/shared";
import type { DisplayInfo, RegisteredWindow } from "./sidecar/types.js";
import { applyCaptureVisibility } from "./capture-visibility.js";
import { resolveToolbarVisibility } from "./toolbar-policy.js";
import { createOverlayWindow, createSettingsWindow, createToolbarWindow } from "./window-factory.js";

export interface RendererTargets {
	/** dev 传 http://localhost:517x；生产为 null → file:// 到各自 dist/index.html。 */
	overlay: string | null;
	toolbar: string | null;
	settings: string | null;
}

/** `setAlwaysOnTop` 的第二参层级（Electron 的字符串层级，非数值）。 */
type TopLevel = "floating" | "screen-saver";

/**
 * 置顶带内的层级真相源：建窗（`window-factory.ts`）与聚光上屏后的重排（`reassertTopmostBand`）
 * 必须读同一份定义。此前两处各写各的字面量，重排那条把「标注态才抬到 screen-saver」的规则
 * 又抄了一遍——规则一改就会漏改一边（OCR 批 5C C2 中危）。
 */
const OVERLAY_LEVEL: TopLevel = "screen-saver";
const TOOLBAR_LEVEL_IDLE: TopLevel = "floating";
const TOOLBAR_LEVEL_ANNOTATING: TopLevel = "screen-saver";

interface WindowsManagerDeps {
	preloadPath: string;
	targets: RendererTargets;
	/** 显示器/窗口集合变化（重连补发与 windows.register 重推的钩子）。 */
	onWindowsChanged?: (() => void) | undefined;
}

export class WindowsManager {
	private overlays = new Map<number, BrowserWindow>();
	private toolbarWin: BrowserWindow | null = null;
	private settingsWin: BrowserWindow | null = null;
	private overlayInteractive = false;
	private lastDisplayKey = "";
	/**
	 * 用户意图（手动隐藏 ≠ 主开关）。只由 setToolbarVisible 的第二参数写入。
	 * 批 1 OCR 的坑：原先这里存的是**裁决结果**（`toolbarAllowed = visible`），于是
	 * 「总开关关着时用户点托盘显示工具条」会把意图覆写成 false，之后再打开总开关
	 * 工具条就永久不出现了。意图与显隐必须是两个值。
	 */
	private toolbarUserWants = true;

	constructor(private readonly deps: WindowsManagerDeps) {
		screen.on("display-metrics-changed", () => this.onDisplaysChanged());
	}

	private makeOverlay(display: Electron.Display): BrowserWindow {
		return createOverlayWindow(display, this.deps.preloadPath, this.deps.targets.overlay);
	}

	create(): void {
		for (const d of screen.getAllDisplays()) {
			if (!this.overlays.has(d.id)) this.overlays.set(d.id, this.makeOverlay(d));
		}
		this.lastDisplayKey = this.displayKey();

		if (!this.toolbarWin) {
			// 拖拽由渲染层 -webkit-app-region: drag 实现，窗口本身 movable 保持默认
			this.toolbarWin = createToolbarWindow(
				screen.getPrimaryDisplay().workArea,
				this.deps.preloadPath,
				this.deps.targets.toolbar,
			);
		}
	}

	private displayKey(): string {
		return screen
			.getAllDisplays()
			.map((d) => `${d.id}:${d.bounds.x},${d.bounds.y},${d.bounds.width},${d.bounds.height}:${d.scaleFactor}`)
			.join("|");
	}

	private onDisplaysChanged(): void {
		const key = this.displayKey();
		if (key === this.lastDisplayKey) return;
		this.lastDisplayKey = key;
		const live = new Map(screen.getAllDisplays().map((d) => [d.id, d] as const));
		for (const [id, win] of this.overlays) {
			const d = live.get(id);
			if (!d) {
				this.overlays.delete(id);
				if (!win.isDestroyed()) win.destroy();
			} else if (!win.isDestroyed()) {
				win.setBounds(d.bounds); // 跨屏/DPI 变化重定位（分辨率变化时尺寸随之更新）
			}
		}
		for (const [id, d] of live) {
			if (!this.overlays.has(id)) this.overlays.set(id, this.makeOverlay(d));
		}
		// 重建出的 overlay 是默认穿透态；标注态进行中需重新接管（含工具条抬层）
		if (this.overlayInteractive) this.setInteractive(true);
		this.deps.onWindowsChanged?.();
	}

	getDisplays(): DisplayInfo[] {
		const primary = screen.getPrimaryDisplay().id;
		return screen.getAllDisplays().map((d) => ({
			id: d.id,
			bounds: { x: d.bounds.x, y: d.bounds.y, width: d.bounds.width, height: d.bounds.height },
			scaleFactor: d.scaleFactor,
			primary: d.id === primary,
		}));
	}

	/** windows.register 载荷：overlay/toolbar/settings 的 HWND 数值（仅标识不解引用）。 */
	getRegisteredWindows(): RegisteredWindow[] {
		const out: RegisteredWindow[] = [];
		const hwndOf = (win: BrowserWindow): number => Number(win.getNativeWindowHandle().readBigUInt64LE(0));
		for (const win of this.overlays.values()) if (!win.isDestroyed()) out.push({ hwnd: hwndOf(win), kind: "overlay" });
		if (this.toolbarWin && !this.toolbarWin.isDestroyed()) out.push({ hwnd: hwndOf(this.toolbarWin), kind: "toolbar" });
		if (this.settingsWin && !this.settingsWin.isDestroyed()) out.push({ hwnd: hwndOf(this.settingsWin), kind: "settings" });
		return out;
	}

	/** 主开关 / 设置变化 → 可见性与捕获排除。overlay 隐藏=不显示任何绘制层。 */
	applySettings(settings: Settings): void {
		const visible = settings.enabled;
		for (const win of this.overlays.values()) {
			if (win.isDestroyed()) continue;
			if (visible) win.showInactive();
			else win.hide();
		}
		const toolbarVisible = resolveToolbarVisibility(visible, this.toolbarUserWants);
		if (this.toolbarWin && !this.toolbarWin.isDestroyed()) {
			if (toolbarVisible) this.toolbarWin.showInactive();
			else this.toolbarWin.hide();
		}
		applyCaptureVisibility(
			{ overlays: [...this.overlays.values()], toolbar: this.toolbarWin, settings: this.settingsWin },
			settings["capture.excludeFromCapture"],
		);
	}

	/**
	 * FR-15 标注态开关（ADR-0007 决策 3/5 的窗口侧接缝）：
	 * true → overlay 接收鼠标+可聚焦并抢焦点，工具条抬到 screen-saver 带顶（标注态里仍可点）；
	 * false → 恢复穿透+不可聚焦，工具条回落 floating 层。
	 * input.textFocus.set 推 sidecar（暂停拾取）由 state.setAnnotationMode 调用，不在此处。
	 */
	setInteractive(on: boolean): void {
		this.overlayInteractive = on;
		for (const win of this.overlays.values()) {
			if (win.isDestroyed()) continue;
			win.setFocusable(on);
			if (on) {
				win.setIgnoreMouseEvents(false);
				win.focus();
			} else {
				// 穿透不开 forward：合成的 WM_MOUSEMOVE 让 Chromium 按 CSS SetCursor，
				// 与底下窗口的 WM_SETCURSOR 互抢 → 光标频闪（见 window-factory.ts 同款注释）
				win.setIgnoreMouseEvents(true);
				// 把键盘焦点还给上一级窗口，避免穿透后仍握焦点
				if (win.isFocused()) win.blur();
			}
		}
		this.setToolbarLayer(this.toolbarLevel());
	}

	get isInteractive(): boolean {
		return this.overlayInteractive;
	}

	/** 工具条当前该站的层级（唯一判定处：`overlayInteractive` 已在本类内维护）。 */
	private toolbarLevel(): TopLevel {
		return this.overlayInteractive ? TOOLBAR_LEVEL_ANNOTATING : TOOLBAR_LEVEL_IDLE;
	}

	/** 标注态层级编排：overlay 同为 screen-saver 级，后调用 setAlwaysOnTop 者落在带顶。 */
	private setToolbarLayer(level: TopLevel): void {
		if (this.toolbarWin && !this.toolbarWin.isDestroyed()) this.toolbarWin.setAlwaysOnTop(true, level);
	}

	/**
	 * 批 5C C2：聚光压暗层是 sidecar 线程后建出来的置顶窗，上屏就站到置顶带顶部，
	 * 会把标注覆盖层与工具条压暗（`docs/02-架构设计.md` §4.2 要求压暗在标注层**之下**）。
	 * 带内次序只能「后抬者胜出」——`HWND_BOTTOM` 那条路已被真机探针证伪（会把压暗层踢出
	 * 置顶带，见 `native/crates/gs-win/src/spotlayer.rs` 模块头），本进程这边同样只能用
	 * `setAlwaysOnTop` 重排。按建窗时的层级原样重发（读 `OVERLAY_LEVEL`/`toolbarLevel()`），
	 * 顺序 overlay → toolbar，
	 * 落点与 FR-15 标注态一致，不改既有层级定义。
	 */
	reassertTopmostBand(): void {
		for (const win of this.overlays.values()) {
			if (win.isDestroyed()) continue;
			win.setAlwaysOnTop(true, OVERLAY_LEVEL);
		}
		this.setToolbarLayer(this.toolbarLevel());
	}

	openSettings(): void {
		if (this.settingsWin && !this.settingsWin.isDestroyed()) {
			this.settingsWin.show();
			this.settingsWin.focus();
			return;
		}
		this.settingsWin = createSettingsWindow(this.deps.preloadPath, this.deps.targets.settings);
		this.settingsWin.once("ready-to-show", () => this.settingsWin?.show());
		this.settingsWin.on("closed", () => {
			this.settingsWin = null;
		});
	}

	/**
	 * @param visible 已裁决的最终显隐（调用方用 resolveToolbarVisibility 算）
	 * @param userWants 用户意图本身，与裁决结果分开传，避免把结果当意图存下来
	 */
	setToolbarVisible(visible: boolean, userWants: boolean): void {
		this.toolbarUserWants = userWants;
		if (!this.toolbarWin || this.toolbarWin.isDestroyed()) return;
		if (visible) this.toolbarWin.show();
		else this.toolbarWin.hide();
	}

	broadcast(channel: string, payload: unknown): void {
		const wins = [...this.overlays.values(), this.toolbarWin, this.settingsWin];
		for (const win of wins) {
			if (win && !win.isDestroyed()) win.webContents.send(channel, payload);
		}
	}

	focusSettings(): void {
		this.openSettings();
	}

	/** 退出时强制销毁——hide 不算，topmost 窗口不能留下。 */
	destroyAll(): void {
		for (const win of this.overlays.values()) if (!win.isDestroyed()) win.destroy();
		this.overlays.clear();
		if (this.toolbarWin && !this.toolbarWin.isDestroyed()) this.toolbarWin.destroy();
		this.toolbarWin = null;
		if (this.settingsWin && !this.settingsWin.isDestroyed()) this.settingsWin.destroy();
		this.settingsWin = null;
	}
}
