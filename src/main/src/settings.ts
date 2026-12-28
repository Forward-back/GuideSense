/**
 * 设置持久化：%APPDATA%/GuideSense/settings.json（app.getPath("userData")）。
 * 约定（ARCHITECTURE §10.1）：读取永不崩——坏文件改名 .bak 后用默认值；
 * 写入原子（临时文件 → rename）；每次变更 sanitize 后全量推 config.update。
 */

import { randomBytes } from "node:crypto";
import { existsSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { SETTING_DEFAULTS, sanitizeSettings, type SettingIssue, type Settings } from "@guidesense/shared";

const FILE_NAME = "settings.json";
const BACKUP_SUFFIX = ".bak";

export interface LoadedSettings {
	settings: Settings;
	issues: SettingIssue[];
	/** 原文件被判定损坏并备份成功时为备份路径。 */
	backedUpTo?: string;
}

/** 纯文件系统部分：目录由调用方给出（测试注入 tmpdir，生产注入 userData）。 */
export function loadSettingsFrom(dir: string): LoadedSettings {
	const file = join(dir, FILE_NAME);
	let raw: string;
	try {
		if (!existsSync(file)) return { settings: structuredClone(SETTING_DEFAULTS), issues: [] };
		raw = readFileSync(file, "utf8");
	} catch {
		return { settings: structuredClone(SETTING_DEFAULTS), issues: [] };
	}
	let parsed: unknown;
	try {
		parsed = JSON.parse(raw);
	} catch {
		// 损坏：备份后回落默认值
		let backedUpTo: string | undefined;
		try {
			backedUpTo = file + BACKUP_SUFFIX;
			renameSync(file, backedUpTo);
		} catch {
			backedUpTo = undefined; // 备份失败（占用/权限）也不阻塞启动
		}
		return {
			settings: structuredClone(SETTING_DEFAULTS),
			issues: [],
			...(backedUpTo ? { backedUpTo } : {}),
		};
	}
	const { settings, issues } = sanitizeSettings(parsed);
	return { settings, issues };
}

export function saveSettingsTo(dir: string, settings: Settings): void {
	const file = join(dir, FILE_NAME);
	// 原子写：唯一后缀临时文件，避免并发窗口互相覆盖 tmp 名
	const tmp = `${file}.${randomBytes(4).toString("hex")}.tmp`;
	writeFileSync(tmp, JSON.stringify(settings, null, "\t"), "utf8");
	renameSync(tmp, file);
}

/** 内存中的当前设置 + 合并保存；onChanged 回调负责推 sidecar / 广播 renderer。 */
export class SettingsStore {
	private current: Settings;
	readonly initialIssues: SettingIssue[];
	/** 损坏备份路径（若有）：透传给设置页显示提示条。 */
	readonly backedUpTo?: string;

	constructor(
		private readonly dir: string,
		loaded: LoadedSettings,
		private readonly onChanged: (s: Settings) => void,
	) {
		this.current = loaded.settings;
		this.initialIssues = loaded.issues;
		if (loaded.backedUpTo !== undefined) this.backedUpTo = loaded.backedUpTo;
	}

	get(): Settings {
		return this.current;
	}

	/** 部分更新：与当前全量合并 → sanitize → 落盘 → 广播。返回 sanitize 问题清单。 */
	update(partial: unknown): SettingIssue[] {
		const merged = { ...this.current, ...(typeof partial === "object" && partial !== null ? partial : {}) };
		const { settings, issues } = sanitizeSettings(merged);
		this.current = settings;
		try {
			saveSettingsTo(this.dir, settings);
		} catch (err) {
			console.error("[settings] save failed:", err);
		}
		this.onChanged(settings);
		return issues;
	}
}
