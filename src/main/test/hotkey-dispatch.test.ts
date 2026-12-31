// 批 3：快捷键派发层的单测（OCR 批 3 #14/#15/#16 补的缺口——以前只钉了跨语言动作表，
// 没测「帧到了以后到底会不会触发、触发几次、装配漏项时有没有线索」。这条链路是真机用户
// 直接感知的部分：快捷键失灵是最容易被当成「软件坏了」的现象。）
//
// hotkeys.ts 顶部 import electron：本文件只 mock 掉模块本身，用假 globalShortcut 驱动
// registerHotkeys / dispatchHotkeyAction 这两条派发路径。
import { describe, expect, it, vi } from "vitest";

const registered = new Map<string, () => void>();
const register = vi.fn((accelerator: string, cb: () => void) => {
	registered.set(accelerator, cb);
	return true;
});

vi.mock("electron", () => ({
	globalShortcut: {
		register: (accelerator: string, cb: () => void) => register(accelerator, cb),
		unregister: vi.fn(),
		unregisterAll: vi.fn(),
		isRegistered: vi.fn(() => false),
	},
}));

import { DEFAULT_HOTKEYS, ESCAPE_ACTION } from "@guidesense/shared";
import { shortcutFromPayload } from "../src/sidecar/frames.js";
import { dispatchHotkeyAction, registerHotkeys, toElectronAccelerator, type HotkeyHandlers } from "../src/hotkeys.js";

/** 每个 DEFAULT_HOTKEYS 动作一个计数闭包；`missing` 列出的动作故意不给处理器。 */
function makeHandlers(missing: readonly string[] = []): { handlers: HotkeyHandlers; calls: Map<string, number> } {
	const calls = new Map<string, number>();
	const handlers = {} as HotkeyHandlers;
	for (const action of Object.keys(DEFAULT_HOTKEYS)) {
		if (missing.includes(action)) continue;
		const key = action as keyof HotkeyHandlers;
		handlers[key] = (() => {
			calls.set(action, (calls.get(action) ?? 0) + 1);
		}) as HotkeyHandlers[typeof key];
	}
	return { handlers, calls };
}

describe("dispatchHotkeyAction（sidecar 帧 → 动作执行）", () => {
	it("按下沿触发一次，抬起沿不触发", () => {
		const { handlers, calls } = makeHandlers();
		expect(dispatchHotkeyAction(handlers, "toggleAnnotation", true)).toBe(true);
		expect(dispatchHotkeyAction(handlers, "toggleAnnotation", false)).toBe(false);
		expect(calls.get("toggleAnnotation")).toBe(1);
	});

	it("escape 只上报不派发（Esc 未被钩子吞掉，渲染层自己收按键 ⇒ 主进程再动一次就是双份退出）", () => {
		const escapeSpy = vi.fn();
		const handlers = { ...makeHandlers().handlers, [ESCAPE_ACTION]: escapeSpy } as unknown as HotkeyHandlers;
		expect(dispatchHotkeyAction(handlers, ESCAPE_ACTION, true)).toBe(false);
		expect(escapeSpy).not.toHaveBeenCalled();
	});

	it("DEFAULT_HOTKEYS 的每个动作都能派发", () => {
		const { handlers, calls } = makeHandlers();
		for (const action of Object.keys(DEFAULT_HOTKEYS)) {
			expect(dispatchHotkeyAction(handlers, action, true), action).toBe(true);
		}
		expect(calls.size).toBe(Object.keys(DEFAULT_HOTKEYS).length);
	});

	it("动作不在 DEFAULT_HOTKEYS 里 ⇒ 不执行且只告警一次（不猜语义）", () => {
		const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
		const { handlers, calls } = makeHandlers();
		for (let i = 0; i < 3; i++) expect(dispatchHotkeyAction(handlers, "toggleUnknownA", true)).toBe(false);
		expect(calls.size).toBe(0);
		expect(warn).toHaveBeenCalledTimes(1);
		warn.mockRestore();
	});

	it("动作在表里但没有处理器 ⇒ 不执行且告警一次（装配漏项不得静默）", () => {
		const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
		const { handlers, calls } = makeHandlers(["toggleMirrorZoom"]);
		expect(dispatchHotkeyAction(handlers, "toggleMirrorZoom", true)).toBe(false);
		expect(dispatchHotkeyAction(handlers, "toggleMirrorZoom", true)).toBe(false);
		expect(calls.size).toBe(0);
		expect(warn).toHaveBeenCalledTimes(1);
		warn.mockRestore();
	});

	it("处理器抛错 ⇒ 返回 false 且不冒泡（一条快捷键不得打断读帧循环）", () => {
		const err = vi.spyOn(console, "error").mockImplementation(() => {});
		const handlers = { toggleAnnotation: () => { throw new Error("boom"); } } as unknown as HotkeyHandlers;
		expect(dispatchHotkeyAction(handlers, "toggleAnnotation", true)).toBe(false);
		expect(err).toHaveBeenCalled();
		err.mockRestore();
	});
});

