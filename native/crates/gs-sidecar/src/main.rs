//! gs-sidecar 入口。
//!
//! 传输选择（§9.1）：
//! 1. 环境变量 `GS_IPC_PIPE`（+`GS_IPC_TOKEN`，与 S-7 spike 同名约定）存在 → 命名管道服务；
//! 2. 否则 stdin 是管道 → stdio 兜底（Electron spawn 经典链路；无驱动线程，
//!    消息循环语义与管道一致）；
//! 3. 都没有 → 打印用法退出 2。
//!
//! 崩溃语义：消息循环 panic 被 Server::run 捕获并断开该连接；本进程不调用
//! ClipCursor/SetCapture，因此不存在 S-5 类的全局输入残留（§11）。

use std::process::ExitCode;

use gs_sidecar::{Server, ServerConfig};
use gs_win::dpi::set_process_dpi_aware_pm_v2;
use gs_win::pipe::stdin_is_pipe;

fn main() -> ExitCode {
    // DPI 感知失败（旧系统/会话限制）不致命：按 96 基线继续并记录。
    // WP3b：DPI 感知是 capture 正确性的前提（WP3a 实测非感知时 CreateForWindow 拿到
    // 缩放后错尺寸），结果记入 stage 探测，作为能力位/开启失败原因的一部分。
    if let Err(e) = set_process_dpi_aware_pm_v2() {
        gs_sidecar::stage::note_dpi_aware(false);
        eprintln!("[sidecar] DPI awareness 设置失败（按 96 基线继续）: {e:?}");
    } else {
        gs_sidecar::stage::note_dpi_aware(true);
    }

    let mut cfg = ServerConfig::default();
    if std::env::var_os("GS_SIDECAR_HEALTH_MS").is_some() {
        if let Ok(v) = std::env::var("GS_SIDECAR_HEALTH_MS") {
            if let Ok(ms) = v.parse::<u64>() {
                cfg.health_interval = std::time::Duration::from_millis(ms.max(50));
            }
        }
    }
    if std::env::var_os("GS_SIDECAR_DRIVER").is_some() {
        cfg.driver_enabled = std::env::var("GS_SIDECAR_DRIVER")
            .map(|v| v == "1")
            .unwrap_or(true);
    }
    // 假演示周期开关（存在即开）：默认关，防真机"舞台频闪"观感；测试/冒烟显式设 1。
    cfg.driver_demo = std::env::var_os("GS_DEMO").is_some();
    // M2 真实鼠标钩子开关（存在即开）：默认关——装全局 WH_MOUSE_LL 会扰动真实输入，
    // 且需交互桌面会话。与 GS_DEMO 互斥（演示开启时 server.rs 再校验绝不装钩子）。
    cfg.input_hook = std::env::var_os("GS_INPUT_HOOK").is_some();

    if std::env::var_os(gs_protocol::consts::ENV_PIPE).is_some() {
        let pipe = match gs_win::pipe::PipeServer::from_env() {
            Ok(p) => p,
            Err(e) => {
                eprintln!("[sidecar] pipe init failed: {e}");
                return ExitCode::from(3);
            }
        };
        match Server::new(pipe, cfg).run_pipe() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("[sidecar] server error: {e}");
                ExitCode::from(4)
            }
        }
    } else if stdin_is_pipe() {
        // stdio 兜底：关闭驱动线程（无法与真实捕获竞争写出），其余同管道路径。
        cfg.driver_enabled = false;
        Server::stdio(cfg).serve_stdio();
        ExitCode::SUCCESS
    } else {
        eprintln!(
            "usage: set {}=\\\\.\\pipe\\<name> {}=<token-u64>  (or run with stdin as pipe)",
            gs_protocol::consts::ENV_PIPE,
            gs_protocol::consts::ENV_TOKEN
        );
        ExitCode::from(2)
    }
}
