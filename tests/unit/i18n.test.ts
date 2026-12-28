/**
 * i18n 完整性（§10.3）：两语言键集必须一致；每个设置键要么有专属
 * settings.field.<别名映射或 settings.field.<完整键名> 文案，要么在本测试白名单里写明理由。
 * 白名单即“当前渲染器用原始键名兜底”的 缺口 台账——新增设置键时必须二选一，防止无声漂移。
 */

import { describe, expect, it } from "vitest";
import { MESSAGES, SETTING_KEYS, translate, type Locale, type MessageKey } from "@guidesense/shared";

const locales = Object.keys(MESSAGES) as Locale[];

describe("键集一致性", () => {
	it("zh-CN 与 en 都存在且键集完全相同", () => {
		expect(locales).toEqual(expect.arrayContaining(["zh-CN", "en"]));
		const zh = Object.keys(MESSAGES["zh-CN"]).sort();
		const en = Object.keys(MESSAGES["en"]).sort();
		expect(en).toEqual(zh);
		expect(zh.length).toBeGreaterThan(0);
	});

	it("任何键在任何 locale 都能 translate 出非空串", () => {
		for (const locale of locales) {
			for (const key of Object.keys(MESSAGES[locale]) as MessageKey[]) {
				expect(translate(locale, key).length, `${locale}/${String(key)}`).toBeGreaterThan(0);
			}
		}
	});
});

/** 渲染器实际引用的字段级文案（与 settings 表单的映射保持一致）。 */
const FIELD_LABEL_KEYS: Partial<Record<(typeof SETTING_KEYS)[number], string>> = {
	"zoom.defaultScale": "settings.field.scaleDefault",
	"zoom.holdButton": "settings.field.holdButton",
	"capture.excludeFromCapture": "settings.field.excludeFromCapture",
};

/**
 * 无字段文案的设置键（明确豁免，白名单之外不允许再加）：
 * - schemaVersion：内部迁移版本号，UI 从不展示；
 * - enabled：由托盘/主开关按钮表达（tray.toggleMaster），不是表单字段。
 */
const UNLABELED_OK: Record<string, string> = {
	schemaVersion: "internal only, never rendered",
	enabled: "represented by master toggle button, not a settings field",
};

/** 与 settings 渲染层 labelFor 相同的解析规则：先别名，再 settings.field.<完整键名> 约定。 */
function fieldMsgKeyFor(settingKey: string): string {
	return FIELD_LABEL_KEYS[settingKey as keyof typeof FIELD_LABEL_KEYS] ?? `settings.field.${settingKey}`;
}

describe("设置键的文案覆盖", () => {
	it("逐键比对：每个 SETTING_KEYS 条目有可解析的 field 文案（两语言），或在白名单中豁免", () => {
		for (const key of SETTING_KEYS) {
			const msgKey = fieldMsgKeyFor(key);
			for (const locale of locales) {
				const table = MESSAGES[locale] as Record<string, string | undefined>;
				const value = table[msgKey];
				const whitelisted = key in UNLABELED_OK;
				if (whitelisted) {
					// 白名单键不允许顺手配上文案（配了就说明豁免理由过期）
					expect(value, `${locale}/${msgKey} 已存在，应从 UNLABELED_OK 移除`).toBeUndefined();
					continue;
				}
				expect(typeof value, `${locale}/${msgKey}`).toBe("string");
				// 文案必须是真翻译，不能等于键名本身
				expect(value, `${locale}/${msgKey}`).not.toBe(msgKey);
			}
		}
		// 白名单也不能多列已覆盖的键
		for (const key of Object.keys(UNLABELED_OK)) {
			expect(SETTING_KEYS as readonly string[], `白名单键 ${key} 已不在 SETTING_KEYS`).toContain(key);
			expect(fieldMsgKeyFor(key) in MESSAGES["zh-CN"], `白名单键 ${key} 已有文案`).toBe(false);
		}
	});

	it("FIELD_LABEL_KEYS 引用的文案键真实存在（两语言）", () => {
		for (const locale of locales) {
			for (const msgKey of Object.values(FIELD_LABEL_KEYS)) {
				expect(msgKey in MESSAGES[locale], `${locale}/${msgKey}`).toBe(true);
			}
		}
	});

	it("五个设置分组（zoom/magnifier/fx/capture/system）都有 section 文案", () => {
		for (const section of ["zoom", "magnifier", "fx", "capture", "system"]) {
			for (const locale of locales) {
				expect(translate(locale, `settings.section.${section}` as MessageKey).length).toBeGreaterThan(0);
			}
		}
	});
});
