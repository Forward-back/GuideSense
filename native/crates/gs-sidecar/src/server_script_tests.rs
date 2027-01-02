//! `server.rs` 的**用户特效脚本**臂（`script.set` 0x13）单测（批 5C C3）。
//!
//! 与 `server_lens_tests.rs` 同构：本模块是 `server` 的子模块（见 `server.rs` 尾部
//! `#[path]` 挂载），故 `Session` / `FxScriptSlot` 等服务端私有项照常可见，共享构造器取自
//! `crate::server::tests`。沙箱内部的求值/超时/停用语义在 `fxjs_tests.rs` 覆盖，这里只断言
//! 消息循环把正文与代次**原样交到特效槽**，以及两条「不该进槽」的边界。
//!
//! 断言刻意**不**比对脚本内容之外的任何用户数据：诊断帧只带字节数与原因（`script.rs:1-8`）。

use super::*;
use std::io::Cursor;

use crate::server::tests::{
    cfg_with, drain_outbound, fx_ctl, hello_msg, idle_launcher, inbound_stream, lens_ctl, probe_ok,
};
use gs_protocol::script::{ScriptSet, ScriptState, SCRIPT_SOURCE_MAX_BYTES};

/// 组一条 `script.set`（`None` = 停用并回内置样式）。
fn inbound_script(src: Option<&str>, gen: u64) -> SidecarInbound {
    SidecarInbound::ScriptSet(ScriptSet {
        source: src.map(|s| s.to_string()),
        gen,
    })
}

/// 正常路径：正文 + 代次落进特效槽，并回一条 `Health` 表示「已收下」。
/// 这条 `Health` **不代表脚本可用**——可用与否走异步的 `script.status` 边沿。
#[test]
fn script_set_lands_in_fx_slot_and_answers_health() {
    let srv = Server::stdio(cfg_with(probe_ok));
    let stage = Arc::new(StageControl::with_launcher(idle_launcher));
    let lens = lens_ctl();
    let fx = fx_ctl();
    let buf: Arc<Mutex<Cursor<Vec<u8>>>> = Arc::new(Mutex::new(Cursor::new(Vec::new())));
    let tx: Sink = buf.clone();
    let session = Arc::new(Mutex::new(Session::default()));
    let src = "function frame(t){ return { alpha: 0.5 + 0.5*Math.sin(t) }; }";
    let mut rx = inbound_stream(&[hello_msg(), inbound_script(Some(src), 41)]);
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
    assert_eq!(
        fx.script_slot(),
        (Some(src.to_string()), 41),
        "正文与代次要原样进槽，夹取在沙箱侧再做一次"
    );
    let outs = drain_outbound(&buf);
    assert!(
        outs.iter()
            .any(|m| matches!(m, SidecarOutbound::Health(h) if h.reply_to == Some(2))),
        "script.set 应回 health 快照，得到 {outs:?}"
    );
    assert!(
        !outs.iter().any(|m| matches!(m, SidecarOutbound::Degrade(_))),
        "合法正文不该降级，得到 {outs:?}"
    );
    assert_eq!(stage.generation(), 0, "脚本装载不是舞台生命周期边界");
}

/// 超过 256KiB 的正文在进槽前挡掉：回一条点名「超过上限」的 `Degrade` + 一条
/// `script.status{Rejected}`，并且**把正在跑的那份旧脚本停掉**。
///
/// 为什么停旧的不是留着：这条分支同时向主进程宣布「这次保存被拒」，若特效线程继续每拍求值
/// 上一份并照常报 `Running`，画面与刚回的裁决就是直接矛盾；任何后续边沿（超时、重连）都会
/// 把面板从「已拒绝」翻回「生效中」。设置页在 `overLimit` 时本来就不提交，这条只是防御旧客户端
/// 与计数竞态，走的是与「恢复内置」完全相同的路径（OCR 批 5C C3 收口轮高危）。
#[test]
fn oversized_script_degrades_and_stops_the_previous_one() {
    let srv = Server::stdio(cfg_with(probe_ok));
    let stage = Arc::new(StageControl::with_launcher(idle_launcher));
    let lens = lens_ctl();
    let fx = fx_ctl();
    let keep = "function frame(){ return { alpha: 1 }; }";
    fx.receive_script(Some(keep.to_string()), 7);
    let buf: Arc<Mutex<Cursor<Vec<u8>>>> = Arc::new(Mutex::new(Cursor::new(Vec::new())));
    let tx: Sink = buf.clone();
    let session = Arc::new(Mutex::new(Session::default()));
    let big = "x".repeat(SCRIPT_SOURCE_MAX_BYTES + 1);
    let mut rx = inbound_stream(&[hello_msg(), inbound_script(Some(&big), 8)]);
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
    // 超限那份**正文**绝不进槽（槽里是 `None`，不是被截断的大串），代次推进到这次保存的 8。
    assert_eq!(
        fx.script_slot(),
        (None, 8),
        "超限要停掉旧脚本且不落新正文，代次跟这次保存走"
    );
    let outs = drain_outbound(&buf);
    assert!(
        outs.iter().any(|m| matches!(m, SidecarOutbound::Degrade(d)
            if d.detail.contains("超过上限"))),
        "超限要回点名上限的 degrade，得到 {outs:?}"
    );
    assert!(
        outs.iter().any(|m| matches!(m, SidecarOutbound::ScriptStatus(s)
            if s.state == ScriptState::Rejected && s.gen == 8)),
        "超限要补一条对回本次保存代次的 Rejected，设置页只看状态帧，得到 {outs:?}"
    );
    assert!(
        !outs.iter().any(|m| matches!(m, SidecarOutbound::Health(_))),
        "这条分支没有投递成功，不该再回「已收下」的 health，得到 {outs:?}"
    );
}

/// `source: None` = 停用脚本、回内置样式：槽清空但代次照样推进（设置页要按代次判状态帧是不是
/// 自己要的那一条，见 `script.rs` 的 `ScriptStatus` 注释）。
#[test]
fn clearing_script_empties_the_slot_and_keeps_generation() {
    let srv = Server::stdio(cfg_with(probe_ok));
    let stage = Arc::new(StageControl::with_launcher(idle_launcher));
    let lens = lens_ctl();
    let fx = fx_ctl();
    fx.receive_script(Some("function frame(){ return { alpha: 1 }; }".to_string()), 9);
    let buf: Arc<Mutex<Cursor<Vec<u8>>>> = Arc::new(Mutex::new(Cursor::new(Vec::new())));
    let tx: Sink = buf.clone();
    let session = Arc::new(Mutex::new(Session::default()));
    let mut rx = inbound_stream(&[hello_msg(), inbound_script(None, 10)]);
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
    assert_eq!(fx.script_slot(), (None, 10), "None 要清空正文并推进代次");
    drain_outbound(&buf);
}
