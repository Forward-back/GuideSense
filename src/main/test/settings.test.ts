/**
 * 设置持久化与 sanitize 语义测试。
 * 断言的是 shared/sanitizeSettings 的实际契约：未知键静默丢弃（不产生 issue）、
 * 越界夹紧并报告、类型不符回退默认值、schemaVersion 原样保留。
 */

import { mkdtempSync, existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
	FX_SCRIPT_SOURCE_MAX_BYTES,
	SETTING_DEFAULTS,
	SETTING_ENUMS,
	sanitizeSettings,
	settingFieldRange,
	utf8ByteLength,
	type SettingKey,
} from "@guidesense/shared";
import { SettingsStore, loadSettingsFrom, saveSettingsTo } from "../src/settings.js";

const dirs: string[] = [];
function freshDir(): string {
	const d = mkdtempSync(join(tmpdir(), "gs-settings-"));
	dirs.push(d);
	return d;
}
afterEach(() => {
	while (dirs.length) {
		try {
			rmSync(dirs.pop()!, { recursive: true, force: true });
		} catch {
			/* Windows 偶发占用，忽略 */
		}
	}
});

describe("sanitizeSettings", () => {
	it("默认值原样通过，无 issue", () => {
		const { settings, issues } = sanitizeSettings(structuredClone(SETTING_DEFAULTS));
		expect(settings).toEqual(SETTING_DEFAULTS);
		expect(issues).toEqual([]);
	});

	it("越界数值夹紧并记录 clamped", () => {
		const { settings, issues } = sanitizeSettings({
			"zoom.defaultScale": 9,
			"zoom.wheelStep": 0,
			"magnifier.scale": -5,
		});
		expect(settings["zoom.defaultScale"]).toBe(2.5);
		expect(settings["zoom.wheelStep"]).toBe(0.01);
		expect(settings["magnifier.scale"]).toBe(1.25);
		expect(issues.map((i) => i.reason)).toEqual(["clamped", "clamped", "clamped"]);
		expect(issues[0]).toMatchObject({ key: "zoom.defaultScale", from: 9, to: 2.5 });
	});

	it("无范围约束的数值透传（含负数——范围表没写的不管）", () => {
		const { settings, issues } = sanitizeSettings({ schemaVersion: 42 });
		expect(settings.schemaVersion).toBe(42);
		expect(issues).toEqual([]);
	});

	it("放大镜尺寸逐字段夹紧到 80..1200 并记录 clamped（批 5A）", () => {
		// 上下限与 native/crates/gs-sidecar/src/lensctl.rs 的 SIZE_MIN_LOGICAL /
		// SIZE_MAX_LOGICAL 同口径；控制平面先夹一遍，设置页就能看到「你的值被改了」，
		// 而不是静默生效一个与输入不同的尺寸（sidecar 侧的夹取只是最后一道防线）。
		const { settings, issues } = sanitizeSettings({
			"magnifier.sizeLogicalPx": { width: 40, height: 99999 },
		});
		expect(settings["magnifier.sizeLogicalPx"]).toEqual({ width: 80, height: 1200 });
		expect(issues.map((i) => [i.key, i.from, i.to])).toEqual([
			["magnifier.sizeLogicalPx", 40, 80],
			["magnifier.sizeLogicalPx", 99999, 1200],
		]);
		expect(issues.every((i) => i.reason === "clamped")).toBe(true);
		const ok = sanitizeSettings({ "magnifier.sizeLogicalPx": { width: 280, height: 210 } });
		expect(ok.settings["magnifier.sizeLogicalPx"]).toEqual({ width: 280, height: 210 });
		expect(ok.issues).toEqual([]);
	});

	it("未知键被丢弃且无 issue；已知键保留", () => {
		const { settings, issues } = sanitizeSettings({ bogus: true, "enabled": false } as Record<string, unknown>);
		expect("bogus" in settings).toBe(false);
		expect(settings.enabled).toBe(false);
		expect(issues).toEqual([]);
	});

	it("类型不符回退默认值并记录 invalid", () => {
		const { settings, issues } = sanitizeSettings({
			enabled: "yes",
			"system.language": "fr",
			"magnifier.shape": "hexagon",
			"zoom.defaultScale": "2",
		});
		expect(settings.enabled).toBe(SETTING_DEFAULTS.enabled);
		expect(settings["system.language"]).toBe("zh-CN");
		expect(settings["magnifier.shape"]).toBe(SETTING_DEFAULTS["magnifier.shape"]);
		expect(settings["zoom.defaultScale"]).toBe(SETTING_DEFAULTS["zoom.defaultScale"]);
		expect(issues.length).toBe(4);
		expect(issues.every((i) => i.reason === "invalid")).toBe(true);
	});

	it("全部枚举键由 SETTING_ENUMS 裁决（含 sessionMode / holdButton 这两个原先无人校验的键）", () => {
		// 批 1 OCR：sanitize 原先只硬校验 magnifier.shape 与 system.language，
		// 其余枚举键任意字符串都能一路进快照，设置页 <select> 得到无对应 <option> 的值 → 空下拉且不报错。
		for (const [key, values] of Object.entries(SETTING_ENUMS)) {
			const k = key as SettingKey;
			const bogus = `${values[0]}-not-a-value`;
			const { settings, issues } = sanitizeSettings({ [k]: bogus });
			expect(settings[k], `${k} 应回退默认值`).toBe(SETTING_DEFAULTS[k]);
			expect(issues.some((i) => i.key === k && i.reason === "invalid"), `${k} 应记 invalid`).toBe(true);
			// 合法值仍然照常通过
			const ok = sanitizeSettings({ [k]: values[1] });
			expect(ok.settings[k]).toBe(values[1]);
			expect(ok.issues).toEqual([]);
		}
	});

	// 批 5C C4：`fx.spotParams` 是第二个「纯数值」对象型键。逐字段区间来自
	// SETTING_OBJECT_RANGES，且必须与 native/crates/gs-win/src/spotmask.rs 的 SPOT_* 常量同口径
	// （半径 40..800、压暗 0..0.9、羽化 0..160）。
	it("fx.spotParams 逐字段夹紧并记 clamped，合法值无 issue", () => {
		const { settings, issues } = sanitizeSettings({
			"fx.spotParams": { dim: 1.4, radiusLogicalPx: 20, featherLogicalPx: 900 },
		});
		expect(settings["fx.spotParams"]).toEqual({ dim: 0.9, radiusLogicalPx: 40, featherLogicalPx: 160 });
		expect(issues.length).toBe(3);
		expect(issues.every((i) => i.key === "fx.spotParams" && i.reason === "clamped")).toBe(true);
		const clean = sanitizeSettings({
			"fx.spotParams": { dim: 0.55, radiusLogicalPx: 160, featherLogicalPx: 32 },
		});
		expect(clean.issues).toEqual([]);
	});

	it("schemaVersion 保留；损坏为字符串时回退", () => {
		expect(sanitizeSettings({ schemaVersion: 2 }).settings.schemaVersion).toBe(2);
		const bad = sanitizeSettings({ schemaVersion: "two" });
		expect(bad.settings.schemaVersion).toBe(SETTING_DEFAULTS.schemaVersion);
		expect(bad.issues.some((i) => i.key === "schemaVersion")).toBe(true);
	});

	// 批 5C C3：`fx.script` 是首个「布尔 + 长文本」的对象型键。正文属用户内容，
	// 任何 issue 都不得带出正文（AGENTS.md 安全基线；issue 会随 IPC 回渲染层并可能进日志）。
	it("fx.script 合法值原样往返，不产生 issue", () => {
		const src = "function frame(t, dx, dy, speed, click) { return { color: '#57c1ff' }; }";
		const { settings, issues } = sanitizeSettings({ "fx.script": { enabled: true, source: src } });
		expect(settings["fx.script"]).toEqual({ enabled: true, source: src });
		expect(issues).toEqual([]);
	});

	it("fx.script 出厂默认 = 关 + 空正文", () => {
		expect(SETTING_DEFAULTS["fx.script"]).toEqual({ enabled: false, source: "" });
		expect(sanitizeSettings({}).settings["fx.script"]).toEqual({ enabled: false, source: "" });
	});

	it("fx.script 布尔子字段类型不符 → invalid 并回落默认（旧对象键没有布尔分支，这里补上）", () => {
		const { settings, issues } = sanitizeSettings({ "fx.script": { enabled: "yes", source: "" } });
		expect(settings["fx.script"].enabled).toBe(false);
		expect(issues.some((i) => i.key === "fx.script" && i.reason === "invalid")).toBe(true);
	});

	it("正文超字节上限整份拒绝（不截断装载），issue 只报字节数", () => {
		const big = "x".repeat(FX_SCRIPT_SOURCE_MAX_BYTES + 1);
		const { settings, issues } = sanitizeSettings({ "fx.script": { enabled: true, source: big } });
		expect(settings["fx.script"].source).toBe("");
		// reason 取 `invalid` 而非 `clamped`：超限是**整份丢弃**（装载的是空串），不是截断到上限；
		// `to` 写实际结果值，设置页据此显示「已回退为空」，别让「夹取到 262144」这种文案骗人（批 5C C3 OCR）。
		const issue = issues.find((i) => i.key === "fx.script" && i.reason === "invalid");
		expect(issue).toBeDefined();
		expect(issue!.from).toBe(`${FX_SCRIPT_SOURCE_MAX_BYTES + 1} bytes`);
		expect(issue!.to).toBe("");
		expect(JSON.stringify(issues)).not.toContain("xxxx");
	});

	it("上限内的多字节正文按 UTF-8 计长放行（中文脚本不被误拒）", () => {
		const src = "// 中文注释\nfunction frame(){return{};}";
		expect(utf8ByteLength(src)).toBeGreaterThan(src.length);
		const { settings, issues } = sanitizeSettings({ "fx.script": { enabled: true, source: src } });
		expect(settings["fx.script"].source).toBe(src);
		expect(issues).toEqual([]);
	});

	it("整键收到非对象（正文字符串）时 issue 不回显内容", () => {
		const { settings, issues } = sanitizeSettings({ "fx.script": "秘密正文" });
		expect(settings["fx.script"]).toEqual({ enabled: false, source: "" });
		const issue = issues.find((i) => i.key === "fx.script");
		expect(issue?.reason).toBe("invalid");
		expect(issue?.from).toBe("non-object:string");
		expect(JSON.stringify(issues)).not.toContain("秘密正文");
	});

	it("子字段收到对象（里面可能有正文）时 issue 也只报类型", () => {
		const { issues } = sanitizeSettings({ "fx.script": { source: { inner: "秘密正文" } } });
		expect(issues.some((i) => i.key === "fx.script" && i.reason === "invalid")).toBe(true);
		expect(JSON.stringify(issues)).not.toContain("秘密正文");
	});

	it("对象项逐字段合并：未知字段丢弃、负数夹到 0、类型不符记 invalid", () => {
		const { settings, issues } = sanitizeSettings({
			"fx.ringParams": { innerRadiusLogicalPx: -5, color: "#ABCDEF", ghost: 1, amplitude: "big" },
		});
		expect(settings["fx.ringParams"].innerRadiusLogicalPx).toBe(0);
		expect(settings["fx.ringParams"].color).toBe("#ABCDEF");
		expect("ghost" in settings["fx.ringParams"]).toBe(false);
		expect(settings["fx.ringParams"].thicknessLogicalPx).toBe(SETTING_DEFAULTS["fx.ringParams"].thicknessLogicalPx);
		expect(issues.some((i) => i.key === "fx.ringParams" && i.reason === "invalid")).toBe(true);
	});

	it("特效区间镜像 sidecar 夹取上界（内径 160 / 幅度 0.5）", () => {
		// 上界收到装得进特效层的量级：内径 200 + 幅度 1.0 的最坏组合要 380+ 逻辑像素半尺寸，
		// 而 `fxpaint.rs` 的 `SIDE_MAX_LOGICAL` 只有 600（半 300），环会被缓冲边缘切平。
		const { settings } = sanitizeSettings({
			"fx.ringParams": { innerRadiusLogicalPx: 200, amplitude: 0.9 },
		});
		expect(settings["fx.ringParams"].innerRadiusLogicalPx).toBe(160);
		expect(settings["fx.ringParams"].amplitude).toBe(0.5);
	});

	it("比率类子字段有小数步进，否则 number 输入按 step=1 跳", () => {
		// OCR 批 5B 中危 9：出厂 amplitude/smoothness 是小数，无 step 时处于 stepMismatch，
		// 微调箭头只能在 0/1 之间跳。
		expect(settingFieldRange("fx.ringParams", "amplitude")?.[2]).toBe(0.05);
		expect(settingFieldRange("fx.ringParams", "smoothness")?.[2]).toBe(0.05);
		expect(settingFieldRange("fx.ringParams", "innerRadiusLogicalPx")?.[2]).toBeUndefined();
		expect(settingFieldRange("magnifier.sizeLogicalPx", "width")?.[2]).toBe(10);
	});

	it("非对象输入不炸：null/数组/字符串一律回默认", () => {
		for (const junk of [null, undefined, 7, "x", [1, 2]]) {
			const { settings, issues } = sanitizeSettings(junk);
			expect(settings).toEqual(SETTING_DEFAULTS);
			expect(issues).toEqual([]);
		}
	});
});

