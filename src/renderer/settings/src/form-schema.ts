/**
 * 表单生成元数据：字段 → 区间 / 枚举 / 标签键 的映射。
 * 数值夹紧区间直接用 shared 的 SETTING_RANGES（单一来源，App.tsx 引用），
 * 其余字段 shared 未定义区间，输入框只做正数/类型保护，越界值交由主进程 sanitize 钳制。
 */

import type { MessageKey } from "@guidesense/shared";

export interface FieldIssue {
	key: string;
	reason: string;
	from: unknown;
	to: unknown;
}

/** 枚举选项（前三个来自 shared 的枚举联合；holdButton 文档限鼠标侧键） */
export const FIELD_ENUMS: Record<string, readonly string[]> = {
	"magnifier.shape": ["rounded-rect", "circle", "rect"],
	"capture.sessionMode": ["auto", "alwaysOn"],
	"system.language": ["zh-CN", "en"],
	"zoom.holdButton": ["XBUTTON2", "XBUTTON1"],
};

/**
 * 历史遗留的短标签键别名；其余字段的约定是 `settings.field.<完整键名>`
 * （见 shared/i18n.ts），App.tsx 的 labelFor 先查别名再按约定拼键，缺键回落原始键名。
 */
export const FIELD_LABEL_KEYS: Record<string, MessageKey> = {
	"zoom.defaultScale": "settings.field.scaleDefault",
	"zoom.holdButton": "settings.field.holdButton",
	"capture.excludeFromCapture": "settings.field.excludeFromCapture",
};

/** 顶层分组：dotted key 前缀 → settings.section.* 键；无前缀进 app.name 组 */
export const SECTION_ORDER = ["", "zoom", "magnifier", "fx", "capture", "system"] as const;

export function sectionKeyOf(key: string): string {
	const dot = key.indexOf(".");
	return dot < 0 ? "" : key.slice(0, dot);
}
