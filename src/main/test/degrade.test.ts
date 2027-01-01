/**
 * 运行期降级台账（批 1 缺陷 3）：实时 degrade 必须进状态快照。
 *
 * 缺陷原貌：supervisor 收到 degrade 帧只 emit 事件，getSnapshot().degraded 只回
 * hello_ack.degraded ⇒ 新开的工具条/设置页永远看不到运行期降级（特效层未实装、
 * 捕获源丢失等），状态区显示「无降级」，用户以为功能坏了。合并规则按 feature 去重，
 * 运行期条目覆盖握手期同条目（更晚 = 更准）。
 * 下方 `M1 未实装 magnifier.set` 只是任意字符串夹具（`degradeFromMessage` 与生产文案无关）；
 * 批 5A 起放大镜已实装，真机上再出现该 detail 说明接线回退了。
 */

import { describe, expect, it } from "vitest";
import {
	degradeFromMessage,
	mergeDegraded,
	upsertDegrade,
} from "../src/sidecar/degrade.js";
import type { DegradeInfo } from "../src/sidecar/types.js";

describe("degradeFromMessage（线帧 → 台账条目，宽容读）", () => {
	it("取 feature/reason/detail 三个字符串字段", () => {
		const info = degradeFromMessage({
			kind: "degrade",
			feature: "magnifier",
			reason: "capability-unavailable",
			detail: "M1 未实装 magnifier.set",
		});
		expect(info).toEqual({
			feature: "magnifier",
			reason: "capability-unavailable",
			detail: "M1 未实装 magnifier.set",
		});
	});

	it("缺字段回落占位值，不抛（未识别线值按字符串读）", () => {
		expect(degradeFromMessage({ kind: "degrade" })).toEqual({ feature: "?", reason: "?", detail: "" });
	});
});

describe("upsertDegrade（同 feature 覆盖，首现顺序稳定）", () => {
	const capture: DegradeInfo = { feature: "capture", reason: "r1", detail: "d1" };
	const magnifier: DegradeInfo = { feature: "magnifier", reason: "r1", detail: "d1" };

	it("新 feature 追加到末尾", () => {
		const list = upsertDegrade(upsertDegrade([], capture), magnifier);
		expect(list.map((d) => d.feature)).toEqual(["capture", "magnifier"]);
	});

	it("同 feature 覆盖旧条目并保持原位（状态区不抖动）", () => {
		const first = upsertDegrade([], capture);
		const updated = upsertDegrade(upsertDegrade(first, magnifier), {
			feature: "capture",
			reason: "r2",
			detail: "源丢失",
		});
		expect(updated).toHaveLength(2);
		expect(updated[0]).toEqual({ feature: "capture", reason: "r2", detail: "源丢失" });
	});

	it("不原地改动入参（emitState 与快照共享同一数组引用）", () => {
		const base: DegradeInfo[] = [capture];
		upsertDegrade(base, magnifier);
		expect(base).toHaveLength(1);
	});
});

describe("mergeDegraded（握手期 + 运行期 → 对外快照）", () => {
	it("运行期为空时原样返回握手期列表", () => {
		const ack: DegradeInfo[] = [{ feature: "tracking", reason: "r", detail: "d" }];
		expect(mergeDegraded(ack, [])).toEqual(ack);
	});

	it("同 feature 时运行期覆盖握手期，其余保留", () => {
		const ack: DegradeInfo[] = [
			{ feature: "capture", reason: "handshake", detail: "探测失败" },
			{ feature: "tracking", reason: "handshake", detail: "M1 未迁移" },
		];
		const live: DegradeInfo[] = [{ feature: "capture", reason: "runtime", detail: "源丢失" }];
		expect(mergeDegraded(ack, live)).toEqual([
			{ feature: "tracking", reason: "handshake", detail: "M1 未迁移" },
			{ feature: "capture", reason: "runtime", detail: "源丢失" },
		]);
	});
});
