use serde::{Deserialize, Serialize};
use ts_rs::TS;

// `messages::common` 是分片内部模块（6A 拆的，`pub use common::*` 对外），下游一律走 `messages::`。

/// 窗口目标层（§8.2 显式选定演示窗口，批 6）。
///
/// 本层只管「跟踪哪个窗口」，坐标一律**物理像素**（热路径口径，逻辑像素换算只做在
/// UI 与 `gs-win` 边界内），失效判据见
/// `docs/决策记录/ADR-0009-PlanB舞台源显式选择演示窗口.md` 决策 4 与补充 4：
/// 句柄销毁（`IsWindow` 为假）或连续采集失败 → 判失效，发 `window.invalidated` 并回退自动跟随前台；
/// **最小化不是失效**，是「暂停」——保留目标、不清选中态，恢复后自动重起会话。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WindowTarget {
    /// Win32 HWND 数值（u64 承载指针宽度；sidecar 只当标识，跨端不解引用）。
    pub hwnd: u64,
    /// 客户区左上角，物理像素（可含负值：副屏在主屏左侧）。
    pub origin: (i32, i32),
    /// 客户区尺寸，物理像素。
    pub size: (u32, u32),
}

/// window.list.req：请求列出可当选为舞台的顶层窗口（无载荷，回复见 `window.list`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WindowListRequest {}

/// window.list：可选窗口快照，按 Z 序自上而下，条数受 `gs-win::windowlist::WINDOW_LIST_MAX` 限。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WindowList {
    pub windows: Vec<WindowListEntry>,
    /// 当前自动模式正在跟随的前台窗口 HWND；0 = 取不到前台。UI 用它给条目打「自动」。
    pub foreground_hwnd: u64,
    /// 序号，语义与 `annotation.render.sync` 一致：UI 据此丢弃乱序到达的旧快照。
    pub seq: u64,
}

/// window.list 的单个条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WindowListEntry {
    pub hwnd: u64,
    /// 窗口标题，可为空串（无标题窗口仍列出，只作标识）。不落日志（AGENTS.md 安全基线）。
    pub title: String,
    /// 进程名（仅 `name.exe`，不含路径），ADR-0009 补充 2 要求列表给「标题 + 进程名」，
    /// 图标与分组本批不做。取不到（进程已退出/无权限）时给空串。可落日志。
    pub process: String,
    /// 客户区左上角，物理像素。
    pub origin: (i32, i32),
    /// 客户区尺寸，物理像素。
    pub size: (u32, u32),
    /// 是否即当前前台窗口（自动模式当下会跟它，UI 据此标「自动」）。
    pub foreground: bool,
    /// 不可当选的原因；`None` = 可正常选为舞台。ADR-0009 决策 3 要求「不可捕获但可枚举的
    /// 窗口保留并标灰给原因」，所以这类窗口**不被过滤掉**，由 UI 置灰并显示原因。
    pub unfit: Option<WindowUnfitReason>,
}

/// 窗口列出但不可当选的原因（ADR-0009 决策 3 的标灰口径）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum WindowUnfitReason {
    /// 带 `WS_EX_NOREDIRECTIONBITMAP`：没有重定向位图，`CreateForWindow` 拿不到内容。
    NotCapturable,
    /// 客户区为零尺寸（例如刚被压缩到 0×0 的窗口）。
    ZeroClient,
}

/// window.target.set：设定舞台目标。`hwnd = None` 清空目标，回到自动跟随前台窗口。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WindowTargetSet {
    pub hwnd: Option<u64>,
}

/// window.invalidated：sidecar 判出（或拒绝）显式目标后通知 UI 对齐选中态。
///
/// `current` 是 sidecar **发完这条事件之后**的权威钉住值（0 = 自动跟随前台）。带上它是为了
/// 让控制面不再靠推断对齐：拒绝一次误点时钉住值可能仍是另一个合法窗口，若 UI 一律显示成
/// 「已切回自动跟随」就是错的（一个事件两个真相）。消费方以 `current` 为准显示选中态，
/// 失效提示只在 `current != 原钉住值` 且 `reason` 指向用户刚点的那个 HWND 时成立。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WindowInvalidated {
    pub hwnd: u64,
    pub reason: WindowInvalidReason,
    pub current: u64,
}

