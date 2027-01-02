//! §9.3 消息表的 Rust 类型：每条控制消息一个结构体/枚举，全部带 serde + ts-rs 派生。
//!
//! 线格式约定（M1 决策，写死并测试）：
//! - JSON 载荷是 serde **internally-tagged** 联合，tag 字段 `kind`，值用 §9.3 的点号消息名
//!   （`"config.update"`…）。帧头 type 字节与 `kind` 必须一致——编解码各走
//!   [SidecarInbound]/[SidecarOutbound] 的 `msg_kind()`，路由侧仍可用帧头快速分派。
//! - 字段名走 camelCase（§9.3 表里的名字直接就是线上名，如 `annotationId`、`lineWidth`）。
//! - 视图状态枚举采用**产品态** `IDLE/ZOOM_IN/HOLD/ZOOM_OUT`（§8.3 状态机与 §9.3
//!   `zoom.state` 的 wire 取值），而非 spike 的 `IDLE/ENGAGE/FOLLOW/RELEASE`；对应关系
//!   ENGAGE→ZOOM_IN、FOLLOW→HOLD、RELEASE→ZOOM_OUT（gs-win::state 里做映射与断言）。
//! - u64 序号（seq/frameSeq）按 §9.2.1 约定保证 < 2^53，TS 侧映射为 `number`
//!   （gen-ts 用 `Config::with_large_int("number")` 统一）。

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::kind::MsgKind;
use crate::script::{ScriptSet, ScriptStatus};

// ---------------------------------------------------------------------------
// 基础支撑类型
// ---------------------------------------------------------------------------

/// 平面坐标（逻辑像素，控制平面用；热路径物理像素见 frame_record）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct Point2d {
    pub x: f32,
    pub y: f32,
}

/// 标注几何类型（渲染所有权快照 annotation.render.sync 的 kind 取值）。
/// MVP 只开放前四种；文本走 text 字段挂在几何上。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum GeometryKind {
    Rect,
    Ellipse,
    Arrow,
    Polyline,
}

/// 渲染所有权快照里的单条标注（§9.3：geometry/color/lineWidth/text/annotationId）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct RenderAnnotation {
    /// Electron 对象模型中的标注 ID（与 anchorId 无关）。
    pub annotation_id: String,
    pub kind: GeometryKind,
    /// 几何点集：rect/ellipse 取左上+右下，arrow/polyline 依序折线。
    /// 坐标为 1.0x 基准的演示屏逻辑像素（sidecar 投影时经视图变换 V）。
    pub points: Vec<Point2d>,
    /// CSS 颜色字符串（`#rrggbb[aa]`）。
    pub color: String,
    /// 线宽，逻辑像素，允许小数。
    pub line_width: f32,
    /// 附着文本，可空。
    pub text: Option<String>,
}

/// 能力集（hello_ack / degrade 共用；任务点名的四项）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    /// 舞台整屏镜像缩放（D3D11 路径）可用。
    pub mirror_zoom: bool,
    /// WC_MAGNIFIER 放大镜可用。
    pub magnifier: bool,
    /// WGC/DXGI 采集可用（M2 起为真；M1 为 false）。
    pub capture: bool,
    /// 模板跟踪可用（M2 起为真；M1 为 false）。
    pub tracking: bool,
    /// 输入钩子已装且可用（`WH_MOUSE_LL` + `WH_KEYBOARD_LL`，批 3：随总开关装/摘）。
    /// 为 false 时控制平面必须继续用 `globalShortcut` 兜底快捷键，避免两边都不生效。
    pub input_hooks: bool,
    /// 用户特效脚本沙箱可用（批 5C C3，`script.set`/`script.status` 这条通道）。
    /// 本版本随 QuickJS 一起编入，恒 true；位存在的意义在**跨版本**：老 sidecar 不带这个字段，
    /// 控制面必须把「读不到」当 false——设置页据此隐藏自定义脚本区，别把脚本发给不认的进程。
    ///
    /// 类型取 `Option<bool>` 而不是 `bool`，为的是**入站**方向：老 sidecar 的 `hello_ack` 里根本
    /// 没有这个键，`bool` 会在 serde 反序列化时直接报错（缺字段），整条 `hello_ack` 解析失败；
    /// `Option<bool>` + `#[serde(default)]` 才允许「读不到」。注意生成物是
    /// `scriptSandbox: boolean | null`——ts-rs 把 `Option` 出成**必填可空**，不是 TS 的可选属性，
    /// 所以类型层并不会强迫调用方判空，真正的纪律在那头：**消费方一律写 `=== true`**
    /// （`src/main/src/sidecar/types.ts:27` 的手写镜像声明才标 `?:`），别把 `null`/`undefined`
    /// 当默认可用（OCR 批 5C C3 中危）。
    #[serde(default)]
    pub script_sandbox: Option<bool>,
}

