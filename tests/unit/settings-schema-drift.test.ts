/**
 * 设置项契约漂移门（批 4，OCR 低危）：sidecar 的 `snapshot.rs` 自带一套
 * 「键名 + 出厂值 + 钳制范围」作为控制平面之外的第二道防线，它与
 * `src/shared/src/settings.ts` 是**两份独立声明**。任何一侧改值（例如把
 * `zoom.wheelStep` 的下界从 0.01 调走、或给 zoom.* 新增一个键）都会让两侧
 * 口径静默分叉——这里逐项比对，把「靠人工同步」变成可核对的门禁。
 *
 * 出厂值走第三条链路：`snapshot.rs` 的 `DEF_*` 指向 `gs-win` 的
 * `DEFAULT_ZOOM_PARAMS`，因此还要顺着 state.rs 的常量表再解析一层。
 */

import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import {
	SETTING_DEFAULTS,
	SETTING_ENUMS,
	SETTING_KEYS,
	SETTING_RANGES,
	type SettingKey,
} from "@guidesense/shared";

const SNAPSHOT_RS = fileURLToPath(
	new URL("../../native/crates/gs-sidecar/src/snapshot.rs", import.meta.url),
);
const STATE_RS = fileURLToPath(
	new URL("../../native/crates/gs-win/src/state.rs", import.meta.url),
);

const snapshotSrc = readFileSync(SNAPSHOT_RS, "utf8");
const stateSrc = readFileSync(STATE_RS, "utf8");

/** `pub const KEY_FOO: &str = "zoom.bar";` → Rust 常量名后缀 → 设置键名 */
function parseKeys(src: string): Map<string, string> {
	const out = new Map<string, string>();
	for (const m of src.matchAll(/pub const KEY_([A-Z_]+): &str = "([^"]+)";/g)) {
		out.set(m[1], m[2]);
	}
	return out;
}

/** `const RANGE_FOO: (f32, f32) = (1.05, 4.0);` → 后缀 → [lo, hi] */
function parseRanges(src: string): Map<string, [number, number]> {
	const out = new Map<string, [number, number]>();
	for (
		const m of src.matchAll(
			/const RANGE_([A-Z_]+): \(f32, f32\) = \(\s*([\d.]+)\s*,\s*([\d.]+)\s*\);/g,
		)
	) {
		out.set(m[1], [Number(m[2]), Number(m[3])]);
	}
	return out;
}

/**
 * `const DEF_FOO: f32 = DEFAULT_ZOOM_PARAMS.bar;` → 后缀 → 实际数值。
 * 数值再顺着 `DEFAULT_ZOOM_PARAMS` 的字面量与 `pub const ZOOM_*: f32 = …` 解一层。
 */
function parseDefaults(snapshot: string, state: string): Map<string, number> {
	const literal = state.match(
		/pub const DEFAULT_ZOOM_PARAMS: ZoomParams = ZoomParams \{([\s\S]*?)\};/,
	);
	if (!literal) throw new Error("gs-win/src/state.rs 里找不到 DEFAULT_ZOOM_PARAMS 字面量");
	const fieldValues = new Map<string, number>();
	const constValues = new Map<string, number>();
	for (const m of state.matchAll(/pub const (ZOOM_[A-Z_]+): f32 = ([\d.]+);/g)) {
		constValues.set(m[1], Number(m[2]));
	}
	for (const m of literal[1].matchAll(/(\w+):\s*(ZOOM_[A-Z_]+),/g)) {
		const v = constValues.get(m[2]);
		if (v !== undefined) fieldValues.set(m[1], v);
	}
	const out = new Map<string, number>();
	for (const m of snapshot.matchAll(
		/const DEF_([A-Z_]+): f32 = DEFAULT_ZOOM_PARAMS\.(\w+);/g,
	)) {
		const v = fieldValues.get(m[2]);
		if (v === undefined) throw new Error(`DEFAULT_ZOOM_PARAMS.${m[2]} 解不出常量值`);
		out.set(m[1], v);
	}
	return out;
}

