//! 脚本投递槽（自 `fxjs.rs` 拆出，AGENTS.md 500 行上限）。
//!
//! 这里只有**跨线程的信箱**：控制面把正文与代次写进槽、特效线程读槽，以及一条状态帧的
//! 上行写法。QuickJS 本体、装载校验、超时停用都在 `fxjs.rs`，本文件不碰 `rquickjs`。
//!
//! 之所以单列：`fxjs.rs` 加完引擎就 504 行越线，而这几段是纯粹的槽位读写与编码，
//! 与沙箱语义无关，拆出去两边都回到预算内（行为逐字不变）。

use std::sync::atomic::Ordering;

use gs_protocol::script::ScriptStatus;

use crate::fxctl::{FxCtl, FxShared};

impl FxShared {
    /// 投递脚本（`script.set` 的消费点）。空/空白正文归一成 `None` = 回内置样式。
    /// 源码与代际必须**同一把锁内**一起写（同 `set_spot_shape` 的理由）：分两步就会有
    /// 「读到旧脚本 + 新代际」的组合，线程把这次下发当成已处理，改脚本永久不生效。
    pub fn set_script(&self, source: Option<String>, gen: u64) {
        let mut slot = self
            .script
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *slot = (source.filter(|s| !s.trim().is_empty()), gen);
        // 投递计数与槽同处自增：线程靠它判「要不要重取槽」（不用线上 `gen`，理由见
        // `fxctl.rs` 的 `script_seq` 注释）。放在锁内是刻意的——放锁外会出现
        // 「计数已变、槽还是旧正文」的窗口，那一拍读到旧正文就把新计数消费掉了。
        self.script_seq.fetch_add(1, Ordering::SeqCst);
        // 建层停在 `stalled_gen` 时，换脚本也算「控制面又下发了新参数」，否则线程不会
        // 为它醒过来重试（同 `set_spot_shape`）。
        self.request_gen.fetch_add(1, Ordering::SeqCst);
    }

    /// 读脚本源码 + 代际（特效线程在计数变化时取一次）。
    pub fn script(&self) -> (Option<String>, u64) {
        let slot = self
            .script
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.clone()
    }

    /// 推一条 `script.status`（0x8B）。口径同 `report_spot_shown`：只在**边沿**上调；
    /// 返回是否已写进上行队列——写失败不 panic、也不进 `last_error`（那是**图层**故障槽，
    /// 脚本好坏与图层无关），调用方保留边沿下一拍重试。未接管道（单测/`serve()` 前）静默跳过。
    ///
    /// **不得在此落脚本正文**：`reason` 可能含源码片段，AGENTS.md 的安全基线把它和屏幕内容
    /// 归同一类，主进程侧同样只送设置页（`gs-protocol/src/script.rs:7`）。
    pub fn report_script_status(&self, st: &ScriptStatus) -> bool {
        let (sink, seq_alloc) = {
            let guard = self
                .out
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(out) = guard.as_ref() else { return false };
            (out.sink.clone(), out.seq.clone())
        };
        let seq = seq_alloc.fetch_add(1, Ordering::Relaxed);
        // 载荷必须走 `SidecarOutbound` 联合（内部 tag `kind`）而不是裸 `ScriptStatus`：
        // 按联合解析的读者（`tests/pipe_ipc.rs` 的 `parse_outbound`）会因缺 `kind` 直接 panic，
        // 而 TS 侧 `scriptStatusFromPayload` 恰好容忍缺 tag——于是只有集成测试红，肉眼看不出问题。
        // 同一坑在批 5C C2.5 的 `fx.spot.shown` 上踩过一次（`driver.rs:137-145` 的注释）。
        let msg = gs_protocol::SidecarOutbound::ScriptStatus(st.clone());
        let framed = match gs_protocol::codec::encode_json_frame(
            gs_protocol::MsgKind::ScriptStatus,
            0,
            seq,
            &msg,
        ) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("[fx] script.status 编码失败：{e}");
                return false;
            }
        };
        if let Err(e) = crate::driver::write_bytes(&sink, &framed) {
            eprintln!("[fx] script.status 上行失败：{e}");
            return false;
        }
        true
    }
}

impl FxCtl {
    /// 收下脚本并保证有人去装载它：特效线程没跑时就地拉起（只发脚本、没开任何特效时，
    /// 装载校验与状态回传都发生在线程里，服务器线程不碰 QuickJS）。
    /// 线程没东西可画时按 `IDLE_TICK` 空转，成本是一条 50ms 的采样循环。
    pub fn receive_script(&self, source: Option<String>, gen: u64) {
        self.shared.set_script(source, gen);
        if !self.shared.running.load(Ordering::SeqCst) {
            self.spawn();
        }
    }

    /// 当前脚本槽（单测断言投递落地）。
    pub fn script_slot(&self) -> (Option<String>, u64) {
        self.shared.script()
    }
}
