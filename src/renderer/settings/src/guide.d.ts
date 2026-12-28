/** window.guideSense 最小声明（权威形状在 src/preload/src/channels.ts；同 overlay 包的说明）。 */

import type { Settings } from "@guidesense/shared";

interface GdIssue {
	key: string;
	reason: string;
	from: unknown;
	to: unknown;
}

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
