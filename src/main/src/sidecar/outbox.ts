/**
 * 出站消息簿记：从 supervisor 拆出的“发送 + 断线补发”层。
 *
 * 记住最近一次 config.update（含内部 version）与最近一次 annotation.render.sync，
 * 重连拿到 hello_ack 后由 resend() 补发（§9.4）；windows.register 每次现取快照不单记。
 * pendingAcks 记录已发出、等待 health.replyTo 回执的帧 seq → 诊断标签——骨架只做簿记，
 * 未做超时重发（M2 缺口，见 REPORT）。
 *
 * 发送门闩（批 1）：只有连接 online 才写帧。握手期写帧会被服务端判「message before
 * hello」→ fatal NotHandshaked，连接被打进 rejected 且不再自动重连（client.ts 状态机注释）。
 */

import { MessageType } from "./frames.js";
import type { SidecarClient } from "./client.js";
import type { RenderAnnotation, RegisteredWindow } from "./types.js";

export class Outbox {
	private client: SidecarClient | null = null;
	private configVersion = 0;
	private lastConfig: Record<string, unknown> | null = null;
	private lastRenderSync: { seq: number; annotations: RenderAnnotation[] } | null = null;
	/** 最后一次 textFocus 意图：握手/重连窗口内被门闩丢弃时，重连后补发（批 1 OCR）。 */
	private lastTextFocus: boolean | null = null;
	private pendingAcks = new Map<number, string>();

	/** 换绑当前连接；tx seq 每客户端从 0 重启，旧连接的在途回执记账一律作废。 */
	setClient(client: SidecarClient | null): void {
		this.client = client;
		this.pendingAcks.clear();
	}

	private track(seq: number | null | undefined, label: string): void {
		if (seq !== null && seq !== undefined) this.pendingAcks.set(seq, label);
	}

	/** online 才直写；否则静默丢弃。凡被丢弃后又必须长期生效的消息，都要像下面几个方法一样留快照，
	 * 由 resend() 补发——否则「静默丢弃」就变成「状态永久漂移」（config / render.sync / textFocus 三处）。 */
	private send(code: number, kindTag: string, body: Record<string, unknown>): void {
		if (!this.client || this.client.currentState !== "online") return;
		this.track(this.client.sendKind(code, kindTag, body), kindTag);
	}

	updateConfig(settings: Record<string, unknown>): void {
		this.configVersion += 1;
		this.lastConfig = settings;
		this.send(MessageType.ConfigUpdate, "config.update", {
			version: this.configVersion,
			config: settings,
		});
	}

	syncRender(seq: number, annotations: RenderAnnotation[]): void {
		this.lastRenderSync = { seq, annotations };
		this.send(MessageType.AnnotationRenderSync, "annotation.render.sync", { seq, annotations });
	}

	registerWindows(windows: RegisteredWindow[]): void {
		this.send(MessageType.WindowsRegister, "windows.register", { windows, demoDisplayId: null });
	}

	masterSet(enabled: boolean): void {
		this.send(MessageType.MasterSet, "master.set", { enabled });
	}

	zoomEnabledSet(enabled: boolean): void {
		this.send(MessageType.ZoomEnabledSet, "zoom.enabled.set", { enabled });
	}

	/** 放大镜：zoom 用 magnifier.scale，width/height 为逻辑像素（骨架默认值，M2 进设置面板）。 */
	magnifierSet(enabled: boolean, zoom: number, width = 240, height = 160): void {
		this.send(MessageType.MagnifierSet, "magnifier.set", { enabled, zoom, width, height });
	}

	textFocusSet(focused: boolean): void {
		this.lastTextFocus = focused;
		this.send(MessageType.InputTextFocusSet, "input.textFocus.set", { focused });
	}

	acked(replyTo: number): void {
		this.pendingAcks.delete(replyTo); // 送达确认（骨架只做簿记）
	}

	/** 断线恢复补发（§9.4）：全量配置 + 最近批注快照；windows.register 由调用方现取。 */
	resend(): void {
		if (!this.client) return;
		if (this.lastConfig) {
			this.send(MessageType.ConfigUpdate, "config.update", {
				version: this.configVersion,
				config: this.lastConfig,
			});
		}
		if (this.lastRenderSync) {
			this.send(MessageType.AnnotationRenderSync, "annotation.render.sync", this.lastRenderSync);
		}
		// 标注态在握手期进入时，拾取暂停帧会被门闩丢弃；不补发则 sidecar 一直以为焦点不在文本区，
		// 与 overlay 已前台交互长期不一致（用户退出再进一次标注态才恢复）。
		if (this.lastTextFocus !== null) {
			this.send(MessageType.InputTextFocusSet, "input.textFocus.set", { focused: this.lastTextFocus });
		}
	}
}
