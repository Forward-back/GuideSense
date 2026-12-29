//! 舞台窗口与 D3D11 呈现（迁移自 spikes/stage0/src/wincap.rs 的 viewer/renderer 链路；
//! ADR-0007 决策 2/3/4，M1.5 WP3a）。
//!
//! ADR-0007 决策 2（Plan B）：产品舞台 = CreateForWindow 单窗口 + 本模块的 D3D11 swapchain
//! 窗口（不是 spike overlay.rs 的分层 GDI 路线）。
//!
//! 线程模型（WP3b 接线前提，本模块只保证 Send，不起线程）：
//! - 舞台窗口 + 捕获轮询共用**一个专用线程**（由 gs-sidecar 在 WP3b 起）：该线程负责
//!   [`StageWindow::pump_events`] 排空消息、[`CapturePipeline::poll_frame`](crate::capture) 取帧、
//!   [`Stage::render`] 呈现；本模块所有方法都要求在该线程串行调用。
//! - `Stage`/`StageWindow` 手工 `unsafe impl Send`：HWND 是裸句柄（windows 0.101 未标 Send），
//!   但其语义是“窗口归属线程通过消息泵驱动”——所有权整体 move 进舞台线程后无并发访问；
//!   D3D11/SwapChain 对象为 free-threaded 创建（无 SINGLETHREADED flag）。
//! - 脏标志 + 最小重呈现节奏由调用方线程驱动：stage 模块只提供 `pump_events()`/`render()`，
//!   不 sleep、不 spawn（spike 主循环 wincap.rs:651-693 的 due 判定 port 为 [`PresentScheduler`] 纯逻辑）。
//! - 决策 3：IDLE 时调用方 `stop_session` + 隐藏舞台窗口（`set_visible(false)`）——零帧率；
//!   呈现节奏 ≥100ms 仅在有会话且调用方仍在 pump 时发生。
//!
//! 标注（>1.0x 注释绘制，ADR-0007 决策 1）是 M2 范畴：本模块只呈现捕获图像帧。

use std::fmt;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::core::{s, w, Error, Interface, HSTRING, PCSTR, PCWSTR};
use windows::Win32::Foundation::{ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{ID3DBlob, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Buffer, ID3D11DepthStencilView, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader,
    ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D,
    ID3D11VertexShader, D3D11_BIND_CONSTANT_BUFFER, D3D11_COMPARISON_NEVER,
    D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_SAMPLER_DESC, D3D11_SUBRESOURCE_DATA,
    D3D11_TEXTURE2D_DESC, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DEFAULT, D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_UNSPECIFIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIFactory1, IDXGIFactory2, IDXGISwapChain1, DXGI_PRESENT,
    DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_DISCARD,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetSystemMetrics,
    LoadCursorW, PeekMessageW, RegisterClassExW, SetWindowDisplayAffinity, ShowWindow,
    TranslateMessage, CS_HREDRAW, CS_VREDRAW, IDC_ARROW, MSG, PM_REMOVE, SM_CXSCREEN, SM_CYSCREEN,
    SW_HIDE, SW_SHOWNOACTIVATE, WDA_EXCLUDEFROMCAPTURE, WM_ERASEBKGND, WM_QUIT, WNDCLASSEXW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::capture::hr_string;
use crate::view::{clamp_f, SourceRect};

/// 舞台层统一错误（决策 4；库零打印；Display 含 HR 码+消息，port capture::hr_string）。
#[derive(Debug)]
pub enum StageError {
    /// Win32/DXGI/D3D11 调用失败。
    Win(Error),
    /// 参数/调用方式不合法。
    Invalid(String),
    /// 运行时 shader 编译失败（含 D3DCompile 错误 blob 文本）。
    Shader(String),
}

impl fmt::Display for StageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StageError::Win(e) => write!(f, "win32/d3d error: {}", hr_string(e)),
            StageError::Invalid(s) => f.write_str(s),
            StageError::Shader(msg) => write!(f, "shader error: {msg}"),
        }
    }
}

impl std::error::Error for StageError {}

impl From<Error> for StageError {
    fn from(e: Error) -> Self {
        StageError::Win(e)
    }
}

pub type StageResult<T> = Result<T, StageError>;

/// spike wincap.rs:247-281 compile_shader 直译（错误转 StageError::Shader）。
pub fn compile_shader(src: &str, entry: PCSTR, target: PCSTR) -> StageResult<Vec<u8>> {
    let mut blob: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    let hr = unsafe {
        D3DCompile(
            src.as_ptr() as *const core::ffi::c_void,
            src.len(),
            PCSTR::null(),
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut blob,
            Some(&mut errors),
        )
    };
    if let Err(e) = hr {
        let msg = match errors {
            Some(b) => unsafe {
                let p = b.GetBufferPointer() as *const u8;
                let n = b.GetBufferSize();
                String::from_utf8_lossy(std::slice::from_raw_parts(p, n)).to_string()
            },
            None => hr_string(&e),
        };
        return Err(StageError::Shader(format!("shader compile failed: {msg}")));
    }
    let blob = blob
        .ok_or_else(|| StageError::Win(Error::from_hresult(windows::Win32::Foundation::E_FAIL)))?;
    Ok(unsafe {
        std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize())
            .to_vec()
    })
}

/// 全屏三角 VS（port spike wincap.rs:283-292；新增 b0 cbuffer 做源矩形采样：
/// uv = uv_rect.xy + uv_spike * uv_rect.zw，uv_rect=(x,y,w,h) 归一化）。
/// **P1 修复：移除 spike 的 `1.0 - p.y` y-flip（决策 4 偏离，OCR 三方矛盾定谳）**——
/// 证据链：① WGC staging 纹理行序 = 屏幕自上而下（本 crate copy 路径与 GDI BitBlt 目标
/// 同构）；② uv_rect() 是 top-left 原点归一化（source.top/fh）；③ 带 flip 时
/// uv_rect.y=top 采样到的却是帧底部行（id0: uv.y=1-flip… 逐点核验见 strip_tests）。
/// spike RESULTS 本就没做朝向核验（§5 注），不是 PASS 证据。
const VS_SRC: &str = r#"
cbuffer ViewParams : register(b0) {
    float4 uv_rect;
};
struct VSOut { float4 pos : SV_POSITION; float2 uv : TEXCOORD0; };
VSOut main(uint id : SV_VertexID) {
    float2 p = float2((id << 1) & 2, id & 2);
    VSOut o;
    o.uv = uv_rect.xy + p * uv_rect.zw;
    o.pos = float4(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0);
    return o;
}
"#;

/// spike PS 直译（wincap.rs:294-300）。
const PS_SRC: &str = r#"
Texture2D tex0 : register(t0);
SamplerState samp0 : register(s0);
float4 main(float4 pos : SV_POSITION, float2 uv : TEXCOORD0) : SV_TARGET {
    return tex0.Sample(samp0, uv);
}
"#;

#[cfg(test)]
mod strip_tests {
    use super::*;
    use crate::spring::Vec2;
    use crate::view::{cursor_source_rect, frame_source_rect, MonitorGeom};