/** sidecar 侧认得的字符串枚举值（`hold_button` 的 match 分支） */
function parseButtonNames(src: string): string[] {
	const fnBody = src.match(/fn hold_button\([\s\S]*?\n\}/);
	if (!fnBody) throw new Error("snapshot.rs 里找不到 hold_button 函数体");
	return [...new Set([...fnBody[0].matchAll(/"(XBUTTON\d)"/g)].map((m) => m[1]))].sort();
}

const keys = parseKeys(snapshotSrc);
const ranges = parseRanges(snapshotSrc);
const defaults = parseDefaults(snapshotSrc, stateSrc);

/** sidecar 故意不消费的 zoom.* 键（写死在这里＝新增键必须来此表态） */
const UNCONSUMED_ZOOM_KEYS: Record<string, string> = {
	"zoom.mirrorEnabled": "局部放大镜属 M3，本批不消费",
};

describe("sidecar 快照解读与 settings.ts 的契约一致", () => {
	it("snapshot.rs 认识的每个键都存在于 SETTING_KEYS", () => {
		expect(keys.size, "snapshot.rs 里应有 KEY_* 键名表").toBeGreaterThan(0);
		for (const [suffix, key] of keys) {
			expect(
				SETTING_KEYS as readonly string[],
				`KEY_${suffix} = ${key} 不在 SETTING_KEYS 里（TS 侧已改名或删键？）`,
			).toContain(key);
		}
	});

	it("sidecar 侧的 zoom.* 覆盖面没有漏键", () => {
		const covered = new Set(keys.values());
		for (const key of SETTING_KEYS) {
			if (!key.startsWith("zoom.")) continue;
			if (covered.has(key)) continue;
			expect(
				UNCONSUMED_ZOOM_KEYS,
				`${key} 既不被 sidecar 解读，也没在 UNCONSUMED_ZOOM_KEYS 里写明理由`,
			).toHaveProperty(key);
		}
	});

	it("数值键的钳制范围与 SETTING_RANGES 逐项相等", () => {
		expect(ranges.size, "snapshot.rs 里应有 RANGE_* 范围表").toBeGreaterThan(0);
		for (const [suffix, key] of keys) {
			const rustRange = ranges.get(suffix);
			const tsRange = SETTING_RANGES[key as SettingKey];
			if (!tsRange) {
				// 非数值键（枚举）不该有 RANGE_*
				expect(rustRange, `${key} 在 TS 侧不是数值键，RANGE_${suffix} 应删除`).toBeUndefined();
				continue;
			}
			expect(
				rustRange,
				`${key} 在 TS 侧有 SETTING_RANGES，但 snapshot.rs 缺 RANGE_${suffix}`,
			).toBeDefined();
			expect(
				rustRange,
				`${key} 的钳制范围漂移：RANGE_${suffix} 应等于 SETTING_RANGES`,
			).toEqual([tsRange[0], tsRange[1]]);
		}
	});

	it("数值键的出厂值与 SETTING_DEFAULTS 逐项相等", () => {
		expect(defaults.size, "snapshot.rs 里应有 DEF_* 出厂值表").toBeGreaterThan(0);
		for (const [suffix, key] of keys) {
			const def = defaults.get(suffix);
			if (def === undefined) continue; // 枚举键没有 DEF_*
			expect(
				def,
				`${key} 的出厂值漂移：DEFAULT_ZOOM_PARAMS → DEF_${suffix} 应等于 SETTING_DEFAULTS`,
			).toBe(SETTING_DEFAULTS[key as SettingKey]);
		}
	});

	it("触发键枚举值与 SETTING_ENUMS 一致，且出厂值在其中", () => {
		const key = "zoom.holdButton" as SettingKey;
		const allowed = (SETTING_ENUMS as Partial<Record<SettingKey, readonly string[]>>)[key];
		expect(allowed, "SETTING_ENUMS 里应有 zoom.holdButton").toBeDefined();
		expect(parseButtonNames(snapshotSrc), "snapshot.rs 的 match 分支与 SETTING_ENUMS 不一致").toEqual(
			[...allowed!].sort(),
		);
		expect(
			allowed,
			"zoom.holdButton 的出厂值必须是它自己的合法枚举值",
		).toContain(SETTING_DEFAULTS[key]);
	});
});
