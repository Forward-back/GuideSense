/**
 * 侧车控制面消息类型（Electron 侧内部定义，最小集）。
 *
 * // 临时：协议类型由 native 生成后收敛到 src/shared/protocol/generated
 * （ts-rs 生成物已在 src/shared/src/protocol/generated/，骨架阶段仍用本文件的手写
 * 最小镜像，避免 renderer 间接依赖生成物；字段以 native/crates/gs-protocol/src/messages.rs
 * 为准，serde camelCase 后的 JSON 形状。收敛后删除本文件。）
 *
 * 线格式约定：
 * - 传输层先走 GSIP 18B/11B 握手（client.ts），token 只在握手层，不进 hello；
 * - JSON 帧 payload = UTF-8，serde 内部标签 `{ "kind": "<点号消息名>", ... }`（kind.rs wire_name）；
 * - 0x84 view.frame / 0x86 anchor.update 是二进制载荷；其余为 JSON。
 */

/** 能力位图（hello_ack.capabilities）。 */
export interface Capabilities {
	mirrorZoom: boolean;
	magnifier: boolean;
	capture: boolean;
	tracking: boolean;
	/**
	 * 用户特效脚本沙箱可用（批 5C C3，`script.set`/`script.status` 通道）。
	 * **可选**：老 sidecar 的 `hello_ack` 不带这个键，读出来就是 `undefined`；
	 * 消费方（`script-panel.tsx`）必须按「非 true 即不可用」处理，别把缺字段当能力位
	 * （OCR 批 5C C3 中危；真源 `native/crates/gs-protocol/src/messages.rs` 的 `script_sandbox: Option<bool>`）。
	 */
	scriptSandbox?: boolean;
	/**
	 * 显式选定演示窗口可用（批 6B，`window.list.req`/`window.target.set` 通道）。
	 * **可选**：老 sidecar 的 `hello_ack` 不带这个键，读出来就是 `undefined`；
	 * 消费方判据必须写 `=== true`，别把缺字段当能力位（同上面 `scriptSandbox` 的口径，
	 * 真源 `native/crates/gs-protocol` 的 `capabilities.window_target`）。
	 * false 时设置页应隐藏选择器，`outbox.windowListReq()`/`windowTargetSet()` 也不落帧——
	 * 不带这四条消息的 sidecar 收到未知帧头会解码失败回 `Fatal{InvalidJson}` 断连。
	 */
	windowTarget?: boolean;
	/**
	 * 输入钩子在场（`WH_MOUSE_LL` + `WH_KEYBOARD_LL`，批 3 随总开关装/摘）。
	 * false ⇒ 主进程的 `globalShortcut` 必须继续兜底快捷键（两边都不生效是最坏组合）。
	 */
	inputHooks: boolean;
}

/** 显示器摘要。缺口：native hello 载荷不含 displays，窗口/显示器经 windows.register 上报；
 * 本类型仅 WindowsManager.getDisplays() 诊断与未来 demoDisplayId 选择用。 */
export interface DisplayInfo {
	id: number;
	bounds: { x: number; y: number; width: number; height: number };
	scaleFactor: number;
	primary: boolean;
}

/** DegradeInfo（feature/reason 是生成枚举，骨架按字符串读，未识别值宽容）。 */
export interface DegradeInfo {
	feature: string;
	reason: string;
	detail: string;
}

/** 窗口注册条目（hwnd 仅标识不解引用；kind = "overlay" | "toolbar" | "settings"）。 */
export interface RegisteredWindow {
	hwnd: number;
	kind: string;
}

/* ---------------- Electron → sidecar（上行载荷，均已含 kind 标签体） ---------------- */

export interface HelloBody {
	protocolVersion: number;
	appVersion: string;
	pid: number;
	/** 全量设置快照（sanitizeSettings 之后）。缺口：hello 不带 displays——显示器经 windows.register 上报。 */
	settings: Record<string, unknown>;
}

export interface ConfigUpdateBody {
	/** 自增配置版本；health.configVersion 回报生效值。 */
	version: number;
	config: Record<string, unknown>;
}

export interface MasterSetBody {
	enabled: boolean;
}

/**
 * `magnifier.set` 载荷（单一真相源；`outbox.ts` 的 `lastMagnifier` 记账与断言都复用它）。
 * `width`/`height` 是**逻辑像素**，物理换算在 sidecar 侧。
 *
 * 写成 type 别名而不是 interface：`Outbox.send()` 的 body 形参是 `Record<string, unknown>`，
 * TS 只给 type 别名隐式索引签名，interface 会报 TS2345。
 */
