import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";
import { cspMeta } from "../csp-plugin";

// base:"./"：生产走 file:// 加载 dist（windows.ts loadFile），绝对路径会白屏
export default defineConfig({
	plugins: [react(), cspMeta()],
	base: "./",
	server: { port: 5173, strictPort: true },
	build: { outDir: "dist", emptyOutDir: true },
});
