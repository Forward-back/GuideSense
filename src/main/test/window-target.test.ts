/**
 * 批 6B「显式选定演示窗口」的 TS 侧接线测试。钉住四条口径：
 * - 能力闸门（`hello_ack.capabilities.windowTarget === true`）没过时，两条上行帧**一律不落线**：
 *   老 sidecar 收到未知帧头会解码失败回 `Fatal{InvalidJson}` 断连（同批 5C C3 的 `script.set` 中危）。
 * - 钉住值与脚本的补发口径**相反**：`window.target.set` 要由 `resend()` 补（钉住意图没有别的来源），
 *   `window.list.req` 不补（那是「此刻给我一份快照」，补上个连接的 Z 序列表比不发更糟）。
 * - 载荷在编解码层收口：判据不符返回 `null`（不 throw），消费侧据此保留上一次快照，不写脏槽。
 * - 标题不落日志（ADR-0009 补充 6）：`state.ts` 转发层刻意不打日志，`process`/`hwnd`/`count` 才可落。
 *
 * 同 `outbox.test.ts`：`outbox.ts` 只依赖 `frames.js`（纯 Buffer 逻辑），无 electron。
 * 后半段要进 `state.ts`（它经 `ipc.ts` 顶部 import electron），照 `script-dispatch.test.ts` 只 mock 模块本身。
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("electron", () => ({ ipcMain: { handle: vi.fn(), removeHandler: vi.fn() } }));

import { MessageType, windowInvalidatedFromPayload, windowListFromPayload } from "../src/sidecar/frames.js";
import { Outbox } from "../src/sidecar/outbox.js";
import type { ClientState, SidecarClient } from "../src/sidecar/client.js";
import { appState, buildIpcDeps, onWindowInvalidated, onWindowList } from "../src/state.js";
import { IPC_CHANNELS } from "../src/ipc.js";
import type { SidecarSupervisor } from "../src/sidecar/supervisor.js";
import type { WindowsManager } from "../src/windows.js";

interface Sent {
	code: number;
	kind: string;
	body: Record<string, unknown>;
}

/** 十行 fake，形状同 `outbox.test.ts` 的 `bind()`：只用得上 `sendKind` 与 `currentState` 两个面。 */
function bind(state: ClientState | null): { outbox: Outbox; sent: Sent[] } {
	const sent: Sent[] = [];
	const client = {
		currentState: state ?? "closed",
		sendKind: (code: number, kindTag: string, body: Record<string, unknown>) => {
			sent.push({ code, kind: kindTag, body });
			return sent.length;
		},
	} as unknown as SidecarClient;
	const outbox = new Outbox();
	if (state !== null) outbox.setClient(client);
	return { outbox, sent };
}

describe("windowTarget 能力闸门（批 6B）", () => {
	it("默认放行：首连前没有对面可发，闸门要等 hello_ack 定档", () => {
		const { outbox, sent } = bind("online");
		expect(outbox.windowListReq()).toBe(true);
		expect(outbox.windowTargetSet(0x1234)).toBe(true);
		expect(sent).toHaveLength(2);
	});

	it("闸门关掉时两条都不落帧，且钉住意图也不进槽（不让已放弃的目标在升级后被重放）", () => {
		const { outbox, sent } = bind("online");
		outbox.setWindowTargetAllowed(false);
		expect(outbox.windowListReq()).toBe(false);
		expect(outbox.windowTargetSet(0x1234)).toBe(false);
		expect(sent).toEqual([]);
		expect(outbox.lastWindowTargetPayload()).toBeNull();
	});

	it("关掉的闸门不影响已经记着的钉住值：resend() 同样不补发", () => {
		const { outbox, sent } = bind("online");
		outbox.windowTargetSet(0x1234);
		expect(sent).toHaveLength(1);
		outbox.setWindowTargetAllowed(false);
		sent.length = 0;
		outbox.resend();
		expect(sent.filter((s) => s.code === MessageType.WindowTargetSet)).toEqual([]);
	});
});

