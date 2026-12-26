#[cfg(feature = "dxgi-capture")]
use windows::core::Interface;
use windows::core::BOOL;
#[cfg(feature = "dxgi-capture")]
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Foundation::{LPARAM, RECT};
#[cfg(feature = "dxgi-capture")]
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
#[cfg(feature = "dxgi-capture")]
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
#[cfg(feature = "dxgi-capture")]
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
#[cfg(feature = "dxgi-capture")]
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput, IDXGIOutput1, IDXGIOutput5,
    IDXGIOutputDuplication, IDXGIResource, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_INVALID_CALL,
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EnumDisplayMonitors,
    GetDC, GetMonitorInfoW, ReleaseDC, SelectObject, SetStretchBltMode, StretchBlt, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, COLORONCOLOR, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, HMONITOR,
    MONITORINFOEXW, SRCCOPY,
};

use crate::color::{sample_bgra8_frame_with_mode, SampleStats};
use crate::config::AmbienceMode;

const MONITORINFOF_PRIMARY: u32 = 1;
const GDI_DST_W: i32 = 32;
const GDI_DST_H: i32 = 18;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorInfo {
    /// Stable Windows GDI display name, e.g. `\\.\DISPLAY1`.
    pub id: String,
    pub rect: (i32, i32, i32, i32), // left, top, right, bottom
    pub width: u32,
    pub height: u32,
    pub is_primary: bool,
}

impl MonitorInfo {
    pub fn menu_label(&self) -> String {
        let short = self.id.trim_start_matches(r"\\.\");
        if self.is_primary {
            format!("{short} ({}x{}, Primary)", self.width, self.height)
        } else {
            format!("{short} ({}x{})", self.width, self.height)
        }
    }
}

#[derive(Debug)]
pub enum CaptureError {
    NoMonitor,
    AccessLost,
    UnsupportedFormat(i32),
    Dxgi(String),
}

unsafe extern "system" fn enum_monitor_cb(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _lprect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let out = &mut *(lparam.0 as *mut Vec<MonitorInfo>);
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if GetMonitorInfoW(hmonitor, &mut info.monitorInfo as *mut _ as *mut _).as_bool() {
        let r = info.monitorInfo.rcMonitor;
        let width = (r.right - r.left).unsigned_abs();
        let height = (r.bottom - r.top).unsigned_abs();
        let id = utf16_z_to_string(&info.szDevice);
        let is_primary = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0
            || (r.left == 0 && r.top == 0);
        out.push(MonitorInfo {
            id,
            rect: (r.left, r.top, r.right, r.bottom),
            width,
            height,
            is_primary,
        });
    }
    BOOL(1)
}

/// Enumerate attached desktop monitors via Win32 `EnumDisplayMonitors` without loading DXGI/D3D11.
pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    let mut result: Vec<MonitorInfo> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(enum_monitor_cb),
            LPARAM(&mut result as *mut _ as isize),
        );
    }
    result.sort_by(|a, b| (!a.is_primary).cmp(&(!b.is_primary)).then(a.id.cmp(&b.id)));
    result
}

fn resolve_monitor(preferred_monitor_id: &str) -> Option<MonitorInfo> {
    let monitors = enumerate_monitors();
    if !preferred_monitor_id.is_empty() {
        if let Some(m) = monitors.iter().find(|m| m.id == preferred_monitor_id) {
            return Some(m.clone());
        }
    }
    monitors
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| monitors.first())
        .cloned()
}

/// Persistent ultra-lightweight 64x36 GDI screen capturer (~9 KB buffer, zero D3D11/DXGI DLLs).
/// Reuses one memory DC and DIB section across frames so idle RAM stays minimal.
pub struct GdiCapturer {
    pub monitor_id: String,
    rect: (i32, i32, i32, i32),
    mem_dc: HDC,
    dib: HBITMAP,
    old_obj: HGDIOBJ,
    bits: *mut core::ffi::c_void,
}

unsafe impl Send for GdiCapturer {}

