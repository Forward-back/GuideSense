
use windows::core::{Error, Interface, Result};
use windows::Graphics::DirectX::Direct3D11::{IDirect3DDevice, IDirect3DSurface};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIDevice, IDXGIFactory1};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn from_wide(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

pub fn hr_string(e: &Error) -> String {
    format!("0x{:08X} {}", e.code().0 as u32, e.message())
}

pub fn arg_value(args: &[String], name: &str) -> Option<String> {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == name {
            return it.next().cloned();
        }
        if let Some(rest) = a.strip_prefix(name) {
            if let Some(v) = rest.strip_prefix('=') {
                return Some(v.to_string());
            }
        }
    }
    None
}

pub fn seconds_arg(args: &[String], default: f64) -> f64 {
    arg_value(args, "--seconds")
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| *v > 0.0 && *v <= 3600.0)
        .unwrap_or(default)
}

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

/// Lets free-threaded D3D11 objects cross the `Send + Sync` bound required by
/// WinRT `TypedEventHandler` closures. Only wrap D3D11 device/context that were
/// created without `D3D11_CREATE_DEVICE_SINGLETHREADED`.
pub struct SendSync<T>(pub T);
unsafe impl<T> Send for SendSync<T> {}
unsafe impl<T> Sync for SendSync<T> {}
impl<T> std::ops::Deref for SendSync<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

pub struct RtGraphics {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    pub rt_device: IDirect3DDevice,
}

pub fn create_rt_graphics(adapter_index: Option<u32>) -> Result<RtGraphics> {
    unsafe {
        let levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0];
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let adapter: Option<windows::Win32::Graphics::Dxgi::IDXGIAdapter> = match adapter_index {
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
        let device = device.ok_or_else(|| Error::from_hresult(E_FAIL))?;
        let context = context.ok_or_else(|| Error::from_hresult(E_FAIL))?;
        let dxgi: IDXGIDevice = device.cast()?;
        let inspectable = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?;
        let rt_device: IDirect3DDevice = inspectable.cast()?;
        Ok(RtGraphics { device, context, rt_device })
    }
}

/// Copies the surface to a staging texture and returns tightly packed BGRA rows.
pub fn surface_to_bgra(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    surface: &IDirect3DSurface,
) -> Result<(u32, u32, Vec<u8>)> {
    unsafe {
        let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
        let texture: ID3D11Texture2D = access.GetInterface()?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut desc);
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: desc.Width,
            Height: desc.Height,
            MipLevels: 1,
            ArraySize: 1,
            Format: desc.Format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging: Option<ID3D11Texture2D> = None;
        device.CreateTexture2D(&staging_desc, None, Some(&mut staging))?;
        let staging = staging.ok_or_else(|| Error::from_hresult(E_FAIL))?;
        context.CopyResource(&staging, &texture);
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

pub fn write_bmp(path: &std::path::Path, width: u32, height: u32, bgra: &[u8]) -> std::io::Result<()> {
    let row_bytes = width as usize * 4;
    let pixel_size = row_bytes * height as usize;
    let file_size = 14 + 40 + pixel_size;
    let mut out = Vec::with_capacity(file_size);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(file_size as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(height as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(pixel_size as u32).to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    for y in (0..height as usize).rev() {
        out.extend_from_slice(&bgra[y * row_bytes..(y + 1) * row_bytes]);
    }
    std::fs::write(path, out)
}
