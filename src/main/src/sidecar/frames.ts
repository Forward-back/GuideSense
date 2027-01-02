/**
 * 帧编解码：14 字节小端帧头 + payload（§9.2 / S-7 spike 实测）。
 *
 * ⚠ 本文件 MessageType 是 TS 侧唯一枚举处，必须与
 *   native/crates/gs-protocol/src/{kind.rs(MsgKind::code),consts.rs} 逐值一致：
 *   0x01..=0x15 上行（Electron → sidecar），0x80..=0x8D 下行（sidecar → Electron）。
 *   漂移由 scripts/check-protocol.mjs 与 tests/integration/sidecar.test.ts 拦截。
 *   新增消息只允许在既有表追加编码值，已分配值永不复用（线兼容）。
 *
 * 帧头布局（小端！与 native codec.rs 的 from_le_bytes 对齐）：
 *   [0..2) magic 'G'(0x47) 'S'(0x53) | [2] version u8 | [3] type u8
 *   [4..6) flags u16 LE | [6..10) seq u32 LE | [10..14) payloadLen u32 LE
 *
 * // 临时：协议类型由 native 生成后收敛到 src/shared/protocol/generated（ts-rs 已产出，
 * // 但本表是手写的“码表镜像”，生成物只有消息名联合，没有数值，故数值仍单源在此注释处）。
 */

import { HEADER_BYTES, MAX_PAYLOAD_BYTES, PROTOCOL_MAGIC, PROTOCOL_VERSION } from "@guidesense/shared";
import type { ScriptState, WindowInvalidReason, WindowUnfitReason } from "@guidesense/shared";

/** 帧头 type 字节码表（键 = camel 名，值 = native MsgKind::code()）。 */
export const MessageType = {
	Hello: 0x01,
	ConfigUpdate: 0x02,
	MasterSet: 0x03,
	MagnifierSet: 0x04,
	FxSet: 0x05,
	ZoomEnabledSet: 0x06,
	ZoomReset: 0x07,
	FxStyleParams: 0x08,
	AnnotationAddAnchor: 0x09,
	AnnotationReleaseAnchor: 0x0a,
	AnnotationRestoreAnchor: 0x0b,
	AnnotationClear: 0x0c,
	SessionEnd: 0x0d,
	AnnotationRenderSync: 0x0e,
	InputTextFocusSet: 0x0f,
	WindowsRegister: 0x10,
	Shutdown: 0x11,
	ShapeSet: 0x12,
	/** 批 5C C3：用户特效脚本装载（`script.set`，kind.rs:101）。正文只走这条，不进 config.update。 */
	ScriptSet: 0x13,
	/** 批 6B：请求列出可当选为舞台的顶层窗口（`window.list.req`，kind.rs:108）。载荷恒为 `{}`，
	 *  应答走下行 `window.list`（0x8C）——按需快照，不是每拍。 */
	WindowListReq: 0x14,
	/** 批 6B：钉住/解除钉住演示窗口（`window.target.set`，kind.rs:109）。`hwnd:null` = 回自动跟随前台。 */
	WindowTargetSet: 0x15,
	HelloAck: 0x80,
	InputShortcut: 0x81,
	InputPassthrough: 0x82,
	ZoomState: 0x83,
	ViewFrame: 0x84,
	AnchorCreated: 0x85,
	AnchorUpdate: 0x86,
	Degrade: 0x87,
	Health: 0x88,
	Fatal: 0x89,
	FxSpotShown: 0x8a,
	/** 批 5C C3：脚本装载结果边沿（`script.status`，kind.rs:113；只在边沿推，非每拍）。 */
	ScriptStatus: 0x8b,
	/** 批 6B：候选窗口快照（`window.list`，kind.rs:124）。按 Z 序自上而下，条数有上限。 */
	WindowList: 0x8c,
	/** 批 6B：钉住的目标已失效、sidecar 已自行回退自动跟随（`window.invalidated`，kind.rs:125）。 */
	WindowInvalidated: 0x8d,
} as const;
export type MessageTypeId = (typeof MessageType)[keyof typeof MessageType];

