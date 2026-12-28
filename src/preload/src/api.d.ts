/**
 * 渲染进程可用的全局类型：window.guideSense。
 * （渲染包未引用 preload 包，各自有最小化的本地声明，见各 renderer/src/guide.d.ts。）
 */

import type { GuideSenseApi } from "./index.js";

declare global {
	interface Window {
		readonly guideSense: GuideSenseApi;
	}
}

export {};
