/**
 * 色板读屏名：DRAW_STYLE.palette 的十六进制串不适合直接当 aria-label（读屏会逐字符念「F F 3 B…」），
 * 这里给一份本地色名。键一律小写；新增色值时同步补两条，否则回退为原十六进制串（可用但不好读）。
 * 不放 src/shared 的 i18n：那是跨进程契约表，本任务边界内只动渲染层（docs/05-界面设计规范.md §13.6）。
 */

import type { Locale } from "@guidesense/shared";

const NAMES_ZH: Record<string, string> = {
	"#ff3b30": "红色",
	"#ff9500": "橙色",
	"#ffcc00": "黄色",
	"#34c759": "绿色",
	"#007aff": "蓝色",
	"#af52de": "紫色",
	"#ffffff": "白色",
};

const NAMES_EN: Record<string, string> = {
	"#ff3b30": "Red",
	"#ff9500": "Orange",
	"#ffcc00": "Yellow",
	"#34c759": "Green",
	"#007aff": "Blue",
	"#af52de": "Purple",
	"#ffffff": "White",
};

export function paletteLabel(hex: string, locale: Locale): string {
	const key = hex.toLowerCase();
	const table = locale === "zh-CN" ? NAMES_ZH : NAMES_EN;
	return table[key] ?? hex;
}
