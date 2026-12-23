windows::core::imp::define_interface!(
    IDisplayGraphicsCaptureSession,
    IDisplayGraphicsCaptureSession_Vtbl,
    0xbb91f61b_218a_587d_8580_2701a74c0525,
    inspectable
);

// Only used for QueryInterface probing; the two methods are not called because
// the running OS build does not implement them.
#[repr(C)]
#[allow(non_snake_case)]
pub struct IDisplayGraphicsCaptureSession_Vtbl {
    pub base__: windows::core::IInspectable_Vtbl,
    pub SetWindowExclusionList:
        unsafe extern "system" fn(*mut core::ffi::c_void, *mut core::ffi::c_void, *mut u64) -> windows::core::HRESULT,
    pub GetWindowExclusionList:
        unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> windows::core::HRESULT,
}
