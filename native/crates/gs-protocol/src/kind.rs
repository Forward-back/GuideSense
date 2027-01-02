//! 帧头 `type(1)` 字节的消息码表。
//!
//! 规则（M1 决策）：`0x01..=0x7F` 为“上行”（Electron 控制平面 → sidecar），
//! `0x80..=0xFF` 为“下行”（sidecar → Electron），与 §9.3 表格的上下方向一一对应。
//! 编码值即线格式事实，TS 侧生成的是带点号消息名的字符串联合（便于日志/调试），
//! 两者由本文件的 `wire_name()` 单源映射，codec 测试断言一致。

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// 帧头 type 字节对应的消息种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum MsgKind {
    /// hello（上行 0x01）
    Hello,
    /// config.update（0x02）
    ConfigUpdate,
    /// master.set（0x03）
    MasterSet,
    /// magnifier.set（0x04）
    MagnifierSet,
    /// fx.set（0x05）
    FxSet,
    /// zoom.enabled.set（0x06）
    ZoomEnabledSet,
    /// zoom.reset（0x07）
    ZoomReset,
    /// fx.style.params（0x08）
    FxStyleParams,
    /// shape.set（0x12）
    ShapeSet,
    /// script.set（0x13，用户 JS 特效脚本正文，只在保存时发）
    ScriptSet,
    /// annotation.addAnchor（0x09）
    AnnotationAddAnchor,
    /// annotation.releaseAnchor（0x0A）
    AnnotationReleaseAnchor,
    /// annotation.restoreAnchor（0x0B）
    AnnotationRestoreAnchor,
    /// annotation.clear（0x0C）
    AnnotationClear,
    /// session.end（0x0D）
    SessionEnd,
    /// annotation.render.sync（0x0E）
    AnnotationRenderSync,
    /// input.textFocus.set（0x0F）
    InputTextFocusSet,
    /// window.list.req（上行 0x14，无载荷：请求列出可当选为舞台的顶层窗口，批 6B）
    WindowListReq,
    /// window.target.set（上行 0x15，设定舞台目标 HWND，None = 回自动跟随前台，批 6B）
    WindowTargetSet,
    /// windows.register（0x10）
    WindowsRegister,
    /// shutdown（0x11）
    Shutdown,
    /// hello_ack（下行 0x80）
    HelloAck,
    /// input.shortcut（0x81）
    InputShortcut,
    /// input.passthrough（0x82）
    InputPassthrough,
    /// zoom.state（0x83）
    ZoomState,
    /// view.frame（0x84，二进制载荷，见 frame_record）
    ViewFrame,
    /// anchor.created（0x85）
    AnchorCreated,
    /// anchor.update（0x86，二进制批量）
    AnchorUpdate,
    /// degrade（0x87）
    Degrade,
    /// health（0x88）
    Health,
    /// fatal（0x89）
    Fatal,
    /// fx.spot.shown（下行 0x8A，聚光压暗层上屏/下屏边沿）
    FxSpotShown,
    /// script.status（下行 0x8B，脚本装载结果/停用原因，只送设置页）
    ScriptStatus,
    /// window.list（下行 0x8C，可选窗口快照，按 Z 序自上而下，批 6B）
    WindowList,
    /// window.invalidated（下行 0x8D，显式目标失效并已自动回退，批 6B）
    WindowInvalidated,
}

