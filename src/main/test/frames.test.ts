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
	decodeFrames,
	encodeFrame,
	nextSeq,
	wireName,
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
	it("上行 0x01..0x12、下行 0x80..0x8A，值唯一", () => {
		const codes = Object.values(MessageType);
		expect(new Set(codes).size).toBe(29);
		expect(codes.filter((c) => c >= 0x01 && c <= 0x12).length).toBe(18);
		expect(codes.filter((c) => c >= 0x80).length).toBe(11);
	});

	it("wireName 点号消息名与 §9.3 表格抽查一致，未分配值为 undefined", () => {
		expect(wireName(0x01)).toBe("hello");
		expect(wireName(0x02)).toBe("config.update");
		expect(wireName(0x0e)).toBe("annotation.render.sync");
		expect(wireName(0x0f)).toBe("input.textFocus.set");
		expect(wireName(0x11)).toBe("shutdown");
		expect(wireName(0x12)).toBe("shape.set");
		expect(wireName(0x80)).toBe("hello_ack");
		expect(wireName(0x84)).toBe("view.frame");
		expect(wireName(0x88)).toBe("health");
		// 批 5C C2.5：特效线程的聚光上屏/下屏事件（主进程据此重排置顶带）
		expect(wireName(0x8a)).toBe("fx.spot.shown");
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