/// 功能降级项（hello_ack 初始集合 / degrade 消息复用）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DegradeInfo {
    /// 被降级的功能（与 [Capabilities] 字段同名）。
    pub feature: CapabilityId,
    /// 稳定原因码，见 [ErrorCode] 同族（前端做本地化查表，禁止解析 detail）。
    pub reason: ErrorCode,
    /// 人类可读细节（日志用，英文）。
    pub detail: String,
}

/// 能力标识（degrade 的 feature 字段）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum CapabilityId {
    MirrorZoom,
    Magnifier,
    Capture,
    Tracking,
    Overlay,
    /// 输入钩子（鼠标 LL + 键盘 LL）：装钩失败/非交互会话时降级，控制平面回退 globalShortcut。
    InputHooks,
}

/// 错误码：wire 上是 SCREAMING_SNAKE_CASE 字符串联合（与 spike 的数字错误码区分开——
/// §9.3 degrade/fatal 语义要求稳定可 grep 的 code 名，数字在日志里不可读）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    /// 收到 hello 之前发来其它消息。
    NotHandshaked,
    /// 握手 token 不匹配。
    TokenRejected,
    /// 协议版本不支持。
    VersionMismatch,
    /// 帧头 magic 非法。
    BadMagic,
    /// 载荷超过 MAX_PAYLOAD。
    PayloadTooLarge,
    /// JSON 无法解析 / 必填字段缺失。
    InvalidJson,
    /// 帧头 type 与载荷 kind 不一致。
    KindMismatch,
    /// 未识别的消息类型（按 §9.3 忽略并计数）。
    UnknownMessageType,
    /// 渲染所有权切换缺快照。
    MissingRenderSnapshot,
    /// 标注 ID 未注册。
    UnknownAnnotation,
    /// 窗口未注册（windows.register 之前来 addAnchor 等）。
    UnknownWindow,
    /// 目标能力在此机器/此会话不可用（配合 degrade 使用）。
    CapabilityUnavailable,
    /// 命令队列已满（§9.4：重放队列 ≤50 锚点）。
    CommandQueueFull,
    /// Windows API 失败（detail 带 win32 error）。
    Win32Error,
    /// 兜底：不该发生的内部错误。
    Internal,
}

/// 锚点生命周期状态（§7.2 状态机，wire 用 SCREAMING_SNAKE_CASE）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AnchorState {
    /// 匹配成功且在视口内。
    Tracked,
    /// 淡出中（150–250ms）。
    FadingOut,
    /// 隐藏保留：失配/切页。
    HiddenUnmatched,
    /// 隐藏保留：滚出视口。
    HiddenOutOfView,
    /// 淡入恢复中（宽限期 300ms）。
    Recovering,
    /// 已移除（清空/会话结束）。
    Removed,
}

/// 视图状态机状态（§8.3；见模块头关于 spike 命名映射的决策说明）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ViewState {
    Idle,
    ZoomIn,
    Hold,
    ZoomOut,
}

// ---------------------------------------------------------------------------
// 上行消息（Electron → sidecar，帧头 type 0x01..=0x7F）
// ---------------------------------------------------------------------------

/// hello：消息层应用握手（传输层 GSIP 握手成功后第一帧）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct Hello {
    /// 协议版本（[crate::consts::PROTOCOL_VERSION]）。
    pub protocol_version: u8,
    /// Electron 应用版本（展示与诊断用）。
    pub app_version: String,
    /// 控制平面进程 PID。
    pub pid: u32,
    /// 设置快照（透传 JSON，settings 结构由控制平面自释义；sidecar 只存不回读语义）。
    #[ts(type = "Record<string, unknown>")]
    pub settings: serde_json::Value,
}

/// config.update：ADR-0007-6 —— 永远发**全量快照**，没有字段级 diff。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ConfigUpdate {
    /// 自增版本号，health 回带用于确认应用了哪份。
    pub version: u64,
    /// 全量配置快照。
    #[ts(type = "Record<string, unknown>")]
    pub config: serde_json::Value,
}

/// master.set：总开关。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MasterSet {
    pub enabled: bool,
}

/// magnifier.set：放大镜开关 + 倍率 + 尺寸（§8.1：默认 1.75x、280×210 逻辑像素）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MagnifierSet {
    pub enabled: bool,
    pub zoom: f32,
    /// 宽、高，逻辑像素。
    pub width: f32,
    pub height: f32,
}

