/**
 * 工具条：工具/颜色/撤销重做/清层/放大镜/镜像缩放 + 侧车状态点与降级提示。
 * 全部动作走 preload IPC 改主进程权威状态，本组件不持有业务数据。
 * 视觉层为 Apple 材质语言（apple.css 的 .gs-bar / .gs-group），控件顺序与既有一致：
 * 图标是 16px 单色 SVG（icons.tsx），每个按钮同时带 title 与 aria-label，后者是给
 * 测试/自动化留的稳定选择钩子。色板的 aria-label 用中文色名（palette.ts）——
 * 原先直接是十六进制串，读屏念不出来，属无障碍缺陷。
 */

import { useEffect, useRef, useState } from "react";
import type { CSSProperties } from "react";
import { DRAW_STYLE, type Locale } from "@guidesense/shared";
import { paletteLabel } from "./palette.js";
import { tr } from "./i18n.js";
import { Glyph } from "./icons.js";

type Snapshot = Awaited<ReturnType<typeof window.guideSense.getState>>;

export function App() {
	const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
	const annotationModeRef = useRef(false);
	annotationModeRef.current = snapshot?.annotationMode ?? false;

	useEffect(() => {
		const apply = (s: Snapshot): void => setSnapshot(s);
		void window.guideSense.getState().then(apply);
		const offState = window.guideSense.onStateChanged(apply);
		const offSidecar = window.guideSense.onSidecarStatus(() => {
			// sidecar.status.changed 独立推送；借一次全量刷新保持一致（骨架够用）
			void window.guideSense.getState().then(apply);
		});
		return () => {
			offState();
			offSidecar();
		};
	}, []);

	// 标注态里工具条可能握有键盘焦点（用户刚点过按钮），Esc 在这里也要能退出（FR-15）
	useEffect(() => {
		const onKey = (e: KeyboardEvent): void => {
			if (e.key === "Escape" && annotationModeRef.current) void window.guideSense.setOverlayInteractive(false);
		};
		window.addEventListener("keydown", onKey);
		return () => window.removeEventListener("keydown", onKey);
	}, []);

	if (!snapshot) return <div className="gs-bar bar">…</div>;
	const locale: Locale = snapshot.settings["system.language"] ?? "zh-CN";
	const { tool, sidecar } = snapshot;
	const dotClass = sidecar.status === "online" ? "online" : sidecar.status === "rejected" ? "rejected" : "offline";
	// starting/restarting/stopped/offline 一律显示“离线”文案（i18n 无更细键，见报告）
	const statusLabel =
		sidecar.status === "online"
			? tr(locale, "status.sidecar.online")
			: sidecar.status === "rejected"
				? tr(locale, "status.sidecar.rejected")
				: tr(locale, "status.sidecar.offline");
	// 材质条里徽标不再叠 soft 底色（chip-in-chip 违反 §12「不叠加半透明面」），
	// tone 类名保留为钩子，实际状态由状态点颜色 + 文案表达；未上线态保持中性，不用彩色吓人
	const badgeTone = dotClass === "online" ? "gs-badge-success" : dotClass === "rejected" ? "gs-badge-danger" : "gs-badge-neutral";
	const mirrorCapable = sidecar.capabilities?.mirrorZoom ?? false;
	const magnifierCapable = sidecar.capabilities?.magnifier ?? true;

	return (
		<div
			className={`gs-bar bar${snapshot.annotationMode ? " annotation-on" : ""}`}
			role="toolbar"
			aria-label={tr(locale, "app.name")}
		>
			<div className="grip" title={tr(locale, "toolbar.drag")} />
			<div className="gs-group seg-tools">
				<button
					className={`gs-seg-item${tool.kind === "pen" ? " active" : ""}`}
					title={tr(locale, "toolbar.togglePen")}
					aria-label={tr(locale, "toolbar.togglePen")}
					onClick={() => void window.guideSense.setTool({ kind: "pen" })}
				>
					<Glyph name="pen" />
				</button>
				<button
					className={`gs-seg-item${tool.kind === "highlighter" ? " active" : ""}`}
					title={tr(locale, "toolbar.toggleHighlighter")}
					aria-label={tr(locale, "toolbar.toggleHighlighter")}
					onClick={() => void window.guideSense.setTool({ kind: "highlighter" })}
				>
					<Glyph name="highlighter" />
				</button>
				<button
					className={`gs-seg-item${tool.kind === "eraser" ? " active" : ""}`}
					title={tr(locale, "toolbar.toggleEraser")}
					aria-label={tr(locale, "toolbar.toggleEraser")}
					onClick={() => void window.guideSense.setTool({ kind: "eraser" })}
				>
					<Glyph name="eraser" />
				</button>
				<button
					className={`gs-seg-item seg-text${tool.kind === "text" ? " active" : ""}`}
					title={tr(locale, "toolbar.toggleText")}
					aria-label={tr(locale, "toolbar.toggleText")}
					onClick={() => void window.guideSense.setTool({ kind: "text" })}
				>
					<strong>T</strong>
				</button>
			</div>
			<div className="gs-bar-divider" aria-hidden="true" />
			<div className="gs-group seg-palette">
				{DRAW_STYLE.palette.map((c) => (
					<button
						key={c}
						title={paletteLabel(c, locale)}
						aria-label={paletteLabel(c, locale)}
						className={tool.color.toLowerCase() === c.toLowerCase() ? "swatch active" : "swatch"}
						style={{ "--gs-swatch-color": c } as CSSProperties}
						onClick={() => void window.guideSense.setTool({ color: c })}
					/>
				))}
			</div>
			<div className="gs-bar-divider" aria-hidden="true" />
			<div className="gs-group seg-edit">
				<button
					className="gs-seg-item"
					title={tr(locale, "toolbar.undo")}
					aria-label={tr(locale, "toolbar.undo")}
					disabled={!snapshot.canUndo}
					onClick={() => void window.guideSense.undo()}
				>
					<Glyph name="undo" />
				</button>
				<button
					className="gs-seg-item"
					title={tr(locale, "toolbar.redo")}
					aria-label={tr(locale, "toolbar.redo")}
					disabled={!snapshot.canRedo}
					onClick={() => void window.guideSense.redo()}
				>
					<Glyph name="redo" />
				</button>
				<button
					className="gs-seg-item"
					title={tr(locale, "toolbar.clearLayer")}
					aria-label={tr(locale, "toolbar.clearLayer")}
					disabled={snapshot.annotations.length === 0}
					onClick={() => void window.guideSense.clearLayer()}
				>
					<Glyph name="clear" />
				</button>
			</div>
			<div className="gs-bar-divider" aria-hidden="true" />
			<div className="gs-group seg-view">
				<button
					className={`gs-seg-item${snapshot.settings["magnifier.enabled"] ? " active" : ""}`}
					title={tr(locale, "toolbar.toggleMagnifier")}
					aria-label={tr(locale, "toolbar.toggleMagnifier")}
					disabled={!magnifierCapable}
					onClick={() => void window.guideSense.toggleMagnifier()}
				>
					<Glyph name="magnifier" />
				</button>
				<button
					className={`gs-seg-item${snapshot.settings["zoom.mirrorEnabled"] ? " active" : ""}`}
					title={tr(locale, "toolbar.toggleMirrorZoom")}
					aria-label={tr(locale, "toolbar.toggleMirrorZoom")}
					disabled={!mirrorCapable}
					onClick={() => void window.guideSense.toggleMirrorZoom()}
				>
					<Glyph name="mirror" />
				</button>
				{/* 隐藏按钮归入视图组：原来孤零零挂在段外，视觉上像浮在条子边缘（§16 grouping） */}
				<button
					className="gs-ghost btn-hide"
					title={tr(locale, "toolbar.hide")}
					aria-label={tr(locale, "toolbar.hide")}
					onClick={() => void window.guideSense.setToolbarVisible(false)}
				>
					<Glyph name="hide" />
				</button>
			</div>
			<div className="gs-bar-divider" aria-hidden="true" />
			<div className={`status gs-badge ${badgeTone}`}>
				<span className={`dot ${dotClass}`} />
				<span className="status-text">{statusLabel}</span>
				{sidecar.degraded.length > 0 && (
					<span className="reasons" title={sidecar.degraded.map((d) => `${d.feature}: ${d.detail}`).join("; ")}>
						<Glyph name="alert" />
						{sidecar.degraded[0]?.feature ?? "?"}
					</span>
				)}
			</div>
		</div>
	);
}
