/**
 * 快捷键动作表漂移门禁（批 3）：`WH_KEYBOARD_LL` 的动作表在 Rust（
 * `native/crates/gs-sidecar/src/keyhook.rs::chord_action`），执行表在 TS（
 * `src/shared/src/constants.ts::DEFAULT_HOTKEYS`），中间只靠**字符串相等**缝合。
 * 任一侧改名或改键，故障是「钩子在场时按 Ctrl+Alt+P 什么都不发生」——
 * 只能在真机上发现，所以做成门禁（AGENTS.md「验证诚实」）。
 *
 * 三层都钉：
 * 1. 动作 id 集合两侧全等（Rust 的 `escape` 是额外只上报动作，单列）；
 * 2. 键位字母两侧全等（改一边字母 → 红）；
 * 3. 修饰键前提：钩子只认 `Ctrl+Alt` 组合，TS 侧任何绑定漏了前缀就永远触发不了。
 */

import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { DEFAULT_HOTKEYS, ESCAPE_ACTION, type HotkeyAction } from "@guidesense/shared";

// 批 3 拆分后：决策/动作表在 keydecision.rs（契约的另一端），Win32 机制留在 keyhook.rs，
// 鼠标钩子在 input.rs。别把下面的路径改回 keyhook.rs —— 那里已没有 chord_action。
const KEYDECISION_RS = fileURLToPath(
	new URL("../../native/crates/gs-sidecar/src/keydecision.rs", import.meta.url),
);
const INPUT_RS = fileURLToPath(new URL("../../native/crates/gs-sidecar/src/input.rs", import.meta.url));
const HOTKEYS_TS = fileURLToPath(new URL("../../src/main/src/hotkeys.ts", import.meta.url));
const decisionSrc = readFileSync(KEYDECISION_RS, "utf8");
const inputSrc = readFileSync(INPUT_RS, "utf8");
const hotkeysSrc = readFileSync(HOTKEYS_TS, "utf8");

/** `VK_G if !shift => Some("toggleMaster"),` → { G: "toggleMaster" }（函数体限定在 chord_action）。 */
function rustChordTable(): Map<string, string> {
	const start = decisionSrc.indexOf("pub fn chord_action");
	if (start < 0) throw new Error("keydecision.rs 里找不到 chord_action（函数改名了？同步本测试）");
	const body = decisionSrc.slice(start, decisionSrc.indexOf("\n}", start));
	const out = new Map<string, string>();
	for (const m of body.matchAll(/VK_([A-Z0-9]+)[^=]*=>\s*Some\("([a-zA-Z]+)"\)/g)) {
		const letter = m[1];
		const action = m[2];
		expect(out.has(letter), `Rust 动作表里 ${letter} 重复绑定`).toBe(false);
		out.set(letter, action);
	}
	return out;
}

/** "Ctrl+Alt+Shift+X" → { mods: "Ctrl+Alt+Shift", key: "X" }。 */
function parseCombo(combo: string): { mods: string; key: string } {
	const parts = combo.split("+");
	return { mods: parts.slice(0, -1).join("+"), key: parts.at(-1) ?? "" };
}

const tsTable = new Map<string, { mods: string; key: string }>(
	Object.entries(DEFAULT_HOTKEYS).map(([action, combo]) => [action, parseCombo(String(combo))]),
);

describe("快捷键动作表（Rust 钩子 ↔ TS 执行表）", () => {
	it("两侧动作 id 全等（Rust 只多一个只上报的 escape）", () => {
		const rustActions = new Set(rustChordTable().values());
		const tsActions = new Set(tsTable.keys());
		expect([...rustActions].sort()).toEqual([...tsActions].sort());
		expect(decisionSrc, "Esc 作为额外的只上报动作产出").toContain(`action: "${ESCAPE_ACTION}"`);
		expect(hotkeysSrc, "escape 必须在主进程侧被显式跳过（Esc 未被吞，渲染层自己收按键）").toContain(
			"ESCAPE_ACTION",
		);
	});

	it("动作 → 键位字母两侧全等", () => {
		const rust = rustChordTable();
		for (const [action, { key }] of tsTable) {
			expect(rust.get(key), `TS 把 ${action} 绑在 ${key}，Rust 动作表里没有这条`).toBe(action);
		}
		for (const [letter, action] of rust) {
			expect(tsTable.get(action)?.key, `Rust 把 ${action} 绑在 ${letter}，TS 侧却不是`).toBe(letter);
		}
	});

	it("每条绑定都带 Ctrl+Alt 前缀（钩子只认这个组合）", () => {
		for (const [action, { mods }] of tsTable) {
			expect(mods.startsWith("Ctrl+Alt"), `${action} 绑定 "${mods}" 缺 Ctrl+Alt，钩子永远不认`).toBe(true);
		}
	});

	it("Shift 只出现在 clearLayer（Rust 用 shift 位区分 X 的两条绑定）", () => {
		const withShift = [...tsTable.entries()].filter(([, { mods }]) => mods.includes("Shift")).map(([a]) => a);
		expect(withShift).toEqual(["clearLayer"]);
	});

	it("总开关动作不依赖标注态（钩子在场时它必须始终可用）", () => {
		// toggleMaster 若哪天变成「仅标注态」，总开关会自己把自己关掉：钩子门由它裁决。
		expect(tsTable.has("toggleMaster"), "toggleMaster 必须仍在动作表里").toBe(true);
		expect(decisionSrc, "决策表的门顺序：!master_on 先于动作表").toMatch(/if\s+!master_on\s*\|\|\s*focus/);
	});

	it("鼠标钩子读同两个原子位：关掉总开关连侧键都不吞（OCR 批 3 #8）", () => {
		// 批 3 口径「关总开关 = 钩子彻底退出」：以前 input.rs 只查文字焦点，于是关总开关后
		// 中键/侧键仍被返回 1 吞掉 = 全局右键失灵。与键盘侧（上一条的门）保持同一口径。
		expect(inputSrc).toMatch(/text_focus\(\)\s*\|\|\s*!master_on\(\)/);
	});
});
