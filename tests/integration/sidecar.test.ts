/**
 * 端到端：真实拉起 gs-sidecar.exe 走 GSIP 握手 + hello/hello_ack + config.update + health + shutdown。
 * 需要 `GS_RUN_INTEGRATION=1 pnpm test` 且 native/target/debug/gs-sidecar.exe 已构建，否则整体 skip。
 * 无孤儿判定不用 tasklist：child "exit" 事件为准，kill 兜底后再用 signal 0 探活确认进程已消失。
 */

import { spawn, type ChildProcess } from "node:child_process";
import { randomBytes } from "node:crypto";
import { existsSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { SETTING_DEFAULTS } from "@guidesense/shared";
import { SidecarClient } from "../../src/main/src/sidecar/client.js";
import { MessageType } from "../../src/main/src/sidecar/frames.js";
import { tokenToU64 } from "../../src/main/src/sidecar/token.js";
import type { ControlIn, HelloAckMsg } from "../../src/main/src/sidecar/types.js";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..", "..");
const EXE = process.env.GS_SIDECAR_EXE ?? join(repoRoot, "native", "target", "debug", "gs-sidecar.exe");
const TOKEN = "1234567890123";

describe.skipIf(process.env.GS_RUN_INTEGRATION !== "1")("gs-sidecar 集成", () => {
	let child: ChildProcess | null = null;
	let client: SidecarClient | null = null;
	let pipePath = "";
	const controls: ControlIn[] = [];

	beforeAll(() => {
		if (!existsSync(EXE)) throw new Error(`sidecar exe not found: ${EXE}（先 cargo build 或去掉 GS_RUN_INTEGRATION）`);
		pipePath = `\\\\.\\pipe\\guidesense-itest-${process.pid}-${randomBytes(3).toString("hex")}`;
	});

	afterAll(() => {
		client?.destroy();
		if (child && child.exitCode === null) child.kill();
	});

	function spawnSidecar(): ChildProcess {
		const proc = spawn(EXE, [], {
			env: { ...process.env, GS_IPC_PIPE: pipePath, GS_IPC_TOKEN: TOKEN },
			stdio: "ignore",
			windowsHide: true,
		});
		proc.on("error", (err) => console.error("[itest] spawn error:", err));
		return proc;
	}

	/** 管道服务端就绪有毫秒级竞态：失败快速重试直到 ack 或超时。 */
	async function connectWithRetry(): Promise<SidecarClient> {
		const deadline = Date.now() + 8000;
		let lastErr = "unknown";
		while (Date.now() < deadline) {
			const c = new SidecarClient();
			// hello_ack 的 control 事件与 ack 事件同批同步发出，必须在 connect 之前挂监听。
			c.on("control", (m) => controls.push(m));
			const settled = await new Promise<"ack" | "fail" | "timeout">((resolveSettle) => {
				const timer = setTimeout(() => resolveSettle("timeout"), 2000);
				timer.unref?.();
				c.once("rejected", (status) => {
					clearTimeout(timer);
					lastErr = `rejected status=${status}`;
					resolveSettle("fail");
				});
				c.once("close", () => {
					clearTimeout(timer);
					lastErr = "closed before ack";
					resolveSettle("fail");
				});
				c.once("ack", () => {
					clearTimeout(timer);
					resolveSettle("ack");
				});
				c.connect({
					pipePath,
					token: BigInt(TOKEN),
					helloBody: { appVersion: "0.0.1-itest", pid: process.pid, settings: structuredClone(SETTING_DEFAULTS) },
				});
			});
			if (settled === "ack") {
				client = c;
				return c;
			}
			c.destroy();
			await new Promise((r) => setTimeout(r, 250));
		}
		throw new Error(`sidecar 未应答（${lastErr}），pipe=${pipePath}`);
	}

	it("hello → hello_ack 携带 capabilities/degraded，协议版本匹配", { timeout: 25000 }, async () => {
		child = spawnSidecar();
		await connectWithRetry();
		// 独立挂一次事件再取：改用 control 缓冲里的 hello_ack
		expect(client?.currentState).toBe("online");
		const ack = controls.find((m) => m.kind === "hello_ack") as HelloAckMsg | undefined;
		expect(ack).toBeDefined();
		expect(ack!.protocolVersion).toBe(1);
		expect(typeof ack!.serverPid).toBe("number");
		// M1.5 语义（server.rs hello_ack_for）：mirrorZoom 恒真；magnifier/capture 依运行时
		// 探测——capture 位与 degraded 的 capture 条目互斥（探测失败才降级，诚实上报）；
		// tracking 仍未实现=false 且必在 degraded（M3 接标注生命周期）。
		expect(ack!.capabilities.mirrorZoom).toBe(true);
		expect(typeof ack!.capabilities.magnifier).toBe("boolean");
		expect(typeof ack!.capabilities.capture).toBe("boolean");
		expect(ack!.capabilities.tracking).toBe(false);
		expect(Array.isArray(ack!.degraded)).toBe(true);
		const degradedFeatures = ack!.degraded.map((d) => d.feature);
		expect(degradedFeatures.includes("capture")).toBe(!ack!.capabilities.capture);
		expect(degradedFeatures).toContain("tracking");
	});

	it("config.update 有响应（health.replyTo 或 configVersion 前进）", { timeout: 15000 }, async () => {
		expect(client?.currentState).toBe("online");
		const seq = client!.sendKind(MessageType.ConfigUpdate, "config.update", {
			version: 1,
			config: structuredClone(SETTING_DEFAULTS),
		});
		expect(seq).not.toBeNull();
		const deadline = Date.now() + 3500; // health 广播周期 1s，留 3 个周期
		while (Date.now() < deadline) {
			const h = controls.find(
				(m) => m.kind === "health" && ((m as { replyTo?: number | null }).replyTo === seq || (m as { configVersion?: number }).configVersion === 1),
			);
			if (h) return;
			await new Promise((r) => setTimeout(r, 100));
		}
		throw new Error("config.update 后 3.5s 内没有可归因的 health");
	});

	it("shutdown 后进程 2s 内退出且无孤儿", { timeout: 15000 }, async () => {
		expect(client).not.toBeNull();
		const t0 = Date.now();
		const graceful = await client!.shutdown("itest", 700);
		const exited = await new Promise<boolean>((res) => {
			if (!child || child.exitCode !== null || child.signalCode !== null) return res(true);
			const timer = setTimeout(() => res(false), Math.max(0, 2000 - (Date.now() - t0)));
			timer.unref?.();
			child.once("exit", () => {
				clearTimeout(timer);
				res(true);
			});
		});
		if (!exited && child) child.kill(); // SIGTERM→TerminateProcess 兜底
		const finalExit = await new Promise<boolean>((res) => {
			if (!child || child.exitCode !== null || child.signalCode !== null) return res(true);
			child.once("exit", () => res(true));
			setTimeout(() => res(false), 2000).unref?.();
		});
		expect(finalExit).toBe(true);
		// signal 0 探活：进程表里不应再有它（Windows 上对已退 pid 会抛 ESRCH）
		await new Promise((r) => setTimeout(r, 300));
		let alive = true;
		try {
			process.kill(child!.pid!, 0);
		} catch {
			alive = false;
		}
		expect(alive, graceful ? "graceful shutdown 后有孤儿" : "kill 兜底后仍有孤儿").toBe(false);
	});
});

describe("tokenToU64（dev.mjs hex token → GS_IPC_TOKEN 十进制）", () => {
	it("纯数字串直接取值", () => {
		expect(tokenToU64("42")).toBe(42n);
	});
	it("hex（dev 的 32 位小写）取模映射", () => {
		const v = tokenToU64("0123456789abcdef0123456789abcdef");
		expect(v).toBeGreaterThan(0n);
		expect(v).toBeLessThan(2n ** 64n);
	});
	it("垃圾输入回退 0（与 native 解析失败语义一致，两侧同函数保证同值）", () => {
		expect(tokenToU64("")).toBe(0n);
		expect(tokenToU64("zz")).toBe(0n);
	});
});