describe("两条上行帧的线形状（tag / kind / 载荷）", () => {
	it("window.list.req = 0x14 + 空对象载荷（协议里无字段，window.rs:28）", () => {
		const { outbox, sent } = bind("online");
		outbox.windowListReq();
		expect(sent[0]).toEqual({ code: 0x14, kind: "window.list.req", body: {} });
		expect(sent[0]!.code).toBe(MessageType.WindowListReq);
	});

	it("window.target.set = 0x15 + {hwnd}（钉住）", () => {
		const { outbox, sent } = bind("online");
		outbox.windowTargetSet(4660);
		expect(sent[0]!.code).toBe(MessageType.WindowTargetSet);
		expect(sent[0]!.kind).toBe("window.target.set");
		expect(sent[0]!.body).toEqual({ hwnd: 4660 });
	});

	it("hwnd=null 照样落帧：取消钉住是显式意图，与「没发过」不是一回事（window.rs:72 的 None）", () => {
		const { outbox, sent } = bind("online");
		outbox.windowTargetSet(4660);
		sent.length = 0;
		expect(outbox.windowTargetSet(null)).toBe(true);
		expect(sent).toHaveLength(1);
		expect(sent[0]!.body).toEqual({ hwnd: null });
		expect(outbox.lastWindowTargetPayload()).toBeNull();
	});
});

describe("resend() 对窗口两条的补发口径（批 6B）", () => {
	it("握手期钉住 → 上线后 resend() 补发那一个句柄（钉住意图没有别的来源，不补就静默回自动跟随）", () => {
		const { outbox } = bind("handshaking");
		outbox.windowTargetSet(0xabcdef);
		const late: Sent[] = [];
		outbox.setClient({
			currentState: "online",
			sendKind: (code: number, kindTag: string, body: Record<string, unknown>) => {
				late.push({ code, kind: kindTag, body });
				return late.length;
			},
		} as unknown as SidecarClient);
		outbox.resend();
		const hit = late.find((s) => s.code === MessageType.WindowTargetSet);
		expect(hit).toBeDefined();
		expect(hit!.body).toEqual({ hwnd: 0xabcdef });
	});

	it("补发排在固定序最末（先给配置与形状，最后才指定舞台源）", () => {
		const { outbox, sent } = bind("online");
		outbox.updateConfig({ v: 1 });
		outbox.windowTargetSet(99);
		sent.length = 0;
		outbox.resend();
		expect(sent.map((s) => s.code).slice(-1)[0]).toBe(MessageType.WindowTargetSet);
	});

	it("重复 resend() 只重复写同一个句柄：不另分配槽、不叠加状态（Rust 侧 set_target 是幂等单值写）", () => {
		const { outbox, sent } = bind("online");
		outbox.windowTargetSet(0x55);
		sent.length = 0; // 只看补发，不含上面那一直写帧
		outbox.resend();
		outbox.resend();
		const replays = sent.filter((s) => s.code === MessageType.WindowTargetSet);
		expect(replays).toHaveLength(2);
		expect(replays.every((s) => s.body.hwnd === 0x55)).toBe(true);
		expect(outbox.lastWindowTargetPayload()).toBe(0x55);
	});

	it("从没钉过 ⇒ 不补发（别把出厂默认当成用户意图）", () => {
		const { outbox, sent } = bind("online");
		outbox.resend();
		expect(sent.filter((s) => s.code === MessageType.WindowTargetSet)).toEqual([]);
	});

	it("显式解钉 ⇒ 必须补发 {hwnd:null}：钉住态是 sidecar 的进程级单值，同进程重连不会自己归零", () => {
		// OCR 中危：条件若写成 `lastWindowTarget !== null`，「从没钉过」与「用户点了自动跟随」被
		// 合并成同一档 ⇒ 只有钉住会补发，解钉丢失，重连后 UI 显示自动跟随而舞台还钉着旧窗。
		const { outbox, sent } = bind("online");
		outbox.windowTargetSet(7);
		outbox.windowTargetSet(null);
		sent.length = 0;
		outbox.resend();
		const replays = sent.filter((s) => s.code === MessageType.WindowTargetSet);
		expect(replays).toHaveLength(1);
		expect(replays[0]!.body).toEqual({ hwnd: null });
	});

	it("离线期间改选照样回 true：意图已入槽，重连由 resend() 送达（把 send() 的 false 透出去会让 UI 回滚乐观态）", () => {
		const { outbox, sent } = bind("handshaking");
		expect(outbox.windowTargetSet(0x42)).toBe(true);
		expect(sent).toHaveLength(0); // 握手期确实没落线
		expect(outbox.lastWindowTargetPayload()).toBe(0x42); // 但意图记下了
	});

	it("window.list.req 不进 resend()：列表由用户点「刷新」驱动，补发上个连接的快照只会诱导钉到已消失的窗口", () => {
		const { outbox, sent } = bind("online");
		outbox.windowListReq();
		sent.length = 0;
		outbox.resend();
		expect(sent.filter((s) => s.code === MessageType.WindowListReq)).toEqual([]);
	});
});