/// fx.set：光标特效三开关（§8.3：高亮环/聚光/涟漪）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FxSet {
    pub highlight_ring: bool,
    pub spotlight: bool,
    pub ripple: bool,
}

/// zoom.enabled.set：缩放能力开关（区别于 master.set 的全局停用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ZoomEnabledSet {
    pub enabled: bool,
}

/// zoom.reset：请求回到 1.0x/IDLE（弹簧走 ZOOM_OUT 路径，不硬切）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ZoomReset {}

/// fx.style.params：特效样式参数。MVP 由沙箱脚本产出；
/// `error` 非空表示脚本失败，sidecar 回落内置默认并回 degrade。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FxStyleParams {
    /// 参数对象（环色/涟漪时长等，结构沙箱侧自释）。
    #[ts(type = "Record<string, unknown>")]
    pub params: serde_json::Value,
    /// 脚本失败信息；None = 正常参数。
    pub error: Option<String>,
}

/// ShapeKind：统一形状枚举（批 5C）。放大镜与聚光共用同一套形状真相源，
/// 避免两边各写一套形状口径而漂移（owner 第七轮追加卡 Q5 定案）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum ShapeKind {
    /// 直角矩形。
    Rect,
    /// 圆角矩形（默认形状）。
    RoundRect,
    /// 正圆（外接方内切）。
    Circle,
    /// 椭圆（填满外接矩形）。
    Ellipse,
    /// 星形（角数与内外径比见 `ShapeSpec`）。
    Star,
    /// 心形。
    Heart,
    /// 自定义多边形，顶点走 `ShapeSpec::vertices`。
    Polygon,
}

/// 多边形顶点分量上限（x,y 交替，故最多 `SHAPE_VERTICES_MAX / 2` 个顶点）。
/// 消费方超限即截断并出诊断，防脚本灌爆。
pub const SHAPE_VERTICES_MAX: usize = 128;

/// ShapeSpec：形状规格。顶点一律**归一化到外接方 [-1, 1]**（右/下为正），
/// 由消费方按自身外接矩形放大；半径才是逻辑像素（不随尺寸缩放）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ShapeSpec {
    pub kind: ShapeKind,
    /// 圆角半径，逻辑像素。**仅 `Rect` / `RoundRect` 读它**——星形、心形、圆、椭圆与自定义
    /// 多边形都是顶点轮廓，GDI 区域对多边形没有圆角概念，传了会被忽略并回一条诊断；
    /// 0 = 直角，负数与非有限值由消费方按 0 处理，上限夹到短边一半。
    pub corner_radius_logical: f32,
    /// 星形角数，仅 `Star` 读；消费方夹到 3..=12。
    pub star_points: u32,
    /// 星形内外径比，仅 `Star` 读；消费方夹到 (0, 1]。
    pub star_inner_ratio: f32,
    /// 归一化顶点序列（x,y 交替）。仅 `Polygon` 读；奇数尾项忽略，超限截断。
    #[ts(type = "number[]")]
    pub vertices: Vec<f32>,
}

/// ShapeTarget：形状消息的作用对象。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum ShapeTarget {
    /// 局部放大镜（§8.1）。
    Magnifier,
    /// 光标聚光（§8.3）。
    Spotlight,
}

/// shape.set（上行 0x12）：统一形状设置。`shape = None` 回到该目标的默认形状
/// （放大镜 = 16 逻辑像素圆角矩形，见 `shape.rs`；聚光 = 圆 + 羽化）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ShapeSet {
    pub target: ShapeTarget,
    pub shape: Option<ShapeSpec>,
}

/// annotation.addAnchor：创建锚点。坐标为创建时刻的**演示屏物理像素**（§7.1 templateOrigin）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationAddAnchor {
    pub annotation_id: String,
    pub anchor_point: Point2d,
    /// 演示显示器 id。
    pub display_id: u32,
}

/// annotation.releaseAnchor：解除锚定（撤销暂存：保留模板、退出跟踪，§7.2 规则 4）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationReleaseAnchor {
    pub annotation_id: String,
}

/// annotation.restoreAnchor：撤销后重做恢复。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationRestoreAnchor {
    pub annotation_id: String,
}

/// annotation.clear：清空全部锚点。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationClear {}

/// session.end：演示会话结束（释放采集会话、全部锚点 → REMOVED，§8.3）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SessionEnd {}

