//! 协议常量（§9.2 帧头 + S-7 spike 传输层事实）。
//! 这些值是契约的一部分：由 unit test 断言（见本文件底部与 codec 测试），
//! 任何改动都要求同步 TS 生成物并重跑 check-protocol。

/// 帧头 magic：两字节 ASCII "GS"（§9.2 `magic(2)`）。
pub const MAGIC: [u8; 2] = *b"GS";

/// 消息层协议版本，写进帧头 `version(1)`。§9.4：major 不一致直接拒绝。
pub const PROTOCOL_VERSION: u8 = 1;

/// 传输层握手 magic：四字节 ASCII "GSIP"（S-7 spike 实测格式，见 spikes/stage0/src/ipc.rs）。
pub const HANDSHAKE_MAGIC: [u8; 4] = *b"GSIP";

/// 传输层握手版本，`u16`。当前与 [PROTOCOL_VERSION] 同值（=1），但属于不同层的字段，
/// 各自独立演进：握手层校验的是“管道能否对话”，帧头版本校验的是“消息怎么编码”。
pub const HANDSHAKE_VERSION: u16 = 1;

/// 帧头总长：magic(2)+version(1)+type(1)+flags(2)+seq(4)+payloadLen(4) = 14。
pub const HEADER_SIZE: usize = 14;

/// 传输层握手请求总长：magic(4)+version(2)+token(8)+pid(4) = 18（spike 实测）。
pub const HANDSHAKE_REQ_SIZE: usize = 18;

/// 传输层握手应答总长：magic(4)+version(2)+status(1)+pid(4) = 11（spike 实测）。
pub const HANDSHAKE_ACK_SIZE: usize = 11;

/// 单帧载荷上限 8MiB（spike MAX_PAYLOAD 实测值；render.sync 全量快照按它兜底）。
/// 超限必须在分配内存前拒绝（§9.2 的 oversize 规则）。
pub const MAX_PAYLOAD: usize = 8 * 1024 * 1024;

/// 命名管道创建时的输入/输出缓冲（spike PIPE_BUF 实测值，CreateNamedPipeW 参数）。
pub const PIPE_BUF_SIZE: u32 = 131_072;

/// 帧头 flags bit0：本帧可被同类更新帧顶掉（热路径 drop-stale-keep-latest，§9.2）。
pub const FLAG_LATEST_ONLY: u16 = 1 << 0;

/// 帧头 bit1：本帧是对某个请求的应答，seq 为关联 id（§9.2 “带关联 id”）。
pub const FLAG_REPLY: u16 = 1 << 1;

/// 管道名模板（§9）：`\\.\pipe\guidesense-<user>-<nonce>`。
/// 实际名字通过环境变量 GS_IPC_PIPE 传入（spike 约定），nonce 每次启动随机。
pub const PIPE_NAME_TEMPLATE: &str = r"\\.\pipe\guidesense-<user>-<nonce>";

/// 传输握手 token 的环境变量名（S-7 spike 约定，Electron spawn 时注入，不落日志）。
pub const ENV_PIPE: &str = "GS_IPC_PIPE";
/// 见 [ENV_PIPE]。
pub const ENV_TOKEN: &str = "GS_IPC_TOKEN";

#[cfg(test)]
mod tests {
    use super::*;

    /// §6 要求：协议常量必须由单元测试断言（magic / version / max payload / header size）。
    #[test]
    fn protocol_constants_are_pinned() {
        assert_eq!(&MAGIC, b"GS");
        assert_eq!(MAGIC.len(), 2);
        assert_eq!(PROTOCOL_VERSION, 1);
        assert_eq!(&HANDSHAKE_MAGIC, b"GSIP");
        assert_eq!(HANDSHAKE_VERSION, 1);
        assert_eq!(HEADER_SIZE, 14);
        assert_eq!(HANDSHAKE_REQ_SIZE, 18);
        assert_eq!(HANDSHAKE_ACK_SIZE, 11);
        assert_eq!(MAX_PAYLOAD, 8_388_608);
        assert_eq!(PIPE_BUF_SIZE, 131_072);
        assert_eq!(FLAG_LATEST_ONLY, 0x0001);
        assert_eq!(FLAG_REPLY, 0x0002);
    }

    /// 帧头字段宽度自洽：2+1+1+2+4+4 == HEADER_SIZE，任何一列改动都会破坏 §9.2。
    #[test]
    fn header_field_widths_sum_to_header_size() {
        let sum = MAGIC.len() + 1 /* version */ + 1 /* type */ + 2 /* flags */ + 4 /* seq */ + 4 /* payloadLen */;
        assert_eq!(sum, HEADER_SIZE);
    }
}
