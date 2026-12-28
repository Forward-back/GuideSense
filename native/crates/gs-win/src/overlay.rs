//! 覆盖窗口（全屏透明置顶层）FFI —— M1 有意留桩。
//!
//! 原因（§8.3）：渲染所有权计划由控制平面（Electron/后续 native 渲染）承担，
//! M1 的 sidecar 不创建窗口、不触碰显示器；CreateWindowExW + 消息循环 +
//! DXGI 交换链的组合需要一个真实桌面会话才能验证，超出“无显示器可跑”的
//! M1 边界。此处仅固定类型形状，M2 落地时替换实现而不改签名。

/// 覆盖层窗口的不透明句柄（M2 实装）。
#[derive(Debug)]
pub struct OverlayWindow {
    _private: (),
}

/// 覆盖层操作结果（M1 恒为 Unsupported）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayError {
    /// M1 未实装（能力上报 capabilities.overlay=false 的根因）
    Unsupported(&'static str),
}

impl OverlayWindow {
    /// 创建全屏透明置顶覆盖窗口 —— M1 桩：不尝试任何 Win32 调用。
    pub fn create_fullscreen() -> Result<Self, OverlayError> {
        Err(OverlayError::Unsupported(
            "M1 不创建覆盖窗口（渲染所有权属控制平面，见模块注释）",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stub_returns_typed_unsupported() {
        assert!(matches!(
            OverlayWindow::create_fullscreen(),
            Err(OverlayError::Unsupported(_))
        ));
    }
}