/** 帧头 flags bit0：可被同类更新帧顶掉（热路径 drop-stale-keep-latest，§9.2）。 */
export const FLAG_LATEST_ONLY = 0x0001;
/** 帧头 flags bit1：本帧是应答，seq 为关联 id（health.replyTo 用它匹配请求帧的 seq）。 */
export const FLAG_REPLY = 0x0002;

/** type 字节 → §9.3 点号消息名（kind.rs wire_name() 的逐行镜像；tests 断言双向一致）。 */
const WIRE_NAMES: Readonly<Record<number, string>> = {
	0x01: "hello",
	0x02: "config.update",
	0x03: "master.set",
	0x04: "magnifier.set",
	0x05: "fx.set",
	0x06: "zoom.enabled.set",
	0x07: "zoom.reset",
	0x08: "fx.style.params",
	0x09: "annotation.addAnchor",
	0x0a: "annotation.releaseAnchor",
	0x0b: "annotation.restoreAnchor",
	0x0c: "annotation.clear",
	0x0d: "session.end",
	0x0e: "annotation.render.sync",
	0x0f: "input.textFocus.set",
	0x10: "windows.register",
	0x11: "shutdown",
	0x12: "shape.set",
	0x13: "script.set",
	0x14: "window.list.req",
	0x15: "window.target.set",
	0x80: "hello_ack",
	0x81: "input.shortcut",
	0x82: "input.passthrough",
	0x83: "zoom.state",
	0x84: "view.frame",
	0x85: "anchor.created",
	0x86: "anchor.update",
	0x87: "degrade",
	0x88: "health",
	0x89: "fatal",
	0x8a: "fx.spot.shown",
	0x8b: "script.status",
	0x8c: "window.list",
	0x8d: "window.invalidated",
};
export function wireName(code: number): string | undefined {
	return WIRE_NAMES[code];
}

/** 帧头字段偏移（供测试引用）。 */
export const HEADER_OFFSETS = {
	magic: 0,
	version: 2,
	type: 3,
	flags: 4,
	seq: 6,
	payloadLen: 10,
} as const;

export type FrameErrorCode = "bad-magic" | "bad-version" | "oversize";

export class FrameCodecError extends Error {
	readonly code: FrameErrorCode;
	constructor(code: FrameErrorCode, message: string) {
		super(message);
		this.name = "FrameCodecError";
		this.code = code;
	}
}

export interface Frame {
	type: number;
	flags: number;
	seq: number;
	payload: Buffer;
}

/** 编码单帧。payload 超 MAX_PAYLOAD_BYTES 直接抛错（分配前拒绝，§9.2 oversize 规则）。 */
export function encodeFrame(type: number, seq: number, payload: Buffer, flags = 0): Buffer {
	if (payload.length > MAX_PAYLOAD_BYTES) {
		throw new FrameCodecError("oversize", `payload ${payload.length} > ${MAX_PAYLOAD_BYTES}`);
	}
	if (!Number.isInteger(seq) || seq < 0 || seq > 0xffffffff) {
		throw new RangeError(`seq must be u32, got ${seq}`);
	}
	const buf = Buffer.alloc(HEADER_BYTES + payload.length);
	writeHeader(buf, 0, type, flags, seq, payload.length);
	payload.copy(buf, HEADER_BYTES);
	return buf;
}

function writeHeader(buf: Buffer, off: number, type: number, flags: number, seq: number, payloadLen: number): void {
	buf.write(PROTOCOL_MAGIC, off + HEADER_OFFSETS.magic, "latin1");
	buf.writeUInt8(PROTOCOL_VERSION, off + HEADER_OFFSETS.version);
	buf.writeUInt8(type, off + HEADER_OFFSETS.type);
	buf.writeUInt16LE(flags, off + HEADER_OFFSETS.flags);
	buf.writeUInt32LE(seq, off + HEADER_OFFSETS.seq);
	buf.writeUInt32LE(payloadLen, off + HEADER_OFFSETS.payloadLen);
}

