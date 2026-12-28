use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::{factory, s, w, Error, Interface, PCSTR, PCWSTR, Ref, Result};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DSurface;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{COLORREF, E_FAIL, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP, ID3DBlob,
};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11DepthStencilView, ID3D11DeviceContext, ID3D11PixelShader,
    ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D,
    ID3D11VertexShader, D3D11_BOX, D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_READ,
    D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_MAP_READ, D3D11_SAMPLER_DESC,
    D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
    D3D11_VIEWPORT, D3D11_BIND_SHADER_RESOURCE,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_UNSPECIFIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIFactory1, IDXGIFactory2, IDXGISwapChain1, DXGI_PRESENT,
    DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_DISCARD,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, GetStockObject, InvalidateRect,
    SelectObject, SetBkMode, SetTextColor, TextOutW, UpdateWindow, DEFAULT_GUI_FONT, HDC,
    HGDIOBJ, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::WinRT::Direct3D11::IDirect3DDxgiInterfaceAccess;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW,
    GetSystemMetrics, IsWindow, KillTimer, LoadCursorW, PeekMessageW, RegisterClassExW, SetTimer, ShowWindow, TranslateMessage, IDC_ARROW, MSG, PM_REMOVE,
    SM_CXSCREEN, SW_SHOWNOACTIVATE, WDA_EXCLUDEFROMCAPTURE, WM_ERASEBKGND, WM_PAINT, WM_QUIT,
    WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    SetWindowDisplayAffinity,
};
use windows::core::HSTRING;

use crate::util::{
    arg_value, create_rt_graphics, hr_string, interval_stats, seconds_arg, RtGraphics, SendSync,
};

const TARGET_W: i32 = 480;
const TARGET_H: i32 = 270;

fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | ((g as u32) << 8) | ((b as u32) << 16))
}

// ---------- Test target window (animated GDI content with frame counter encoded in color) ----------

struct TargetState {
    hwnd: HWND,
    counter: u64,
    paints: u64,
    table: Arc<Mutex<VecDeque<(u64, Instant)>>>,
}

thread_local! {
    static TARGET: RefCell<Option<TargetState>> = const { RefCell::new(None) };
}

unsafe fn target_paint(hwnd: HWND) {
    TARGET.with(|cell| {
        let mut borrow = match cell.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return,
        };
        let st = match borrow.as_mut() {
            Some(s) => s,
            None => return,
        };
        let mut ps = PAINTSTRUCT::default();
        let hdc: HDC = BeginPaint(hwnd, &mut ps);
        let c = st.counter;
        let r = (c & 0xFF) as u8;
        let g = ((c * 7) & 0xFF) as u8;
        let b = ((c * 13) & 0xFF) as u8;
        let bg = CreateSolidBrush(rgb(r, g, b));
        let full = RECT {
            left: 0,
            top: 0,
            right: TARGET_W,
            bottom: TARGET_H,
        };
        FillRect(hdc, &full, bg);
        let _ = DeleteObject(HGDIOBJ(bg.0));
        let pt_t = Instant::now();
        if let Ok(mut table) = st.table.lock() {
            table.push_back((c, pt_t));
            while table.len() > 1024 {
                table.pop_front();
            }
        }

        let bar = CreateSolidBrush(rgb(255, 176, 32));
        let x = ((c * 5) % ((TARGET_W - 80) as u64)) as i32;
        let rc_bar = RECT {
            left: 12 + x,
            top: 190,
            right: 12 + x + 64,
            bottom: 244,
        };
        FillRect(hdc, &rc_bar, bar);
        let _ = DeleteObject(HGDIOBJ(bar.0));

        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, rgb(255, 255, 255));
        let old_font = SelectObject(hdc, GetStockObject(DEFAULT_GUI_FONT));
        let text: Vec<u16> = format!("GuideSense capture target | frame {c}")
            .encode_utf16()
            .collect();
        let _ = TextOutW(hdc, 20, 20, &text);
        SelectObject(hdc, old_font);
        let _ = EndPaint(hwnd, &ps);
        st.paints += 1;
    });
}

