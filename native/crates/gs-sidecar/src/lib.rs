//! gs-sidecar 库门面：驱动 + 服务端（main.rs 与集成测试共用）。

pub mod driver;
pub mod fxctl;
pub mod fxjs;
pub mod fxjsslots;
pub mod fxloop;
pub mod fxspot;
pub mod fxstyle;
pub mod input;
pub mod keydecision;
pub mod keyhook;
pub mod lensctl;
pub mod lensgeom;
pub mod server;
pub mod server_conn;
pub mod server_config;
pub mod server_degrade;
pub mod server_fx;
pub mod server_lens;
pub mod server_window;
pub mod server_zoom;
pub mod snapshot;
pub mod stage;
mod stage_target;

pub use server::{ServeError, Server, ServerConfig};
