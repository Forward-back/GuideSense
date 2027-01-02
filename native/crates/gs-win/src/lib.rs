//! gs-win —— Windows 侧纯逻辑与窄封装（P1 起含捕获/舞台/透镜/跟踪内核）。
//!
//! 依据 docs/02-架构设计.md §5.2/§8.2/§8.3、docs/归档/M1开工引导.md §6 与
//! docs/决策记录/ADR-0007-M1边界对齐.md 决策 4（spike 迁移映射）：
//! - [spring] / [state] / [view]：S-6 spike（zoommath.rs）迁移的纯数学与状态机，可单测、无 Win32 依赖；
//! - [dpi]：物理↔逻辑像素换算（§5.3 物理像素权威）与 DPI 感知设置；
//! - [pipe]：S-7 spike（ipc.rs）迁移的命名管道传输（GSIP 握手 + 字节双工 + 当前用户 ACL）；
//! - [capture] / [stage]：M1.5 迁移（util/capture/wincap.rs）的 WGC 捕获管线与 D3D11 舞台呈现；
//! - [lens] / [track]：P1 迁移（lens.rs / track.rs）的 WC_MAGNIFIER 透镜与模板匹配跟踪内核；
//! - [shape]：批 5A 放大镜宿主窗的圆角裁剪（裸句柄入口，供 gs-sidecar 调用）；
//! - [shapegeom]：批 5C 形状通道的纯几何（`ShapeSpec` → 归一化多边形顶点），区域与遮罩两条路共用；
//! - [fxpaint] / [fxlayer]：批 5B 光标特效的纯像素计算与 per-pixel alpha 特效层窗口；
//! - [magnifier] / [overlay]：M1 保留的最小 FFI 探测与窗口层占位（§6 决策注释）。
//!
//! 约定：edition 2021；`unsafe` 仅限 Win32 调用点且逐个注释不变量；host 为
//! x86_64-pc-windows-gnu（无 MSVC Build Tools，勿传 --target）。

// 裸 unsafe 在 unsafe fn 内也要求显式块（§：每个 unsafe 注释不变量的执行手段）。
#![warn(unsafe_op_in_unsafe_fn)]
#![allow(clippy::unnecessary_cast)]

pub mod capture;
pub mod dpi;
pub mod fxlayer;
pub mod fxpaint;
pub mod layerclass;
pub mod layerwin;
pub mod lens;
pub mod magnifier;
pub mod overlay;
pub mod pipe;
pub mod spring;
pub mod shape;
pub mod shapegeom;
pub mod spotlayer;
pub mod spotmask;
pub mod stage;
pub mod state;
pub mod track;
pub mod view;
pub mod windowlist;

pub use dpi::{
    get_window_dpi, logical_to_physical, physical_to_logical, scale_from_dpi,
    set_process_dpi_aware_pm_v2, BASE_DPI,
};
pub use magnifier::{initialize_supported, probe, set_zoom_factor, MagnifierOutcome};
/// 窗口句柄透传出本 crate：`LayerWin::place_below` / `SpotLayer::place_below`（批 5C C2 带内
/// 层序）以它为入参，不 re-export 的话调用方（gs-sidecar）就得自己再依赖 `windows` crate。
pub use windows::Win32::Foundation::HWND;
pub use overlay::{OverlayError, OverlayWindow};
pub use pipe::{
    connect_pipe, stdin_is_pipe, PipeConn, PipeError, PipeServer, Pump, PumpWriter, RingReader,
    ServerConn,
};
pub use spring::{
    settle_ms, Spring, Vec2, SETTLE_EPS, SETTLE_VEL_EPS, TICK_DT, ZOOM_HZ, ZOOM_ZETA,
};
pub use state::{
    can_transition, MachineEvent, TransitionError, ZoomMachine, ZOOM_IDLE_TARGET, ZOOM_MIN,
    ZOOM_WHEEL_MAX, ZOOM_WHEEL_MIN, ZOOM_WHEEL_STEP,
};
pub use view::{
    clamp_f, cursor_source_rect, monitor_to_viewport, viewport_to_monitor, MonitorGeom, SourceRect,
};
