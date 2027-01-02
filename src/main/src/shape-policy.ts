/**
 * 形状设置的映射与判定（批 5C C4）：设置项 `magnifier.shape` 的枚举值 → 协议 `ShapeSpec`。
 *
 * 为什么单独成文件：这段是**纯映射**，是「设置里改了形状，sidecar 到底收到什么」的唯一翻译处。
 * 放进 `state.ts` 就只能靠活体测试驱动，而 `state.ts` 依赖真实 supervisor；抽出来后可直接断言，
 * 尤其是「圆角矩形发 `null`」这条容易被误当成 bug 的口径。
 *
 * 真相源分工：字段名与线值（`roundRect` / `circle` / `rect` …）由 `gs-protocol` 定，
 * TS 镜像在 `src/main/src/sidecar/types.ts:131`（`ShapeSpecBody`）；顶点计算、夹取、
 * 非法判定全在 sidecar 侧（`native/crates/gs-win/src/shape.rs` 的 `build_region`），本层不校验。
 */

import type { Settings } from "@guidesense/shared";
import type { ShapeSpecBody } from "./sidecar/types.js";

/**
 * 「圆角矩形」= 发 `null`（清除自定义形状），因为 sidecar 的默认放大镜形状**就是**圆角矩形：
 * `native/crates/gs-win/src/shape.rs` 的 `default_magnifier_spec()` 返回 `RoundRect` +
 * `DEFAULT_CORNER_RADIUS_LOGICAL = 16.0`。在这里重抄一份 `{kind:"roundRect", cornerRadiusLogical:16}`
 * 会造出第二个真相源——以后 Rust 侧改默认半径，设置页这个选项会悄悄停在旧值上。
 * 发 `null` 则永远跟随默认（`types.ts:123` 的语义就是「清除自定义、回到默认圆角矩形」）。
 */
export const MAGNIFIER_DEFAULT_SHAPE: ShapeSpecBody | null = null;

/** `starPoints` / `starInnerRatio` 在非星形上不被读取（`shapegeom.rs:54` 只有 Rect/RoundRect 读半径），
 *  但协议字段是必填的 `f32`，故给一组与 sidecar 默认同值的占位数，别让 `0` 看起来像有意选择。 */
const STAR_PLACEHOLDER = { starPoints: 5, starInnerRatio: 0.5 } as const;

/** 设置枚举 → `shape.set` 的 `shape` 载荷。未知值不该到这里：sanitize 已按
 *  `SETTING_ENUMS["magnifier.shape"]` 挡过（`src/shared/src/settings.ts:199`），
 *  兜底仍回默认（`null`）而不是抛——设置链路在每次提交都会跑，这里炸等于设置页白屏。 */
export function magnifierShapeSpec(shape: Settings["magnifier.shape"]): ShapeSpecBody | null {
	switch (shape) {
		case "rounded-rect":
			return MAGNIFIER_DEFAULT_SHAPE;
		case "rect":
			return { kind: "rect", cornerRadiusLogical: 0, ...STAR_PLACEHOLDER, vertices: [] };
		case "circle":
			return { kind: "circle", cornerRadiusLogical: 0, ...STAR_PLACEHOLDER, vertices: [] };
		default:
			return MAGNIFIER_DEFAULT_SHAPE;
	}
}

/**
 * 聚光参数（`fx.spotParams`）→ `fx.style.params` 的 `spotlight` 子对象。
 * 键名必须与 `native/crates/gs-sidecar/src/fxstyle.rs:33-36` 的
 * `KEY_SPOT` / `KEY_SPOT_RADIUS` / `KEY_SPOT_DIM` / `KEY_SPOT_FEATHER` 逐字对齐——
 * 对不上时 sidecar 当作「没给这个键」静默沿用内置默认，设置页拖滑杆没有任何可见反应，
 * 是本类漂移最难查的一种（所以这里集中构造，别在调用点手写对象字面量）。
 */
export function spotStyleParams(settings: Settings): Record<string, number> {
	const s = settings["fx.spotParams"];
	return {
		radiusLogicalPx: s.radiusLogicalPx,
		dim: s.dim,
		featherLogicalPx: s.featherLogicalPx,
	};
}
