/**
 * 系统托盘：主开关 / 打开设置 / 重试侧车 / 退出。
 * 从 index.ts 拆出；文案经注入的 tr()（主进程 locale 回落包装）。
 */

import { Menu, Tray, nativeImage } from "electron";
import type { MessageKey } from "@guidesense/shared";

export interface TrayHandlers {
	tr(key: MessageKey): string;
	toggleMaster(): void;
	openSettings(): void;
	retrySidecar(): void;
	showToolbar(): void;
	quit(): void;
}

// 骨架用 1x1 透明图标占位；正式图标归设计资源
const TRAY_ICON_DATA_URL =
	"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

export function createTray(h: TrayHandlers): Tray {
	const tray = new Tray(nativeImage.createFromDataURL(TRAY_ICON_DATA_URL));
	const menu = Menu.buildFromTemplate([
		{ label: h.tr("tray.toggleMaster"), click: h.toggleMaster },
		{ label: h.tr("tray.openSettings"), click: h.openSettings },
		{ label: h.tr("tray.retrySidecar"), click: h.retrySidecar },
		{ type: "separator" },
		{ label: h.tr("tray.quit"), click: h.quit },
	]);
	tray.setToolTip(h.tr("app.name"));
	tray.setContextMenu(menu);
	tray.on("click", h.showToolbar);
	return tray;
}
