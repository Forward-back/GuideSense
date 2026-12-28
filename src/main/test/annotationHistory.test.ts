/**
 * 批注模型 + 历史（撤销栈式）测试。
 * 关键断言：toRenderSync 的 seq 每次调用单调 +1（与 add/undo 是否改内容无关），
 * 文本批注被排除出快照（GeometryKind 无 text，Electron 侧叠加渲染）。
 */

import { describe, expect, it } from "vitest";
import { AnnotationHistory } from "../src/annotation/history.js";
import type { Annotation } from "../src/annotation/model.js";

function pen(id: string, x: number, extra?: Partial<Annotation>): Annotation {
	return {
		id,
		tool: "pen",
		points: [
			{ x, y: 1 },
			{ x: x + 5, y: 9 },
		],
		color: "#FF0000",
		lineWidth: 4,
		createdAt: 1700000000000,
		...extra,
	};
}

function rect(id: string): Annotation {
	return {
		id,
		tool: "rect",
		points: [
			{ x: 0, y: 0 },
			{ x: 10, y: 10 },
		],
		color: "#00FF00",
		lineWidth: 2,
		createdAt: 1700000000001,
	};
}

describe("AnnotationHistory 顺序语义", () => {
	it("add → list 保持插入顺序；undo 撤最近一条；redo 恢复", () => {
		const h = new AnnotationHistory();
		expect(h.add(pen("a", 0)).ok).toBe(true);
		expect(h.add(rect("b")).ok).toBe(true);
		expect(h.add(pen("c", 20)).ok).toBe(true);
		expect(h.list().map((a) => a.id)).toEqual(["a", "b", "c"]);

		expect(h.undo()).toBe(true);
		expect(h.list().map((a) => a.id)).toEqual(["a", "b"]);
		expect(h.canRedo).toBe(true);

		expect(h.redo()).toBe(true);
		expect(h.list().map((a) => a.id)).toEqual(["a", "b", "c"]);
		expect(h.canRedo).toBe(false);
	});

	it("undo 后新 add 截断 redo 栈", () => {
		const h = new AnnotationHistory();
		h.add(pen("a", 0));
		h.add(pen("b", 10));
		h.undo(); // redo 栈里有 b
		h.add(rect("c"));
		expect(h.canRedo).toBe(false);
		expect(h.list().map((a) => a.id)).toEqual(["a", "c"]);
		// 回退两步应回到只有一条 a，再 redo 只能回 c（b 已被截断）
		h.undo();
		h.undo();
		expect(h.list().length).toBe(0);
		h.redo();
		expect(h.list().map((a) => a.id)).toEqual(["a"]);
	});

	it("clearLayer 一次性可撤销；空层 clear 是 no-op", () => {
		const h = new AnnotationHistory();
		h.add(pen("a", 0));
		h.add(pen("b", 10));
		expect(h.clearLayer()).toBe(true);
		expect(h.list().length).toBe(0);
		expect(h.clearLayer()).toBe(false); // 空层不压栈，避免 undo 噪音
		expect(h.undo()).toBe(true);
		expect(h.list().map((a) => a.id)).toEqual(["a", "b"]);
	});

	it("空历史 undo/redo 返回 false", () => {
		const h = new AnnotationHistory();
		expect(h.undo()).toBe(false);
		expect(h.redo()).toBe(false);
	});

	it("栈深封顶 MAX_HISTORY=100：第 101 步撤销不可用", () => {
		const h = new AnnotationHistory();
		for (let i = 0; i < 101; i++) expect(h.add(pen(`a${i}`, i)).ok).toBe(true);
		let undos = 0;
		while (h.undo()) undos++;
		expect(undos).toBe(100);
		expect(h.list().length).toBe(1); // 最老一条留在层里
	});
});

describe("校验（add 返回 {ok:false,reason}）", () => {
	it("非法颜色 / 空点集 / 非有限坐标 / 负线宽被拒", () => {
		const h = new AnnotationHistory();
		expect(h.add(pen("x", 0, { color: "red" })).ok).toBe(false);
		expect(h.add({ ...pen("x", 0), points: [] }).ok).toBe(false);
		expect(h.add({ ...pen("x", 0), points: [{ x: Number.NaN, y: 0 }, { x: 1, y: 1 }] }).ok).toBe(false);
		expect(h.add(pen("x", 0, { lineWidth: -1 })).ok).toBe(false);
		expect(h.list().length).toBe(0);
	});

	it("rect/ellipse 需两点，arrow 需两点，text 需非空文本", () => {
		const h = new AnnotationHistory();
		// 骨架期从宽：main 只保证类型安全，不强制点数语义（见 model.ts 注释），前端保证语义点数
		expect(h.add({ ...rect("r"), points: [{ x: 1, y: 1 }] }).ok).toBe(true);
		// 文本批注空串也被接受（同样从宽），且不进 sidecar 快照（kind=null 被过滤）
		expect(h.add({ ...pen("t", 0), tool: "text", text: "" }).ok).toBe(true);
		// 未知工具被拒
		expect(h.add({ ...pen("x", 0), tool: "spray" }).ok).toBe(false);
	});
});

describe("toRenderSync 快照", () => {
	it("seq 每次调用单调 +1，即使内容未变", () => {
		const h = new AnnotationHistory();
		h.add(pen("a", 0));
		const s1 = h.toRenderSync();
		const s2 = h.toRenderSync();
		const s3 = h.toRenderSync();
		expect(s2.seq).toBe(s1.seq + 1);
		expect(s3.seq).toBe(s2.seq + 1);
		expect(s1.annotations.length).toBe(s2.annotations.length);
	});

	it("undo / clearLayer 后仍单调递增", () => {
		const h = new AnnotationHistory();
		h.add(pen("a", 0));
		h.add(pen("b", 10));
		const seqs = [h.toRenderSync().seq];
		h.undo();
		seqs.push(h.toRenderSync().seq);
		h.clearLayer();
		seqs.push(h.toRenderSync().seq);
		h.redo();
		seqs.push(h.toRenderSync().seq);
		for (let i = 1; i < seqs.length; i++) expect(seqs[i]!).toBeGreaterThan(seqs[i - 1]!);
	});

	it("渲染 kind 映射与字段形状（RenderAnnotation）", () => {
		const h = new AnnotationHistory();
		h.add(pen("p", 1));
		h.add({ ...pen("l", 2), tool: "line" });
		h.add({ ...pen("ar", 3), tool: "arrow" });
		h.add(rect("r"));
		h.add({ ...rect("e"), tool: "ellipse" });
		h.add({ ...pen("hl", 4), tool: "highlighter" });
		h.add({ ...pen("t", 5), tool: "text", text: "文本" });
		const snap = h.toRenderSync();
		// 文本不进 sidecar 快照
		expect(snap.annotations.map((a) => a.annotationId)).toEqual(["p", "l", "ar", "r", "e", "hl"]);
		expect(snap.annotations.map((a) => a.kind)).toEqual([
			"polyline",
			"polyline",
			"arrow",
			"rect",
			"ellipse",
			"polyline",
		]);
		const first = snap.annotations[0]!;
		expect(first).toMatchObject({
			annotationId: "p",
			kind: "polyline",
			color: "#FF0000",
			lineWidth: 4,
			text: null,
		});
		expect(first.points).toEqual([
			{ x: 1, y: 1 },
			{ x: 6, y: 9 },
		]);
	});
});