/// annotation.render.sync：渲染所有权切换（1.0x↔>1.0x 易主）时送来的**全量**标注快照。
/// `seq` 单调递增，sidecar 只接受更大的 seq（防乱序旧快照覆盖新快照）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationRenderSync {
    pub seq: u64,
    pub annotations: Vec<RenderAnnotation>,
}

/// input.textFocus.set：焦点在文本输入区（§8.3：此时滚轮=滚动内容而非调倍率）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct InputTextFocusSet {
    pub focused: bool,
}

/// windows.register：注册工具窗口与演示显示器（钩子/遮挡判定用）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WindowsRegister {
    pub windows: Vec<RegisteredWindow>,
    /// 当前演示显示器 id；None = 尚未进入演示。
    pub demo_display_id: Option<u32>,
}

/// windows.register 的单个窗口条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct RegisteredWindow {
    /// Win32 HWND 的数值（u64 承载指针宽度；跨端只做标识不解引用）。
    pub hwnd: u64,
    /// 窗口角色（"toolbar" | "palette" | "inspector" 等，sidecar 不枚举死）。
    pub kind: String,
}

/// shutdown：有序退出（§9.4：sidecar 清理后回 health 再断开）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct Shutdown {
    /// 退出原因，诊断用。
    pub reason: Option<String>,
}

// ---------------------------------------------------------------------------
// 下行消息（sidecar → Electron，帧头 type 0x80..=0xFF）
// ---------------------------------------------------------------------------

/// hello_ack：消息层握手应答（任务点名：capabilities + 协议版本 + 应用版本 + 降级原因）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct HelloAck {
    pub protocol_version: u8,
    /// sidecar 构建版本。
    pub app_version: String,
    /// sidecar PID（崩溃归因/多实例排查）。
    pub server_pid: u32,
    pub capabilities: Capabilities,
    /// Windows 版本描述（"win10"/"win11"，§11 实测事实驱动降级）。
    pub windows_edition: String,
    /// 启动即生效的降级原因集合。
    pub degraded: Vec<DegradeInfo>,
}

/// input.shortcut：钩子解析出的快捷键动作（原始事件转发在 spike 的 BatchEvents，
/// M1 收敛为“已解析动作”，携带按下/抬起）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct InputShortcut {
    /// 动作 id（控制平面映射表，如 "zoom.toggle"）。
    pub action: String,
    pub pressed: bool,
}

/// input.passthrough：本轮钩子放行（用户正常输入被透传的回执，用于控制平面 UX 调试）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct InputPassthrough {
    pub pressed: bool,
}

/// zoom.state：视图状态机广播（§9.3：状态+当前/目标倍率+enabled+held）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ZoomState {
    pub state: ViewState,
    pub current_zoom: f32,
    pub target_zoom: f32,
    /// zoom.enabled.set 的当前值。
    pub enabled: bool,
    /// 触发键（XBUTTON2）按住状态。
    pub held: bool,
}

/// anchor.created：addAnchor 回执（成功/失败都发，带稳定错误码）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AnchorCreated {
    pub annotation_id: String,
    pub ok: bool,
    pub error: Option<ErrorCode>,
}

/// anchor.update：批量跟踪结果（§9.3；热路径应走二进制批记录，
/// M1 先以 JSON 定义字段形状，M2 迁移二进制时字段名/含义不变）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AnchorUpdate {
    /// 批次序号（单调，丢旧留新）。
    pub seq: u64,
    pub anchors: Vec<AnchorFrame>,
}

/// anchor.update 的单条结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AnchorFrame {
    pub annotation_id: String,
    /// 当前屏幕物理坐标（sidecar 已是最终值，Electron 投影时再经 V）。
    pub x: f32,
    pub y: f32,
    /// 匹配置信度 0..=1。
    pub confidence: f32,
    /// 是否可见（状态机推导：TRACKED/RECOVERING 为 true）。
    pub visible: bool,
    /// 目标不透明度（淡入淡出中间值）。
    pub opacity: f32,
    pub state: AnchorState,
}

/// degrade：运行中功能降级（feature + 原因码 + 细节 + 建议，§9.3）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct Degrade {
    pub feature: CapabilityId,
    pub reason: ErrorCode,
    pub detail: String,
    /// 给用户的处置建议（英文原文，前端做 i18n 查表兜底）。
    pub suggestion: String,
}

