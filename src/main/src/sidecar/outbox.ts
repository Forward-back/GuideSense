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
import type { FxSetBody, FxStyleBody, MagnifierSetBody, RenderAnnotation, RegisteredWindow, ShapeSetBody, ScriptSetBody, WindowTargetSetBody } from "./types.js";

/**
 * 送给 sidecar 的设置快照：**剥掉 `fx.script`**（批 5C C3）。
 *
 * 为什么必须剥：脚本正文是用户内容，而 `config.update` / `hello.settings` 这两条载荷会被
 * sidecar 与控制面诊断整份写进运行日志——AGENTS.md 安全基线「日志不落屏幕内容与标注内容」
 * 覆盖用户脚本（定案与推论见 `native/crates/gs-protocol/src/script.rs:3-8`）。owner 第九轮
 * 问答卡因此把脚本单独走 `script.set`（0x13）。剥在这里而不是在调用方剥：`lastConfig` 一旦
 * 带过正文，`resend()` 就会在重连时把它再发一遍，静默漏。
 * 返回浅拷贝——不改动调用方传进来的设置对象（那是主进程的活动快照，还要进渲染层快照）。
 */
export function sidecarSettingsSnapshot(settings: Record<string, unknown>): Record<string, unknown> {
	if (!("fx.script" in settings)) return settings;
	const rest: Record<string, unknown> = { ...settings };
	delete rest["fx.script"];
	return rest;
}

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
	/** 最后一次脚本请求（批 5C C3）。单槽合并同 `fxStyle`：快速连改只留最后一份，
	 *  重连补发也只补最后一份——脚本正文可能几十 KB，逐份补发既没意义又白占控制队列。 */
	private lastScript: ScriptSetBody | null = null;
	/** `script.set` 的代际分配器（协议要求控制面自增，`gs-protocol/src/script.rs:29`）。
	 *  **只在 `scriptSet()` 里加**，`resend()` 补的是同一份内容、必须沿用原 gen，
	 *  否则重连补发会把 sidecar 已回报的那一代顶成新代，迟到的旧状态反而被判成新鲜。 */
	private scriptGen = 0;
	/** 本条连接上**真的发出去过**的脚本代际（OCR 批 5C C3 中危）。`null` = 这条连接还没发过。
	 *  `resend()` 用它去重：online 边沿上 `dispatchScript()` 会先直发一次，紧接着的补发若不再查重，
	 *  就等于把最多 256 KiB 的正文在管道上跑两遍，而且第一遍还抢在 `config.update`/`fx.style.params`
	 *  之前——与下方补发顺序的注释正好相反。换绑连接时清零（`setClient`）。 */
	private scriptSentGen: number | null = null;
	/** 对面是否带 `script.set`（批 5C C3，OCR 中危 2）。由 `SidecarSupervisor` 在收到 `hello_ack`
	 *  时按 `capabilities.scriptSandbox === true` 定档；默认放行，因为首连前根本没有对面可发。
	 *  关掉时 `scriptSet()` 直接不动槽、不加代际——一份发不出去也不该记账的脚本，
	 *  留着只会让「升级到带脚本能力的 sidecar」之后重放一个用户早已丢弃的草稿。 */
	private scriptAllowed = true;
	/** 最后一次钉住的舞台目标（批 6B）。`null` = 从没钉过，或用户显式解钉回自动跟随。
	 *  ⚠ **不随 `setClient()` 作废**：这是用户意图，要跨连接存活（理由见 `resend()` 里的窗口分支）。 */
	private lastWindowTarget: number | null = null;
	/** 用户是否**显式**设过钉住目标（批 6B，OCR 中危）。`lastWindowTarget === null` 把「从没钉过」
	 *  与「显式解钉」合并成同一档，可这两者对 sidecar 不是一回事：钉住态是**进程级**的
	 *  `PROC_TARGET`（`stage_target.rs:69`），同进程重连（`Fatal` 只销毁 client、子进程还活着）时
	 *  它仍停在上次的窗口上。若解钉不补发，就会出现「UI 显示自动跟随、舞台还钉着旧窗」的单向漂移
	 *  ——钉住会补发、解钉不会。本标志只影响补发，不影响帧本身。 */
	private windowTargetKnown = false;
	/** 对面是否带 `window.target.set`（批 6B）。由 `SidecarSupervisor` 在收到 `hello_ack` 时按
	 *  `capabilities.windowTarget === true` 定档；默认放行，因为首连前根本没有对面可发——
	 *  口径与理由同上面的 `scriptAllowed`（老 sidecar 收到未知帧头会回 `Fatal{InvalidJson}` 断连）。
	 *  关掉时两个窗口方法都不落帧、`windowTargetSet()` 也不进槽：一个发不出去也不该记账的钉选，
	 *  留着只会让「升级到带该能力的 sidecar」之后重放一个用户早已放弃的目标。 */
	private windowTargetAllowed = true;
	private pendingAcks = new Map<number, string>();

	/** 换绑当前连接；tx seq 每客户端从 0 重启，旧连接的在途回执记账一律作废。 */
	setClient(client: SidecarClient | null): void {
		this.client = client;
		this.pendingAcks.clear();
		this.scriptSentGen = null;
	}

	/** 由 supervisor 在 `hello_ack` 后调用：对面不带脚本能力就掐掉这条通道（防 `Fatal` 断连）。 */
	setScriptAllowed(allowed: boolean): void {
		this.scriptAllowed = allowed;
	}

	/** 由 supervisor 在 `hello_ack` 后调用：对面不带窗口目标能力就掐掉这两条通道（批 6B，防 `Fatal` 断连）。 */
	setWindowTargetAllowed(allowed: boolean): void {
		this.windowTargetAllowed = allowed;
	}

	private track(seq: number | null | undefined, label: string): void {
		if (seq !== null && seq !== undefined) this.pendingAcks.set(seq, label);
	}

	/** online 才直写；否则静默丢弃。凡被丢弃后又必须长期生效的消息，都要像下面几个方法一样留快照，
	 * 由 resend() 补发——否则「静默丢弃」就变成「状态永久漂移」（config / render.sync / textFocus 三处）。 */
	private send(code: number, kindTag: string, body: Record<string, unknown>): boolean {
		if (!this.client || this.client.currentState !== "online") return false;
		this.track(this.client.sendKind(code, kindTag, body), kindTag);
		return true;
	}

	updateConfig(raw: Record<string, unknown>): void {
		this.configVersion += 1;
		// 批 5C C3：剥掉 `fx.script` 再记账——`lastConfig` 同时是 `resend()` 的补发载荷，
		// 脚本正文只能经 `scriptSet()` 走 `script.set`（理由见 `sidecarSettingsSnapshot`）。
		const settings = sidecarSettingsSnapshot(raw);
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

	/** 形状通道（批 5C C1/C2）：`magnifier` 贴宿主窗区域，`spotlight` 挖聚光遮罩，两边都真生效。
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

	/**
	 * 用户特效脚本（批 5C C3，专用消息 `script.set`，不进 config.update）。返回值表示**闸门是否
	 * 放行**（不等于已写进管道：未 online 时 `send()` 丢弃并留给 `resend()`），调用方据此决定
	 * 要不要打「已下发」日志——别让日志说没有发生过的事。
	 * 合并口径同 `fxStyle`：单槽只留最后一份，重连补发也只补最后一份。
	 * `source` 传空串即「回内置样式」——这里归一成 `null`（协议里 None 才是停用，
	 * `""` 靠 sidecar 的 `trim` 兜底；显式发 null 让两条路径都落在同一个线上值）。
	 */
	scriptSet(source: string): boolean {
		// 能力位闸门（批 5C C3，OCR 中危 2 的正解）：不带 `script.set` 的老 sidecar 收到 0x13 会
		// 解码失败回 `Fatal{InvalidJson}` **断连**——比脚本不生效严重得多。闸门只放这一处：
		// 设置页隐藏（`script-panel.tsx`）是体验，这里才是防断连的那道。
		// 默认放行（首连前的设置改动照常入槽，ack 定档后由 `resend()` 决定发不发）。前提是靠
		// `supervisor.ts` 的 ack 处理把 `setScriptAllowed()` 排在 `setStatus("online")` **之前**——
		// `setStatus` 是同步 emit，online 边沿会立刻跑 `dispatchScript()`，顺序颠倒这道闸门就被绕过（OCR 批 5C C3 高危）。
		if (!this.scriptAllowed) return false;
		this.scriptGen += 1;
		this.lastScript = { source: source === "" ? null : source, gen: this.scriptGen };
		// 只有真的写进这条连接才记账：`send()` 在未 online 时静默丢弃，那种情况必须留给
		// `resend()` 补（否则「离线时改的脚本」就永久丢了）。
		const written = this.send(MessageType.ScriptSet, "script.set", this.lastScript);
		if (written) this.scriptSentGen = this.scriptGen;
		return true;
	}

	/** 最近一次脚本请求（返回副本，理由同 `lastMagnifierPayload`）。`gen` 让调用方能把
	 *  回传的 `script.status` 对回「哪一次保存」（协议里的用途，`script.rs:27-28`）。 */
	lastScriptPayload(): ScriptSetBody | null {
		return this.lastScript ? { ...this.lastScript } : null;
	}

	/**
	 * 候选窗口枚举请求（批 6B，`window.list.req` 0x14，载荷恒为 `{}`）。返回值表示**闸门是否放行**
	 * （不等于已写进管道：未 online 时 `send()` 丢弃），口径同 `scriptSet()` 的第一行注释。
	 * **故意不进 `resend()`**：这是一句「现在给我一份快照」的按需请求，重连时补发一份**上个连接**的
	 * Z 序列表比不发更糟（用户会钉到一个已经不在的窗口上）。设置页重开或点刷新会再要一次。
	 */
	windowListReq(): boolean {
		if (!this.windowTargetAllowed) return false;
		// 与 `scriptSet()` 同口径：返回值只代表闸门放行，不代表已写进管道。「刚查完 online 就断线」
		// 的竞态下丢一帧是可接受的（设置页有刷新入口，且本帧故意不进补发槽——见上方注释）。
		this.send(MessageType.WindowListReq, "window.list.req", {});
		return true;
	}

	/**
	 * 钉住 / 解除钉住演示窗口（批 6B，`window.target.set` 0x15）。`hwnd = null` = 解钉回自动跟随
	 * （协议里的 None，`window.rs:72`），不是「撤回这次请求」。返回值同上：只表示闸门放行。
	 * 与 `scriptSet()` 的另一处区别：窗口目标**没有代际可分配**——Rust 侧是幂等的单值写入
	 * （`native/crates/gs-sidecar/src/stage_target.rs:38` 的 `set_target`），故只需记最后一个值，
	 * 重复补发也无害。句柄的存活与可捕获性判定全在 sidecar 侧，本层不校验、也不碰标题。
	 */
	windowTargetSet(hwnd: number | null): boolean {
		if (!this.windowTargetAllowed) return false;
		this.lastWindowTarget = hwnd;
		this.windowTargetKnown = true;
		const body: WindowTargetSetBody = { hwnd };
		// 同上：闸门放行即算成功。未 online 时这帧被丢弃，但意图已入槽，`resend()` 上线后补发——
		// 若把 `send()` 的 false 透出去，调用方会把「离线期间的改选」当失败回滚，与「意图跨连接存活」
		// 的设计正好相反（OCR 高危 4）。
		this.send(MessageType.WindowTargetSet, "window.target.set", body);
		return true;
	}

	/** 当前钉住意图（`null` = 自动跟随）。设置页初值与 `resend()` 都读它；标量无需返回副本。 */
	lastWindowTargetPayload(): number | null {
		return this.lastWindowTarget;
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
		// 批 5C C3：本分支是脚本补发的**兜底位**，排在固定序最末（config → render.sync → textFocus
		// → magnifier → fx → fxStyle → shape → **script**），设计意图是「先发样式再发脚本」——
		// 装载要读已就位的环半径/环宽做基准（`fxjs.rs` 的 `frame()`）。
		// 但**重连路径上通常轮不到这里**：`index.ts` 的 online 边沿监听器先跑 `resetScriptDispatchState()`
		// + `onSettingsChanged()` → `dispatchScript()` → `scriptSet()`，那一帧已经发出去并把
		// `scriptSentGen` 追平，故本分支当场是无操作（OCR 批 5C C3 收口轮点出的注释与实现不一致）。
		// 于是线上真实序往往是 `script.set` 抢在 `windows.register` / `config.update` 之前，
		// 且每重连一次 `scriptGen` 自增一次（`scriptSet()` 干的），不是「沿用旧 gen」。
		// 这无害：`fxloop.rs` 是逐帧把脚本结果并进当前 `RingStyle`，不依赖补发次序；renderer 也不拿
		// `gen` 做匹配。真正需要本分支的是「离线期间改了脚本」——那次 `scriptSet()` 的 `send()` 返回
		// false、`scriptSentGen` 没追平，上线后由这里按**同一个 gen**补发（同一次保存保持为同一次保存）。
		if (this.scriptAllowed && this.lastScript && this.scriptSentGen !== this.lastScript.gen) {
			if (this.send(MessageType.ScriptSet, "script.set", this.lastScript)) {
				this.scriptSentGen = this.lastScript.gen;
			}
		}
		// 批 6B：钉住的演示窗口排在最末补发。这一条与上面的 `script.set` **理由相反**，别把那边的口径抄过来：
		// 脚本有**设置来源**——`index.ts` 的 online 边沿会跑 `onSettingsChanged()` → `dispatchScript()`
		// 重发一帧，所以本分支在重连路径上通常是无操作、只是「离线期间改过」的兜底。钉住值没有这种来源：
		// 它不进 settings（ADR-0009 补充 5：跨重启不持久化，HWND 不跨进程有效），控制面里唯一的副本
		// 就是 `lastWindowTarget`，`resend()` 是它唯一的再送达路径。
		// 具体对上谁：钉住态在 sidecar 侧是**进程级**单份 `PROC_TARGET`，换连接不会丢
		// （`native/crates/gs-sidecar/src/stage_target.rs:14-15`「重连会新建 StageControl，而已选定的
		// 演示窗口不该随连接生命周期丢失」）——真正会丢的是 sidecar **进程**被重拉（崩溃恢复、托盘重试、
		// 总开关重开走到 `spawnChild`）：新进程 `PROC_TARGET` 归 0 即自动跟随，而这边还记着用户钉过谁。
		// 不补发的表现就是「重连一次，演示窗口静默跟丢」，且 UI 上看不出区别。
		// 同进程重连时这一帧是幂等重写同一个句柄（`set_target` 单值写入），无害，故不记代际也不去重。
		// 反过来说 `window.list.req` 不补发（见该方法注释）：请求是「此刻给我一份快照」，
		// 补一份上个连接的 Z 序列表比不发更糟。
		// 判据用 `windowTargetKnown` 而不是 `lastWindowTarget !== null`：后者会让「用户显式点了
		// 自动跟随」这次写入丢失——同进程重连时 sidecar 仍钉着旧窗，而 UI 显示自动跟随，
		// 漂移是单向的（钉住补发、解钉不补发）。`hwnd: null` 在 Rust 侧就是 `set_target(0)`，幂等。
		if (this.windowTargetAllowed && this.windowTargetKnown) {
			this.send(MessageType.WindowTargetSet, "window.target.set", { hwnd: this.lastWindowTarget });
		}
	}
}