/**
 * 流式阅读器：named pipe 是字节流，chunk 边界与帧边界无关。
 * feed() 返回本次可完整解出的所有帧；魔数/版本/超限 → 抛 FrameCodecError（连接即废，不猜偏移重同步）。
 * 超限在拿到完整 payload 前就抛（先验长度再收体，与 native read_exact 前的守卫一致）。
 */
export class FrameReader {
	private buf: Buffer = Buffer.alloc(0);

	feed(chunk: Buffer): Frame[] {
		this.buf = this.buf.length === 0 ? Buffer.from(chunk) : Buffer.concat([this.buf, chunk]);
		const frames: Frame[] = [];
		for (;;) {
			if (this.buf.length < HEADER_BYTES) break;
			if (
				this.buf[HEADER_OFFSETS.magic] !== PROTOCOL_MAGIC.charCodeAt(0) ||
				this.buf[HEADER_OFFSETS.magic + 1] !== PROTOCOL_MAGIC.charCodeAt(1)
			) {
				throw new FrameCodecError("bad-magic", `magic bytes ${this.buf.subarray(0, 2).toString("hex")}`);
			}
			const version = this.buf[HEADER_OFFSETS.version];
			if (version !== PROTOCOL_VERSION) {
				throw new FrameCodecError("bad-version", `version ${version} != ${PROTOCOL_VERSION}`);
			}
			const payloadLen = this.buf.readUInt32LE(HEADER_OFFSETS.payloadLen);
			if (payloadLen > MAX_PAYLOAD_BYTES) {
				throw new FrameCodecError("oversize", `payloadLen ${payloadLen} > ${MAX_PAYLOAD_BYTES}`);
			}
			const total = HEADER_BYTES + payloadLen;
			if (this.buf.length < total) break; // 半帧：留在缓冲里等下一个 chunk
			frames.push({
				type: this.buf.readUInt8(HEADER_OFFSETS.type),
				flags: this.buf.readUInt16LE(HEADER_OFFSETS.flags),
				seq: this.buf.readUInt32LE(HEADER_OFFSETS.seq),
				payload: this.buf.subarray(HEADER_BYTES, total),
			});
			this.buf = this.buf.subarray(total);
		}
		return frames;
	}

	/** 缓冲中已接收未成帧的字节数（诊断用）。 */
	get pending(): number {
		return this.buf.length;
	}
}

/** 一次性解码（测试便捷入口；流式场景用 FrameReader）。 */
export function decodeFrames(buf: Buffer): Frame[] {
	return new FrameReader().feed(buf);
}

/** 帧头 seq 为 u32，回绕由调用方 modulo。 */
export function nextSeq(prev: number): number {
	return (prev + 1) % 0x100000000;
}

/**
 * 读取 `input.shortcut` 的载荷（批 3）。帧体是 JSON 解析出来的外部输入、没有类型保证，
 * 所以在编解码层就收口成强类型，不让 `unknown` 渗进事件层：
 * `action` 非字符串 ⇒ null（协议漂移时宁可不触发快捷键，也不猜动作）；
 * `pressed` 缺省 ⇒ false（抬起不会凭空触发一次语义动作）。
 */
export function shortcutFromPayload(msg: Record<string, unknown>): { action: string; pressed: boolean } | null {
	const { action, pressed } = msg as { action?: unknown; pressed?: unknown };
	if (typeof action !== "string") return null;
	return { action, pressed: pressed === true };
}

/**
 * 读取 `fx.spot.shown` 的载荷（批 5C C2.5）。口径与 `shortcutFromPayload` 一致：帧体是从管道
 * 解出来的外部输入，在编解码层就收口成强类型，不让 `unknown` 渗进事件层。
 * `shown` 非布尔 ⇒ `null`——协议漂移时宁可不重排层序，也不能凭缺字段猜出一条**灭沿**
 * （猜成灭会把还没跑的兜底重排撤掉，反而比不发更糟）；`gen` 非有限数 ⇒ 0（代际只用于去重）。
 */
