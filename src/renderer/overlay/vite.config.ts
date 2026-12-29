import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";
import { cspMeta } from "../csp-plugin";

// base:"./"：生产走 file:// 加载 dist（windows.ts loadFile），绝对路径会白屏
export default defineConfig({
	plugins: [react(), cspMeta()],
	base: "./",
	server: { port: 5173, strictPort: true },
	// workspace 包产物是 CJS；dev 下必须预打包成 ESM，否则具名 import 直接 SyntaxError（黑屏根因之一）。
	optimizeDeps: { include: ["@guidesense/shared"] },
	build: { outDir: "dist", emptyOutDir: true },
});
