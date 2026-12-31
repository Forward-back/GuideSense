/**
 * 降级台账的纯逻辑（从 supervisor.ts 拆出）。
 *
 * 为什么要单独成模块：supervisor 顶层 import node:child_process/node:net，把合并规则放它里面
 * 就得在快测里拉起进程层；纯函数拆出来后 src/main/test 直接 import 本文件（同 frames.test.ts 口径）。
 *
 * 语义（§9.4 / 批 1 修复）：hello_ack.degraded 是**握手期**降级（capture/tracking 探测），
 * 运行期 degrade 帧（magnifier.set 未实装等）此前只 emit 事件、从不进快照，导致工具条永远
 * 只看到握手期那一条。两者按 feature 合并，运行期条目覆盖握手期同一条目（更晚 = 更准）。
 */

import type { DegradeInfo } from "./types.js";

/** 线消息 degrade{feature,reason,detail} → DegradeInfo（未识别值宽容，按字符串读）。 */
export function degradeFromMessage(msg: Record<string, unknown>): DegradeInfo {
	return {
		feature: typeof msg.feature === "string" ? msg.feature : "?",
		reason: typeof msg.reason === "string" ? msg.reason : "?",
		detail: typeof msg.detail === "string" ? msg.detail : "",
	};
}

/** 同一 feature 只保留最新一条（详情可能被后续帧补全）；顺序按首次出现，避免抖动。 */
export function upsertDegrade(list: DegradeInfo[], info: DegradeInfo): DegradeInfo[] {
	const idx = list.findIndex((d) => d.feature === info.feature);
	if (idx < 0) return [...list, info];
	const next = [...list];
	next[idx] = info;
	return next;
}

/** 握手期 + 运行期合并为对外快照（按 feature 去重，运行期优先）。 */
export function mergeDegraded(ackDegraded: DegradeInfo[], live: DegradeInfo[]): DegradeInfo[] {
	if (live.length === 0) return ackDegraded;
	const ack = ackDegraded.filter((a) => !live.some((l) => l.feature === a.feature));
	return [...ack, ...live];
}