/** 合法载荷夹具：负 origin（副屏在主屏左侧）+ 零尺寸 + 空标题/空进程名，都是协议允许的取值。 */
function entry(patch: Record<string, unknown> = {}): Record<string, unknown> {
	return {
		hwnd: 0x1234,
		title: "讲解稿 - Notepad",
		process: "notepad.exe",
		origin: [-1920, 0],
		size: [2560, 1440],
		foreground: true,
		unfit: null,
		...patch,
	};
}

describe("window.list 载荷收口（外部输入在编解码层判死，不 throw）", () => {
	it("正常条目原样收口，含负 origin、零尺寸、空标题（0 尺寸配 unfit 时仍要能列出来）", () => {
		const info = windowListFromPayload({
			windows: [entry(), entry({ hwnd: 9, size: [0, 0], unfit: "zeroClient", foreground: false, title: "", process: "" })],
			foregroundHwnd: 0x1234,
			seq: 7,
		})!;
		expect(info.seq).toBe(7);
		expect(info.windows).toHaveLength(2);
		expect(info.windows[0]!.origin).toEqual([-1920, 0]);
		expect(info.windows[1]).toEqual({
			hwnd: 9,
			title: "",
			process: "",
			origin: [-1920, 0],
			size: [0, 0],
			foreground: false,
			unfit: "zeroClient",
		});
	});

	it("unfit 缺键按「可当选」归一（serde 的 Option 出 \"unfit\":null，旧帧没这键）", () => {
		const e = entry();
		delete e.unfit;
		expect(windowListFromPayload({ windows: [e], foregroundHwnd: 1, seq: 1 })!.windows[0]!.unfit).toBeNull();
	});

	it("句柄判死：<=0、非整数、超过 2^53 都不收（经 JS 会静默变值，钉错窗口比钉不上更难查）", () => {
		for (const bad of [0, -1, 1.5, Number.NaN, 2 ** 53, 2 ** 64]) {
			expect(windowListFromPayload({ windows: [entry({ hwnd: bad })], foregroundHwnd: 1, seq: 1 })).toBeNull();
		}
	});

	it("字段缺失/类型不符一律判死（title、process 可为空串但必须在）", () => {
		const missing = entry();
		delete missing.title;
		const cases: Record<string, unknown>[] = [
			missing,
			entry({ process: 12 }),
			entry({ origin: [-1920] }),
			entry({ origin: [-1920.5, 0] }),
			entry({ size: [-1, 100] }),
			entry({ size: "2560x1440" }),
			entry({ foreground: "true" }),
			42,
			null,
		];
		for (const e of cases) {
			expect(windowListFromPayload({ windows: [e], foregroundHwnd: 1, seq: 1 })).toBeNull();
		}
	});

	it("unfit 取值不认识 ⇒ 整帧判死，不静默归一成「可当选」（那会把不可捕获的窗口摆成可点选）", () => {
		expect(windowListFromPayload({ windows: [entry({ unfit: "minimized" })], foregroundHwnd: 1, seq: 1 })).toBeNull();
		expect(windowListFromPayload({ windows: [entry({ unfit: 0 })], foregroundHwnd: 1, seq: 1 })).toBeNull();
	});

	it("顶层字段：windows 非数组判死；foregroundHwnd 允许 0（取不到前台），负数与不安全值判死；seq 非数归 0", () => {
		expect(windowListFromPayload({ windows: "[]", foregroundHwnd: 1, seq: 1 })).toBeNull();
		expect(windowListFromPayload({ windows: [entry()], seq: 1 })).toBeNull();
		expect(windowListFromPayload({ windows: [entry()], foregroundHwnd: 0, seq: 1 })!.foregroundHwnd).toBe(0);
		expect(windowListFromPayload({ windows: [entry()], foregroundHwnd: -1, seq: 1 })).toBeNull();
		expect(windowListFromPayload({ windows: [entry()], foregroundHwnd: 2 ** 53, seq: 1 })).toBeNull();
		expect(windowListFromPayload({ windows: [entry()], foregroundHwnd: 1, seq: "3" })!.seq).toBe(0);
		expect(windowListFromPayload({ windows: [], foregroundHwnd: 0, seq: 1 })).toEqual({ windows: [], foregroundHwnd: 0, seq: 1 });
	});

	it("判 null 时消费侧保留上一次快照（`supervisor.ts:270-273` 的写入合同：非 null 才落槽）", () => {
		const prev = windowListFromPayload({ windows: [entry()], foregroundHwnd: 0x1234, seq: 1 })!;
		// 与 supervisor 里的分支同形：解析失败 → 既不覆盖槽，也不 emit。
		const apply = (slot: typeof prev, raw: Record<string, unknown>): typeof prev => {
			const next = windowListFromPayload(raw);
			return next ?? slot;
		};
		const dirty = apply(prev, { windows: [entry({ hwnd: 0 })], foregroundHwnd: 1, seq: 2 });
		expect(dirty).toBe(prev);
		expect(dirty.seq).toBe(1);
	});
});

