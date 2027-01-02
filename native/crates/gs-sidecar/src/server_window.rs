//! 窗口目标臂（批 6B，ADR-0009）：`window.list.req` / `window.target.set` 两条消费链路，
//! 加上心跳线程用的目标有效性轮询（决策 4）。
//!
//! 为什么候选列表在 sidecar 出、不在主进程自己枚举：判据与热路径同源——能不能捕获由
//! WGC/DWM 的实际属性决定（`WS_EX_NOREDIRECTIONBITMAP`、cloaked、零客户区），这些查询已
//! 落在 `gs_win::windowlist`；主进程再拿一份 `windows` 依赖只会造成两套口径。
//!
//! 三条硬口径（`docs/决策记录/ADR-0009-PlanB舞台源显式选择演示窗口.md`）：
//! - 决策 3：**不可捕获但可枚举的窗口保留并带原因**，UI 置灰，臂里不剔除。
//! - 决策 4 / 补充 4：**最小化 = 暂停，不是失效**。故选中一个最小化窗合法放行，轮询也
//!   不因此报失效（ stage 侧走既有的 source_lost→重试链，恢复后自动重起会话）。
//! - 补充 6：标题不落日志（标题属屏幕内容范畴），这里只 log HWND 与进程名。

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use gs_protocol::consts::FLAG_REPLY;
use gs_protocol::window::{
    WindowInvalidReason, WindowInvalidated, WindowList, WindowListEntry, WindowListRequest,
    WindowTargetSet, WindowUnfitReason,
};
use gs_protocol::messages::SidecarOutbound;

use gs_win::windowlist::{self, WindowState, WindowUnfit};

use crate::server::{build_health, send_outbound, ArmOutcome, MsgCtx, ServeError};
use crate::stage::StageControl;

/// 列表快照序号（进程内单调）：UI 据此丢弃乱序到达的旧列表，语义同 `annotation.render.sync`。
static LIST_SEQ: AtomicU64 = AtomicU64::new(0);

/// 「持续采不到帧」的判定阈值：连续这么多个心跳周期钉住着、想要会话、却一直没有会话，
/// 就认定这个目标采不了（决策 4 的 `AcquisitionFailed` 分支）。取 3 是拿 `health_interval`
/// 默认 1000ms 折算的约 3 秒——比 stage 自己的 500ms 重试链长得多，足以排除瞬时抖动，
/// 又不至于让用户对着黑屏等太久。
pub(crate) const WINDOW_STALL_LIMIT: u32 = 3;

/// `window.list.req` → `window.list` + `health`（同 `script.set` 的先例：载荷走自己的 tag，
/// health 作通用回程，控制面两条都按 `replyTo` 认领）。
pub(crate) fn on_window_list_req(
    ctx: &mut MsgCtx<'_>,
    seq: u32,
    _msg: WindowListRequest,
) -> Result<ArmOutcome, ServeError> {
    // 本进程自家窗口（舞台/放大镜/特效层/标注层宿主）由 `windowlist` 的 PID 判据自动剔除，
    // 不依赖 exclude——传空切片即可（见 windowlist.rs 模块头）。
    let entries = windowlist::list_candidates(&[], windowlist::WINDOW_LIST_MAX);
    let foreground = crate::stage::foreground_hwnd();
    let windows: Vec<WindowListEntry> = entries
        .into_iter()
        .map(|w| WindowListEntry {
            hwnd: w.hwnd as u64,
            title: w.title,
            process: w.process,
            origin: w.origin,
            size: w.size,
            foreground: (w.hwnd as i64) == foreground,
            unfit: w.unfit.map(map_unfit),
        })
        .collect();
    let list = SidecarOutbound::WindowList(WindowList {
        windows,
        foreground_hwnd: foreground as u64,
        seq: LIST_SEQ.fetch_add(1, Ordering::Relaxed) + 1,
    });
    send_outbound(ctx.tx, &list, FLAG_REPLY, seq)?;
    // 一个 seq 只回一次答复（`server_fx.rs:76` 的口径）：`window.list` 已经带了 `FLAG_REPLY`，
    // 这条 health 只作通用回程，再打应答标志会让控制面把后到的那条也当成同一请求的回复去清账。
    let h = build_health(ctx.session, ctx.view_state, ctx.started, ctx.frames, Some(seq));
    send_outbound(ctx.tx, &SidecarOutbound::Health(h), 0, seq)?;
    Ok(ArmOutcome::Continue)
}

/// `window.target.set` → 钉住/解除舞台目标。`hwnd: None` 与 `hwnd: Some(0)` 同义（回自动）。
///
/// 钉住前判一次死活：销毁的句柄不进钉住态（钉住一个永远起不了会话的 HWND 只会让画面
/// 一直黑着），改为立刻回 `window.invalidated{Closed}` 让 UI 清选中态。此刻最小化不拒
/// （补充 4 的暂停语义），零尺寸同理——那些状态会在轮询里以暂停形式表现。
pub(crate) fn on_window_target_set(
    ctx: &mut MsgCtx<'_>,
    seq: u32,
    msg: WindowTargetSet,
) -> Result<ArmOutcome, ServeError> {
    let want = msg.hwnd.unwrap_or(0);
    if want != 0 && matches!(windowlist::state(want as isize), WindowState::Invalid) {
        // 只拒绝本次请求，**不动**既有钉住值：选择器快照是异步的，用户点到一个刚好关掉的
        // 条目是可达的，此时把另一个合法选择一起清掉等于替用户做了决定。事件里的 `current`
        // 带真实钉住值，UI 据此显示选中态，不会把「拒绝」演成「已切回自动跟随」。
        let current = ctx.stage.target();
        let ev = SidecarOutbound::WindowInvalidated(WindowInvalidated {
            hwnd: want,
            reason: WindowInvalidReason::Closed,
            current: current as u64,
        });
        send_outbound(ctx.tx, &ev, 0, seq)?;
        eprintln!(
            "[sidecar] window.target.set 拒绝 hwnd={want}（窗口已不存在），当前钉住={}",
            if current == 0 { "自动跟随前台".to_string() } else { format!("hwnd={current}") }
        );
        return reply_health(ctx, seq);
    }
    // 协议侧 hwnd 是 u64（跨进程回传的原始句柄值），stage/Win32 侧统一按 isize/i64 走。
    ctx.stage.set_target(want as i64);
    stall_ticks().store(0, Ordering::Relaxed);
    let pinned = ctx.stage.target();
    eprintln!(
        "[sidecar] window.target.set → {}",
        if pinned == 0 { "自动跟随前台".to_string() } else { format!("钉住 hwnd={pinned}") }
    );
    reply_health(ctx, seq)
}