/// health：心跳/应答两用（任务：config.update 与 render.sync 用 health 确认，
/// 每 1s 自动广播一次）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct Health {
    /// 进程存活毫秒。
    pub uptime_ms: u64,
    /// 若这是对请求帧的应答，回带请求帧 seq；主动心跳为 None。
    pub reply_to: Option<u32>,
    /// 当前视图状态。
    pub view_state: ViewState,
    /// 已发出的 view.frame 计数（IDLE 时应保持不动——capture-lazy 断言依据）。
    pub frames_emitted: u64,
    /// 已应用的最大 render.sync seq。
    pub render_sync_seq: u64,
    /// 收到的 render.sync 帧数（含被旧 seq 拒绝的）。
    pub render_sync_count: u64,
    /// 已应用的 config.update 版本。
    pub config_version: u64,
    /// 输入钩子当前是否在位（批 3：随总开关装/摘，心跳回带用于控制平面回退决策）。
    /// 只靠 hello_ack 的能力位不够：装钩在运行期可成可败，控制平面需要持续知道现状，
    /// 否则会同时留着 `globalShortcut` 与 LL 钩子导致一次按键触发两次动作。
    pub input_hooks: bool,
}

/// fatal：不可恢复错误（sidecar 发完即按 §9.4 清理退出）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct Fatal {
    pub code: ErrorCode,
    pub message: String,
}

/// fx.spot.shown：聚光压暗层的上屏/下屏**边沿**通知（批 5C C2.5）。
///
/// 存在理由：压暗层是 Rust 侧建的带顶分层窗，主进程必须在它真的上屏之后把标注层与
/// 工具条重排到置顶带顶部（`src/main/src/state.ts` 的 `scheduleBandReassert`）。只靠
/// 设置提交时机不够——建层要等特效线程下一拍、失败还带退避重试，控制面看不到「亮了」；
/// 而特效线程 16–33ms 一拍，也不能逐拍发。故只在状态**变化**时各发一条。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FxSpotShown {
    /// true = 压暗层已上屏并开始绘制；false = 层已关闭或隐藏。
    pub shown: bool,
    /// 上屏代际：每次「由不亮到亮」+1。控制面据此丢弃迟到的旧边沿（断线重连后
    /// 旧连接上的 shown=false 不得把新连接的亮态判成灭态）。
    pub gen: u64,
}

// ---------------------------------------------------------------------------
// tagged 联合：JSON 载荷的整体形状
// ---------------------------------------------------------------------------

/// 上行联合。变体名 = Rust 类型名；serde rename 给出 §9.3 点号消息名。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SidecarInbound {
    #[serde(rename = "hello")]
    Hello(Hello),
    #[serde(rename = "config.update")]
    ConfigUpdate(ConfigUpdate),
    #[serde(rename = "master.set")]
    MasterSet(MasterSet),
    #[serde(rename = "magnifier.set")]
    MagnifierSet(MagnifierSet),
    #[serde(rename = "fx.set")]
    FxSet(FxSet),
    #[serde(rename = "zoom.enabled.set")]
    ZoomEnabledSet(ZoomEnabledSet),
    #[serde(rename = "zoom.reset")]
    ZoomReset(ZoomReset),
    #[serde(rename = "fx.style.params")]
    FxStyleParams(FxStyleParams),
    #[serde(rename = "shape.set")]
    ShapeSet(ShapeSet),
    #[serde(rename = "script.set")]
    ScriptSet(ScriptSet),
    #[serde(rename = "annotation.addAnchor")]
    AnnotationAddAnchor(AnnotationAddAnchor),
    #[serde(rename = "annotation.releaseAnchor")]
    AnnotationReleaseAnchor(AnnotationReleaseAnchor),
    #[serde(rename = "annotation.restoreAnchor")]
    AnnotationRestoreAnchor(AnnotationRestoreAnchor),
    #[serde(rename = "annotation.clear")]
    AnnotationClear(AnnotationClear),
    #[serde(rename = "session.end")]
    SessionEnd(SessionEnd),
    #[serde(rename = "annotation.render.sync")]
    AnnotationRenderSync(AnnotationRenderSync),
    #[serde(rename = "input.textFocus.set")]
    InputTextFocusSet(InputTextFocusSet),
    #[serde(rename = "windows.register")]
    WindowsRegister(WindowsRegister),
    #[serde(rename = "shutdown")]
    Shutdown(Shutdown),
}

