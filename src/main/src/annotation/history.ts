/**
 * undo/redo：快照式历史。
 *
 * 选型理由（文档要求）：批注层只有增删改三类操作，整层快照 = 深拷贝 id→annotation 的 Map，
 * M1 单屏批注量 <500 条、单条 <20KB 轨迹，快照内存与拷贝成本可忽略；
 * 命令式（记录逆操作）要维护七种工具的逆操作矩阵，复杂度高收益低。M2 若轨迹变重再换。
 *
 * toRenderSync() 的 seq 单调递增且 undo/redo 也消耗 seq——sidecar 按 seq 丢弃乱序快照，
 * 任何状态变化都必须能被对端识别为新快照。
 */

import { toRenderAnnotation, validateAnnotation, type Annotation } from "./model.js";
import type { RenderAnnotation } from "../sidecar/types.js";

const MAX_HISTORY = 100;

type Layer = Map<string, Annotation>;

function cloneLayer(layer: Layer): Layer {
	const copy: Layer = new Map();
	for (const [id, a] of layer) copy.set(id, { ...a, points: a.points.map((p) => ({ ...p })) });
	return copy;
}

export interface RenderSyncPayload {
	seq: number;
	annotations: RenderAnnotation[];
}

export class AnnotationHistory {
	private layer: Layer = new Map();
	private undoStack: Layer[] = [];
	private redoStack: Layer[] = [];
	private seq = 0;

	constructor(private readonly onChange: () => void = () => {}) {}

	list(): Annotation[] {
		return [...this.layer.values()];
	}

	get canUndo(): boolean {
		return this.undoStack.length > 0;
	}

	get canRedo(): boolean {
		return this.redoStack.length > 0;
	}

	/** 变更前压栈；新操作清空 redo 分支。 */
	private pushUndo(): void {
		this.undoStack.push(cloneLayer(this.layer));
		if (this.undoStack.length > MAX_HISTORY) this.undoStack.shift();
		this.redoStack = [];
	}

	add(raw: unknown): { ok: true; id: string } | { ok: false; error: string } {
		const v = validateAnnotation(raw);
		if (!v.ok) return v;
		this.pushUndo();
		this.layer.set(v.value.id, v.value);
		this.onChange();
		return { ok: true, id: v.value.id };
	}

	remove(id: string): boolean {
		if (!this.layer.has(id)) return false;
		this.pushUndo();
		this.layer.delete(id);
		this.onChange();
		return true;
	}

	clearLayer(): boolean {
		if (this.layer.size === 0) return false; // 空层不算一次操作，undo 栈不动
		this.pushUndo();
		this.layer.clear();
		this.onChange();
		return true;
	}

	undo(): boolean {
		const prev = this.undoStack.pop();
		if (!prev) return false;
		this.redoStack.push(cloneLayer(this.layer));
		this.layer = prev;
		this.onChange();
		return true;
	}

	redo(): boolean {
		const next = this.redoStack.pop();
		if (!next) return false;
		this.undoStack.push(cloneLayer(this.layer));
		this.layer = next;
		this.onChange();
		return true;
	}

	/** 当前层的全量渲染快照（seq 单调）。 */
	toRenderSync(): RenderSyncPayload {
		this.seq += 1;
		// text 批注无 GeometryKind 对应，不进快照（见 model.ts GEOMETRY_KIND 缺口注释）
		const annotations = this.list().flatMap((a) => {
			const r = toRenderAnnotation(a);
			return r ? [r] : [];
		});
		return { seq: this.seq, annotations };
	}

	/** 测试/诊断：当前 seq（不发号）。 */
	peekSeq(): number {
		return this.seq;
	}
}