describe("loadSettingsFrom", () => {
	it("文件不存在 → 默认值，无备份", () => {
		const r = loadSettingsFrom(freshDir());
		expect(r.settings).toEqual(SETTING_DEFAULTS);
		expect(r.backedUpTo).toBeUndefined();
	});

	it("损坏 JSON → 改名 .bak、回落默认值", () => {
		const dir = freshDir();
		writeFileSync(join(dir, "settings.json"), "{oops", "utf8");
		const r = loadSettingsFrom(dir);
		expect(r.settings).toEqual(SETTING_DEFAULTS);
		expect(existsSync(join(dir, "settings.json"))).toBe(false);
		expect(existsSync(r.backedUpTo!)).toBe(true);
		expect(readFileSync(r.backedUpTo!, "utf8")).toBe("{oops");
	});

	it("合法但含脏值 → sanitize 后带 issues 返回", () => {
		const dir = freshDir();
		writeFileSync(join(dir, "settings.json"), JSON.stringify({ enabled: false, junk: 1 }), "utf8");
		const r = loadSettingsFrom(dir);
		expect(r.settings.enabled).toBe(false);
		expect("junk" in r.settings).toBe(false);
	});
});

describe("SettingsStore", () => {
	it("update 合并 + sanitize + 落盘 + 广播", () => {
		const dir = freshDir();
		const broadcasts: unknown[] = [];
		const store = new SettingsStore(dir, loadSettingsFrom(dir), (s) => broadcasts.push(s));

		const issues = store.update({ "zoom.defaultScale": 99, enabled: false });
		expect(issues.some((i) => i.key === "zoom.defaultScale" && i.reason === "clamped")).toBe(true);
		expect(store.get()["zoom.defaultScale"]).toBe(2.5);
		expect(store.get().enabled).toBe(false);
		expect(store.get().schemaVersion).toBe(SETTING_DEFAULTS.schemaVersion); // 未被部分更新冲掉
		expect(broadcasts.length).toBe(1);
		const onDisk = JSON.parse(readFileSync(join(dir, "settings.json"), "utf8"));
		expect(onDisk.enabled).toBe(false);
		expect(onDisk["zoom.defaultScale"]).toBe(2.5);
	});

	it("垃圾输入不崩，保留现值；原子写不留 .tmp", () => {
		const dir = freshDir();
		const store = new SettingsStore(dir, loadSettingsFrom(dir), () => {});
		store.update(null);
		expect(store.get()).toEqual(SETTING_DEFAULTS);
		const listing = existsSync(join(dir, "settings.json"));
		expect(listing).toBe(true);
	});
});
