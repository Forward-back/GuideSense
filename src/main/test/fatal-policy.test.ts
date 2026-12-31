import { describe, expect, it } from "vitest";

import { isTerminalFatal } from "../src/sidecar/supervisor.js";

/**
 * Fatal 分流（批 1）：终态拒绝 vs 可自愈故障。
 * 回归动机：驱动线程因泵队列持续反压而自杀时发 `INTERNAL`，若一并停在 rejected，
 * 用户只能手动点托盘重试——把一个能自愈的故障转嫁成了人工操作。
 */
describe("sidecar Fatal 分流", () => {
	it("配置/版本层面的拒绝才终态停在 rejected", () => {
		for (const code of ["TOKEN_REJECTED", "VERSION_MISMATCH", "BAD_MAGIC"]) {
			expect(isTerminalFatal(code), code).toBe(true);
		}
	});

	it("链路层故障走重连补发，不要求人工重试", () => {
		for (const code of ["INTERNAL", "NOT_HANDSHAKED", "COMMAND_QUEUE_FULL", "WIN32_ERROR", "CAPABILITY_UNAVAILABLE"]) {
			expect(isTerminalFatal(code), code).toBe(false);
		}
	});

	it("未知/缺失 code 保守按可自愈处理（重连成本远低于卡死）", () => {
		expect(isTerminalFatal("")).toBe(false);
		expect(isTerminalFatal("SOMETHING_NEW")).toBe(false);
	});
});
