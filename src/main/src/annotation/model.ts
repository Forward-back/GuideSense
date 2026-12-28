/**
 * 批注权威模型（ARCHITECTURE §3.1：模型与 undo/redo 归 Electron main，overlay 只是视层）。
 * 纯 TS，无 DOM/Electron 依赖——vitest node 环境直接跑。
 */

import type { RenderAnnotation } from "../sidecar/types.js";

export type ToolKind = "pen" | "line" | "arrow" | "rect" | "ellipse" | "highlighter" | "text";

export interface Point {
	x: number;
	y: number;
}

export interface Annotation {
	id: string;
	tool: ToolKind;
	/**
	 * pen/highlighter：自由轨迹全部点；
	 * line/arrow：[起点, 终点]；
	 * rect/ellipse：[对角两点]（渲染时归一化）；
	 * text：[插入点]，文本在 text 字段。
	 */
	points: Point[];
	color: string;
	lineWidth: number;
	text?: string;
	fontSize?: number;
	createdAt: number;
}

export const TOOL_KINDS: readonly ToolKind[] = ["pen", "line", "arrow", "rect", "ellipse", "highlighter", "text"];

let idCounter = 0;
export function nextAnnotationId(): string {
	idCounter += 1;
	return `a${Date.now().toString(36)}-${idCounter.toString(36)}`;
}

/** 高亮笔固定半透明（DRAW_STYLE.highlighterAlpha），其余工具全不透明。 */
export const HIGHLIGHTER_ALPHA = 0.35;

export function alphaFor(tool: ToolKind): number {
	return tool === "highlighter" ? HIGHLIGHTER_ALPHA : 1;
}

/**
 * 校验渲染层提交的批注；返回归一化副本或错误信息。
 * 线形工具（line/arrow/rect/ellipse/text）必须至少 2/2/2/1 个点——这里统一最少 1，
 * 由前端保证语义点数，main 只保证类型安全（骨架阶段从宽，见 缺口）。
 */
export function validateAnnotation(raw: unknown): { ok: true; value: Annotation } | { ok: false; error: string } {
	if (typeof raw !== "object" || raw === null) return { ok: false, error: "annotation must be an object" };
	const r = raw as Record<string, unknown>;
	if (typeof r.id !== "string" || !TOOL_KINDS.includes(r.tool as ToolKind)) {
		return { ok: false, error: "bad id/tool" };
	}
	if (!Array.isArray(r.points) || r.points.length < 1) return { ok: false, error: "points required" };
	const points: Point[] = [];
	for (const p of r.points as unknown[]) {
		if (typeof p !== "object" || p === null) return { ok: false, error: "bad point" };
		const { x, y } = p as { x?: unknown; y?: unknown };
		if (typeof x !== "number" || typeof y !== "number" || !Number.isFinite(x) || !Number.isFinite(y)) {
			return { ok: false, error: "point coords must be finite numbers" };
		}
		points.push({ x, y });
	}
	if (points.length > 20000) return { ok: false, error: "too many points" };
	if (typeof r.color !== "string" || !/^#[0-9a-fA-F]{6}$/.test(r.color)) return { ok: false, error: "bad color" };
	if (typeof r.lineWidth !== "number" || !Number.isFinite(r.lineWidth) || r.lineWidth <= 0 || r.lineWidth > 200) {
		return { ok: false, error: "bad lineWidth" };
	}
	const ann: Annotation = {
		id: r.id,
		tool: r.tool as ToolKind,
		points,
		color: r.color,
		lineWidth: r.lineWidth,
		createdAt: typeof r.createdAt === "number" ? r.createdAt : Date.now(),
	};
	if (typeof r.text === "string" && r.text.length <= 4000) ann.text = r.text;
	if (typeof r.fontSize === "number" && r.fontSize > 0 && r.fontSize <= 400) ann.fontSize = r.fontSize;
	return { ok: true, value: ann };
}

/**
 * 模型工具 → native GeometryKind（messages.rs）。
 * 缺口：GeometryKind 无 text/无 alpha——文本批注不进 render.sync 快照
 * （镜像视图里文本由 Electron 叠加渲染，ARCHITECTURE §8.3 渲染所有权），
 * 高亮笔的 0.35 透明度在 sidecar 侧暂无法表达。
 */
const GEOMETRY_KIND: Record<ToolKind, RenderAnnotation["kind"] | null> = {
	pen: "polyline",
	line: "polyline",
	highlighter: "polyline",
	arrow: "arrow",
	rect: "rect",
	ellipse: "ellipse",
	text: null,
};

/** 转成 annotation.render.sync 载荷里的条目（逻辑像素；text 批注返回 null 由调用方剔除）。 */
export function toRenderAnnotation(a: Annotation): RenderAnnotation | null {
	const kind = GEOMETRY_KIND[a.tool];
	if (kind === null) return null;
	return {
		annotationId: a.id,
		kind,
		points: a.points.map((p) => ({ x: p.x, y: p.y })),
		color: a.color,
		lineWidth: a.lineWidth,
		text: null,
	};
}
