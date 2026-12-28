/**
 * 捕获可见性（ARCHITECTURE §4.3 / ADR-0007 决策 7）：
 * - overlay（含镜像画面本体）**必须**进共享画面——观众要看到批注；
 * - toolbar / settings 是讲解者辅助窗，`capture.excludeFromCapture=true` 时对捕获隐藏。
 *
 * // 缺口：Electron 只有全有/全无的 win.setContentProtection()（Windows 上即
 * // SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)）——窗口会同时从用户本机截图里消失，
 * // 无法表达文档的"仅对观察者隐藏"。按共享会话动态切 affinity 需要 native 层配合，
 * // 协议收敛后补；骨架阶段按设置一刀切（默认 false=不排除，保持可见）。
 */

import type { BrowserWindow } from "electron";

export interface CaptureTargets {
	overlays: BrowserWindow[];
	toolbar: BrowserWindow | null;
	settings: BrowserWindow | null;
}

export function applyCaptureVisibility(targets: CaptureTargets, excludeHelpers: boolean): void {
	// overlay 永不隐藏——它是共享画面的一部分
	for (const win of targets.overlays) win.setContentProtection(false);
	const helpers = [targets.toolbar, targets.settings];
	for (const win of helpers) {
		if (win && !win.isDestroyed()) win.setContentProtection(excludeHelpers);
	}
}
