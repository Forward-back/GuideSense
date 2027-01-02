/**
 * 主进程内的可变状态与派生广播：settings / windows / annotation / sidecar 单例 + 快照组装。
 * 从 index.ts 拆出——index 只做生命周期与接线，可读写的运行时状态集中在这里。
 */

import { DRAW_STYLE, SETTING_DEFAULTS, translate, utf8ByteLength, type Locale, type SettingIssue } from "@guidesense/shared";
import { IPC_CHANNELS, okIssueWrap, type IpcDeps } from "./ipc.js";
import { resolveToolbarVisibility } from "./toolbar-policy.js";
import { SPOT_BAND_REASSERT_MS, needsTopmostBandReassert, spotEdgeKey } from "./spotlight-policy.js";
import { magnifierShapeSpec, spotStyleParams } from "./shape-policy.js";
import type { HotkeyHandlers } from "./hotkeys.js";
import type { AppSnapshotDto, ScriptStatusDto, SidecarSnapshotDto, ToolStateDto, WindowInvalidatedDto, WindowListDto } from "@guidesense/preload/out/channels.js";
import type { AnnotationHistory } from "./annotation/history.js";
import type { SettingsStore } from "./settings.js";
import type { SidecarSupervisor } from "./sidecar/supervisor.js";
import type { WindowsManager } from "./windows.js";

export const appState = {
	store: null as SettingsStore | null,
	windows: null as WindowsManager | null,
	history: null as AnnotationHistory | null,
	sidecar: null as SidecarSupervisor | null,
	/** 当前绘图工具（toolbar 消息驱动，overlay 从快照读）。 */
	tool: {
		kind: "pen",
		color: DRAW_STYLE.palette[0] ?? "#FF3B30",
		lineWidth: DRAW_STYLE.lineWidthsLogicalPx.pen ?? 4,
	} as ToolStateDto,
	/** FR-15 标注态（PRD:95 启动默认不进入）。true=overlay 接收鼠标；退出走 Esc/Ctrl+Alt+A/总开关关。 */
	annotationMode: false,
	/** 用户手动隐藏工具条 ≠ 关掉主开关；enabled=false 时两者都藏。 */
	toolbarUserVisible: true,
};

export function t(key: Parameters<typeof translate>[1]): string {
	const locale: Locale = appState.store?.get()["system.language"] ?? "zh-CN";
	try {
		return translate(locale, key);
	} catch {
		return key; // i18n 缺键回落原文，不崩
	}
}

export function offlineSnapshot(): SidecarSnapshotDto {
	return {
		status: "offline",
		detail: "sidecar not started",
		capabilities: null,
		appVersion: null,
		windowsEdition: null,
		degraded: [],
		scriptStatus: null,
		// 批 6B：候选窗口与钉住态在 sidecar 没起来时一律空着（`windowTarget:null` = 自动跟随，
		// 与「还没握手」在 UI 上都该按「不可选」处理，判据看 `capabilities.windowTarget === true`）。
		windowList: null,
		windowInvalidated: null,
		windowTarget: null,
	};
}

export function buildSnapshot(): AppSnapshotDto {
	const settings = appState.store?.get() ?? SETTING_DEFAULTS;
	return {
		enabled: settings.enabled,
		annotationMode: appState.annotationMode,
		tool: appState.tool,
		annotations: appState.history?.list() ?? [],
		canUndo: appState.history?.canUndo ?? false,
		canRedo: appState.history?.canRedo ?? false,
		seq: appState.history?.peekSeq() ?? 0,
		sidecar: appState.sidecar?.getSnapshot() ?? offlineSnapshot(),
		settings,
	};
}

export function emitState(): void {
	appState.windows?.broadcast(IPC_CHANNELS.stateChanged, buildSnapshot());
}

/** 批注层任何变化：广播 renderer + 单调 seq 推 sidecar（§4.2 渲染所有权）。 */
export function onAnnotationsChanged(): void {
	if (!appState.history) return;
	const payload = appState.history.toRenderSync();
	appState.sidecar?.sendRenderSync(payload.seq, payload.annotations);
	emitState();
}

