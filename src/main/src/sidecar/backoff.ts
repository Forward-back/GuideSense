/**
 * 重连退避：RECONNECT_DELAYS_MS 档位 × RECONNECT_WINDOW_MS 滑动窗口（shared 常量）。
 * 从 supervisor 拆出，方便单测窗口语义（supervisor 本体依赖管道/进程，测试成本高）。
 */

import { RECONNECT_DELAYS_MS, RECONNECT_WINDOW_MS } from "@guidesense/shared";

export class ReconnectBudget {
	private failures: number[] = [];

	reset(): void {
		this.failures = [];
	}

	/** 已消耗的失败次数（非零时状态用 restarting 而非 starting）。 */
	get used(): number {
		return this.failures.length;
	}

	/** 记一次失败；返回下次重试延迟 ms，null=窗口内档位用尽（放弃自动重连）。 */
	planFailure(now = Date.now()): number | null {
		this.failures = this.failures.filter((t) => now - t < RECONNECT_WINDOW_MS);
		this.failures.push(now);
		if (this.failures.length > RECONNECT_DELAYS_MS.length) return null;
		return RECONNECT_DELAYS_MS[Math.min(this.failures.length - 1, RECONNECT_DELAYS_MS.length - 1)] ?? 0;
	}
}