    /// VS 条带映射镜像（float2 p = ((id<<1)&2, id&2)，uv = uv_rect.xy + p*uv_rect.zw，
    /// 无 flip；与 VS_SRC 文本逐字对应，改 shader 必须同步过这里）。
    fn strip_uv(id: u32) -> (f32, f32) {
        let px = ((id << 1) & 2) as f32 * 0.5;
        let py = (id & 2) as f32 * 0.5;
        (px, py)
    }

    /// 顶点 → clip y（o.pos = (p.x*2-1, 1-p.y*2)）——与 VS_SRC 同源。
    fn clip_y(id: u32) -> f32 {
        1.0 - (id & 2) as f32
    }

    /// P1 朝向契约钉：uv.y==0 的顶点必须同时是 clip y==+1（视口顶部）的顶点。
    /// spike 的 `1.0-p.y` flip 会让本断言失败（uv 底部 ↔ 屏幕顶部 = 上下颠倒）。
    #[test]
    fn strip_uv_maps_frame_top_to_screen_top() {
        for id in 0..4u32 {
            let (_u, v) = strip_uv(id);
            if v == 0.0 {
                assert!(clip_y(id) > 0.0, "id{id}: uv.y=0（帧顶行）必须在屏幕顶部");
            } else {
                assert!(clip_y(id) < 0.0, "id{id}: uv.y=1（帧底行）必须在屏幕底部");
            }
        }
        // uv_rect() 是 top-left 原点归一化：裁剪框在帧上半部 ⇔ uv.y 起点小，
        // 与 strip 无 flip 的合成语义一致（三者互洽，OCR 矛盾定谳）。
        let geom = MonitorGeom {
            x: 0,
            y: 0,
            width: 1000,
            height: 1000,
        };
        let src = cursor_source_rect(Vec2 { x: 500.0, y: 200.0 }, 2.0, 1000, 1000, &geom);
        let uv = uv_rect(&src, 1000, 1000);
        // 上偏锚点被裁到帧顶（top=200-250<0 → clamp 0）：uv.y 起点必须落在帧顶半区内
        // （含 0——被 clamp 正是无 flip 合成语义的合法结果）。
        assert!(
            (0.0..0.35).contains(&uv[1]),
            "上偏裁剪 uv.y 起点应小: {uv:?}"
        );
    }

    /// frame_source_rect：屏幕原点窗口（主显）退化为旧语义；偏移窗口做平移。
    #[test]
    fn frame_source_rect_translates_origin() {
        let c = Vec2 { x: 300.0, y: 300.0 };
        let a = frame_source_rect(c, 2.0, 800, 600, (0, 0));
        let b = frame_source_rect(Vec2 { x: 900.0, y: 600.0 }, 2.0, 800, 600, (600, 300));
        assert_eq!(a, b, "屏幕坐标平移不影响纹理内锚定结果");
        let mon = MonitorGeom {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        };
        assert!(b.inside(&mon), "窗口相对源矩形必须无黑边");
    }
}

/// 舞台窗口几何（像素，屏幕坐标）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StageRect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

/// 舞台位置：主屏全屏（决策 2 Plan B 的“单窗口舞台”终态）或显式矩形（调试/冒烟）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StagePlacement {
    PrimaryFullscreen,
    Rect(StageRect),
}

/// spike 的 viewer 尺寸规则（wincap.rs:450-454）port 为纯函数：给定源尺寸与目标宽，
/// 等比推高并 clamp 到 [h_lo, h_hi]。WP3b 决定舞台默认大小时使用；本模块不自动套用。
pub fn aspect_fit(src_w: u32, src_h: u32, target_w: u32, h_lo: u32, h_hi: u32) -> (u32, u32) {
    if src_w == 0 {
        return (target_w, h_lo);
    }
    let h =
        ((target_w as u64 * src_h as u64) / src_w as u64).clamp(h_lo as u64, h_hi as u64) as u32;
    (target_w, h)
}

/// 帧像素空间的源矩形 → shader uv_rect（归一化 x,y,w,h；越界裁进 [0,1]，退化→全帧）。
/// 纯函数，单测覆盖。退化判定与 spike view.rs clamp_f 语义一致（min>=max → min）。
pub fn uv_rect(source: &SourceRect, frame_w: u32, frame_h: u32) -> [f32; 4] {
    let fw = frame_w as f32;
    let fh = frame_h as f32;
    if fw <= 0.0 || fh <= 0.0 {
        return [0.0, 0.0, 1.0, 1.0];
    }
    let x = clamp_f(source.left / fw, 0.0, 1.0);
    let y = clamp_f(source.top / fh, 0.0, 1.0);
    let w = clamp_f(source.width() / fw, 0.0, 1.0 - x);
    let h = clamp_f(source.height() / fh, 0.0, 1.0 - y);
    if w <= 0.0 || h <= 0.0 {
        return [0.0, 0.0, 1.0, 1.0];
    }
    [x, y, w, h]
}

/// 呈现节奏调度器：port spike 主循环 wincap.rs:681-682 的 due 判定
/// `dirty.swap(false) || last_render.map_or(true, |t| t.elapsed() >= 100ms)`。
/// 调用方线程驱动（本模块不起线程）；纯逻辑，单测覆盖。
#[derive(Debug, Clone, Copy)]
pub struct PresentScheduler {
    min_interval: Duration,
    last_present: Option<Instant>,
    dirty: bool,
}

impl PresentScheduler {
    /// spike 常量：wincap.rs:682 Duration::from_millis(100)。
    pub const SPIKE_MIN_INTERVAL: Duration = Duration::from_millis(100);

    pub fn new(min_interval: Duration) -> Self {
        PresentScheduler {
            min_interval,
            last_present: None,
            dirty: false,
        }
    }

    pub fn spike_default() -> Self {
        Self::new(Self::SPIKE_MIN_INTERVAL)
    }

    /// 有新帧内容时置脏（spike 的 dirty 由 FrameArrived handler 置位；产品轮询模型里
    /// 由 poll_frame 返回 Some 后调用方置位）。
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn should_present(&self, now: Instant) -> bool {
        self.dirty
            || self.last_present.map_or(true, |t| {
                now.saturating_duration_since(t) >= self.min_interval
            })
    }

    /// 记一次呈现：清脏、更新 last（spike 的 swap(false) + last_render=now 合并）。
    pub fn note_present(&mut self, now: Instant) {
        self.dirty = false;
        self.last_present = Some(now);
    }

    pub fn min_interval(&self) -> Duration {
        self.min_interval
    }
}

/// D3D11 swapchain 舞台窗口。Drop 时 DestroyWindow（类注册进程级保留——同进程重建合法，
/// OnceLock 短路；spike 亦不 UnregisterClass）。
pub struct StageWindow {
    hwnd: HWND,
    swapchain: IDXGISwapChain1,
    rtv: ID3D11RenderTargetView,
    width: u32,
    height: u32,
    capture_excluded: bool,
}

// 见模块头线程模型注释：裸 HWND 句柄 + 单线程消息泵驱动；对象所有权整体随舞台线程移动。
unsafe impl Send for StageWindow {}

/// 舞台类只注册一次。HWND/DXGI 对象按窗口生命周期重建。
static CLASS_ONCE: OnceLock<()> = OnceLock::new();

