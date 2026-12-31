//! 帧编解码（§9.2）：`magic(2) | version(1) | type(1) | flags(2) | seq(4) | payloadLen(4)`，
//! 其后跟 payloadLen 字节的载荷。控制消息载荷为 UTF-8 JSON（serde tagged enum，
//! 见 messages 的 `SidecarInbound`/`SidecarOutbound`）；`view.frame` 载荷为定长二进制
//! （[crate::frame_record::ViewFrameRecord]，热路径禁止 JSON，§9.2）。
//!
//! spike（S-7）的帧头是 `u8 opcode | u32 req_id | u32 payload_len`（9B，无 magic/version/flags）；
//! 迁移到 §9.2 的 14B 帧头是 M1 的泛化点之一：magic/version 让半开连接与版本漂移在解码期
//! 就失败，flags 承载 drop-stale 与“应答帧”两个语义，spike 的 req_id 即这里的 seq。

use std::io::{Read, Write};

use crate::consts::{
    FLAG_LATEST_ONLY, FLAG_REPLY, HEADER_SIZE, MAGIC, MAX_PAYLOAD, PROTOCOL_VERSION,
};
use crate::kind::MsgKind;

/// 一帧解码后的持有形态：type 字节 + 原始载荷字节。
/// 控制帧用 [Frame::payload_json] 反序列化；`view.frame` 用
/// [crate::ViewFrameRecord::from_bytes] 解析；未识别 type 允许原样透传/忽略（§9.3）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// 未识别的 type 字节保留为 [MsgKindRaw]，故 kind 用 u8 存储、类型化访问走方法。
    pub kind: u8,
    pub flags: u16,
    pub seq: u32,
    pub payload: Vec<u8>,
}

impl Frame {
    pub fn new(kind: MsgKind, flags: u16, seq: u32, payload: Vec<u8>) -> Self {
        Self {
            kind: kind.code(),
            flags,
            seq,
            payload,
        }
    }

    /// 类型化的帧头消息种类；未分配编码返回 None（§9.3：未识别消息按 flags 决定丢弃/记录）。
    pub fn msg_kind(&self) -> Option<MsgKind> {
        MsgKind::from_code(self.kind)
    }

    pub fn is_reply(&self) -> bool {
        self.flags & FLAG_REPLY != 0
    }

    pub fn is_latest_only(&self) -> bool {
        self.flags & FLAG_LATEST_ONLY != 0
    }
}

/// 编解码错误。Display 文本会进 sidecar 日志，保持英文（便于跨端 grep）。
#[derive(Debug)]
pub enum FrameError {
    Io(std::io::Error),
    /// magic 不是 "GS"。
    BadMagic,
    /// version 字节不等于 [PROTOCOL_VERSION]。
    BadVersion(u8),
    /// 载荷超过 [MAX_PAYLOAD]：必须在分配前拒绝（防恶意/错位长度撑爆内存）。
    PayloadTooLarge(u32),
    /// 头部或载荷读到一半流结束（对端关闭的典型表现）。
    UnexpectedEof,
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameError::Io(e) => write!(f, "io error: {e}"),
            FrameError::BadMagic => write!(f, "bad frame magic (expected 'GS')"),
            FrameError::BadVersion(v) => {
                write!(
                    f,
                    "unsupported frame version {v}, expected {PROTOCOL_VERSION}"
                )
            }
            FrameError::PayloadTooLarge(n) => {
                write!(f, "payload length {n} exceeds MAX_PAYLOAD {MAX_PAYLOAD}")
            }
            FrameError::UnexpectedEof => write!(f, "unexpected end of stream"),
        }
    }
}

impl std::error::Error for FrameError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            FrameError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for FrameError {
    fn from(e: std::io::Error) -> Self {
        FrameError::Io(e)
    }
}