/// 下行联合。`ViewFrame` 不在这里——它只有二进制载荷（frame_record），
/// 出现在 JSON 联合里属于协议违例。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SidecarOutbound {
    #[serde(rename = "hello_ack")]
    HelloAck(HelloAck),
    #[serde(rename = "input.shortcut")]
    InputShortcut(InputShortcut),
    #[serde(rename = "input.passthrough")]
    InputPassthrough(InputPassthrough),
    #[serde(rename = "zoom.state")]
    ZoomState(ZoomState),
    #[serde(rename = "anchor.created")]
    AnchorCreated(AnchorCreated),
    #[serde(rename = "anchor.update")]
    AnchorUpdate(AnchorUpdate),
    #[serde(rename = "degrade")]
    Degrade(Degrade),
    #[serde(rename = "health")]
    Health(Health),
    #[serde(rename = "fatal")]
    Fatal(Fatal),
    #[serde(rename = "fx.spot.shown")]
    FxSpotShown(FxSpotShown),
    #[serde(rename = "script.status")]
    ScriptStatus(ScriptStatus),
}

impl SidecarInbound {
    /// 变体 ↔ 帧头 type 字节的单一映射（联合的 serde tag 与它的一致性由测试锁死）。
    pub fn msg_kind(&self) -> MsgKind {
        match self {
            SidecarInbound::Hello(_) => MsgKind::Hello,
            SidecarInbound::ConfigUpdate(_) => MsgKind::ConfigUpdate,
            SidecarInbound::MasterSet(_) => MsgKind::MasterSet,
            SidecarInbound::MagnifierSet(_) => MsgKind::MagnifierSet,
            SidecarInbound::FxSet(_) => MsgKind::FxSet,
            SidecarInbound::ZoomEnabledSet(_) => MsgKind::ZoomEnabledSet,
            SidecarInbound::ZoomReset(_) => MsgKind::ZoomReset,
            SidecarInbound::FxStyleParams(_) => MsgKind::FxStyleParams,
            SidecarInbound::ShapeSet(_) => MsgKind::ShapeSet,
            SidecarInbound::ScriptSet(_) => MsgKind::ScriptSet,
            SidecarInbound::AnnotationAddAnchor(_) => MsgKind::AnnotationAddAnchor,
            SidecarInbound::AnnotationReleaseAnchor(_) => MsgKind::AnnotationReleaseAnchor,
            SidecarInbound::AnnotationRestoreAnchor(_) => MsgKind::AnnotationRestoreAnchor,
            SidecarInbound::AnnotationClear(_) => MsgKind::AnnotationClear,
            SidecarInbound::SessionEnd(_) => MsgKind::SessionEnd,
            SidecarInbound::AnnotationRenderSync(_) => MsgKind::AnnotationRenderSync,
            SidecarInbound::InputTextFocusSet(_) => MsgKind::InputTextFocusSet,
            SidecarInbound::WindowsRegister(_) => MsgKind::WindowsRegister,
            SidecarInbound::Shutdown(_) => MsgKind::Shutdown,
        }
    }
}

