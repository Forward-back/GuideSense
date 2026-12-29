//! 视图变换（S-6 迁移）：光标+倍率+视口 → 屏幕源矩形（物理像素），带边缘钳制。
//! 核心保证（§8.2 / S-6）：放大时源矩形永远落在显示器边界内（无黑边），
//! 光标像素在缩放前后保持屏幕位置不变（cursor-anchored zoom）。

use crate::spring::Vec2;

/// 显示器几何（物理像素，屏幕坐标原点 = 主显左上）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorGeom {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl MonitorGeom {
    pub fn width_f(&self) -> f32 {
        self.width as f32
    }
    pub fn height_f(&self) -> f32 {
        self.height as f32
    }
}

/// 源矩形（物理像素，显示器相对坐标：0..width / 0..height）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SourceRect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl SourceRect {
    pub fn width(&self) -> f32 {
        self.right - self.left
    }
    pub fn height(&self) -> f32 {
        self.bottom - self.top
    }
    /// 是否在显示器范围内（无黑边的充要条件）。
    pub fn inside(&self, mon: &MonitorGeom) -> bool {
        self.left >= -0.001
            && self.top >= -0.001
            && self.right <= mon.width_f() + 0.001
            && self.bottom <= mon.height_f() + 0.001
    }
}

/// 舞台窗口纹理坐标换算的源矩形（§8.2 语义缺陷修复，P1 OCR sidecar @558）。
///
/// `cursor_screen` 是屏幕物理坐标（user32 GetCursorPos 语义）；窗口纹理原点 ≠ (0,0)，
/// 必须先平移成纹理相对坐标（cursor − origin），再按**纹理自身尺寸**做光标锚定裁剪——
/// 原实现把屏幕坐标当主显相对坐标喂进 `cursor_source_rect`，multi-monitor 偏移与
/// 窗口小于视口时锚点错位。返回矩形恒落在 [0,frame_w]×[0,frame_h] 内（无黑边不变）。
pub fn frame_source_rect(
    cursor_screen: Vec2,
    scale: f32,
    frame_w: u32,
    frame_h: u32,
    origin: (i32, i32),
) -> SourceRect {
    let local = Vec2 {
        x: cursor_screen.x - origin.0 as f32,
        y: cursor_screen.y - origin.1 as f32,
    };
    let mon = MonitorGeom {
        x: 0,
        y: 0,
        width: frame_w,
        height: frame_h,
    };
    cursor_source_rect(local, scale, frame_w, frame_h, &mon)
}

/// 钳制标量；当区间退化（min >= max）时返回 min（S-6 clamp_x 的 lo>=hi 分支）。
pub fn clamp_f(v: f32, min: f32, max: f32) -> f32 {
    if min >= max {
        min
    } else {
        v.clamp(min, max)
    }
}

/// 光标锚定源矩形：以 cursor（显示器相对物理像素）为中心取 viewport/scale 的区域，
/// 并钳制到显示器内；被钳制的一侧把锚点推移（保证不产生黑边）。
///
/// scale < 1 时按 1 处理（M1 只放大不缩小；缩小的黑边策略属 M3+）。
pub fn cursor_source_rect(
    cursor: Vec2,
    scale: f32,
    viewport_w: u32,
    viewport_h: u32,
    mon: &MonitorGeom,
) -> SourceRect {
    let scale = scale.max(1.0);
    let src_w = viewport_w as f32 / scale;
    let src_h = viewport_h as f32 / scale;

    // 源区域大于屏幕：取全屏（视口居中显示，倍率下限语义）
    if src_w >= mon.width_f() && src_h >= mon.height_f() {
        return SourceRect {
            left: 0.0,
            top: 0.0,
            right: mon.width_f(),
            bottom: mon.height_f(),
        };
    }

    let src_w = src_w.min(mon.width_f());
    let src_h = src_h.min(mon.height_f());

    let left = clamp_f(cursor.x - src_w / 2.0, 0.0, mon.width_f() - src_w);
    let top = clamp_f(cursor.y - src_h / 2.0, 0.0, mon.height_f() - src_h);
    SourceRect {
        left,
        top,
        right: left + src_w,
        bottom: top + src_h,
    }
}

