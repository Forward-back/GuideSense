import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";
import { fileURLToPath } from "node:url";
import { cspMeta } from "../csp-plugin";

export default defineConfig({
	plugins: [react(), cspMeta()],
	base: "./",
	server: { port: 5174, strictPort: true },
	// shared 直接吃源码：它的产物是 CJS 且用 __exportStar 转发，esbuild 预打包只认得出 default，
	// 具名 import 全成 undefined（toolbar 曾因此运行期 "sidecarStatusLabel is not a function" 白屏，
	// 2027-01-02 批 5C 实测）。走源码则命名导出是真 ESM，且改 shared 不必再清 .vite 缓存。
	resolve: {
		alias: {
			"@guidesense/shared": fileURLToPath(new URL("../../shared/src/index.ts", import.meta.url)),
		},
	},
	build: { outDir: "dist", emptyOutDir: true },
});
