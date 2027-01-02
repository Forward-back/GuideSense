use serde::{Deserialize, Serialize};
use ts_rs::TS;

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
    /// 是否支持**显式选定演示窗口**（`window.list.req` / `window.target.set` /
    /// `window.list` / `window.invalidated` 四条消息，§8.2，批 6B）。
    /// 同样取 `Option<bool>`：老 sidecar 的 `hello_ack` 没这个键，`bool` 会让整条 ack 解析失败；
    /// 消费方一律 `=== true` 才发上行 `window.*`（老 sidecar 收到未知 type 会回 `Fatal` 断连）。
    #[serde(default)]
    pub window_target: Option<bool>,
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
