/**
 * 表单生成元数据：字段 → 区间 / 枚举 / 标签键 的映射。
 * 数值夹紧区间直接用 shared 的 SETTING_RANGES（单一来源，App.tsx 引用），
 * 其余字段 shared 未定义区间，输入框只做正数/类型保护，越界值交由主进程 sanitize 钳制。
 */

import { SETTING_ENUMS, type MessageKey, type SettingIssue } from "@guidesense/shared";

/**
 * 表单侧直接复用 shared 的问题结构（批 1 OCR）：原先这里手写一份 `reason: string` 的副本，
 * 把 `"clamped" | "invalid"` 联合抹平，`settings.issue.<reason>` 查表就变成编译期查不出来的
 * 动态拼键——新增或改名一个 reason 时，UI 会静默显示裸 reason 码。
 */
export type FieldIssue = SettingIssue;

/**
 * 枚举选项：唯一来源在 shared 的 SETTING_ENUMS（批 1 上移，主进程与 i18n 门禁同源）。
 * 值本身是线格式值，展示文案走 `settings.enum.<设置键>.<值>`（App.tsx labelOr）。
 */
export const FIELD_ENUMS: Record<string, readonly string[]> = SETTING_ENUMS;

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