export function spotShownFromPayload(
	msg: Record<string, unknown>,
): { shown: boolean; gen: number } | null {
	const { shown, gen } = msg as { shown?: unknown; gen?: unknown };
	if (typeof shown !== "boolean") return null;
	return { shown, gen: typeof gen === "number" && Number.isFinite(gen) ? gen : 0 };
}

/** `script.status` 的三态（真相源 `native/crates/gs-protocol/src/script.rs:35` 的 `ScriptState`，
 *  生成物 `src/shared/src/protocol/generated/ScriptState.ts`，经 `@guidesense/shared` 再导出，
 *  本文件只引用不派生：Rust 侧增删变体时生成物变化会在这里变成编译错误，而不是运行时静默丢帧
 *  （OCR 批 5C C3 低危）。**没有** idle/ok：「恢复内置」sidecar 不回帧（`fxloop.rs` 只丢引擎并清
 *  边沿记忆），未启用态由设置页自述。 */
export const SCRIPT_STATES: readonly ScriptState[] = ["running", "rejected", "disabled"];
export type { ScriptState };

/** `reason` 送进 IPC 前的防御性上限。sidecar 已按 `SCRIPT_REASON_MAX_CHARS`=200 char 截
 *  （script.rs:19/`clamp_reason`），这里取 2×：只防旧进程或漂移把整份脚本顶进渲染层，
 *  不做二次语义处理——**`reason` 可能含源码片段，一律不得落运行日志**（script.rs:7）。 */
const SCRIPT_REASON_IPC_MAX = 400;

/**
 * 读取 `script.status` 的载荷（批 5C C3）。口径同 `spotShownFromPayload`：帧体是从管道解出来的
 * 外部输入，在编解码层收口成强类型，不让 `unknown` 渗进事件层。
 * `state` 不在三态之内 ⇒ `null`（协议漂移时宁可什么都不显示，也不能猜成 `running` 骗用户「脚本生效了」）。
 */
export function scriptStatusFromPayload(
	msg: Record<string, unknown>,
): { state: ScriptState; gen: number; reason: string | null } | null {
	const { state, gen, reason } = msg as { state?: unknown; gen?: unknown; reason?: unknown };
	if (typeof state !== "string" || !(SCRIPT_STATES as readonly string[]).includes(state)) return null;
	let text: string | null = null;
	if (typeof reason === "string" && reason.length > 0) {
		// 按**码点**截：`slice` 切 UTF-16 码元，400 恰好落在代理对中间（脚本回显的 emoji /
		// 补充平面汉字）就会留下半个代理项，渲染层显示成替换字符。sidecar 侧也是按 char 截的
		// （`clamp_reason`），两边口径一致（OCR 批 5C C3 低危）。
		const cps = Array.from(reason);
		text = cps.length > SCRIPT_REASON_IPC_MAX ? `${cps.slice(0, SCRIPT_REASON_IPC_MAX).join("")}…` : reason;
	}
	return { state: state as ScriptState, gen: typeof gen === "number" && Number.isFinite(gen) ? gen : 0, reason: text };
}

/** `window.invalidated` 的三种失效原因（真相源 `native/crates/gs-protocol/src/window.rs:90`，
 *  生成物 `WindowInvalidReason.ts` 经 `@guidesense/shared` 再导出）。引用生成物而不是手抄串，
 *  口径同上面的 `SCRIPT_STATES`：Rust 侧改变体时这里编译报错，不会静默丢帧。 */
export const WINDOW_INVALID_REASONS: readonly WindowInvalidReason[] = ["closed", "minimized", "acquisitionFailed"];
export type { WindowInvalidReason };

/** 窗口「列出但不可当选」的原因：类型取自生成物（真相源
 *  `native/crates/gs-protocol/src/window.rs:65` 的 `WindowUnfitReason`，serde camelCase，
 *  `src/shared/src/protocol/generated/WindowUnfitReason.ts`）。下面的数组是它的**运行时**副本——
 *  联合类型在运行时不存在，收口外部载荷时要靠它判成员（同上面 `SCRIPT_STATES` 的口径）。 */
