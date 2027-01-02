//! `message_loop` 的 `config.update` 臂（自 `server.rs` 拆出，AGENTS.md 500 行上限）。
//!
//! 臂体连同中文注释（决策与坑的记录）逐字搬来，只把原先捕获的局部换成 `MsgCtx` 字段；
//! 控制流出口经 [`ArmOutcome`] 由 `message_loop` 统一映射。本批（批 5C C3）为给
//! `script.set` 臂腾出行数预算而拆出——`server.rs` 此前恰好 500 行贴线，
//! 加臂前必须先「再让一片」（owner 第九轮问答卡前置口径）。

use gs_protocol::consts::FLAG_REPLY;
use gs_protocol::messages::{ConfigUpdate, SidecarOutbound};

use crate::server::{build_health, send_outbound, ArmOutcome, MsgCtx, ServeError};

/// `SidecarInbound::ConfigUpdate` 臂（行为逐字一致）。
pub(crate) fn on_config_update(
    ctx: &mut MsgCtx<'_>,
    seq: u32,
    msg: ConfigUpdate,
) -> Result<ArmOutcome, ServeError> {
    // 批 4：全量快照接进热路径。缩放参数交给 StageControl（driver 每 tick
    // 拉取后喂 ZoomMachine），触发键交给 input 的进程级原子（钩子回调
    // 即时读，不重装钩子）。接纳的快照另留一份在 Session 里供观测。
    let snap = crate::snapshot::parse_zoom(&msg.config);
    // 只有版本号前进才应用（缩放参数与触发键一起）：重连重发的旧快照若也
    // 应用，一份「只带部分键」的快照会把已生效参数覆盖回出厂值。
    if !ctx.stage.set_zoom_params(msg.version, snap.params) {
        eprintln!(
            "[sidecar-server] config v{} 不比已应用的更新，忽略该快照",
            msg.version
        );
    } else {
        let prev_button = crate::input::hold_button_id();
        if !crate::input::set_hold_button(snap.hold_button) {
            // parse_zoom 只会给出 XBUTTON1/XBUTTON2；走到这里说明解析跑偏。
            eprintln!(
                "[sidecar-server] 触发键 {:?} 无法应用，保持 {prev_button:?}",
                snap.hold_button
            );
        }
        if prev_button != crate::input::hold_button_id() {
            // 正按着旧触发键的按压再也等不到匹配的 up（钩子只认新键），
            // 请求 driver 喂一次 Release，免得 machine 卡在 HOLD（批 4）。
            ctx.stage.request_release();
        }
        eprintln!(
            "[sidecar-server] config v{} 已落：按压 {:.2}x 范围 {:.2}–{:.2}x 步进 {:.2}x 触发键 {:?}",
            msg.version,
            snap.params.idle_target,
            snap.params.wheel_min,
            snap.params.wheel_max,
            snap.params.wheel_step,
            crate::input::hold_button_id()
        );
        // 记账必须与「是否应用」同源（OCR 批4 中危）：`Health.config_version`
        // 的契约是**已应用**的版本（gs-protocol messages.rs 注释）。原先无条件
        // 记账会让被忽略的旧快照把版本号写成未生效的那一份——Main 进程重启后
        // outbox 从 1 重新起算时尤其明显：health 报 v1、实际跑 v7 参数，
        // 控制面/集成测试按 config_version 判「配置已生效」会得假阳性。
        let mut s = ctx.session.lock().unwrap_or_else(|e| e.into_inner());
        s.config = Some(msg.config);
        s.config_version = msg.version;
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
