/**
 * 帧编解码测试：断言的是与 native/crates/gs-protocol 共享的线格式事实。
 * 任何改动都必须同步 native 侧 codec/consts，否则此测试与 cargo test 两边见。
 */

import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { HEADER_BYTES, MAX_PAYLOAD_BYTES } from "@guidesense/shared";
import {
	FLAG_REPLY,
	FrameCodecError,
	FrameReader,
	MessageType,
	SCRIPT_STATES,
	decodeFrames,
	encodeFrame,
	nextSeq,
	wireName,
	scriptStatusFromPayload,
	spotShownFromPayload,
} from "../src/sidecar/frames.js";

describe("帧头布局（§9.2，小端）", () => {
	it("byte-for-byte：magic/version/type/flags/seq/payloadLen 偏移与编码", () => {
		const payload = Buffer.from([0xaa, 0xbb]);
		const buf = encodeFrame(MessageType.ConfigUpdate, 7, payload, FLAG_REPLY);
		expect(buf.length).toBe(HEADER_BYTES + 2);
		expect(buf[0]).toBe(0x47); // 'G'
		expect(buf[1]).toBe(0x53); // 'S'
		expect(buf[2]).toBe(1); // version
		expect(buf[3]).toBe(0x02); // config.update
		expect(buf.readUInt16LE(4)).toBe(FLAG_REPLY); // flags LE
		expect(buf[5]).toBe(0x00);
		expect(buf.readUInt32LE(6)).toBe(7); // seq LE
		expect(buf.readUInt32LE(10)).toBe(2); // payloadLen LE
		expect(buf.subarray(14)).toEqual(payload);
	});

	it("encode→decode 往返保持 type/flags/seq/payload", () => {
		const f = decodeFrames(encodeFrame(MessageType.Health, 0xffffffff, Buffer.from("hi"), 0x0001))[0]!;
		expect(f).toMatchObject({ type: MessageType.Health, flags: 0x0001, seq: 0xffffffff });
		expect(f.payload.toString()).toBe("hi");
	});
});

describe("kind 码表（镜像 native kind.rs）", () => {
	it("上行 0x01..0x13、下行 0x80..0x8B，值唯一", () => {
		const codes = Object.values(MessageType);
		// 批 5C C3：+script.set(0x13) / +script.status(0x8b)
		expect(new Set(codes).size).toBe(31);
		expect(codes.filter((c) => c >= 0x01 && c <= 0x12).length).toBe(18);
		expect(codes.filter((c) => c >= 0x80).length).toBe(12);
	});

	it("wireName 点号消息名与 §9.3 表格抽查一致，未分配值为 undefined", () => {
		expect(wireName(0x01)).toBe("hello");
		expect(wireName(0x02)).toBe("config.update");
		expect(wireName(0x0e)).toBe("annotation.render.sync");
		expect(wireName(0x0f)).toBe("input.textFocus.set");
		expect(wireName(0x11)).toBe("shutdown");
		expect(wireName(0x12)).toBe("shape.set");
		// 批 5C C3：用户特效脚本的专用消息（不搭 config.update，理由见 script.rs:3-8）
		expect(MessageType.ScriptSet).toBe(0x13);
		expect(wireName(0x13)).toBe("script.set");
		expect(wireName(0x80)).toBe("hello_ack");
		expect(wireName(0x84)).toBe("view.frame");
		expect(wireName(0x88)).toBe("health");
		// 批 5C C2.5：特效线程的聚光上屏/下屏事件（主进程据此重排置顶带）
		expect(wireName(0x8a)).toBe("fx.spot.shown");
		expect(MessageType.ScriptStatus).toBe(0x8b);
		expect(wireName(0x8b)).toBe("script.status");
		expect(wireName(0x00)).toBeUndefined();
		expect(wireName(0x40)).toBeUndefined();
		expect(wireName(0xfe)).toBeUndefined();
	});
});

