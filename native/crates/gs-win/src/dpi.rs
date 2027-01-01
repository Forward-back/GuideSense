//! DPI / 坐标换算（S-6 spike 的 get_window_scale/逻辑物理互转迁移 + 纯数学封装）。
//! 约定（§8.2 跨屏规则）：倍率与弹簧全部在物理像素空间计算，逻辑像素只在
//! 与 Electron/前端交换坐标时换算；取整用“远离零四舍五入”，与 S-6 spike 一致。

/// 96 DPI = 100% 缩放。
pub const BASE_DPI: f32 = 96.0;

/// DPI → 缩放系数（96→1.0，120→1.25，144→1.5）。
pub fn scale_from_dpi(dpi: u32) -> f32 {
    dpi as f32 / BASE_DPI
}

/// 物理像素 → 逻辑像素（÷ scale）。
pub fn physical_to_logical(px: f32, dpi: u32) -> f32 {
    px / scale_from_dpi(dpi)
}

/// 远离零的四舍五入（-0.5 → -1；C# Math.Round 的 banker 舍入不可用，
/// Win32 客户端普遍用 half-away，S-6 spike 同款）。
pub fn round_half_away(v: f32) -> i32 {
    if v < 0.0 {
        (v - 0.5) as i32
    } else {
        (v + 0.5) as i32
    }
}

/// 逻辑像素 → 物理像素（× scale，整数取整；返回 (w, h)）。
pub fn logical_to_physical(lw: f32, lh: f32, dpi: u32) -> (u32, u32) {
    let s = scale_from_dpi(dpi);
    (
        (lw * s).round().max(0.0) as u32,
        (lh * s).round().max(0.0) as u32,
    )
}

/// 物理 → 逻辑（点，保留小数；前端 CSS px 用）。
pub fn phys_point_to_logical(p: crate::spring::Vec2, dpi: u32) -> crate::spring::Vec2 {
    let s = scale_from_dpi(dpi);
    crate::spring::Vec2 {
        x: p.x / s,
        y: p.y / s,
    }
}

/// 逻辑 → 物理（点）。
pub fn logical_point_to_phys(p: crate::spring::Vec2, dpi: u32) -> crate::spring::Vec2 {
    let s = scale_from_dpi(dpi);
    crate::spring::Vec2 {
        x: p.x * s,
        y: p.y * s,
    }
}

/// 设置进程 DPI 感知为 Per-Monitor v2（sidecar 启动时调用一次；成功后
/// 本进程所有坐标为物理像素，§11 S-4 结论）。
///
/// # Windows API
/// `SetProcessDpiAwarenessContext`（user32，Win 10 1703+）。重复调用返回 FALSE
/// （E_ACCESSDENIED），这里把“已经是 PMv2”也视作成功语义由调用方处理。
pub fn set_process_dpi_aware_pm_v2() -> windows::core::Result<()> {
    use windows::Win32::UI::HiDpi::{
        SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    // unsafe 不变量：传入系统预定义常量上下文指针，进程级一次性设置，无线程安全问题。
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
}

/// 取窗口 DPI（PMv2 进程返回所在显示器 DPI；hwnd 无效时回退系统 DPI）。
pub fn get_window_dpi(hwnd: windows::Win32::Foundation::HWND) -> u32 {
    use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
    // unsafe 不变量：hwnd 由调用方保证为有效窗口或 null（GetDpiForWindow 对无效
    // 句柄返回 0，此处回退 GetDpiForSystem，同样是纯查询无副作用）。
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        unsafe { GetDpiForSystem() }
    } else {
        dpi
    }
}

/// 取**物理坐标所在显示器**的有效 DPI（批 5A：放大镜要按光标所在屏换算
/// `magnifier.sizeLogicalPx`，多屏混 DPI 下不能拿主屏或窗口 DPI 凑数——
/// 放大镜宿主窗是刚创建的，`GetDpiForWindow` 那时还没落位）。
///
/// 回退链：`GetDpiForMonitor` 失败或返回值异常 → `GetDpiForSystem` → 96。
pub fn monitor_dpi_at(x: i32, y: i32) -> u32 {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONEAREST};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForSystem, MDT_EFFECTIVE_DPI};
    let pt = POINT { x, y };
    // SAFETY: 纯查询。无显示器时 hmon 为 NULL，GetDpiForMonitor 返回失败，走下面回退。
    let hmon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    let (mut dx, mut dy) = (0u32, 0u32);
    // SAFETY: dx/dy 为栈上可写 u32；MDT_EFFECTIVE_DPI 是系统枚举常量。
    if unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) }.is_ok()
        && (96..=480).contains(&dx)
    {
        return dx;
    }
    // SAFETY: 纯查询，无参数。
    let sys = unsafe { GetDpiForSystem() };
    if (96..=480).contains(&sys) {
        sys
    } else {
        96
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spring::Vec2;

    /// 真实 API 冒烟（非纯函数）：任何会话下都必须回一个可信 DPI，不得为 0。
    /// 断言放宽到 [96,480]，具体值随机器而异（owner 300% 缩放属边界内）。
    #[test]
    fn monitor_dpi_at_always_returns_usable_value() {
        for pt in [(0, 0), (1920, 1080), (-8000, -8000), (i32::MAX, i32::MIN)] {
            let dpi = monitor_dpi_at(pt.0, pt.1);
            assert!((96..=480).contains(&dpi), "pt={pt:?} dpi={dpi}");
        }
    }

    #[test]
    fn scale_bands_100_125_150() {
        assert_eq!(scale_from_dpi(96), 1.0);
        assert_eq!(scale_from_dpi(120), 1.25);
        assert_eq!(scale_from_dpi(144), 1.5);
    }

    /// 往返一致性：physical→logical→physical 在 100/125/150% 下误差不超过半个设备像素。
    #[test]
    fn roundtrip_within_half_pixel() {
        for dpi in [96u32, 120, 144] {
            for px in [0.0f32, 1.0, 199.0, 3839.0, 2160.0] {
                let l = physical_to_logical(px, dpi);
                let (back, _) = logical_to_physical(l, 0.0, dpi);
                assert!(
                    (back as f32 - px).abs() <= 0.5 + 1e-3,
                    "dpi={dpi} px={px} back={back}"
                );
            }
        }
    }

    #[test]
    fn point_conversion_roundtrip() {
        for dpi in [96u32, 120, 144] {
            let p = Vec2::new(1919.5, 1079.25);
            let l = phys_point_to_logical(p, dpi);
            let b = logical_point_to_phys(l, dpi);
            assert!(
                (b.x - p.x).abs() < 1e-3 && (b.y - p.y).abs() < 1e-3,
                "dpi={dpi}"
            );
        }
    }

    #[test]
    fn round_half_away_semantics() {
        assert_eq!(round_half_away(0.5), 1);
        assert_eq!(round_half_away(1.49), 1);
        assert_eq!(round_half_away(-0.5), -1);
        assert_eq!(round_half_away(2.0), 2);
    }

    #[test]
    fn logical_to_physical_sizes() {
        // 1280×720 逻辑 @150% → 1920×1080 物理
        assert_eq!(logical_to_physical(1280.0, 720.0, 144), (1920, 1080));
        // @125% → 1600×900
        assert_eq!(logical_to_physical(1280.0, 720.0, 120), (1600, 900));
        assert_eq!(logical_to_physical(-5.0, 3.0, 96), (0, 3));
    }
}