export function onSettingsChanged(settings: AppSnapshotDto["settings"]): void {
	if (!appState.windows) return;
	// PRD:97 总开关关=所有增强关闭：标注态一并退出（重开后回默认穿透态，PRD:263）
	if (!settings.enabled && appState.annotationMode) setAnnotationMode(false);
	appState.windows.applySettings(settings); // overlay 显隐 + 捕获排除（工具条显隐由 toolbarAllowed 约束）
	appState.sidecar?.sendConfigUpdate(settings as unknown as Record<string, unknown>); // 全量快照（ADR-0007 决策 6）
	appState.sidecar?.sendMaster(settings.enabled);
	// 镜像/放大镜同时走显式消息（native zoom.enabled.set/magnifier.set 即时生效，
	// config.update 只是快照兜底）
	appState.sidecar?.sendZoomEnabled(settings.enabled && settings["zoom.mirrorEnabled"]);
	// 批 5A：尺寸也走显式消息（真相源 = `magnifier.sizeLogicalPx`，逻辑像素；sidecar 按光标
	// 所在屏 DPI 换算物理像素并夹取）。总开关关闭时 enabled 恒 false，透镜随之隐藏（PRD:97）。
	appState.sidecar?.sendMagnifier(
		settings.enabled && settings["magnifier.enabled"],
		settings["magnifier.scale"],
		settings["magnifier.sizeLogicalPx"].width,
		settings["magnifier.sizeLogicalPx"].height,
	);
	// 批 5B：光标特效走显式消息（config.update 仍是快照兜底）。这里**不**与 settings.enabled ——
	// 总开关由 sidecar 在 master.set 处唯一合成（`server.rs` 的 `fx_effective`），
	// 主进程再与一次就成两个执行点；上面第 86 行已把 settings.enabled 发过去了。
	appState.sidecar?.sendFx(
		settings["fx.highlightRing"],
		settings["fx.clickRipple"],
		settings["fx.spotlight"],
	);
	// 批 5C C4：放大镜形状走统一形状通道，只在形状选项变了时发帧（判据与理由见 dispatchMagnifierShape）。
	dispatchMagnifierShape(settings);
	// 批 5C C2：压暗层由特效线程在下一拍建出来并站到置顶带顶部，会把标注层/工具条压暗。
	// 延后重assert 本进程的两块层（判定与理由见 spotlight-policy.ts）。
	// 走 `scheduleBandReassert` 而不是裸 `setTimeout`：本函数在每次设置提交时都会跑
	// （拖动半径滑杆能连发几十次），裸定时器会把 N 次层序调用堆到 120ms 后一起炸出来，
	// 且关掉聚光后仍会补一次无用的重排（OCR 批 5C C2 中危）。
	// 批 5C C2.5：这里只是**兜底**——真触发源是 sidecar 的 `fx.spot.shown` 边沿
	// （`onSpotShownEdge`）；设置提交时层还没建起来（下一拍才建，失败还带退避重试），
	// 单靠本时机要么排早了要么排晚了。
	if (needsTopmostBandReassert(settings.enabled, settings["fx.spotlight"])) scheduleBandReassert();
	else cancelBandReassert(); // 关聚光/关总开关：撤掉还没跑的待办，别为已销毁的压暗层白排一次层序
	// 样式整体下发（含 frequency；sidecar 侧夹取并回 Degrade）。副本是为防调用方后续改对象。
	// 批 5C C4：`fx.spotParams` 并进同一个 `params` 的 `spotlight` 子对象（键名由
	// `spotStyleParams` 与 `fxstyle.rs` 对齐，别在这里手写字面量）。仍是**一条** `fx.style` 消息：
	// 样式槽是单槽覆盖，拆两条发等于后一条把前一条冲掉。
	appState.sidecar?.sendFxStyle({
		...settings["fx.ringParams"],
		spotlight: spotStyleParams(settings),
	});
	// 批 5C C3：脚本走专用消息，且只在**生效值**变化时下发（见 `dispatchScript` 注释）。
	dispatchScript(settings);
	emitState();
}

/**
 * 上一次下发给 sidecar 的**生效脚本正文**（批 5C C3）。`null` = 本进程还没发过任何 `script.set`。
 * 记的是生效值（关掉开关时恒为 `""`），不是 `{enabled, source}` 两个字段：
 * 「关着改文本」生效值不变，不该发（否则每敲一个键发一帧）；「开着改文本」与
 * 「开关翻转（文本没动）」都会让生效值变化 ⇒ 发（owner 第九轮问答卡：`enabled=false` 发空串）。
 */