/// 目标失效原因（诊断与提示文案用）。
///
/// 口径以 `ADR-0009` 补充 4 为准：**最小化是暂停，不是失效**——sidecar 在 6B 里
/// **不会**因目标最小化发 `window.invalidated`（`server_window.rs` 的 `target_verdict`
/// 对 `WindowState::Minimized` 一律不判失效，恢复后由 stage 既有重试链自动重起会话）。
/// `Minimized` 保留为协议位，供后续真要按失效处理的场景（如长时间暂停后清源）复用，
/// 消费方遇到未知取值应按「不可解释的失效」保守处理，不要 assert 只会有两种。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum WindowInvalidReason {
    /// 窗口已销毁（`IsWindow` 为假）。
    Closed,
    /// 最小化：客户区拿不到有效矩形。**6B 不发此值**（暂停语义，见上方口径）。
    Minimized,
    /// 采集建立或持续失败（WGC 对目标返回不可采集）。
    AcquisitionFailed,
}

// 注：曾有 `WindowTargetError { code, hwnd }` 预备作拒绝载体，但 `Degrade` 没有承载它的字段、
// 全仓亦无引用（`src/shared/src/protocol/generated/index.ts` 因此少导出两个类型）。
// 拒绝路径最终走 `window.invalidated`（附 `current` 权威钉住值），故删除该死类型——
// 留着一个没人用的公开类型，比少一个类型更贵。

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MsgKind, SidecarInbound, SidecarOutbound};

    /// 四条新消息的 tag ↔ 帧头字节 ↔ serde tag 一致性（照 `script.rs:96-104` 的先例）。
    /// `msg_kind()` 写错会让帧头与 JSON 的 `kind` 不一致，路由侧按帧头分派就静默走错分支。
    #[test]
    fn window_messages_bind_tag_to_code() {
        let req = SidecarInbound::WindowListReq(WindowListRequest {});
        assert_eq!(req.msg_kind(), MsgKind::WindowListReq);
        assert_eq!(MsgKind::WindowListReq.code(), 0x14);
        assert_eq!(MsgKind::WindowListReq.wire_name(), "window.list.req");

        let set = SidecarInbound::WindowTargetSet(WindowTargetSet { hwnd: Some(0x1234) });
        assert_eq!(set.msg_kind(), MsgKind::WindowTargetSet);
        assert_eq!(MsgKind::WindowTargetSet.code(), 0x15);

        let list = SidecarOutbound::WindowList(WindowList {
            windows: vec![WindowListEntry {
                hwnd: 0x1234,
                title: "讲解稿".into(),
                process: "notepad.exe".into(),
                origin: (-1920, 0),
                size: (2560, 1440),
                foreground: true,
                unfit: None,
            }],
            foreground_hwnd: 0x1234,
            seq: 7,
        });
        assert_eq!(list.msg_kind(), MsgKind::WindowList);
        assert_eq!(MsgKind::WindowList.code(), 0x8C);

        let bad = SidecarOutbound::WindowInvalidated(WindowInvalidated {
            hwnd: 0x1234,
            reason: WindowInvalidReason::AcquisitionFailed,
            current: 0,
        });
        assert_eq!(bad.msg_kind(), MsgKind::WindowInvalidated);
        assert_eq!(MsgKind::WindowInvalidated.code(), 0x8D);
    }

    /// JSON 形状必须带点号 tag 且字段 camelCase——TS 联合与主进程的分派都按它写。
    #[test]
    fn window_target_set_json_shape() {
        let json = serde_json::to_string(&SidecarInbound::WindowTargetSet(WindowTargetSet {
            hwnd: None,
        }))
        .unwrap();
        assert_eq!(json, r#"{"kind":"window.target.set","hwnd":null}"#);
    }
}
