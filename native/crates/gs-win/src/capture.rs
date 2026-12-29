//! WGC/DXGI 捕获管线（迁移自 spikes/stage0/src/{util,capture}.rs；ADR-0007 决策 2/3/4，M1.5 WP3a）。
//!
//! 生命周期映射（决策 3），对应类型方法：
//! - [`CapturePipeline::open`] —— 会话开启时建：D3D11 设备/上下文、WinRT 设备桥、FreeThreaded
//!   帧池（占位尺寸，常驻）。**不建会话**，ZOOM_IN 预算只覆盖“建会话+首帧”。
//! - [`CapturePipeline::probe`] —— 能力探测（供 hello_ack.capabilities.capture）：设备创建 +
//!   一次 CreateForWindow，返回 [`CaptureProbe`]。不建帧池、不建会话——返回类型不持有任何
//!   管线句柄，纯性由类型层面保证（见 `probe` 文档与单测 `probe_is_pure_by_type`）。
//! - [`CapturePipeline::start_session`] —— ZOOM_IN：帧池 Recreate 到 item 实际尺寸、
//!   CreateCaptureSession、StartCapture、建采集纹理（DEFAULT+BIND_SHADER_RESOURCE，供舞台呈现）。
//! - [`CapturePipeline::stop_session`] —— IDLE：关闭会话、释放采集纹理、帧池缩到占位尺寸
//!   （释放帧缓冲，决策 3“销毁会话释放池缓冲、保留设备”）。
//!
//! 取帧模型：**轮询式** [`CapturePipeline::poll_frame`]，由舞台专用线程驱动（WP3b 在 sidecar 起）。
//! 与 spike 的 TypedEventHandler(FrameArrived)+TryGetNextFrame 循环等价（spikes/stage0/src/
//! wincap.rs:614-642 handler 收到到达事件后仍只是调 TryGetNextFrame 取帧）；轮询模式省掉了
//! handler 闭包生命周期与跨线程 SendSync 的复杂度，空闲语义不变（无帧→Ok(None)）。
//! 实测判据（spikes/stage0/RESULTS.md §5）：FIRST_FRAME_MS≈17.9ms ≤ 150ms 预算。
//!
//! 与 spike 的行为差异（决策 4 允许项）：
//! - 去 exit/CLI/println：本模块零打印；
//! - 事件驱动→轮询（见上）；错误不再一律吞掉——`TryGetNextFrame` 仅在“无帧” HRESULT 时返回
//!   Ok(None)，其余错误上抛，让调用方能区分“暂时没帧”与“会话已死”；
//! - 单线程模型：spike 用 Mutex<Shared> 跨 handler/渲染线程共享采集纹理，产品里舞台+捕获共用
//!   一个线程（stage 模块线程模型注释），无锁；
//! - write_bmp 不迁（spike 取证专用）；surface_to_bgra 保留（track/量测读回用）。

use std::cell::Cell;
use std::fmt;
use std::time::Instant;

