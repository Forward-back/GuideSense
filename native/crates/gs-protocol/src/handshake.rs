//! 传输层握手（S-7 spike 原样迁移并泛化，spikes/stage0/src/ipc.rs）。
//!
//! 线上格式（全部小端）：
//! - 请求 18B：`"GSIP"(4) | version u16(2) | token u64(8) | clientPid u32(4)`
//! - 应答 11B：`"GSIP"(4) | version u16(2) | status u8(1) | serverPid u32(4)`
//!
//! spike 只有 status 0=接受 / 1=拒绝；这里把拒绝原因泛化为具体状态码（任务要求
//! “握手校验 magic/version/token 并拒绝错误 token”），未知码接收方一律按拒绝处理。
//! 注意：这一层发生在任何帧之前；`hello`/`hello_ack` 是握手成功后的**消息层**应用握手。

use crate::consts::{HANDSHAKE_ACK_SIZE, HANDSHAKE_MAGIC, HANDSHAKE_REQ_SIZE, HANDSHAKE_VERSION};

/// 握手应答状态码（传输层，非 MsgKind）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum HandshakeStatus {
    /// 接受，连接进入帧阶段。
    Ok = 0,
    /// token 不匹配（spike 的 status=1）。
    TokenRejected = 1,
    /// 协议版本不被接受。
    VersionRejected = 2,
    /// 请求报文格式非法（magic/长度）。
    Malformed = 3,
}

impl HandshakeStatus {
    pub const fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            0 => Self::Ok,
            1 => Self::TokenRejected,
            2 => Self::VersionRejected,
            3 => Self::Malformed,
            _ => return None,
        })
    }
}

/// 握手失败的种类（读到的字节不够/不对时用，调用方据此断开）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportError {
    /// 前 4 字节不是 "GSIP"。
    BadMagic,
    /// 字节流截断（管道对端提前关闭也会走到这里）。
    Truncated,
    /// 版本不受支持（应答里出现即为对端异常）。
    BadVersion,
    /// 出现未定义的状态码。
    UnknownStatus(u8),
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TransportError::BadMagic => write!(f, "握手 magic 非 GSIP"),
            TransportError::Truncated => write!(f, "握手报文截断"),
            TransportError::BadVersion => write!(f, "握手版本不受支持"),
            TransportError::UnknownStatus(c) => write!(f, "未知握手状态码 {c}"),
        }
    }
}

impl std::error::Error for TransportError {}

/// 客户端（Electron 监督进程）发出的握手请求。token 不落日志（§9 安全约定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandshakeReq {
    pub version: u16,
    pub token: u64,
    pub client_pid: u32,
}

impl HandshakeReq {
    pub fn encode(self) -> [u8; HANDSHAKE_REQ_SIZE] {
        let mut buf = [0u8; HANDSHAKE_REQ_SIZE];
        buf[0..4].copy_from_slice(&HANDSHAKE_MAGIC);
        buf[4..6].copy_from_slice(&self.version.to_le_bytes());
        buf[6..14].copy_from_slice(&self.token.to_le_bytes());
        buf[14..18].copy_from_slice(&self.client_pid.to_le_bytes());
        buf
    }

    pub fn decode(buf: &[u8]) -> Result<Self, TransportError> {
        if buf.len() < HANDSHAKE_REQ_SIZE {
            return Err(TransportError::Truncated);
        }
        if buf[0..4] != HANDSHAKE_MAGIC {
            return Err(TransportError::BadMagic);
        }
        let version = u16::from_le_bytes([buf[4], buf[5]]);
        if version != HANDSHAKE_VERSION {
            return Err(TransportError::BadVersion);
        }
        let mut t = [0u8; 8];
        t.copy_from_slice(&buf[6..14]);
        let mut p = [0u8; 4];
        p.copy_from_slice(&buf[14..18]);
        Ok(Self {
            version,
            token: u64::from_le_bytes(t),
            client_pid: u32::from_le_bytes(p),
        })
    }
}

/// 服务端（sidecar）握手应答。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandshakeAck {
    pub version: u16,
    pub status: HandshakeStatus,
    pub server_pid: u32,
}

impl HandshakeAck {
    pub fn ok(server_pid: u32) -> Self {
        Self {
            version: HANDSHAKE_VERSION,
            status: HandshakeStatus::Ok,
            server_pid,
        }
    }

    pub fn reject(status: HandshakeStatus, server_pid: u32) -> Self {
        Self {
            version: HANDSHAKE_VERSION,
            status,
            server_pid,
        }
    }

    pub fn encode(self) -> [u8; HANDSHAKE_ACK_SIZE] {
        let mut buf = [0u8; HANDSHAKE_ACK_SIZE];
        buf[0..4].copy_from_slice(&HANDSHAKE_MAGIC);
        buf[4..6].copy_from_slice(&self.version.to_le_bytes());
        buf[6] = self.status as u8;
        buf[7..11].copy_from_slice(&self.server_pid.to_le_bytes());
        buf
    }

    pub fn decode(buf: &[u8]) -> Result<Self, TransportError> {
        if buf.len() < HANDSHAKE_ACK_SIZE {
            return Err(TransportError::Truncated);
        }
        if buf[0..4] != HANDSHAKE_MAGIC {
            return Err(TransportError::BadMagic);
        }
        let version = u16::from_le_bytes([buf[4], buf[5]]);
        if version != HANDSHAKE_VERSION {
            return Err(TransportError::BadVersion);
        }
        let status =
            HandshakeStatus::from_code(buf[6]).ok_or(TransportError::UnknownStatus(buf[6]))?;
        let mut p = [0u8; 4];
        p.copy_from_slice(&buf[7..11]);
        Ok(Self {
            version,
            status,
            server_pid: u32::from_le_bytes(p),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_sizes_match_spike() {
        assert_eq!(
            HandshakeReq {
                version: 1,
                token: 7,
                client_pid: 9
            }
            .encode()
            .len(),
            18
        );
        assert_eq!(HandshakeAck::ok(1).encode().len(), 11);
    }

    #[test]
    fn req_roundtrip() {
        let r = HandshakeReq {
            version: HANDSHAKE_VERSION,
            token: 0xDEAD_BEEF_CAFE_F00D,
            client_pid: 4242,
        };
        assert_eq!(HandshakeReq::decode(&r.encode()).unwrap(), r);
    }

    #[test]
    fn ack_roundtrip_and_reject() {
        let a = HandshakeAck::ok(1234);
        assert_eq!(HandshakeAck::decode(&a.encode()).unwrap(), a);
        let r = HandshakeAck::reject(HandshakeStatus::TokenRejected, 1234);
        let d = HandshakeAck::decode(&r.encode()).unwrap();
        assert_eq!(d.status, HandshakeStatus::TokenRejected);
    }

    #[test]
    fn bad_magic_and_truncation_rejected() {
        let mut buf = HandshakeReq {
            version: 1,
            token: 0,
            client_pid: 0,
        }
        .encode();
        buf[0] = b'X';
        assert_eq!(
            HandshakeReq::decode(&buf).unwrap_err(),
            TransportError::BadMagic
        );
        assert_eq!(
            HandshakeReq::decode(&buf[..17]).unwrap_err(),
            TransportError::Truncated
        );
        // 未知状态码
        let mut ack = HandshakeAck::ok(1).encode();
        ack[6] = 9;
        assert_eq!(
            HandshakeAck::decode(&ack).unwrap_err(),
            TransportError::UnknownStatus(9)
        );
    }
}
