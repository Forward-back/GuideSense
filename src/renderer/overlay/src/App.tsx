/**
 * overlay 视层：只画主进程快照里的批注（§3.1 权威在 main，这里不持有模型）。
 * 笔迹的"活草稿"在本地 canvas 画，pointerup 才 commit——避免每帧往返 IPC。
 * FR-15 标注态：进入由 main 决定（工具条选工具/Ctrl+Alt+A），本窗只在 Esc 时请求退出；
 * 文本输入的 IME 接缝也在标注态内——提交后留在标注态，不再自行释放交互。
 */

import { useCallback, useEffect, useRef, useState } from "react";
import { drawLayer, hitTest, HIT_TOLERANCE_PX, type DraftStroke } from "./draw.js";
import type { GdAnnotation, GdPoint } from "./draw-types.js";

let seq = 0;
function localId(): string {
	seq += 1;
	return `r${Date.now().toString(36)}-${seq.toString(36)}`;
}

interface TextInputState {
	x: number;
	y: number;
	value: string;
}

export function App() {
	const canvasRef = useRef<HTMLCanvasElement | null>(null);
	const annotationsRef = useRef<GdAnnotation[]>([]);
	const draftRef = useRef<DraftStroke | null>(null);
	const pressedRef = useRef(false);
	const redrawRef = useRef<() => void>(() => {});
	// 画笔样式来自 main 的 tool 状态；ref 让 pointer 回调不依赖闭包重订阅
	const toolStyleRef = useRef({ color: "#FF3B30", lineWidth: 4 });
	const [tool, setTool] = useState<"pen" | "highlighter" | "eraser" | "text">("pen");
	const [enabled, setEnabled] = useState(true);
	const [textInput, setTextInput] = useState<TextInputState | null>(null);
	const toolRef = useRef(tool);
	toolRef.current = tool;

	const redraw = useCallback(() => {
		const canvas = canvasRef.current;
		if (!canvas) return;
		const ctx = canvas.getContext("2d");
		if (!ctx) return;
		const dpr = window.devicePixelRatio || 1;
		ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
		drawLayer(ctx, annotationsRef.current, draftRef.current);
	}, []);
	redrawRef.current = redraw;

	// rAF 合帧：pointermove 高频重绘不逐条执行（§13.3）
	let rafPending = false;
	const scheduleRedraw = useCallback(() => {
		if (rafPending) return;
		rafPending = true;
		requestAnimationFrame(() => {
			rafPending = false;
			redrawRef.current();
		});
	}, []);

	useEffect(() => {
		const fit = (): void => {
			const canvas = canvasRef.current;
			if (!canvas) return;
			const dpr = window.devicePixelRatio || 1;
			canvas.width = Math.max(1, Math.round(window.innerWidth * dpr));
			canvas.height = Math.max(1, Math.round(window.innerHeight * dpr));
			redrawRef.current();
		};
		fit();
		window.addEventListener("resize", fit);
		return () => window.removeEventListener("resize", fit);
	}, []);

	useEffect(() => {
		const apply = (s: Awaited<ReturnType<typeof window.guideSense.getState>>): void => {
			annotationsRef.current = s.annotations;
			toolStyleRef.current = { color: s.tool.color, lineWidth: s.tool.lineWidth };
			setTool(s.tool.kind);
			setEnabled(s.enabled);
			redrawRef.current();
		};
		void window.guideSense.getState().then(apply);
		return window.guideSense.onStateChanged(apply);
	}, []);

	const pointFromEvent = (e: React.PointerEvent): GdPoint => ({ x: e.clientX, y: e.clientY });

	const onPointerDown = useCallback(
		(e: React.PointerEvent<HTMLDivElement>) => {
			const p = pointFromEvent(e);
			const kind = toolRef.current;
			if (kind === "eraser") {
				const hit = hitTest(annotationsRef.current, p, HIT_TOLERANCE_PX);
				if (hit) void window.guideSense.removeAnnotation(hit);
				return;
			}
			if (kind === "text") {
				setTextInput({ x: p.x, y: p.y, value: "" });
				return;
			}
			// pen / highlighter：本地草稿，pointerup 才提交
			pressedRef.current = true;
			(e.target as Element).setPointerCapture?.(e.pointerId);
			const color = kind === "highlighter" ? "#FFCC00" : toolStyleRef.current.color;
			draftRef.current = {
				id: localId(),
				tool: kind,
				color,
				lineWidth: kind === "highlighter" ? 18 : toolStyleRef.current.lineWidth,
				points: [p],
			};
			scheduleRedraw();
		},
		[scheduleRedraw],
	);

	const onPointerMove = useCallback(
		(e: React.PointerEvent<HTMLDivElement>) => {
			const p = pointFromEvent(e);
			const draft = draftRef.current;
			if (!pressedRef.current || !draft) return;
			const last = draft.points[draft.points.length - 1];
			if (!last || Math.hypot(p.x - last.x, p.y - last.y) < 1.5) return;
			draft.points.push(p);
			scheduleRedraw();
		},
		[scheduleRedraw],
	);

	const finishStroke = useCallback(() => {
		pressedRef.current = false;
		const draft = draftRef.current;
		draftRef.current = null;
		if (!draft || draft.points.length === 0) return;
		void window.guideSense.commitAnnotation({
			id: draft.id,
			tool: draft.tool,
			points: draft.points,
			color: draft.color,
			lineWidth: draft.tool === "highlighter" ? 18 : draft.lineWidth,
			createdAt: Date.now(),
		});
	}, []);

	const commitText = useCallback((value: string, x: number, y: number) => {
		const text = value.trim();
		if (text) {
			void window.guideSense.commitAnnotation({
				id: localId(),
				tool: "text",
				points: [{ x, y }],
				color: toolStyleRef.current.color,
				lineWidth: 1,
				text,
				fontSize: 28,
				createdAt: Date.now(),
			});
		}
		setTextInput(null); // 提交后留在标注态：main 是标注态权威，本窗不再释放交互
	}, []);

	const inputRef = useRef<HTMLInputElement | null>(null);
	useEffect(() => {
		if (textInput) inputRef.current?.focus();
	}, [textInput]);

	// FR-15：Esc 退出标注态（main 权威，setOverlayInteractive 通道语义已升级为标注态请求）。
	// 输入框内的 Esc 由 input.onKeyDown 处理——只取消当前输入、留在标注态（PRD:267）。
	useEffect(() => {
		const onKey = (e: KeyboardEvent): void => {
			if (e.key !== "Escape") return;
			if (e.target instanceof HTMLElement && e.target.tagName === "INPUT") return;
			void window.guideSense.setOverlayInteractive(false);
		};
		window.addEventListener("keydown", onKey);
		return () => window.removeEventListener("keydown", onKey);
	}, []);

	return (
		<div
			className={`stage tool-${tool}`}
			style={{ display: enabled ? "block" : "none" }}
			onPointerDown={onPointerDown}
			onPointerMove={onPointerMove}
			onPointerUp={finishStroke}
			onPointerCancel={finishStroke}
		>
			<canvas ref={canvasRef} />
			{textInput && (
				<input
					ref={inputRef}
					className="textInput"
					style={{ left: textInput.x, top: textInput.y, fontSize: 28, color: toolStyleRef.current.color }}
					value={textInput.value}
					onChange={(e) => setTextInput({ ...textInput, value: e.target.value })}
					onKeyDown={(e) => {
						if (e.key === "Enter") commitText(textInput.value, textInput.x, textInput.y);
						if (e.key === "Escape") setTextInput(null);
					}}
					onBlur={() => commitText(textInput.value, textInput.x, textInput.y)}
				/>
			)}
		</div>
	);
}
