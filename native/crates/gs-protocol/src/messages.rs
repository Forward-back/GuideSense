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
use crate::window::{WindowInvalidated, WindowList, WindowListRequest, WindowTargetSet};


// 本文件按消息方向分片（AGENTS.md 文件上限 500 行，批 6A 机械拆分，内容零改动）：
// - `messages/common.rs`：基础支撑类型（几何、能力位、降级、错误码、状态枚举）
// - `messages/inbound.rs`：上行消息结构体（Electron → sidecar）
// - `messages/outbound.rs`：下行消息结构体（sidecar → Electron）
// - 本文件保留 tagged 联合与 `msg_kind()`——线格式的整体形状、路由的真相源
// - `messages/tests.rs`：线格式与 tag 一致性测试
// 分片对 crate 外部不可见，下游一律 `use gs_protocol::messages::X`。
mod common;
mod inbound;
mod outbound;

pub use common::*;
pub use inbound::*;
pub use outbound::*;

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
    #[serde(rename = "window.list.req")]
    WindowListReq(WindowListRequest),
    #[serde(rename = "window.target.set")]
    WindowTargetSet(WindowTargetSet),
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
    #[serde(rename = "window.list")]
    WindowList(WindowList),
    #[serde(rename = "window.invalidated")]
    WindowInvalidated(WindowInvalidated),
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
            SidecarInbound::WindowListReq(_) => MsgKind::WindowListReq,
            SidecarInbound::WindowTargetSet(_) => MsgKind::WindowTargetSet,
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
            SidecarOutbound::WindowList(_) => MsgKind::WindowList,
            SidecarOutbound::WindowInvalidated(_) => MsgKind::WindowInvalidated,
        }
    }
}


#[cfg(test)]
mod tests;