export const WINDOW_UNFIT_REASONS: readonly WindowUnfitReason[] = ["notCapturable", "zeroClient"];

/** `window.list` 的条目数上限，镜像 `native/crates/gs-win/src/windowlist.rs:50` 的
 *  `WINDOW_LIST_MAX`（Rust 侧枚举到条数即停，正常永不超出）。这里当**可信度**判据用：
 *  超出即说明对面不是我们认识的枚举器（协议漂移或伪造），整帧判不可信，不做静默截断。 */
export const WINDOW_LIST_MAX = 32;

/** 收口后的 `window.list` 单条目（形状镜像生成物 `WindowListEntry.ts`）。
 *  ⚠ `title` 属屏幕内容范畴（ADR-0009 补充 6）：只送渲染层显示，**不得进运行日志**；
 *  `process` 是进程文件名，可落日志。 */
export interface WindowListEntryInfo {
	hwnd: number;
	title: string;
	process: string;
	/** 客户区左上角，物理像素，**可为负**（副屏在主屏左侧，`window.rs:19`）。 */
	origin: [number, number];
	/** 客户区尺寸，物理像素，非负整数；0 合法（`unfit:"zeroClient"` 的条目就长这样）。 */
	size: [number, number];
	foreground: boolean;
	/** 非 `null` = 列出但不可当选，渲染层据此置灰并显示原因（ADR-0009 决策 3）。 */
	unfit: WindowUnfitReason | null;
}

/** 收口后的 `window.list` 快照（形状镜像生成物 `WindowList.ts`）。 */
export interface WindowListInfo {
	windows: WindowListEntryInfo[];
	/** 自动模式正在跟随的前台窗口；`0` = 取不到前台（`window.rs:35`）。 */
	foregroundHwnd: number;
	/** 快照序号，语义同 `annotation.render.sync.seq`：乱序到达的旧快照由消费侧丢弃。 */
	seq: number;
}

/** 收口后的 `window.invalidated`（批 6B）：sidecar 已判出钉住目标失效并自行回退自动跟随。
 *  形状镜像生成物 `WindowInvalidated.ts`。`hwnd` 是失效那个句柄（供 UI 对回列表条目），
 *  **不带标题**——协议就没发（`window.rs:82`），所以这条载荷天然可以整份落日志。
 *  `current` 是 sidecar 发完本事件后的**权威钉住值**（0 = 自动跟随）：判定走 CAS，若在判定与
 *  解除之间用户改选了别的窗口，本次解除会落空 ⇒ `current` 回到那个新句柄，UI 此时不该清选中态。 */
export interface WindowInvalidatedInfo {
	hwnd: number;
	reason: WindowInvalidReason;
	current: number;
}

/** 坐标对收口：Rust 侧是 `(i32,i32)` / `(u32,u32)`，所以必须是**两个整数**。
 *  `allowNegative=false` 用于 `size`（尺寸不可能为负）。形状不符返回 `null` 交给调用方整帧判死。 */
function coordPairFromValue(value: unknown, allowNegative: boolean): [number, number] | null {
	if (!Array.isArray(value) || value.length !== 2) return null;
	const [a, b] = value as [unknown, unknown];
	if (typeof a !== "number" || typeof b !== "number") return null;
	if (!Number.isInteger(a) || !Number.isInteger(b)) return null;
	if (!allowNegative && (a < 0 || b < 0)) return null;
	return [a, b];
}

/** `window.list` 单条目收口。句柄判据：必须是**安全整数**且 `> 0`——协议里 `hwnd` 是 u64，
 *  超出 2^53 的值经 JS 会静默变值（`window.rs:17`），拿它去钉住会钉错窗口，宁可不收。 */
