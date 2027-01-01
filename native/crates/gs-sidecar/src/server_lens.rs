//! `message_loop` 的放大镜族消息臂（自 `server.rs` 拆出，AGENTS.md 500 行上限）。
//!
//! 本模块只装两条臂：`magnifier.set`（批 5A 起真消费，参数写进放大镜线程的请求槽）与
//! `shape.set`（批 5C 起按 target 分流到放大镜区域或聚光形状）。臂体连同中文注释
//! （决策与坑的记录）逐字搬来，只把原先捕获的局部换成 `MsgCtx` 字段；控制流出口经
//! [`ArmOutcome`] 由 `message_loop` 统一映射。

use gs_protocol::consts::FLAG_REPLY;
use gs_protocol::messages::{Degrade, ErrorCode, MagnifierSet, ShapeSet, SidecarOutbound};

use crate::server::{build_health, send_outbound, ArmOutcome, MsgCtx, ServeError};

/// `SidecarInbound::MagnifierSet` 臂（自 `message_loop` 原样搬来；行为逐字一致）。
pub(crate) fn on_magnifier_set(
    ctx: &mut MsgCtx<'_>,
    seq: u32,
    msg: MagnifierSet,
) -> Result<ArmOutcome, ServeError> {
    // 批 5A：真消费。此前 off 臂回 degrade、on 臂落 catch-all，两头都是桩。
    // 参数写进共享请求，放大镜线程下一拍（16ms）建窗/改倍率/关窗；
    // 舞台不受本消息影响（WP3b 结论保留：zoom.enabled.set 与 master off
    // 才是舞台生命周期边界）。
    //
    // 口径修正（OCR 批 5A 中危）：本拍回的 `Health` **不含放大镜字段**，
    // 所以它只能说明「参数已收下」，不能当作「窗已建好」——建窗在线程里异步发生。
    // 两处补口：① 系统放大镜不可用时直接回 `Degrade{Magnifier}`，不假装接受；
    // ② 运行时建窗失败由心跳线程按边沿推 `Degrade{Magnifier}`（见
    // `magnifier_degrade_detail`），控制平面由此能区分「放大镜开着」与「以为开着」。
    if msg.enabled && !(ctx.cfg.magnifier_probe)() {
        let d = SidecarOutbound::Degrade(Degrade {
            feature: gs_protocol::messages::CapabilityId::Magnifier,
            reason: ErrorCode::CapabilityUnavailable,
            detail: "系统放大镜不可用（magnification.dll / WC_MAGNIFIER 探测失败）".into(),
            suggestion: "本机无法启用局部放大镜；整屏缩放与标注不受影响".into(),
        });
        send_outbound(ctx.tx, &d, FLAG_REPLY, seq)?;
    } else {
        ctx.lens
            .set_params(msg.enabled, msg.zoom, msg.width, msg.height);
        let h = build_health(
            ctx.session,
            ctx.view_state,
            ctx.started,
            ctx.frames,
            Some(seq),
        );
        send_outbound(ctx.tx, &SidecarOutbound::Health(h), FLAG_REPLY, seq)?;
    }
    Ok(ArmOutcome::Continue)
}

/// `SidecarInbound::ShapeSet` 臂（自 `message_loop` 原样搬来；行为逐字一致）。
pub(crate) fn on_shape_set(
    ctx: &mut MsgCtx<'_>,
    seq: u32,
    msg: ShapeSet,
) -> Result<ArmOutcome, ServeError> {
    // 批 5C C1：统一形状消息按 target 分流（owner 第七轮追加卡 Q5）。
    use gs_protocol::messages::ShapeTarget;
    // 两个 target 的校验与应答路径**完全同形**（同一真相源 `shapegeom::polygon`，
    // 只是消费方是 `SetWindowRgn` 还是遮罩挖洞），故只写一遍，target 之间只差
    // 「报哪个能力」与「写哪个槽」（OCR 批 5C C2：此前两份逐字复制）。
    let (feature, spot, label) = match msg.target {
        ShapeTarget::Magnifier => (gs_protocol::messages::CapabilityId::Magnifier, false, ""),
        ShapeTarget::Spotlight => (gs_protocol::messages::CapabilityId::Overlay, true, "聚光"),
    };
    // 明显不可用的多边形在请求边界当场拒绝，不等线程下一拍才发现——形状留在
    // 上一份，控制平面能立刻看到原因（尺寸相关的夹取诊断由线程写进 last_error，
    // 随心跳上报，理由见 `MagnifierSet` 臂的口径修正）。
    let unusable = msg.shape.as_ref().is_some_and(|s| {
        s.kind == gs_protocol::messages::ShapeKind::Polygon && s.vertices.len() < 6
    });
    if unusable {
        let d = SidecarOutbound::Degrade(Degrade {
            feature,
            reason: ErrorCode::InvalidJson,
            detail: format!("{label}多边形顶点少于 3 个，形状未生效"),
            suggestion: "vertices 是 x,y 交替的归一化数组，至少 6 个分量".into(),
        });
        send_outbound(ctx.tx, &d, FLAG_REPLY, seq)?;
    } else {
        if spot {
            ctx.fx.set_spot_shape(msg.shape);
        } else {
            ctx.lens.set_shape(msg.shape);
        }
        let h = build_health(
            ctx.session,
            ctx.view_state,
            ctx.started,
            ctx.frames,
            Some(seq),
        );
        send_outbound(ctx.tx, &SidecarOutbound::Health(h), FLAG_REPLY, seq)?;
    }
    Ok(ArmOutcome::Continue)
}