describe("window.invalidated 载荷收口", () => {
	it("三种原因原样取回，并带上权威钉住值 current（真相源 window.rs:90，注意 acquisitionFailed 是 camelCase）", () => {
		for (const reason of ["closed", "minimized", "acquisitionFailed"] as const) {
			expect(windowInvalidatedFromPayload({ hwnd: 0x1234, reason, current: 0 })).toEqual({
				hwnd: 0x1234,
				reason,
				current: 0,
			});
		}
		// current 可为 0（已回退自动跟随），也可为另一个句柄（判定与解除之间用户改选了）。
		expect(windowInvalidatedFromPayload({ hwnd: 0x1234, reason: "closed", current: 0x99 })).toEqual({
			hwnd: 0x1234,
			reason: "closed",
			current: 0x99,
		});
	});

	it("句柄与原因的越界取值一律判死：宁可不提示，也不凭猜发一条「你的演示窗口没了」", () => {
		expect(windowInvalidatedFromPayload({ hwnd: 0, reason: "closed" })).toBeNull();
		expect(windowInvalidatedFromPayload({ hwnd: "12", reason: "closed" })).toBeNull();
		expect(windowInvalidatedFromPayload({ hwnd: 2 ** 53, reason: "closed" })).toBeNull();
		expect(windowInvalidatedFromPayload({ hwnd: 1 })).toBeNull();
		expect(windowInvalidatedFromPayload({ hwnd: 1, reason: "Minimized" })).toBeNull();
		expect(windowInvalidatedFromPayload({ hwnd: 1, reason: "acquisition_failed" })).toBeNull();
		// `current` 缺键或非负判死：缺了就没法把选中态对齐到 sidecar 的权威值（同文件上面的合同）。
		expect(windowInvalidatedFromPayload({ hwnd: 1, reason: "closed" })).toBeNull();
		expect(windowInvalidatedFromPayload({ hwnd: 1, reason: "closed", current: -1 })).toBeNull();
		expect(windowInvalidatedFromPayload({ hwnd: 1, reason: "closed", current: "0" })).toBeNull();
		expect(windowInvalidatedFromPayload({ hwnd: 1, reason: "closed", current: 1.5 })).toBeNull();
	});
});

interface Push {
	channel: string;
	payload: unknown;
}

const pushes: Push[] = [];
const logs: string[] = [];

/** 只装窗口这几个面的 supervisor fake；`requestWindowList`/`setWindowTarget` 的返回值按用例改。 */
function fakeSupervisor(over: Partial<SidecarSupervisor> = {}): SidecarSupervisor {
	return {
		getSnapshot: () => ({
			status: "online",
			detail: "",
			capabilities: null,
			appVersion: "0",
			windowsEdition: null,
			degraded: [],
			scriptStatus: null,
			windowList: null,
			windowInvalidated: null,
			windowTarget: null,
		}),
		requestWindowList: vi.fn(() => true),
		setWindowTarget: vi.fn(() => true),
		...over,
	} as unknown as SidecarSupervisor;
}

