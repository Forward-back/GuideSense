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
import { FrameCodecError, MessageType, scriptStatusFromPayload, shortcutFromPayload, spotShownFromPayload } from "./frames.js";
import { ReconnectBudget } from "./backoff.js";
import { Outbox, sidecarSettingsSnapshot } from "./outbox.js";
import { tokenToU64 } from "./token.js";
import { degradeFromMessage, mergeDegraded, upsertDegrade } from "./degrade.js";
import type { Capabilities, DegradeInfo, RenderAnnotation, ShapeSetBody } from "./types.js";
import type { ErrorCode } from "@guidesense/shared";
import type { ScriptStatusInfo, SidecarSnapshot, SidecarStatus, SupervisorDeps, SupervisorEvents } from "./status.js";

/**
 * Fatal 中只有这三类是「配置或版本层面」的拒绝，重连不会自愈，停在 rejected 等人工处理。
 * 其余 Fatal（含批 1 驱动线程因持续反压自杀时发的 `INTERNAL`）意味着进程还活着但视图链路
 * 已死：停在 rejected 会把可自愈的故障转嫁成「用户手动点重试」，故走失败路径重连补发。
 */
// 类型标注取自生成物 ErrorCode（真相源 native/crates/gs-protocol）：写错一个字母编译期就报，
// 否则会静默判成「可自愈」→ 本应停 rejected 的配置类拒绝变成无限重连（批 1 OCR）。
const TERMINAL_FATAL_CODES: readonly ErrorCode[] = ["TOKEN_REJECTED", "VERSION_MISMATCH", "BAD_MAGIC"];

/** 供单测直接判定（不依赖连接状态）。 */
export function isTerminalFatal(code: string): boolean {
	return (TERMINAL_FATAL_CODES as readonly string[]).includes(code);
}

export type { SidecarSnapshot, SidecarStatus } from "./status.js";

