/** window.guideSense 最小声明（权威形状在 src/preload/src/channels.ts；同 overlay 包的说明）。 */

import type { ScriptState, SettingIssue, Settings, WindowInvalidReason, WindowListEntry } from "@guidesense/shared";

/** sanitize 回报的问题：权威形状就是 shared 的 SettingIssue（channels.ts 用的也是它）。
 *  原先这里手写一份 `reason: string` 的副本，联合类型被抹平后 `settings.issue.<reason>`
 *  查表写错也不会编译报错（批 1 OCR）。 */
type GdIssue = SettingIssue;

interface GdResult {
	ok: boolean;
	error?: string;
	issues?: GdIssue[];
}

/** 脚本装载结果（批 5C C3）。权威形状在 channels.ts 的 `ScriptStatusDto`，真相源
 *  `native/crates/gs-protocol/src/script.rs:35`：无 idle/ok——「未启用」由本页按 `fx.script.enabled` 自述。
 *  `state` 用生成物里的 `ScriptState`（Rust 侧增删变体时这里会编译报错），不再手抄三态字面量——
 *  抄一份的话新变体进来只会让界面拿到未识别的 state（OCR 批 5C C3 收口轮）。 */
type GdScriptStatus = {
	state: ScriptState;
	gen: number;
	reason: string | null;
};

/** 候选窗口快照（批 6B）。权威形状在 channels.ts 的 `WindowListDto`，条目直接用生成物
 *  `WindowListEntry`（真相源 `native/crates/gs-protocol/src/window.rs:44`）。
 *  两条界面口径：`title` 属屏幕内容范畴——只渲染进列表，**不要**写进 `console`（ADR-0009 补充 6；
 *  `process` 可以打）；`unfit` 非空的条目是「列出但不可当选」，要置灰 + 说明原因，不要过滤掉
 *  （ADR-0009 决策 3）。`foregroundHwnd` 为 0 = sidecar 当下取不到前台窗口。 */
type GdWindowList = { windows: WindowListEntry[]; foregroundHwnd: number; seq: number };

/** 钉住目标失效（批 6B）。sidecar 已自行回退自动跟随，本页据此对齐选中态并给文案。
 *  `current` = 发完本事件后的**权威**钉住值（0 = 自动跟随）：解除走 CAS，若在判定与解除之间
 *  用户改选了别的窗口，本次解除落空，这里就是那个新句柄——所以不能无脑当成「已经回自动」。
 *  形状镜像 `src/main/src/sidecar/frames.ts` 的 `WindowInvalidatedInfo`（生成物 `WindowInvalidated.ts`）。 */
type GdWindowInvalidated = { hwnd: number; reason: WindowInvalidReason; current: number };

interface GdApi {
	getSettings(): Promise<{ settings: Settings; issues?: GdIssue[]; backedUpTo?: string }>;
	setSettings(partial: Record<string, unknown>): Promise<GdResult>;
	onStateChanged(cb: (s: { settings: Settings }) => void): () => void;
	/** 快照里的 sidecar 段（本声明只取脚本用到的两项；打开设置页时补历史原因与能力位用）。
	 *  `capabilities` 为 `null` 表示 sidecar 还没握手（此时按「不支持」处理，见 `script-panel.tsx`）。 */
	getSidecarStatus(): Promise<{
		scriptStatus: GdScriptStatus | null;
		// 批 6B：打开页面时补上「上一次列出的候选 / 失效通知 / 当前钉住谁」，
		// 免得刚打开只能看到一个空列表（推送只在到达那一刻有）。
		windowList: GdWindowList | null;
		windowInvalidated: GdWindowInvalidated | null;
		windowTarget: number | null;
		capabilities: { scriptSandbox?: boolean; windowTarget?: boolean } | null;
	}>;
	/** sidecar 状态/能力变更推送（权威形状 `SidecarSnapshotDto`，这里只取判据需要的一段）。 */
	onSidecarStatus(cb: (s: { capabilities: { scriptSandbox?: boolean; windowTarget?: boolean } | null }) => void): () => void;
	/** `script.status` 边沿（保存后实时刷新用）。 */
	onScriptStatusChanged(cb: (i: GdScriptStatus) => void): () => void;

	/** 批 6B：请求枚举一次候选窗口。返回值只说「是否受理」（闸门没过/离线时为 `ok:false` + 原因），
	 *  条目要等 `onWindowListChanged`。 */
	requestWindowList(): Promise<GdResult>;
	/** 批 6B：钉住某个窗口当舞台；传 `null` 取消钉住、回到自动跟随前台窗口。 */
	setWindowTarget(hwnd: number | null): Promise<GdResult>;
	/** `window.list` 到达（候选列表刷新）。 */
	onWindowListChanged(cb: (i: GdWindowList) => void): () => void;
	/** `window.invalidated` 到达（钉住的目标没了）。 */
	onWindowInvalidated(cb: (i: GdWindowInvalidated) => void): () => void;
}

declare global {
	interface Window {
		readonly guideSense: GdApi;
	}
}

export {};
