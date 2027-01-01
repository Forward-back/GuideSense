//! `message_loop` 的特效族消息臂（自 `server.rs` 拆出，AGENTS.md 500 行上限）。
//!
//! 本模块装 `fx.set` 与 `fx.style.params` 两条臂。二者与另一条 `master.set`（在
//! `server_zoom.rs`）共同读写同一份影子状态 `fx_base`/`master_on`，经 `MsgCtx` 的
//! `&mut` 字段跨帧累计——三份输入合成一份 `FxReq` 的唯一合成点是 `fx_effective`。
//! 臂体连同中文注释（决策与坑的记录）逐字搬来，行为与拆分前逐字一致。

use gs_protocol::consts::FLAG_REPLY;
use gs_protocol::messages::{Degrade, ErrorCode, FxSet, FxStyleParams, SidecarOutbound};

use crate::fxctl::{hide_flag_from_json, spot_style_from_json, style_from_json};
use crate::server::{build_health, fx_effective, send_outbound, ArmOutcome, MsgCtx, ServeError};

/// `SidecarInbound::FxSet` 臂（自 `message_loop` 原样搬来；行为逐字一致）。
pub(crate) fn on_fx_set(
    ctx: &mut MsgCtx<'_>,
    seq: u32,
    msg: FxSet,
) -> Result<ArmOutcome, ServeError> {
    // 批 5B：三个开关落到特效线程的请求槽（真消费点 `fxctl.rs`）。与
    // magnifier 同口径：本拍回的 `Health` 只说明「参数已收下」，建层在
    // 线程里异步发生；运行时失败由心跳按边沿推 `Degrade{Overlay}`。
    ctx.fx_base.ring = msg.highlight_ring;
    ctx.fx_base.ripple = msg.ripple;
    ctx.fx_base.spotlight = msg.spotlight;
    ctx.fx.set(fx_effective(ctx.fx_base, *ctx.master_on));
    let h = build_health(
        ctx.session,
        ctx.view_state,
        ctx.started,
        ctx.frames,
        Some(seq),
    );
    send_outbound(ctx.tx, &SidecarOutbound::Health(h), FLAG_REPLY, seq)?;
    Ok(ArmOutcome::Continue)
}

/// `SidecarInbound::FxStyleParams` 臂（自 `message_loop` 原样搬来；行为逐字一致）。
pub(crate) fn on_fx_style_params(
    ctx: &mut MsgCtx<'_>,
    seq: u32,
    msg: FxStyleParams,
) -> Result<ArmOutcome, ServeError> {
    // 样式通道 = IPC 全量参数（owner 问答卡口径）。脏键逐条夹取并留话，
    // 不整帧作废；脚本失败（`error` 非空）回落内置默认并回 Degrade —
    // 这正是 `gs-protocol/src/messages.rs:236` 注释定的语义。
    // 脚本失败与脏键要分开说：前者是**整份样式重置**，后者是逐项夹取，
    // 建议文案不同（OCR 批 5B 中危 5）。`ErrorCode` 里没有「脚本失败」这一码，
    // 新增要改协议并重生成 TS 类型，代价大于收益，故用 detail/suggestion 区分。
    let script_failed = msg.error.is_some();
    let notes = match &msg.error {
        Some(err) => {
            ctx.fx_base.style = Default::default();
            ctx.fx_base.ripple_style = Default::default();
            ctx.fx_base.spot = Default::default();
            vec![format!("特效脚本失败，已回落内置默认样式: {err}")]
        }
        None => {
            let (ring, ripple, mut notes) = style_from_json(&msg.params);
            ctx.fx_base.style = ring;
            ctx.fx_base.ripple_style = ripple;
            let (hide, hide_note) = hide_flag_from_json(&msg.params);
            if let Some(h) = hide {
                ctx.fx_base.hide_system_cursor = h;
            }
            notes.extend(hide_note);
            // 聚光样式同帧一起读：脚本一次给全量参数，分两帧生效会让控制面
            // 收到「已生效」的 Health 而屏幕上只改了一半。
            let (spot, spot_notes) = spot_style_from_json(&msg.params);
            if let Some(s) = spot {
                ctx.fx_base.spot = s;
            }
            notes.extend(spot_notes);
            notes
        }
    };
    ctx.fx.set(fx_effective(ctx.fx_base, *ctx.master_on));
    if notes.is_empty() {
        let h = build_health(
            ctx.session,
            ctx.view_state,
            ctx.started,
            ctx.frames,
            Some(seq),
        );
        send_outbound(ctx.tx, &SidecarOutbound::Health(h), FLAG_REPLY, seq)?;
    } else {
        let d = SidecarOutbound::Degrade(Degrade {
            feature: gs_protocol::messages::CapabilityId::Overlay,
            reason: ErrorCode::InvalidJson,
            detail: notes.join("；"),
            suggestion: if script_failed {
                "脚本这次没给出可用样式，已整份回落内置默认；修好脚本或关掉自定义即恢复".into()
            } else {
                "越界的样式项已按默认值处理，其余参数照常生效".into()
            },
        });
        send_outbound(ctx.tx, &d, FLAG_REPLY, seq)?;
    }
    Ok(ArmOutcome::Continue)
}
