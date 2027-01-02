/**
 * 出站簿记测试（批 1）：钉住「只有 online 才直写 + 握手期变更由 hello_ack 后的 resend()
 * 全量补发」这组语义。缺陷原貌：sendKind 只看 socket.writable，握手期（transport/handshaking）
 * 的一次设置变更会把帧写在 GSIP/Hello 之前，服务端判 NotHandshaked fatal，
 * 连接被打进 rejected 且不再自动重连（supervisor.ts 拒绝态不重连）。
 *
 * outbox 只依赖 frames.js（纯 Buffer 逻辑），无 electron，可直接进 vitest 快测面。
 */

import { describe, expect, it } from "vitest";
import { Outbox, sidecarSettingsSnapshot } from "../src/sidecar/outbox.js";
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

describe("形状请求（批 5C C1）", () => {
	it("shapeSet 按参数落帧，载荷就是 target + shape", () => {
		const { outbox, sent } = bind("online");
		outbox.shapeSet("magnifier", {
			kind: "star",
			cornerRadiusLogical: 16,
			starPoints: 5,
			starInnerRatio: 0.45,
			vertices: [],
		});
		expect(sent).toHaveLength(1);
		expect(sent[0]!.code).toBe(MessageType.ShapeSet);
		expect(sent[0]!.kind).toBe("shape.set");
		expect(sent[0]!.body).toEqual({
			target: "magnifier",
			shape: { kind: "star", cornerRadiusLogical: 16, starPoints: 5, starInnerRatio: 0.45, vertices: [] },
		});
	});

	it("shape:null 是「清除形状」这一明确意图，门闩期被挡下后仍要补发", () => {
		// 与「从未发过」不同：不记账就会让 sidecar 重启后留着旧形状，静默漂移
		const { outbox } = bind("handshaking");
		outbox.shapeSet("magnifier", null);
		const late: Sent[] = [];
		outbox.setClient(makeOnline(late));
		outbox.resend();
		const shape = late.find((s) => s.code === MessageType.ShapeSet);
		expect(shape).toBeDefined();
		expect(shape!.body).toEqual({ target: "magnifier", shape: null });
	});

	it("补发排在 magnifier.set 之后：先有透镜再贴形状，与首启顺序一致", () => {
		const { outbox } = bind("handshaking");
		outbox.magnifierSet(true, 1.75, 320, 240);
		outbox.shapeSet("magnifier", {
			kind: "circle",
			cornerRadiusLogical: 0,
			starPoints: 5,
			starInnerRatio: 0.5,
			vertices: [],
		});
		const late: Sent[] = [];
		outbox.setClient(makeOnline(late));
		outbox.resend();
		const codes = late.map((s) => s.code);
		expect(codes.indexOf(MessageType.MagnifierSet)).toBeLessThan(codes.indexOf(MessageType.ShapeSet));
	});

	it("槽内存深拷贝：调用方事后改顶点数组不得污染补发帧", () => {
		// 放大镜每拍读这个槽，被篡改就等于用户没画过的形状跑到屏幕上
		const { outbox } = bind("online");
		const vertices = [0, 0, 1, 0, 0, 1];
		outbox.shapeSet("magnifier", {
			kind: "polygon",
			cornerRadiusLogical: 0,
			starPoints: 0,
			starInnerRatio: 0,
			vertices,
		});
		vertices.push(1, 1);
		const late: Sent[] = [];
		outbox.setClient(makeOnline(late));
		outbox.resend();
		const shape = late.find((s) => s.code === MessageType.ShapeSet);
		expect((shape!.body.shape as { vertices: number[] }).vertices).toEqual([0, 0, 1, 0, 0, 1]);
		expect((outbox.lastShapePayload()!.shape as { vertices: number[] }).vertices).toHaveLength(6);
	});

	it("两个 target 各占一槽：聚光的形状不得顶掉放大镜的（重连两条都要补发）", () => {
		// 共用一槽时先下发的那份会静默丢失，C2 接聚光后必踩（OCR 批 5C C1 中危 3）
		const { outbox } = bind("online");
		outbox.shapeSet("magnifier", {
			kind: "star",
			cornerRadiusLogical: 16,
			starPoints: 5,
			starInnerRatio: 0.45,
			vertices: [],
		});
		outbox.shapeSet("magnifier", {
			kind: "circle",
			cornerRadiusLogical: 0,
			starPoints: 5,
			starInnerRatio: 0.5,
			vertices: [],
		});
		outbox.shapeSet("spotlight", {
			kind: "heart",
			cornerRadiusLogical: 0,
			starPoints: 5,
			starInnerRatio: 0.5,
			vertices: [],
		});
		const late: Sent[] = [];
		outbox.setClient(makeOnline(late));
		outbox.resend();
		const shapes = late.filter((s) => s.code === MessageType.ShapeSet).map((s) => s.body);
		expect(shapes).toHaveLength(2);
		expect(shapes[0]).toEqual({ target: "magnifier", shape: { kind: "circle", cornerRadiusLogical: 0, starPoints: 5, starInnerRatio: 0.5, vertices: [] } });
		expect(shapes[1]).toEqual({ target: "spotlight", shape: { kind: "heart", cornerRadiusLogical: 0, starPoints: 5, starInnerRatio: 0.5, vertices: [] } });
		expect((outbox.lastShapePayload("magnifier")!.shape as { kind: string }).kind).toBe("circle");
		expect((outbox.lastShapePayload("spotlight")!.shape as { kind: string }).kind).toBe("heart");
	});

	it("从未发过形状请求时 resend() 不多发一帧（不把默认圆角当成用户意图）", () => {
		const { outbox, sent } = bind("online");
		outbox.resend();
		expect(sent.filter((s) => s.code === MessageType.ShapeSet)).toHaveLength(0);
		expect(outbox.lastShapePayload()).toBeNull();
	});
});