beforeEach(() => {
	pushes.length = 0;
	logs.length = 0;
	appState.windows = {
		applySettings: () => {},
		broadcast: (channel: string, payload: unknown) => {
			pushes.push({ channel, payload });
		},
	} as unknown as WindowsManager;
	appState.sidecar = fakeSupervisor();
});

describe("state.ts 转发与快照（批 6B）", () => {
	it("window.list → 专用通道 + 状态快照两条路都给（先打开的页面实时刷，后打开的从快照补）", () => {
		const list = windowListFromPayload({ windows: [entry()], foregroundHwnd: 0x1234, seq: 3 })!;
		onWindowList(list);
		expect(pushes.map((p) => p.channel)).toEqual([IPC_CHANNELS.windowListChanged, IPC_CHANNELS.stateChanged]);
		expect(pushes[0]!.payload).toEqual(list);
	});

	it("window.invalidated → 推 hwnd/reason，state 层不写日志（标题不落是红线，本层连 process 也不打）", () => {
		const log = vi.spyOn(console, "log").mockImplementation((...a: unknown[]) => logs.push(String(a.join(" "))));
		const warn = vi.spyOn(console, "warn").mockImplementation((...a: unknown[]) => logs.push(String(a.join(" "))));
		onWindowInvalidated({ hwnd: 0x1234, reason: "acquisitionFailed", current: 0 });
		expect(pushes.map((p) => p.channel)).toEqual([IPC_CHANNELS.windowInvalidated, IPC_CHANNELS.stateChanged]);
		expect(logs).toEqual([]);
		log.mockRestore();
		warn.mockRestore();
	});

	it("sidecar 没起来时快照的三个窗口字段都是 null（不是空数组——空数组会被读成「对面说没有窗口」）", () => {
		appState.sidecar = null;
		const snap = buildIpcDeps().getSidecar();
		expect(snap.windowList).toBeNull();
		expect(snap.windowInvalidated).toBeNull();
		expect(snap.windowTarget).toBeNull();
	});
});

describe("两条 invoke 的回话口径（ipcDeps）", () => {
	it("supervisor 不存在 → sidecar not started，不去碰闸门", () => {
		appState.sidecar = null;
		const deps = buildIpcDeps();
		expect(deps.requestWindowList()).toEqual({ ok: false, error: "sidecar not started" });
		expect(deps.setWindowTarget(12)).toEqual({ ok: false, error: "sidecar not started" });
	});

	it("枚举请求未 online 就回错且不落帧：请求不进 resend()，拿着 ok 干等的体验比报错差", () => {
		const requestWindowList = vi.fn(() => true);
		appState.sidecar = fakeSupervisor({
			requestWindowList,
			getSnapshot: () =>
				({
					status: "handshaking",
					windowList: null,
					windowInvalidated: null,
					windowTarget: null,
				}) as unknown as ReturnType<SidecarSupervisor["getSnapshot"]>,
		});
		expect(buildIpcDeps().requestWindowList()).toEqual({ ok: false, error: "sidecar offline" });
		expect(requestWindowList).not.toHaveBeenCalled();
	});

	it("钉住不要求 online：意图先落 Outbox 槽，上线后由 resend() 送达，所以离线也该回 ok", () => {
		const setWindowTarget = vi.fn(() => true);
		appState.sidecar = fakeSupervisor({
			setWindowTarget,
			getSnapshot: () =>
				({
					status: "offline",
					windowList: null,
					windowInvalidated: null,
					windowTarget: 0x1234,
				}) as unknown as ReturnType<SidecarSupervisor["getSnapshot"]>,
		});
		expect(buildIpcDeps().setWindowTarget(0x1234)).toEqual({ ok: true });
		expect(setWindowTarget).toHaveBeenCalledWith(0x1234);
	});

	it("闸门没过（老 sidecar）→ ok:false + 说明能力缺位的文案，设置页据此提示而不是静默", () => {
		appState.sidecar = fakeSupervisor({ requestWindowList: () => false, setWindowTarget: () => false });
		const deps = buildIpcDeps();
		expect(deps.requestWindowList()).toEqual({ ok: false, error: "sidecar has no windowTarget capability" });
		expect(deps.setWindowTarget(null)).toEqual({ ok: false, error: "sidecar has no windowTarget capability" });
	});
});
