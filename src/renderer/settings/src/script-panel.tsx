/**
 * 「自定义特效脚本」区（批 5C C3）：开关 + 多行 JS 正文 + 装载结果回显。
 *
 * 独立成文件而不是写进 `App.tsx`：这一块自带草稿状态与 sidecar 订阅，而 App.tsx 的职责是
 * 「按 SETTING_DEFAULTS 生成表单」。混在一起会让生成器里长出唯一一处特例逻辑。
 *
 * 三条口径（owner 第九轮问答卡，2027-01-02）：
 * - 正文只经 `fx.script` → `script.set` 专用消息下发，不进 `config.update`；本页**不试跑脚本**——
 *   renderer 的 CSP 下 `new Function` 既跑不通也不该跑，语法与运行期校验全在 QuickJS 装载时做
 *   （`native/crates/gs-sidecar/src/fxjs.rs:275`）。
 * - 停用后不自动恢复，提示只落这里（不做工具条黄点）。
 * - `reason` 可能含脚本源码片段（`native/crates/gs-protocol/src/script.rs:7`）：只渲染给用户看，
 *   绝不写进 console（AGENTS.md 安全基线：日志不落用户内容）。
 */

import { useEffect, useMemo, useState, type JSX } from "react";
import { FX_SCRIPT_SOURCE_MAX_BYTES, translate, utf8ByteLengthCapped, type Locale, type MessageKey } from "@guidesense/shared";

/** 该设置键的字面量（App.tsx 的表单生成分支与本组件共用，避免两处手写串飘移）。 */
export const FX_SCRIPT_KEY = "fx.script";

/** 与 `guide.d.ts` 的 `GdScriptStatus` 同形；从 API 签名取，免得再抄一份字段表。
 *  `guide.d.ts` 是模块（文件尾有 `export {}`），那个类型名进不了全局作用域，只能顺着
 *  方法签名反推。要**两层** `Parameters`：`onScriptStatusChanged` 的第 0 个参数本身就是回调，
 *  少套一层就会把 `(i: GdScriptStatus) => void` 当成状态形状（批 5C C3 首次 tsc 即挂在这）。 */
type ScriptStatusCb = Parameters<Window["guideSense"]["onScriptStatusChanged"]>[0];
type ScriptStatus = Parameters<ScriptStatusCb>[0];

interface ScriptPanelProps {
	/** 已保存的 `fx.script.enabled`。 */
	enabled: boolean;
	/** 已保存的脚本正文（本页的权威值；草稿只在组件内活着）。 */
	savedSource: string;
	locale: Locale;
	/** 走本页既有的「即时落盘」通道提交（`settings.set` → `onSettingsChanged` → `script.set`）。 */
	onCommit(patch: { enabled?: boolean; source?: string }): void;
}

function tr(locale: Locale, key: MessageKey): string {
	try {
		return translate(locale, key);
	} catch {
		return key;
	}
}

/** 空正文（含只有空白）＝「用内置样式」：Rust 侧同口径归一（`fxjsslots.rs:24` 的 `!s.trim().is_empty()`）。 */
function isBlank(source: string): boolean {
	return source.trim() === "";
}

/** 起手示例。QuickJS 装载要求全局 `function frame(t, dx, dy, speed, click)`（`fxjs.rs:279-281`），
 *  少定义它会被回一条 `rejected`——占位符里写清楚，省一次「粘了段代码不知道为啥失败」。 */
const SCRIPT_PLACEHOLDER = `function frame(t, dx, dy, speed, click) {
  return { color: '#57c1ff' };
}`;

/** 装载结果 → 文案键与色调（色调只走文字颜色，本页不做彩色底块，见 styles.css）。 */
function statusView(
	enabled: boolean,
	blank: boolean,
	live: ScriptStatus | null,
): { key: MessageKey; tone: "ok" | "bad" | "mute" } {
	// 开关关着与「开着但正文空」是两件事：后者界面显示的是空正文导致回内置，
	// 说「未启用」会和开关状态自相矛盾（OCR 批 5C C3 中危；`settings.script.empty` 此前是死键）。
	if (!enabled) return { key: "settings.script.idle", tone: "mute" };
	if (blank) return { key: "settings.script.empty", tone: "mute" };
	if (!live) return { key: "settings.script.pending", tone: "mute" }; // 已提交，还没等到回帧（含 sidecar 未上线）
	if (live.state === "running") return { key: "settings.script.running", tone: "ok" };
	if (live.state === "rejected") return { key: "settings.script.rejected", tone: "bad" };
	return { key: "settings.script.disabled", tone: "bad" };
}

