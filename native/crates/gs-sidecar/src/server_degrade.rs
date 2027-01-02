//! 消息面解码与降级语义（自 `server.rs` 拆出，AGENTS.md 500 行上限）。
//!
//! 本文件收拢与连接状态无关的消息面纯函数：`decode_inbound`（入站帧 kind → 消息）与
//! `kind_name_of`（消息名对照）只被 `message_loop` 骨架消费；三枚降级真值表
//! （`magnifier_degrade_detail` / `fx_effective` / `fx_degrade_detail`，心跳线程与单测
//! 直接调用）拆出后经 `crate::server` 的再导出保持原路径可用；外加 `message_loop` 的
//! catch-all 消息臂 `on_other`（M1 未实装的消息统一回 degrade）。行为与注释逐字一致。

use gs_protocol::codec::Frame;
use gs_protocol::consts::FLAG_REPLY;
use gs_protocol::messages::{Degrade, ErrorCode, SidecarInbound, SidecarOutbound};

use crate::fxctl::FxReq;
use crate::server::{send_outbound, ArmOutcome, MsgCtx, ServeError};

fn kind_name_of(v: &SidecarInbound) -> &'static str {
    match v {
        SidecarInbound::MasterSet(_) => "master.set",
        SidecarInbound::MagnifierSet(_) => "magnifier.set",
        SidecarInbound::FxSet(_) => "fx.set",
        SidecarInbound::ZoomEnabledSet(_) => "zoom.enabled.set",
        SidecarInbound::ZoomReset(_) => "zoom.reset",
        SidecarInbound::FxStyleParams(_) => "fx.style.params",
        SidecarInbound::ShapeSet(_) => "shape.set",
        SidecarInbound::AnnotationAddAnchor(_) => "annotation.addAnchor",
        SidecarInbound::AnnotationReleaseAnchor(_) => "annotation.releaseAnchor",
        SidecarInbound::AnnotationRestoreAnchor(_) => "annotation.restoreAnchor",
        SidecarInbound::AnnotationClear(_) => "annotation.clear",
        SidecarInbound::SessionEnd(_) => "session.end",
        SidecarInbound::InputTextFocusSet(_) => "input.textFocus.set",
        SidecarInbound::WindowsRegister(_) => "windows.register",
        SidecarInbound::WindowListReq(_) => "window.list.req",
        SidecarInbound::WindowTargetSet(_) => "window.target.set",
        _ => "unknown",
    }
}

/// 入站帧解码：kind → SidecarInbound（payload JSON）。
pub(crate) fn decode_inbound(f: &Frame) -> Result<SidecarInbound, String> {
    let kind = f
        .msg_kind()
        .ok_or_else(|| format!("unknown kind code 0x{:02X}", f.kind))?;
    // 方向门：客户端只能发上行帧（code < 0x80）；is_downstream()==(code>=0x80) 是
    // sidecar→Electron 方向，收到即协议违例（ts 侧集成实测纠正了此前的反向写法）。
    if kind.is_downstream() {
        return Err(format!("kind {kind:?} is not a client-to-server message"));
    }
    serde_json::from_slice::<SidecarInbound>(&f.payload)
        .map_err(|e| format!("payload decode failed: {e}"))
}

/// 纯函数（OCR 批 5A 中危）：**要求开着** + **窗未建立** + **线程留有失败诊断** ⇒ 返回要上报的
/// 降级文案，否则 `None`。
///
/// 为何要三个条件一起看：`magnifier.set(true)` 当拍只表示参数已收下，建窗在放大镜线程里
/// 异步发生（下一拍 16ms），所以 `!open` 单独出现多半只是还没轮到；而 `last_error.is_some()`
/// 说明线程真试过并失败了（`MagInitialize` 返回 FALSE、非交互会话等）。心跳按本函数在
/// **边沿**推一次 `Degrade{Magnifier}`，避免「用户以为放大镜开着、屏幕上什么都没有」。
pub(crate) fn magnifier_degrade_detail(
    req_enabled: bool,
    open: bool,
    last_error: Option<&str>,
) -> Option<String> {
    if req_enabled && !open {
        last_error.map(str::to_owned)
    } else {
        None
    }
}

/// 总开关与用户开关合成一份特效请求（批 5B 的唯一合成点）。
///
/// 为什么在消息循环里合成，而不是把 master 位塞进 `FxReq` 让线程自己判：`FxReq` 表达的是
/// 「这一拍该画什么」，总开关表达的是「GuideSense 是否在在场拦截输入」——后者还同时管着
/// 两个钩子与舞台。混进请求会让特效线程变成总开关的第二个执行点，两处读同一原子迟早分叉。
pub(crate) fn fx_effective(base: &FxReq, master_on: bool) -> FxReq {
    FxReq {
        enabled: master_on,
        ..base.clone()
    }
}

/// 特效降级判定（纯函数，与 `magnifier_degrade_detail` 同构）：
/// 只有「按请求该看见」而「线程报没画出来」且留有失败原因时才推 Degrade。
/// `visible` 单独为 false 不算故障——刚下发还没轮到下一拍是常态。
pub(crate) fn fx_degrade_detail(
    want_visible: bool,
    visible: bool,
    last_error: Option<&str>,
) -> Option<String> {
    if want_visible && !visible {
        last_error.map(str::to_owned)
    } else {
        None
    }
}

/// `SidecarInbound` catch-all 臂（自 `message_loop` 的 `other` 臂原样搬来；行为逐字一致）。
pub(crate) fn on_other(
    ctx: &mut MsgCtx<'_>,
    seq: u32,
    other: SidecarInbound,
) -> Result<ArmOutcome, ServeError> {
    // M1 未实装的控制消息：不致命，回 degrade 说明。
    let d = SidecarOutbound::Degrade(Degrade {
        feature: gs_protocol::messages::CapabilityId::Capture,
        reason: ErrorCode::CapabilityUnavailable,
        detail: format!("M1 未实装 {}", kind_name_of(&other)),
        suggestion: "等待 M2+ 迁移捕获/标注原语".into(),
    });
    send_outbound(ctx.tx, &d, FLAG_REPLY, seq)?;
    Ok(ArmOutcome::Continue)
}
