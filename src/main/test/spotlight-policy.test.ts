/**
 * 聚光置顶带重assert 判定（批 5C C2）：压暗层由 sidecar 特效线程后建出来并站到带顶，
 * 会把标注覆盖层与工具条压暗（docs/02-架构设计.md §4.2 要求压暗在标注层之下）。
 * 主进程只能在聚光真正会上屏时重assert 自己那两块层，判定唯一来源 = spotlight-policy.ts。
 *
 * 背景：带内次序不能用 `SetWindowPos(HWND_BOTTOM)` 把压暗压到底——真机探针实测那会清掉
 * `WS_EX_TOPMOST`，压暗直接掉出置顶带（见 native/crates/gs-win/src/spotlayer.rs 模块头）。
 */

import { describe, expect, it } from "vitest";
import { SPOT_BAND_REASSERT_MS, needsTopmostBandReassert } from "../src/spotlight-policy.js";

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