// WNDPROC 在 windows 0.101 是 `Option<unsafe extern "system" fn(..)>`，回调本体必须
// 声明为 unsafe extern "system"（E0308 修复）。
unsafe extern "system" fn stage_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // spike viewer_wndproc（wincap.rs:164-174）：背景自绘，其余交给默认处理。
    unsafe {
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

impl StageWindow {
    /// 建 WS_EX_TOPMOST|WS_EX_NOACTIVATE|WS_EX_TOOLWINDOW + WS_POPUP 窗口（样式组合逐字
    /// 照抄 spike wincap.rs:467-482）、CreateSwapChainForHwnd（BGRA8/BufferCount1/STRETCH/
    /// DISCARD，desc 字段照抄 wincap.rs:497-511）、并尽力设置 WDA_EXCLUDEFROMCAPTURE 防自捕获
    /// （spike wincap.rs:489-492 软处理，结果由 [`Self::capture_excluded`] 暴露）。
    ///
    /// P1（OCR）：窗口创建即隐藏（不再构造期 ShowWindow）——旧实现 CreateWindowExW 后
    /// 立即 ShowWindow，若调用方在 create 与 set_visible(false) 之间失败，顶层窗口会
    /// 闪现一瞬；可见性从此只由 `set_visible` 决定（IDLE 不可见契约）。返回前窗口资源
    /// 由 HwndGuard 兜底，中途 Err 不再泄漏窗口句柄。
    pub fn create(
        device: &ID3D11Device,
        placement: StagePlacement,
        title: &str,
    ) -> StageResult<Self> {
        unsafe {
            let hinstance = GetModuleHandleW(None)?.into();
            if CLASS_ONCE.get().is_none() {
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: CS_HREDRAW | CS_VREDRAW,
                    lpfnWndProc: Some(stage_wndproc),
                    hInstance: hinstance,
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    lpszClassName: w!("GuideSenseStage"),
                    ..Default::default()
                };
                if RegisterClassExW(&wc) == 0 {
                    let last = windows::Win32::Foundation::GetLastError();
                    // 1410 = ERROR_CLASS_ALREADY_EXISTS（同进程重复注册；OnceLock 竞争路径）。
                    if last != ERROR_CLASS_ALREADY_EXISTS {
                        return Err(StageError::Win(Error::from_thread()));
                    }
                } else {
                    let _ = CLASS_ONCE.set(());
                }
            }

            let rect = match placement {
                StagePlacement::PrimaryFullscreen => StageRect {
                    x: 0,
                    y: 0,
                    w: GetSystemMetrics(SM_CXSCREEN).max(1) as u32,
                    h: GetSystemMetrics(SM_CYSCREEN).max(1) as u32,
                },
                StagePlacement::Rect(r) => r,
            };
            if rect.w == 0 || rect.h == 0 {
                return Err(StageError::Invalid(format!(
                    "stage rect has degenerate size {}x{}",
                    rect.w, rect.h
                )));
            }

            let title_h = HSTRING::from(title);
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                w!("GuideSenseStage"),
                PCWSTR::from_raw(title_h.as_ptr()),
                WS_POPUP,
                rect.x,
                rect.y,
                rect.w as i32,
                rect.h as i32,
                None,
                None,
                Some(hinstance),
                None,
            )?;
            // 创建即隐藏（WS_POPUP 默认不可见），不上屏——见方法 doc。
            // 防自捕获（ADR-0007 决策 4，spike PASS 记录 RESULTS.md §5
            // VIEWER_WDA_EXCLUDEFROMCAPTURE=ok）。个别虚拟化会话可能拒绝：不致命，置 flag。
            let capture_excluded = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_ok();
            let guard = HwndGuard(hwnd);

            let factory1: IDXGIFactory1 = CreateDXGIFactory1()?;
            let factory2: IDXGIFactory2 = factory1.cast()?;
            let sc_desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: rect.w,
                Height: rect.h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: windows::core::BOOL(0),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 1,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_UNSPECIFIED,
                Flags: 0,
            };
            let swapchain: IDXGISwapChain1 =
                factory2.CreateSwapChainForHwnd(device, hwnd, &sc_desc, None, None)?;
            let backbuffer: ID3D11Texture2D = swapchain.GetBuffer(0)?;
            let mut rtv: Option<ID3D11RenderTargetView> = None;
            device.CreateRenderTargetView(&backbuffer, None, Some(&mut rtv))?;
            let rtv = rtv.ok_or_else(|| {
                StageError::Win(Error::from_hresult(windows::Win32::Foundation::E_FAIL))
            })?;
            // 全部构建成功：窗口移交给 StageWindow::drop（那里统一 DestroyWindow）。
            std::mem::forget(guard);
            Ok(StageWindow {
                hwnd,
                swapchain,
                rtv,
                width: rect.w,
                height: rect.h,
                capture_excluded,
            })
        }
    }

    /// 可见性只由这里决定（IDLE=隐藏 / ZOOM=显示；决策 3）。
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// 裸指针形式的 HWND（P1 OCR：零 windows 依赖调用方存储/PostMessage 用，免布局桥）。
    pub fn hwnd_raw(&self) -> *mut core::ffi::c_void {
        self.hwnd.0
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// WDA_EXCLUDEFROMCAPTURE 是否已被系统接受（spike 实测 ok；失败时舞台会出现在
    /// 捕获内容里，调用方应记 degraded——hello_ack 的 degraded 列表，WP3b）。
    pub fn capture_excluded(&self) -> bool {
        self.capture_excluded
    }

    /// 决策 3 IDLE 隐藏 / ZOOM_IN 显示。返回 ShowWindow 可见性（与先前状态相关的 BOOL 转 bool）。
    pub fn set_visible(&self, visible: bool) -> bool {
        unsafe {
            ShowWindow(self.hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE }).as_bool()
        }
    }

    /// 排空本线程消息队列（舞台线程每循环调用，spike wincap.rs:652 同款；Pump 整线程队列，
    /// 因舞台线程为专用线程、队列里只有自家窗口消息——含 WP3b 的 sidecar 目标窗口）。
    /// 返回 false 表示队列里出现 WM_QUIT（spike exit_reason="wm_quit"）。
    pub fn pump_events(&self) -> bool {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return false;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            true
        }
    }
}

impl Drop for StageWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

struct SrvSlot {
    /// 采样纹理的 COM 对象指针（同纹理的接口视图指针相等；管线复用同一采集纹理，
    /// 常态下只建一次 SRV，尺寸/对象变化时重建）。
    tex_ptr: usize,
    view: ID3D11ShaderResourceView,
    src_w: u32,
    src_h: u32,
}

/// 窗口句柄 RAII（P1 OCR）：create 中途 Err 时兜底 DestroyWindow，防句柄泄漏；
/// 成功路径 mem::forget，销毁职责交 StageWindow::drop。
struct HwndGuard(HWND);

impl Drop for HwndGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

/// 舞台呈现器：shader/sampler/cbuffer + 窗口 + 调度器。render() 不含“新帧”判定——
/// 脏标志由调用方在 poll_frame 成功后 mark_dirty（产品轮询模型，spike 里是 handler 置位）。
pub struct Stage {
    window: StageWindow,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    cb: ID3D11Buffer,
    srv: Option<SrvSlot>,
    scheduler: PresentScheduler,
}

// Stage 含 HWND（非 Send）——见模块头线程模型注释：所有权整体随舞台线程移动，无并发访问。
unsafe impl Send for Stage {}