export class SidecarSupervisor extends EventEmitter<SupervisorEvents> {
	private child: ChildProcess | null = null;
	private client: SidecarClient | null = null;
	private status: SidecarStatus = "stopped";
	private detail = "";
	private ack: { capabilities: Capabilities; appVersion: string; windowsEdition: string; degraded: DegradeInfo[] } | null =
		null;
	/** 运行期 degrade 帧台账（hello_ack.degraded 之外的部分）；换连接即作废，等新 hello_ack 重报。 */
	private liveDegrades: DegradeInfo[] = [];
	/** 批 5C C3：最近一次 `script.status`（设置页的回显真相）。换连接/换进程清零——
	 *  新 sidecar 还不知道脚本好坏，留着旧值会让设置页在最坏情况下显示「生效中」。 */
	private scriptStatus: ScriptStatusInfo | null = null;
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
			degraded: mergeDegraded(this.ack?.degraded ?? [], this.liveDegrades),
			scriptStatus: this.scriptStatus,
		};
	}

	private setStatus(status: SidecarStatus, detail: string): void {
		this.status = status;
		this.detail = detail;
		// 批 5C C3 收口轮（OCR 中危）：脚本装载结果的作废**集中在这里**，不能只写在
		// `handleFailure()` 里——terminal fatal（`TERMINAL_FATAL_CODES`）、GSIP 握手被拒、
		// `protocolVersion` 不符这几条分支都只调 `setStatus("rejected", …)` 就走人，
		// 于是 `getSnapshot()` 会带着**上一连接**的 `scriptStatus`（很可能是 `running`）
		// 交给设置页，sidecar 都死了还显示「生效中」——正是本字段注释要避免的情形。
		if (status !== "online") this.scriptStatus = null;
		this.emit("status", this.getSnapshot());
	}

	start(): void {
		this.stopping = false;
		this.budget.reset();
		this.liveDegrades = [];
		this.scriptStatus = null;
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
			// 能力位定档必须**早于** `setStatus("online")`：`setStatus` 是同步 `emit("status")`，
			// `index.ts` 的 online 边沿监听器当场就会跑 `resetScriptDispatchState()` +
			// `onSettingsChanged()` → `dispatchScript()` → `outbox.scriptSet()`；而此刻
			// `client.state` 已是 online（`client.ts` 的 `onAck` 先置状态再 emit ack），帧真会写进管道。
			// 顺序错了闸门就等于没装：对面是不带 `scriptSandbox` 的老 sidecar 时第一条 `0x13`
			// 照发 → `Fatal{InvalidJson}` → 白多一轮 restarting + 重连（OCR 批 5C C3 高危）。
			this.outbox.setScriptAllowed(ack.capabilities.scriptSandbox === true);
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
			// 同 ack/close 的迟到事件口径（批 1 OCR）：一个 chunk 内逐帧同步 emit，fatal 分支会把
			// this.client 置 null 并起新连接；此时旧连接的后续帧（degrade/fatal）若继续处理，会污染
			// 新连接的 liveDegrades 并二次消耗退避额度。
			if (client !== this.client) return;
			if (msg.kind === "health") {
				const h = msg as { replyTo: number | null };
				if (h.replyTo !== null) this.outbox.acked(h.replyTo);
			} else if (msg.kind === "degrade") {
				const info = degradeFromMessage(msg as unknown as Record<string, unknown>);
				this.liveDegrades = upsertDegrade(this.liveDegrades, info);
				this.emit("degrade", info.feature, info.reason);
			} else if (msg.kind === "fx.spot.shown") {
				// 批 5C C2.5：聚光压暗层的上屏/下屏边沿。压暗层是特效线程建的 Rust 分层窗，
				// 控制面光看设置提交时机不知道「亮了没有」（建层在下一拍，失败还退避重试），
				// 故由 sidecar 在边沿上发一条。本层不判层序，只收口字段并转发（消费侧
				// `state.onSpotShownEdge`）。放在 `client !== this.client` 守卫之后：
				// 旧连接的迟到边沿不得重排新连接的层序。
				const ev = spotShownFromPayload(msg as unknown as Record<string, unknown>);
				if (ev) this.emit("fxSpotShown", ev.shown, ev.gen);
			} else if (msg.kind === "script.status") {
				// 批 5C C3：脚本装载结果（0x8B，只在边沿推）。与 `fx.spot.shown` 同一套口径：
				// 本层只收口字段 + 记账 + 转发，「怎么提示」由消费侧（设置页）决定。
				// 日志只落 `state`/`gen`——`reason` 可能含脚本源码片段，AGENTS.md 安全基线
				// 把它与屏幕内容归同类（`gs-protocol/src/script.rs:7`），不得进运行日志。
				const st = scriptStatusFromPayload(msg as unknown as Record<string, unknown>);
				if (st) {
					this.scriptStatus = st;
					this.emit("scriptStatus", st);
				}
			} else if (msg.kind === "input.shortcut") {
				// 批 3：钩子解析出的快捷键动作（Rust 是真相源，动作表漂移由单测钉住）。
				// 抬起沿也转发：是否只在按下沿触发由消费侧（hotkeys.dispatchHotkeyAction）决定，
				// 这里不替调用方做语义判断——本层只做传输与簿记。载荷字段在此收口成强类型。
				const sc = shortcutFromPayload(msg as unknown as Record<string, unknown>);
				if (sc) this.emit("inputShortcut", sc.action, sc.pressed);
			} else if (msg.kind === "input.passthrough") {
				// 透传回执（本轮按键交回应用）：目前没有 UI 消费者，接住但不转发。
				// 这条分支的作用是把协议里的消息种类**显式命名**下来（grep 得到、批 6 空格
				// 穿透要消费的就是它）；未命名的 kind 本来也会被这条 if 链静默丢掉，
				// 没有单独的 unknown 告警分支（OCR 批 3 #17 修正原先的说法）。
			} else if (msg.kind === "fatal") {
				const code = String((msg as { code?: string }).code ?? "");
				const detail = `fatal: ${JSON.stringify(msg)}`;
				// 先摘当前客户端：destroy 触发的 close 若再走失败路径会双份退避、双份重连
				this.client = null;
				this.outbox.setClient(null);
				client.destroy();
				if (isTerminalFatal(code)) this.setStatus("rejected", detail);
				else this.handleFailure(detail);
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
				// 批 5C C3：hello 快照同样剥掉 `fx.script`——脚本正文只走 `script.set`，
				// 而 hello 的 settings 字段会被 sidecar 整份记进诊断/日志（安全基线：不落用户内容）。
				settings: sidecarSettingsSnapshot(this.deps.buildHelloSettings()),
			},
		});
	}

	private handleFailure(detail: string): void {
		this.ack = null;
		this.liveDegrades = []; // 旧连接的降级不跨连接存活：重连后由新 hello_ack + 新 degrade 帧重报
		this.scriptStatus = null; // 同上：新进程还没装载过脚本，旧结果不得回显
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

	/** 批 5A：尺寸取自设置项 `magnifier.sizeLogicalPx`，不再有硬编码默认值。 */
	sendMagnifier(
		enabled: boolean,
		zoom: number,
		widthLogical: number,
		heightLogical: number,
	): void {
		this.outbox.magnifierSet(enabled, zoom, widthLogical, heightLogical);
	}

	sendTextFocus(focused: boolean): void {
		this.outbox.textFocusSet(focused);
	}

	/**
	 * 批 5B：光标特效三开关。载荷里**不带**总开关 —— `enabled` 由 sidecar 在 `master.set`
	 * 处唯一合成（`native/crates/gs-sidecar/src/server.rs` 的 `fx_effective`），
	 * 主进程这边再与一次就会变成两个执行点，重开总开关时容易漂。
	 */
	sendFx(highlightRing: boolean, ripple: boolean, spotlight: boolean): void {
		this.outbox.fxSet(highlightRing, ripple, spotlight);
	}

	/** 批 5B：特效样式，载荷形状取设置页 `fx.ringParams`；越界夹取在 sidecar 侧并回 Degrade。 */
	sendFxStyle(params: Record<string, unknown>, error: string | null = null): void {
		this.outbox.fxStyle(params, error);
	}

	/**
	 * 批 5C C3：用户特效脚本，专用消息 `script.set`（0x13）。`source` 传空串 = 停用并回内置样式
	 * （owner 第九轮问答卡：不塞进 `config.update`；空串在 outbox 里编成协议的 `source:null`）。
	 * 校验、装载、超时停用都在 Rust 侧，本层不判 JS 语法，也不落正文（见上面 `script.status` 注释）。
	 */
	sendScript(source: string): boolean {
		return this.outbox.scriptSet(source);
	}

	/**
	 * 批 5C C1：统一形状通道，两个 target 各自落槽（真相源 `gs-protocol` 的 `ShapeSet`）：
	 * `"magnifier"` 由放大镜线程把形状贴到透镜窗口区域（批 5C C1），`"spotlight"` 挖聚光遮罩的洞
	 * （批 5C C2 起真绘制）。顶点归一化到 `[-1,1]`、半径逻辑像素，
	 * **夹取与非法判定在 sidecar 侧**，这里不重复校验。
	 */
	sendShape(target: ShapeSetBody["target"], shape: ShapeSetBody["shape"]): void {
		this.outbox.shapeSet(target, shape);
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
