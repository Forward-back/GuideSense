//! `message_loop` 的特效族消息臂（自 `server.rs` 拆出，AGENTS.md 500 行上限）。
//!
//! 本模块装 `fx.set` 与 `fx.style.params` 两条臂。二者与另一条 `master.set`（在
//! `server_zoom.rs`）共同读写同一份影子状态 `fx_base`/`master_on`，经 `MsgCtx` 的
//! `&mut` 字段跨帧累计——三份输入合成一份 `FxReq` 的唯一合成点是 `fx_effective`。
//! 臂体连同中文注释（决策与坑的记录）逐字搬来，行为与拆分前逐字一致。

use gs_protocol::consts::FLAG_REPLY;
use gs_protocol::messages::{Degrade, ErrorCode, FxSet, FxStyleParams, SidecarOutbound};
use gs_protocol::script::{clamp_reason, ScriptSet, ScriptState, ScriptStatus, SCRIPT_SOURCE_MAX_BYTES};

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

/// `SidecarInbound::ScriptSet` 臂（批 5C C3，用户特效脚本）。
pub(crate) fn on_script_set(
    ctx: &mut MsgCtx<'_>,
    seq: u32,
    msg: ScriptSet,
) -> Result<ArmOutcome, ServeError> {
    // 正文超长在进槽前挡掉：`fxjs::load` 里还会用同一个常量再挡一次（装载是最终防线），
    // 但在这里挡能当场回一条带建议的 `Degrade`，设置页不必等异步状态帧就知道「这份太大」。
    // detail **只报字节数**：脚本正文属用户内容，不进日志、不进诊断帧（`script.rs:1-8`）。
    if let Some(src) = &msg.source {
        if src.len() > SCRIPT_SOURCE_MAX_BYTES {
            let detail = format!(
                "脚本 {} 字节，超过上限 {} 字节，未装载",
                src.len(),
                SCRIPT_SOURCE_MAX_BYTES
            );
            let d = SidecarOutbound::Degrade(Degrade {
                feature: gs_protocol::messages::CapabilityId::Overlay,
                reason: ErrorCode::InvalidJson,
                detail: detail.clone(),
                suggestion: "把脚本精简到上限以内，或关掉自定义特效回到内置样式".into(),
            });
            send_outbound(ctx.tx, &d, FLAG_REPLY, seq)?;
            // 超限**不投递正文，但必须让特效线程停掉手上那份旧脚本**：投递计数只在
            // `set_script` 里自增，直接早返回就等于「这条被忽略了」——线程会继续每拍求值
            // 上一次保存的脚本并照常报 `Running`，于是超限那条没生效、旧那条又还挂着，
            // 与刚回给主进程的「已拒绝」直接矛盾（OCR 批 5C C3 收口轮高危）。
            // `receive_script(None, …)` 走的是与「恢复内置」完全相同的那条路径。
            ctx.fx.receive_script(None, msg.gen);
            // 同时补一条 `script.status{Rejected}`：设置页只读状态帧（`script-panel.tsx` 不看
            // `Degrade`），光清槽不给裁决的话面板会一直挂着**上一份**脚本的「生效中」
            // （OCR 批 5C C3 中危）。gen 原样回传，让设置页能把报错对回那次保存。
            let st = SidecarOutbound::ScriptStatus(ScriptStatus {
                state: ScriptState::Rejected,
                gen: msg.gen,
                reason: Some(clamp_reason(&detail)),
            });
            // 第二条**不带** `FLAG_REPLY`：一个 `seq` 只能回一次，两帧都带应答标志会让主进程
            // 把后到的那条也当成对同一请求的回复去清账（`supervisor.ts` 的 `lastError` 路径）。
            send_outbound(ctx.tx, &st, 0, seq)?;
            return Ok(ArmOutcome::Continue);
        }
    }
    // 投递即返回：QuickJS 只在特效线程上碰（`Ctx` 非 `Send`），语法检查、装载试跑、连续超时
    // 停用都在那里发生，结果按边沿走 `script.status`（0x8B）。本拍这条 `Health` 的含义与
    // `fx.set` 完全一致：**参数已收下**，不代表脚本可用。
    // `source: None` = 停用并回内置样式（设置页「恢复内置」）。
    ctx.fx.receive_script(msg.source, msg.gen);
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