let lastScriptWanted: string | null = null;

/** 批 5C C3：`fx.script` → `script.set`。校验/装载/超时停用都在 Rust 侧，这里只决定发不发。 */
function dispatchScript(settings: AppSnapshotDto["settings"]): void {
	const cur = settings["fx.script"];
	// 只有空白的正文按空串处理：Rust 侧也是这么归一的（`fxjsslots.rs:24` 的 `!s.trim().is_empty()`），
	// 控制面同口径才不会为「敲了个空格」发一帧、也不会让 outbox 里留着一条非 null 的空脚本。
	const wanted = cur.enabled && cur.source.trim() !== "" ? cur.source : "";
	if (wanted === lastScriptWanted) return;
	// 出厂即关（从没发过 + 生效值为空）不发无谓帧：新起的 sidecar 本来就没有脚本。
	// 这条也保证「启动回放 onSettingsChanged」（index.ts 上线时）不会为默认设置发一帧空脚本。
	if (lastScriptWanted === null && wanted === "") {
		lastScriptWanted = "";
		return;
	}
	lastScriptWanted = wanted;
	// 日志只落长度，不落正文（AGENTS.md 安全基线；`script.rs:3-8` 同口径）。
	// 字节数用 shared 的 `utf8ByteLength`（与设置页计数同一口径，不再每次 new TextEncoder）。
	// 必须打在 `sendScript` **之后**并看返回值：能力闸门关掉时对面根本不支持，一帧都没发出去，
	// 先打「bytes=…」会把排障带偏成「已下发」（OCR 批 5C C3 收口轮）。
	if (appState.sidecar?.sendScript(wanted)) {
		console.log(`[main] script.set bytes=${utf8ByteLength(wanted)}`);
	}
}

/** 测试/重开总开关时的复位口：清掉「上次生效值」，让下一次提交按需要重发。 */
export function resetScriptDispatchState(): void {
	lastScriptWanted = null;
}

/**
 * 上一次下发的放大镜**形状**（批 5C C4），取序列化后的载荷做浅比较：`null`（默认圆角矩形）
 * 与显式形状都是稳定字符串（对象字面量键序固定），所以能直接当变化门用。
 * `null` 这个初值表示「本进程还没发过形状帧」——默认形状序列化出来是 `"null"`（不是 `null`），
 * 与初值不同值，所以**首连**的回放会发一条 `shape.set{magnifier, null}`，把设置里的形状与
 * 「sidecar 刚起的裸矩形」对齐。
 *
 * 这道门**有意跨连接保留**，与 `lastScriptWanted` 相反（后者在 `index.ts` 的 online 边沿被
 * `resetScriptDispatchState()` 清掉）：`Outbox.resend()` 每次上线都无条件重放 `lastShape` 槽
 * （`outbox.ts:257-262`，形状没有 `scriptSentGen` 那种「本连接已发」记账），新连接已经必然收到
 * 一份形状；这里再复位就等于同一次上线发两条同样的形状帧（OCR 批 5C C4）。
 * 脚本之所以必须复位：它的补发分支带 `scriptSentGen` 去重，门不清 ⇒ 早退 ⇒ 补发也判「已发过」
 * ⇒ 新连接永久拿不到脚本。两边不对称是补发记账方式不同造成的，不是疏漏。
 * 若将来给形状补发也加去重记账，必须同时把这道门接进 online 边沿，否则退化成「静默漂移」。
 */
let lastSentShapeSpec: string | null = null;

/**
 * 批 5C C4：`magnifier.shape` → `shape.set{target:"magnifier"}`。
 * 不带 `magnifier.enabled` 判定：形状是宿主窗的属性，透镜关着时发过去也只是让下一拍贴得更快，
 * 与开关语义无关（开关的唯一真相源仍是 `magnifier.set`）。
 * 变化门是因为本函数在**每次设置提交**时都会跑：拖聚光滑杆能连发几十次，
 * 每次都补一条形状帧等于让放大镜线程反复重贴同一个区域（同 `dispatchScript` 的判据）。
 */
function dispatchMagnifierShape(settings: AppSnapshotDto["settings"]): void {
	const spec = magnifierShapeSpec(settings["magnifier.shape"]);
	const wanted = JSON.stringify(spec);
	if (wanted === lastSentShapeSpec) return;
	lastSentShapeSpec = wanted;
	appState.sidecar?.sendShape("magnifier", spec);
}

