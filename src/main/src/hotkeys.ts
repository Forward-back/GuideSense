/**
 * 全局热键：DEFAULT_HOTKEYS（shared）驱动，动作处理器由 index.ts 注入。
 * 注册失败（被其他应用占用）→ console.warn 后忽略，绝不抛错打断启动。
 */

import { globalShortcut } from "electron";
import { DEFAULT_HOTKEYS, type HotkeyAction } from "@guidesense/shared";

export type HotkeyHandlers = { [K in HotkeyAction]: () => void };

/** "Ctrl+Alt+G" → Electron accelerator（跨平台写法 CommandOrControl）。 */
export function toElectronAccelerator(combo: string): string {
	return combo
		.split("+")
		.map((part) => (part === "Ctrl" ? "CommandOrControl" : part))
		.join("+");
}

export function registerHotkeys(handlers: HotkeyHandlers): void {
	// Object.entries 拿不到 keyof 字面量，按键集合由 shared 类型保证完整（无 any）
	for (const [action, combo] of Object.entries(DEFAULT_HOTKEYS) as [HotkeyAction, string][]) {
		const accelerator = toElectronAccelerator(combo);
		const handler = handlers[action];
		if (typeof handler !== "function") {
			console.warn(`[hotkeys] 无处理器: ${action}（忽略）`);
			continue;
		}
		try {
			const ok = globalShortcut.register(accelerator, () => {
				try {
					handler();
				} catch (err) {
					console.error(`[hotkeys] ${action} 执行失败:`, err);
				}
			});
			if (!ok) console.warn(`[hotkeys] 注册失败（可能被占用）: ${accelerator} → ${action}`);
		} catch (err) {
			console.warn(`[hotkeys] 注册异常: ${accelerator} → ${action}:`, err);
		}
	}
}

export function unregisterHotkeys(): void {
	globalShortcut.unregisterAll();
}
