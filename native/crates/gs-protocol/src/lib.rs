//! gs-protocol —— GSIP/v1 线协议的唯一真相源。
//!
//! 依据 docs/02-架构设计.md 第 9 节（帧格式 §9.2、消息表 §9.3、握手与故障 §9.4）
//! 与 docs/归档/M1开工引导.md §6：本 crate 只含纯字节/JSON 处理，**不得出现任何 Windows 依赖**
//! （管道传输在 gs-win，sidecar 只做编排）。TS 侧类型由 `gen-ts` 二进制导出到
//! `src/shared/src/protocol/generated/`，与 Rust 同源，禁止在 TS 里抄第二份偏移表。
//!
//! 分层说明（M1 决策，见 codec 文档注释）：
//! - 传输层握手（[handshake]）：沿用 S-7 spike 已验证的 18B/11B `GSIP` 报文（token 校验、pid 回填）；
//! - 消息层（[codec] + [messages]）：§9.2 的 14B 帧头 + JSON/二进制载荷，
//!   `hello`/`hello_ack` 等控制消息在这里走 JSON（spike 的 opcode 表被帧头 type 字节取代）。

pub mod codec;
pub mod consts;
pub mod frame_record;
pub mod handshake;
pub mod kind;
pub mod messages;
pub mod script;
pub mod window;

pub use codec::{
    encode_binary_frame, encode_json_frame, read_frame, write_frame, write_header, Frame,
    FrameError,
};
pub use consts::*;
pub use frame_record::{ViewFrameRecord, VIEW_FRAME_SIZE};
pub use handshake::{HandshakeAck, HandshakeReq, HandshakeStatus, TransportError};
pub use kind::MsgKind;
pub use messages::*;
pub use script::*;
pub use window::*;
