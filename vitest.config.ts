import { existsSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { defineConfig } from "vitest/config";

const root = dirname(fileURLToPath(import.meta.url));

/**
 * 单元测试分层（ADR-0003 决策 9）：只跑纯逻辑，不拉起 Electron。
 * 修复：原文件 defineConfig( 未闭合（`;` 直接收尾），pnpm test 必挂；
 * 同时补 tests/integration 分层（默认被环境开关 skip，见 sidecar.test.ts）。
 *
 * NodeNext 源码用 `.js` 后缀相对导入，vite 原生不解析到 `.ts`——加一个 pre-resolve 插件兜底。
 */
export default defineConfig({
	resolve: {
		alias: {
			// 测试直接吃 shared 源码，避免依赖 out/ 是否已构建
			"@guidesense/shared": resolve(root, "src/shared/src/index.ts"),
		},
	},
	plugins: [
		{
			name: "nodenext-js-to-ts",
			enforce: "pre" as const,
			resolveId(source: string, importer: string | undefined) {
				if (!importer || !source.startsWith(".") || !source.endsWith(".js")) return null;
				const cand = resolve(dirname(importer), source.slice(0, -3) + ".ts");
				return existsSync(cand) ? cand : null;
			},
		},
	],
	test: {
		include: ["src/main/test/**/*.test.ts", "tests/unit/**/*.test.ts", "tests/integration/**/*.test.ts"],
		environment: "node",
		passWithNoTests: false,
	},
});
