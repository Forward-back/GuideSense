/**
 * 「演示窗口」选择器（批 6B）：把 Plan B 舞台源钉到某个演示窗口，或回退「自动跟随前台」。
 *
 * 独立成文件、而不是塞进 `App.tsx` 的表单生成器：这里**没有对应的设置键**——ADR-0009 补充 5
 * 已定案「跨重启不持久化目标窗口」（HWND 不跨进程有效），钉住只是本次会话的运行时意图
 * （真相源 `Outbox.lastWindowTarget`，经 `getSidecarStatus().windowTarget` 回读），不进 settings。
 * 生成器只认 `SETTING_DEFAULTS` 的键，硬塞一个非键控件会让那条 `key` 驱动的路径长出第二套逻辑
 * （组织方式照 `script-panel.tsx`）。
 *
 * 三条口径（与 `script-panel.tsx` 同族）：
 * - 能力位闸门：只有 `capabilities.windowTarget === true` 才整块渲染。判据写 `=== true` 不写
 *   `!== false`——老 sidecar 缺这个键是 `undefined`，后者会把「读不到」当「能用」，进而把
 *   `window.target.set`（0x15）发给不认识它的进程 → 对面解码失败直接断连。
 * - 列表是异步的：`requestWindowList()` 只回「是否受理」，条目要等 `onWindowListChanged` 推。
 *   快照 `windowList` 先垫上历史（刚打开页面不至于空手），新推到达按 `seq` 单调丢弃乱序旧值
 *   （同 `annotation.render.sync` 的口径，`channels.ts` 的 `WindowListDto.seq` 注释）。
 * - 标题属屏幕内容：只渲染进 DOM，**绝不写 console**（ADR-0009 补充 6）。
 * - 失效（`window.invalidated`）：sidecar 已自行回退自动跟随，本页只清选中态 + 在本块显示一行
 *   原因，不弹窗、不写全局状态（ADR-0009 补充 3 定案）。
 */

import { useCallback, useEffect, useRef, useState, type JSX } from "react";
import {
	translate,
	type Locale,
	type MessageKey,
	type WindowInvalidReason,
	type WindowUnfitReason,
} from "@guidesense/shared";

// 从方法签名反推形状（`guide.d.ts` 是模块、类型名进不了全局作用域，同 `script-panel.tsx:26`）。
// `onWindowListChanged` 的第 0 个参数本身就是回调，要**两层** `Parameters` 才拿到列表形状。
type ListCb = Parameters<Window["guideSense"]["onWindowListChanged"]>[0];
type WindowList = Parameters<ListCb>[0];
type InvalidCb = Parameters<Window["guideSense"]["onWindowInvalidated"]>[0];
type Invalidated = Parameters<InvalidCb>[0];
type WindowEntry = WindowList["windows"][number];

interface WindowPickerProps {
	locale: Locale;
}

/**
 * 置灰原因 → 文案键。用 `Record<WindowUnfitReason, MessageKey>`：协议新增变体时这里编译报错，
 * 不会静默把裸码甩给用户看（口径同 `shared/i18n.ts` 的 `DEGRADE_KEYS` / `STATUS_KEYS`）。
 */
const UNFIT_KEYS: Record<WindowUnfitReason, MessageKey> = {
	notCapturable: "settings.window.unfit.notCapturable",
	zeroClient: "settings.window.unfit.zeroClient",
};

/**
 * 失效原因 → 文案键。`minimized` 理论上不会来（ADR-0009 补充 4：最小化是「暂停」不是「失效」，
 * 生成物 `WindowInvalidReason.ts:8-12` 也注明消费方别 assert 只会有两种），但协议位保留了它，
 * 真收到就按「已暂停」兜底显示，不留裸码。
 */
const INVALID_KEYS: Record<WindowInvalidReason, MessageKey> = {
	closed: "settings.window.invalid.closed",
	minimized: "settings.window.invalid.minimized",
	acquisitionFailed: "settings.window.invalid.acquisitionFailed",
};

function tr(locale: Locale, key: MessageKey): string {
	try {
		return translate(locale, key);
	} catch {
		return key;
	}
}

/**
 * 选项标签：`标题（hwnd 尾 4 位）`——标题随时会变，尾 4 位让 owner 真机核对钉的是不是那一个
 * （ADR-0009 补充 2 的界面口径）。前台项标「当前前台」；不可选项在末尾追加原因——原生 `disabled`
 * 已把它置灰不可选，文案只作解释（`title` 为空串的无标题窗口用 `untitled` 兜底，`WindowListEntry.ts:11`）。
 */
function entryLabel(e: WindowEntry, locale: Locale): string {
	const name = e.title !== "" ? e.title : tr(locale, "settings.window.untitled");
	const tail = `#${String(e.hwnd).slice(-4)}`;
	const fg = e.foreground ? ` · ${tr(locale, "settings.window.foreground")}` : "";
	const unfit = e.unfit ? ` — ${tr(locale, UNFIT_KEYS[e.unfit])}` : "";
	return `${name}（${tail}）${fg}${unfit}`;
}

