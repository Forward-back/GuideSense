/**
 * 设置页：表单由 SETTING_DEFAULTS 生成（spec 要求），改动即时经 settings.set 落盘；
 * sanitize 回传的 issues 就近显示在字段行上；主进程同时推送 config.update 给侧车。
 */

import { useCallback, useEffect, useState, type JSX } from "react";
import {
	SETTING_DEFAULTS,
	SETTING_RANGES,
	settingFieldRange,
	translate,
	type Locale,
	type MessageKey,
	type SettingKey,
	type Settings,
} from "@guidesense/shared";
import { FIELD_ENUMS, FIELD_LABEL_KEYS, SECTION_ORDER, sectionKeyOf, type FieldIssue } from "./form-schema.js";

type FieldValue = string | number | boolean | Record<string, string | number>;

function trSafe(locale: Locale, key: MessageKey): string {
	try {
		return translate(locale, key);
	} catch {
		return key;
	}
}

/**
 * 约定键查表（批 1）：命中返回译文，未命中返回 fallback（原始值），
 * 而不是把 `settings.enum.xxx` 这种内部键名甩给用户看。
 */
function labelOr(key: string, fallback: string, locale: Locale): string {
	const text = trSafe(locale, key as MessageKey);
	return text === key ? fallback : text;
}

function labelFor(key: string, locale: Locale): { text: string; raw: boolean } {
	const alias = FIELD_LABEL_KEYS[key];
	if (alias) return { text: trSafe(locale, alias), raw: false };
	// 约定键 settings.field.<完整键名>；trSafe 缺键时原样返回键名，据此回落
	const dotted = `settings.field.${key}` as MessageKey;
	const text = trSafe(locale, dotted);
	return text === dotted ? { text: key, raw: true } : { text, raw: false };
}

