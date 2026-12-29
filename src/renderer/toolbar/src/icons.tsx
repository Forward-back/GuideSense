/**
 * 工具条图标：16px 栅格、stroke="currentColor" 的 monochrome SVG，替换原先的 emoji 字符。
 * 依据 Raycast 设计系统「饱和色只出现在插图里、chrome 层保持单色」的图标人格
 * （见 docs/DESIGN-UI.md「图标」）：统一 1.5 线宽 + round cap/join + 无填充。
 * 文字工具（text）保留 <strong>T</strong> 字母形——它不是 emoji，且是既有的 DOM 文本节点。
 */

import type { JSX } from "react";

export type GlyphName =
	| "pen"
	| "highlighter"
	| "eraser"
	| "undo"
	| "redo"
	| "clear"
	| "magnifier"
	| "mirror"
	| "hide"
	| "alert";

const SHAPES: Record<GlyphName, JSX.Element> = {
	pen: (
		<>
			<path d="M3 13.4 4.2 9.7 10.9 3l2.6 2.6-6.7 6.7L3 13.4Z" />
			<path d="M9.4 4.5 12 7.1" />
		</>
	),
	highlighter: (
		<>
			<path d="M6.6 3.4h2.8l1.6 2.4-2.2 3.4H7.2L5 5.8l1.6-2.4Z" />
			<path d="M3.2 12.9h9.6" />
		</>
	),
	eraser: (
		<>
			<path d="M4.3 11.9 8.2 3.9l3.9 2.1-3.4 5.9H4.3Z" />
			<path d="M2.9 13.5h10.2" />
		</>
	),
	undo: (
		<>
			<path d="M6.1 3.4 2.6 6.9l3.5 3.5" />
			<path d="M2.6 6.9h7.7a3.2 3.2 0 0 1 0 6.4H6.1" />
		</>
	),
	redo: (
		<>
			<path d="M9.9 3.4l3.5 3.5-3.5 3.5" />
			<path d="M13.4 6.9H5.7a3.2 3.2 0 0 0 0 6.4h4.2" />
		</>
	),
	clear: (
		<>
			<path d="M3.2 4.6h9.6" />
			<path d="M6.4 2.7h3.2" />
			<path d="M4.4 4.6v7.5a1.4 1.4 0 0 0 1.4 1.4h4.4a1.4 1.4 0 0 0 1.4-1.4V4.6" />
			<path d="M6.6 7.2v3.6" />
			<path d="M9.4 7.2v3.6" />
		</>
	),
	magnifier: (
		<>
			<circle cx="7" cy="7" r="4.2" />
			<path d="m10.1 10.1 3.3 3.3" />
		</>
	),
	mirror: (
		<>
			<rect x="6.4" y="6.4" width="7.2" height="7.2" rx="1.3" />
			<path d="M9.6 3.2H4.5a1.3 1.3 0 0 0-1.3 1.3v5.1" />
		</>
	),
	hide: (
		<>
			<path d="M8 2.8v7.1" />
			<path d="m4.8 6.9 3.2 3.2 3.2-3.2" />
			<path d="M2.9 13.4h10.2" />
		</>
	),
	alert: (
		<>
			<path d="M8 2.9 14.1 13H1.9L8 2.9Z" />
			<path d="M8 6.9v3" />
			<path d="M8 11.8v.01" />
		</>
	),
};

/** 单色线性图标。尺寸由 .gs-icon 决定（默认 16px），颜色继承自按钮文字色。 */
export function Glyph({ name }: { name: GlyphName }): JSX.Element {
	return (
		<svg
			className="gs-icon"
			viewBox="0 0 16 16"
			width="16"
			height="16"
			fill="none"
			stroke="currentColor"
			strokeWidth="1.5"
			strokeLinecap="round"
			strokeLinejoin="round"
			aria-hidden="true"
			focusable="false"
		>
			{SHAPES[name]}
		</svg>
	);
}