/// 把 `msg`（serde 可序列化，通常是 tagged enum 的一个变体）编成完整帧字节。
/// 载荷超限时返回 Err 而不是写出坏帧。
pub fn encode_json_frame<T: serde::Serialize>(
    kind: MsgKind,
    flags: u16,
    seq: u32,
    msg: &T,
) -> Result<Vec<u8>, FrameError> {
    let payload = serde_json::to_vec(msg)
        .map_err(|e| FrameError::Io(std::io::Error::new(std::io::ErrorKind::InvalidInput, e)))?;
    if payload.len() > MAX_PAYLOAD {
        return Err(FrameError::PayloadTooLarge(payload.len() as u32));
    }
    let mut out = Vec::with_capacity(HEADER_SIZE + payload.len());
    write_frame(&mut out, kind, flags, seq, &payload)?;
    Ok(out)
}

/// 把二进制载荷编成完整帧字节（与 `encode_json_frame` 对称；供热路径**单次写出**用）。
///
/// 为什么要有它：`write_frame` 分两笔 `write_all`（头、载荷）。写到普通流上无所谓，
/// 但写到 `gs_win::pipe::PumpWriter` 上会占**两个队列条目**，且第二笔被
/// `WouldBlock`（队列满反压）拒掉时，队列里就留下一个**孤儿帧头**——对端
/// `read_frame` 会把下一帧的头当载荷解，整条帧流从此错位。热路径先编进一个缓冲、
/// 再单次 `write_all`，于是一帧=一条队列目，跳帧也不会产生坏帧。
pub fn encode_binary_frame(
    kind: MsgKind,
    flags: u16,
    seq: u32,
    payload: &[u8],
) -> Result<Vec<u8>, FrameError> {
    if payload.len() > MAX_PAYLOAD {
        return Err(FrameError::PayloadTooLarge(payload.len() as u32));
    }
    let mut out = Vec::with_capacity(HEADER_SIZE + payload.len());
    write_frame(&mut out, kind, flags, seq, payload)?;
    Ok(out)
}

/// 只写 14B 帧头（供 gs-win 侧分块写出二进制帧时复用；payloadLen 由本函数填充）。
pub fn write_header(
    w: &mut dyn Write,
    kind: u8,
    flags: u16,
    seq: u32,
    payload_len: u32,
) -> Result<(), FrameError> {
    if payload_len as usize > MAX_PAYLOAD {
        return Err(FrameError::PayloadTooLarge(payload_len));
    }
    let mut h = [0u8; HEADER_SIZE];
    h[0..2].copy_from_slice(&MAGIC);
    h[2] = PROTOCOL_VERSION;
    h[3] = kind;
    h[4..6].copy_from_slice(&flags.to_le_bytes());
    h[6..10].copy_from_slice(&seq.to_le_bytes());
    h[10..14].copy_from_slice(&payload_len.to_le_bytes());
    w.write_all(&h)?;
    Ok(())
}

/// 写一帧（头 + 载荷）。
pub fn write_frame(
    w: &mut dyn Write,
    kind: MsgKind,
    flags: u16,
    seq: u32,
    payload: &[u8],
) -> Result<(), FrameError> {
    write_header(w, kind.code(), flags, seq, payload.len() as u32)?;
    w.write_all(payload)?;
    Ok(())
}

/// 从流里读一帧。读之前不分配载荷内存；长度校验失败立即返回（oversize 拒绝）。
pub fn read_frame(r: &mut dyn Read) -> Result<Frame, FrameError> {
    let mut h = [0u8; HEADER_SIZE];
    read_exact_or_eof(r, &mut h)?;
    if h[0..2] != MAGIC {
        return Err(FrameError::BadMagic);
    }
    if h[2] != PROTOCOL_VERSION {
        return Err(FrameError::BadVersion(h[2]));
    }
    let kind = h[3];
    let flags = u16::from_le_bytes([h[4], h[5]]);
    let seq = u32::from_le_bytes([h[6], h[7], h[8], h[9]]);
    let len = u32::from_le_bytes([h[10], h[11], h[12], h[13]]);
    if len as usize > MAX_PAYLOAD {
        return Err(FrameError::PayloadTooLarge(len));
    }
    // 到这里 len ≤ 8MiB，分配是安全的（oversize 已在上一行挡掉）。
    let mut payload = vec![0u8; len as usize];
    read_exact_or_eof(r, &mut payload)?;
    Ok(Frame {
        kind,
        flags,
        seq,
        payload,
    })
}