use windows::core::{factory, Error, Interface, HRESULT};
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::{IDirect3DDevice, IDirect3DSurface};
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{E_FAIL, HWND, POINT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIDevice, IDXGIFactory1, DXGI_ERROR_WAIT_TIMEOUT,
};
use windows::Win32::Graphics::Gdi::{MonitorFromPoint, HMONITOR, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

/// windows 0.101 的 Win32::Foundation 未导出 E_TIMEOUT；此处按
/// HRESULT_FROM_WIN32(ERROR_TIMEOUT=1460) 定义（WinRT 文档规定 TryGetNextFrame
/// 无帧时返回 E_TIMEOUT）。
const E_TIMEOUT: HRESULT = HRESULT(0x8007_05B4_u32 as i32);

/// 帧池 stop_session 后收缩到的占位尺寸（决策 3：IDLE 释放帧缓冲、保留池对象）。
/// 16×16 是 WGC 允许的最小正尺寸的安全放大值；下次 start_session 会 Recreate 回实际尺寸。
const POOL_PLACEHOLDER_W: i32 = 16;
const POOL_PLACEHOLDER_H: i32 = 16;

/// spike util::hr_string 直译：`0x{:08X} 消息`。stage.rs 共用。
pub(crate) fn hr_string(e: &Error) -> String {
    format!("0x{:08X} {}", e.code().0 as u32, e.message())
}

/// 捕获层统一错误（决策 4：补错误处理；库零打印）。Display 含 HR 码+消息。
#[derive(Debug)]
pub enum CaptureError {
    /// Win32/WinRT 调用失败（HRESULT + 消息）。
    Win(Error),
    /// 调用方式/参数不合法（未走到系统 API，或系统层面本可成功）。
    Invalid(String),
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CaptureError::Win(e) => write!(f, "win32/winrt error: {}", hr_string(e)),
            CaptureError::Invalid(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for CaptureError {}

impl From<Error> for CaptureError {
    fn from(e: Error) -> Self {
        CaptureError::Win(e)
    }
}

pub type CaptureResult<T> = Result<T, CaptureError>;

/// 固定 B8G8R8A8 格式的 `open` 便捷入口（OCR @61：sidecar 侧此前靠 transmute 布局桥构造
/// DirectXPixelFormat；桥收进本 crate 后，布局假设在 windows 类型可命名处直接消灭）。
pub fn open_bgra_pipeline(
    size_hint: Option<(u32, u32)>,
    buffers: u32,
) -> CaptureResult<CapturePipeline> {
    CapturePipeline::open(
        size_hint,
        buffers,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
    )
}

/// “暂无帧”HRESULT：windows 0.101 的 TryGetNextFrame 在帧池当下无帧时不是报超时——
/// 实测（stage_smoke 冒烟）返回 `Err(S_OK 0x00000000)`（out 参数为 null 的生成绑定行为），
/// 文档语义上 E_TIMEOUT/DXGI_ERROR_WAIT_TIMEOUT 也可能出现，一并容忍；
/// 其余 HRESULT 视为真错误。与 spike `Err(_)=>return` 静默分支等价，纯函数，单测覆盖。
pub fn is_no_frame_error(code: HRESULT) -> bool {
    code.0 == 0 || code == E_TIMEOUT || code == DXGI_ERROR_WAIT_TIMEOUT
}

/// 让未标 Send 的 WinRT 包装（IDirect3DDevice 等）满足管线的 Send 要求。
/// 仅用于不带 D3D11_CREATE_DEVICE_SINGLETHREADED 创建的对象（free-threaded，跨线程
/// marshal 本身安全）；产品用法里所有实际调用都被舞台专用线程串行化（见 stage.rs
/// 线程模型注释），移植自 spike util::SendSync。
///
/// 收窄 pub(crate)（OCR @117）：Send+Sync 的 launder 前提是「包装不引入跨线程共享态」，
/// 而设备上下文并非无状态——不把逃生口暴露给下游 crate；内部使用点已逐一审计。
pub(crate) struct SendSync<T>(pub(crate) T);
unsafe impl<T> Send for SendSync<T> {}
unsafe impl<T> Sync for SendSync<T> {}
impl<T> std::ops::Deref for SendSync<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

// 本线程是否已请求过 COM/WinRT 初始化。WinRT 激活工厂（GraphicsCaptureItem 的
// IGraphicsCaptureItemInterop 等）要求调用线程先 RoInitialize/CoInitializeEx
// （spikes/stage0/src/main.rs 即先 CoInitializeEx(COINIT_MULTITHREADED)）。
thread_local! {
    static COM_INIT_REQUESTED: Cell<bool> = const { Cell::new(false) };
}

/// 每线程幂等地确保 COM 已按 MTA 初始化；已按 STA 初始化（RPC_E_CHANGED_MODE）时
/// 沿用现状。不做 CoUninitialize——这些线程是进程生命周期内的专用线程（WP3b）。
fn ensure_com() {
    if COM_INIT_REQUESTED.with(|c| c.replace(true)) {
        return;
    }
    // 返回值有意忽略：S_FALSE（已初始化）与 RPC_E_CHANGED_MODE 都可继续。
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

/// D3D11 设备 + WinRT 设备桥（port spikes/stage0/src/util.rs RtGraphics/create_rt_graphics）。
pub struct GraphicsDevice {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    /// WinRT IDirect3DDevice 未标 Send（内部是 free-threaded DXGI 设备的包装），用 SendSync。
    pub(crate) rt_device: SendSync<IDirect3DDevice>,
}

impl GraphicsDevice {
    /// `adapter_index=None` 走默认硬件适配器；Some(i) 用 EnumAdapters1(i)（与 spike 相同）。
    pub fn create(adapter_index: Option<u32>) -> CaptureResult<Self> {
        ensure_com();
        unsafe {
            let levels = [
                D3D_FEATURE_LEVEL_11_0,
                D3D_FEATURE_LEVEL_10_1,
                D3D_FEATURE_LEVEL_10_0,
            ];
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            let adapter: Option<windows::Win32::Graphics::Dxgi::IDXGIAdapter> = match adapter_index
            {
                Some(i) => Some(factory.EnumAdapters1(i)?.cast()?),
                None => None,
            };
            let driver_type = if adapter.is_some() {
                D3D_DRIVER_TYPE_UNKNOWN
            } else {
                D3D_DRIVER_TYPE_HARDWARE
            };
            D3D11CreateDevice(
                adapter.as_ref(),
                driver_type,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let device = device.ok_or_else(|| CaptureError::Win(Error::from_hresult(E_FAIL)))?;
            let context = context.ok_or_else(|| CaptureError::Win(Error::from_hresult(E_FAIL)))?;
            let dxgi: IDXGIDevice = device.cast()?;
            let inspectable = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?;
            let rt_device: IDirect3DDevice = inspectable.cast()?;
            Ok(GraphicsDevice {
                device,
                context,
                rt_device: SendSync(rt_device),
            })
        }
    }
}

/// 主显示器句柄（port spikes/stage0/src/capture.rs primary_monitor）。
pub fn primary_monitor() -> HMONITOR {
    unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) }
}

/// 捕获项：CreateForMonitor / CreateForWindow 两条路线（ADR-0007 决策 2 产品主路是
/// CreateForWindow；monitor 路线保留给冒烟测试里的 WDA 排除断言与调试量测）。
pub struct CaptureItem {
    raw: GraphicsCaptureItem,
    width: u32,
    height: u32,
}

impl CaptureItem {
    fn from_item(item: GraphicsCaptureItem) -> CaptureResult<Self> {
        let size = item.Size()?;
        // spike wincap.rs:445 用 size<=0 判 E_FAIL；产品转为可诊断的 Invalid。
        if size.Width <= 0 || size.Height <= 0 {
            return Err(CaptureError::Invalid(format!(
                "capture item has degenerate size {}x{}",
                size.Width, size.Height
            )));
        }
        Ok(CaptureItem {
            raw: item,
            width: size.Width as u32,
            height: size.Height as u32,
        })
    }

    pub fn create_for_monitor(hmon: HMONITOR) -> CaptureResult<Self> {
        ensure_com();
        unsafe {
            let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
            let item = interop.CreateForMonitor::<GraphicsCaptureItem>(hmon)?;
            Self::from_item(item)
        }
    }

    pub fn create_for_window(hwnd: HWND) -> CaptureResult<Self> {
        ensure_com();
        unsafe {
            let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
            let item = interop.CreateForWindow::<GraphicsCaptureItem>(hwnd)?;
            Self::from_item(item)
        }
    }

    /// 裸 HWND（usize）构造入口（P1 OCR @61）：供零 windows 依赖的调用方（sidecar）
    /// 使用，替代其 transmute 布局桥。0 视为非法（无前台由调用方先行判断）。
    pub fn create_for_raw_hwnd(hwnd: usize) -> CaptureResult<Self> {
        if hwnd == 0 {
            return Err(CaptureError::Invalid("create_for_raw_hwnd(0)".to_string()));
        }
        Self::create_for_window(HWND(hwnd as *mut core::ffi::c_void))
    }

    /// 帧尺寸（像素）。WGC 保证 == 采集项客户区物理像素。
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn raw(&self) -> &GraphicsCaptureItem {
        &self.raw
    }
}

/// start_session 的会话选项。默认值即 spike 实测组合（wincap.rs:607 `let _ =
/// SetIsCursorCaptureEnabled(false)`；border 项 spike 未显式关闭，capture.rs:96 软关，
/// Win11 实测接受 BORDERS=false）。
#[derive(Debug, Clone, Copy)]
pub struct SessionOptions {
    pub capture_cursor: bool,
    /// true → SetIsBorderRequired(false)（系统黄框）。调用失败仅记录，不阻断
    /// （部分旧构建无此权限语义；spike 两处都是软处理，保持）。
    pub hide_border: bool,
}

impl Default for SessionOptions {
    fn default() -> Self {
        SessionOptions {
            capture_cursor: false,
            hide_border: true,
        }
    }
}

/// poll_frame 成功取到一帧时的回执。尺寸==当前 item 尺寸；`copy_us` 为 surface→采集纹理
/// CopyResource 段耗时（spike HANDLER_COPY_US 同段，实测 avg≈234µs）。
#[derive(Debug, Clone, Copy)]
pub struct FrameInfo {
    pub width: u32,
    pub height: u32,
    pub copied_us: f64,
    pub at: Instant,
}

/// 能力探测结果（hello_ack.capabilities.capture 用）。类型层面不含任何帧池/会话字段——
/// probe 不可能建会话（单测 probe_is_pure_by_type）。
#[derive(Debug, Clone, Default)]
pub struct CaptureProbe {
    pub supported: bool,
    /// 失败原因（HR 码+消息）；supported==true 时为 None。
    pub reason: Option<String>,
}

struct ActiveSession {
    // 析构序不变式（OCR @300）：Rust 按声明序 drop 字段——session 必须在前（先毁会话），
    // CaptureItem 在后。原声明序 _item 在前 = 反向；spike 教训「item 先毁会拖死会话」。
    session: GraphicsCaptureSession,
    _item: CaptureItem, // 会话存续期间持有（spike 同款约束）
}

/// 设备+帧池常驻的捕获管线。同一时刻至多一个会话（决策 3 的 ZOOM_IN/IDLE 二态）。
/// Send：可由 WP3b 移入舞台专用线程（全部方法要求同一线程串行调用）。
pub struct CapturePipeline {
    gfx: GraphicsDevice,
    pool: Direct3D11CaptureFramePool,
    pool_buffers: u32,
    pool_format: DirectXPixelFormat,
    pool_w: i32,
    pool_h: i32,
    /// 当前池对象是否已承载过一次 CreateCaptureSession（一会话一池约束的跟踪位：
    /// 已绑定的池 Close 后再 CreateCaptureSession 返回 E_FAIL，见 start_session 注释）。
    pool_used: bool,
    session: Option<ActiveSession>,
    /// start_session 建、stop_session 毁；舞台 render 直接以此纹理为采样源。
    capture_tex: Option<ID3D11Texture2D>,
    frame_size: Option<(u32, u32)>,
}

impl CapturePipeline {
    /// 决策 3“开启时建设备/帧池，不建会话”。
    /// - `size_hint`：建池初始尺寸；None → 主显示器 GetSystemMetrics 兜底 (1920,1080)。
    ///   实际会话尺寸在 start_session 里**重建为 item 尺寸的新池**（一会话一池，
    ///   见 start_session 注释；spike 直接用 item 尺寸建池，
    ///   但产品 open 发生在知道 item 之前——会话开启时机与 ZOOM_IN 目标窗口解耦）。
    /// - `buffers`：帧池缓冲数，spike 判据 1..=16（capture.rs:75），越界直接 Invalid。
    /// - `format`：WP3a 仅支持 B8G8R8A8UIntNormalized（舞台/track 全链按 packed BGRA 设计）。
    pub fn open(
        size_hint: Option<(u32, u32)>,
        buffers: u32,
        format: DirectXPixelFormat,
    ) -> CaptureResult<Self> {
        if !(1..=16).contains(&buffers) {
            return Err(CaptureError::Invalid(format!(
                "frame pool buffers must be 1..=16 (spike 判据), got {buffers}"
            )));
        }
        if format != DirectXPixelFormat::B8G8R8A8UIntNormalized {
            return Err(CaptureError::Invalid(
                "WP3a capture pipeline only supports B8G8R8A8UIntNormalized".to_string(),
            ));
        }
        let gfx = GraphicsDevice::create(None)?;
        let size = match size_hint {
            Some((w, h)) if w > 0 && h > 0 => (w as i32, h as i32),
            _ => {
                let sw = unsafe { GetSystemMetrics(SM_CXSCREEN) };
                let sh = unsafe { GetSystemMetrics(SM_CYSCREEN) };
                if sw > 0 && sh > 0 {
                    (sw, sh)
                } else {
                    (1920, 1080)
                }
            }
        };
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &gfx.rt_device.0,
            format,
            buffers as i32,
            SizeInt32 {
                Width: size.0,
                Height: size.1,
            },
        )?;
        Ok(CapturePipeline {
            gfx,
            pool,
            pool_buffers: buffers,
            pool_format: format,
            pool_used: false,
            pool_w: size.0,
            pool_h: size.1,
            session: None,
            capture_tex: None,
            frame_size: None,
        })
    }

    pub fn device(&self) -> &GraphicsDevice {
        &self.gfx
    }

    /// start_session 后为 Some：舞台 render 的采样源纹理（DEFAULT+BIND_SHADER_RESOURCE）。
    /// 单线程模型下调用方（舞台线程）poll_frame 之后、render 之前不会并发改写它。
    pub fn frame_texture(&self) -> Option<&ID3D11Texture2D> {
        self.capture_tex.as_ref()
    }

    pub fn frame_size(&self) -> Option<(u32, u32)> {
        self.frame_size
    }

    pub fn has_session(&self) -> bool {
        self.session.is_some()
    }

    /// ZOOM_IN：建会话+首帧预算入口。返回帧尺寸（舞台据此定视口/映射）。
    pub fn start_session(
        &mut self,
        item: &CaptureItem,
        opts: &SessionOptions,
    ) -> CaptureResult<(u32, u32)> {
        if self.session.is_some() {
            return Err(CaptureError::Invalid(
                "capture session already active; call stop_session first (决策 3 单会话)"
                    .to_string(),
            ));
        }
        // 一会话一池（2026-12-29 真机回归 restart_smoke 实测：同一池对象在上会话
        // Close 后再 CreateCaptureSession 恒返 E_FAIL 0x8000FFFF）。已绑定过或尺寸
        // 不符 → 重建全新池；open 后的首个会话直接复用 open 建的池（大窗口建池
        // ~50–150ms，e2e start_session_ms 实测教训——首启路径零额外成本）。
        let (w, h) = item.size();
        let (w, h) = (w as i32, h as i32);
        if self.pool_used || w != self.pool_w || h != self.pool_h {
            self.pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
                &self.gfx.rt_device.0,
                self.pool_format,
                self.pool_buffers as i32,
                SizeInt32 {
                    Width: w,
                    Height: h,
                },
            )?;
            self.pool_w = w;
            self.pool_h = h;
        }
        self.pool_used = true;
        let session = self.pool.CreateCaptureSession(item.raw())?;
        // 两项都软处理（spike 实测：wincap.rs:607 cursor `let _ =`；capture.rs:96 border
        // 失败仅记录）。失败不阻断主会话；真不支持的构建上黄框/光标按系统默认。
        let _ = session.SetIsCursorCaptureEnabled(opts.capture_cursor);
        if opts.hide_border {
            let _ = session.SetIsBorderRequired(false);
        }
        // 采集纹理：与池同尺寸同格式（CopyResource 要求完全匹配）。
        let tex_desc = D3D11_TEXTURE2D_DESC {
            Width: w as u32,
            Height: h as u32,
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
        let mut capture_tex: Option<ID3D11Texture2D> = None;
        // E0133 修复：本函数内其余 COM 调用走 windows 0.101 的安全包装，而
        // CreateTexture2D 仍是 unsafe fn（与 spike util.rs:91 直调处一致），显式块标出。
        unsafe {
            self.gfx
                .device
                .CreateTexture2D(&tex_desc, None, Some(&mut capture_tex))?;
        }
        let capture_tex =
            capture_tex.ok_or_else(|| CaptureError::Win(Error::from_hresult(E_FAIL)))?;
        if let Err(e) = session.StartCapture() {
            // 失败回滚：会话与采集纹理都不保留（设备/池仍在，调用方可重试或降级）。
            let _ = session.Close();
            return Err(e.into());
        }
        self.session = Some(ActiveSession {
            _item: CaptureItem {
                raw: item.raw().clone(),
                width: w as u32,
                height: h as u32,
            },
            session,
        });
        self.capture_tex = Some(capture_tex);
        self.frame_size = Some((w as u32, h as u32));
        Ok((w as u32, h as u32))
    }

    /// 轮询取一帧（舞台线程驱动）。无会话或暂无帧 → Ok(None)。
    /// 成功路径与 spike handle_frame 同段：Surface→GetInterface(src texture)→
    /// CopyResource 到采集纹理→frame.Close() 归还缓冲。
    pub fn poll_frame(&mut self) -> CaptureResult<Option<FrameInfo>> {
        if self.session.is_none() {
            return Ok(None);
        }
        let pool = self.pool.clone();
        let frame = match pool.TryGetNextFrame() {
            Ok(f) => f,
            Err(e) if is_no_frame_error(e.code()) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let at = Instant::now();
        let t0 = Instant::now();
        let dst = self
            .capture_tex
            .as_ref()
            .ok_or_else(|| CaptureError::Invalid("capture texture missing".to_string()))?;
        let result: CaptureResult<()> = (|| {
            let surface = frame.Surface()?;
            let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
            let src: ID3D11Texture2D = unsafe { access.GetInterface()? };
            unsafe { self.gfx.context.CopyResource(dst, &src) };
            Ok(())
        })();
        let _ = frame.Close();
        result?;
        let copied_us = t0.elapsed().as_secs_f64() * 1e6;
        let (width, height) = self.frame_size.unwrap_or((0, 0));
        Ok(Some(FrameInfo {
            width,
            height,
            copied_us,
            at,
        }))
    }

    /// IDLE：销毁会话、释放采集纹理与帧池缓冲（缩到占位尺寸），设备/池保留（决策 3）。
    /// 返回值只在“池收缩失败”时为 Err——此时会话已关闭，仅残留池内 VRAM，调用方可忽略重试。
    /// 无会话时幂等 Ok(())。
    pub fn stop_session(&mut self) -> CaptureResult<()> {
        let Some(active) = self.session.take() else {
            return Ok(());
        };
        let _ = active.session.Close();
        self.capture_tex = None;
        self.frame_size = None;
        // IDLE 态释放会话占用的帧缓冲：重建为占位尺寸的**新池对象**并标记未绑定
        // （与 start_session 的"一会话一池"约束对称；旧池随赋值释放）。
        self.pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &self.gfx.rt_device.0,
            self.pool_format,
            self.pool_buffers as i32,
            SizeInt32 {
                Width: POOL_PLACEHOLDER_W,
                Height: POOL_PLACEHOLDER_H,
            },
        )?;
        self.pool_w = POOL_PLACEHOLDER_W;
        self.pool_h = POOL_PLACEHOLDER_H;
        self.pool_used = false;
        Ok(())
    }

    /// 能力探测：设备创建 + 至少一次 CreateForWindow 成功。**不建会话、不建帧池**——
    /// 返回类型 `CaptureProbe` 不持有管线资源（类型层面保证，见单测）。
    /// 对 WDA_EXCLUDEFROMCAPTURE/已销毁窗口 CreateForWindow 会失败 → supported=false
    /// （探测请用自己的、未排除捕获的窗口句柄；舞台窗口本身是排除的，勿用）。
    /// 临时设备在本函数结束时释放；spike 判据：设备创建成功即足以跑捕获（无会话预算差）。
    pub fn probe(hwnd: HWND) -> CaptureProbe {
        match GraphicsDevice::create(None) {
            Err(e) => CaptureProbe {
                supported: false,
                reason: Some(format!("d3d11 device: {e}")),
            },
            Ok(_gfx) => match CaptureItem::create_for_window(hwnd) {
                Ok(_) => CaptureProbe {
                    supported: true,
                    reason: None,
                },
                Err(e) => CaptureProbe {
                    supported: false,
                    reason: Some(format!("create_for_window: {e}")),
                },
            },
        }
    }

    /// 裸 HWND（usize）探测入口（P1 OCR @61：零 windows 依赖调用方专用，同
    /// [`CaptureItem::create_for_raw_hwnd`] 动机）。0 = 无前台，直接判不可用。
    pub fn probe_raw(hwnd: usize) -> CaptureProbe {
        if hwnd == 0 {
            return CaptureProbe {
                supported: false,
                reason: Some("probe_raw(0)：无窗口".to_string()),
            };
        }
        Self::probe(HWND(hwnd as *mut core::ffi::c_void))
    }

    /// 把当前采集纹理读回为紧凑 packed BGRA（track/量测用；舞台呈现不需要——直接绑 SRV）。
    /// 会话未开 → Ok(None)。
    pub fn copy_frame_to_bgra(&self) -> CaptureResult<Option<(u32, u32, Vec<u8>)>> {
        match self.capture_tex.as_ref() {
            None => Ok(None),
            Some(tex) => texture_to_bgra(&self.gfx.device, &self.gfx.context, tex).map(Some),
        }
    }
}

impl Drop for CapturePipeline {
    fn drop(&mut self) {
        // 尽力而为：Close 失败（如对象已被系统回收）无意义可处理；RAII 到 WinRT 对象自身的
        // 引用释放为止。库零打印，故静默。
        if let Some(active) = self.session.take() {
            let _ = active.session.Close();
        }
        let _ = self.pool.Close();
    }
}

/// spike util::surface_to_bgra 直译（错误类型转 CaptureError）。
pub fn surface_to_bgra(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    surface: &IDirect3DSurface,
) -> CaptureResult<(u32, u32, Vec<u8>)> {
    unsafe {
        let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
        let texture: ID3D11Texture2D = access.GetInterface()?;
        texture_to_bgra(device, context, &texture)
    }
}

/// surface_to_bgra 的纹理版（同一 staging 读回路径）。
pub fn texture_to_bgra(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    texture: &ID3D11Texture2D,
) -> CaptureResult<(u32, u32, Vec<u8>)> {
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut desc);
        if desc.Width == 0 || desc.Height == 0 {
            return Err(CaptureError::Invalid(format!(
                "texture has degenerate size {}x{}",
                desc.Width, desc.Height
            )));
        }
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: desc.Width,
            Height: desc.Height,
            MipLevels: 1,
            ArraySize: 1,
            Format: desc.Format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging: Option<ID3D11Texture2D> = None;
        device.CreateTexture2D(&staging_desc, None, Some(&mut staging))?;
        let staging = staging.ok_or_else(|| CaptureError::Win(Error::from_hresult(E_FAIL)))?;
        context.CopyResource(&staging, texture);
        let mut mapped = Default::default();
        context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let row_bytes = desc.Width as usize * 4;
        let mut out = vec![0u8; row_bytes * desc.Height as usize];
        for y in 0..desc.Height as usize {
            let src = (mapped.pData as *const u8).add(y * mapped.RowPitch as usize);
            std::ptr::copy_nonoverlapping(src, out.as_mut_ptr().add(y * row_bytes), row_bytes);
        }
        context.Unmap(&staging, 0);
        Ok((desc.Width, desc.Height, out))
    }
}

