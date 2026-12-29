/**
 * 侧车进程监管：spawn + 断线重连退避 + 状态上报。
 *
 * 拆层：token 换算在 token.ts，失败窗口退避在 backoff.ts，出站发送/补发簿记在 outbox.ts。
 *
 * 退避策略（shared 常量）：RECONNECT_DELAYS_MS=[0,500,2000]，滑动窗口 RECONNECT_WINDOW_MS=30s
 * 内失败次数超过档位即放弃（状态停在 offline），由托盘/手动 retry() 或下次主开关开启唤醒。
 * 重连成功后按 §9.4 补发：windows.register + 全量 config.update{version} + 最近一次 render.sync。
 * （批注命令队列整层重放留待 M2，见 缺口。）
 */

import { EventEmitter } from "node:events";
import { spawn, type ChildProcess } from "node:child_process";
import { PROTOCOL_VERSION } from "@guidesense/shared";
import { SidecarClient } from "./client.js";
import { FrameCodecError, MessageType } from "./frames.js";
import { ReconnectBudget } from "./backoff.js";
import { Outbox } from "./outbox.js";
import { tokenToU64 } from "./token.js";
import type { Capabilities, DegradeInfo, RenderAnnotation } from "./types.js";
import type { SidecarSnapshot, SidecarStatus, SupervisorDeps, SupervisorEvents } from "./status.js";

export type { SidecarSnapshot, SidecarStatus } from "./status.js";

export class SidecarSupervisor extends EventEmitter<SupervisorEvents> {
	private child: ChildProcess | null = null;
	private client: SidecarClient | null = null;
	private status: SidecarStatus = "stopped";
	private detail = "";
	private ack: { capabilities: Capabilities; appVersion: string; windowsEdition: string; degraded: DegradeInfo[] } | null =
		null;
	private readonly budget = new ReconnectBudget();
	private readonly outbox = new Outbox();
	private restartTimer: NodeJS.Timeout | null = null;
	private stopping = false;

	constructor(private readonly deps: SupervisorDeps) {
		super();
	}

	getSnapshot(): SidecarSnapshot {
		return {
			status: this.status,
			detail: this.detail,
			capabilities: this.ack?.capabilities ?? null,
			appVersion: this.ack?.appVersion ?? null,
			windowsEdition: this.ack?.windowsEdition ?? null,
			degraded: this.ack?.degraded ?? [],
		};
	}

	private setStatus(status: SidecarStatus, detail: string): void {
		this.status = status;
		this.detail = detail;
		this.emit("status", this.getSnapshot());
	}

	start(): void {
		this.stopping = false;
		this.budget.reset();
		this.spawnChild();
		this.scheduleConnect(0);
	}

	private get pipePath(): string {
		return `\\\\.\\pipe\\${this.deps.pipeName}`;
	}

	private spawnChild(): void {
		if (this.child && !this.child.killed && this.child.exitCode === null) return;
		const tokenU64 = tokenToU64(this.deps.token);
		try {
			this.child = spawn(this.deps.exePath, [], {
				// native 读 GS_IPC_PIPE（完整管道路径）+ GS_IPC_TOKEN（十进制 u64）；
				// 同时保留任务书约定的 GS_PIPE_NAME/GS_SESSION_TOKEN 供诊断与回退实现。
				env: {
					...process.env,
					GS_PIPE_NAME: this.deps.pipeName,
					GS_SESSION_TOKEN: this.deps.token,
					GS_IPC_PIPE: this.pipePath,
					GS_IPC_TOKEN: tokenU64.toString(10),
					// M2 A3 真实鼠标输入（WH_MOUSE_LL 侧键+滚轮）。native 是"存在即开"
					// 语义（main.rs:46 var_os().is_some()），所以关闭必须**删键**而不是传 "0"：
					// 外层 shell 设 GS_INPUT_HOOK=0 即整体禁用；未设则默认注入 "1"。
					...(process.env.GS_INPUT_HOOK === "0" ? null : { GS_INPUT_HOOK: process.env.GS_INPUT_HOOK ?? "1" }),
				},
				stdio: ["ignore", "ignore", "pipe"],
				windowsHide: true,
			});
		} catch (err) {
			this.setStatus("offline", `spawn failed: ${err instanceof Error ? err.message : String(err)}`);
			return;
		}
		// sidecar stderr 转发主进程控制台（诊断关键：舞台会话/探测降级只出现在这里）。
		// chunk 可能在行中劈开：缓冲尾行，下次拼接，避免碎行日志（OCR 2026-12-29）。
		this.child.stderr?.setEncoding("utf8");
		let stderrPending = "";
		this.child.stderr?.on("data", (chunk: string) => {
			stderrPending += chunk;
			const lines = stderrPending.split(/\r?\n/);
			stderrPending = lines.pop() ?? "";
			for (const line of lines) if (line.trim()) console.log(`[sidecar] ${line}`);
		});
		this.child.stderr?.on("close", () => {
			if (stderrPending.trim()) console.log(`[sidecar] ${stderrPending.trim()}`);
		});
		this.child.on("error", (err: Error) => {
			// ENOENT（exe 缺失）等：不重连——exe 不会自己出现，直接停在 offline 并给出原因
			this.setStatus("offline", `spawn error: ${err.message}`);
			this.child = null;
		});
		this.child.on("exit", (code, signal) => {
			this.child = null;
			if (this.stopping) return;
			this.handleFailure(`sidecar exit code=${code} signal=${signal ?? "-"}`);
		});
	}

