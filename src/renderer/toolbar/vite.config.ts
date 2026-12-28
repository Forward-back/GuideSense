import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";
import { cspMeta } from "../csp-plugin";

export default defineConfig({
	plugins: [react(), cspMeta()],
	base: "./",
	server: { port: 5174, strictPort: true },
	build: { outDir: "dist", emptyOutDir: true },
});