/// spike util::interval_stats 直译（量测/冒烟测试用）。
#[derive(Clone, Copy, Debug, Default)]
pub struct IntervalStats {
    pub count: usize,
    pub min_ms: f64,
    pub avg_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
}

pub fn interval_stats(intervals_ms: &[f64]) -> IntervalStats {
    if intervals_ms.is_empty() {
        return IntervalStats::default();
    }
    let mut v = intervals_ms.to_vec();
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    let sum: f64 = v.iter().sum();
    let p95_idx = (((n as f64) - 1.0) * 0.95).round() as usize;
    IntervalStats {
        count: n,
        min_ms: v[0],
        avg_ms: sum / n as f64,
        p95_ms: v[p95_idx.min(n - 1)],
        max_ms: v[n - 1],
    }
}

// WinRT 包装类型不实现 Debug，手工实现（测试的 expect_err 需要 Ok 侧 Debug；也便于
// WP3b 上层日志）。
impl fmt::Debug for CapturePipeline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CapturePipeline")
            .field("pool_size", &(self.pool_w, self.pool_h))
            .field("buffers", &self.pool_buffers)
            .field("has_session", &self.session.is_some())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send<T: Send>() {}
    fn assert_static<T: Send + 'static>() {}

    #[test]
    fn pipeline_types_are_send_static() {
        // WP3b 要把管线 move 进舞台专用线程。
        assert_send::<CapturePipeline>();
        assert_static::<CapturePipeline>();
        assert_send::<GraphicsDevice>();
        assert_send::<CaptureItem>();
        assert_send::<FrameInfo>();
    }

    #[test]
    fn probe_is_pure_by_type() {
        // 类型层面保证 probe 不建会话：probe 是无 self 的关联函数，返回 CaptureProbe；
        // CaptureProbe 只含 supported/reason 两个 Plain 字段，不可能携带池或会话句柄。
        let probe_fn: fn(HWND) -> CaptureProbe = CapturePipeline::probe;
        let _ = probe_fn;
        let p = CaptureProbe {
            supported: false,
            reason: Some("no gpu".to_string()),
        };
        assert!(!p.supported);
        assert_eq!(p.reason.as_deref(), Some("no gpu"));
        let d = CaptureProbe::default();
        assert!(!d.supported && d.reason.is_none());
    }

    #[test]
    fn open_validates_buffers_without_touching_gpu() {
        // buffers 校验在设备创建之前（纯参数错误可离线断言）。
        let e = CapturePipeline::open(None, 0, DirectXPixelFormat::B8G8R8A8UIntNormalized)
            .expect_err("buffers=0 must be rejected");
        assert!(matches!(e, CaptureError::Invalid(_)), "{e}");
        let e = CapturePipeline::open(None, 17, DirectXPixelFormat::B8G8R8A8UIntNormalized)
            .expect_err("buffers=17 must be rejected");
        assert!(matches!(e, CaptureError::Invalid(_)), "{e}");
    }

    #[test]
    fn open_rejects_non_bgra_format() {
        let e = CapturePipeline::open(None, 2, DirectXPixelFormat::NV12)
            .expect_err("NV12 not supported in WP3a");
        assert!(matches!(e, CaptureError::Invalid(_)), "{e}");
    }

    #[test]
    fn no_frame_codes() {
        use windows::Win32::Foundation::E_FAIL;
        assert!(is_no_frame_error(E_TIMEOUT));
        assert!(is_no_frame_error(DXGI_ERROR_WAIT_TIMEOUT));
        // 实测：windows 0.101 绑定在“当下无帧”时给出 code==S_OK 的 Err（stage_smoke 首跑证据）。
        assert!(is_no_frame_error(HRESULT(0)));
        assert!(!is_no_frame_error(E_FAIL));
    }

    #[test]
    fn error_display_contains_hr_code() {
        let e = CaptureError::Win(Error::from_hresult(E_FAIL));
        let s = e.to_string();
        assert!(s.contains("0x80004005"), "display must carry HR code: {s}");
        let e = CaptureError::Invalid("bad buffers".to_string());
        assert_eq!(e.to_string(), "bad buffers");
    }

    #[test]
    fn interval_stats_matches_spike_semantics() {
        let s = interval_stats(&[]);
        assert_eq!(s.count, 0);
        let s = interval_stats(&[10.0, 20.0]);
        assert_eq!(s.count, 2);
        assert_eq!((s.min_ms, s.max_ms, s.avg_ms), (10.0, 20.0, 15.0));
        // p95_idx = round((n-1)*0.95)，n=2 → 1 → 20.0
        assert_eq!(s.p95_ms, 20.0);
        let many: Vec<f64> = (1..=20).map(|i| i as f64).collect();
        let s = interval_stats(&many);
        // n=20 → idx=round(18.05)=18 → 第 19 个值=19.0
        assert_eq!(s.p95_ms, 19.0);
        assert_eq!((s.min_ms, s.max_ms, s.count), (1.0, 20.0, 20));
    }
}