export function App() {
	const [settings, setSettings] = useState<Settings | null>(null);
	const [issues, setIssues] = useState<FieldIssue[]>([]);
	const [backedUpTo, setBackedUpTo] = useState<string | undefined>(undefined);

	useEffect(() => {
		void window.guideSense.getSettings().then((r) => {
			setSettings(r.settings);
			setIssues(r.issues ?? []);
			setBackedUpTo(r.backedUpTo);
		});
		return window.guideSense.onStateChanged((s) => setSettings(s.settings));
	}, []);

	const commit = useCallback(async (key: string, value: unknown): Promise<void> => {
		const res = await window.guideSense.setSettings({ [key]: value });
		// 保留本次 sanitize 的全部 issue（嵌套键就近显示）；
		// 钳制后的权威值随 state.changed 广播回来，onStateChanged 已更新表单
		setIssues(res.issues ?? []);
		if (!res.ok && res.error) console.warn("settings.set failed", res.error);
	}, []);

	const commitNested = useCallback(
		async (key: string, sub: string, value: unknown): Promise<void> => {
			const cur = settings ? (settings[key as keyof Settings] as Record<string, string | number>) : {};
			await commit(key, { ...cur, [sub]: value });
		},
		[commit, settings],
	);

	// 标题栏两个分支都要渲染（批 1 OCR）：窗口是 titleBarStyle:"hidden"，加载中的那一屏
	// 若没有 drag 区就完全拖不动，IPC 万一不返回则永久卡在不可移动的窗口里。
	const titlebar = (loc: "zh-CN" | "en") => (
		<header className="titlebar">
			<span className="title">{trSafe(loc, "settings.title")}</span>
		</header>
	);

	if (!settings) {
		return (
			<div className="page">
				{titlebar("zh-CN")}
				…
			</div>
		);
	}
	const locale = settings["system.language"] ?? "zh-CN";
	// 分隔符按 locale：全角标点会一路跟进英文界面（批 1 OCR）
	const colon = locale === "zh-CN" ? "：" : ": ";
	const sep = locale === "zh-CN" ? "；" : "; ";
	const issuesFor = (key: string): FieldIssue[] =>
		issues.filter((i) => i.key === key || key.startsWith(`${i.key}.`) || i.key.startsWith(`${key}.`));

	const renderNumber = (key: string, value: number): JSX.Element => {
		const range = SETTING_RANGES[key as SettingKey];
		return (
			<>
				<input
					type="number"
					min={range?.[0]}
					max={range?.[1]}
					step={key.includes("Step") || key === "zoom.wheelStep" ? 0.05 : 0.1}
					value={value}
					aria-label={key}
					onChange={(e) => {
						const n = Number(e.target.value);
						if (Number.isFinite(n)) void commit(key, n);
					}}
				/>
			</>
		);
	};

	const renderField = (key: string, value: FieldValue): JSX.Element => {
		if (typeof value === "boolean") {
			return (
				<input type="checkbox" aria-label={key} checked={value} onChange={(e) => void commit(key, e.target.checked)} />
			);
		}
		if (typeof value === "number") return renderNumber(key, value);
		if (typeof value === "string") {
			const opts = FIELD_ENUMS[key];
			if (opts) {
				return (
					<select value={value} aria-label={key} onChange={(e) => void commit(key, e.target.value)}>
						{opts.map((o) => (
							<option key={o} value={o}>
								{labelOr(`settings.enum.${key}.${o}`, o, locale)}
							</option>
						))}
					</select>
				);
			}
			return (
				<input
					type="text"
					value={value}
					aria-label={key}
					onChange={(e) => {
						const v = e.target.value;
						if (v.length <= 64) void commit(key, v);
					}}
				/>
			);
		}
		// 嵌套对象（magnifier.sizeLogicalPx / fx.ringParams）：逐子字段展开。
		// 批 5A：数字子字段走 `settingFieldRange`（放大镜尺寸 80..1200 逻辑像素，与
		// native/crates/gs-sidecar/src/lensctl.rs 常量同口径），而不是写个离谱值再等
		// sanitize 回显 issue。范围表键类型已收窄到「对象型设置键 × 字段名」，取范围统一走该函数。
		return (
			<div className="subgrid">
				{Object.entries(value).map(([sub, sv]) =>
					typeof sv === "number" ? (
						<label key={sub} className="subfield">
							{labelOr(`settings.field.${key}.${sub}`, sub, locale)}
							<input
								type="number"
								value={sv}
								aria-label={`${key}.${sub}`}
								min={settingFieldRange(key as SettingKey, sub)?.[0]}
								max={settingFieldRange(key as SettingKey, sub)?.[1]}
								// 步进来自区间表第三项（`SETTING_OBJECT_RANGES`）。不写 step 时浏览器按
								// step=1 校验，`amplitude: 0.02` 这类小数出厂值会 stepMismatch，
								// 微调箭头在 [0,1] 之间只能跳 0/1（OCR 批 5B 中危 9）。
								step={settingFieldRange(key as SettingKey, sub)?.[2] ?? 1}
								onChange={(e) => {
									const n = Number(e.target.value);
									if (Number.isFinite(n)) void commitNested(key, sub, n);
								}}
							/>
						</label>
					) : (
						<label key={sub} className="subfield">
							{labelOr(`settings.field.${key}.${sub}`, sub, locale)}
							<input
								type="color"
								value={String(sv)}
								aria-label={`${key}.${sub}`}
								onChange={(e) => void commitNested(key, sub, e.target.value)}
							/>
						</label>
					),
				)}
			</div>
		);
	};

	const groups = SECTION_ORDER.map((prefix) => ({
		prefix,
		title: prefix === "" ? trSafe(locale, "app.name") : trSafe(locale, `settings.section.${prefix}` as MessageKey),
		keys: Object.keys(SETTING_DEFAULTS).filter((k) => k !== "schemaVersion" && sectionKeyOf(k) === prefix),
	})).filter((g) => g.keys.length > 0);

	return (
		<div className="page">
			{/* 窗口标题栏改自绘（批 1）：拖拽区在这里，caption 按钮由系统叠加层画在右上 */}
			{titlebar(locale)}
			{backedUpTo !== undefined && (
				<div className="banner">{trSafe(locale, "settings.banner.corruptBackup")}</div>
			)}
			{groups.map((g) => (
				<section key={g.prefix || "general"}>
					<h2>{g.title}</h2>
					{g.keys.map((key) => {
						const lab = labelFor(key, locale);
						const errs = issuesFor(key);
						return (
							<div className="row" key={key}>
								<span className="label">
									{lab.raw ? <span className="raw">{lab.text}</span> : lab.text}
									{errs.length > 0 && (
										<span className="raw issue">
											{errs
												.map((i) => {
													const what = labelOr(`settings.issue.${i.reason}`, i.reason, locale);
													return `${what}${colon}${JSON.stringify(i.from)} → ${JSON.stringify(i.to)}`;
												})
												.join(sep)}
										</span>
									)}
								</span>
								{/* 键集来自 SETTING_DEFAULTS（表单生成依据），值取当前 settings */}
								{renderField(key, settings[key as keyof Settings] as FieldValue)}
							</div>
						);
					})}
				</section>
			))}
		</div>
	);
}