impl GdiCapturer {
    pub fn open(preferred_monitor_id: &str) -> Result<Self, CaptureError> {
        let mon = resolve_monitor(preferred_monitor_id).ok_or(CaptureError::NoMonitor)?;
        unsafe {
            let screen_dc = GetDC(None);
            if screen_dc.0.is_null() {
                return Err(CaptureError::NoMonitor);
            }
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            if mem_dc.0.is_null() {
                ReleaseDC(None, screen_dc);
                return Err(CaptureError::Dxgi("CreateCompatibleDC failed".into()));
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: GDI_DST_W,
                    biHeight: -GDI_DST_H, // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let dib = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
                .map_err(|e| {
                    let _ = DeleteDC(mem_dc);
                    ReleaseDC(None, screen_dc);
                    CaptureError::Dxgi(format!("CreateDIBSection failed: {e}"))
                })?;

            ReleaseDC(None, screen_dc);

            if bits.is_null() {
                let _ = DeleteObject(dib.into());
                let _ = DeleteDC(mem_dc);
                return Err(CaptureError::Dxgi("null DIB bits".into()));
            }

            let old_obj = SelectObject(mem_dc, dib.into());
            let _ = SetStretchBltMode(mem_dc, COLORONCOLOR);

            Ok(Self {
                monitor_id: mon.id,
                rect: mon.rect,
                mem_dc,
                dib,
                old_obj,
                bits,
            })
        }
    }

    pub fn sample_frame(&mut self, mode: AmbienceMode, sat_boost: f32) -> Option<SampleStats> {
        let (left, top, right, bottom) = self.rect;
        let src_w = right - left;
        let src_h = bottom - top;
        if src_w <= 0 || src_h <= 0 {
            return None;
        }
        unsafe {
            let screen_dc = GetDC(None);
            if screen_dc.0.is_null() {
                return None;
            }
            let ok = if src_w == GDI_DST_W && src_h == GDI_DST_H {
                BitBlt(
                    self.mem_dc,
                    0,
                    0,
                    GDI_DST_W,
                    GDI_DST_H,
                    Some(screen_dc),
                    left,
                    top,
                    SRCCOPY,
                )
                .is_ok()
            } else {
                StretchBlt(
                    self.mem_dc,
                    0,
                    0,
                    GDI_DST_W,
                    GDI_DST_H,
                    Some(screen_dc),
                    left,
                    top,
                    src_w,
                    src_h,
                    SRCCOPY,
                )
                .as_bool()
            };
            ReleaseDC(None, screen_dc);

            if !ok {
                return None;
            }

            let row_pitch = (GDI_DST_W * 4) as usize;
            let len = row_pitch * (GDI_DST_H as usize);
            let slice = std::slice::from_raw_parts(self.bits as *const u8, len);
            Some(sample_bgra8_frame_with_mode(
                slice,
                GDI_DST_W as usize,
                GDI_DST_H as usize,
                row_pitch,
                mode,
                sat_boost,
            ))
        }
    }
}

impl Drop for GdiCapturer {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.mem_dc, self.old_obj);
            let _ = DeleteObject(self.dib.into());
            let _ = DeleteDC(self.mem_dc);
        }
    }
}

#[cfg(feature = "dxgi-capture")]
struct FrameReleaseGuard<'a> {
    dupl: &'a IDXGIOutputDuplication,
}

#[cfg(feature = "dxgi-capture")]
impl Drop for FrameReleaseGuard<'_> {
    fn drop(&mut self) {
        unsafe {
            let _ = self.dupl.ReleaseFrame();
        }
    }
}

/// Optional DXGI Desktop Duplication backend (compiled only with `--features dxgi-capture`).
#[cfg(feature = "dxgi-capture")]
pub struct DxgiCapturer {
    pub monitor_id: String,
    _device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    staging: Option<(ID3D11Texture2D, u32, u32, i32)>,
}

#[cfg(feature = "dxgi-capture")]
impl DxgiCapturer {
    pub fn open(preferred_monitor_id: &str) -> Result<Self, CaptureError> {
        let factory = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }
            .map_err(|e| CaptureError::Dxgi(format!("CreateDXGIFactory1: {e}")))?;

        let mut chosen: Option<(IDXGIAdapter1, IDXGIOutput, String)> = None;
        let mut fallback_primary: Option<(IDXGIAdapter1, IDXGIOutput, String)> = None;
        let mut fallback_any: Option<(IDXGIAdapter1, IDXGIOutput, String)> = None;

        let mut adapter_idx = 0;
        while let Ok(adapter) = unsafe { factory.EnumAdapters1(adapter_idx) } {
            adapter_idx += 1;
            let mut output_idx = 0;
            while let Ok(output) = unsafe { adapter.EnumOutputs(output_idx) } {
                output_idx += 1;
                let Ok(desc) = (unsafe { output.GetDesc() }) else {
                    continue;
                };
                if !desc.AttachedToDesktop.as_bool() {
                    continue;
                }
                let id = utf16_z_to_string(&desc.DeviceName);
                let is_primary =
                    desc.DesktopCoordinates.left == 0 && desc.DesktopCoordinates.top == 0;
                if !preferred_monitor_id.is_empty() && id == preferred_monitor_id {
                    chosen = Some((adapter.clone(), output.clone(), id));
                    break;
                }
                if is_primary && fallback_primary.is_none() {
                    fallback_primary = Some((adapter.clone(), output.clone(), id.clone()));
                }
                if fallback_any.is_none() {
                    fallback_any = Some((adapter.clone(), output.clone(), id));
                }
            }
            if chosen.is_some() {
                break;
            }
        }