export type MagnifierSetBody = {
	enabled: boolean;
	zoom: number;
	width: number;
	height: number;
};

/**
 * `fx.set` 载荷（批 5B；真相源 `gs-protocol` 的 `FxSet`，字段名逐字对齐）。
 * 三个都是**特效自身开关**：总开关 `enabled` 不在载荷里，由 sidecar 在 `master.set`
 * 处唯一合成（见 `native/crates/gs-sidecar/src/server.rs` 的 `fx_effective`），
 * 免得两个执行点各自决定特效可见性。聚光自批 5C C2 起真绘制（全屏压暗 + 形状挖洞），
 * 样式键走 `fx.style.params` 的 `spotlight` 子对象。
 *
 * 同样写成 type 别名而不是 interface（`Outbox.send()` 需要隐式索引签名，见上条注释）。
 */
export type FxSetBody = {
	highlightRing: boolean;
	ripple: boolean;
	spotlight: boolean;
};

/**
 * `fx.style.params` 载荷（批 5B）。`params` 取设置页 `fx.ringParams` 原形状
 * （`innerRadiusLogicalPx` / `thicknessLogicalPx` / `amplitude` / `frequency` /
 * `smoothness` / `color`，外加可选 `ripple` 子对象）；批 5C C2 起再多一个可选 `spotlight`
 * 子对象（`radiusLogicalPx` / `dim` / `featherLogicalPx`，内置默认由 sidecar 持有，
 * 设置页未暴露时整块缺省即可）。越界值由 sidecar 夹取并回 Degrade。
 * `error` 非空即「脚本报错，回落内置默认样式」——本批由设置页链路下发时恒为 null。
 */
export type FxStyleBody = {
	params: Record<string, unknown>;
	error: string | null;
};

/**
 * `shape.set` 载荷（批 5C C1；真相源 `gs-protocol` 的 `ShapeSet`，字段名按 serde camelCase 镜像）。
 * `target` 决定形状归属：`magnifier` 裁宿主窗区域，`spotlight`（批 5C C2 起）挖全屏压暗遮罩的洞；
 * 两者共用同一套顶点表与夹取口径，改一处两边同变。
 * `shape: null` = 清除自定义形状、回到默认圆角矩形（放大镜线程下一拍重贴）。
 * 顶点是归一化到外接方 `[-1, 1]` 的 x,y 交替数组；半径才是逻辑像素，上限由 sidecar 夹到短边一半。
 */
export type ShapeSetBody = {
	target: "magnifier" | "spotlight";
	shape: ShapeSpecBody | null;
};

export type ShapeSpecBody = {
	kind: "rect" | "roundRect" | "circle" | "ellipse" | "star" | "heart" | "polygon";
	cornerRadiusLogical: number;
	starPoints: number;
	starInnerRatio: number;
	vertices: number[];
};

/**
 * `script.set` 载荷（批 5C C3；真相源 `native/crates/gs-protocol/src/script.rs:24` 的 `ScriptSet`，
 * serde camelCase 镜像）。`source: null` = 停用脚本、回内置样式（空串/纯空白在 sidecar 侧
 * 归一成 None，见 `fxjsslots.rs:24`，所以控制面把「空脚本」统一编码成 null，别依赖对方 trim）。
 * `gen` 由控制面自增（`Outbox.scriptSet()`），sidecar 原样随 `script.status` 回传，
 * 用于丢弃迟到的旧结果 + 让设置页把报错对回那次保存。
 * 写成 type 别名而不是 interface（`Outbox.send()` 需要隐式索引签名，见上条注释）。
 * 对向的 `script.status`（下行 0x8B）与 `fx.spot.shown` 同口径：入站载荷不在这里建镜像类型，
 * 由 `frames.ts` 的 `scriptStatusFromPayload()` 在编解码层收口成强类型（批 5C C3）。
 */
export type ScriptSetBody = {
	source: string | null;
	gen: number;
};

/**
 * `window.target.set` 载荷（批 6B；真相源 `native/crates/gs-protocol/src/window.rs:75` 的
 * `WindowTargetSet`，serde camelCase 镜像）。`hwnd: null` = 解除钉住、回自动跟随前台
 * （`stage_target.rs` 的 `pinned == 0` 那一档），不是「取消这次请求」。
 * 对向的 `window.list` / `window.invalidated`（下行 0x8C/0x8D）同 `script.status` 的口径：
 * 不在这里建镜像类型，由 `frames.ts` 的解析函数在编解码层收口成强类型。
 * 写成 type 别名而不是 interface（`Outbox.send()` 需要隐式索引签名，见上条注释）。
 */
