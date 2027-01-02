/** window.guideSense 最小声明（权威形状在 src/preload/src/channels.ts；同 overlay 包的说明）。 */

import type { ScriptState, SettingIssue, Settings } from "@guidesense/shared";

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

interface GdApi {
	getSettings(): Promise<{ settings: Settings; issues?: GdIssue[]; backedUpTo?: string }>;
	setSettings(partial: Record<string, unknown>): Promise<GdResult>;
	onStateChanged(cb: (s: { settings: Settings }) => void): () => void;
	/** 快照里的 sidecar 段（本声明只取脚本用到的两项；打开设置页时补历史原因与能力位用）。
	 *  `capabilities` 为 `null` 表示 sidecar 还没握手（此时按「不支持」处理，见 `script-panel.tsx`）。 */
	getSidecarStatus(): Promise<{
		scriptStatus: GdScriptStatus | null;
		capabilities: { scriptSandbox?: boolean } | null;
	}>;
	/** sidecar 状态/能力变更推送（权威形状 `SidecarSnapshotDto`，这里只取判据需要的一段）。 */
	onSidecarStatus(cb: (s: { capabilities: { scriptSandbox?: boolean } | null }) => void): () => void;
	/** `script.status` 边沿（保存后实时刷新用）。 */
	onScriptStatusChanged(cb: (i: GdScriptStatus) => void): () => void;
}

declare global {
	interface Window {
		readonly guideSense: GdApi;
	}
}

export {};