        let (adapter, output, monitor_id) = chosen
            .or(fallback_primary)
            .or(fallback_any)
            .ok_or(CaptureError::NoMonitor)?;

        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        unsafe {
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .map_err(|e| CaptureError::Dxgi(format!("D3D11CreateDevice: {e}")))?;
        }
        let device = device.ok_or_else(|| CaptureError::Dxgi("null ID3D11Device".into()))?;
        let context = context.ok_or_else(|| CaptureError::Dxgi("null ID3D11DeviceContext".into()))?;

        let duplication = if let Ok(output5) = output.cast::<IDXGIOutput5>() {
            let formats = [DXGI_FORMAT_B8G8R8A8_UNORM];
            unsafe { output5.DuplicateOutput1(&device, 0, &formats) }.or_else(|_| {
                let output1 = output
                    .cast::<IDXGIOutput1>()
                    .map_err(|e| CaptureError::Dxgi(format!("cast IDXGIOutput1: {e}")))?;
                unsafe { output1.DuplicateOutput(&device) }
                    .map_err(|e| CaptureError::Dxgi(format!("DuplicateOutput: {e}")))
            })?
        } else {
            let output1 = output
                .cast::<IDXGIOutput1>()
                .map_err(|e| CaptureError::Dxgi(format!("cast IDXGIOutput1: {e}")))?;
            unsafe { output1.DuplicateOutput(&device) }
                .map_err(|e| CaptureError::Dxgi(format!("DuplicateOutput: {e}")))?
        };

        Ok(Self {
            monitor_id,
            _device: device,
            context,
            duplication,
            staging: None,
        })
    }

    pub fn sample_frame(
        &mut self,
        timeout_ms: u32,
        mode: AmbienceMode,
        sat_boost: f32,
    ) -> Result<Option<SampleStats>, CaptureError> {
        let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        let hr = unsafe {
            self.duplication
                .AcquireNextFrame(timeout_ms, &mut frame_info, &mut resource)
        };

        if let Err(err) = hr {
            let code = err.code();
            if code == DXGI_ERROR_WAIT_TIMEOUT {
                return Ok(None);
            }
            if code == DXGI_ERROR_ACCESS_LOST || code == DXGI_ERROR_INVALID_CALL {
                return Err(CaptureError::AccessLost);
            }
            return Err(CaptureError::Dxgi(format!("AcquireNextFrame: {err}")));
        }

        let _release = FrameReleaseGuard {
            dupl: &self.duplication,
        };

        let resource = resource.ok_or_else(|| CaptureError::Dxgi("null DXGI resource".into()))?;
        let texture: ID3D11Texture2D = resource
            .cast()
            .map_err(|e| CaptureError::Dxgi(format!("cast ID3D11Texture2D: {e}")))?;

        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut desc) };

        if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
            return Err(CaptureError::UnsupportedFormat(desc.Format.0));
        }

        let need_new_staging = match &self.staging {
            None => true,
            Some((_, w, h, f)) => *w != desc.Width || *h != desc.Height || *f != desc.Format.0,
        };

        if need_new_staging {
            let mut staging_desc = desc;
            staging_desc.Usage = D3D11_USAGE_STAGING;
            staging_desc.BindFlags = 0;
            staging_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            staging_desc.MiscFlags = 0;
            staging_desc.MipLevels = 1;
            staging_desc.ArraySize = 1;
            staging_desc.SampleDesc.Count = 1;
            staging_desc.SampleDesc.Quality = 0;

            let mut tex_out: Option<ID3D11Texture2D> = None;
            unsafe {
                self._device
                    .CreateTexture2D(&staging_desc, None, Some(&mut tex_out))
                    .map_err(|e| CaptureError::Dxgi(format!("CreateTexture2D staging: {e}")))?;
            }
            let staging_tex =
                tex_out.ok_or_else(|| CaptureError::Dxgi("null staging texture".into()))?;
            self.staging = Some((staging_tex, desc.Width, desc.Height, desc.Format.0));
        }

        let (staging_tex, width, height, _) = self.staging.as_ref().unwrap();
        let stats = unsafe {
            self.context.CopyResource(staging_tex, &texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(staging_tex, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| CaptureError::Dxgi(format!("Map staging: {e}")))?;

            let row_pitch = mapped.RowPitch as usize;
            let len = row_pitch.saturating_mul(*height as usize);
            let slice = std::slice::from_raw_parts(mapped.pData as *const u8, len);
            let s = sample_bgra8_frame_with_mode(
                slice,
                *width as usize,
                *height as usize,
                row_pitch,
                mode,
                sat_boost,
            );

            self.context.Unmap(staging_tex, 0);
            s
        };

        Ok(Some(stats))
    }
}

fn utf16_z_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}