impl MsgKind {
    /// 帧头 type 字节的线上编码值。新增消息必须保持既有值不变（线兼容）。
    pub const fn code(self) -> u8 {
        match self {
            MsgKind::Hello => 0x01,
            MsgKind::ConfigUpdate => 0x02,
            MsgKind::MasterSet => 0x03,
            MsgKind::MagnifierSet => 0x04,
            MsgKind::FxSet => 0x05,
            MsgKind::ZoomEnabledSet => 0x06,
            MsgKind::ZoomReset => 0x07,
            MsgKind::FxStyleParams => 0x08,
            MsgKind::AnnotationAddAnchor => 0x09,
            MsgKind::AnnotationReleaseAnchor => 0x0A,
            MsgKind::AnnotationRestoreAnchor => 0x0B,
            MsgKind::AnnotationClear => 0x0C,
            MsgKind::SessionEnd => 0x0D,
            MsgKind::AnnotationRenderSync => 0x0E,
            MsgKind::InputTextFocusSet => 0x0F,
            MsgKind::WindowsRegister => 0x10,
            MsgKind::Shutdown => 0x11,
            MsgKind::WindowListReq => 0x14,
            MsgKind::WindowTargetSet => 0x15,
            MsgKind::ShapeSet => 0x12,
            MsgKind::ScriptSet => 0x13,
            MsgKind::HelloAck => 0x80,
            MsgKind::InputShortcut => 0x81,
            MsgKind::InputPassthrough => 0x82,
            MsgKind::ZoomState => 0x83,
            MsgKind::ViewFrame => 0x84,
            MsgKind::AnchorCreated => 0x85,
            MsgKind::AnchorUpdate => 0x86,
            MsgKind::Degrade => 0x87,
            MsgKind::Health => 0x88,
            MsgKind::Fatal => 0x89,
            MsgKind::FxSpotShown => 0x8A,
            MsgKind::ScriptStatus => 0x8B,
            MsgKind::WindowList => 0x8C,
            MsgKind::WindowInvalidated => 0x8D,
        }
    }

    /// 从帧头 type 字节还原；未知值返回 None（接收方按 §9.3 忽略未识别消息）。
    pub const fn from_code(code: u8) -> Option<MsgKind> {
        Some(match code {
            0x01 => MsgKind::Hello,
            0x02 => MsgKind::ConfigUpdate,
            0x03 => MsgKind::MasterSet,
            0x04 => MsgKind::MagnifierSet,
            0x05 => MsgKind::FxSet,
            0x06 => MsgKind::ZoomEnabledSet,
            0x07 => MsgKind::ZoomReset,
            0x08 => MsgKind::FxStyleParams,
            0x09 => MsgKind::AnnotationAddAnchor,
            0x0A => MsgKind::AnnotationReleaseAnchor,
            0x0B => MsgKind::AnnotationRestoreAnchor,
            0x0C => MsgKind::AnnotationClear,
            0x0D => MsgKind::SessionEnd,
            0x0E => MsgKind::AnnotationRenderSync,
            0x0F => MsgKind::InputTextFocusSet,
            0x10 => MsgKind::WindowsRegister,
            0x11 => MsgKind::Shutdown,
            0x12 => MsgKind::ShapeSet,
            0x13 => MsgKind::ScriptSet,
            0x14 => MsgKind::WindowListReq,
            0x15 => MsgKind::WindowTargetSet,
            0x80 => MsgKind::HelloAck,
            0x81 => MsgKind::InputShortcut,
            0x82 => MsgKind::InputPassthrough,
            0x83 => MsgKind::ZoomState,
            0x84 => MsgKind::ViewFrame,
            0x85 => MsgKind::AnchorCreated,
            0x86 => MsgKind::AnchorUpdate,
            0x87 => MsgKind::Degrade,
            0x88 => MsgKind::Health,
            0x89 => MsgKind::Fatal,
            0x8A => MsgKind::FxSpotShown,
            0x8B => MsgKind::ScriptStatus,
            0x8C => MsgKind::WindowList,
            0x8D => MsgKind::WindowInvalidated,
            _ => return None,
        })
    }

