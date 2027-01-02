#!/usr/bin/env node
/**
 * check-perf.mjs —— `results/perf/*.json` 的性能产物门禁（批 6D，`docs/03-路线图.md` M2 待办）
 *
 * 为什么需要它：性能结论只能来自 release 档实测（AGENTS.md「性能优先当真」+
 * 2027-01-02 批 5C 的教训——dev 期误跑 debug 档 sidecar，把聚光/放大镜判成 479% 超预算，
 * 而同一帧遮罩 debug 76718µs vs release 1549µs，差约 50×）。此前每个用例各自在 Rust 里
 * 写 `pass` 布尔，没人复核：一个 debug 档产物混进目录、或有人手改 `pass:true`，门禁看不出来。
 * 本脚本做三件机械可判的事，**不**代替真机目视与 CPU 采样：
 *   1. 档位门：默认只认 `host.profile === "release"`，debug 档产物一律不作判据；
 *   2. 自述对账：拿 `thresholds` 里的 `*_min` / `*_max` / `*_must_not_fire` 在 `samples`
 *      上重算，与文件自述的 `pass` 不符即红（拦手写结论，也拦用例改了判据没改数字）；
 *   3. 新鲜度：`ts` 超阈值的产物单独列出，防止拿几周前的数字当本轮结论。
 *
 * 统一 schema（真相源 `native/crates/gs-protocol/tests/codec_throughput.rs:141` 的
 * `write_report` 注释）：`{name, ts, host:{os,arch,family,exe,profile,cpu_count}, samples,
 * thresholds, pass}`。缺字段按产物损坏处理，不猜。
 *
 * 用法：
 *   corepack pnpm check:perf                     # 默认：release 档、目录 results/perf、30 天新鲜度
 *   node scripts/check-perf.mjs --profile any    # 冒烟地板档（debug 产物只报数不判死）
 *   node scripts/check-perf.mjs --allow-debug    # debug 产物降级为告警（跑门禁前的过渡期用）
 *   node scripts/check-perf.mjs --stale-days 7   # 收紧新鲜度
 *   node scripts/check-perf.mjs --json           # 机器可读输出（给以后的 CI/汇总用）
 * 退出码：0 全绿；1 有判死项；2 无产物或目录不可读（缺产物不等于通过）。
 *
 * 取数命令（本脚本不跑 cargo——跑哪条、跑几次由人或 dev.mjs 决定，避免这里再长一套真相源）：
 *   cargo test --manifest-path native/Cargo.toml -p gs-protocol --release --test codec_throughput -- --test-threads=1 --nocapture
 *   cargo test --manifest-path native/Cargo.toml -p gs-sidecar --release --test perf_baseline -- --ignored --test-threads=1 --nocapture
 *   GS_PERF_JSON=1 cargo test --manifest-path native/Cargo.toml -p gs-sidecar --release --test pump_stress -- --test-threads=1
 * `--test-threads=1` 是**必需**而非美观：同一 test binary 里多个计时用例并行跑会互相抢核，
 * 实测 config.update 解码从单线程的 94–151MB/s 掉到并行的 65MB/s（低于 80 地板即假红，
 * 2027-01-02 批 6D）。另注意 codec_throughput 的三个用例是普通 `#[test]`，不要加 `--ignored`。
 *   GS_RUN_INTEGRATION=1 corepack pnpm test        # 活体集成（会写 health-30s.json / rtt.json）
 */