export type WindowTargetSetBody = {
	hwnd: number | null;
};

export interface ZoomEnabledSetBody {
	enabled: boolean;
}

export interface WindowsRegisterBody {
	windows: RegisteredWindow[];
	demoDisplayId: number | null;
}

export interface RenderAnnotation {
	annotationId: string;
	/** GeometryKind：native 只有这 4 种（text 批注不进快照，见 history.toRenderSync）。 */
	kind: "rect" | "ellipse" | "arrow" | "polyline";
	points: { x: number; y: number }[];
	color: string;
	lineWidth: number;
	text: string | null;
}

export interface RenderSyncBody {
	/** 单调递增快照序号，乱序丢弃。 */
	seq: number;
	annotations: RenderAnnotation[];
}

export interface InputTextFocusSetBody {
	focused: boolean;
}

export interface ShutdownBody {
	reason: string | null;
}

/* ---------------- sidecar → Electron（下行） ---------------- */

export interface HelloAckMsg {
	kind: "hello_ack";
	protocolVersion: number;
	appVersion: string;
	serverPid: number;
	capabilities: Capabilities;
	windowsEdition: string;
	degraded: DegradeInfo[];
}

/** health：1s 广播；replyTo = 被确认请求帧的帧头 seq（config.update / render.sync 的送达凭证）。 */
export interface HealthMsg {
	kind: "health";
	uptimeMs: number;
	replyTo: number | null;
	viewState: string;
	framesEmitted: number;
	renderSyncSeq: number;
	renderSyncCount: number;
	configVersion: number;
	/**
	 * 批 3：钩子在场位的即时值（`master.set` 的应答就靠它给出结论）。
	 * **必填**：线真源 `native/crates/gs-protocol/src/messages.rs` 的 `Health.inputHooks` 不是
	 * option，生成物 `Health.ts` 也是必填（OCR 批 3 #9）。写成 optional 会让消费侧漏掉
	 * undefined 分支还过编译——与本仓库「类型镜像不得比线宽」的口径一致。
	 */
	inputHooks: boolean;
}

/** input.shortcut：Rust 钩子解析出的快捷键动作（action = DEFAULT_HOTKEYS 键名或 "escape"）。 */
export interface InputShortcutMsg {
	kind: "input.shortcut";
	action: string;
	pressed: boolean;
}

/** input.passthrough：钩子透传回执（本轮按键交回应用），仅供诊断。 */
export interface InputPassthroughMsg {
	kind: "input.passthrough";
	pressed: boolean;
}

export interface ZoomStateMsg {
	kind: "zoom.state";
	state: string;
	currentZoom: number;
	targetZoom: number;
	enabled: boolean;
	held: boolean;
}

export interface DegradeMsg {
	kind: "degrade";
	feature: string;
	reason: string;
	detail: string;
	suggestion: string;
}

export interface FatalMsg {
	kind: "fatal";
	code: string;
	message: string;
}

export type ControlIn =
	| HelloAckMsg
	| HealthMsg
	| ZoomStateMsg
	| DegradeMsg
	| FatalMsg
	| InputShortcutMsg
	| InputPassthroughMsg
	| { kind: string };

/** view.frame 二进制载荷（40B LE，frame_record.rs；字段名与其一致）。 */
export interface ViewFrameRecord {
	frameSeq: number;
	displayId: number;
	timestampMs: number;
	scale: number;
	tx: number;
	ty: number;
	cursorX: number;
	cursorY: number;
	flags: number;
}

/** 解析 40 字节 view.frame 载荷；长度不足返回 null（调用方按协议错误处理）。 */
export function parseViewFrame(payload: Buffer): ViewFrameRecord | null {
	if (payload.length < 40) return null;
	return {
		frameSeq: payload.readUInt32LE(0),
		displayId: payload.readUInt32LE(4),
		timestampMs: Number(payload.readBigUInt64LE(8)),
		scale: payload.readFloatLE(16),
		tx: payload.readFloatLE(20),
		ty: payload.readFloatLE(24),
		cursorX: payload.readInt32LE(28),
		cursorY: payload.readInt32LE(32),
		flags: payload.readUInt32LE(36),
	};
}

/** 入站 JSON 帧宽容解析：非法 JSON 由调用方处理，未知 kind 原样透传。 */
export function parseControlIn(payload: Buffer): ControlIn {
	// 未识别 kind 的返回值走 { kind } 兜底分支，调用方按 unknown 处理
	return JSON.parse(payload.toString("utf8")) as ControlIn;
}