/**
 * 测试专用复位口（批 5C C4）：清掉形状变化门，让下一次提交按需要重发。
 * **不要**接进 `index.ts` 的 online 边沿——重连对齐由 `Outbox.resend()` 负责，见上面 `lastSentShapeSpec` 注释。
 */
export function resetShapeDispatchState(): void {
	lastSentShapeSpec = null;
}

/**
 * 批 5C C3：sidecar 回报脚本装载结果（`script.status` 边沿）→ 转发给渲染层。
 * 提示只落设置页（owner 第九轮问答卡）：这里不弹提示、不做工具条黄点，也**不落脚本内容与原因**
 * （`reason` 可能含源码片段，见 `native/crates/gs-protocol/src/script.rs:7`）——日志由 `index.ts` 只打状态位。
 * 两条路都给数据：专用通道给「已打开的设置页」实时刷新，快照给「稍后才打开的设置页」补上原因。
 */
export function onScriptStatus(info: ScriptStatusDto): void {
	appState.windows?.broadcast(IPC_CHANNELS.scriptStatusChanged, info);
	emitState();
}

/**
 * 批 6B：sidecar 回过候选窗口快照（`window.list`）→ 转发给渲染层。
 * 与 `onScriptStatus` 同两条路：专用通道给已打开的设置页，快照给稍后才打开的那一页。
 * 本层**不打日志**——条目里的 `title` 属屏幕内容范畴（AGENTS.md 安全基线 + ADR-0009 补充 6），
 * 要打的只有 `count=`，那一句在 `index.ts` 的订阅处。也不在这里做排序/过滤/置灰判断：
 * 载荷已在 `frames.ts` 的 `windowListFromPayload()` 收口，「怎么摆」是设置页的事。
 */
export function onWindowList(info: WindowListDto): void {
	appState.windows?.broadcast(IPC_CHANNELS.windowListChanged, info);
	emitState();
}

/**
 * 批 6B：sidecar 报钉住目标已失效（`window.invalidated` 边沿）→ 转发。
 * 对面已经自己回退成自动跟随，所以这里**不做任何补救**：不重发 `window.target.set`、
 * 不清 `Outbox` 的钉住意图（清了用户就不知道自己刚才选的是哪个，见 `status.ts` 的 `windowInvalidated`）。
 * 载荷只有 `hwnd` + `reason`（无标题），日志在 `index.ts` 打这两个枚举量。
 */
export function onWindowInvalidated(info: WindowInvalidatedDto): void {
	appState.windows?.broadcast(IPC_CHANNELS.windowInvalidated, info);
	emitState();
}

/**
 * 聚光上屏后重排本进程置顶带的待办定时器（合并连发，见 `onSettingsChanged` 处注释）。
 * 只保留最后一次性待办：sidecar 重连后 `index.ts` 会再走一遍 `onSettingsChanged`，
 * 层被重建时同样靠这里补排，故无需另设重连钩子。
 */
let bandReassertTimer: ReturnType<typeof setTimeout> | null = null;

export function scheduleBandReassert(): void {
	if (bandReassertTimer) clearTimeout(bandReassertTimer);
	bandReassertTimer = setTimeout(() => {
		bandReassertTimer = null;
		appState.windows?.reassertTopmostBand();
	}, SPOT_BAND_REASSERT_MS);
	bandReassertTimer.unref?.(); // 不拖住退出（与 supervisor 的 restartTimer 同口径）
}

/** 退出/测试收尾：撤掉待办，别让已销毁的窗口被回调打到。 */
export function cancelBandReassert(): void {
	if (bandReassertTimer) clearTimeout(bandReassertTimer);
	bandReassertTimer = null;
}

/**
 * 上一次消费过的 `fx.spot.shown` 边沿键（`shown:gen`）。
 *
 * 用「相等即重复」而不是「小于即迟到」：`gen` 在 sidecar **进程内**单调递增（`fxloop.rs` 的
 * 进程级计数器），但 sidecar 重启后归 1，按大小过滤会把重启后所有真边沿全丢（层序从此再不
 * 重排）。跨进程撞号由 `resetSpotEdgeState()` 在上线时清键兜住。
 */