import { readdir, readFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import path from "node:path";
import process from "node:process";

/** 必填顶层字段（缺任一个即视为产物不合 schema）。 */
const REQUIRED_KEYS = ["name", "ts", "host", "samples", "thresholds", "pass"];
/** `host.profile` 的合法取值（Rust 侧只会写这两个）。 */
const PROFILES = new Set(["debug", "release"]);
const DAY_MS = 24 * 60 * 60 * 1000;

function parseArgs(argv) {
	const opts = { dir: "results/perf", profile: "release", allowDebug: false, staleDays: 30, json: false };
	for (let i = 0; i < argv.length; i++) {
		const a = argv[i];
		if (a === "--dir") opts.dir = String(argv[++i] ?? "");
		else if (a === "--profile") opts.profile = String(argv[++i] ?? "release");
		else if (a === "--allow-debug") opts.allowDebug = true;
		else if (a === "--stale-days") opts.staleDays = Number(argv[++i]);
		else if (a === "--json") opts.json = true;
		else if (a === "-h" || a === "--help") opts.help = true;
		else throw new Error(`未知参数：${a}`);
	}
	if (!["release", "debug", "any"].includes(opts.profile)) {
		throw new Error(`--profile 只能是 release|debug|any，收到 ${opts.profile}`);
	}
	if (!Number.isFinite(opts.staleDays) || opts.staleDays < 0) throw new Error("--stale-days 需要非负数");
	return opts;
}

/** 单文件判定结果。`level`：ok / warn / fail；fail 才影响退出码。 */
function judge(report, file, opts, nowMs) {
	const issues = [];
	const warns = [];
	for (const k of REQUIRED_KEYS) {
		if (!(k in report)) return { file, level: "fail", name: report.name ?? "(无名)", profile: "?", issues: [`缺 schema 字段 ${k}`], warns, ts: null };
	}
	if (!PROFILES.has(report.host?.profile)) {
		return { file, level: "fail", name: String(report.name), profile: String(report.host?.profile), issues: ["host.profile 缺失或不是 debug|release"], warns, ts: null };
	}
	const profile = report.host.profile;
	if (opts.profile !== "any" && profile !== opts.profile) {
		// debug 数值一律不得作判据（AGENTS.md 性能条），默认判死；--allow-debug 降到告警，
		// 供「目录里还留着历史冒烟产物」的过渡期使用——告警仍然计数，不会被当成通过。
		const msg = `档位 ${profile} 与要求 ${opts.profile} 不符：debug 档数值不得作判据（差约 50×，见批 5C 教训）`;
		if (profile === "debug" && opts.allowDebug) warns.push(msg);
		else issues.push(msg);
	}
	// 自述对账：thresholds 的键按 `<sample>_min` / `<sample>_max` / `<sample>_must_not_fire` 命名，
	// 找不到同名 sample 就跳过（各用例判据形状不同，这里只做机械可比的那部分）。
	for (const [key, bound] of Object.entries(report.thresholds ?? {})) {
		const recalc = recalcThreshold(key, bound, report.samples ?? {});
		if (recalc !== "skip" && recalc.bad) issues.push(recalc.detail);
	}
	if (report.pass !== true) issues.push(`用例自述 pass=${JSON.stringify(report.pass)}`);
	const ts = Date.parse(report.ts);
	if (!Number.isFinite(ts)) warns.push(`ts 无法解析：${report.ts}`);
	else if (nowMs - ts > opts.staleDays * DAY_MS) {
		warns.push(`已过时 ${Math.floor((nowMs - ts) / DAY_MS)} 天（阈值 ${opts.staleDays}）：需重跑取数`);
	}
	return {
		file,
		name: String(report.name),
		profile,
		ts: report.ts,
		level: issues.length ? "fail" : warns.length ? "warn" : "ok",
		issues,
		warns,
	};
}

/** 数值阈值重算。返回 "skip" | {bad:true, detail} | {bad:false}。 */
function recalcThreshold(key, bound, samples) {
	const num = (v) => (typeof v === "number" && Number.isFinite(v) ? v : null);
	if (key.endsWith("_min")) {
		const base = key.slice(0, -4);
		const got = num(samples[base]);
		if (got === null || num(bound) === null) return "skip";
		return got >= bound ? { bad: false } : { bad: true, detail: `${base}=${got} < 下限 ${bound}` };
	}
	if (key.endsWith("_max")) {
		const base = key.slice(0, -4);
		const got = num(samples[base]);
		if (got === null || num(bound) === null) return "skip";
		return got <= bound ? { bad: false } : { bad: true, detail: `${base}=${got} > 上限 ${bound}` };
	}
	if (key.endsWith("_must_not_fire")) {
		const base = key.slice(0, -"_must_not_fire".length);
		const got = samples[base];
		if (typeof got !== "boolean" || typeof bound !== "boolean") return "skip";
		return got === bound ? { bad: false } : { bad: true, detail: `${base}=${got}，要求 ${bound}` };
	}
	return "skip";
}

function fmtRow(r) {
	const mark = r.level === "fail" ? "✗" : r.level === "warn" ? "!" : "✓";
	const lines = [`${mark} ${r.file}  ${r.name}  [${r.profile}]`];
	for (const i of r.issues) lines.push(`    判死：${i}`);
	for (const w of r.warns) lines.push(`    告警：${w}`);
	return lines.join("\n");
}

async function main() {
	let opts;
	try {
		opts = parseArgs(process.argv.slice(2));
	} catch (e) {
		console.error(String(e.message ?? e));
		return 2;
	}
	if (opts.help) {
		console.error("用法：node scripts/check-perf.mjs [--dir results/perf] [--profile release|debug|any] [--allow-debug] [--stale-days N] [--json]");
		return 0;
	}
	const dir = path.resolve(process.cwd(), opts.dir);
	if (!existsSync(dir)) {
		console.error(`找不到性能产物目录：${opts.dir}（缺产物不等于通过——先跑文件头注释里的取数命令）`);
		return 2;
	}
	const names = (await readdir(dir)).filter((f) => f.endsWith(".json")).sort();
	if (names.length === 0) {
		console.error(`${opts.dir} 里没有 *.json 产物（缺产物不等于通过）`);
		return 2;
	}
	const nowMs = Date.now();
	const rows = [];
	for (const n of names) {
		let raw;
		try {
			raw = await readFile(path.join(dir, n), "utf8");
		} catch (e) {
			rows.push({ file: n, name: "(读失败)", profile: "?", ts: null, level: "fail", issues: [`读取失败：${e.code ?? e.message}`], warns: [] });
			continue;
		}
		let report;
		try {
			report = JSON.parse(raw);
		} catch {
			rows.push({ file: n, name: "(解析失败)", profile: "?", ts: null, level: "fail", issues: ["JSON 解析失败"], warns: [] });
			continue;
		}
		rows.push(judge(report, n, opts, nowMs));
	}
	rows.sort((a, b) => (a.level === b.level ? a.file.localeCompare(b.file) : a.level === "fail" ? -1 : b.level === "fail" ? 1 : a.level === "warn" ? -1 : 1));
	const fails = rows.filter((r) => r.level === "fail").length;
	const warns = rows.filter((r) => r.level === "warn").length;
	if (opts.json) {
		console.log(JSON.stringify({ dir: opts.dir, profile: opts.profile, total: rows.length, fails, warns, rows }, null, 2));
	} else {
		console.log(`性能产物门禁（目录 ${opts.dir}，要求档位 ${opts.profile}，新鲜度 ${opts.staleDays} 天）`);
		for (const r of rows) console.log(fmtRow(r));
		console.log(`\n共 ${rows.length} 份产物：判死 ${fails}，告警 ${warns}，通过 ${rows.length - fails - warns}`);
		if (fails) console.log("重跑取数请见 scripts/check-perf.mjs 文件头注释（一律 --release）。");
	}
	return fails ? 1 : 0;
}

process.exitCode = await main();
