/**
 * 构建期注入生产 CSP（vite 插件，transformIndexHtml）。
 * 原先三个 index.html 里的「CSP 待收紧」缺口注释即由此收敛：
 * - dev 不注入：@vitejs/plugin-react 的刷新 preamble 是内联脚本、HMR 需要 ws:，
 *   静态 meta 无法区分模式，写死会打死开发流；
 * - build 注入：产物里全部脚本/样式都是外部 assets（无动态 import，vite 不会内联
 *   modulepreload polyfill），页内 React 样式走 CSSOM 属性赋值、不产生 style 属性，
 *   所以 script-src/style-src 可以收紧到 'self'。
 * file:// 加载时 'self' 即文件源，与 Electron 安全指南给出的 default-src 'self' 同级。
 */

interface CspTag {
	tag: "meta";
	attrs: { "http-equiv": string; content: string };
	injectTo: "head-prepend";
}

interface CspPlugin {
	name: string;
	apply: "build";
	transformIndexHtml: () => CspTag[];
}

const POLICY = [
	"default-src 'none'",
	"script-src 'self'",
	"style-src 'self'",
	"img-src 'self' data:",
	"font-src 'self'",
	"connect-src 'self'",
	"base-uri 'none'",
	"form-action 'none'",
	"object-src 'none'",
].join("; ");

export function cspMeta(): CspPlugin {
	return {
		name: "gs-csp",
		apply: "build",
		transformIndexHtml: () => [
			{
				tag: "meta",
				attrs: { "http-equiv": "Content-Security-Policy", content: POLICY },
				injectTo: "head-prepend",
			},
		],
	};
}
