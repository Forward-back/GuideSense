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
import type { FxSetBody, FxStyleBody, MagnifierSetBody, RenderAnnotation, RegisteredWindow, ShapeSetBody } from "./types.js";

export class Outbox {
	private client: SidecarClient | null = null;
	private configVersion = 0;
	private lastConfig: Record<string, unknown> | null = null;
	private lastRenderSync: { seq: number; annotations: RenderAnnotation[] } | null = null;
	/** 最后一次 textFocus 意图：握手/重连窗口内被门闩丢弃时，重连后补发（批 1 OCR）。 */
	private lastTextFocus: boolean | null = null;
	/** 最后一次放大镜请求（批 5A；载荷形状单一真相源 = `MagnifierSetBody`，
	 *  其中 `width`/`height` 是**逻辑像素**，物理换算在 sidecar 侧按光标屏 DPI 做）。
	 *  sidecar 重启后 `LensReq` 回到「关 + 1.75x/280×210」，
	 *  不补发就会出现「设置页开着、屏幕上没有透镜」的静默漂移（同 `lastTextFocus` 那条理由）。 */
	private lastMagnifier: MagnifierSetBody | null = null;
	/** 最后一次特效开关与样式（批 5B）。同放大镜一类：sidecar 重启即失忆，
	 *  不补发就会出现「设置页勾着高亮环、屏幕上没有环」的静默漂移。 */
	private lastFx: FxSetBody | null = null;
	private lastFxStyle: FxStyleBody | null = null;
	/** 最后一次形状请求（批 5C C1）。放大镜/特效形状存在 sidecar 线程里，重启即失忆，
	 *  与放大镜同属「不补发就静默漂移」的一类，故这里记账、`resend()` 补发。 */
	private lastShape = new Map<ShapeSetBody["target"], ShapeSetBody>();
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

	/**
	 * 放大镜：`zoom` 取 `magnifier.scale`，`width/height` 为**逻辑像素**（`magnifier.sizeLogicalPx`）。
	 * 批 5A 起不再有 240×160 的骨架默认值——尺寸真相源是设置项，sidecar 侧按光标所在屏 DPI
	 * 换算物理像素，先夹逻辑值 80..1200，再按当前显示器跨度夹一次
	 * （`native/crates/gs-sidecar/src/lensctl.rs` 的 `clamp_size` / `clamp_to_monitor`）。
	 */
	magnifierSet(enabled: boolean, zoom: number, widthLogical: number, heightLogical: number): void {
		this.lastMagnifier = { enabled, zoom, width: widthLogical, height: heightLogical };
		this.send(MessageType.MagnifierSet, "magnifier.set", this.lastMagnifier);
	}

	/** 测试与调用方读取最近一次放大镜载荷（返回**副本**：给活引用的话，调用方改字段
	 *  就等于开了一个绕过 `magnifierSet()` 的隐式写入口，会污染 `resend()` 的补发载荷，OCR 批 5A）。 */
	lastMagnifierPayload(): MagnifierSetBody | null {
		return this.lastMagnifier ? { ...this.lastMagnifier } : null;
	}

	textFocusSet(focused: boolean): void {
		this.lastTextFocus = focused;
		this.send(MessageType.InputTextFocusSet, "input.textFocus.set", { focused });
	}

	/** 光标特效三开关（`fx.highlightRing` / `fx.clickRipple` / `fx.spotlight`）。 */
	fxSet(highlightRing: boolean, ripple: boolean, spotlight: boolean): void {
		this.lastFx = { highlightRing, ripple, spotlight };
		this.send(MessageType.FxSet, "fx.set", this.lastFx);
	}

	/** 特效样式参数（`fx.ringParams`）。`error` 传非空即命令 sidecar 回落默认样式。 */
	fxStyle(params: Record<string, unknown>, error: string | null = null): void {
		// 槽里存副本，不存调用方对象：本类不变式是「`last*` 只能由本类方法改写」，
		// 否则调用方事后改 `params` 会污染重连补发的那一帧（OCR 批 5B 中危 8）。
		this.lastFxStyle = { params: structuredClone(params), error };
		this.send(MessageType.FxStyleParams, "fx.style.params", this.lastFxStyle);
	}

	/** 读取最近一次特效载荷（返回副本，理由同 `lastMagnifierPayload`）。 */
	lastFxPayload(): FxSetBody | null {
		return this.lastFx ? { ...this.lastFx } : null;
	}

	lastFxStylePayload(): FxStyleBody | null {
		// 深拷贝：`params` 允许嵌套 `ripple` 子对象，浅拷贝会让调用方改到槽里的内层（同 中危 8）。
		return this.lastFxStyle ? structuredClone(this.lastFxStyle) : null;
	}

	/** 形状通道（批 5C C1）：`target:"magnifier"` 真生效，`"spotlight"` 由 sidecar 回 Degrade 到 C2。
	 *  槽里存**深拷贝**——`vertices` 是数组，调用方事后 push 会改写重连要补发的那一帧（同中危 8 的理由）。
	 *  按 target 分槽：magnifier 与 spotlight 是两个互不相干的形状，共用一槽会让先下发的那份在
	 *  重连补发时被顶掉，放大镜形状静默丢失（OCR 批 5C C1；C2 接聚光后必踩）。 */
	shapeSet(target: ShapeSetBody["target"], shape: ShapeSetBody["shape"]): void {
		const payload: ShapeSetBody = { target, shape: shape ? structuredClone(shape) : null };
		this.lastShape.set(target, payload);
		this.send(MessageType.ShapeSet, "shape.set", payload);
	}

	/** 最近一次形状载荷（返回副本，理由同 `lastMagnifierPayload`）。省略 `target` 取最后写入的那个。 */
	lastShapePayload(target?: ShapeSetBody["target"]): ShapeSetBody | null {
		const hit =
			target === undefined
				? Array.from(this.lastShape.values()).pop() ?? null
				: this.lastShape.get(target) ?? null;
		return hit ? structuredClone(hit) : null;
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
		// 批 5A：放大镜同属「sidecar 重启即失忆」的一类，补发最近一次请求。
		// （`master.set` / `zoom.enabled.set` 有同样的重启漂移，属批 6 前的既有缺口，本批不动。）
		if (this.lastMagnifier) {
			this.send(MessageType.MagnifierSet, "magnifier.set", this.lastMagnifier);
		}
		// 批 5B：特效开关与样式同属「重启即失忆」，两条都补发（先开关后样式，与首启顺序一致）。
		if (this.lastFx) {
			this.send(MessageType.FxSet, "fx.set", this.lastFx);
		}
		if (this.lastFxStyle) {
			this.send(MessageType.FxStyleParams, "fx.style.params", this.lastFxStyle);
		}
		// 批 5C C1：形状存在 sidecar 的放大镜/特效线程里，重启即失忆，排在 magnifier.set 之后补发，
		// 让「先有透镜、再贴形状」与首启顺序一致（放大镜线程每拍比对形状，乱序也不会贴错）。
		// 固定 magnifier → spotlight 顺序补发，两个 target 各发各的槽（Map 插入序会让后发的顶掉先发的）。
		for (const target of ["magnifier", "spotlight"] as const) {
			const payload = this.lastShape.get(target);
			if (payload) {
				this.send(MessageType.ShapeSet, "shape.set", payload);
			}
		}
	}
}