describe("FrameReader 流式重组", () => {
	it("多个完整帧在一个 chunk 内一次解出", () => {
		const a = encodeFrame(MessageType.MasterSet, 0, Buffer.from('{"a":1}'));
		const b = encodeFrame(MessageType.Health, 1, Buffer.from('{"b":2}'));
		const c = encodeFrame(MessageType.Fatal, 2, Buffer.alloc(0));
		const frames = decodeFrames(Buffer.concat([a, b, c]));
		expect(frames.length).toBe(3);
		expect(frames.map((f) => f.type)).toEqual([0x03, 0x88, 0x89]);
		expect(frames[2]!.payload.length).toBe(0);
	});

	it("跨 chunk 逐字节喂入仍能按帧边界重组（管道是字节流）", () => {
		const wire = Buffer.concat([
			encodeFrame(MessageType.ConfigUpdate, 10, Buffer.from("payload-one")),
			encodeFrame(MessageType.WindowsRegister, 11, Buffer.from("{}")),
		]);
		const reader = new FrameReader();
		const got = [];
		for (let i = 0; i < wire.length; i++) got.push(...reader.feed(wire.subarray(i, i + 1)));
		expect(got.length).toBe(2);
		expect(got[0]!.payload.toString()).toBe("payload-one");
		expect(got[1]!.type).toBe(MessageType.WindowsRegister);
		expect(reader.pending).toBe(0);
	});

	it("半帧停在缓冲，凑齐后吐出", () => {
		const full = encodeFrame(MessageType.Hello, 1, Buffer.from("xxxxxxxxxx"));
		const reader = new FrameReader();
		expect(reader.feed(full.subarray(0, 12))).toEqual([]); // 头还没齐
		expect(reader.pending).toBe(12);
		expect(reader.feed(full.subarray(12))).toHaveLength(1);
	});
});

describe("守卫", () => {
	it("payloadLen 超限：拿到头部即拒绝，不等收满 body（§9.2 分配前拒绝）", () => {
		const header = Buffer.alloc(HEADER_BYTES);
		header.write("GS", 0, "latin1");
		header.writeUInt8(1, 2);
		header.writeUInt8(MessageType.ViewFrame, 3);
		header.writeUInt32LE(MAX_PAYLOAD_BYTES + 1, 10);
		let err: unknown;
		try {
			new FrameReader().feed(header);
		} catch (e) {
			err = e;
		}
		expect(err).toBeInstanceOf(FrameCodecError);
		expect((err as FrameCodecError).code).toBe("oversize");
	});

	it("发送侧同样拒绝超限 payload（抛 FrameCodecError code=oversize）", () => {
		const big = Buffer.alloc(MAX_PAYLOAD_BYTES + 1);
		let err: unknown;
		try {
			encodeFrame(MessageType.ViewFrame, 0, big);
		} catch (e) {
			err = e;
		}
		expect(err).toBeInstanceOf(FrameCodecError);
		expect((err as FrameCodecError).code).toBe("oversize");
	});

	it("magic / version 不符 → bad-magic / bad-version", () => {
		const badMagic = Buffer.from(encodeFrame(MessageType.Hello, 0, Buffer.from("x")));
		badMagic[1] = 0x54; // 'T'
		expect(() => decodeFrames(badMagic)).toThrowError(/magic/);
		const badVersion = Buffer.from(encodeFrame(MessageType.Hello, 0, Buffer.from("x")));
		badVersion[2] = 2;
		let err: unknown;
		try {
			decodeFrames(badVersion);
		} catch (e) {
			err = e;
		}
		expect((err as FrameCodecError).code).toBe("bad-version");
	});

	it("seq u32 回绕", () => {
		expect(nextSeq(0xffffffff)).toBe(0);
		expect(nextSeq(0)).toBe(1);
	});
});

/**
 * 跨语言镜像守卫（批 5C C1，OCR low 10）。
 * `src/main/src/sidecar/types.ts` 的 `ShapeSpecBody.kind` 是**手写**镜像 Rust 枚举，
 * 漂移不会报错，只会在运行时表现为 `InvalidJson`（与 `MsgKind` 数值漂移同类风险）。
 * 这里拿生成物当真相源比对字面量集合：改 Rust 枚举后跑 `gen:protocol`，本测即红。
 */