unsafe extern "system" fn target_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            target_paint(hwnd);
            LRESULT(0)
        }
        WM_TIMER => {
            TARGET.with(|cell| {
                if let Ok(mut borrow) = cell.try_borrow_mut() {
                    if let Some(st) = borrow.as_mut() {
                        if st.hwnd == hwnd {
                            st.counter += 1;
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                    }
                }
            });
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn viewer_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ---------- Shared D3D11 state between the FrameArrived thread and the UI/render thread ----------

struct Shared {
    context: SendSync<ID3D11DeviceContext>,
    shared_tex: SendSync<ID3D11Texture2D>,
    staging1: SendSync<ID3D11Texture2D>,
    table: Arc<Mutex<VecDeque<(u64, Instant)>>>,
}

fn handle_frame(
    shared: &Mutex<Shared>,
    surface: &IDirect3DSurface,
    at: Instant,
    decode_latency: bool,
) -> Result<(f64, Option<f64>)> {
    let t0 = Instant::now();
    let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
    let sh = shared.lock().map_err(|_| Error::from_hresult(E_FAIL))?;
    unsafe {
        let src: ID3D11Texture2D = access.GetInterface()?;
        sh.context.CopyResource(&sh.shared_tex.0, &src);
        let mut latency = None;
        if decode_latency {
            let box_ = D3D11_BOX {
                left: 4,
                top: 4,
                front: 0,
                right: 5,
                bottom: 5,
                back: 1,
            };
            sh.context.CopySubresourceRegion(
                &sh.staging1.0,
                0,
                0,
                0,
                0,
                &sh.shared_tex.0,
                0,
                Some(&box_),
            );
            let mut mapped = Default::default();
            sh.context
                .Map(&sh.staging1.0, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            // B8G8R8A8: byte 2 is the R channel, which encodes counter & 0xFF.
            let r = *((mapped.pData as *const u8).add(2)) as u64;
            sh.context.Unmap(&sh.staging1.0, 0);
            if let Ok(table) = sh.table.lock() {
                for &(c, t) in table.iter().rev() {
                    if (c & 0xFF) != r {
                        continue;
                    }
                    if let Some(d) = at.checked_duration_since(t) {
                        if d < Duration::from_secs(2) {
                            latency = Some(d.as_secs_f64() * 1000.0);
                        }
                        break;
                    }
                }
            }
        }
        Ok((t0.elapsed().as_secs_f64() * 1e6, latency))
    }
}

struct FrameEvent {
    at: Instant,
    copy_us: f64,
    latency_ms: Option<f64>,
}

fn compile_shader(src: &str, entry: PCSTR, target: PCSTR) -> Result<Vec<u8>> {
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
        return Err(Error::new(e.code(), format!("shader compile failed: {msg}")));
    }
    let blob = blob.ok_or_else(|| Error::from_hresult(E_FAIL))?;
    Ok(unsafe {
        std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize())
            .to_vec()
    })
}

const VS_SRC: &str = r#"
struct VSOut { float4 pos : SV_POSITION; float2 uv : TEXCOORD0; };
VSOut main(uint id : SV_VertexID) {
    float2 p = float2((id << 1) & 2, id & 2);
    VSOut o;
    o.uv = float2(p.x, 1.0 - p.y);
    o.pos = float4(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0);
    return o;
}
"#;

const PS_SRC: &str = r#"
Texture2D tex0 : register(t0);
SamplerState samp0 : register(s0);
float4 main(float4 pos : SV_POSITION, float2 uv : TEXCOORD0) : SV_TARGET {
    return tex0.Sample(samp0, uv);
}
"#;

struct Renderer {
    swapchain: IDXGISwapChain1,
    rtv: ID3D11RenderTargetView,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    srv: ID3D11ShaderResourceView,
    width: u32,
    height: u32,
}

impl Renderer {
    unsafe fn render(&self, gfx: &RtGraphics, shared: &Mutex<Shared>) -> Result<()> {
        let sh = shared.lock().map_err(|_| Error::from_hresult(E_FAIL))?;
        let ctx = &sh.context.0;
        let vp = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: self.width as f32,
            Height: self.height as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        ctx.RSSetViewports(Some(&[vp]));
        ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
        ctx.OMSetRenderTargets(Some(&[Some(self.rtv.clone())]), None::<&ID3D11DepthStencilView>);
        ctx.VSSetShader(&self.vs, None);
        ctx.PSSetShader(&self.ps, None);
        ctx.PSSetShaderResources(0, Some(&[Some(self.srv.clone())]));
        ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
        ctx.Draw(4, 0);
        drop(sh);
        let _ = self.swapchain.Present(0, DXGI_PRESENT(0)).ok();
        let _ = gfx;
        Ok(())
    }
}

pub fn run(args: &[String]) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let seconds = seconds_arg(args, 8.0);
    let window_title = arg_value(args, "--window-title");
    println!(
        "window-capture-demo: seconds={seconds:.1} target={}",
        match &window_title {
            Some(t) => format!("external window title=\"{t}\""),
            None => format!("built-in animated test window {TARGET_W}x{TARGET_H}"),
        }
    );

    let gfx = create_rt_graphics(None)?;
    println!("D3D11_DEVICE=ok");

    let table: Arc<Mutex<VecDeque<(u64, Instant)>>> = Arc::new(Mutex::new(VecDeque::new()));
    let mut exit_reason = "timeout";
    let mut created_target: Option<HWND> = None;
    let mut viewer: Option<HWND> = None;
    let mut stats_frames: usize = 0;
    let mut renders: usize = 0;
    let mut intervals_ms: Vec<f64> = Vec::new();
    let mut first_frame_ms: Option<f64> = None;
    let mut samples_copy_us: Vec<f64> = Vec::new();
    let mut samples_latency_ms: Vec<f64> = Vec::new();

    let setup_and_run: Result<()> = (|| unsafe {
        let hinstance: windows::Win32::Foundation::HINSTANCE = GetModuleHandleW(None)?.into();

        // Target window: either built-in animated test window or an external window by title.
        let target_hwnd = match &window_title {
            Some(title) => {
                let h = FindWindowW(PCWSTR::null(), &HSTRING::from(title.as_str()))?;
                println!("TARGET_WINDOW=external hwnd=0x{:X}", h.0 as usize);
                h
            }
            None => {
                let class = w!("GuideSenseCaptureTarget");
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(target_wndproc),
                    hInstance: hinstance,
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    lpszClassName: class,
                    ..Default::default()
                };
                if RegisterClassExW(&wc) == 0 {
                    return Err(Error::from_thread());
                }
                let h = CreateWindowExW(
                    windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
                    class,
                    w!("GuideSense Capture Target"),
                    WS_POPUP,
                    40,
                    40,
                    TARGET_W,
                    TARGET_H,
                    None,
                    None,
                    Some(hinstance),
                    None,
                )?;
                TARGET.with(|cell| {
                    *cell.borrow_mut() = Some(TargetState {
                        hwnd: h,
                        counter: 0,
                        paints: 0,
                        table: table.clone(),
                    });
                });
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                let _ = UpdateWindow(h);
                if SetTimer(Some(h), 1, 16, None) == 0 {
                    return Err(Error::from_thread());
                }
                created_target = Some(h);
                println!("TARGET_WINDOW=own hwnd=0x{:X} size={TARGET_W}x{TARGET_H}", h.0 as usize);
                h
            }
        };

        // Let the target paint a few frames before capturing it.
        let mut msg = MSG::default();
        let warmup = Instant::now() + Duration::from_millis(250);
        while Instant::now() < warmup {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        let target_paints0 = TARGET.with(|cell| {
            cell.borrow()
                .as_ref()
                .map(|s| s.paints)
                .unwrap_or(0)
        });
        println!("TARGET_INITIAL_PAINTS={target_paints0}");

        // WGC CreateForWindow.
        let interop: IGraphicsCaptureItemInterop =
            factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = interop.CreateForWindow(target_hwnd)?;
        let size = item.Size()?;
        println!("WGC_CREATE_FOR_WINDOW=ok size={}x{}", size.Width, size.Height);
        if size.Width <= 0 || size.Height <= 0 {
            return Err(Error::from_hresult(E_FAIL));
        }

        // Viewer window sized to 640 wide, aspect preserved.
        let vw = 640u32;
        let vh = (((vw as i64 * size.Height as i64) / size.Width as i64) as u32).clamp(120, 720);
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let vx = (sw - vw as i32 - 40).max(0);
        let vy = 40;
        let viewer_class = w!("GuideSenseCaptureViewer");
        let wc_v = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(viewer_wndproc),
            hInstance: hinstance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: viewer_class,
            ..Default::default()
        };
        if RegisterClassExW(&wc_v) == 0 {
            return Err(Error::from_thread());
        }
        let viewer_hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            viewer_class,
            w!("GuideSense Window Capture Viewer"),
            WS_POPUP,
            vx,
            vy,
            vw as i32,
            vh as i32,
            None,
            None,
            Some(hinstance),
            None,
        )?;
        viewer = Some(viewer_hwnd);
        let _ = ShowWindow(viewer_hwnd, SW_SHOWNOACTIVATE);
        println!(
            "VIEWER_WINDOW=ok hwnd=0x{:X} pos=({vx},{vy}) size={vw}x{vh}",
            viewer_hwnd.0 as usize
        );
        // The viewer is an auxiliary window (not the stage/overlay), so it
        // defaults to hidden from screen capture per the P0 visibility policy.
        match SetWindowDisplayAffinity(viewer_hwnd, WDA_EXCLUDEFROMCAPTURE) {
            Ok(()) => println!("VIEWER_WDA_EXCLUDEFROMCAPTURE=ok"),
            Err(e) => println!("VIEWER_WDA_EXCLUDEFROMCAPTURE=failed {}", hr_string(&e)),
        }

        // Swap chain + render target.
        let factory1: IDXGIFactory1 = CreateDXGIFactory1()?;
        let factory2: IDXGIFactory2 = factory1.cast()?;
        let sc_desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: vw,
            Height: vh,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: windows::core::BOOL(0),
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 1,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_UNSPECIFIED,
            Flags: 0,
        };
        let swapchain: IDXGISwapChain1 =
            factory2.CreateSwapChainForHwnd(&gfx.device, viewer_hwnd, &sc_desc, None, None)?;
        let backbuffer: ID3D11Texture2D = swapchain.GetBuffer(0)?;
        let mut rtv: Option<ID3D11RenderTargetView> = None;
        gfx.device.CreateRenderTargetView(&backbuffer, None, Some(&mut rtv))?;
        let rtv = rtv.ok_or_else(|| Error::from_hresult(E_FAIL))?;
        println!("SWAPCHAIN=ok {vw}x{vh} format=B8G8R8A8_UNORM effect=DISCARD");

        // Shaders + sampler.
        let vs_bytes = compile_shader(VS_SRC, s!("main"), s!("vs_5_0"))?;
        let ps_bytes = compile_shader(PS_SRC, s!("main"), s!("ps_5_0"))?;
        let mut vs: Option<ID3D11VertexShader> = None;
        let mut ps: Option<ID3D11PixelShader> = None;
        gfx.device.CreateVertexShader(&vs_bytes, None, Some(&mut vs))?;
        gfx.device.CreatePixelShader(&ps_bytes, None, Some(&mut ps))?;
        let vs = vs.ok_or_else(|| Error::from_hresult(E_FAIL))?;
        let ps = ps.ok_or_else(|| Error::from_hresult(E_FAIL))?;
        println!("SHADERS=ok vs_5_0/ps_5_0 (D3DCompile at runtime)");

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
        gfx.device.CreateSamplerState(&sampler_desc, Some(&mut sampler))?;
        let sampler = sampler.ok_or_else(|| Error::from_hresult(E_FAIL))?;

        // Shared capture texture (updated by the FrameArrived thread, sampled by the renderer).
        let tex_desc = D3D11_TEXTURE2D_DESC {
            Width: size.Width as u32,
            Height: size.Height as u32,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut shared_tex: Option<ID3D11Texture2D> = None;
        gfx.device.CreateTexture2D(&tex_desc, None, Some(&mut shared_tex))?;
        let shared_tex = shared_tex.ok_or_else(|| Error::from_hresult(E_FAIL))?;
        let mut srv: Option<ID3D11ShaderResourceView> = None;
        gfx.device.CreateShaderResourceView(&shared_tex, None, Some(&mut srv))?;
        let srv = srv.ok_or_else(|| Error::from_hresult(E_FAIL))?;

        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: 1,
            Height: 1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging1: Option<ID3D11Texture2D> = None;
        gfx.device.CreateTexture2D(&staging_desc, None, Some(&mut staging1))?;
        let staging1 = staging1.ok_or_else(|| Error::from_hresult(E_FAIL))?;

        let shared = Arc::new(Mutex::new(Shared {
            context: SendSync(gfx.context.clone()),
            shared_tex: SendSync(shared_tex),
            staging1: SendSync(staging1),
            table: table.clone(),
        }));

        let renderer = Renderer {
            swapchain,
            rtv,
            vs,
            ps,
            sampler,
            srv,
            width: vw,
            height: vh,
        };

        // Frame pool + session + handler.
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &gfx.rt_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            size,
        )?;
        let session: GraphicsCaptureSession = pool.CreateCaptureSession(&item)?;
        let _ = session.SetIsCursorCaptureEnabled(false);
        let (tx, rx) = mpsc::channel::<FrameEvent>();
        let dirty = Arc::new(AtomicBool::new(false));
        let shared_h = shared.clone();
        let dirty_h = dirty.clone();
        let tx_h: Sender<FrameEvent> = tx.clone();
        let decode_latency = window_title.is_none();
        let handler = TypedEventHandler::new(
            move |sender: Ref<Direct3D11CaptureFramePool>,
                  _args: Ref<windows::core::IInspectable>| {
                let pool = sender.ok()?;
                let frame = match pool.TryGetNextFrame() {
                    Ok(f) => f,
                    Err(_) => return Ok(()),
                };
                let at = Instant::now();
                let mut ev = FrameEvent {
                    at,
                    copy_us: 0.0,
                    latency_ms: None,
                };
                if let Ok(surface) = frame.Surface() {
                    if let Ok((copy_us, latency_ms)) =
                        handle_frame(&shared_h, &surface, at, decode_latency)
                    {
                        ev.copy_us = copy_us;
                        ev.latency_ms = latency_ms;
                    }
                }
                let _ = tx_h.send(ev);
                dirty_h.store(true, Ordering::SeqCst);
                let _ = frame.Close();
                Ok(())
            },
        );
        let token = pool.FrameArrived(&handler)?;

        let start = Instant::now();
        session.StartCapture()?;
        println!("CAPTURE_STARTED=ok handler=FrameArrived(pool=2 buffers, B8G8R8A8)");

        let deadline = start + Duration::from_secs_f64(seconds);
        let mut last_frame_at: Option<Instant> = None;
        let mut last_render: Option<Instant> = None;
        'outer: loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    exit_reason = "wm_quit";
                    break 'outer;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if ((GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16) & 0x8000) != 0 {
                exit_reason = "esc_key";
                break;
            }
            if Instant::now() >= deadline {
                exit_reason = "timeout";
                break;
            }
            while let Ok(ev) = rx.try_recv() {
                if let Some(prev) = last_frame_at {
                    intervals_ms.push(ev.at.duration_since(prev).as_secs_f64() * 1000.0);
                } else {
                    first_frame_ms = Some(ev.at.duration_since(start).as_secs_f64() * 1000.0);
                }
                last_frame_at = Some(ev.at);
                stats_frames += 1;
                samples_copy_us.push(ev.copy_us);
                if let Some(l) = ev.latency_ms {
                    samples_latency_ms.push(l);
                }
            }
            let due = dirty.swap(false, Ordering::SeqCst)
                || last_render.map_or(true, |t| t.elapsed() >= Duration::from_millis(100));
            if due {
                if let Err(e) = renderer.render(&gfx, &shared) {
                    println!("RENDER_ERROR={}", hr_string(&e));
                    exit_reason = "render_error";
                    break;
                }
                renders += 1;
                last_render = Some(Instant::now());
            }
            std::thread::sleep(Duration::from_millis(2));
        }

        let _ = pool.RemoveFrameArrived(token);
        let _ = session.Close();
        let _ = pool.Close();
        drop(rx);
        drop(tx);
        Ok(())
    })();

    if let Err(e) = &setup_and_run {
        println!("WINDOW_CAPTURE_ERROR={}", hr_string(e));
    }

    // Cleanup windows.
    if let Some(v) = viewer {
        unsafe {
            let _ = DestroyWindow(v);
        }
    }
    let target_paints = TARGET.with(|cell| cell.borrow().as_ref().map(|s| s.paints).unwrap_or(0));
    if let Some(t) = created_target {
        unsafe {
            let _ = KillTimer(Some(t), 1);
            let _ = DestroyWindow(t);
        }
    }
    let residual = unsafe {
        viewer.map(|v| IsWindow(Some(v)).as_bool()).unwrap_or(false)
            || created_target
                .map(|t| IsWindow(Some(t)).as_bool())
                .unwrap_or(false)
    };

    let iv = interval_stats(&intervals_ms);
    let copy_stats = interval_stats(&samples_copy_us);
    let lat_stats = interval_stats(&samples_latency_ms);

    println!("EXIT_REASON={exit_reason}");
    println!("FRAME_COUNT={stats_frames}");
    match first_frame_ms {
        Some(ms) => println!("FIRST_FRAME_MS={ms:.2}"),
        None => println!("FIRST_FRAME_MS=none"),
    }
    println!(
        "FRAME_INTERVAL_MS min={:.2} avg={:.2} p95={:.2} max={:.2} (n={})",
        iv.min_ms, iv.avg_ms, iv.p95_ms, iv.max_ms, iv.count
    );
    println!(
        "HANDLER_COPY_US min={:.1} avg={:.1} p95={:.1} max={:.1} (n={})",
        copy_stats.min_ms, copy_stats.avg_ms, copy_stats.p95_ms, copy_stats.max_ms, copy_stats.count
    );
    if samples_latency_ms.is_empty() {
        println!("UPDATE_TO_FRAME_LATENCY_MS=n/a (no decoded target pixel)");
    } else {
        println!(
            "UPDATE_TO_FRAME_LATENCY_MS min={:.2} avg={:.2} p95={:.2} max={:.2} (n={})",
            lat_stats.min_ms, lat_stats.avg_ms, lat_stats.p95_ms, lat_stats.max_ms, lat_stats.count
        );
    }
    println!("RENDERS_PRESENTS={renders}");
    if created_target.is_some() {
        println!("TARGET_PAINTS={target_paints}");
    }
    println!("WINDOW_CAPTURE_RESIDUAL_WINDOW={residual}");
    let pass = setup_and_run.is_ok() && !residual && stats_frames >= 100 && renders > 0;
    println!("WINDOW_CAPTURE_DEMO_RESULT={}", if pass { "PASS" } else { "FAIL" });
    Ok(())
}
