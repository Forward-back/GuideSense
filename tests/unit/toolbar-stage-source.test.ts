/**
 * 批 6E：工具条「舞台源」标签的裁决（`stageSourceLabel`，实现在 src/shared/src/i18n.ts）。
 *
 * 为什么测在这里而不是 renderer 目录：vitest.config.ts:34 的 include 只收 `src/main/test/**`、
 * `tests/unit/**`、`tests/integration/**`，`src/renderer/**` 下的 *.test.ts 不会被收集；
 * 而这段判定（能力位闸门、两态、失效原因、未知值兜底）是纯 locale 逻辑，不需要 React，
 * 也不该为测而 mock。留在 shared 里同时能被设置页/未来入口复用。
 *
 * 类型层的一条红线这里说明一下即可，不做断言：入参 `StageSourceSnapshot` 只有
 * capable / windowTarget / invalidReason 三个字段，没有 title 与进程名——所以「顺手把窗口标题
 * 显示出来」在这条路上编译不过（ADR-0009 补充 6：标题属屏幕内容，工具条零新数据面）。
 */

import { describe, expect, it } from "vitest";
import {
	stageSourceLabel,
	translate,
	type Locale,
	type MessageKey,
	type StageSourceSnapshot,
} from "@guidesense/shared";

/** 协议生成物 WindowInvalidReason 的三个值（union 进不了运行时，这里显式列出与键表对账）。 */
const INVALID_REASONS = ["closed", "minimized", "acquisitionFailed"] as const;

const ZH: Locale = "zh-CN";
const EN: Locale = "en";
const locales: Locale[] = [ZH, EN];

function snap(overrides: Partial<StageSourceSnapshot> = {}): StageSourceSnapshot {
	return { capable: true, windowTarget: null, invalidReason: null, ...overrides };
}

describe("能力位闸门", () => {
	it("capable 为 false 时返回 null（老 sidecar 缺键 = undefined，调用侧判 `=== true` 后落到这里）", () => {
		for (const locale of locales) {
			expect(stageSourceLabel(locale, snap({ capable: false }))).toBeNull();
		}
	});

	it("闸门优先于内容：即使快照里有句柄与失效原因，能力位不成立也不渲染", () => {
		const label = stageSourceLabel(ZH, snap({ capable: false, windowTarget: 4242, invalidReason: "closed" }));
		expect(label).toBeNull();
	});
});

describe("两态文案（ADR-0009 补充 1/3）", () => {
	it("未钉住 → 「自动：当前前台」", () => {
		expect(stageSourceLabel(ZH, snap())).toEqual({
			text: "自动：当前前台",
			title: "自动：当前前台；设置页「演示窗口」可改",
			invalid: false,
		});
		expect(stageSourceLabel(EN, snap())?.text).toBe("Auto: foreground");
	});

	it("已钉住 → 「已锁定：#尾4」，只用尾数、不带标题", () => {
		expect(stageSourceLabel(ZH, snap({ windowTarget: 1234567 }))?.text).toBe("已锁定：#4567");
		expect(stageSourceLabel(EN, snap({ windowTarget: 1234567 }))?.text).toBe("Locked: #4567");
	});

	it("尾数口径同设置页：取末 4 位，不足 4 位原样（不补零、不截前段）", () => {
		expect(stageSourceLabel(ZH, snap({ windowTarget: 90 }))?.text).toBe("已锁定：#90");
		expect(stageSourceLabel(ZH, snap({ windowTarget: 1234567890 }))?.text).toBe("已锁定：#7890");
	});

	it("title 带全口径（改动入口），可见文案里没有", () => {
		for (const locale of locales) {
			const label = stageSourceLabel(locale, snap({ windowTarget: 7777 }))!;
			const where = translate(locale, "toolbar.source.note.settings");
			expect(label.text).not.toContain(where);
			expect(label.title.startsWith(label.text)).toBe(true);
			expect(label.title).toContain(where);
		}
	});

	it("失效原因清空后回到两态（下一次状态推送自然消失，不需要额外清理动作）", () => {
		const cleared = stageSourceLabel(ZH, snap({ invalidReason: null, windowTarget: null }));
		expect(cleared?.invalid).toBe(false);
		expect(cleared?.text).toBe("自动：当前前台");
	});
});

describe("失效态（window.invalidated 到达）", () => {
	it("三个原因都有映射，且显示的是译文而不是裸枚举名", () => {
		for (const locale of locales) {
			for (const reason of INVALID_REASONS) {
				const label = stageSourceLabel(locale, snap({ invalidReason: reason }))!;
				expect(label.text).toBe(translate(locale, `toolbar.source.invalid.${reason}` as MessageKey));
				expect(label.text).not.toBe(reason);
				expect(label.invalid).toBe(true);
			}
		}
	});

	it("失效态优先于两态，且不带旧句柄（失效即已回退自动源，留着 #尾数会读成「仍然锁着」）", () => {
		const label = stageSourceLabel(ZH, snap({ windowTarget: 4242, invalidReason: "closed" }))!;
		expect(label.invalid).toBe(true);
		expect(label.text).toBe("窗口已关闭");
		expect(label.text).not.toContain("#4242");
		expect(label.title).toContain(translate(ZH, "toolbar.source.note.reverted"));
	});

	it("未知原因回落原文，不空不崩（口径同 degradeLabel；sidecar 版本漂移时的兜底）", () => {
		for (const locale of locales) {
			const label = stageSourceLabel(locale, snap({ invalidReason: "somethingNew" }))!;
			expect(label.text).toBe("somethingNew");
			expect(label.invalid).toBe(true);
			expect(label.title.length).toBeGreaterThan(label.text.length);
		}
	});
});

describe("宽度预算（860×76，状态区可用约 141px，见 toolbar/src/styles.css 末段）", () => {
	// 按像素估宽而不是数字符：中文「已锁定：#4567」有 9 个字符却只有约 81px（半角数字宽 ≈ 6.6px），
	// 用字符数当闸门会把合法文案判死，也会放过英文长句。估宽口径同 styles.css 末段那段算式：
	// 全角 12px/字（caption-sm），半角 6.6px/字（Inter 12px 均值）。
	const estWidth = (s: string): number =>
		[...s].reduce((w, ch) => w + (ch.charCodeAt(0) > 0x2e80 ? 12 : 6.6), 0);

	const cases: StageSourceSnapshot[] = [
		snap(),
		snap({ windowTarget: 1234567 }),
		...INVALID_REASONS.map((reason) => snap({ invalidReason: reason })),
	];

	it("中文可见文案不超过 84px：与连接文案「渲染服务已连接」同宽，撤除阶梯的 750/744 阈值就是按它算的", () => {
		for (const c of cases) {
			expect(Math.round(estWidth(stageSourceLabel(ZH, c)!.text)), `${ZH} ${stageSourceLabel(ZH, c)!.text}`).toBeLessThanOrEqual(84);
		}
	});

	it("两语言可见文案 + 圆点与间距 12px 都不超过状态区可用的 141px（超了会裁半截字或顶出圆角）", () => {
		for (const locale of locales) {
			for (const c of cases) {
				const text = stageSourceLabel(locale, c)!.text;
				expect(Math.round(estWidth(text) + 12), `${locale} ${text}`).toBeLessThanOrEqual(141);
			}
		}
	});
});