export function WindowPicker({ locale }: WindowPickerProps): JSX.Element | null {
	// 能力位三态：`null` = 还没握手，`false` = 确认不支持，`true` = 才渲染整块（见文件头闸门口径）。
	const [supported, setSupported] = useState<boolean | null>(null);
	const [list, setList] = useState<WindowList | null>(null);
	const [target, setTarget] = useState<number | null>(null);
	const [invalid, setInvalid] = useState<Invalidated | null>(null);
	const [loading, setLoading] = useState(false);
	const [failed, setFailed] = useState(false);
	// 乱序丢弃：`window.list` 的 `seq` 单调递增，只采纳不小于已见的（同 `annotation.render.sync`）。
	const lastSeq = useRef(-1);
	// 组件卸载后 `requestWindowList()` / `getSidecarStatus()` 的回执不得再 setState。
	const alive = useRef(true);
	// 推送是否已到过：挂载时的快照是「过去某一刻」的读数，若它晚于推送落地，无护栏就会把新状态
	// 盖回旧值（能力位 `null` 会让整块消失、失效提示会对着新目标复现）。三个字段各自记一次边沿。
	const edged = useRef({ status: false, invalid: false });
	// `loading` 的出路：`window.list.req` 有意不进 `resend()`（补发上个连接的 Z 序列表比不发更糟），
	// 所以「受理后帧没来」（sidecar 恰好崩在这中间）时不会有任何东西来清它——不给兜底，本分区会
	// 永远停在「正在列出…」，而唯一的自救按钮也正被 `disabled` 掉。取 3s：与 sidecar 侧
	// `WINDOW_STALL_LIMIT` 折算出的约 3 秒同档，肉眼不觉得卡，又短于用户会放弃等待的时间。
	const pending = useRef<number | null>(null);

	const clearPending = useCallback((): void => {
		if (pending.current !== null) {
			window.clearTimeout(pending.current);
			pending.current = null;
		}
	}, []);

	useEffect(() => {
		// StrictMode 下挂载会 setup → cleanup → setup **复用同一个组件实例**（ref 不重置）。
		// 只写 cleanup 分支的话，第二次 setup 时 `alive.current` 仍是 `false`，下面所有异步回调
		// 一律提前 return，dev 下整个选择器永远不渲染（`supported` 停在 `null`）。
		alive.current = true;
		return () => {
			alive.current = false;
			clearPending();
		};
	}, [clearPending]);

	const request = useCallback((): void => {
		setLoading(true);
		setFailed(false);
		clearPending();
		pending.current = window.setTimeout(() => {
			pending.current = null;
			if (alive.current) {
				setLoading(false);
				setFailed(true); // 帧没来：落到与 invoke 失败同一档，给用户一个能点的重试入口。
			}
		}, 3000);
		void window.guideSense
			.requestWindowList()
			.then((r) => {
				// invoke 只回是否受理：`!ok` = 闸门没过/离线 → 直接落失败态给重试入口。
				// 受理时**不动 loading**——列表不在返回值里，要等 `onWindowListChanged` 到达再收（见文件头）。
				if (r && !r.ok && alive.current) {
					clearPending();
					setFailed(true);
					setLoading(false);
				}
			})
			.catch(() => {
				if (alive.current) {
					clearPending();
					setFailed(true);
					setLoading(false);
				}
			});
	}, [clearPending]);

	useEffect(() => {
		// 订阅要早于取快照：边沿先到就不再采纳快照，免得用旧状态盖掉刚推来的新状态（同 `script-panel.tsx:94`）。
		const offList = window.guideSense.onWindowListChanged((l) => {
			if (!alive.current || l.seq < lastSeq.current) return;
			lastSeq.current = l.seq;
			setList(l);
			clearPending();
			setLoading(false);
			setFailed(false);
		});
		const offInvalid = window.guideSense.onWindowInvalidated((i) => {
			if (!alive.current) return;
			edged.current.invalid = true;
			clearPending();
			setLoading(false);
			// 选中态按事件自带的权威 `current` 对齐，而不是无脑清：判定走 CAS，若在判定与解除之间
			// 用户改选了别的窗口，本次解除会落空、`current` 就是那个新句柄——清掉会把合法选择抹了。
			setTarget(i.current === 0 ? null : i.current);
			setInvalid(i);
		});
		const offStatus = window.guideSense.onSidecarStatus((s) => {
			if (!alive.current) return;
			edged.current.status = true;
			setSupported(s.capabilities?.windowTarget === true);
			// 连接态变化（重连/换进程）后原先在途的列表请求不会再有回执，收掉 loading 免得卡住。
			clearPending();
			setLoading(false);
		});
		// 快照补历史：能力位 / 当前钉住谁 / 上次列出的候选——刚打开页面先垫上，再发一次新请求。
		// IPC reject（主进程异常/通道关闭）也要有落点：取不到能力位就当**不支持**（整块收起），
		// 不停在「没握手」态（同 `script-panel.tsx:109`）。
		void window.guideSense
			.getSidecarStatus()
			.then((s) => {
				if (!alive.current) return;
				if (!edged.current.status) setSupported(s.capabilities?.windowTarget === true);
				if (!edged.current.invalid) setTarget(s.windowTarget ?? null);
				// 失效提示只在「确实已回退自动跟随」时采纳：主进程现在会在用户重新选目标时清掉它，
				// 但页面打开时拿到的仍可能是上一次选择的旧通知，对着新目标显示会误导。
				if (s.windowInvalidated && !edged.current.invalid && s.windowTarget === null) {
					setInvalid(s.windowInvalidated);
				}
				if (s.windowList && s.windowList.seq >= lastSeq.current) {
					lastSeq.current = s.windowList.seq;
					setList(s.windowList);
				}
			})
			.catch(() => {
				if (alive.current && !edged.current.status) setSupported(false);
			});
		request(); // 进入分区即请求一次列表。
		return () => {
			offList();
			offInvalid();
			offStatus();
			clearPending();
		};
	}, [request, clearPending]);

	// 点选：乐观显示新选中态 → 受理后回读快照，把选中态对齐到**已记录**的钉住意图（真相源）。
	const pick = useCallback(
		(hwnd: number | null): void => {
			const prev = target;
			setTarget(hwnd);
			setInvalid(null); // 主动改选即清除上一次失效提示。
			edged.current.invalid = false; // 用户已重新表态，旧失效不再压制快照里的选中态。
			void window.guideSense
				.setWindowTarget(hwnd)
				.then((r) => {
					if (!r || !r.ok) {
						if (alive.current) setTarget(prev); // 没受理（闸门/离线）→ 回滚乐观态。
						return;
					}
					void window.guideSense
						.getSidecarStatus()
						.then((s) => {
							// 回读只在期间没有失效推送落下时进行，否则会把刚被判定无效的句柄又选回去。
							if (alive.current && !edged.current.invalid) setTarget(s.windowTarget ?? null);
						})
						.catch(() => undefined);
				})
				.catch(() => {
					if (alive.current) setTarget(prev);
				});
		},
		[target],
	);

	// 能力位没确认（`null`）或不支持（`false`）：整块不渲染——既没有可钉的目标，也不该发 0x15。
	if (supported !== true) return null;

	const windows = list?.windows ?? [];
	const hasEntries = windows.length > 0;
	const selectValue = target === null ? "auto" : String(target);
	// 「只有自动」不等于拿到列表：没条目（未到达/空/失败）时**不渲染 select**，免得冒充成功。
	// 刷新/重试按钮恒在，成为唯一的入口 + 反馈；有列表时它兼作手动刷新（前后台/标题随时会变）。
	return (
		<section>
			<h2>{tr(locale, "settings.window.title")}</h2>
			<div className="row rowStack">
				<span className="label">
					{tr(locale, "settings.window.hint")}
					{/* 失效与请求失败的提示就近挂在本块 label 下，不落全局 banner（ADR-0009 补充 3）。 */}
					{invalid && (
						<span className="raw issue">
							{tr(locale, "settings.window.invalidated")} — {tr(locale, INVALID_KEYS[invalid.reason])}
						</span>
					)}
					{failed && <span className="raw issue">{tr(locale, "settings.window.failed")}</span>}
				</span>
				<div className="script">
					{hasEntries ? (
						<select
							aria-label="stage.windowTarget"
							value={selectValue}
							onChange={(e) => {
								const v = e.target.value;
								pick(v === "auto" ? null : Number(v));
							}}
						>
							<option value="auto">{tr(locale, "settings.window.auto")}</option>
							{/* target 指向的窗口可能不在本次列表里（例如失效后尚未刷新）；补占位 option
							    保证受控 value 有对应项，否则 React 会把它回落成第一项「自动」。 */}
							{target !== null && !windows.some((w) => w.hwnd === target) && (
								<option value={String(target)}>#{String(target).slice(-4)}</option>
							)}
							{windows.map((e) => (
								<option key={e.hwnd} value={String(e.hwnd)} disabled={e.unfit !== null}>
									{entryLabel(e, locale)}
								</option>
							))}
						</select>
					) : (
						<div className="scriptNote mute">
							{loading ? tr(locale, "settings.window.pending") : tr(locale, "settings.window.empty")}
						</div>
					)}
					{/* 没条目时 `<select>` 不在，而它是**唯一**能回自动跟随的控件——此时若用户已经钉着
					    某个窗口（意图活在 `Outbox.lastWindowTarget`，每次重连都会补发），列表取不到
					    就再也解不掉了。故空列表也保留一个显式解钉入口。 */}
					{!hasEntries && target !== null && (
						<button className="gs-cta" onClick={() => pick(null)} disabled={loading}>
							{tr(locale, "settings.window.unpin")}
						</button>
					)}
					<button className="gs-cta" onClick={request} disabled={loading}>
						{failed ? tr(locale, "settings.window.retry") : tr(locale, "settings.window.refresh")}
					</button>
				</div>
			</div>
		</section>
	);
}