impl SidecarOutbound {
    pub fn msg_kind(&self) -> MsgKind {
        match self {
            SidecarOutbound::HelloAck(_) => MsgKind::HelloAck,
            SidecarOutbound::InputShortcut(_) => MsgKind::InputShortcut,
            SidecarOutbound::InputPassthrough(_) => MsgKind::InputPassthrough,
            SidecarOutbound::ZoomState(_) => MsgKind::ZoomState,
            SidecarOutbound::AnchorCreated(_) => MsgKind::AnchorCreated,
            SidecarOutbound::AnchorUpdate(_) => MsgKind::AnchorUpdate,
            SidecarOutbound::Degrade(_) => MsgKind::Degrade,
            SidecarOutbound::Health(_) => MsgKind::Health,
            SidecarOutbound::Fatal(_) => MsgKind::Fatal,
            SidecarOutbound::FxSpotShown(_) => MsgKind::FxSpotShown,
            SidecarOutbound::ScriptStatus(_) => MsgKind::ScriptStatus,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 每个上行变体：tag 字符串必须等于 MsgKind::wire_name()（单一事实源抽查）。
    #[test]
    fn inbound_tag_matches_wire_name() {
        let cases = [
            (
                SidecarInbound::Hello(Hello {
                    protocol_version: 1,
                    app_version: "x".into(),
                    pid: 1,
                    settings: serde_json::json!({}),
                }),
                MsgKind::Hello,
            ),
            (
                SidecarInbound::ConfigUpdate(ConfigUpdate {
                    version: 1,
                    config: serde_json::json!({"a":1}),
                }),
                MsgKind::ConfigUpdate,
            ),
            (
                SidecarInbound::MasterSet(MasterSet { enabled: true }),
                MsgKind::MasterSet,
            ),
            (
                SidecarInbound::MagnifierSet(MagnifierSet {
                    enabled: true,
                    zoom: 1.75,
                    width: 280.0,
                    height: 210.0,
                }),
                MsgKind::MagnifierSet,
            ),
            (
                SidecarInbound::FxSet(FxSet {
                    highlight_ring: true,
                    spotlight: false,
                    ripple: true,
                }),
                MsgKind::FxSet,
            ),
            (
                SidecarInbound::ZoomEnabledSet(ZoomEnabledSet { enabled: false }),
                MsgKind::ZoomEnabledSet,
            ),
            (SidecarInbound::ZoomReset(ZoomReset {}), MsgKind::ZoomReset),
            (
                SidecarInbound::FxStyleParams(FxStyleParams {
                    params: serde_json::json!({}),
                    error: None,
                }),
                MsgKind::FxStyleParams,
            ),
            (
                SidecarInbound::ShapeSet(ShapeSet {
                    target: ShapeTarget::Magnifier,
                    shape: Some(ShapeSpec {
                        kind: ShapeKind::Star,
                        corner_radius_logical: 0.0,
                        star_points: 5,
                        star_inner_ratio: 0.45,
                        vertices: vec![],
                    }),
                }),
                MsgKind::ShapeSet,
            ),
            (
                SidecarInbound::ShapeSet(ShapeSet {
                    target: ShapeTarget::Spotlight,
                    shape: None,
                }),
                MsgKind::ShapeSet,
            ),
            (
                SidecarInbound::AnnotationAddAnchor(AnnotationAddAnchor {
                    annotation_id: "a".into(),
                    anchor_point: Point2d { x: 1.0, y: 2.0 },
                    display_id: 0,
                }),
                MsgKind::AnnotationAddAnchor,
            ),
            (
                SidecarInbound::AnnotationReleaseAnchor(AnnotationReleaseAnchor {
                    annotation_id: "a".into(),
                }),
                MsgKind::AnnotationReleaseAnchor,
            ),
            (
                SidecarInbound::AnnotationRestoreAnchor(AnnotationRestoreAnchor {
                    annotation_id: "a".into(),
                }),
                MsgKind::AnnotationRestoreAnchor,
            ),
            (
                SidecarInbound::AnnotationClear(AnnotationClear {}),
                MsgKind::AnnotationClear,
            ),
            (
                SidecarInbound::SessionEnd(SessionEnd {}),
                MsgKind::SessionEnd,
            ),
            (
                SidecarInbound::AnnotationRenderSync(AnnotationRenderSync {
                    seq: 3,
                    annotations: vec![],
                }),
                MsgKind::AnnotationRenderSync,
            ),
            (
                SidecarInbound::InputTextFocusSet(InputTextFocusSet { focused: true }),
                MsgKind::InputTextFocusSet,
            ),
            (
                SidecarInbound::WindowsRegister(WindowsRegister {
                    windows: vec![],
                    demo_display_id: None,
                }),
                MsgKind::WindowsRegister,
            ),
            (
                SidecarInbound::Shutdown(Shutdown { reason: None }),
                MsgKind::Shutdown,
            ),
        ];
        for (msg, kind) in cases {
            assert_eq!(msg.msg_kind(), kind);
            let v: serde_json::Value = serde_json::to_value(&msg).unwrap();
            assert_eq!(v["kind"].as_str(), Some(kind.wire_name()), "{kind:?}");
            // 往返无损
            let back: SidecarInbound = serde_json::from_value(v).unwrap();
            assert_eq!(back, msg);
        }
    }

    /// `ShapeKind` 的 wire 串与 `ShapeSpec` 的字段名在 TS 侧是**手写镜像**
    /// （`src/main/src/sidecar/types.ts` 的 `ShapeSpecBody`，该文件口径不 import 生成物），
    /// 漂移只会在运行时表现为 `InvalidJson`，故在真相源一侧钉死。
    #[test]
    fn shape_wire_strings_locked() {
        let kinds = [
            (ShapeKind::Rect, "rect"),
            (ShapeKind::RoundRect, "roundRect"),
            (ShapeKind::Circle, "circle"),
            (ShapeKind::Ellipse, "ellipse"),
            (ShapeKind::Star, "star"),
            (ShapeKind::Heart, "heart"),
            (ShapeKind::Polygon, "polygon"),
        ];
        for (k, want) in kinds {
            assert_eq!(serde_json::to_value(k).unwrap(), serde_json::json!(want), "{k:?}");
        }
        let s = ShapeSpec {
            kind: ShapeKind::Circle,
            corner_radius_logical: 16.0,
            star_points: 5,
            star_inner_ratio: 0.45,
            vertices: vec![0.0, 1.0],
        };
        assert_eq!(
            serde_json::to_value(&s).unwrap(),
            // 数值一律按 f32 落地再升 f64 比对：`0.45` 经 f32 是 0.44999998807907104，
            // 写十进制字面量会让本测永远红（TS 侧同理，别按 `=== 0.45` 校验回读值）。
            serde_json::json!({
                "kind": "circle",
                "cornerRadiusLogical": 16.0_f32 as f64,
                "starPoints": 5,
                "starInnerRatio": 0.45_f32 as f64,
                "vertices": [0.0_f32 as f64, 1.0_f32 as f64],
            })
        );
        // 复位路径：`shape: null` 必须解成 `None`（控制面靠它清掉自定义形状）。
        let back: ShapeSet =
            serde_json::from_value(serde_json::json!({ "target": "spotlight", "shape": null }))
                .unwrap();
        assert!(back.shape.is_none(), "null 要解成 None，不能悄悄回默认形状");
        assert_eq!(back.target, ShapeTarget::Spotlight);
    }

    /// 下行联合同样锁 tag；并确认 ViewState wire 取值是 §9.3 的产品态。
    #[test]
    fn outbound_tag_and_view_state_wire() {
        let h = SidecarOutbound::Health(Health {
            uptime_ms: 5,
            reply_to: Some(1),
            view_state: ViewState::Hold,
            frames_emitted: 60,
            render_sync_seq: 1,
            render_sync_count: 1,
            config_version: 1,
            input_hooks: true,
        });
        let v: serde_json::Value = serde_json::to_value(&h).unwrap();
        assert_eq!(v["kind"].as_str(), Some("health"));
        assert_eq!(v["viewState"].as_str(), Some("HOLD"));
        // 批 3：钩子在场位（camelCase 线名由 Main 的 inputHooks 消费侧依赖）
        assert_eq!(v["inputHooks"].as_bool(), Some(true));
        let back: SidecarOutbound = serde_json::from_value(v).unwrap();
        assert_eq!(back, h);

        // 批 5C C2.5：聚光层上屏边沿（线名/tag 与 MsgKind 表一致，Main 侧按 shown/gen 消费）
        let s = SidecarOutbound::FxSpotShown(FxSpotShown { shown: true, gen: 7 });
        assert_eq!(s.msg_kind(), MsgKind::FxSpotShown);
        assert_eq!(MsgKind::FxSpotShown.code(), 0x8A);
        let sv: serde_json::Value = serde_json::to_value(&s).unwrap();
        assert_eq!(sv["kind"].as_str(), Some("fx.spot.shown"));
        assert_eq!(sv["shown"].as_bool(), Some(true));
        assert_eq!(sv["gen"].as_u64(), Some(7));
        assert_eq!(serde_json::from_value::<SidecarOutbound>(sv).unwrap(), s);

        // §9.3 zoom.state 的四个取值必须逐字出现
        let names = [
            serde_json::to_value(ViewState::Idle).unwrap(),
            serde_json::to_value(ViewState::ZoomIn).unwrap(),
            serde_json::to_value(ViewState::Hold).unwrap(),
            serde_json::to_value(ViewState::ZoomOut).unwrap(),
        ];
        let strs: Vec<&str> = names.iter().map(|n| n.as_str().unwrap()).collect();
        assert_eq!(strs, ["IDLE", "ZOOM_IN", "HOLD", "ZOOM_OUT"]);

        // 锚点状态（§7.2）
        let a = serde_json::to_value(AnchorState::HiddenOutOfView).unwrap();
        assert_eq!(a.as_str(), Some("HIDDEN_OUT_OF_VIEW"));

        // 错误码是稳定字符串
        let e = serde_json::to_value(ErrorCode::PayloadTooLarge).unwrap();
        assert_eq!(e.as_str(), Some("PAYLOAD_TOO_LARGE"));
    }

    /// camelCase 字段名抽查（TS/Electron 侧按这些名字消费，不能回退 snake_case）。
    #[test]
    fn field_names_are_camel_case() {
        let v = serde_json::to_value(AnnotationRenderSync {
            seq: 1,
            annotations: vec![RenderAnnotation {
                annotation_id: "n1".into(),
                kind: GeometryKind::Arrow,
                points: vec![Point2d { x: 0.0, y: 0.0 }, Point2d { x: 3.0, y: 4.0 }],
                color: "#ff0000".into(),
                line_width: 2.5,
                text: Some("看这里".into()),
            }],
        })
        .unwrap();
        let ann = &v["annotations"][0];
        assert!(ann.get("annotationId").is_some());
        assert!(ann.get("lineWidth").is_some());
        assert!(v.get("seq").is_some());
    }
}
