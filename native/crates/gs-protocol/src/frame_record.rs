//! `view.frame` 的定长二进制记录（§9.2 热路径 / §9.2.1 禁止 TS 另抄偏移表）。
//!
//! 线格式 = 本文件常量，40 字节小端，无内部空洞：
//!
//! ```text
//! offset 0  u32 frameSeq        // 帧序号（区别于帧头 seq 的关联 id）
//! offset 4  u32 displayId       // 物理显示器 id
//! offset 8  u64 timestampMs     // 单调时钟毫秒
//! offset 16 f32 scale           // 视图变换倍率 s（§5.2 p' = c + s·(p−c) + t）
//! offset 20 f32 tx              // 平移 x（物理像素）
//! offset 24 f32 ty              // 平移 y（物理像素）
//! offset 28 f32 cursorX         // 锚定光标 x（物理像素）
//! offset 32 f32 cursorY         // 锚定光标 y（物理像素）
//! offset 36 u32 flags           // 保留位（M1 恒 0）
//! ```
//!
//! 物理像素权威（§5.3）：这里的坐标全部是物理像素，逻辑像素换算只在控制平面做。
//! `#[repr(C)]` + 静态断言保证 native 布局与手写线偏移一致；gen-ts 把同一组常量写成
//! `view-frame-layout.ts`，Electron 的 DataView 直接引用，不再手抄。

use ts_rs::TS;

/// 记录线上字节数（≡ size_of，见底部断言）。
pub const VIEW_FRAME_SIZE: usize = 40;

pub const OFF_FRAME_SEQ: usize = 0;
pub const OFF_DISPLAY_ID: usize = 4;
pub const OFF_TIMESTAMP_MS: usize = 8;
pub const OFF_SCALE: usize = 16;
pub const OFF_TX: usize = 20;
pub const OFF_TY: usize = 24;
pub const OFF_CURSOR_X: usize = 28;
pub const OFF_CURSOR_Y: usize = 32;
pub const OFF_FLAGS: usize = 36;

/// 一帧视图数据。字段顺序即线格式，改动必须同步 `check-protocol`。
#[derive(Debug, Clone, Copy, Default, PartialEq, TS)]
#[repr(C)]
pub struct ViewFrameRecord {
    /// 帧序号：热路径单调递增，渲染侧据此丢旧留新（§9.2）。
    pub frame_seq: u32,
    /// 演示屏 id（多显示器路由）。
    pub display_id: u32,
    /// sidecar 单调时钟毫秒（tick 节拍对齐用）。
    pub timestamp_ms: u64,
    /// 当前缩放倍率（含弹簧中间态）。
    pub scale: f32,
    /// 视口平移（物理像素，已含光标锚定修正）。
    pub tx: f32,
    pub ty: f32,
    /// 锚定光标位置（物理像素，§8.3 光标跟随）。
    pub cursor_x: f32,
    pub cursor_y: f32,
    /// 保留位，M1 恒为 0（未来放可见性/半透明标志）。
    pub flags: u32,
}

impl ViewFrameRecord {
    /// 序列化到 40B 缓冲（手写小端，不依赖内存布局）。
    pub fn to_bytes(self) -> [u8; VIEW_FRAME_SIZE] {
        let mut b = [0u8; VIEW_FRAME_SIZE];
        b[OFF_FRAME_SEQ..OFF_FRAME_SEQ + 4].copy_from_slice(&self.frame_seq.to_le_bytes());
        b[OFF_DISPLAY_ID..OFF_DISPLAY_ID + 4].copy_from_slice(&self.display_id.to_le_bytes());
        b[OFF_TIMESTAMP_MS..OFF_TIMESTAMP_MS + 8].copy_from_slice(&self.timestamp_ms.to_le_bytes());
        b[OFF_SCALE..OFF_SCALE + 4].copy_from_slice(&self.scale.to_le_bytes());
        b[OFF_TX..OFF_TX + 4].copy_from_slice(&self.tx.to_le_bytes());
        b[OFF_TY..OFF_TY + 4].copy_from_slice(&self.ty.to_le_bytes());
        b[OFF_CURSOR_X..OFF_CURSOR_X + 4].copy_from_slice(&self.cursor_x.to_le_bytes());
        b[OFF_CURSOR_Y..OFF_CURSOR_Y + 4].copy_from_slice(&self.cursor_y.to_le_bytes());
        b[OFF_FLAGS..OFF_FLAGS + 4].copy_from_slice(&self.flags.to_le_bytes());
        b
    }

    /// 从帧载荷解析；长度不足报错（调用方丢弃该帧并计数，§9.2 热路径不重试）。
    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        if b.len() < VIEW_FRAME_SIZE {
            return None;
        }
        let u32_at = |off: usize| u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]]);
        let f32_at = |off: usize| f32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]]);
        Some(Self {
            frame_seq: u32_at(OFF_FRAME_SEQ),
            display_id: u32_at(OFF_DISPLAY_ID),
            timestamp_ms: u64::from_le_bytes(
                b[OFF_TIMESTAMP_MS..OFF_TIMESTAMP_MS + 8]
                    .try_into()
                    .unwrap(),
            ),
            scale: f32_at(OFF_SCALE),
            tx: f32_at(OFF_TX),
            ty: f32_at(OFF_TY),
            cursor_x: f32_at(OFF_CURSOR_X),
            cursor_y: f32_at(OFF_CURSOR_Y),
            flags: u32_at(OFF_FLAGS),
        })
    }
}

// 编译期锁定：native 布局与线偏移一致（§7 要求 size_of/align_of 静态断言）。
const _: () = assert!(std::mem::size_of::<ViewFrameRecord>() == VIEW_FRAME_SIZE);
const _: () = assert!(std::mem::align_of::<ViewFrameRecord>() == 8);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_roundtrip_bit_exact() {
        let r = ViewFrameRecord {
            frame_seq: 42,
            display_id: 2,
            timestamp_ms: 1_767_000_000_123,
            scale: 1.5,
            tx: -320.5,
            ty: 200.25,
            cursor_x: 1921.75,
            cursor_y: 1079.5,
            flags: 0,
        };
        let b = r.to_bytes();
        assert_eq!(b.len(), 40);
        assert_eq!(ViewFrameRecord::from_bytes(&b), Some(r));
        // 手写小端字段抽查（防偏移表整体错位）
        assert_eq!(&b[0..4], &42u32.to_le_bytes());
        assert_eq!(&b[8..16], &1_767_000_000_123u64.to_le_bytes());
        assert_eq!(&b[16..20], &1.5f32.to_le_bytes());
        // 截断必须拒绝而不是读到脏数据
        assert_eq!(ViewFrameRecord::from_bytes(&b[..39]), None);
    }
}
