import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";
import { fileURLToPath } from "node:url";
import { cspMeta } from "../csp-plugin";

// base:"./"：生产走 file:// 加载 dist（windows.ts loadFile），绝对路径会白屏
export default defineConfig({
	plugins: [react(), cspMeta()],
	base: "./",
	server: { port: 5173, strictPort: true },
	// 同 toolbar：shared 走源码，避免 CJS 预打包丢具名导出（见 toolbar/vite.config.ts 注释）。
	resolve: {
		alias: {
			"@guidesense/shared": fileURLToPath(new URL("../../shared/src/index.ts", import.meta.url)),
		},
	},
	build: { outDir: "dist", emptyOutDir: true },
});
