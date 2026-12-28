/**
 * 工具条：工具/颜色/撤销重做/清层/放大镜/镜像缩放 + 侧车状态点与降级提示。
 * 全部动作走 preload IPC 改主进程权威状态，本组件不持有业务数据。
 */

import { useEffect, useState } from "react";
import { DRAW_STYLE, type Locale } from "@guidesense/shared";
import { tr } from "./i18n.js";

const ICONS: Record<string, string> = {
	pen: "✍️",
	highlighter: "🖍️",
	eraser: "🧽",
	text: "T",
	undo: "↩",
	redo: "↪",
	clear: "🗑",
	magnifier: "🔍",
	mirror: "🖥",
	hide: "🗕",
};

type Snapshot = Awaited<ReturnType<typeof window.guideSense.getState>>;

export function App() {
	const [snapshot, setSnapshot] = useState<Snapshot | null>(null);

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

	if (!snapshot) return <div className="bar">…</div>;
	const locale: Locale = snapshot.settings["system.language"] ?? "zh-CN";
	const { tool, sidecar } = snapshot;
	const dotClass = sidecar.status === "online" ? "online" : sidecar.status === "rejected" ? "rejected" : "offline";
	// starting/restarting/stopped/offline 一律显示"离线"文案（i18n 无更细键，见报告）
	const statusLabel =
		sidecar.status === "online"
			? tr(locale, "status.sidecar.online")
			: sidecar.status === "rejected"
				? tr(locale, "status.sidecar.rejected")
				: tr(locale, "status.sidecar.offline");
	const mirrorCapable = sidecar.capabilities?.mirrorZoom ?? false;
	const magnifierCapable = sidecar.capabilities?.magnifier ?? true;

	return (
		<div className="bar">
			<div className="grip" title={tr(locale, "toolbar.drag")} />
			<button
				title={tr(locale, "toolbar.togglePen")}
				className={tool.kind === "pen" ? "active" : ""}
				onClick={() => void window.guideSense.setTool({ kind: "pen" })}
			>
				{ICONS.pen}
			</button>
			<button
				title={tr(locale, "toolbar.toggleHighlighter")}
				className={tool.kind === "highlighter" ? "active" : ""}
				onClick={() => void window.guideSense.setTool({ kind: "highlighter" })}
			>
				{ICONS.highlighter}
			</button>
			<button
				title={tr(locale, "toolbar.toggleEraser")}
				className={tool.kind === "eraser" ? "active" : ""}
				onClick={() => void window.guideSense.setTool({ kind: "eraser" })}
			>
				{ICONS.eraser}
			</button>
			<button
				title={tr(locale, "toolbar.toggleText")}
				className={tool.kind === "text" ? "active" : ""}
				onClick={() => void window.guideSense.setTool({ kind: "text" })}
			>
				<strong>{ICONS.text}</strong>
			</button>
			<div className="sep" />
			{DRAW_STYLE.palette.map((c) => (
				<button
					key={c}
					title={c}
					className={tool.color.toLowerCase() === c.toLowerCase() ? "swatch active" : "swatch"}
					style={{ background: c }}
					onClick={() => void window.guideSense.setTool({ color: c })}
				/>
			))}
			<div className="sep" />
			<button title={tr(locale, "toolbar.undo")} disabled={!snapshot.canUndo} onClick={() => void window.guideSense.undo()}>
				{ICONS.undo}
			</button>
			<button title={tr(locale, "toolbar.redo")} disabled={!snapshot.canRedo} onClick={() => void window.guideSense.redo()}>
				{ICONS.redo}
			</button>
			<button
				title={tr(locale, "toolbar.clearLayer")}
				disabled={snapshot.annotations.length === 0}
				onClick={() => void window.guideSense.clearLayer()}
			>
				{ICONS.clear}
			</button>
			<div className="sep" />
			<button
				title={tr(locale, "toolbar.toggleMagnifier")}
				className={snapshot.settings["magnifier.enabled"] ? "active" : ""}
				disabled={!magnifierCapable}
				onClick={() => void window.guideSense.toggleMagnifier()}
			>
				{ICONS.magnifier}
			</button>
			<button
				title={tr(locale, "toolbar.toggleMirrorZoom")}
				className={snapshot.settings["zoom.mirrorEnabled"] ? "active" : ""}
				disabled={!mirrorCapable}
				onClick={() => void window.guideSense.toggleMirrorZoom()}
			>
				{ICONS.mirror}
			</button>
			<div className="sep" />
			<button
				title={tr(locale, "toolbar.hide")}
				onClick={() => void window.guideSense.setToolbarVisible(false)}
			>
				{ICONS.hide}
			</button>
			<div className="status">
				<span className={`dot ${dotClass}`} />
				<span>{statusLabel}</span>
				{sidecar.degraded.length > 0 && (
					<span className="reasons" title={sidecar.degraded.map((d) => `${d.feature}: ${d.detail}`).join("; ")}>
						⚠ {sidecar.degraded[0]?.feature ?? "?"}
					</span>
				)}
			</div>
		</div>
	);
}