function windowEntryFromValue(value: unknown): WindowListEntryInfo | null {
	if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
	const e = value as Record<string, unknown>;
	if (typeof e.hwnd !== "number" || !Number.isSafeInteger(e.hwnd) || e.hwnd <= 0) return null;
	// 标题与进程名可为**空串**（无标题窗口仍列出；进程名取不到时给空串，`window.rs:46/49`），
	// 但字段本身必须在且是字符串——缺字段说明载荷漂移，不能拿 `undefined` 去渲染。
	if (typeof e.title !== "string" || typeof e.process !== "string") return null;
	const origin = coordPairFromValue(e.origin, true);
	const size = coordPairFromValue(e.size, false);
	if (!origin || !size) return null;
	if (typeof e.foreground !== "boolean") return null;
	// `unfit` 缺键/显式 null 都按「可当选」处理（serde 对 `Option` 出 `"unfit":null`）；
	// 但**认不出的取值判整帧不可信**——静默归一成 null 会把一个不可捕获的窗口摆成可点选，
	// 用户点下去只会换来一次 `acquisitionFailed`。
	if (e.unfit === undefined || e.unfit === null) {
		return { hwnd: e.hwnd, title: e.title, process: e.process, origin, size, foreground: e.foreground, unfit: null };
	}
	if (typeof e.unfit !== "string" || !(WINDOW_UNFIT_REASONS as readonly string[]).includes(e.unfit)) return null;
	return { hwnd: e.hwnd, title: e.title, process: e.process, origin, size, foreground: e.foreground, unfit: e.unfit as WindowUnfitReason };
}

/**
 * 读取 `window.list` 的载荷（批 6B）。口径同 `scriptStatusFromPayload`：帧体是从管道解出来的
 * 外部输入，在编解码层收口成强类型，不让 `unknown` 渗进事件层。
 * 判死（返回 `null`，绝不 throw）：`windows` 非数组 / 条目数超 `WINDOW_LIST_MAX` /
 * 任一条目字段缺失或类型不符 / `hwnd<=0` 或超过 2^53 / `origin`、`size` 非整数对 / `size` 为负 /
 * `foregroundHwnd` 非安全整数 / `unfit` 取值不认识。
 * **整帧作废而不丢单条**：设置页要按这份列表决定钉住哪个 HWND，缺一条只是看不全，
 * 而半收口的列表会让人钉到一个「对面根本没报过」的句柄上。
 */
export function windowListFromPayload(msg: Record<string, unknown>): WindowListInfo | null {
	const { windows, foregroundHwnd } = msg as { windows?: unknown; foregroundHwnd?: unknown };
	if (!Array.isArray(windows) || windows.length > WINDOW_LIST_MAX) return null;
	const entries: WindowListEntryInfo[] = [];
	for (const raw of windows) {
		const entry = windowEntryFromValue(raw);
		if (!entry) return null;
		entries.push(entry);
	}
	// `foregroundHwnd` 允许 0（取不到前台，`window.rs:35`），但不允许负数与不安全值。
	if (typeof foregroundHwnd !== "number" || !Number.isSafeInteger(foregroundHwnd) || foregroundHwnd < 0) return null;
	const { seq } = msg as { seq?: unknown };
	return { windows: entries, foregroundHwnd, seq: typeof seq === "number" && Number.isFinite(seq) ? seq : 0 };
}

/**
 * 读取 `window.invalidated` 的载荷（批 6B）。口径同上，收口在编解码层。
 * `hwnd` 非正安全整数 ⇒ `null`；`reason` 不在三值之内 ⇒ `null`（协议漂移时宁可什么都不提示，
 * 也不能凭猜给出一条「你的演示窗口没了」的文案）。
 */
export function windowInvalidatedFromPayload(
	msg: Record<string, unknown>,
): WindowInvalidatedInfo | null {
	const { hwnd, reason, current } = msg as { hwnd?: unknown; reason?: unknown; current?: unknown };
	if (typeof hwnd !== "number" || !Number.isSafeInteger(hwnd) || hwnd <= 0) return null;
	if (typeof reason !== "string" || !(WINDOW_INVALID_REASONS as readonly string[]).includes(reason)) return null;
	// `current` 可为 0（自动跟随），故只要求「非负安全整数」，不能复用条目的 `> 0` 判据。
	if (typeof current !== "number" || !Number.isSafeInteger(current) || current < 0) return null;
	return { hwnd, reason: reason as WindowInvalidReason, current };
}
