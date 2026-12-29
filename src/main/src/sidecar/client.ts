/**
 * 侧车管道客户端：net.connect("\\\\.\\pipe\\…")，GSIP 传输握手 + 帧化收发。
 *
 * 连接时序（native gs-win::pipe 为服务端，Electron 为客户端）：
 *   TCP 式连接成功 → 写 18B GSIP 请求（magic "GSIP" | u16 版本 | u64 token | u32 pid，全 LE）
 *   → 读 11B 应答（magic | u16 | u8 status | u32 serverPid）；status≠0 即拒绝（rejected）
 *   → 发 hello 帧（type 0x01）→ 收 hello_ack（0x80）转 online。
 * 判死：协议没有 ping/pong——sidecar 每 1s 广播 health，连续 HEARTBEAT_DEAD_AFTER_MISSES
 * 个周期收不到任何入站帧即视为死连接（本文件只判“沉默”，重连策略在 supervisor）。
 */

import { EventEmitter } from "node:events";
import { connect, type Socket } from "node:net";
import { HEARTBEAT_INTERVAL_MS, PROTOCOL_VERSION } from "@guidesense/shared";
import { FrameCodecError, FrameReader, MessageType, encodeFrame, nextSeq } from "./frames.js";
import { parseControlIn, parseViewFrame, type ControlIn, type HelloAckMsg, type ViewFrameRecord } from "./types.js";

/** 传输层握手常量（native consts.rs HANDSHAKE_* 的镜像，改动必须同步）。 */
const HS_MAGIC = "GSIP";
const HS_VERSION = 1;
const HS_REQ_SIZE = 18;
const HS_ACK_SIZE = 11;
export const HandshakeStatus = { Ok: 0, TokenRejected: 1, VersionRejected: 2, Malformed: 3 } as const;

const HANDSHAKE_TIMEOUT_MS = 5000;
const HEARTBEAT_DEAD_AFTER_MISSES = 3;

export type ClientState = "idle" | "connecting" | "transport" | "handshaking" | "online" | "closed";

interface ClientEvents {
	ack: [HelloAckMsg];
	control: [ControlIn];
	viewFrame: [ViewFrameRecord, seq: number];
	/** anchor.update（0x86）是二进制批量载荷，骨架只透传字节。 */
	anchorUpdate: [payload: Buffer, seq: number];
	/** GSIP 应答 status≠0（token/版本被拒）。 */
	rejected: [status: number];
	close: [reason: string];
	protocolError: [err: Error];
}

export interface ClientDeps {
	pipePath: string;
	/** GS_IPC_TOKEN 的 u64 值（十进制解析后传入；握手层凭证，不进 hello 载荷）。 */
	token: bigint;
	/** hello 载荷（protocolVersion 由本文件补齐）。 */
	helloBody: { appVersion: string; pid: number; settings: Record<string, unknown> };
}

export class SidecarClient extends EventEmitter<ClientEvents> {
	private socket: Socket | null = null;
	private reader = new FrameReader();
	private txSeq = 0;
	private state: ClientState = "idle";
	private ackBuf: Buffer | null = null; // GSIP 应答未收满 11B 前的暂存
	private handshakeTimer: NodeJS.Timeout | null = null;
	private watchdogTimer: NodeJS.Timeout | null = null;
	private lastInboundAt = 0;

	get currentState(): ClientState {
		return this.state;
	}

	connect(deps: ClientDeps): void {
		if (this.socket) throw new Error("client already started");
		this.state = "connecting";
		this.socket = connect({ path: deps.pipePath });
		this.socket.on("connect", () => {
			this.state = "transport";
			this.ackBuf = Buffer.alloc(0);
			const req = Buffer.alloc(HS_REQ_SIZE);
			req.write(HS_MAGIC, 0, "latin1");
			req.writeUInt16LE(HS_VERSION, 4);
			req.writeBigUInt64LE(deps.token, 6);
			req.writeUInt32LE(process.pid, 14);
			this.socket?.write(req);
		});
		this.socket.on("data", (chunk: Buffer) => this.onData(chunk, deps));
		this.socket.on("error", (err: Error) => {
			// EPIPE 类错误随后必有 close 事件，这里只上报不重复断开
			this.emit("protocolError", err);
		});
		this.socket.on("close", () => this.teardown("socket-close"));
	}

	/** GSIP 应答阶段：字节先进 ackBuf，凑满 11B 后剩余字节转给帧阅读器。 */
	private onData(chunk: Buffer, deps: ClientDeps): void {
		if (this.state === "transport") {
			this.ackBuf = Buffer.concat([this.ackBuf ?? Buffer.alloc(0), chunk]);
			if (this.ackBuf.length < HS_ACK_SIZE) return;
			const ack = this.ackBuf.subarray(0, HS_ACK_SIZE);
			const rest = this.ackBuf.subarray(HS_ACK_SIZE);
			this.ackBuf = null;
			if (ack.toString("latin1", 0, 4) !== HS_MAGIC) {
				this.emit("protocolError", new Error(`bad GSIP magic: ${ack.subarray(0, 4).toString("hex")}`));
				this.destroy();
				return;
			}
			const status = ack.readUInt8(6);
			if (status !== HandshakeStatus.Ok) {
				this.emit("rejected", status);
				this.destroy();
				return;
			}
			this.beginHello(deps);
			if (rest.length > 0) this.onFrameBytes(rest);
			return;
		}
		this.onFrameBytes(chunk);
	}