/**
 * 批 5C C3：用户特效脚本。专用消息 `script.set`（0x13），单槽合并、进重连固定序的末尾，
 * 且**正文不得跟着 `config.update` 一起进日志**（AGENTS.md 安全基线，`script.rs:3-8`）。
 */
describe("脚本请求（批 5C C3）", () => {
	it("scriptSet 落帧：type/kind 标签正确，载荷是 {source, gen}", () => {
		const { outbox, sent } = bind("online");
		outbox.scriptSet("function frame(){return{};}");
		expect(sent).toHaveLength(1);
		expect(sent[0]!.code).toBe(MessageType.ScriptSet);
		expect(sent[0]!.kind).toBe("script.set");
		expect(sent[0]!.body).toEqual({ source: "function frame(){return{};}", gen: 1 });
		expect(outbox.lastScriptPayload()).toEqual({ source: "function frame(){return{};}", gen: 1 });
	});

	it("空串编成 source:null（协议里 None 才是停用，别让 sidecar 靠 trim 猜）", () => {
		const { outbox, sent } = bind("online");
		outbox.scriptSet("function frame(){}");
		outbox.scriptSet("");
		expect(sent[1]!.body).toEqual({ source: null, gen: 2 });
		expect(outbox.lastScriptPayload()).toEqual({ source: null, gen: 2 });
	});

	it("连发改脚本只补最后一份（合并去重），gen 用那次保存的", () => {
		// 场景：sidecar 重启期间用户连改三版 → 补发三份会让 QuickJS 白装载两次
		const { outbox } = bind("handshaking");
		outbox.scriptSet("v1");
		outbox.scriptSet("v2");
		outbox.scriptSet("v3");
		const late: Sent[] = [];
		outbox.setClient(makeOnline(late));
		outbox.resend();
		const scripts = late.filter((s) => s.code === MessageType.ScriptSet);
		expect(scripts).toHaveLength(1);
		expect(scripts[0]!.body).toEqual({ source: "v3", gen: 3 });
	});

	it("重连补发不重分配 gen：补的是「同一次保存」，不是新的一次", () => {
		const { outbox } = bind("online");
		outbox.scriptSet("only");
		const late: Sent[] = [];
		outbox.setClient(makeOnline(late));
		outbox.resend();
		outbox.resend();
		// 同一条连接上第二次 `resend()` 不再重放正文（256 KiB 双跑，且对面已经有了）；
		// 记账口径是「这条连接已收到 gen N」，换连接时 `setClient()` 会清账 → 见下一例。
		expect(late.filter((s) => s.code === MessageType.ScriptSet).map((s) => s.body.gen)).toEqual([1]);
		expect(outbox.lastScriptPayload()!.gen).toBe(1);
	});

	it("换到新连接（sidecar 重启）后必须重放正文，gen 仍是同一次保存的 1", () => {
		const { outbox } = bind("online");
		outbox.scriptSet("only");
		const first: Sent[] = [];
		outbox.setClient(makeOnline(first));
		outbox.resend();
		expect(first.filter((s) => s.code === MessageType.ScriptSet)).toHaveLength(1);
		// 对面进程换了，旧连接上「已收到」的账不能带过去。
		const second: Sent[] = [];
		outbox.setClient(makeOnline(second));
		outbox.resend();
		expect(second.filter((s) => s.code === MessageType.ScriptSet).map((s) => s.body.gen)).toEqual([1]);
	});

	it("从未发过脚本时 resend() 不多发一帧（出厂默认关，不该把空串当成用户意图）", () => {
		const { outbox, sent } = bind("online");
		outbox.resend();
		expect(sent.filter((s) => s.code === MessageType.ScriptSet)).toHaveLength(0);
		expect(outbox.lastScriptPayload()).toBeNull();
	});

	it("重连固定序：shape 之后才补 script，脚本排在最末", () => {
		const { outbox } = bind("handshaking");
		outbox.updateConfig({ "zoom.minScale": 1 });
		outbox.fxSet(true, true, true);
		outbox.fxStyle({ innerRadiusLogicalPx: 30 });
		outbox.shapeSet("magnifier", { kind: "circle", cornerRadiusLogical: 0, starPoints: 5, starInnerRatio: 0.5, vertices: [] });
		outbox.scriptSet("function frame(){}");
		const late: Sent[] = [];
		outbox.setClient(makeOnline(late));
		outbox.resend();
		const codes = late.map((s) => s.code);
		expect(codes.indexOf(MessageType.ShapeSet)).toBeLessThan(codes.indexOf(MessageType.ScriptSet));
		expect(codes.indexOf(MessageType.FxStyleParams)).toBeLessThan(codes.indexOf(MessageType.ScriptSet));
		expect(codes[codes.length - 1]).toBe(MessageType.ScriptSet);
	});

	it("载荷读取器返回副本：改副本不得污染 resend 的补发内容", () => {
		const { outbox } = bind("online");
		outbox.scriptSet("real");
		const p = outbox.lastScriptPayload();
		p!.source = "篡改";
		p!.gen = 999;
		const late: Sent[] = [];
		outbox.setClient(makeOnline(late));
		outbox.resend();
		expect(late.find((s) => s.code === MessageType.ScriptSet)!.body).toEqual({ source: "real", gen: 1 });
	});

	it("config.update 的载荷被剥掉 fx.script，其余键照旧（正文只走 script.set）", () => {
		const { outbox, sent } = bind("online");
		outbox.updateConfig({ enabled: true, "fx.script": { enabled: true, source: "秘密脚本正文" }, "zoom.minScale": 1 });
		const cfg = sent[0]!.body.config as Record<string, unknown>;
		expect(Object.hasOwn(cfg, "fx.script")).toBe(false);
		expect(cfg["enabled"]).toBe(true);
		expect(cfg["zoom.minScale"]).toBe(1);
		expect(JSON.stringify(sent[0]!.body)).not.toContain("秘密脚本正文");
	});

	it("重连补发的 config 也是剥过的（同一份记账载荷，漏一次就等于把正文写进日志）", () => {
		const { outbox } = bind("online");
		outbox.updateConfig({ enabled: true, "fx.script": { enabled: true, source: "秘密" }, "zoom.minScale": 1 });
		const late: Sent[] = [];
		outbox.setClient(makeOnline(late));
		outbox.resend();
		const cfg = late.find((s) => s.code === MessageType.ConfigUpdate)!.body.config as Record<string, unknown>;
		expect(Object.hasOwn(cfg, "fx.script")).toBe(false);
		expect(JSON.stringify(late)).not.toContain("秘密");
	});

	it("sidecarSettingsSnapshot 不改原对象（主进程那份 settings 仍要有正文）", () => {
		const raw = { enabled: true, "fx.script": { enabled: true, source: "x" } };
		const cut = sidecarSettingsSnapshot(raw);
		expect(Object.hasOwn(cut, "fx.script")).toBe(false);
		expect(Object.hasOwn(raw, "fx.script")).toBe(true);
		expect(sidecarSettingsSnapshot({ enabled: false })).toEqual({ enabled: false });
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
