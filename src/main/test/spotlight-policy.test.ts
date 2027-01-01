/**
 * 聚光置顶带重排判定（批 5C C2 / C2.5）：压暗层由 sidecar 特效线程后建出来并站到带顶，
 * 会把标注覆盖层与工具条压暗（docs/02-架构设计.md §4.2 要求压暗在标注层之下）。
 * 主进程只能在聚光真正会上屏时重排自己那两块层，判定唯一来源 = spotlight-policy.ts。
 *
 * 背景：带内次序不能用 `SetWindowPos(HWND_BOTTOM)` 把压暗压到底——真机探针实测那会清掉
 * `WS_EX_TOPMOST`，压暗直接掉出置顶带（见 native/crates/gs-win/src/spotlayer.rs 模块头）。
 */

import { describe, expect, it } from "vitest";
import {
	SPOT_BAND_REASSERT_MS,
	needsTopmostBandReassert,
	spotEdgeKey,
} from "../src/spotlight-policy.js";

describe("needsTopmostBandReassert（enabled && fx.spotlight）", () => {
	it("总开关关闭时压暗压根不上屏，不该动层序", () => {
		expect(needsTopmostBandReassert(false, true)).toBe(false);
		expect(needsTopmostBandReassert(false, false)).toBe(false);
	});

	it("聚光开启才重assert", () => {
		expect(needsTopmostBandReassert(true, true)).toBe(true);
		expect(needsTopmostBandReassert(true, false)).toBe(false);
	});
});

describe("SPOT_BAND_REASSERT_MS", () => {
	it("必须大于特效线程一拍上限 33ms（sidecar 的 SPOT_MIN_SUBMIT），否则抢在建层之前", () => {
		expect(SPOT_BAND_REASSERT_MS).toBeGreaterThan(33);
	});

	it("仍是一次性短延时，不致于让用户长时间看到层序错乱", () => {
		expect(SPOT_BAND_REASSERT_MS).toBeLessThanOrEqual(300);
	});
});

// 批 5C C2.5（OCR 低危）：去重键的格式与 shown 的取值必须一致。写成 `true:3` 而灭沿是
// `false:3`，靠的就是模板串把 boolean 转成 "true"/"false"——若哪天改成只拼 gen，
// 同一代的上屏沿与灭沿会互相吞掉，层序从此不再重排。
describe("spotEdgeKey（fx.spot.shown 去重键）", () => {
	it("同一代的上屏沿与灭沿是两个不同的键", () => {
		expect(spotEdgeKey(true, 3)).not.toBe(spotEdgeKey(false, 3));
	});

	it("键里同时含 shown 与 gen，格式稳定", () => {
		expect(spotEdgeKey(true, 3)).toBe("true:3");
		expect(spotEdgeKey(false, 0)).toBe("false:0");
	});

	it("不同代的同一状态仍是新边沿（sidecar 重拉后代际继续递增）", () => {
		expect(spotEdgeKey(true, 4)).not.toBe(spotEdgeKey(true, 5));
	});
});