/// read_exact 但把“截断”翻译成 [FrameError::UnexpectedEof]（管道 EOF 的常规形态）。
fn read_exact_or_eof(r: &mut dyn Read, buf: &mut [u8]) -> Result<(), FrameError> {
    let mut done = 0;
    while done < buf.len() {
        match r.read(&mut buf[done..]) {
            Ok(0) => return Err(FrameError::UnexpectedEof),
            Ok(n) => done += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(FrameError::Io(e)),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::{MasterSet, SidecarInbound};

    #[test]
    fn header_layout_is_14_bytes_le() {
        let mut v = Vec::new();
        write_frame(&mut v, MsgKind::Health, FLAG_REPLY, 0x1234_5678, b"{}").unwrap();
        assert_eq!(&v[0..2], b"GS");
        assert_eq!(v[2], 1);
        assert_eq!(v[3], MsgKind::Health.code());
        assert_eq!(&v[4..6], &[0x02, 0x00]); // FLAG_REPLY
        assert_eq!(&v[6..10], &0x1234_5678u32.to_le_bytes());
        assert_eq!(&v[10..14], &2u32.to_le_bytes());
        assert_eq!(v.len(), HEADER_SIZE + 2);
    }

    /// 任务要求：round-trip encode/decode；oversize 必须在解码期拒绝。
    #[test]
    fn roundtrip_and_oversize_reject() {
        let msg = SidecarInbound::MasterSet(MasterSet { enabled: true });
        let bytes = encode_json_frame(MsgKind::MasterSet, 0, 7, &msg).unwrap();
        let mut cur = std::io::Cursor::new(bytes);
        let f = read_frame(&mut cur).unwrap();
        assert_eq!(f.kind, MsgKind::MasterSet.code());
        assert_eq!(f.seq, 7);
        let back: SidecarInbound = serde_json::from_slice(&f.payload).unwrap();
        match back {
            SidecarInbound::MasterSet(m) => assert!(m.enabled),
            _ => panic!("变体漂移"),
        }

        // 伪造一个超大长度头：必须拒绝且不吞载荷
        let mut evil = vec![0u8; HEADER_SIZE];
        evil[0..2].copy_from_slice(&MAGIC);
        evil[2] = PROTOCOL_VERSION;
        evil[3] = MsgKind::Health.code();
        evil[10..14].copy_from_slice(&((MAX_PAYLOAD + 1) as u32).to_le_bytes());
        let mut cur = std::io::Cursor::new(evil);
        assert!(matches!(
            read_frame(&mut cur),
            Err(FrameError::PayloadTooLarge(n)) if n == (MAX_PAYLOAD + 1) as u32
        ));
    }

    #[test]
    fn bad_magic_bad_version_eof() {
        let mut buf = vec![0u8; HEADER_SIZE];
        buf[0..2].copy_from_slice(b"XX");
        assert!(matches!(
            read_frame(&mut std::io::Cursor::new(&buf)),
            Err(FrameError::BadMagic)
        ));
        buf[0..2].copy_from_slice(&MAGIC);
        buf[2] = 9;
        assert!(matches!(
            read_frame(&mut std::io::Cursor::new(&buf)),
            Err(FrameError::BadVersion(9))
        ));
        assert!(matches!(
            read_frame(&mut std::io::Cursor::new(&buf[..13])),
            Err(FrameError::UnexpectedEof)
        ));
    }

    /// 帧头 seq 与 JSON 无关，flags 位可独立设置。
    #[test]
    fn flag_helpers() {
        let f = Frame::new(MsgKind::ViewFrame, FLAG_LATEST_ONLY, 1, vec![]);
        assert!(f.is_latest_only() && !f.is_reply());
        assert_eq!(f.msg_kind(), Some(MsgKind::ViewFrame));
        let g = Frame {
            kind: 0xFE,
            flags: 0,
            seq: 0,
            payload: vec![],
        };
        assert_eq!(g.msg_kind(), None); // 未识别 type 不炸，交由路由忽略
    }
}