let lastSpotEdge: string | null = null;

/**
 * 批 5C C2.5：sidecar 报告聚光压暗层上屏/下屏（`fx.spot.shown`）。
 * 上屏沿**立即**重排本进程置顶带——这一刻压暗层刚站到带顶部，标注层与工具条正在被压暗；
 * 不能再走 `scheduleBandReassert()` 的 120ms：那 120ms 正是本消息要消掉的观感缺陷，而且
 * 重新排期还会把 `onSettingsChanged` 已排好的兜底往后推（边沿比兜底更晚到，本末倒置）。
 * 下屏沿只撤掉还没跑的待办（没有层要对抗了）。`index.ts` 订阅 supervisor 事件后调用。
 */
export function onSpotShownEdge(shown: boolean, gen: number): void {
	const key = spotEdgeKey(shown, gen);
	if (key === lastSpotEdge) return; // 同一边沿重复到达（重连补发/帧重放）
	lastSpotEdge = key;
	cancelBandReassert();
	if (shown) appState.windows?.reassertTopmostBand();
}

/**
 * sidecar 上线（首连或重连）时清掉去重键：新进程/新连接的 `gen` 从头计，若沿用上一轮的键，
 * 第一条真边沿会被当成「重复到达」丢掉（`a23c043` 遗留的 120ms 兜底这时才来收拾）。
 */
export function resetSpotEdgeState(): void {
	lastSpotEdge = null;
}

export function updateSettings(partial: unknown): ReturnType<IpcDeps["updateSettings"]> {
	if (!appState.store) return { ok: false, error: "settings not ready" };
	const issues: SettingIssue[] = appState.store.update(partial);
	return okIssueWrap(issues);
}

/**
 * FR-15 标注态唯一入口：窗口接管 + sidecar 拾取暂停 + 广播（原 setOverlayInteractive 升级）。
 * 通道名沿用 overlay.setInteractive（preload API 不变），语义=标注态请求。
 */
export function setAnnotationMode(on: boolean): void {
	if (!appState.windows) return;
	if (appState.annotationMode === on) return; // 幂等：renderer Esc/点击可能连发
	appState.annotationMode = on;
	appState.windows.setInteractive(on);
	appState.sidecar?.sendTextFocus(on); // overlay 前台：暂停点选拾取，防镜像抢焦点
	console.log(`[main] annotationMode=${on}`); // 排障锚点：与 sidecar 拾取暂停同进退
	emitState();
}

export function buildHotkeyHandlers(): HotkeyHandlers {
	return {
		toggleMaster: () => updateSettings({ enabled: !(appState.store?.get().enabled ?? false) }),
		toggleMirrorZoom: () => updateSettings({ "zoom.mirrorEnabled": !(appState.store?.get()["zoom.mirrorEnabled"] ?? false) }),
		toggleMagnifier: () => updateSettings({ "magnifier.enabled": !(appState.store?.get()["magnifier.enabled"] ?? false) }),
		togglePen: () => {
			appState.tool.kind = "pen";
			setAnnotationMode(true); // 选笔即进入标注态（FR-15：绘制需 overlay 接收鼠标）
			emitState();
		},
		toggleEraser: () => {
			appState.tool.kind = "eraser";
			setAnnotationMode(true);
			emitState();
		},
		toggleText: () => {
			appState.tool.kind = "text";
			setAnnotationMode(true); // 文本态要真正聚焦窗口，IME 才可用
			emitState();
		},
		toggleAnnotation: () => setAnnotationMode(!appState.annotationMode),
		undo: () => appState.history?.undo(),
		redo: () => appState.history?.redo(),
		clearLayer: () => appState.history?.clearLayer(),
		cycleHighlightMode: () => {
			if (!appState.store) return;
			const cur = appState.store.get();
			const next = !cur["fx.spotlight"]; // 骨架：spotlight 与高亮环二选一轮换（PRD:158）
			// 批 5C C2 起聚光真的绘制（压暗 + 跟随光标的洞）；此前 5B 只记数据不上屏。
			// 轮换到聚光那一档时高亮环会关掉（`fx_effective` 让位），这是 PRD:158 的二选一语义。
			updateSettings({ "fx.spotlight": next, "fx.highlightRing": !next });
		},
	};
}

