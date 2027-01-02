/**
 * 批 5C C3：`fx.script` 的下发时机与 `script.status` 的透传。
 *
 * 钉住两条口径（owner 第九轮问答卡）：
 * - 生效值变了才发 `script.set`：「关着改文本」不发（否则每敲一键重装载一次），
 *   「开着改文本」与「开关翻转（文本没动）」都发；关掉开关发空串 = 回内置样式。
 * - 装载结果只转成主进程事件给设置页，不改设置、不自动恢复；日志不落正文与 reason。
 *
 * 同 hotkey-dispatch.test.ts：`state.ts` 经 `ipc.ts` 顶部 import electron，本文件只 mock 模块本身。
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("electron", () => ({ ipcMain: { handle: vi.fn(), removeHandler: vi.fn() } }));

import { SETTING_DEFAULTS, type Settings } from "@guidesense/shared";
import { IPC_CHANNELS } from "../src/ipc.js";
import { appState, onScriptStatus, onSettingsChanged, resetScriptDispatchState } from "../src/state.js";
import type { SidecarSupervisor } from "../src/sidecar/supervisor.js";
import type { WindowsManager } from "../src/windows.js";

interface Push {
	channel: string;
	payload: unknown;
}

const sent: string[] = [];
const pushes: Push[] = [];

function settingsWith(patch: Partial<Settings>): Settings {
	return { ...SETTING_DEFAULTS, ...patch } as Settings;
}

function scriptOf(enabled: boolean, source: string): Settings["fx.script"] {
	return { enabled, source };
}

beforeEach(() => {
	sent.length = 0;
	pushes.length = 0;
	appState.windows = {
		applySettings: () => {},
		broadcast: (channel: string, payload: unknown) => {
			pushes.push({ channel, payload });
		},
	} as unknown as WindowsManager;
	appState.sidecar = {
		sendConfigUpdate: () => {},
		sendMaster: () => {},
		sendZoomEnabled: () => {},
		sendMagnifier: () => {},
		sendFx: () => {},
		sendFxStyle: () => {},
		// 批 5C C4：`onSettingsChanged` 现在还会发形状帧。本文件只关心脚本触发边界，
		// fake 补一个空实现即可（缺了它会 TypeError，而不是「脚本没发」——别被红点带偏）。
		sendShape: () => {},
		sendScript: (source: string) => {
			sent.push(source);
		},
		getSnapshot: () => ({
			status: "online",
			detail: "",
			capabilities: null,
			appVersion: "0",
			windowsEdition: null,
			degraded: [],
			scriptStatus: null,
		}),
	} as unknown as SidecarSupervisor;
	// 模块级「上次生效值」是跨提交去重的依据，用例之间必须清干净
	resetScriptDispatchState();
});

describe("fx.script → script.set 的触发边界", () => {
	it("出厂默认（关 + 空正文）不发帧：新起的 sidecar 本来就没有脚本", () => {
		onSettingsChanged(settingsWith({ "fx.script": scriptOf(false, "") }));
		expect(sent).toEqual([]);
	});

	it("关着开关改正文不发帧：生效值仍是「内置样式」", () => {
		onSettingsChanged(settingsWith({ "fx.script": scriptOf(false, "") }));
		onSettingsChanged(settingsWith({ "fx.script": scriptOf(false, "function frame(){return {};}") }));
		expect(sent).toEqual([]);
	});

	it("打开开关（正文没动）发一帧，带的是正文", () => {
		const src = "function frame(t){ return { color: t > 1 ? '#fff' : '#000' }; }";
		onSettingsChanged(settingsWith({ "fx.script": scriptOf(false, src) }));
		expect(sent).toEqual([]);
		onSettingsChanged(settingsWith({ "fx.script": scriptOf(true, src) }));
		expect(sent).toEqual([src]);
	});

	it("开着开关改正文逐次都发（同一份正文重复提交不发第二帧）", () => {
		onSettingsChanged(settingsWith({ "fx.script": scriptOf(true, "a") }));
		expect(sent).toEqual(["a"]);
		onSettingsChanged(settingsWith({ "fx.script": scriptOf(true, "b") }));
		expect(sent).toEqual(["a", "b"]);
		onSettingsChanged(settingsWith({ "fx.script": scriptOf(true, "b") }));
		expect(sent).toEqual(["a", "b"]);
	});

	it("关掉开关发空串 = 回内置样式（不是不发）", () => {
		onSettingsChanged(settingsWith({ "fx.script": scriptOf(true, "x") }));
		onSettingsChanged(settingsWith({ "fx.script": scriptOf(false, "x") }));
		expect(sent).toEqual(["x", ""]);
	});

	it("只有空白的正文按空串处理：口径同 `fxjsslots.rs:24` 的 trim 归一", () => {
		onSettingsChanged(settingsWith({ "fx.script": scriptOf(true, "   \n\t ") }));
		expect(sent).toEqual([]);
		onSettingsChanged(settingsWith({ "fx.script": scriptOf(true, "function frame(){}") }));
		expect(sent).toEqual(["function frame(){}"]);
	});

	it("关着开关：从「有脚本」回内置发一次空串，之后再改正文不发", () => {
		onSettingsChanged(settingsWith({ "fx.script": scriptOf(true, "p") }));
		sent.length = 0;
		onSettingsChanged(settingsWith({ "fx.script": scriptOf(false, "   ") }));
		expect(sent).toEqual([""]); // 上一次生效值是 "p" ⇒ 关掉要回内置
		onSettingsChanged(settingsWith({ "fx.script": scriptOf(false, "q") }));
		expect(sent).toEqual([""]); // 关着再改正文不发
	});
});

describe("script.status 透传", () => {
	it("转成专用 IPC 通道，并随快照再广播一次 state.changed", () => {
		onScriptStatus({ state: "rejected", gen: 3, reason: "SyntaxError: line 2" });
		const script = pushes.filter((p) => p.channel === IPC_CHANNELS.scriptStatusChanged);
		expect(script).toHaveLength(1);
		expect(script[0]!.payload).toEqual({ state: "rejected", gen: 3, reason: "SyntaxError: line 2" });
		expect(pushes.some((p) => p.channel === IPC_CHANNELS.stateChanged)).toBe(true);
	});

	it("不改设置：装载失败不会回写 fx.script（停用后不自动恢复，也不自动关开关）", () => {
		appState.store = null;
		onScriptStatus({ state: "disabled", gen: 9, reason: null });
		const snap = pushes.find((p) => p.channel === IPC_CHANNELS.stateChanged)!.payload as { settings: Settings };
		expect(snap.settings["fx.script"]).toEqual(settingsWith({})["fx.script"]);
	});

	it("state 层不写日志：正文与 reason 只进 IPC 载荷，不进 console（AGENTS.md 安全基线）", () => {
		const log = vi.spyOn(console, "log").mockImplementation(() => {});
		const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
		try {
			onScriptStatus({ state: "running", gen: 1, reason: "function frame(){/* 正文 */}" });
			expect(log).not.toHaveBeenCalled();
			expect(warn).not.toHaveBeenCalled();
			// 只有「脚本状态通道 + 快照广播」两条，没有额外的提示/通知动作
			expect(pushes.map((p) => p.channel).sort()).toEqual(
				[IPC_CHANNELS.scriptStatusChanged, IPC_CHANNELS.stateChanged].sort(),
			);
		} finally {
			log.mockRestore();
			warn.mockRestore();
		}
	});
});
