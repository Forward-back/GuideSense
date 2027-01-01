/**
 * 出站簿记测试（批 1）：钉住「只有 online 才直写 + 握手期变更由 hello_ack 后的 resend()
 * 全量补发」这组语义。缺陷原貌：sendKind 只看 socket.writable，握手期（transport/handshaking）
 * 的一次设置变更会把帧写在 GSIP/Hello 之前，服务端判 NotHandshaked fatal，
 * 连接被打进 rejected 且不再自动重连（supervisor.ts 拒绝态不重连）。
 *
 * outbox 只依赖 frames.js（纯 Buffer 逻辑），无 electron，可直接进 vitest 快测面。
 */

import { describe, expect, it } from "vitest";
import { Outbox } from "../src/sidecar/outbox.js";
import { MessageType } from "../src/sidecar/frames.js";
import type { ClientState, SidecarClient } from "../src/sidecar/client.js";

interface Sent {
	code: number;
	kind: string;
	body: Record<string, unknown>;
}

/** 十行 fake：只需要 sendKind 与 currentState 两个面（SidecarClient 的其余部分本模块不碰）。 */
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

describe("发送门闩（online 才写帧）", () => {
	it("握手期的 config.update 不落线，但 version 与快照照常记录", () => {
		const { outbox, sent } = bind("handshaking");
		outbox.updateConfig({ "zoom.mirrorEnabled": true });
		expect(sent).toEqual([]);
		outbox.masterSet(true);
		outbox.registerWindows([]);
		expect(sent).toEqual([]);
	});

	it("重连拿到 ack 后 resend() 恰好补发一帧，且带的是最后一次快照与当前 version", () => {
		// 场景：握手期连改两次设置（帧全被门闩挡下）→ 新连接 online → supervisor 在 ack 回调里
		// 换绑客户端并调 resend()（supervisor.ts 的 client.on("ack") 路径）
		const { outbox } = bind("handshaking");
		outbox.updateConfig({ v: 1 });
		outbox.updateConfig({ v: 2 });
		const late: Sent[] = [];
		outbox.setClient(makeOnline(late));
		outbox.resend();
		expect(late).toHaveLength(1);
		expect(late[0]!.code).toBe(MessageType.ConfigUpdate);
		expect(late[0]!.body.config).toEqual({ v: 2 });
		expect(late[0]!.body.version).toBe(2);
	});

	it("online 时直写，resend 之后再改设置继续直写（version 单调）", () => {
		const { outbox, sent } = bind("online");
		outbox.updateConfig({ v: 1 });
		expect(sent).toHaveLength(1);
		outbox.updateConfig({ v: 2 });
		expect(sent).toHaveLength(2);
		expect(sent[1]!.body.version).toBe(2);
	});

	it("未绑定客户端时静默丢弃，不抛异常", () => {
		const outbox = new Outbox();
		expect(() => {
			outbox.updateConfig({ a: 1 });
			outbox.syncRender(3, []);
			outbox.registerWindows([]);
			outbox.resend();
		}).not.toThrow();
	});
});

describe("放大镜请求（批 5A）", () => {
	it("magnifierSet 按参数落帧，不再有 240×160 的骨架默认值", () => {
		const { outbox, sent } = bind("online");
		outbox.magnifierSet(true, 1.75, 320, 240);
		expect(sent).toHaveLength(1);
		expect(sent[0]!.code).toBe(MessageType.MagnifierSet);
		expect(sent[0]!.body).toEqual({ enabled: true, zoom: 1.75, width: 320, height: 240 });
		expect(outbox.lastMagnifierPayload()).toEqual({ enabled: true, zoom: 1.75, width: 320, height: 240 });
	});

	it("握手期的 magnifier.set 被门闩挡下，重连后 resend() 补发最近一次请求", () => {
		// 场景：用户在 sidecar 重启期间开放大镜 → 不补发就是「设置页开着、屏幕没有透镜」
		const { outbox } = bind("handshaking");
		outbox.magnifierSet(true, 2.0, 400, 300);
		const late: Sent[] = [];
		outbox.setClient(makeOnline(late));
		outbox.resend();
		const mag = late.find((s) => s.code === MessageType.MagnifierSet);
		expect(mag).toBeDefined();
		expect(mag!.body).toEqual({ enabled: true, zoom: 2.0, width: 400, height: 300 });
	});

	it("从未发过放大镜请求时 resend() 不多发一帧（避免把默认值当成用户意图）", () => {
		const { outbox, sent } = bind("online");
		outbox.resend();
		expect(sent.filter((s) => s.code === MessageType.MagnifierSet)).toHaveLength(0);
	});
});

