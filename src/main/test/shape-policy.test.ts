/**
 * 批 5C C4：形状与聚光参数的映射契约（`src/main/src/shape-policy.ts`）。
 *
 * 这里测的是**跨语言字符串约定**：设置项改到某个值时 sidecar 究竟收到什么。
 * 这类断言看着像「测自己的实现」，但它拦的是两种真实回归——
 * ① 把「圆角矩形」从 `null` 改成显式 `{kind:"roundRect",...}`（会在 Rust 侧默认半径改动时静默错位）；
 * ② 聚光子对象键名漂一个字母（sidecar 认不出键就沿用内置默认，设置页拖滑杆毫无反应且不报错）。
 */

import { describe, expect, it } from "vitest";
import { SETTING_DEFAULTS, type Settings } from "@guidesense/shared";
import { MAGNIFIER_DEFAULT_SHAPE, magnifierShapeSpec, spotStyleParams } from "../src/shape-policy.js";

describe("magnifierShapeSpec（设置枚举 → shape.set 载荷）", () => {
	it("圆角矩形发 null，跟随 sidecar 默认形状", () => {
		// 默认圆角矩形在 `native/crates/gs-win/src/shape.rs` 的 `default_magnifier_spec()`，
		// 控制面重抄一份就等于造第二个真相源。
		expect(magnifierShapeSpec("rounded-rect")).toBe(MAGNIFIER_DEFAULT_SHAPE);
		expect(MAGNIFIER_DEFAULT_SHAPE).toBeNull();
	});

	it("矩形与圆形发显式 kind，且不带顶点", () => {
		expect(magnifierShapeSpec("rect")).toEqual({
			kind: "rect",
			cornerRadiusLogical: 0,
			starPoints: 5,
			starInnerRatio: 0.5,
			vertices: [],
		});
		expect(magnifierShapeSpec("circle")?.kind).toBe("circle");
		// 非 Rect/RoundRect 不读半径（`shapegeom.rs:54`），但线格式是必填 f32 ⇒ 恒给 0
		expect(magnifierShapeSpec("circle")?.cornerRadiusLogical).toBe(0);
	});

	it("未知枚举值回落默认而不抛（设置链路每次提交都要跑完）", () => {
		expect(magnifierShapeSpec("hexagon" as Settings["magnifier.shape"])).toBeNull();
	});
});

describe("spotStyleParams（fx.spotParams → fx.style.params.spotlight）", () => {
	it("键名与 fxstyle.rs 的常量逐字对齐", () => {
		// 真相源：native/crates/gs-sidecar/src/fxstyle.rs:33-36
		const keys = Object.keys(spotStyleParams(structuredClone(SETTING_DEFAULTS) as Settings));
		expect(keys.sort()).toEqual(["dim", "featherLogicalPx", "radiusLogicalPx"]);
	});

	it("值原样透传，夹取留给 sidecar", () => {
		const s = structuredClone(SETTING_DEFAULTS) as Settings;
		s["fx.spotParams"] = { dim: 0.95, radiusLogicalPx: 999, featherLogicalPx: 0 };
		// 控制面的夹紧发生在 sanitize（SETTING_OBJECT_RANGES），这里只是搬运：
		// 若在搬运处再夹一次，越界值的 issue 回显与实际下发就会各说一套。
		expect(spotStyleParams(s)).toEqual({ dim: 0.95, radiusLogicalPx: 999, featherLogicalPx: 0 });
	});
});