export function buildIpcDeps(): IpcDeps {
	return {
		getSnapshot: buildSnapshot,
		commitAnnotation: (raw) => {
			if (!appState.history) return { ok: false, error: "not ready" };
			const r = appState.history.add(raw);
			return r.ok ? { ok: true } : r;
		},
		removeAnnotation: (id) => {
			if (!appState.history || typeof id !== "string") return { ok: false, error: "not ready" };
			return { ok: appState.history.remove(id) };
		},
		undo: () => {
			appState.history?.undo();
			return { ok: true };
		},
		redo: () => {
			appState.history?.redo();
			return { ok: true };
		},
		clearLayer: () => {
			appState.history?.clearLayer();
			return { ok: true };
		},
		setTool: (patch) => {
			const p = patch as Partial<ToolStateDto>;
			if (p.kind !== undefined) appState.tool.kind = p.kind;
			if (p.color !== undefined) appState.tool.color = p.color;
			if (p.lineWidth !== undefined) appState.tool.lineWidth = p.lineWidth;
			if (p.kind !== undefined) {
				// 工具条选工具=进入标注态（PRD:264）；setAnnotationMode 自带广播
				setAnnotationMode(true);
			} else {
				emitState(); // 只换色/线宽：不强行进标注态，穿透态预选颜色是合理操作
			}
			return { ok: true };
		},
		getSettingsView: () => ({
			settings: appState.store?.get() ?? SETTING_DEFAULTS,
			issues: appState.store?.initialIssues ?? [],
			...(appState.store?.backedUpTo ? { backedUpTo: appState.store.backedUpTo } : {}),
		}),
		updateSettings,
		setToolbarVisible: (visible) => {
			appState.toolbarUserVisible = visible;
			// 意图与裁决结果分开：关着总开关点「显示」只登记意图，开总开关时随 applySettings 回来
			appState.windows?.setToolbarVisible(
				resolveToolbarVisibility(appState.store?.get().enabled ?? false, visible),
				visible,
			);
		},
		// 通道名沿用 overlay.setInteractive（preload API 不变），语义升级为 FR-15 标注态请求
		setOverlayInteractive: setAnnotationMode,
		getSidecar: () => appState.sidecar?.getSnapshot() ?? offlineSnapshot(),
		// 批 6B：两条窗口 invoke 共用三态回话而不是布尔——`sidecar not started` = supervisor 还没建，
		// `no windowTarget capability` = `Outbox` 的闸门没过（老 sidecar），`sidecar offline` = 只有枚举
		// 请求卡这一条。设置页要把「不支持」与「已受理」分开显示，否则用户点了按钮什么都没发生却
		// 看不到原因。门面返回值本身只表示**闸门放行**（同 `Outbox.scriptSet` 的口径），帧是否真进管道看在线态。
		requestWindowList: () => {
			const sup = appState.sidecar;
			if (!sup) return { ok: false, error: "sidecar not started" };
			// 枚举请求是一次性的：`Outbox.resend()` **不补发**它（补发等于让 sidecar 平白再扫一遍窗口，
			// 且列表本就该由用户点「刷新」驱动），所以离线时这帧被丢弃后不会再来。
			// 未 online 就直接回错，别让设置页拿着 ok 干等一条永不到来的 `window.list`。
			if (sup.getSnapshot().status !== "online") return { ok: false, error: "sidecar offline" };
			return sup.requestWindowList()
				? { ok: true }
				: { ok: false, error: "sidecar has no windowTarget capability" };
		},
		setWindowTarget: (hwnd) => {
			const sup = appState.sidecar;
			if (!sup) return { ok: false, error: "sidecar not started" };
			// 钉住与枚举请求相反，**不要求**在线：意图落在 `Outbox.lastWindowTarget`，
			// sidecar 起来后由 `resend()` 补发（见 `outbox.ts` 批 6B 注释）。离线期间改选不该丢。
			return sup.setWindowTarget(hwnd)
				? { ok: true }
				: { ok: false, error: "sidecar has no windowTarget capability" };
		},
		toggleMirrorZoom: () => updateSettings({ "zoom.mirrorEnabled": !(appState.store?.get()["zoom.mirrorEnabled"] ?? false) }),
		toggleMagnifier: () => updateSettings({ "magnifier.enabled": !(appState.store?.get()["magnifier.enabled"] ?? false) }),
	};
}
