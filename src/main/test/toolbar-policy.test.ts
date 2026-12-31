/**
 * 工具条显隐裁决（批 1 缺陷 4）：总开关关闭后，工具条不得被任何入口重新唤出。
 *
 * 缺陷原貌：托盘「显示工具条」直调 windows.setToolbarVisible(true)，绕过 enabled，
 * 并把 windows.ts 内部的 toolbarAllowed 置真（污染状态）——关掉总开关后点托盘菜单
 * 仍会弹出一个点不动的浮条（穿透仍由 enabled 决定，于是只剩一块死区）。
 * 裁决规则唯一来源 = toolbar-policy.ts，state 广播与托盘共用同一条，避免两处漂移。
 */

import { describe, expect, it } from "vitest";
import { resolveToolbarVisibility } from "../src/toolbar-policy.js";

describe("resolveToolbarVisibility（enabled && toolbarUserVisible）", () => {
	it("总开关是硬门：enabled=false 时无论用户意愿如何都不显示", () => {
		expect(resolveToolbarVisibility(false, false)).toBe(false);
		expect(resolveToolbarVisibility(false, true)).toBe(false);
	});

	it("开启后按用户意愿：显式要过才显示", () => {
		expect(resolveToolbarVisibility(true, false)).toBe(false);
		expect(resolveToolbarVisibility(true, true)).toBe(true);
	});

	it("托盘「显示工具条」= 只登记意愿，不越过 enabled（复现缺陷的那条路径）", () => {
		// 关：用户点托盘 → 只把 toolbarUserVisible 置真，显隐仍为假
		const enabled = false;
		const userWants = true; // 托盘动作后的登记值
		expect(resolveToolbarVisibility(enabled, userWants)).toBe(false);
		// 随后打开总开关 → 意愿仍在，工具条随开关联动出现
		expect(resolveToolbarVisibility(true, userWants)).toBe(true);
	});
});