export function ScriptPanel({ enabled, savedSource, locale, onCommit }: ScriptPanelProps): JSX.Element {
	const [draft, setDraft] = useState(savedSource);
	const [status, setStatus] = useState<ScriptStatus | null>(null);
	// 运行期能力位：只有 sidecar 明确回了 `capabilities.scriptSandbox === true` 才开这一块。
	// 判据写成 `=== true` 而不是 `!== false`——老 sidecar 根本不带这个键（`undefined`），
	// 后者会把「读不到」当成「能用」，于是把 0x13 发给不认它的进程，对面解码失败直接
	// `Fatal{InvalidJson}` 断连（OCR 批 5C C3 中危；真源 `messages.rs` 的 `script_sandbox`）。
	// 三态：`null` = 还没握手。**不能**初始化为 `true`——那样在首帧到 `getSidecarStatus()` 返回
	// 之间编辑区就能提交脚本，快照失败时更是永久可编辑（OCR 批 5C C3 收口轮，与本文件上面的口径自相矛盾）。
	const [supported, setSupported] = useState<boolean | null>(null);

	// 权威值变了（自己提交回显、或别的窗口改了）就跟上去；提交后 `savedSource === draft`，此Effect 是无操作。
	useEffect(() => setDraft(savedSource), [savedSource]);

	useEffect(() => {
		let alive = true;
		let edged = false;
		// 事件比快照新：`onSidecarStatus` 已经推过一份快照后，迟到的 `getSidecarStatus()`
		// 结果不得回盖（重连/换档时两边会交错到达，OCR 批 5C C3 收口轮）。
		let statusEdged = false;
		// 订阅要早于取快照：边沿先到就不再采纳快照，免得用旧状态盖掉刚回的新状态。
		const off = window.guideSense.onScriptStatusChanged((i) => {
			edged = true;
			setStatus(i);
		});
		// 能力位随 sidecar 快照走（重连/换档时会再发一次），这里跟着刷新。
		const offStatus = window.guideSense.onSidecarStatus((s) => {
			statusEdged = true;
			setSupported(s.capabilities?.scriptSandbox === true);
		});
		// 快照补历史：报错发生在设置页打开之前时，边沿不会再发一次（sidecar 只在状态变化时发）。
		void window.guideSense
			.getSidecarStatus()
			.then((s) => {
				if (!alive) return;
				// IPC reject（主进程异常/通道关闭）也要有落点：取不到能力位就当**不支持**，
				// 让这一块收起，而不是停在「没握手」或默认可编辑。
				if (!statusEdged) setSupported(s.capabilities?.scriptSandbox === true);
				if (!edged) setStatus(s.scriptStatus);
			})
			.catch(() => {
				if (alive) setSupported(false);
			});
		return () => {
			alive = false;
			off();
			offStatus();
		};
	}, []);

	// 正文可达 256 KiB：全量 `encode()` 每次重编码整份，受控 textarea 每敲一个字都跑一遍会卡手。
	// 这里只需要判超限，用早停版；再收敛到草稿真正变化时算（OCR 批 5C C3 收口轮）。
	const bytes = useMemo(() => utf8ByteLengthCapped(draft, FX_SCRIPT_SOURCE_MAX_BYTES), [draft]);
	const overLimit = bytes > FX_SCRIPT_SOURCE_MAX_BYTES;
	const dirty = draft !== savedSource;
	const blank = isBlank(draft);
	// 关着开关或正文为空时，sidecar 那边根本没有脚本，`status` 说的是上一次的事 → 不采信。
	const live = enabled && !blank ? status : null;

	// 提交新正文后旧裁决立即作废：不清就会把上一次的「装载失败 — <旧 reason>」显示成对刚保存
	// 这份的判决，直到下一条 `script.status` 边沿到达（sidecar 未上线时永远等不到，OCR 收口轮）。
	// 协议里的 `gen` 本可用来丢弃过期结果，但 gen 由主进程记账，renderer 拿不到——故先清状态，
	// 走「已保存，等待渲染服务确认…」。
	const commit = (patch: { enabled?: boolean; source?: string }): void => {
		setStatus(null);
		onCommit(patch);
	};

	const view = statusView(enabled, blank, live);

	// `null`（还没握手）与 `false`（确认不支持）都不渲染编辑区，区别只在文案。
	if (supported !== true) {
		return (
			<div className="script">
				<div className="scriptNote mute">
					{supported === null ? tr(locale, "settings.script.pending") : tr(locale, "settings.script.unsupported")}
				</div>
			</div>
		);
	}

	return (
		<div className="script">
			<label className="subfield">
				{tr(locale, "settings.field.fx.script.enabled")}
				<input
					type="checkbox"
					aria-label={`${FX_SCRIPT_KEY}.enabled`}
					checked={enabled}
					// 开关提交的是「新开关 + 已保存正文」：正在编辑的草稿不跟着悄悄落盘。
					onChange={(e) => commit({ enabled: e.target.checked })}
				/>
			</label>
			<label className="subfield">
				{tr(locale, "settings.field.fx.script.source")}
				<textarea
					className="scriptSource"
					aria-label={`${FX_SCRIPT_KEY}.source`}
					value={draft}
					rows={8}
					spellCheck={false}
					wrap="off"
					placeholder={SCRIPT_PLACEHOLDER}
					onChange={(e) => setDraft(e.target.value)}
					// 本页纪律是「改动即时落盘」（docs/05 §1：设置页没有保存按钮）。正文按**离开输入框**
					// 提交：按键就发会让 QuickJS 每敲一个字重装载一次。超限不提交（口径同 shared 的钳制）。
					onBlur={() => {
						if (dirty && !overLimit) commit({ source: draft });
					}}
				/>
			</label>
			<div className={`scriptNote ${view.tone}`}>
				{tr(locale, view.key)}
				{live?.reason ? ` — ${live.reason}` : ""}
			</div>
			<div className="scriptNote mute">
				{overLimit
					? tr(locale, "settings.script.overLimit")
					: `${bytes} / ${FX_SCRIPT_SOURCE_MAX_BYTES} B`}
				{/* 分隔符属于排版，不进译文（OCR 批 5C C3 收口轮）*/}
				{dirty && !overLimit ? ` · ${tr(locale, "settings.script.unsaved")}` : ""}
			</div>
		</div>
	);
}
