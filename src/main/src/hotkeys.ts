/**
 * 全局热键：DEFAULT_HOTKEYS（shared）驱动，动作处理器由 index.ts 注入。
 * 注册失败（被其他应用占用）→ console.warn 后忽略，绝不抛错打断启动。
 */

import { globalShortcut } from "electron";
import { DEFAULT_HOTKEYS, ESCAPE_ACTION, type HotkeyAction } from "@guidesense/shared";

export type HotkeyHandlers = { [K in HotkeyAction]: () => void };

/** 已告过警的动作 id：Rust 动作表与本表漂移时只警一次，不刷屏。 */
const warnedActions = new Set<string>();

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

/**
 * 批 3：把 sidecar 键盘钩子（Rust）解析出的快捷键动作落到与 `globalShortcut` 同一套处理器上。
 *
 * 两条链路不会双触发：钩子在场时 Rust 在低级钩子里就吞掉组合键，`RegisterHotKey` 收不到；
 * 钩子不在场（`capabilities.inputHooks` = false）时 Rust 不产出事件，`globalShortcut` 照旧兜底。
 *
 * 只在**按下沿**触发（Rust 按下/抬起都上报，抬起是为了让状态机配对，语义动作触发一次即可）。
 * `ESCAPE_ACTION` 不在此派发：Esc 未被钩子吞掉，应用与渲染层会各自收到原生按键，主进程再动
 * 一次就是双份退出（批 3 口径，标注态 Esc 归渲染层键盘事件）。
 *
 * 未识别的动作 id ⇒ 只告警不执行（不猜语义），且只告一次。
 */
export function dispatchHotkeyAction(
	handlers: HotkeyHandlers,
	action: string,
	pressed: boolean,
): boolean {
	if (!pressed || action === ESCAPE_ACTION) return false;
	if (!Object.hasOwn(DEFAULT_HOTKEYS, action)) {
		if (!warnedActions.has(action)) {
			warnedActions.add(action);
			console.warn(`[hotkeys] sidecar 报了未知动作，已忽略: ${action}（核对 keydecision.rs 与 DEFAULT_HOTKEYS）`);
		}
		return false;
	}
	const handler = handlers[action as HotkeyAction];
	if (typeof handler !== "function") {
		// OCR 批 3 #14：动作在表里却没有处理器 = 装配漏了（index.ts 少注入一个 handler）。
		// 静默 return false 会让用户只看到「快捷键失灵」，毫无线索；与未知 id 同策：只警一次。
		if (!warnedActions.has(action)) {
			warnedActions.add(action);
			console.warn(`[hotkeys] ${action} 在 DEFAULT_HOTKEYS 里没有对应处理器，已忽略（装配漏项）`);
		}
		return false;
	}
	try {
		handler();
	} catch (err) {
		console.error(`[hotkeys] ${action} 执行失败:`, err);
		return false;
	}
	return true;
}
