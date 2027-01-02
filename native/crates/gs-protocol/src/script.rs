//! 批 5C C3：用户 JS 特效脚本的通道消息（PRD FR-06「环与波纹支持用户 JS 代码自定义」）。
//!
//! **为什么单独一条消息，不搭 `config.update`**：`config.update` 的载荷会被控制面整份写进
//! 运行日志，而脚本正文属用户内容——AGENTS.md 安全基线「日志不落屏幕内容与标注内容」同一
//! 类要求覆盖用户脚本。owner 第九轮问答卡（2027-01-02）定案：走 `script.set` 专用消息，
//! sidecar 只在装载/停用时回一条状态，正文全程不落日志、不进诊断帧。
//! 推论：回传的 `reason` 里可能出现源码片段（QuickJS 的 `SyntaxError` 会引用出错行），
//! 所以**主进程侧也不得把 `reason` 写进日志**，只送设置页显示（同批定案「提示只落设置页」）。

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// 脚本正文的 UTF-8 字节上限。超限整份拒绝（回 `ScriptState::Rejected`），不做截断装载——
/// 截断后的脚本语法多半已坏，回一条「装载失败」比默默改用户代码诚实。
pub const SCRIPT_SOURCE_MAX_BYTES: usize = 256 * 1024;

/// `reason` 的字符上限：够写下一条 JS 报错首行，又不至于把整份脚本顶进控制面。
/// 截断由 sidecar 侧做（见 `gs-sidecar/src/fxjs.rs`），控制面只负责显示。
pub const SCRIPT_REASON_MAX_CHARS: usize = 200;

/// script.set（上行 0x13）：装载 / 替换 / 停用用户特效脚本。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ScriptSet {
    /// `None` = 停用脚本、回内置样式（PRD:160「出错回退内置」的手动版本，设置页「恢复内置」按钮）。
    pub source: Option<String>,
    /// 控制面自增的版本号，原样随 [`ScriptStatus`] 回传：用于丢弃迟到的旧结果，
    /// 也让设置页能把「这次报错」对回「那次保存」。
    pub gen: u64,
}

/// 脚本当前的执行态（[`ScriptStatus::state`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum ScriptState {
    /// 装载并通过首次求值，特效线程按脚本取参数。
    Running,
    /// 装载失败（语法错 / 顶层求值抛异常 / 超过 [`SCRIPT_SOURCE_MAX_BYTES`]），已用内置样式。
    Rejected,
    /// 运行期连续超时被自动停用（owner 第九轮定案：单次求值超 8ms 中断，连 3 拍超时即停用）。
    Disabled,
}

/// script.status（下行 0x8B）：装载结果与停用原因回控制面，供设置页回显。
///
/// 只在**状态变化**时发（一次 `script.set` 至多一条结果；停用再多拍也不再刷——否则
/// 每 16ms 一条会把控制队列顶满，同 `fx.spot.shown` 的沿口径）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ScriptStatus {
    pub state: ScriptState,
    /// 对应哪一次 [`ScriptSet`]。
    pub gen: u64,
    /// 面向讲解者的短说明，sidecar 已按 [`SCRIPT_REASON_MAX_CHARS`] 截断。**不得落运行日志**。
    pub reason: Option<String>,
}

/// 按字符数截断报错文本（`char` 计数，中文报错不截半字）。
pub fn clamp_reason(msg: &str) -> String {
    if msg.chars().count() <= SCRIPT_REASON_MAX_CHARS {
        return msg.to_string();
    }
    let cut: String = msg.chars().take(SCRIPT_REASON_MAX_CHARS).collect();
    cut + "…"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reason_clamps_by_chars_not_bytes() {
        let s = "错".repeat(300);
        let c = clamp_reason(&s);
        assert_eq!(c.chars().count(), SCRIPT_REASON_MAX_CHARS + 1); // 200 + 省略号
        assert!(c.ends_with('…'));
        assert_eq!(clamp_reason("短"), "短");
    }

    #[test]
    fn script_set_roundtrips_and_allows_none() {
        let v = crate::SidecarInbound::ScriptSet(ScriptSet {
            source: Some("function frame(){return {}}".into()),
            gen: 4,
        });
        let j = serde_json::to_string(&v).unwrap();
        assert!(j.contains("\"script.set\""), "{j}");
        let back: crate::SidecarInbound = serde_json::from_str(&j).unwrap();
        assert_eq!(back, v);
        let none = crate::SidecarInbound::ScriptSet(ScriptSet { source: None, gen: 5 });
        let j2 = serde_json::to_string(&none).unwrap();
        assert_eq!(serde_json::from_str::<crate::SidecarInbound>(&j2).unwrap(), none);
    }

    #[test]
    fn script_status_wire_names() {
        let s = crate::SidecarOutbound::ScriptStatus(ScriptStatus {
            state: ScriptState::Disabled,
            gen: 9,
            reason: Some("连续 3 拍超时".into()),
        });
        assert_eq!(s.msg_kind(), crate::MsgKind::ScriptStatus);
        assert_eq!(crate::MsgKind::ScriptStatus.code(), 0x8B);
        let j = serde_json::to_string(&s).unwrap();
        assert!(j.contains("\"state\":\"disabled\""), "{j}");
        assert!(j.contains("\"script.status\""), "{j}");
    }
}
