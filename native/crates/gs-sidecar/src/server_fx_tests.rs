//! `server.rs` 的**光标特效**相关单测（批 5B 落码）。
//!
//! 自 `server_tests.rs` 拆出：那个文件加完批 5B 用例到 551 行，超出 AGENTS.md 的 500 行上限。
//! 本模块同样是 `server` 的子模块（见 `server.rs` 尾部 `#[path]` 挂载），所以 `Server` /
//! `Session` / `Sink` / `fx_effective` / `fx_degrade_detail` 等服务端私有项照常可见；共享
//! 构造器取自 `crate::server::tests`。

use super::*;
use std::io::Cursor;

use crate::fxctl::FxReq;
use crate::server::tests::{
    cfg_with, drain_outbound, fx_ctl, hello_msg, idle_launcher, inbound_stream, lens_ctl, probe_ok,
};
use gs_protocol::messages::{FxSet, FxStyleParams, MasterSet};

/// 批 5B：`fx.set` / `fx.style.params` 已被真消费——总开关关着时只记参数、不起线程，
/// 打开总开关才跟着起来；脏样式与未实装的聚光**当场**回 `Degrade{Overlay}`（不再一律
/// degrade，也不把特效问题记到捕获台账上——批 1 三轮审查「能力位失真」同源问题）。
#[test]
fn fx_messages_are_consumed_and_gated_by_master() {
    let srv = Server::stdio(cfg_with(probe_ok));
    let stage = Arc::new(StageControl::with_launcher(idle_launcher));
    let lens = lens_ctl();
    let fx = fx_ctl();
    let buf: Arc<Mutex<Cursor<Vec<u8>>>> = Arc::new(Mutex::new(Cursor::new(Vec::new())));
    let tx: Sink = buf.clone();
    let session = Arc::new(Mutex::new(Session::default()));
    let mut rx = inbound_stream(&[
        hello_msg(),
        // 1) 总开关还关着：开关要记下，但不得起特效线程（PRD:97 关即全部停用）
        SidecarInbound::FxSet(FxSet {
            highlight_ring: true,
            spotlight: false,
            ripple: true,
        }),
        // 2) 脏半径：夹到端点并点名，其余键照常生效
        SidecarInbound::FxStyleParams(FxStyleParams {
            params: serde_json::json!({ "innerRadiusLogicalPx": -5.0, "thicknessLogicalPx": 6.0 }),
            error: None,
        }),
        // 3) 打开总开关：基线里的两个开关随之生效
        SidecarInbound::MasterSet(MasterSet { enabled: true }),
        // 4) 批 5C C2：聚光已真绘制，这条不再有「未实装」降级，只改开关位
        SidecarInbound::FxSet(FxSet {
            highlight_ring: true,
            spotlight: true,
            ripple: false,
        }),
        // 5) 脚本失败：回落内置默认样式（协议注释 messages.rs:236 定的语义）
        SidecarInbound::FxStyleParams(FxStyleParams {
            params: serde_json::json!({ "innerRadiusLogicalPx": 8.0 }),
            error: Some("模拟：沙箱脚本抛异常".into()),
        }),
        SidecarInbound::MasterSet(MasterSet { enabled: false }),
    ]);
    srv.message_loop(
        &mut rx,
        &tx,
        &session,
        &stage,
        &lens,
        &fx,
        &mut crate::keyhook::KeyCtl::detached(),
    )
    .unwrap();
    let outs = drain_outbound(&buf);
    let degr: Vec<_> = outs
        .iter()
        .filter_map(|m| match m {
            SidecarOutbound::Degrade(d) => Some(d.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        degr.len(),
        2,
        "只剩「脏半径」与「脚本失败」两条降级说明（聚光已实装），得到 {outs:?}"
    );
    for d in &degr {
        assert_eq!(
            d.feature,
            gs_protocol::messages::CapabilityId::Overlay,
            "特效问题必须记在 Overlay 能力上：{}",
            d.detail
        );
    }
    assert!(
        degr.iter()
            .any(|d| d.detail.contains("innerRadiusLogicalPx")),
        "越界键要点名：{degr:?}"
    );
    assert!(
        !degr.iter().any(|d| d.detail.contains("聚光")),
        "批 5C C2 起聚光已实装，不该再为它降级：{degr:?}"
    );
    assert!(
        degr.iter().any(|d| d.detail.contains("脚本失败")),
        "脚本失败要点名：{degr:?}"
    );
    // 每条消息都得有回音（Health 或带 replyTo 的 Degrade），静默等于控制平面挂死等超时
    let healths = outs
        .iter()
        .filter(|m| matches!(m, SidecarOutbound::Health(_)))
        .count();
    assert!(
        healths >= 4,
        "fx.set×2 + master.set×2 都要回 Health，得到 {outs:?}"
    );
    let req = fx.request();
    assert!(!req.enabled, "关总开关后请求位要落地（线程下一拍自己隐身）");
    assert!(
        req.ring && req.spotlight,
        "最后一次 fx.set 的开关态要留住：{req:?}"
    );
    assert!(
        !req.ripple,
        "第三次 fx.set 关了 ripple，状态要跟着：{req:?}"
    );
    assert_eq!(
        req.spot,
        gs_win::spotmask::SpotStyle::default(),
        "没下发 spotlight 子对象时样式保持内置默认"
    );
    let def = crate::fxctl::FxReq::default();
    assert_eq!(
        req.style.inner_radius_logical, def.style.inner_radius_logical,
        "脚本失败要回落内置默认半径（第 5 条的 8.0 不得生效）"
    );
    assert!(!fx.is_visible(), "假特效线程不绘制，visible 不该自己翻起来");
    fx.shutdown();
    lens.shutdown();
}

#[test]
/// 合成函数（批 5B）：总开关只压 `enabled`，用户开关与样式一律不动
fn fx_effective_only_gates_enabled() {
    let base = FxReq {
        enabled: true,
        ring: true,
        hide_system_cursor: true,
        ..FxReq::default()
    };
    let on = fx_effective(&base, true);
    assert!(
        on.enabled && on.ring && on.hide_system_cursor,
        "开总开关要整份照搬"
    );
    let off = fx_effective(&base, false);
    assert!(!off.enabled, "总开关 off 必须压住特效");
    assert!(
        off.ring && off.ripple == base.ripple && off.hide_system_cursor,
        "关总开关只清 enabled，用户开关不能跟着丢"
    );
    assert!(!off.visible(), "总开关关 ⇒ 不该画");
    // base 本身不能被改（下发的是副本，否则下次合成读到的是被压住的态）
    assert!(base.enabled, "fx_effective 不得改动作废基线");
}

#[test]
/// 边沿判定的三种「不该报」：没要求显示、已经显示、以及要求了但没有失败原因
fn fx_degrade_detail_never_fires_without_a_cause() {
    assert_eq!(
        fx_degrade_detail(false, false, Some("建窗失败")),
        None,
        "没要求显示就不算故障"
    );
    assert_eq!(
        fx_degrade_detail(true, true, Some("历史错误")),
        None,
        "已经画出来了就别再报"
    );
    assert_eq!(
        fx_degrade_detail(true, false, None),
        None,
        "刚下发还没轮到下一拍，不是故障"
    );
    assert_eq!(
        fx_degrade_detail(true, false, Some("CreateDIBSection 失败(87)")).as_deref(),
        Some("CreateDIBSection 失败(87)"),
        "要求显示 + 没画出来 + 有原因 ⇒ 三条齐全才推"
    );
}
