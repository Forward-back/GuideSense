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
import { degradeLabel, sidecarStatusLabel, stageSourceLabel, tr } from "./i18n.js";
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
	const statusLabel = sidecarStatusLabel(locale, sidecar.status);
	// 材质条里徽标不叠 soft 底色（chip-in-chip 违反 §12「不叠加半透明面」），但 tone 的**文字色**
	// 要保住：apple.css 早期把 .gs-bar .status 的 color 写死成中性灰，把三档色一起抹掉了，
	// 于是「在线/降级/离线」只剩文案差别（批 1 修复，见 apple.css 的 .gs-bar .status.gs-badge-*）
	const badgeTone = dotClass === "online" ? "gs-badge-success" : dotClass === "rejected" ? "gs-badge-danger" : "gs-badge-neutral";
	const mirrorCapable = sidecar.capabilities?.mirrorZoom ?? false;
	// 能力位未知（sidecar 未上线 / 旧版快照）时按不可用处理：与 mirrorZoom 对称。
	// 原来这里 `?? true`，离线也能点放大镜，点了只出降级——设置页与工具条状态随之漂移
	const magnifierCapable = sidecar.capabilities?.magnifier ?? false;
	// 降级条完整文案（title + aria）：feature 走中文标签，detail 是 sidecar 的诊断文本，
	// 没有 detail 时不再退回裸 reason 码（`CAPABILITY_UNAVAILABLE` 对用户无意义，批 1 OCR）。
	// 分隔符按 locale 走：全角标点会出现在英文界面。
	const colon = locale === "zh-CN" ? "：" : ": ";
	const sep = locale === "zh-CN" ? "；" : "; ";
	const degradeText = sidecar.degraded
		.map((d) => {
			const label = degradeLabel(locale, d.feature);
			return d.detail ? `${label}${colon}${d.detail}` : label;
		})
		.join(sep);
	// 批 6E：舞台源标签（ADR-0009 补充 1/3/6）。三点口径：
	// 1) 能力位判 `=== true` 才渲染，老 sidecar 缺键时这里整段不存在，界面与旧版一字不差；
	// 2) 只显示 hwnd 尾 4 位，不显示窗口标题（标题属屏幕内容，工具条按零新数据面处理）；
	// 3) 失效原因靠快照里的 windowInvalidated 驱动，下一次状态推送自然消失——不弹窗、不加按钮、
	//    不做下拉（补充 1 明确工具条不嵌选择器）。裁决在 shared 的纯函数里，可单测。
	const source = stageSourceLabel(locale, {
		capable: sidecar.capabilities?.windowTarget === true,
		windowTarget: sidecar.windowTarget ?? null,
		invalidReason: sidecar.windowInvalidated?.reason ?? null
	});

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
			{/* title 兜住让位的文字：宽度只够一段（styles.css 的撤除阶梯），源标签被芯片顶掉时
			    它的全口径仍挂在容器 title 上，鼠标悬停可读——不靠猜，也不为了腾位置把信息丢掉。 */}
			<div className={`status gs-badge ${badgeTone}`} title={source ? `${statusLabel}${sep}${source.title}` : statusLabel}>
				<span className={`dot ${dotClass}`} />
				<span className="status-text">{statusLabel}</span>
				{source && (
					/* 不带 .status-text 类：那一类归连接文案，让位规则由 styles.css 按优先级单独定。
					   title/aria 给全口径（原因 + 已回退 + 改动入口），可见文案只留最短一段。 */
					<span className={`source${source.invalid ? " invalid" : ""}`} title={source.title} aria-label={source.title}>
						{source.text}
					</span>
				)}
				{sidecar.degraded.length > 0 && (
					<span className="reasons" title={degradeText} aria-label={degradeText}>
						<Glyph name="alert" />
						{degradeLabel(locale, sidecar.degraded[0]?.feature ?? "?")}
						{/* 多条降级只显第一条 + 计数：状态区是整条唯一的弹性项（§13.2），
						    全展开会把控件挤出胶囊；完整清单在 title 里 */}
						{sidecar.degraded.length > 1 && (
							<span className="more" aria-hidden="true">
								+{sidecar.degraded.length - 1}
							</span>
						)}
					</span>
				)}
			</div>
		</div>
	);
}
