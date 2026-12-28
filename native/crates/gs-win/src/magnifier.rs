//! Magnification API 薄封装（§8.3 渲染所有权：M1 只做能力探测，不上屏）。
//!
//! 采用 LoadLibrary + GetProcAddress 动态绑定而非直链：
//! 1. 规避 gnu 工具链下 Magnification 导入库存在性不确定（S-7 spike 未验证过
//!    直链该库，任务边界要求“仅在能编译时保留 FFI”）；
//! 2. 失败时优雅降级为 Unsupported（hello_ack.capabilities.magnifier=false），
//!    不影响 sidecar 存活。

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Foundation::FreeLibrary;
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

/// 探测结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MagnifierOutcome {
    /// Magnification.dll 与所需入口点齐备
    Available,
    /// 不可用（原因说明，供 degrade 上报）
    Unsupported(String),
}

// FARPROC 在 windows 0.101 即 Option<unsafe extern "system" fn() -> isize>；
// Mag_Initialize/Mag_Uninitialize 真实返回 BOOL(isize)，M2 使用时 transmute 成精确签名。
type FnMagBool = unsafe extern "system" fn() -> isize;

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

/// 仅探测（加载 DLL + 找入口点），不初始化、不触碰显示。可在无显示器环境调用。
pub fn probe() -> MagnifierOutcome {
    // unsafe 不变量：LoadLibraryExW 用 SYSTEM32 限定路径防 DLL 预加载劫持；
    // HMODULE 仅用于查入口点，所有路径统一 FreeLibrary，不跨调用持有。
    unsafe {
        let dll = wide("Magnification.dll");
        let Ok(hmod) = LoadLibraryExW(
            PCWSTR(dll.as_ptr()),
            None,
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        ) else {
            return MagnifierOutcome::Unsupported("Magnification.dll 不可加载".into());
        };
        let init = GetProcAddress(hmod, PCSTR(b"Mag_Initialize\0".as_ptr()));
        let uninit = GetProcAddress(hmod, PCSTR(b"Mag_Uninitialize\0".as_ptr()));
        let _ = FreeLibrary(hmod);
        // FARPROC == Option<unsafe extern "system" fn() -> isize> == Option<FnMagBool>，
        // 下面赋值即类型锚点（形状变化会在此处编译失败，M2 直链接线受控）。
        let entry: Option<FnMagBool> = init;
        let _ = uninit;
        if entry.is_none() || uninit.is_none() {
            return MagnifierOutcome::Unsupported("Mag_Initialize/Mag_Uninitialize 缺失".into());
        }
        MagnifierOutcome::Available
    }
}

/// 探测 Magnification 是否可用（不执行 Mag_Initialize）。
pub fn initialize_supported() -> bool {
    probe() == MagnifierOutcome::Available
}

/// M1 不启用系统放大镜（渲染所有权在 M2+ 落地），保留类型以便前端 capabilities 对齐。
pub fn set_zoom_factor(_factor: f32) -> MagnifierOutcome {
    MagnifierOutcome::Unsupported("M1 未启用系统放大镜（渲染所有权属 M2）".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 探测必须无副作用地返回（有/无显示会话都不得 panic）。
    #[test]
    fn probe_is_side_effect_free() {
        let r = probe();
        assert!(matches!(
            r,
            MagnifierOutcome::Available | MagnifierOutcome::Unsupported(_)
        ));
        assert!(matches!(
            set_zoom_factor(2.0),
            MagnifierOutcome::Unsupported(_)
        ));
    }
}
