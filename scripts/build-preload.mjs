// M2 沙箱恢复：把 preload 及其相对依赖（./channels.js）用 esbuild 打包成单文件，
// 使 sandbox:true 下的 preload 只需 `require("electron")`（唯一的 external）——沙箱化
// renderer 的 preload 只能 require electron/沙箱白名单内置，不能 require 相对路径或
// workspace 包。产物 src/preload/out/preload.js，与 @guidesense/preload 的 main 字段、
// main/index.ts 的 require.resolve("@guidesense/preload") 对齐（window-factory 的 preloadPath）。
//
// 必须在 tsc -b 之后运行：tsc 仍负责 src/preload/out/channels.js + 各 .d.ts（主进程
// src/main/src/ipc.ts 在运行时 require 该子路径，且 api.d.ts 引用 out/index.d.ts），
// esbuild 只负责生成单文件 preload 包，不覆盖 tsc 的 per-file 产物。
import { build } from "esbuild";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const entry = resolve(root, "src", "preload", "src", "index.ts");
const outfile = resolve(root, "src", "preload", "out", "preload.js");

await build({
	entryPoints: [entry],
	outfile,
	bundle: true,
	// 沙箱化 preload 以 CommonJS 加载：产物须为 require/module.exports 形式。
	format: "cjs",
	// renderer 侧脚本：走 browser 条件，任何 node 内置（非 electron 暴露）都会在此报错——
	// 这正是约束核对点（preload 源码不得用 fs/path/child_process/process 等）。
	platform: "browser",
	// Electron 33 = Chromium 130 / Node 20.18，V8 支持 ES2022。
	target: "es2022",
	// electron 是唯一 external：沙箱里由宿主注入的 require("electron")。
	external: ["electron"],
	sourcemap: false,
	legalComments: "none",
	logLevel: "info",
});

// 自检：沙箱化 preload 只能 require 宿主白名单模块。本包只 require('electron')，
// 任何相对 require（require("./channels.js")）都会让 sandbox:true 下加载即 "require is not defined"。
// 若确需沙箱白名单内置（如 events/timers/url），必须显式加入 ALLOWED 并在此处评审——
// 而不是悄悄退回 sandbox:false。
const bundle = readFileSync(outfile, "utf8");
const ALLOWED = new Set(["electron"]);
const specs = [...bundle.matchAll(/\brequire\(\s*(['"])(.*?)\1\s*\)/g)].map((m) => m[2]);
const offending = specs.filter((s) => !ALLOWED.has(s));
if (offending.length) {
	throw new Error(
		`build-preload: 产物 ${outfile} require 了非白名单模块 [${offending.join(", ")}]——` +
			`沙箱化 preload 只能 require('electron')（相对依赖须被 esbuild 内联）。`,
	);
}