/// 纯判据（无 Win32 调用，故可直接单测）：给定目标状态与「停滞计数」，要不要判失效。
///
/// `stalled` = 本拍观测到「想要会话但没有会话」。`ticks` 是已连续 `stalled` 的周期数
/// （由调用方累计，本函数不改它）。最小化与未钉住一律不判失效——前者是暂停，后者无目标可判。
pub(crate) fn target_verdict(
    state: WindowState,
    stalled: bool,
    ticks: u32,
) -> Option<WindowInvalidReason> {
    match state {
        WindowState::Invalid => Some(WindowInvalidReason::Closed),
        WindowState::Minimized => None,
        WindowState::Live if stalled && ticks >= WINDOW_STALL_LIMIT => {
            Some(WindowInvalidReason::AcquisitionFailed)
        }
        WindowState::Live => None,
    }
}

/// 停滞计数（心跳线程私有；`on_window_target_set` 改目标时清零，免得给新目标背旧账）。
/// 用全局原子而不是把计数器塞进心跳线程闭包，是为了让单测能直接复位它。
fn stall_ticks() -> &'static AtomicU32 {
    static TICKS: AtomicU32 = AtomicU32::new(0);
    &TICKS
}

/// 心跳线程每拍调一次：钉住着就查状态，判出失效则解除钉住并回事件（未钉住零 Win32 调用）。
///
/// `session_wanted` 必须是「舞台**此刻想要**会话」——`StageControl::session_desired()`
/// （`enabled ∧ session_wanted`，由按住触发键的边沿驱动），**不是** `StageStatus.ready`：
/// 后者只表示设备/帧池/舞台窗口已开，`zoom.enabled.set=true` 之后连 IDLE 都恒为 true，
/// 拿它当判据会把「用户选好目标但这一阵没按住放大」判成采集失败，约 3 秒后无故清掉选择。
/// `session_active` 才是 `StageStatus.session_active`（会话真的在出帧）。两者相背且持续
/// `WINDOW_STALL_LIMIT` 个周期，即「这个窗口采不出帧」（WGC 拒绝、或客户区一直为 0）。
pub(crate) fn poll_target(
    stage: &StageControl,
    session_wanted: bool,
    session_active: bool,
) -> Option<WindowInvalidated> {
    let pinned = stage.target();
    if pinned == 0 {
        stall_ticks().store(0, Ordering::Relaxed);
        return None;
    }
    // 先判状态再计数：最小化是暂停，暂停期间不累计停滞数，否则用户恢复窗口的第一拍就会
    // 带着整段暂停的计数越过阈值，把 ADR-0009 补充 4 承诺的「恢复后自动重起」变成误判失效。
    let state = windowlist::state(pinned as isize);
    if matches!(state, WindowState::Minimized) {
        stall_ticks().store(0, Ordering::Relaxed);
        return None;
    }
    let stalled = session_wanted && !session_active;
    let ticks = if stalled {
        stall_ticks().fetch_add(1, Ordering::Relaxed) + 1
    } else {
        stall_ticks().store(0, Ordering::Relaxed);
        0
    };
    let reason = target_verdict(state, stalled, ticks)?;
    // 条件解除而不是无条件清：反过来的话事件到达时 sidecar 还钉着同一个坏目标，会连发多次失效；
    // 无条件清又会在「用户刚改选」的竞态里抹掉新选择（见 `StageTarget::clear_if`）。CAS 失败
    // 说明目标已被用户换掉，本次事件作废。
    if !stage.clear_target_if(pinned) {
        return None;
    }
    stall_ticks().store(0, Ordering::Relaxed);
    Some(WindowInvalidated {
        hwnd: pinned as u64,
        reason,
        // 已解除，故权威钉住值为 0＝自动跟随前台。
        current: 0,
    })
}

/// 出站原因映射（`gs-win` 侧枚举是协议枚举的无 serde 镜像，定义权仍在 `gs-protocol`）。
fn map_unfit(u: WindowUnfit) -> WindowUnfitReason {
    match u {
        WindowUnfit::NotCapturable => WindowUnfitReason::NotCapturable,
        WindowUnfit::ZeroClient => WindowUnfitReason::ZeroClient,
    }
}

/// 通用回程：`health` 带 `reply_to`，与控制面的 ack 认领口径一致（各臂共用，避免抄六遍）。
fn reply_health(ctx: &mut MsgCtx<'_>, seq: u32) -> Result<ArmOutcome, ServeError> {
    let h = build_health(ctx.session, ctx.view_state, ctx.started, ctx.frames, Some(seq));
    send_outbound(ctx.tx, &SidecarOutbound::Health(h), FLAG_REPLY, seq)?;
    Ok(ArmOutcome::Continue)
}

#[cfg(test)]
#[path = "server_window_tests.rs"]
mod tests;
