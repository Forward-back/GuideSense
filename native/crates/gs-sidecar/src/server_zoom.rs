//! `message_loop` 的输入总开关族消息臂（自 `server.rs` 拆出，AGENTS.md 500 行上限）。
//!
//! 本模块装 `zoom.enabled.set`、`master.set` 与 `input.textFocus.set` 三条臂。
//! 三条同族：都以「进程级门 + 线程在场」为语义（批 3 输入门族），应答同走 health 回执；
//! 其中 `master.set` 与特效族（`server_fx.rs`）共享影子状态 `fx_base`/`master_on`，
//! 经 `MsgCtx` 的 `&mut` 字段读写。臂体连同中文注释（决策与坑的记录）逐字搬来，
//! 行为与拆分前逐字一致。

use gs_protocol::consts::FLAG_REPLY;
use gs_protocol::messages::{
    Degrade, ErrorCode, InputTextFocusSet, MasterSet, SidecarOutbound, ZoomEnabledSet,
};

use crate::input;
use crate::server::{build_health, fx_effective, send_outbound, ArmOutcome, MsgCtx, ServeError};

/// `SidecarInbound::ZoomEnabledSet` 臂（自 `message_loop` 原样搬来；行为逐字一致）。
pub(crate) fn on_zoom_enabled_set(
    ctx: &mut MsgCtx<'_>,
    seq: u32,
    msg: ZoomEnabledSet,
) -> Result<ArmOutcome, ServeError> {
    if msg.enabled {
        // 探测失败 → degrade 报原因；sidecar 存活与其余消息处理不受影响。
        let probe = (ctx.cfg.capture_probe)();
        if probe.supported {
            ctx.stage.set_enabled(true);
            eprintln!(
                "[sidecar] zoom.enabled.set=true → 舞台线程启动（设备/帧池/隐藏窗口，不建会话）"
            );
            let h = build_health(
                ctx.session,
                ctx.view_state,
                ctx.started,
                ctx.frames,
                Some(seq),
            );
            send_outbound(ctx.tx, &SidecarOutbound::Health(h), FLAG_REPLY, seq)?;
        } else {
            let reason = probe
                .reason
                .unwrap_or_else(|| "capture probe failed (no detail)".to_string());
            eprintln!("[sidecar] zoom.enabled.set rejected: {reason}");
            let d = SidecarOutbound::Degrade(Degrade {
                feature: gs_protocol::messages::CapabilityId::Capture,
                reason: ErrorCode::CapabilityUnavailable,
                detail: reason,
                suggestion: "检查 GPU 驱动/前台窗口类型；能力来自进程级探测缓存".into(),
            });
            send_outbound(ctx.tx, &d, FLAG_REPLY, seq)?;
        }
    } else {
        ctx.stage.set_enabled(false);
        eprintln!("[sidecar] zoom.enabled.set=false → 舞台销毁（stop_session→窗口→设备）");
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

/// `SidecarInbound::MasterSet` 臂（自 `message_loop` 原样搬来；行为逐字一致）。
pub(crate) fn on_master_set(
    ctx: &mut MsgCtx<'_>,
    seq: u32,
    msg: MasterSet,
) -> Result<ArmOutcome, ServeError> {
    // 批 3：总开关真正接管输入钩子在场（docs/02 §3.3 第六轮口径「开即装、
    // 关即摘」；PRD FR-03 + §8.3）。语义边界：
    // - off：摘键盘钩子 + 顺带停舞台（沿用旧语义，避免窗口滞留），并把
    //   `MASTER_ON` 门置 false —— 鼠标钩子即便还在场也立刻不吞键。
    //   （OCR 批 3 #8：鼠标钩子那一侧原本从不读 `MASTER_ON`，只读
    //   `zoom.enabled.set` 的两个门，于是 master off 之后侧键仍被吞；
    //   现在 `input::hook_proc` 把 `!master_on()` 也并入抑制条件。）
    // - on：只保证钩子在场，**不动舞台**：缩放启用仍由 `zoom.enabled.set`
    //   决定，总开关管的是「GuideSense 是否在场拦截输入」。
    // 应答从「恒回 M1 未实装 degrade」改成 health：`inputHooks` 位就是
    // 本次操作的结论，控制平面据此决定 globalShortcut 兜底去留。
    if msg.enabled {
        *ctx.master_on = true;
        input::set_master_on(true);
        ctx.fx.set(fx_effective(ctx.fx_base, true));
        if let Err(e) = ctx.key_ctl.enable() {
            eprintln!("[sidecar-server] master.set(true) 装键盘钩子失败: {e}");
            let d = SidecarOutbound::Degrade(Degrade {
                feature: gs_protocol::messages::CapabilityId::InputHooks,
                reason: ErrorCode::Win32Error,
                detail: format!("键盘钩子安装失败: {e}"),
                suggestion: "控制平面继续用 globalShortcut 兜底该动作".into(),
            });
            // flags 0（OCR 批 3 #18）：本臂随后一定用 health 回同一个 seq，
            // degrade 再带 FLAG_REPLY 就成了「一个 seq 两个应答」。
            send_outbound(ctx.tx, &d, 0, 1)?;
        }
    } else {
        *ctx.master_on = false;
        input::set_master_on(false);
        ctx.key_ctl.disable();
        ctx.stage.set_enabled(false);
        // 批 5A：总开关关 ⇒ 局部放大镜一并隐藏（docs/01-产品需求文档.md:97
        // 「关即全部停用」）。控制平面其实也会跟着发 magnifier.set(false)，
        // 这里是 sidecar 侧的兜底：不依赖对端顺序，避免关掉总开关后透镜还挂着。
        ctx.lens.stop();
        // 特效同一条口径（批 5B）：关层但留线程，重开总开关即刻恢复跟随。
        ctx.fx.stop();
    }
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

/// `SidecarInbound::InputTextFocusSet` 臂（自 `message_loop` 原样搬来；行为逐字一致）。
pub(crate) fn on_input_text_focus_set(
    ctx: &mut MsgCtx<'_>,
    seq: u32,
    msg: InputTextFocusSet,
) -> Result<ArmOutcome, ServeError> {
    // 批 3：真消费。此前这条消息落到 `other` 臂回「M1 未实装」，而
    // docs/02:37/:157 写的是「只被接收计数」——两头都不实（批 3 记录）。
    // 写进 `input` 的进程级门：鼠标与键盘钩子下一帧起读到同一结论，
    // 于是「聚焦期间不吞键、不劫持滚轮、不触发按住键」一次到位
    // （PRD §8.3 / FR-15:267；已吞待配的侧键 up 仍由决策表补 Release）。
    input::set_text_focus(msg.focused);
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
