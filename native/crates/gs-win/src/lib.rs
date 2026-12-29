//! gs-win —— M1 的 Windows 侧纯逻辑与窄封装（无捕获、无跟踪）。
//!
//! 依据 docs/ARCHITECTURE.md §5.2/§8.2/§8.3 与 docs/M1-bootstrap.md §6：
//! - [spring] / [state] / [view]：S-6 spike（zoommath.rs）迁移的纯数学与状态机，可单测、无 Win32 依赖；
//! - [dpi]：物理↔逻辑像素换算（§5.3 物理像素权威）与 DPI 感知设置；
//! - [pipe]：S-7 spike（ipc.rs）迁移的命名管道传输（GSIP 握手 + 字节双工 + 当前用户 ACL）；
//! - [magnifier] / [overlay]：M1 只保留最小 FFI 探测，能力不可用时返回类型化 Unsupported（§6 决策注释）。
//!
//! 约定：edition 2021；`unsafe` 仅限 Win32 调用点且逐个注释不变量；host 为
//! x86_64-pc-windows-gnu（无 MSVC Build Tools，勿传 --target）。

// 裸 unsafe 在 unsafe fn 内也要求显式块（§：每个 unsafe 注释不变量的执行手段）。
#![warn(unsafe_op_in_unsafe_fn)]
#![allow(clippy::unnecessary_cast)]

pub mod dpi;
pub mod magnifier;
pub mod overlay;
pub mod pipe;
pub mod spring;
pub mod state;
pub mod view;

pub use dpi::{
    BASE_DPI, get_window_dpi, logical_to_physical, physical_to_logical, scale_from_dpi,
    set_process_dpi_aware_pm_v2,
};
pub use magnifier::{MagnifierOutcome, initialize_supported, probe, set_zoom_factor};
pub use overlay::{OverlayError, OverlayWindow};
pub use pipe::{
    connect_pipe, PipeConn, PipeError, PipeServer, Pump, PumpWriter, RingReader, ServerConn,
    stdin_is_pipe,
};
pub use spring::{SETTLE_EPS, SETTLE_VEL_EPS, Spring, TICK_DT, Vec2, ZOOM_HZ, ZOOM_ZETA, settle_ms};
pub use state::{
    MachineEvent, TransitionError, ZoomMachine, ZOOM_IDLE_TARGET, ZOOM_MIN, ZOOM_WHEEL_MAX,
    ZOOM_WHEEL_MIN, ZOOM_WHEEL_STEP, can_transition,
};
pub use view::{
    MonitorGeom, SourceRect, clamp_f, cursor_source_rect, monitor_to_viewport, viewport_to_monitor,
};
