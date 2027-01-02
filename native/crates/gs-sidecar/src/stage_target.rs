//! 批 6B（ADR-0009）：舞台捕获目标的「钉住」态——「显式选定演示窗口」的 sidecar 侧最小改造。
//!
//! 语义（`docs/决策记录/ADR-0009-PlanB舞台源显式选择演示窗口.md` 决策 1 + 补充 3）：
//! - `pinned == 0`（默认）＝沿用「自动跟随前台窗口」，与本批改动前行为逐字一致；
//! - `pinned != 0`＝该 `HWND` 是舞台捕获源，**不随前台切换漂移**，直到用户改选
//!   （再 `set_target` 一个新句柄）或 `set_target(0)` 回自动。
//!
//! 为什么是**进程级单份**（而不是 `StageRuntime` 的一个字段）：
//! 1. `ServerConfig::capture_probe` 是 `fn() -> CaptureProbe`（无参函数指针），
//!    `stage::probe_capture` 这条路径拿不到 per-connection 的 `StageRuntime`；
//!    配套的 `probe_capture_cached` 本来就是进程级 `OnceLock`。
//! 2. 同口径先例：触发键 `input::HOLD_BUTTON`、`stage::DPI_AWARE` 都是进程级原子——
//!    控制平面写、热路径读；一个 sidecar 进程同一时刻只有一个「当前演示窗口」。
//! 3. 重连会新建 `StageControl`（`server_conn.rs`），而已选定的演示窗口不该随连接
//!    生命周期丢失。跨**进程**重启不持久化（ADR-0009 补充 5），不在本批。
//!
//! 并发口径：沿用 `StageRuntime` 既有做法——`AtomicI64` 存裸 HWND（同 `session_src`），
//! 不用 `RefCell`/`Mutex`（没有复合不变量要保护）。`Ordering::SeqCst` 对齐跨线程控制
//! 信号 `release_req`：写侧是用户点选（一次），读侧是舞台线程 2ms 轮询，代价可忽略。

use std::sync::atomic::{AtomicI64, Ordering};

/// 钉住的捕获目标句柄（`0`＝未钉住，自动跟随前台窗口）。
#[derive(Debug, Default)]
pub(crate) struct StageTarget {
    pinned: AtomicI64,
}

impl StageTarget {
    pub(crate) const fn new() -> Self {
        Self {
            pinned: AtomicI64::new(0),
        }
    }

    /// 钉住目标窗口；`hwnd = 0` 解除钉住回自动。句柄的存活/可捕获性由下发方
    /// （`window.target.set` 臂，批 6B 后续）校验，本类型只存不判。
    pub(crate) fn set_target(&self, hwnd: i64) {
        self.pinned.store(hwnd, Ordering::SeqCst);
    }

    /// 仅当当前钉住值仍是 `hwnd` 时解除，返回是否真的解除了。失效回退必须走这条而不是
    /// 无条件 `set_target(0)`：判定与写入之间有用户点选的窗口（心跳线程「先读 pinned
    /// 再清 0」是 check-then-act），无条件清会把用户刚选的新目标抹掉，还会回一条指向
    /// **旧**句柄的失效事件，控制面随后就把合法选择显示成失效。
    pub(crate) fn clear_if(&self, hwnd: i64) -> bool {
        self.pinned
            .compare_exchange(hwnd, 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    /// 当前钉住值（`0`＝未钉住＝自动）。
    pub(crate) fn target(&self) -> i64 {
        self.pinned.load(Ordering::SeqCst)
    }

    #[cfg(test)] // 只有表驱动测在调；生产侧一律走 effective()/target()，别让它长成一个没人用的公开口
    pub(crate) fn is_pinned(&self) -> bool {
        self.target() != 0
    }

    /// 本次应使用的捕获目标：钉住时用钉住句柄，否则用调用方刚取到的前台句柄。
    pub(crate) fn effective(&self, foreground: i64) -> i64 {
        effective_hwnd(self.target(), foreground)
    }
}

/// 「有效目标」的纯函数形态：给定钉住值与当前前台句柄，返回应使用的 `HWND`
/// （`0`＝无目标）。抽成 `const fn` 是为了表驱动单测能覆盖「前台为 0 但已钉住」
/// 「钉住为 0 且前台有效」两条边界，无需真机。
pub(crate) const fn effective_hwnd(pinned: i64, foreground: i64) -> i64 {
    if pinned != 0 {
        pinned
    } else {
        foreground
    }
}

/// 进程级唯一实例（理由见模块头第 1~3 条）。
static PROC_TARGET: StageTarget = StageTarget::new();

/// 进程级捕获目标：舞台线程与能力探测读，`StageControl::set_target` 写。
pub(crate) fn proc_target() -> &'static StageTarget {
    &PROC_TARGET
}

// ---------------------------------------------------------------------------
// 控制面入口：`StageControl` 上的三个方法（`window.target.set` 臂将来按
// `ctx.stage.set_target(h)` 调；`h = 0` 即协议里的 `hwnd: None`＝回自动）。
// 放在本文件而不是 stage.rs：钉住态的全部逻辑集中一处，stage.rs 只留读取点
// （AGENTS.md 500 行上限——stage.rs 已越线，本批不再把它写大）。
// ---------------------------------------------------------------------------

impl crate::stage::StageControl {
    /// 钉住舞台捕获目标；`hwnd = 0`＝解除钉住，回到本批改动前的「自动跟随前台窗口」。
    /// 进程级单份：跨连接、跨 `StageControl` 实例生效（理由见模块头 1~3 条）。
    pub(crate) fn set_target(&self, hwnd: i64) {
        PROC_TARGET.set_target(hwnd);
    }

    /// 条件解除钉住（`window.invalidated` 的回退路径专用，理由见 [`StageTarget::clear_if`]）。
    pub(crate) fn clear_target_if(&self, hwnd: i64) -> bool {
        PROC_TARGET.clear_if(hwnd)
    }

    /// 当前钉住值（`0`＝未钉住＝自动跟随前台）。
    pub(crate) fn target(&self) -> i64 {
        PROC_TARGET.target()
    }

    /// 是否已钉住（`target() != 0`）。
    #[cfg(test)] // 同上：生产侧读的是 effective()/target()，这里只服务表驱动测
    pub(crate) fn is_pinned(&self) -> bool {
        PROC_TARGET.is_pinned()
    }
}

#[cfg(test)]
#[path = "stage_target_tests.rs"]
mod tests;