describe("形状枚举的 Rust 真相源与 TS 手写镜像一致", () => {
	const repoRoot = path.resolve(fileURLToPath(import.meta.url), "../../../..");
	const generated = readFileSync(
		path.join(repoRoot, "src/shared/src/protocol/generated/ShapeKind.ts"),
		"utf8",
	);
	const mirrorSrc = readFileSync(path.join(repoRoot, "src/main/src/sidecar/types.ts"), "utf8");

	function literals(union: string): string[] {
		return [...new Set((union.match(/"[^"]+"/g) ?? []).map((s) => s.slice(1, -1)))].sort();
	}

	it("ShapeKind 生成物与 ShapeSpecBody.kind 字面量集合相等", () => {
		const gen = generated.match(/export type ShapeKind\s*=\s*([^;]+);/);
		expect(gen, "生成物里找不到 ShapeKind 联合，检查 gen:protocol 是否跑过").not.toBeNull();
		// 只取 ShapeSpecBody 这一块，别撞上标注的 `kind`（rect|ellipse|arrow|polyline）。
		const iface = mirrorSrc.match(/export type ShapeSpecBody = \{[\s\S]*?\n\}/);
		expect(iface, "types.ts 里找不到 ShapeSpecBody").not.toBeNull();
		const mirror = iface![0].match(/kind:\s*([^;]+);/);
		expect(mirror, "ShapeSpecBody 里没有 kind 联合").not.toBeNull();
		expect(literals(mirror![1])).toEqual(literals(gen![1]));
		expect(literals(gen![1])).toEqual([
			"circle",
			"ellipse",
			"heart",
			"polygon",
			"rect",
			"roundRect",
			"star",
		]);
	});
});

/**
 * `fx.spot.shown` 载荷解析（批 5C C2.5，OCR 高危 1）。协议字段是 `{shown, gen: u64}`；
 * 旧写法 `s.shown === true` 会把「字段漂移」当成灭沿发出去——那条假灭沿会撤掉正在兜底的
 * 一次性重排，置顶带既不重排也无后备。判据：`shown` 必须是布尔，否则整帧丢弃。
 */
describe("fx.spot.shown 载荷解析", () => {
	it("正常载荷取到 shown 与 gen", () => {
		expect(spotShownFromPayload({ shown: true, gen: 7 })).toEqual({ shown: true, gen: 7 });
		expect(spotShownFromPayload({ shown: false, gen: 0 })).toEqual({ shown: false, gen: 0 });
	});

	it("shown 缺失或非布尔 → null（宁可不重排，也不凭空造灭沿）", () => {
		expect(spotShownFromPayload({})).toBeNull();
		expect(spotShownFromPayload({ shown: "true", gen: 1 })).toBeNull();
		expect(spotShownFromPayload({ shown: 1, gen: 1 })).toBeNull();
		expect(spotShownFromPayload({ gen: 3 })).toBeNull();
	});

	it("gen 缺失或非有限数 → 0（去重键不能毒化成 NaN）", () => {
		expect(spotShownFromPayload({ shown: true })).toEqual({ shown: true, gen: 0 });
		expect(spotShownFromPayload({ shown: true, gen: "9" })).toEqual({ shown: true, gen: 0 });
		expect(spotShownFromPayload({ shown: true, gen: Number.NaN })).toEqual({
			shown: true,
			gen: 0,
		});
	});
});

/**
 * 批 5C C3：`script.set`（0x13）是 JSON 帧，风格同 config.update / fx.set / shape.set。
 * 断言的是与 `native/crates/gs-protocol/src/script.rs:21` 共享的线格式事实。
 */
describe("script.set 帧编码（批 5C C3）", () => {
	// 出线路径：Outbox.scriptSet → client.sendKind(0x13, "script.set", body) → 帧体 = {kind, ...body}
	const body = { kind: "script.set", source: "function frame(){return{};}", gen: 4 };
	const payload = Buffer.from(JSON.stringify(body), "utf8");
	const buf = encodeFrame(MessageType.ScriptSet, 0x01020304, payload, 0x0000);

	it("帧头字段：type=0x13、magic/version、flags/seq/payloadLen 小端，body 原样跟在头后", () => {
		expect(buf.length).toBe(HEADER_BYTES + payload.length);
		expect(buf.subarray(0, 2).toString("latin1")).toBe("GS");
		expect(buf[2]).toBe(1); // protocol version
		expect(buf[3]).toBe(0x13); // script.set
		expect(buf.readUInt16LE(4)).toBe(0x0000); // flags：单帧请求不带 REPLY
		expect(buf.readUInt32LE(6)).toBe(0x01020304); // seq LE
		expect(buf.readUInt32LE(10)).toBe(payload.length); // payloadLen LE
		expect(buf.subarray(HEADER_BYTES).toString("utf8")).toBe(JSON.stringify(body));
	});

	it("encode→decode 往返：kind 标签与 source/gen 字段都在（空串停用 = source:null）", () => {
		const f = decodeFrames(buf)[0]!;
		expect(f.type).toBe(MessageType.ScriptSet);
		expect(JSON.parse(f.payload.toString("utf8"))).toEqual(body);
		const off = decodeFrames(
			encodeFrame(MessageType.ScriptSet, 1, Buffer.from(JSON.stringify({ kind: "script.set", source: null, gen: 9 }))),
		)[0]!;
		expect(JSON.parse(off.payload.toString("utf8"))).toEqual({ kind: "script.set", source: null, gen: 9 });
	});

	it("正文按 UTF-8 计长：中文脚本的 payloadLen 是字节数而不是字符数", () => {
		const src = "// 中文注释";
		const b = encodeFrame(MessageType.ScriptSet, 2, Buffer.from(JSON.stringify({ kind: "script.set", source: src, gen: 1 })));
		expect(b.readUInt32LE(10)).toBe(Buffer.byteLength(JSON.stringify({ kind: "script.set", source: src, gen: 1 }), "utf8"));
		expect(b.readUInt32LE(10)).toBeGreaterThan(src.length);
	});
});

/**
 * `script.status`（0x8B）载荷解析。口径同 `fx.spot.shown`：帧体是外部输入，在编解码层收口，
 * 协议漂移时宁可什么都不显示，也不能猜成「生效中」骗用户（真机上看不到环才知道是真是假）。
 */
describe("script.status 载荷解析（批 5C C3）", () => {
	it("三态原样取回，reason 缺省归 null", () => {
		expect(scriptStatusFromPayload({ state: "running", gen: 3 })).toEqual({ state: "running", gen: 3, reason: null });
		expect(scriptStatusFromPayload({ state: "rejected", gen: 4, reason: "SyntaxError: line 2" })).toEqual({
			state: "rejected",
			gen: 4,
			reason: "SyntaxError: line 2",
		});
		expect(scriptStatusFromPayload({ state: "disabled", gen: 5, reason: "" })).toEqual({
			state: "disabled",
			gen: 5,
			reason: null,
		});
	});

	it("state 缺失/未知/非字符串 → null（不猜态，也不把 idle 之类旧命名当生效）", () => {
		expect(scriptStatusFromPayload({})).toBeNull();
		expect(scriptStatusFromPayload({ state: "ok", gen: 1 })).toBeNull();
		expect(scriptStatusFromPayload({ state: "Idle", gen: 1 })).toBeNull();
		expect(scriptStatusFromPayload({ state: 1, gen: 1 })).toBeNull();
	});

	it("gen 非有限数 → 0；reason 非字符串 → null 且超长截断（防旧进程把整份脚本顶进渲染层）", () => {
		expect(scriptStatusFromPayload({ state: "running", gen: "7" })).toEqual({ state: "running", gen: 0, reason: null });
		expect(scriptStatusFromPayload({ state: "running", gen: Number.NaN, reason: 123 })).toEqual({
			state: "running",
			gen: 0,
			reason: null,
		});
		const long = scriptStatusFromPayload({ state: "rejected", gen: 1, reason: "x".repeat(5000) })!;
		expect(long.reason).toHaveLength(401); // 400 字 + 省略号
		expect(long.reason!.endsWith("…")).toBe(true);
	});

	it("手写三态与生成物 `ScriptState` 字面量集合相等（改 Rust 枚举后 gen:protocol 即红）", () => {
		const repoRoot = path.resolve(fileURLToPath(import.meta.url), "../../../..");
		const gen = readFileSync(path.join(repoRoot, "src/shared/src/protocol/generated/ScriptState.ts"), "utf8");
		const union = gen.match(/export type ScriptState\s*=\s*([^;]+);/);
		expect(union, "生成物里找不到 ScriptState 联合，检查 gen:protocol 是否跑过").not.toBeNull();
		const literals = [...new Set((union![1].match(/"[^"]+"/g) ?? []).map((s) => s.slice(1, -1)))].sort();
		expect([...SCRIPT_STATES].sort()).toEqual(literals);
	});
});