describe("光标特效请求（批 5B）", () => {
	it("fxSet / fxStyle 按参数落帧，载荷不带总开关", () => {
		const { outbox, sent } = bind("online");
		outbox.fxSet(true, false, true);
		outbox.fxStyle({ innerRadiusLogicalPx: 30, frequency: 8 });
		expect(sent.map((s) => s.code)).toEqual([MessageType.FxSet, MessageType.FxStyleParams]);
		expect(sent[0]!.body).toEqual({ highlightRing: true, ripple: false, spotlight: true });
		expect(sent[1]!.body).toEqual({
			params: { innerRadiusLogicalPx: 30, frequency: 8 },
			error: null,
		});
		expect(outbox.lastFxPayload()).toEqual({ highlightRing: true, ripple: false, spotlight: true });
	});

	it("握手期的特效帧被门闩挡下，重连后 resend() 补发最近一次开关与样式", () => {
		// 场景：sidecar 重启期间用户改特效 → 不补发就是「设置页勾着、屏幕上没有环」
		const { outbox } = bind("handshaking");
		outbox.fxSet(true, true, false);
		outbox.fxStyle({ thicknessLogicalPx: 10 });
		const late: Sent[] = [];
		outbox.setClient(makeOnline(late));
		outbox.resend();
		expect(late.filter((s) => s.code === MessageType.FxSet)).toHaveLength(1);
		const style = late.find((s) => s.code === MessageType.FxStyleParams);
		expect(style).toBeDefined();
		expect(style!.body.params).toEqual({ thicknessLogicalPx: 10 });
	});

	it("从未发过特效请求时 resend() 不多发一帧（避免把默认值当成用户意图）", () => {
		const { outbox, sent } = bind("online");
		outbox.resend();
		expect(sent.filter((s) => s.code === MessageType.FxSet)).toHaveLength(0);
		expect(sent.filter((s) => s.code === MessageType.FxStyleParams)).toHaveLength(0);
	});

	it("载荷读取器返回副本：调用方改副本不得污染 resend 的补发内容", () => {
		const { outbox } = bind("online");
		outbox.fxStyle({ innerRadiusLogicalPx: 30 });
		const p = outbox.lastFxStylePayload();
		p!.params.innerRadiusLogicalPx = 999;
		p!.error = "篡改";
		const late: Sent[] = [];
		outbox.setClient(makeOnline(late));
		outbox.resend();
		const style = late.find((s) => s.code === MessageType.FxStyleParams);
		expect(style!.body).toEqual({ params: { innerRadiusLogicalPx: 30 }, error: null });
	});

	it("fxStyle 槽内存的是拷贝：调用方事后改原对象不得改变补发内容", () => {
		// 不变式收在 outbox 内部，不靠调用点记得展开（OCR 批 5B 中危 8）
		const { outbox } = bind("online");
		const params: Record<string, unknown> = { innerRadiusLogicalPx: 30 };
		outbox.fxStyle(params);
		params.innerRadiusLogicalPx = 999;
		const late: Sent[] = [];
		outbox.setClient(makeOnline(late));
		outbox.resend();
		const style = late.find((s) => s.code === MessageType.FxStyleParams);
		expect(style!.body.params).toEqual({ innerRadiusLogicalPx: 30 });
	});

	it("嵌套 ripple 子对象也拷贝：改内层不得污染补发帧", () => {
		// `FxStyleBody.params` 允许嵌套对象，浅拷贝挡不住内层篡改（同批 低危 15）
		const { outbox } = bind("online");
		outbox.fxStyle({ innerRadiusLogicalPx: 30, ripple: { durationMs: 300 } });
		const p = outbox.lastFxStylePayload();
		(p!.params.ripple as Record<string, unknown>).durationMs = 9999;
		const late: Sent[] = [];
		outbox.setClient(makeOnline(late));
		outbox.resend();
		const style = late.find((s) => s.code === MessageType.FxStyleParams);
		expect(style!.body.params).toEqual({ innerRadiusLogicalPx: 30, ripple: { durationMs: 300 } });
	});
});

function makeOnline(sent: Sent[]): SidecarClient {
	return {
		currentState: "online",
		sendKind: (code: number, kindTag: string, body: Record<string, unknown>) => {
			sent.push({ code, kind: kindTag, body });
			return sent.length;
		},
	} as unknown as SidecarClient;
}