    /// §9.3 表格里的点号消息名（TS 联合、日志、degrade 提示都用它）。
    pub const fn wire_name(self) -> &'static str {
        match self {
            MsgKind::Hello => "hello",
            MsgKind::ConfigUpdate => "config.update",
            MsgKind::MasterSet => "master.set",
            MsgKind::MagnifierSet => "magnifier.set",
            MsgKind::FxSet => "fx.set",
            MsgKind::ZoomEnabledSet => "zoom.enabled.set",
            MsgKind::ZoomReset => "zoom.reset",
            MsgKind::FxStyleParams => "fx.style.params",
            MsgKind::AnnotationAddAnchor => "annotation.addAnchor",
            MsgKind::AnnotationReleaseAnchor => "annotation.releaseAnchor",
            MsgKind::AnnotationRestoreAnchor => "annotation.restoreAnchor",
            MsgKind::AnnotationClear => "annotation.clear",
            MsgKind::SessionEnd => "session.end",
            MsgKind::AnnotationRenderSync => "annotation.render.sync",
            MsgKind::InputTextFocusSet => "input.textFocus.set",
            MsgKind::WindowsRegister => "windows.register",
            MsgKind::Shutdown => "shutdown",
            MsgKind::ShapeSet => "shape.set",
            MsgKind::ScriptSet => "script.set",
            MsgKind::WindowListReq => "window.list.req",
            MsgKind::WindowTargetSet => "window.target.set",
            MsgKind::HelloAck => "hello_ack",
            MsgKind::InputShortcut => "input.shortcut",
            MsgKind::InputPassthrough => "input.passthrough",
            MsgKind::ZoomState => "zoom.state",
            MsgKind::ViewFrame => "view.frame",
            MsgKind::AnchorCreated => "anchor.created",
            MsgKind::AnchorUpdate => "anchor.update",
            MsgKind::Degrade => "degrade",
            MsgKind::Health => "health",
            MsgKind::Fatal => "fatal",
            MsgKind::FxSpotShown => "fx.spot.shown",
            MsgKind::ScriptStatus => "script.status",
            MsgKind::WindowList => "window.list",
            MsgKind::WindowInvalidated => "window.invalidated",
        }
    }

    /// 是否为下行（sidecar → Electron）消息。
    pub const fn is_downstream(self) -> bool {
        self.code() >= 0x80
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [MsgKind; 35] = [
        MsgKind::Hello,
        MsgKind::ConfigUpdate,
        MsgKind::MasterSet,
        MsgKind::MagnifierSet,
        MsgKind::FxSet,
        MsgKind::ZoomEnabledSet,
        MsgKind::ZoomReset,
        MsgKind::FxStyleParams,
        MsgKind::AnnotationAddAnchor,
        MsgKind::AnnotationReleaseAnchor,
        MsgKind::AnnotationRestoreAnchor,
        MsgKind::AnnotationClear,
        MsgKind::SessionEnd,
        MsgKind::AnnotationRenderSync,
        MsgKind::InputTextFocusSet,
        MsgKind::WindowsRegister,
        MsgKind::Shutdown,
        MsgKind::ShapeSet,
        MsgKind::ScriptSet,
        MsgKind::WindowListReq,
        MsgKind::WindowTargetSet,
        MsgKind::HelloAck,
        MsgKind::InputShortcut,
        MsgKind::InputPassthrough,
        MsgKind::ZoomState,
        MsgKind::ViewFrame,
        MsgKind::AnchorCreated,
        MsgKind::AnchorUpdate,
        MsgKind::Degrade,
        MsgKind::Health,
        MsgKind::Fatal,
        MsgKind::FxSpotShown,
        MsgKind::ScriptStatus,
        MsgKind::WindowList,
        MsgKind::WindowInvalidated,
    ];

    /// code ↔ from_code 双射，且上行/下行段不许串门。
    #[test]
    fn code_roundtrip_is_bijective() {
        let mut seen = std::collections::HashSet::new();
        for k in ALL {
            assert!(seen.insert(k.code()), "重复编码值: {k:?}");
            assert_eq!(MsgKind::from_code(k.code()), Some(k));
            assert_eq!(k.is_downstream(), k.code() >= 0x80);
        }
        assert_eq!(seen.len(), ALL.len());
        // 未分配值必须解析失败
        assert_eq!(MsgKind::from_code(0x00), None);
        assert_eq!(MsgKind::from_code(0x40), None);
        assert_eq!(MsgKind::from_code(0xFE), None);
    }
}
