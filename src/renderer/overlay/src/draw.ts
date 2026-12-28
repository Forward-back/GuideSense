/** canvas 绘制与命中测试；坐标为 CSS 像素（dpr 由调用方 ctx.scale 处理）。 */

import type { GdAnnotation, GdPoint } from "./draw-types.js";

export const HIT_TOLERANCE_PX = 12;

function distToSegment(p: GdPoint, a: GdPoint, b: GdPoint): number {
	const dx = b.x - a.x;
	const dy = b.y - a.y;
	const len2 = dx * dx + dy * dy;
	if (len2 === 0) return Math.hypot(p.x - a.x, p.y - a.y);
	const t = Math.min(1, Math.max(0, ((p.x - a.x) * dx + (p.y - a.y) * dy) / len2));
	return Math.hypot(p.x - (a.x + t * dx), p.y - (a.y + t * dy));
}

/** 从最上层（数组尾部）往下找被点中的批注 id；eraser 用。 */
export function hitTest(annotations: GdAnnotation[], p: GdPoint, tol: number): string | null {
	for (let i = annotations.length - 1; i >= 0; i -= 1) {
		const a = annotations[i];
		if (!a) continue;
		const pts = a.points;
		if (pts.length === 0) continue;
		const r = tol + a.lineWidth / 2;
		switch (a.tool) {
			case "pen":
			case "highlighter": {
				for (let j = 1; j < pts.length; j += 1) {
					const p0 = pts[j - 1];
					const p1 = pts[j];
					if (p0 && p1 && distToSegment(p, p0, p1) <= r) return a.id;
				}
				const only = pts[0];
				if (pts.length === 1 && only && Math.hypot(p.x - only.x, p.y - only.y) <= r) return a.id;
				break;
			}
			case "line":
			case "arrow": {
				const s = pts[0];
				const e = pts[pts.length - 1];
				if (s && e && distToSegment(p, s, e) <= r) return a.id;
				break;
			}
			case "rect":
			case "ellipse": {
				const s = pts[0];
				const e = pts[pts.length - 1];
				if (!s || !e) break;
				const x0 = Math.min(s.x, e.x);
				const x1 = Math.max(s.x, e.x);
				const y0 = Math.min(s.y, e.y);
				const y1 = Math.max(s.y, e.y);
				// 边框带内可点（与视觉一致：形状只有描边）
				const inside = p.x >= x0 - r && p.x <= x1 + r && p.y >= y0 - r && p.y <= y1 + r;
				const inner = p.x >= x0 + r && p.x <= x1 - r && p.y >= y0 + r && p.y <= y1 - r;
				if (inside && !(inner && a.tool === "rect")) return a.id;
				break;
			}
			case "text": {
				const t0 = pts[0];
				if (t0 && Math.hypot(p.x - t0.x, p.y - (t0.y + (a.fontSize ?? 28) / 2)) <= (a.fontSize ?? 28) + r) return a.id;
				break;
			}
		}
	}
	return null;
}

export interface DraftStroke {
	id: string;
	tool: string;
	color: string;
	lineWidth: number;
	points: GdPoint[];
}

export function drawLayer(ctx: CanvasRenderingContext2D, annotations: GdAnnotation[], draft: DraftStroke | null): void {
	const { width, height } = ctx.canvas;
	ctx.clearRect(0, 0, width, height);
	for (const a of annotations) drawShape(ctx, a);
	if (draft) {
		drawShape(ctx, {
			id: draft.id,
			tool: draft.tool,
			color: draft.color,
			lineWidth: draft.lineWidth,
			points: draft.points,
			createdAt: 0,
		});
	}
}

function strokeStyle(ctx: CanvasRenderingContext2D, a: GdAnnotation): void {
	ctx.strokeStyle = a.color;
	ctx.fillStyle = a.color;
	ctx.lineWidth = a.lineWidth;
	ctx.lineCap = "round";
	ctx.lineJoin = "round";
	ctx.globalAlpha = a.tool === "highlighter" ? 0.35 : 1;
}

function drawShape(ctx: CanvasRenderingContext2D, a: GdAnnotation): void {
	const pts = a.points;
	if (pts.length === 0) return;
	strokeStyle(ctx, a);
	switch (a.tool) {
		case "pen":
		case "highlighter": {
			ctx.beginPath();
			const p0 = pts[0];
			if (p0) {
				ctx.moveTo(p0.x, p0.y);
				for (let j = 1; j < pts.length; j += 1) {
					const pj = pts[j];
					if (pj) ctx.lineTo(pj.x, pj.y);
				}
				ctx.stroke();
			}
			break;
		}
		case "line":
		case "arrow": {
			const s = pts[0];
			const e = pts[pts.length - 1];
			if (s && e) {
				ctx.beginPath();
				ctx.moveTo(s.x, s.y);
				ctx.lineTo(e.x, e.y);
				ctx.stroke();
				if (a.tool === "arrow") drawArrowHead(ctx, s, e, Math.max(10, a.lineWidth * 3));
			}
			break;
		}
		case "rect": {
			const s = pts[0];
			const e = pts[pts.length - 1];
			if (s && e) ctx.strokeRect(Math.min(s.x, e.x), Math.min(s.y, e.y), Math.abs(e.x - s.x), Math.abs(e.y - s.y));
			break;
		}
		case "ellipse": {
			const s = pts[0];
			const e = pts[pts.length - 1];
			if (s && e) {
				ctx.beginPath();
				ctx.ellipse((s.x + e.x) / 2, (s.y + e.y) / 2, Math.abs(e.x - s.x) / 2, Math.abs(e.y - s.y) / 2, 0, 0, Math.PI * 2);
				ctx.stroke();
			}
			break;
		}
		case "text": {
			const p = pts[0];
			if (p && a.text) {
				ctx.font = `${a.fontSize ?? 28}px "Segoe UI", "Microsoft YaHei", sans-serif`;
				ctx.textBaseline = "top";
				ctx.fillText(a.text, p.x, p.y);
			}
			break;
		}
	}
	ctx.globalAlpha = 1;
}

function drawArrowHead(ctx: CanvasRenderingContext2D, from: GdPoint, to: GdPoint, size: number): void {
	const angle = Math.atan2(to.y - from.y, to.x - from.x);
	ctx.beginPath();
	ctx.moveTo(to.x, to.y);
	ctx.lineTo(to.x - size * Math.cos(angle - Math.PI / 7), to.y - size * Math.sin(angle - Math.PI / 7));
	ctx.lineTo(to.x - size * Math.cos(angle + Math.PI / 7), to.y - size * Math.sin(angle + Math.PI / 7));
	ctx.closePath();
	ctx.fill();
}
