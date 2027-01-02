use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::common::{AnchorState, Capabilities, CapabilityId, DegradeInfo, ErrorCode, ViewState};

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