/// 视口内坐标 → 显示器物理坐标（渲染贴图采样用）。
pub fn viewport_to_monitor(p: Vec2, rect: &SourceRect) -> Vec2 {
    Vec2 {
        x: rect.left + p.x * rect.width(),
        y: rect.top + p.y * rect.height(),
    }
}

/// 显示器物理坐标 → 视口内归一化坐标（viewport_to_monitor 的逆）。
pub fn monitor_to_viewport(p: Vec2, rect: &SourceRect) -> Vec2 {
    Vec2 {
        x: (p.x - rect.left) / rect.width(),
        y: (p.y - rect.top) / rect.height(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon() -> MonitorGeom {
        MonitorGeom {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        }
    }

    #[test]
    fn scale_one_maps_full_monitor() {
        let r = cursor_source_rect(Vec2::new(960.0, 540.0), 1.0, 1920, 1080, &mon());
        assert_eq!(
            r,
            SourceRect {
                left: 0.0,
                top: 0.0,
                right: 1920.0,
                bottom: 1080.0
            }
        );
    }

    /// DPI 三档（100/125/150%）的变换往返：viewport 坐标 ↔ 显示器坐标。
    /// 物理视口 = 逻辑视口 × scale_dpi；纯数学层在物理像素上定义，DPI 换算在 dpi.rs。
    #[test]
    fn transform_roundtrip_at_100_125_150() {
        for (dpi, name) in [(96u32, "100%"), (120, "125%"), (144, "150%")] {
            let logical_vp_w = 1280.0f32;
            let logical_vp_h = 720.0f32;
            let (pw, ph) = crate::dpi::logical_to_physical(logical_vp_w, logical_vp_h, dpi);
            // 倍率取 DPI 无关的放大倍率 1.5
            let r = cursor_source_rect(Vec2::new(960.0, 540.0), 1.5, pw, ph, &mon());
            assert!(r.inside(&mon()), "{name}: 越界产生黑边 {r:?}");
            let center = viewport_to_monitor(Vec2::new(0.5, 0.5), &r);
            let back = monitor_to_viewport(center, &r);
            assert!(
                (back.x - 0.5).abs() < 1e-5 && (back.y - 0.5).abs() < 1e-5,
                "{name}"
            );
        }
    }

    #[test]
    fn clamps_at_all_four_edges() {
        let r = cursor_source_rect(Vec2::new(0.0, 0.0), 2.0, 1920, 1080, &mon());
        assert!(
            (r.left, r.top) == (0.0, 0.0) && r.inside(&mon()),
            "左上 {r:?}"
        );
        let r = cursor_source_rect(Vec2::new(1920.0, 1080.0), 2.0, 1920, 1080, &mon());
        assert!(
            (r.right, r.bottom) == (1920.0, 1080.0) && r.inside(&mon()),
            "右下 {r:?}"
        );
        let r = cursor_source_rect(Vec2::new(-500.0, 3000.0), 1.5, 1920, 1080, &mon());
        assert!(r.inside(&mon()), "越界光标 {r:?}");
    }

    /// 光标锚定：光标不贴边时，光标像素缩放前后位置映射一致。
    #[test]
    fn cursor_anchor_invariant() {
        let cursor = Vec2::new(800.0, 400.0);
        let r = cursor_source_rect(cursor, 1.5, 1920, 1080, &mon());
        // 光标位于源区域内部（未被钳制移动）
        let n = monitor_to_viewport(cursor, &r);
        assert!(
            (n.x - 0.5).abs() < 1e-4 && (n.y - 0.5).abs() < 1e-4,
            "锚点漂移 {n:?}"
        );
    }

    #[test]
    fn degenerate_interval_returns_min() {
        assert_eq!(clamp_f(5.0, 10.0, 2.0), 10.0);
    }
}