	private beginHello(deps: ClientDeps): void {
		this.state = "handshaking";
		this.lastInboundAt = Date.now();
		this.sendKind(MessageType.Hello, "hello", { protocolVersion: PROTOCOL_VERSION, ...deps.helloBody });
		this.handshakeTimer = setTimeout(() => this.fail("handshake-timeout"), HANDSHAKE_TIMEOUT_MS);
		this.handshakeTimer.unref?.();
	}

	private onFrameBytes(chunk: Buffer): void {
		let frames;
		try {
			frames = this.reader.feed(chunk);
		} catch (err) {
			// 帧流已不可信：上报后断开，由 supervisor 重连
			this.emit("protocolError", err instanceof FrameCodecError ? err : new Error(String(err)));
			this.destroy();
			return;
		}
		for (const frame of frames) {
			this.lastInboundAt = Date.now();
			if (frame.type === MessageType.ViewFrame) {
				const rec = parseViewFrame(frame.payload);
				if (!rec) {
					this.emit("protocolError", new Error(`view.frame payload too short: ${frame.payload.length}`));
					this.destroy();
					return;
				}
				this.emit("viewFrame", rec, frame.seq);
				continue;
			}
			if (frame.type === MessageType.AnchorUpdate) {
				this.emit("anchorUpdate", Buffer.from(frame.payload), frame.seq);
				continue;
			}
			// 其余下行一律 JSON（未知 type 字节按 §9.3 忽略未识别消息，但仍是存活证据）
			if (frame.type < 0x80) continue;
			let msg: ControlIn;
			try {
				msg = parseControlIn(frame.payload);
			} catch (err) {
				this.emit("protocolError", err instanceof Error ? err : new Error(String(err)));
				this.destroy();
				return;
			}
			// parseControlIn 对未知 kind 回退 {kind:string}，此处 kind 命中即 HelloAckMsg。
			if (msg.kind === "hello_ack" && this.state === "handshaking") this.onAck(msg as HelloAckMsg);
			this.emit("control", msg);
		}
	}

	private onAck(msg: HelloAckMsg): void {
		if (this.handshakeTimer) {
			clearTimeout(this.handshakeTimer);
			this.handshakeTimer = null;
		}
		this.state = "online";
		this.emit("ack", msg);
		this.watchdogTimer = setInterval(() => {
			const silence = Date.now() - this.lastInboundAt;
			if (silence > HEARTBEAT_INTERVAL_MS * HEARTBEAT_DEAD_AFTER_MISSES) this.fail("health-silence");
		}, HEARTBEAT_INTERVAL_MS);
		this.watchdogTimer.unref?.();
	}

	private fail(reason: string): void {
		this.destroy();
		this.teardown(reason);
	}

	private teardown(reason: string): void {
		if (this.state === "closed") return;
		this.state = "closed";
		if (this.handshakeTimer) clearTimeout(this.handshakeTimer);
		if (this.watchdogTimer) clearInterval(this.watchdogTimer);
		this.handshakeTimer = null;
		this.watchdogTimer = null;
		this.emit("close", reason);
	}

	/**
	 * 发送一帧 JSON 消息（serde 内部标签 {kind: wireName, ...body}）。
	 * 返回帧头 seq——config.update / annotation.render.sync 用它匹配 health.replyTo 确认送达。
	 */
	sendKind(code: number, kindTag: string, body: Record<string, unknown>): number | null {
		if (!this.socket || !this.socket.writable) return null;
		const payload = Buffer.from(JSON.stringify({ kind: kindTag, ...body }), "utf8");
		const seq = this.txSeq;
		this.txSeq = nextSeq(this.txSeq);
		this.socket.write(encodeFrame(code, seq, payload));
		return seq;
	}

	/** 优雅关停：发 shutdown（§9.4 有序退出），等待对端关闭。resolve(true)=对端已关。 */
	shutdown(reason: string | null = null, graceMs = 800): Promise<boolean> {
		if (!this.socket || this.state === "closed") return Promise.resolve(true);
		this.sendKind(MessageType.Shutdown, "shutdown", { reason });
		return new Promise((resolve) => {
			const timer = setTimeout(() => {
				this.destroy();
				resolve(false);
			}, graceMs);
			timer.unref?.();
			this.once("close", () => {
				clearTimeout(timer);
				resolve(true);
			});
		});
	}

	destroy(): void {
		this.socket?.destroy();
	}
}