impl Stage {
    /// 在既有 D3D11 设备上建舞台（shader 运行时编译：vs_5_0/ps_5_0，spike SHADERS=ok 同款；
    /// sampler：linear + CLAMP，wincap.rs:529-543 逐字）。`min_present_interval=None` → spike
    /// 100ms 节奏。
    pub fn create(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        placement: StagePlacement,
        title: &str,
        min_present_interval: Option<Duration>,
    ) -> StageResult<Self> {
        unsafe {
            let vs_bytes = compile_shader(VS_SRC, s!("main"), s!("vs_5_0"))?;
            let ps_bytes = compile_shader(PS_SRC, s!("main"), s!("ps_5_0"))?;
            let mut vs: Option<ID3D11VertexShader> = None;
            let mut ps: Option<ID3D11PixelShader> = None;
            device.CreateVertexShader(&vs_bytes, None, Some(&mut vs))?;
            device.CreatePixelShader(&ps_bytes, None, Some(&mut ps))?;
            let vs = vs.ok_or_else(|| {
                StageError::Invalid("CreateVertexShader returned null".to_string())
            })?;
            let ps = ps.ok_or_else(|| {
                StageError::Invalid("CreatePixelShader returned null".to_string())
            })?;

            let sampler_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MipLODBias: 0.0,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                BorderColor: [0.0; 4],
                MinLOD: 0.0,
                MaxLOD: f32::MAX,
            };
            let mut sampler: Option<ID3D11SamplerState> = None;
            device.CreateSamplerState(&sampler_desc, Some(&mut sampler))?;
            let sampler = sampler.ok_or_else(|| {
                StageError::Invalid("CreateSamplerState returned null".to_string())
            })?;

            // 初始 uv_rect = 全帧（identity）。
            let init_uv: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
            let cb_desc = windows::Win32::Graphics::Direct3D11::D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<[f32; 4]>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let sub = D3D11_SUBRESOURCE_DATA {
                pSysMem: init_uv.as_ptr() as *const core::ffi::c_void,
                SysMemPitch: 0,
                SysMemSlicePitch: 0,
            };
            let mut cb: Option<ID3D11Buffer> = None;
            device.CreateBuffer(&cb_desc, Some(&sub), Some(&mut cb))?;
            let cb =
                cb.ok_or_else(|| StageError::Invalid("CreateBuffer returned null".to_string()))?;

            let window = StageWindow::create(device, placement, title)?;
            Ok(Stage {
                window,
                device: device.clone(),
                context: context.clone(),
                vs,
                ps,
                sampler,
                cb,
                srv: None,
                scheduler: PresentScheduler::new(
                    min_present_interval.unwrap_or(PresentScheduler::SPIKE_MIN_INTERVAL),
                ),
            })
        }
    }

    pub fn window(&self) -> &StageWindow {
        &self.window
    }

    pub fn scheduler(&self) -> &PresentScheduler {
        &self.scheduler
    }

    /// 释放对采样纹理的 SRV 引用（P1 OCR）：会话销毁后管线侧已释放采集纹理，
    /// SRV 若继续持有会让整张帧纹理滞留显存——IDLE 显存预算要求立即归零。
    pub fn release_frame(&mut self) {
        self.srv = None;
    }

    /// 新帧到达（poll_frame Ok(Some)）后调用；呈现时机仍受最小节奏约束。
    pub fn mark_dirty(&mut self) {
        self.scheduler.mark_dirty();
    }

    /// 节奏调度呈现：未到期 → Ok(false)（不碰 GPU）。到期 → draw+Present → Ok(true)。
    /// source 为帧像素空间源矩形（1.0x 时全帧；放大裁剪由 view::cursor_source_rect 产出，WP3b）。
    pub fn render(
        &mut self,
        frame: &ID3D11Texture2D,
        source: &SourceRect,
        now: Instant,
    ) -> StageResult<bool> {
        if !self.scheduler.should_present(now) {
            return Ok(false);
        }
        self.draw(frame, source)?;
        self.scheduler.note_present(now);
        Ok(true)
    }

    /// 无视调度强制呈现（首帧上屏/冒烟用）。
    pub fn render_forced(
        &mut self,
        frame: &ID3D11Texture2D,
        source: &SourceRect,
    ) -> StageResult<()> {
        let now = Instant::now();
        self.draw(frame, source)?;
        self.scheduler.note_present(now);
        Ok(())
    }

    fn ensure_srv(&mut self, frame: &ID3D11Texture2D) -> StageResult<()> {
        // windows 0.101 Interface::as_raw：COM 对象裸指针做纹理身份（同对象跨 clone 指针
        // 不变；换纹理对象即触发重建 srv）。
        let tex_ptr = frame.as_raw() as usize;
        if self.srv.as_ref().map(|s| s.tex_ptr) == Some(tex_ptr) {
            return Ok(());
        }
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { frame.GetDesc(&mut desc) };
        let mut view: Option<ID3D11ShaderResourceView> = None;
        unsafe {
            self.device
                .CreateShaderResourceView(frame, None, Some(&mut view))?
        };
        let view =
            view.ok_or_else(|| StageError::Invalid("CreateShaderResourceView null".to_string()))?;
        self.srv = Some(SrvSlot {
            tex_ptr,
            view,
            src_w: desc.Width,
            src_h: desc.Height,
        });
        Ok(())
    }

    fn draw(&mut self, frame: &ID3D11Texture2D, source: &SourceRect) -> StageResult<()> {
        self.ensure_srv(frame)?;
        let slot = self
            .srv
            .as_ref()
            .ok_or_else(|| StageError::Invalid("srv missing".to_string()))?;
        let uv = uv_rect(source, slot.src_w, slot.src_h);
        unsafe {
            self.context.UpdateSubresource(
                &self.cb,
                0,
                None,
                uv.as_ptr() as *const core::ffi::c_void,
                0,
                0,
            );
            let (w, h) = self.window.size();
            let vp = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: w as f32,
                Height: h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            let ctx = &self.context;
            ctx.RSSetViewports(Some(&[vp]));
            ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            ctx.OMSetRenderTargets(
                Some(&[Some(self.window.rtv.clone())]),
                None::<&ID3D11DepthStencilView>,
            );
            ctx.VSSetShader(&self.vs, None);
            ctx.VSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            ctx.PSSetShader(&self.ps, None);
            ctx.PSSetShaderResources(0, Some(&[Some(slot.view.clone())]));
            ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            ctx.Draw(4, 0);
            // spike 对 Present 失败静默（wincap.rs:334 `.ok()`）；产品上抛——设备丢失等
            // 需要 sidecar 重建舞台（决策 4“补错误处理”）。
            // 0.101 的 Present 返回 HRESULT（非 Result），手动转换。
            let hr = self.window.swapchain.Present(0, DXGI_PRESENT(0));
            if hr.is_err() {
                return Err(StageError::Win(Error::from_hresult(hr)));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // 仅测试代码用到的 windows 类型（库路径上未用，故不入模块顶部 import）。
    use crate::view::SourceRect;
    use windows::Win32::Foundation::{COLORREF, RECT};
    use windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE;

    fn sr(l: f32, t: f32, r: f32, b: f32) -> SourceRect {
        SourceRect {
            left: l,
            top: t,
            right: r,
            bottom: b,
        }
    }

    #[test]
    fn stage_types_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<StageWindow>();
        assert_send::<Stage>();
        assert_send::<PresentScheduler>();
    }

    #[test]
    fn uv_rect_identity_full_frame() {
        let u = uv_rect(&sr(0.0, 0.0, 1920.0, 1080.0), 1920, 1080);
        assert_eq!(u, [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn uv_rect_zoomed_quarter() {
        // 中央 1/4 裁剪 → (0.375, 0.375, 0.25, 0.25)
        let u = uv_rect(&sr(720.0, 405.0, 1200.0, 675.0), 1920, 1080);
        assert!((u[0] - 0.375).abs() < 1e-6);
        assert!((u[1] - 0.375).abs() < 1e-6);
        assert!((u[2] - 0.25).abs() < 1e-6);
        assert!((u[3] - 0.25).abs() < 1e-6);
    }

    #[test]
    fn uv_rect_clamps_out_of_bounds() {
        // 越界右/下：宽被裁进 [0,1]，不产生 w>1。
        let u = uv_rect(&sr(1800.0, 1000.0, 9999.0, 9999.0), 1920, 1080);
        assert!(u[0] + u[2] <= 1.0 + 1e-6, "right edge clamped: {u:?}");
        assert!(u[1] + u[3] <= 1.0 + 1e-6);
        // 负原点裁到 0。
        let u = uv_rect(&sr(-50.0, -20.0, 100.0, 100.0), 1920, 1080);
        assert_eq!((u[0], u[1]), (0.0, 0.0));
        assert!(u[2] > 0.0 && u[3] > 0.0);
    }

    #[test]
    fn uv_rect_degenerate_falls_back_to_full() {
        // 零宽高、倒置矩形、零尺寸帧 → 全帧（与 spike STRETCH 默认全帧一致）。
        assert_eq!(
            uv_rect(&sr(10.0, 10.0, 10.0, 20.0), 100, 100),
            [0.0, 0.0, 1.0, 1.0]
        );
        assert_eq!(
            uv_rect(&sr(50.0, 50.0, 10.0, 10.0), 100, 100),
            [0.0, 0.0, 1.0, 1.0]
        );
        assert_eq!(
            uv_rect(&sr(0.0, 0.0, 10.0, 10.0), 0, 0),
            [0.0, 0.0, 1.0, 1.0]
        );
    }

    #[test]
    fn scheduler_matches_spike_due_logic() {
        let t0 = Instant::now();
        let min = PresentScheduler::SPIKE_MIN_INTERVAL;
        assert_eq!(min, Duration::from_millis(100));
        let mut s = PresentScheduler::spike_default();
        // 从未呈现过 → 立即 due（spike last_render.map_or(true,…)）。
        assert!(s.should_present(t0));
        s.note_present(t0);
        // 刚呈现过、无脏 → 半程内不 due（≥100ms 最小节奏）。
        assert!(!s.should_present(t0 + min / 2));
        // 帧到达置脏 → 立即 due（spike dirty.swap）。
        s.mark_dirty();
        assert!(s.should_present(t0 + min / 2));
        // note_present 消费脏标志（swap(false) 等价）。
        s.note_present(t0 + min / 2);
        assert!(!s.should_present(t0 + min / 2));
        // 节奏到期后无脏也 due（spike 的 ≥100ms 重呈现保活）。
        assert!(s.should_present(t0 + min * 2));
        // saturating：传入早于 last 的时间不 panic。
        assert!(!s.should_present(t0));
    }

    #[test]
    fn aspect_fit_ports_spike_viewer_sizing() {
        // spike: vw=640, vh=(vw*h/w).clamp(120,720) → 1920x1080 → 640x360。
        assert_eq!(aspect_fit(1920, 1080, 640, 120, 720), (640, 360));
        // 极端竖屏：1080x1920 → 640*1920/1080≈1137 → clamp 720。
        assert_eq!(aspect_fit(1080, 1920, 640, 120, 720), (640, 720));
        // 极小：1920x120 → 40 → clamp 120。
        assert_eq!(aspect_fit(1920, 120, 640, 120, 720), (640, 120));
        // 零宽防御。
        assert_eq!(aspect_fit(0, 100, 640, 120, 720), (640, 120));
    }

    #[test]
    fn cbuffer_uv_is_vec4_layout() {
        // shader cbuffer ViewParams{float4 uv_rect} 的 CPU 侧布局必须是 16B/对齐 4×f32。
        assert_eq!(std::mem::size_of::<[f32; 4]>(), 16);
    }

    // ---- #[ignore] 真实冒烟：捕获→舞台全链（port spike wincap 的被摄窗口与判据）----

    thread_local! {
        /// 目标窗口 WM_TIMER 帧计数（spike wincap.rs TargetState.counter 等价，单线程测试内安全）。
        static TARGET: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }

    unsafe extern "system" fn target_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        use windows::Win32::Graphics::Gdi::{
            BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect,
            ValidateRect, PAINTSTRUCT,
        };
        use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, WM_PAINT, WM_TIMER};
        // RGB 宏在 windows 0.101 未导出；spike wincap.rs 同款本地 rgb8（COLORREF B?R|G<<8|B<<16 是 GDI 侧 RGB 序）。
        fn rgb8(r: u32, g: u32, b: u32) -> COLORREF {
            COLORREF(r | (g << 8) | (b << 16))
        }
        unsafe {
            match msg {
                WM_TIMER => {
                    TARGET.with(|t| t.set(t.get().wrapping_add(1)));
                    let _ = InvalidateRect(Some(hwnd), None, true);
                    LRESULT(0)
                }
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    let hdc = BeginPaint(hwnd, &mut ps);
                    let mut cr = RECT::default();
                    let _ = GetClientRect(hwnd, &mut cr);
                    let c = TARGET.get();
                    // 背景色编码计数器（spike rgb(c&0xFF,(c*7)&0xFF,(c*13)&0xFF) 同款 R 通道判据）。
                    let bg = CreateSolidBrush(rgb8(
                        c & 0xFF,
                        c.wrapping_mul(7) & 0xFF,
                        c.wrapping_mul(13) & 0xFF,
                    ));
                    FillRect(hdc, &cr, bg);
                    let _ = DeleteObject(bg.into());
                    // 移动亮条（保证整帧 memcmp 也在变）。
                    let span = (cr.right - 96).max(1);
                    let x = 12 + (c.wrapping_mul(11) % span as u32) as i32;
                    let bar = RECT {
                        left: x,
                        top: cr.bottom / 2,
                        right: x + 72,
                        bottom: cr.bottom / 2 + 40,
                    };
                    let hot = CreateSolidBrush(rgb8(255, 176, 32));
                    FillRect(hdc, &bar, hot);
                    let _ = DeleteObject(hot.into());
                    let _ = ValidateRect(Some(hwnd), None);
                    let _ = EndPaint(hwnd, &ps);
                    LRESULT(0)
                }
                WM_ERASEBKGND => LRESULT(1),
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
    }

    /// 排空消息 `budget` 毫秒（舞台/目标共用一个专用线程的假设，此处即测试线程本身）。
    fn pump_for(ms: u64) {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            pump_once(2);
        }
    }

    fn pump_once(sleep_ms: u64) {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(Duration::from_millis(sleep_ms));
    }

    /// 会话重启回归（dev 侧 E_FAIL 刷屏排查，2026-12-29）：同管线连续
    /// start_session→首帧→stop_session ×3，验证决策 3 单会话生命周期的
    /// 可重入性。失败=库内 bug（池占位/Close 回滚路径）；通过=dev 刷屏为
    /// 环境因素（前台窗口不可捕获等），舞台线程须退避而非硬重试。
    /// solo 命令：`cargo test --manifest-path native/Cargo.toml -p gs-win --lib -- --ignored restart_smoke --nocapture`
    #[test]
    #[ignore = "真实 GPU/桌面冒烟：需交互会话、无锁屏；判据与 solo 命令见函数文档"]
    fn restart_smoke_session_cycle() {
        use crate::capture::{CaptureItem, CapturePipeline, SessionOptions};
        let _ = crate::dpi::set_process_dpi_aware_pm_v2();
        let hinstance = unsafe { GetModuleHandleW(None) }.unwrap().into();
        let class_name = w!("GuideSenseSmokeTarget");
        unsafe {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(target_proc),
                hInstance: hinstance,
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc); // 同进程重复注册返回 0，容忍
        }
        let target = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class_name,
                w!("GuideSense Restart Smoke"),
                WS_POPUP,
                60,
                60,
                480,
                270,
                None,
                None,
                Some(hinstance),
                None,
            )
        }
        .expect("create restart smoke target");
        unsafe {
            let _ = ShowWindow(target, SW_SHOWNOACTIVATE);
            let _ = windows::Win32::Graphics::Gdi::UpdateWindow(target);
        }
        pump_for(300);
        let item = CaptureItem::create_for_window(target).expect("create_for_window");
        let mut pipe = CapturePipeline::open(
            Some(item.size()),
            2,
            windows::Graphics::DirectX::DirectXPixelFormat::B8G8R8A8UIntNormalized,
        )
        .expect("pipeline open");
        for round in 1..=3 {
            let t0 = Instant::now();
            let res = pipe.start_session(&item, &SessionOptions::default());
            match res {
                Ok((w, h)) => println!("restart round {round}: start ok {w}x{h}"),
                Err(e) => panic!("restart round {round}: start_session 失败: {e:?}"),
            }
            // 首帧预算放宽到 500ms：本测试判可重入性，不重判预算（预算归 stage_e2e）。
            let mut got = false;
            while t0.elapsed() < std::time::Duration::from_millis(500) {
                if pipe.poll_frame().unwrap().is_some() {
                    got = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            assert!(got, "restart round {round}: 500ms 内无帧");
            pipe.stop_session().expect("stop_session");
            assert!(
                pipe.poll_frame().unwrap().is_none(),
                "restart round {round}: stop 后仍有帧（应 IDLE）"
            );
            println!(
                "restart round {round}: 首帧+停止 ok（{:.1}ms）",
                t0.elapsed().as_secs_f64() * 1000.0
            );
            std::thread::sleep(std::time::Duration::from_millis(80));
        }
        unsafe {
            let _ = DestroyWindow(target);
        }
    }

    /// 真实帧冒烟（需交互式桌面 + 硬件 D3D11；CI/headless 跳过）。
    ///
    /// 判据（对齐 spikes/stage0/RESULTS.md wincap 段，见 WP3a 报告）：
    /// 1. 自建 480×270 GDI 动画窗口 → `CaptureItem::create_for_window` 尺寸 == (480,270)；
    /// 2. `CapturePipeline::open` + `start_session` 后首帧 ≤150ms（决策 3 预算；spike 实测 17.9ms）；
    /// 3. ≥30 帧；各帧尺寸一致且 == item 尺寸；帧间隔 stats 打印（spike avg≈26.7ms）；
    /// 4. 像素变化：(4,4) 背景 R 通道（计数器低 8 位）出现 ≥2 个不同值，且整帧 buffer 前后不同；
    /// 5. 舞台：`Stage::render` 至少 1 次到期呈现；`capture_excluded()`==true；
    ///    对舞台强制呈现纯品红帧后，另开管线做主屏监视器捕获——采样舞台中心像素，
    ///    多帧均不得为品红（WDA_EXCLUDEFROMCAPTURE 生效⇒捕获看不到舞台内容）；
    ///    `create_for_window(stage_hwnd)` 的结果为日志性断言（系统对排除窗口的
    ///    CreateForWindow 行为无文档承诺，以像素断言为准）；
    /// 6. 收尾：stop_session 后 poll_frame==None（IDLE 零帧率）；窗口销毁无残留（spike
    ///    FRAME_RESIDUAL_WINDOW=false 同款）。
    ///
    /// solo 命令（计时打印走测试 stdout；勿与全库并发跑，独占桌面更稳）：
    /// `cargo test --manifest-path native/Cargo.toml -p gs-win --lib -- --ignored stage_smoke --nocapture`
    #[test]
    #[ignore = "真实 GPU/桌面捕获冒烟：需交互会话；判据与 solo 命令见函数文档"]
    fn stage_smoke_real_frames() {
        use crate::capture::{
            interval_stats, primary_monitor, CaptureItem, CapturePipeline, FrameInfo,
            SessionOptions,
        };
        // DPI：spike 以 DPI 感知进程实测 item=480x270；非感知进程在 125% 缩放下 WGC 会给出
        // 虚拟化后的 600x338（本冒烟首次运行实测）。先置 Per-Monitor v2，让后续所有几何
        // （CreateWindow 尺寸、SM_CXSCREEN、舞台摆放、监视器中心采样）都是物理像素，判据
        // 才能与 spike RESULTS §5 对齐。进程已是感知态时此调用失败但无害。
        let _ = crate::dpi::set_process_dpi_aware_pm_v2();
        use windows::Win32::Graphics::Direct3D11::D3D11_BIND_SHADER_RESOURCE;
        use windows::Win32::UI::WindowsAndMessaging::{IsWindow, KillTimer, SetTimer};

        let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        assert!(
            sw >= 800 && sh >= 600,
            "冒烟需要 ≥800×600 桌面，当前 {sw}x{sh}"
        );

        // --- 1) 被摄目标窗口（port spike wincap.rs 目标窗口，测完销毁） ---
        let hinstance = unsafe { GetModuleHandleW(None) }.unwrap().into();
        let class_name = w!("GuideSenseSmokeTarget");
        unsafe {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(target_proc),
                hInstance: hinstance,
                lpszClassName: class_name,
                ..Default::default()
            };
            let atom = RegisterClassExW(&wc);
            if atom == 0 {
                // 同进程重跑（--nocapture 多次/其它测试先注册）才走到；与 base create() 同款容忍。
                let last = windows::Win32::Foundation::GetLastError();
                assert_eq!(
                    last, ERROR_CLASS_ALREADY_EXISTS,
                    "register smoke target class"
                );
            }
        }
        let target = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class_name,
                w!("GuideSense Smoke Target"),
                WS_POPUP,
                40,
                40,
                480,
                270,
                None,
                None,
                Some(hinstance),
                None,
            )
        }
        .expect("create smoke target window");
        unsafe {
            let _ = ShowWindow(target, SW_SHOWNOACTIVATE);
            let _ = windows::Win32::Graphics::Gdi::UpdateWindow(target);
            assert_ne!(SetTimer(Some(target), 1, 16, None), 0, "SetTimer failed");
        }
        // 预热让 WM_TIMER/WM_PAINT 至少转一圈（spike 同款 warm-up）。
        pump_for(300);

        // --- 2) CreateForWindow + 管线 open（决策 3：设备/池先建，无会话） ---
        let item = CaptureItem::create_for_window(target).expect("create_for_window");
        assert_eq!(
            item.size(),
            (480, 270),
            "spike 实测同为 480x270（未 DPI 感知进程）"
        );
        let mut pipeline = CapturePipeline::open(
            Some(item.size()),
            2,
            windows::Graphics::DirectX::DirectXPixelFormat::B8G8R8A8UIntNormalized,
        )
        .expect("pipeline open");
        assert!(!pipeline.has_session(), "open 不得建会话（决策 3）");

        // --- 3) 会话 + 首帧预算 ---
        let t0 = Instant::now();
        pipeline
            .start_session(&item, &SessionOptions::default())
            .expect("start_session");
        let tex = pipeline.frame_texture().expect("capture texture").clone();
        let full = SourceRect {
            left: 0.0,
            top: 0.0,
            right: item.size().0 as f32,
            bottom: item.size().1 as f32,
        };

        let mut first_frame_ms = f64::MAX;
        let mut frames: Vec<FrameInfo> = Vec::new();
        let mut distinct_r: std::collections::HashSet<u8> = Default::default();
        let mut bgra_first: Option<Vec<u8>> = None;
        let mut bgra_last: Option<Vec<u8>> = None;
        let deadline = Instant::now() + Duration::from_millis(5000);
        while (frames.len() < 30 || distinct_r.len() < 2) && Instant::now() < deadline {
            pump_once(0);
            match pipeline.poll_frame().expect("poll_frame") {
                Some(fi) => {
                    if frames.is_empty() {
                        first_frame_ms = t0.elapsed().as_secs_f64() * 1e3;
                    }
                    frames.push(fi);
                    let (w, h, bgra) = pipeline
                        .copy_frame_to_bgra()
                        .expect("copy_frame_to_bgra")
                        .expect("tex present");
                    assert_eq!((w, h), item.size());
                    // packed B8G8R8A8：(4,4) 像素 R 通道 = 偏移 (4*w+4)*4 + 2。
                    distinct_r.insert(bgra[(4 * w as usize + 4) * 4 + 2]);
                    if bgra_first.is_none() {
                        bgra_first = Some(bgra.clone());
                    }
                    bgra_last = Some(bgra);
                }
                None => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        assert!(
            first_frame_ms <= 150.0,
            "首按→首帧超预算: {first_frame_ms:.1}ms > 150ms（spike 实测 17.9ms）"
        );
        assert!(
            frames.len() >= 30,
            "5s 内仅收到 {} 帧（spike ~40fps）",
            frames.len()
        );
        assert!(distinct_r.len() >= 2, "(4,4) R 通道无变化: {distinct_r:?}");
        assert_ne!(
            bgra_first.as_ref().unwrap(),
            bgra_last.as_ref().unwrap(),
            "整帧内容前后完全相同"
        );

        let intervals: Vec<f64> = frames
            .windows(2)
            .map(|w| (w[1].at - w[0].at).as_secs_f64() * 1e3)
            .collect();
        let copy_us: Vec<f64> = frames.iter().map(|f| f.copied_us).collect();
        println!("FIRST_FRAME_MS={first_frame_ms:.2}");
        println!("FRAME_INTERVAL stats={:?}", interval_stats(&intervals));
        println!("COPY stats={:?}", interval_stats(&copy_us));

        // --- 4) 舞台呈现 ---
        let mut stage = Stage::create(
            &pipeline.device().device,
            &pipeline.device().context,
            StagePlacement::Rect(StageRect {
                x: (sw - 640) / 2,
                y: (sh - 360) / 2,
                w: 640,
                h: 360,
            }),
            "GuideSense Stage Smoke",
            None,
        )
        .expect("stage create");
        assert!(
            stage.window().capture_excluded(),
            "WDA_EXCLUDEFROMCAPTURE 被系统拒绝——防自捕获失效，记录为 degraded"
        );
        // P1：create 不再自动上屏（构造期 ShowWindow 已移除）——冒烟显式点亮。
        stage.window().set_visible(true);
        let mut presented = 0usize;
        for _ in 0..40 {
            pump_once(0);
            if let Some(fi) = pipeline.poll_frame().expect("poll") {
                stage.mark_dirty();
                let _ = fi;
            }
            if stage.render(&tex, &full, Instant::now()).expect("render") {
                presented += 1;
            }
            if presented >= 3 {
                break;
            }
        }
        assert!(presented >= 1, "40 轮泵送内舞台一次都没到期呈现");
        println!("STAGE_PRESENTED={presented}");

        // 新会话下 stage_wnd 的 srv 槽会绑到 capture tex——先把目标画面呈现一帧，
        // 随后切纯品红纹理做 WDA 像素断言。
        let magenta_tex = {
            let (mw, mh) = (640u32, 360u32);
            // B8G8R8A8：B=255,G=0,R=255,A=255 → 品红。
            let mut data = vec![0u8; (mw * mh * 4) as usize];
            for px in data.chunks_mut(4) {
                px.copy_from_slice(&[0xFF, 0x00, 0xFF, 0xFF]);
            }
            let desc = D3D11_TEXTURE2D_DESC {
                Width: mw,
                Height: mh,
                MipLevels: 1,
                ArraySize: 1,
                Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let sub = D3D11_SUBRESOURCE_DATA {
                pSysMem: data.as_ptr() as *const core::ffi::c_void,
                SysMemPitch: mw * 4,
                SysMemSlicePitch: 0,
            };
            let mut tex: Option<ID3D11Texture2D> = None;
            unsafe {
                pipeline
                    .device()
                    .device
                    .CreateTexture2D(&desc, Some(&sub), Some(&mut tex))
            }
            .expect("magenta tex");
            tex.unwrap()
        };
        stage
            .render_forced(
                &magenta_tex,
                &SourceRect {
                    left: 0.0,
                    top: 0.0,
                    right: 640.0,
                    bottom: 360.0,
                },
            )
            .expect("present magenta");
        pump_for(120);

        // 日志性断言：WDA 排除窗口上 CreateForWindow 的系统行为无文档承诺，只记录。
        match CaptureItem::create_for_window(stage.window().hwnd()) {
            Ok(ci) => println!(
                "WDA_PROBE create_for_window(stage) = Ok size={:?}",
                ci.size()
            ),
            Err(e) => println!("WDA_PROBE create_for_window(stage) = Err {e}"),
        }

        // 硬断言（像素级）：监视器捕获里舞台中心不得是品红。
        let mon_item = CaptureItem::create_for_monitor(primary_monitor()).expect("monitor item");
        let mut mon = CapturePipeline::open(
            Some(mon_item.size()),
            2,
            windows::Graphics::DirectX::DirectXPixelFormat::B8G8R8A8UIntNormalized,
        )
        .expect("monitor pipeline");
        mon.start_session(&mon_item, &SessionOptions::default())
            .expect("monitor start_session");
        let (mw, mh) = mon_item.size();
        let (cx, cy) = ((mw / 2) as usize, (mh / 2) as usize);
        let mut magenta_seen = 0usize;
        let mut mon_frames = 0usize;
        let mon_deadline = Instant::now() + Duration::from_millis(1500);
        while mon_frames < 4 && Instant::now() < mon_deadline {
            pump_once(1);
            if mon.poll_frame().expect("mon poll").is_some() {
                let (_, _, bgra) = mon
                    .copy_frame_to_bgra()
                    .expect("mon bgra")
                    .expect("mon tex");
                let px = &bgra[(cy * mw as usize + cx) * 4..][..4];
                let is_magenta = px[0] == 0xFF && px[1] == 0x00 && px[2] == 0xFF;
                if is_magenta {
                    magenta_seen += 1;
                }
                mon_frames += 1;
            }
        }
        assert_eq!(
            magenta_seen, 0,
            "监视器捕获里舞台中心出现品红 {magenta_seen}/{mon_frames} 帧——WDA_EXCLUDEFROMCAPTURE 防自捕获失效"
        );
        println!("WDA_PIXEL_CHECK ok（{mon_frames} 帧监视器采样均无舞台品红）");
        // --- 4c) 朝向核验（P1 OCR，y-flip 移除的回归钉）：WDA_EXCLUDEFROMCAPTURE 不拦
        // DWM 合成自身的像素写入（只拦他方截图 API），故可直接 Map 自绘的舞台后缓冲。
        // 二色纹理 + identity uv：上半帧=红、下半帧=绿；旧 `1.0-p.y` flip 若复发，
        // 画面上下互换，本断言即红。
        {
            use windows::Win32::Graphics::Direct3D11::{
                D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_MAPPED_SUBRESOURCE,
                D3D11_MAP_READ, D3D11_USAGE_DEFAULT,
            };
            let (tw, th) = (64u32, 64u32);
            let mut td = D3D11_TEXTURE2D_DESC::default();
            td.Width = tw;
            td.Height = th;
            td.MipLevels = 1;
            td.ArraySize = 1;
            // R8G8B8A8（非 BGRA）：D3D11 不允许 B8G8R8A8 作 RT；且该格式必须
            // DEFAULT usage + UpdateSubresource 灌数据（DYNAMIC+RT 组合被拒 E_INVALIDARG）。
            td.Format = windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM;
            td.SampleDesc.Count = 1;
            td.Usage = D3D11_USAGE_DEFAULT;
            td.CPUAccessFlags = 0;
            td.BindFlags = (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32;
            let dev = pipeline.device();
            // SAFETY（整块）: windows 0.101 的 D3D COM 方法均为 unsafe fn；裸指针读写
            // 限 Map 返回的合法映射区（行序 y<th、列序 x<tw，RowPitch≥Width×4）。
            let (top_px, bot_px) = unsafe {
                // 上半帧红（RGBA 255,0,0）、下半帧绿——PS 直通采样，与舞台 backbuffer
                // 的 BGRA 字节序在采样断言处换算。
                let mut px = vec![0u8; (tw * th * 4) as usize];
                for (i, c) in px.chunks_mut(4).enumerate() {
                    let y = i as u32 / tw;
                    c.copy_from_slice(if y < th / 2 {
                        &[255, 0, 0, 255]
                    } else {
                        &[0, 255, 0, 255]
                    });
                }
                let sd = windows::Win32::Graphics::Direct3D11::D3D11_SUBRESOURCE_DATA {
                    pSysMem: px.as_ptr() as *const _,
                    SysMemPitch: tw * 4,
                    SysMemSlicePitch: 0,
                };
                let mut tex: Option<ID3D11Texture2D> = None;
                dev.device
                    .CreateTexture2D(&td, Some(&sd), Some(&mut tex))
                    .expect("朝向用纹理创建");
                let tex = tex.unwrap();
                let full0 = SourceRect {
                    left: 0.0,
                    top: 0.0,
                    right: tw as f32,
                    bottom: th as f32,
                };
                stage.draw(&tex, &full0).expect("朝向帧绘制");
                dev.context.Flush();
                let rtex: ID3D11Texture2D =
                    stage.window.swapchain.GetBuffer(0).expect("后缓冲获取");
                let (bw, bh) = (stage.window.width, stage.window.height);
                // backbuffer 不可直接 Map(READ)：拷 STAGING 副本再读。
                // 维度与格式必须跟随 backbuffer 本体（GetDesc），只改 Usage/Bind/CPU flags。
                let mut sdesc = D3D11_TEXTURE2D_DESC::default();
                rtex.GetDesc(&mut sdesc);
                sdesc.Usage = windows::Win32::Graphics::Direct3D11::D3D11_USAGE_STAGING;
                sdesc.BindFlags = 0;
                sdesc.CPUAccessFlags =
                    windows::Win32::Graphics::Direct3D11::D3D11_CPU_ACCESS_READ.0 as u32;
                let mut staging: Option<ID3D11Texture2D> = None;
                dev.device
                    .CreateTexture2D(&sdesc, None, Some(&mut staging))
                    .expect("staging 副本创建");
                let staging = staging.unwrap();
                dev.context.CopyResource(&staging, &rtex);
                let mut m2 = D3D11_MAPPED_SUBRESOURCE::default();
                dev.context
                    .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut m2))
                    .expect("后缓冲映射");
                let cxp = bw / 2;
                let sample = |ix: u32, iy: u32| -> [u8; 3] {
                    let p = m2.pData as *const u8;
                    let o = iy as usize * m2.RowPitch as usize + ix as usize * 4;
                    [*p.add(o), *p.add(o + 1), *p.add(o + 2)]
                };
                let top_px = sample(cxp, 4);
                let bot_px = sample(cxp, bh.saturating_sub(5));
                dev.context.Unmap(&staging, 0);
                (top_px, bot_px)
            };
            assert!(
                // backbuffer BGRA 字节序：红=byte2、绿=byte1。帧顶应红、帧底应绿；
                // 若 flip 复发则互换（帧顶变绿）。
                top_px[2] > 200 && top_px[1] < 60 && bot_px[1] > 200 && bot_px[2] < 60,
                "朝向核验失败：帧顶采样应红 {top_px:?}、帧底应绿 {bot_px:?}——上下互换即 flip 复发"
            );
            println!("ORIENTATION_CHECK ok（帧顶→屏顶，无 flip）");
        }
        mon.stop_session().expect("mon stop");
        drop(mon);

        // --- 5) 收尾：IDLE 语义 + 无残留窗口 ---
        pipeline.stop_session().expect("stop_session");
        assert!(!pipeline.has_session());
        assert!(pipeline.frame_texture().is_none(), "stop 后采集纹理应释放");
        assert!(
            pipeline.poll_frame().expect("poll after stop").is_none(),
            "IDLE 必须零帧"
        );
        unsafe {
            let _ = KillTimer(Some(target), 1);
            let _ = DestroyWindow(target);
            assert!(
                !IsWindow(Some(target)).as_bool(),
                "目标窗口残留（spike RESIDUAL_WINDOW=false 同款判据）"
            );
        }
        let stage_hwnd = stage.window().hwnd();
        drop(stage);
        unsafe {
            assert!(!IsWindow(Some(stage_hwnd)).as_bool(), "舞台窗口残留");
        }
        drop(pipeline);
        println!(
            "SMOKE PASS frames={} first_ms={first_frame_ms:.2} presented={presented}",
            frames.len()
        );
    }
}
