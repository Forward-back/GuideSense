/**
 * 帧编解码测试：断言的是与 native/crates/gs-protocol 共享的线格式事实。
 * 任何改动都必须同步 native 侧 codec/consts，否则此测试与 cargo test 两边见。
 */

import { describe, expect, it } from "vitest";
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
	it("上行 0x01..0x11、下行 0x80..0x89，值唯一", () => {
		const codes = Object.values(MessageType);
		expect(new Set(codes).size).toBe(27);
		expect(codes.filter((c) => c >= 0x01 && c <= 0x11).length).toBe(17);
		expect(codes.filter((c) => c >= 0x80).length).toBe(10);
	});

	it("wireName 点号消息名与 §9.3 表格抽查一致，未分配值为 undefined", () => {
		expect(wireName(0x01)).toBe("hello");
		expect(wireName(0x02)).toBe("config.update");
		expect(wireName(0x0e)).toBe("annotation.render.sync");
		expect(wireName(0x0f)).toBe("input.textFocus.set");
		expect(wireName(0x11)).toBe("shutdown");
		expect(wireName(0x80)).toBe("hello_ack");
		expect(wireName(0x84)).toBe("view.frame");
		expect(wireName(0x88)).toBe("health");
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
