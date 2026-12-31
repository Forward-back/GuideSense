/** window.guideSense 最小声明（权威形状在 src/preload/src/channels.ts；同 overlay 包的说明）。 */

import type { SettingIssue, Settings } from "@guidesense/shared";

/** sanitize 回报的问题：权威形状就是 shared 的 SettingIssue（channels.ts 用的也是它）。
 *  原先这里手写一份 `reason: string` 的副本，联合类型被抹平后 `settings.issue.<reason>`
 *  查表写错也不会编译报错（批 1 OCR）。 */
type GdIssue = SettingIssue;

interface GdResult {
	ok: boolean;
	error?: string;
	issues?: GdIssue[];
}

interface GdApi {
	getSettings(): Promise<{ settings: Settings; issues?: GdIssue[]; backedUpTo?: string }>;
	setSettings(partial: Record<string, unknown>): Promise<GdResult>;
	onStateChanged(cb: (s: { settings: Settings }) => void): () => void;
}

declare global {
	interface Window {
		readonly guideSense: GdApi;
	}
}

export {};