	private scheduleConnect(delayMs: number): void {
		if (this.restartTimer) clearTimeout(this.restartTimer);
		this.restartTimer = setTimeout(() => this.tryConnect(), delayMs);
		this.restartTimer.unref?.();
	}

	private tryConnect(): void {
		if (this.stopping) return;
		this.spawnChild();
		if (!this.child) return; // spawn 失败已置 offline
		this.client?.destroy();
		const client = new SidecarClient();
		this.client = client;
		this.outbox.setClient(client);
		this.setStatus(this.budget.used ? "restarting" : "starting", "connecting pipe");
		const tokenU64 = tokenToU64(this.deps.token);

		client.on("ack", (ack) => {
			if (client !== this.client) return; // 旧客户端迟到事件
			if (ack.protocolVersion !== PROTOCOL_VERSION) {
				// 版本不匹配：停在 rejected 让用户升级，而非无限重连
				this.setStatus("rejected", `protocolVersion ${ack.protocolVersion} != ${PROTOCOL_VERSION}`);
				client.destroy();
				return;
			}
			this.budget.reset();
			this.ack = {
				capabilities: ack.capabilities,
				appVersion: ack.appVersion,
				windowsEdition: ack.windowsEdition,
				degraded: ack.degraded,
			};
			this.setStatus("online", "");
			// 断线恢复补发（§9.4）：窗口注册 → 全量配置 → 最近批注快照
			this.registerWindows();
			this.outbox.resend();
		});
		client.on("rejected", (status) => {
			// GSIP 层拒绝：token 不符/版本被拒/报文畸形——重试无意义，停下等人工
			const names: Record<number, string> = { 1: "token", 2: "version", 3: "malformed" };
			this.setStatus("rejected", `GSIP handshake rejected: ${names[status] ?? status}`);
			client.destroy();
		});
		client.on("control", (msg) => {
			if (msg.kind === "health") {
				const h = msg as { replyTo: number | null };
				if (h.replyTo !== null) this.outbox.acked(h.replyTo);
			} else if (msg.kind === "degrade") {
				const m = msg as { feature?: string; reason?: string };
				this.emit("degrade", String(m.feature ?? "?"), String(m.reason ?? "?"));
			} else if (msg.kind === "fatal") {
				this.setStatus("rejected", `fatal: ${JSON.stringify(msg)}`);
				client.destroy();
			}
		});
		client.on("protocolError", (err) => {
			// 帧编解码层面的错误 = 线格式漂移，重试不会自愈 → rejected；
			// 传输层普通错误（ECONNREFUSED 等）交给随后的 close → handleFailure 重连
			if (err instanceof FrameCodecError) this.setStatus("rejected", `codec: ${err.message}`);
		});
		client.on("close", (reason) => {
			if (client !== this.client) return; // 旧客户端的迟到事件
			this.client = null;
			this.outbox.setClient(null);
			if (this.stopping) return;
			if (this.status === "rejected") return; // 拒绝态不自动重连
			this.handleFailure(`closed: ${reason}`);
		});

		client.connect({
			pipePath: this.pipePath,
			token: tokenU64,
			helloBody: {
				appVersion: this.deps.appVersion,
				pid: process.pid,
				settings: this.deps.buildHelloSettings(),
			},
		});
	}

	private handleFailure(detail: string): void {
		this.ack = null;
		const delay = this.budget.planFailure();
		if (delay === null) {
			this.setStatus("offline", `${detail}; retries exhausted in window, use tray→retry`);
			return;
		}
		this.setStatus("restarting", `${detail}; retry in ${delay}ms`);
		this.spawnChild();
		this.scheduleConnect(delay);
	}

	/** 手动重试（托盘菜单 / 主开关重新开启时调用）。 */
	retry(): void {
		this.budget.reset();
		this.start();
	}

	/** 显示器/窗口变化时重新注册（windows.register 全量快照）。 */
	registerWindows(): void {
		this.outbox.registerWindows(this.deps.buildWindows());
	}

	sendConfigUpdate(settings: Record<string, unknown>): void {
		this.outbox.updateConfig(settings);
	}

	sendRenderSync(seq: number, annotations: RenderAnnotation[]): void {
		this.outbox.syncRender(seq, annotations);
	}

	sendMaster(enabled: boolean): void {
		this.outbox.masterSet(enabled);
	}

	sendZoomEnabled(enabled: boolean): void {
		this.outbox.zoomEnabledSet(enabled);
	}

	sendMagnifier(enabled: boolean, zoom: number, width = 240, height = 160): void {
		this.outbox.magnifierSet(enabled, zoom, width, height);
	}

	sendTextFocus(focused: boolean): void {
		this.outbox.textFocusSet(focused);
	}

	/** 关停：管道发 shutdown（reason 入载荷），超时后 kill 兜底，绝不留孤儿进程。 */
	async stop(killGraceMs = 1500): Promise<void> {
		this.stopping = true;
		if (this.restartTimer) clearTimeout(this.restartTimer);
		this.restartTimer = null;
		const client = this.client;
		if (client) {
			await client.shutdown("app-quit", 600);
			this.client = null;
			this.outbox.setClient(null);
		}
		const child = this.child;
		if (!child) {
			this.setStatus("stopped", "");
			return;
		}
		const exited = await new Promise<boolean>((resolve) => {
			const timer = setTimeout(() => resolve(false), killGraceMs);
			timer.unref?.();
			child.once("exit", () => {
				clearTimeout(timer);
				resolve(true);
			});
		});
		if (!exited) {
			// Windows 下 kill() 即 TerminateProcess；sidecar 的 Drop 清理仍会跑（句柄级回收）
			child.kill();
		}
		this.child = null;
		this.setStatus("stopped", "");
	}
}