describe("registerHotkeys（globalShortcut 兜底链路）", () => {
	it("每个动作都按 DEFAULT_HOTKEYS 注册，accelerator 用 CommandOrControl", () => {
		registered.clear();
		register.mockClear();
		const { handlers } = makeHandlers();
		registerHotkeys(handlers);
		expect(register).toHaveBeenCalledTimes(Object.keys(DEFAULT_HOTKEYS).length);
		for (const [action, combo] of Object.entries(DEFAULT_HOTKEYS)) {
			const acc = toElectronAccelerator(String(combo));
			expect(registered.has(acc), `${action} 应注册在 ${acc}`).toBe(true);
			expect(acc).toContain("CommandOrControl");
		}
	});

	it("按下注册键 ⇒ 走的是同一个处理器闭包；闭包里抛错被吞并告警", () => {
		registered.clear();
		register.mockClear();
		const { handlers, calls } = makeHandlers();
		registerHotkeys(handlers);
		registered.get(toElectronAccelerator(String(DEFAULT_HOTKEYS.toggleAnnotation)))?.();
		expect(calls.get("toggleAnnotation")).toBe(1);

		const err = vi.spyOn(console, "error").mockImplementation(() => {});
		registered.clear();
		registerHotkeys({ toggleAnnotation: () => { throw new Error("boom"); } } as unknown as HotkeyHandlers);
		expect(() => registered.get(toElectronAccelerator(String(DEFAULT_HOTKEYS.toggleAnnotation)))?.()).not.toThrow();
		expect(err).toHaveBeenCalled();
		err.mockRestore();
	});

	it("缺处理器 ⇒ 跳过该键并告警（不抛错打断启动）", () => {
		registered.clear();
		register.mockClear();
		const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
		registerHotkeys(makeHandlers(["clearLayer"]).handlers);
		expect(register).toHaveBeenCalledTimes(Object.keys(DEFAULT_HOTKEYS).length - 1);
		expect(warn).toHaveBeenCalledWith(expect.stringContaining("clearLayer"));
		warn.mockRestore();
	});

	it("注册返回 false（被占用）⇒ 只告警，不抛错", () => {
		register.mockImplementationOnce(() => false);
		const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
		registerHotkeys(makeHandlers().handlers);
		expect(warn).toHaveBeenCalledWith(expect.stringContaining("注册失败"));
		warn.mockRestore();
		register.mockImplementation((accelerator: string, cb: () => void) => {
			registered.set(accelerator, cb);
			return true;
		});
	});
});

describe("shortcutFromPayload（input.shortcut 线载荷 → 事件载荷）", () => {
	it("按下/抬起两个沿都原样给出，语义判断留给消费侧", () => {
		expect(shortcutFromPayload({ kind: "input.shortcut", action: "toggleAnnotation", pressed: true })).toEqual({
			action: "toggleAnnotation",
			pressed: true,
		});
		expect(shortcutFromPayload({ kind: "input.shortcut", action: "toggleAnnotation", pressed: false })).toEqual({
			action: "toggleAnnotation",
			pressed: false,
		});
	});

	it("pressed 缺省 ⇒ false（抬起不会凭空触发一次语义动作）", () => {
		expect(shortcutFromPayload({ action: "toggleMaster" })).toEqual({ action: "toggleMaster", pressed: false });
	});

	it("action 非字符串 ⇒ null（协议漂移宁可不触发，也不猜动作）", () => {
		for (const bad of [{}, { action: 7 }, { action: null }, { action: {} }, { pressed: true }]) {
			expect(shortcutFromPayload(bad), JSON.stringify(bad)).toBeNull();
		}
	});
});
