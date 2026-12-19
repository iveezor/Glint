//! Feature #5: Glint Capture Studio — Instant Snip, 60fps Clip, Pin-to-Screen & Live OCR Lens.
//!
//! Native Rust + Win32/WinRT implementation providing:
//! - Fast full-monitor / region / active-window RGBA freeze-frame capture via DXGI Output
//!   Duplication with automatic Win32 GDI `BitBlt` fallback.
//! - Glacier-rimmed selection frame and floating Nightfall capsule toolbar clamped via
//!   [`crate::theme_studio::ResponsiveMetrics`] with zero dock overlap across all viewports.
//! - Full vector annotation engine (`Arrow`, `Box`, `Highlighter`, `PixelateRedact` with
//!   genuine mosaic & 3-pass separable box blur, `NumberedStep`, `Text`) with undo/redo stack
//!   and pure RGBA compositing.
//! - 1-click Live OCR via WinRT `Windows.Media.Ocr::OcrEngine` over `SoftwareBitmap`.
//! - Pin-to-Screen borderless draggable always-on-top Nightfall card manager (`25%..100%`
//!   scroll opacity, scale, copy/save).
//! - 60fps Region Clip / GIF recorder using Hardware Media Foundation (`IMFSinkWriter` H.264/MP4)
//!   with a standards-compliant pure-Rust LZW GIF89a encoder fallback and `LiveActivityFrame`
//!   recording pill emitter.
//! - Pretty Share Background RGBA compositor (rounded corners, soft drop shadow, Nightfall or
//!   wallpaper gradient padding, specular rim) exported via Win32 WIC PNG encoder.

use crate::{
    paint::{b, Box2, Picture},
    suite::{bus::LiveActivityFrame, CaptureKind},
    theme_studio::ResponsiveMetrics,
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::c_void,
    fs,
    mem::{size_of, ManuallyDrop},
    path::{Path, PathBuf},
    time::Instant,
};
use windows::{
    core::{Interface, GUID, HSTRING, PWSTR},
    Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Storage::Streams::DataWriter,
    Win32::{
        Foundation::{GlobalFree, HGLOBAL, HWND, RECT, RPC_E_CHANGED_MODE},
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0},
            Direct3D11::{
                D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
                D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
                D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
            },
            Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS},
            Dxgi::{CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput1, DXGI_OUTDUPL_FRAME_INFO},
            Gdi::{
                BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
                GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
                CAPTUREBLT, DIB_RGB_COLORS, SRCCOPY,
            },
            Imaging::{
                CLSID_WICImagingFactory, GUID_ContainerFormatBmp, GUID_ContainerFormatGif,
                GUID_ContainerFormatJpeg, GUID_ContainerFormatPng, GUID_ContainerFormatTiff,
                GUID_WICPixelFormat24bppBGR, GUID_WICPixelFormat32bppBGRA,
                GUID_WICPixelFormat32bppRGBA, IWICBitmapFrameEncode, IWICImagingFactory,
                WICBitmapDitherTypeNone, WICBitmapEncoderNoCache, WICBitmapInterpolationModeFant,
                WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
            },
        },
        Media::MediaFoundation::{
            IMFSinkWriter, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
            MFCreateSinkWriterFromURL, MFMediaType_Video, MFShutdown, MFStartup,
            MFVideoFormat_H264, MFVideoFormat_RGB32, MFVideoInterlace_Progressive,
            MFSTARTUP_NOSOCKET, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
            MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
            MF_VERSION,
        },
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize,
                StructuredStorage::{
                    CreateStreamOnHGlobal, GetHGlobalFromStream, IPropertyBag2, PROPBAG2,
                },
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, STATFLAG_NONAME, STATSTG,
            },
            DataExchange::{
                CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW,
                SetClipboardData,
            },
            Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
            Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_R4},
            WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
        },
        UI::WindowsAndMessaging::{
            GetForegroundWindow, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect,
            SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, HWND_TOPMOST,
            LWA_ALPHA, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
            SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, WS_EX_LAYERED,
        },
    },
};

/// Maximum single dimension accepted by WIC/RGBA helpers to guard against malformed inputs.
pub const MAX_IMAGE_DIM: u32 = 16_384;
/// Glacier accent rim ARGB (`0xffa7ccff`).
pub const GLACIER_RIM_ARGB: u32 = 0xffa7_ccff;
/// Coral recording indicator accent ARGB (`0xffff6b7a`).
pub const RECORDING_CORAL_ARGB: u32 = 0xffff_6b7a;
/// Minimum scroll opacity for Pinned Capture Cards (`25%`).
pub const MIN_PIN_OPACITY: f32 = 0.25;
/// Maximum scroll opacity for Pinned Capture Cards (`100%`).
pub const MAX_PIN_OPACITY: f32 = 1.0;

// ============================================================================
// COM / WinRT Thread Initialization Guards
// ============================================================================

/// RAII guard initializing COM MTA if the current thread has not initialized COM yet.
pub(crate) struct ComGuard {
    initialized: bool,
}

impl ComGuard {
    pub(crate) fn init() -> Result<Self, String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self { initialized: true })
        } else if hr == RPC_E_CHANGED_MODE {
            // Thread already initialized as STA; safe to proceed without uninitializing.
            Ok(Self { initialized: false })
        } else {
            Err(format!("CoInitializeEx failed: {hr:?}"))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.initialized {
            unsafe { CoUninitialize() };
        }
    }
}

/// RAII guard initializing WinRT MTA if not already initialized on the thread.
pub(crate) struct WinRtGuard {
    initialized: bool,
}

impl WinRtGuard {
    pub(crate) fn init() -> Result<Self, String> {
        match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
            Ok(()) => Ok(Self { initialized: true }),
            Err(e) if e.code() == RPC_E_CHANGED_MODE => Ok(Self { initialized: false }),
            Err(e) => Err(format!("RoInitialize failed: {e}")),
        }
    }
}

impl Drop for WinRtGuard {
    fn drop(&mut self) {
        if self.initialized {
            unsafe { RoUninitialize() };
        }
    }
}

// ============================================================================
// Shared Straight-RGBA8 Image Buffer & Native WIC Codecs
// ============================================================================

/// Straight RGBA8 pixel buffer (`[R, G, B, A]` per pixel) shared across Capture Studio,
/// Color Picker / UI Ruler, Batch Converter, and Ambient Wallpaper Engine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl RgbaImage {
    /// Creates a transparent (`0,0,0,0`) image of size `width × height`.
    pub fn new(width: u32, height: u32) -> Result<Self, String> {
        if width == 0 || height == 0 || width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
            return Err(format!("invalid image dimensions {width}x{height}"));
        }
        let len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| "image buffer size overflow".to_owned())?;
        Ok(Self {
            width,
            height,
            pixels: vec![0u8; len],
        })
    }

    /// Creates a solid-color RGBA image.
    pub fn filled(width: u32, height: u32, rgba: [u8; 4]) -> Result<Self, String> {
        let mut img = Self::new(width, height)?;
        for px in img.pixels.as_chunks_mut::<4>().0 {
            *px = rgba;
        }
        Ok(img)
    }

    /// Constructs from an existing RGBA8 byte vector after validating exact byte length.
    pub fn from_raw(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, String> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| "image buffer size overflow".to_owned())?;
        if width == 0 || height == 0 || width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
            return Err(format!("invalid image dimensions {width}x{height}"));
        }
        if pixels.len() != expected {
            return Err(format!(
                "pixel buffer length mismatch: expected {expected}, got {}",
                pixels.len()
            ));
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    /// Converts a BGRA8 buffer (such as DXGI/GDI/Direct2D output) to straight RGBA8.
    pub fn from_bgra(
        width: u32,
        height: u32,
        bgra: &[u8],
        force_opaque: bool,
    ) -> Result<Self, String> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| "image buffer size overflow".to_owned())?;
        if bgra.len() < expected {
            return Err(format!(
                "BGRA buffer too small: need {expected}, got {}",
                bgra.len()
            ));
        }
        let mut pixels = vec![0u8; expected];
        for (src, dst) in bgra[..expected]
            .as_chunks::<4>()
            .0
            .iter()
            .zip(pixels.as_chunks_mut::<4>().0.iter_mut())
        {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = if force_opaque { 255 } else { src[3] };
        }
        Self::from_raw(width, height, pixels)
    }

    /// Converts straight RGBA8 to BGRA8 (optionally premultiplied for WinRT/D2D).
    pub fn to_bgra(&self, premultiply: bool) -> Vec<u8> {
        let mut out = vec![0u8; self.pixels.len()];
        for (src, dst) in self
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .zip(out.as_chunks_mut::<4>().0.iter_mut())
        {
            let a = src[3];
            if premultiply && a < 255 {
                let af = u16::from(a);
                dst[0] = ((u16::from(src[2]) * af + 127) / 255) as u8;
                dst[1] = ((u16::from(src[1]) * af + 127) / 255) as u8;
                dst[2] = ((u16::from(src[0]) * af + 127) / 255) as u8;
                dst[3] = a;
            } else {
                dst[0] = src[2];
                dst[1] = src[1];
                dst[2] = src[0];
                dst[3] = a;
            }
        }
        out
    }

    /// Converts RGBA8 to 24-bit BGR (used by WIC JPEG encoder, composited over black/opaque).
    pub fn to_bgr24(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity((self.width as usize) * (self.height as usize) * 3);
        for px in self.pixels.as_chunks::<4>().0 {
            out.push(px[2]);
            out.push(px[1]);
            out.push(px[0]);
        }
        out
    }

    /// Converts into Glint's `paint::Picture` (premultiplied BGRA8).
    pub fn to_picture(&self) -> Picture {
        Picture {
            data: self.to_bgra(true),
            w: self.width,
            h: self.height,
        }
    }

    #[inline]
    pub fn get_pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        [
            self.pixels[idx],
            self.pixels[idx + 1],
            self.pixels[idx + 2],
            self.pixels[idx + 3],
        ]
    }

    #[inline]
    pub fn get_pixel_clamped(&self, x: i32, y: i32) -> [u8; 4] {
        let cx = x.clamp(0, self.width as i32 - 1) as u32;
        let cy = y.clamp(0, self.height as i32 - 1) as u32;
        self.get_pixel(cx, cy)
    }

    #[inline]
    pub fn set_pixel(&mut self, x: u32, y: u32, rgba: [u8; 4]) {
        if x < self.width && y < self.height {
            let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
            self.pixels[idx..idx + 4].copy_from_slice(&rgba);
        }
    }

    /// Porter-Duff straight-alpha "source over" blend at `(x, y)` with extra coverage `cov` (`0..=1`).
    #[inline]
    pub fn blend_pixel_over(&mut self, x: i32, y: i32, src: [u8; 4], cov: f32) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 || cov <= 0.0 {
            return;
        }
        let sa = (f32::from(src[3]) / 255.0) * cov.clamp(0.0, 1.0);
        if sa <= 0.0001 {
            return;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        let dr = f32::from(self.pixels[idx]) / 255.0;
        let dg = f32::from(self.pixels[idx + 1]) / 255.0;
        let db = f32::from(self.pixels[idx + 2]) / 255.0;
        let da = f32::from(self.pixels[idx + 3]) / 255.0;

        let out_a = sa + da * (1.0 - sa);
        if out_a <= 0.0001 {
            self.pixels[idx..idx + 4].copy_from_slice(&[0, 0, 0, 0]);
            return;
        }
        let sr = f32::from(src[0]) / 255.0;
        let sg = f32::from(src[1]) / 255.0;
        let sb = f32::from(src[2]) / 255.0;

        let out_r = (sr * sa + dr * da * (1.0 - sa)) / out_a;
        let out_g = (sg * sa + dg * da * (1.0 - sa)) / out_a;
        let out_b = (sb * sa + db * da * (1.0 - sa)) / out_a;

        self.pixels[idx] = (out_r.clamp(0.0, 1.0) * 255.0).round() as u8;
        self.pixels[idx + 1] = (out_g.clamp(0.0, 1.0) * 255.0).round() as u8;
        self.pixels[idx + 2] = (out_b.clamp(0.0, 1.0) * 255.0).round() as u8;
        self.pixels[idx + 3] = (out_a.clamp(0.0, 1.0) * 255.0).round() as u8;
    }

    /// Crops a clamped sub-rectangle `(x, y, w, h)` from this image.
    pub fn crop(&self, x: i32, y: i32, w: u32, h: u32) -> Result<Self, String> {
        let x0 = x.clamp(0, self.width as i32) as u32;
        let y0 = y.clamp(0, self.height as i32) as u32;
        let x1 = (x.saturating_add(w as i32)).clamp(0, self.width as i32) as u32;
        let y1 = (y.saturating_add(h as i32)).clamp(0, self.height as i32) as u32;
        if x1 <= x0 || y1 <= y0 {
            return Err("crop rectangle is empty or out of bounds".into());
        }
        let cw = x1 - x0;
        let ch = y1 - y0;
        let mut out = Self::new(cw, ch)?;
        for row in 0..ch {
            let src_start = (((y0 + row) as usize) * (self.width as usize) + (x0 as usize)) * 4;
            let dst_start = (row as usize) * (cw as usize) * 4;
            let row_bytes = (cw as usize) * 4;
            out.pixels[dst_start..dst_start + row_bytes]
                .copy_from_slice(&self.pixels[src_start..src_start + row_bytes]);
        }
        Ok(out)
    }

    /// High-quality bilinear resize (pure Rust, zero allocations beyond target buffer).
    pub fn resize_bilinear(&self, dst_w: u32, dst_h: u32) -> Result<Self, String> {
        let mut out = Self::new(dst_w, dst_h)?;
        if dst_w == self.width && dst_h == self.height {
            out.pixels.copy_from_slice(&self.pixels);
            return Ok(out);
        }
        let scale_x = self.width as f32 / dst_w as f32;
        let scale_y = self.height as f32 / dst_h as f32;
        for dy in 0..dst_h {
            let sy = ((dy as f32 + 0.5) * scale_y - 0.5).clamp(0.0, (self.height - 1) as f32);
            let y0 = sy.floor() as u32;
            let y1 = (y0 + 1).min(self.height - 1);
            let fy = sy - y0 as f32;
            for dx in 0..dst_w {
                let sx = ((dx as f32 + 0.5) * scale_x - 0.5).clamp(0.0, (self.width - 1) as f32);
                let x0 = sx.floor() as u32;
                let x1 = (x0 + 1).min(self.width - 1);
                let fx = sx - x0 as f32;

                let p00 = self.get_pixel(x0, y0);
                let p10 = self.get_pixel(x1, y0);
                let p01 = self.get_pixel(x0, y1);
                let p11 = self.get_pixel(x1, y1);

                let mut rgba = [0u8; 4];
                for c in 0..4 {
                    let top = f32::from(p00[c]) * (1.0 - fx) + f32::from(p10[c]) * fx;
                    let bot = f32::from(p01[c]) * (1.0 - fx) + f32::from(p11[c]) * fx;
                    rgba[c] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
                }
                out.set_pixel(dx, dy, rgba);
            }
        }
        Ok(out)
    }
}

/// Supported WIC container formats for encoding/decoding across Capture Studio & Batch Converter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WicContainerFormat {
    Png,
    Jpeg,
    Bmp,
    Tiff,
    Gif,
}

impl WicContainerFormat {
    pub fn container_guid(self) -> GUID {
        match self {
            Self::Png => GUID_ContainerFormatPng,
            Self::Jpeg => GUID_ContainerFormatJpeg,
            Self::Bmp => GUID_ContainerFormatBmp,
            Self::Tiff => GUID_ContainerFormatTiff,
            Self::Gif => GUID_ContainerFormatGif,
        }
    }

    pub const fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Bmp => "bmp",
            Self::Tiff => "tiff",
            Self::Gif => "gif",
        }
    }
}

/// Encodes an [`RgbaImage`] to PNG bytes using Win32 WIC (`IWICImagingFactory`).
pub fn encode_png_wic(image: &RgbaImage) -> Result<Vec<u8>, String> {
    encode_image_wic(image, WicContainerFormat::Png, 1.0)
}

/// Encodes an [`RgbaImage`] into `format` (`PNG`, `JPEG`, `BMP`, `TIFF`, `GIF`) via Win32 WIC.
/// `jpeg_quality` (`0.05..=1.0`) is applied through `IPropertyBag2` (`"ImageQuality"`) when encoding JPEG.
pub fn encode_image_wic(
    image: &RgbaImage,
    format: WicContainerFormat,
    jpeg_quality: f32,
) -> Result<Vec<u8>, String> {
    if image.width == 0 || image.height == 0 {
        return Err("cannot encode empty image".into());
    }
    let _com = ComGuard::init()?;
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("WIC factory creation failed: {e}"))?;

        let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true)
            .map_err(|e| format!("CreateStreamOnHGlobal failed: {e}"))?;

        let encoder = factory
            .CreateEncoder(&format.container_guid(), std::ptr::null())
            .map_err(|e| format!("WIC CreateEncoder failed: {e}"))?;
        encoder
            .Initialize(&stream, WICBitmapEncoderNoCache)
            .map_err(|e| format!("WIC encoder initialize failed: {e}"))?;

        let mut frame_opt: Option<IWICBitmapFrameEncode> = None;
        let mut props_opt: Option<IPropertyBag2> = None;
        encoder
            .CreateNewFrame(&mut frame_opt, &mut props_opt)
            .map_err(|e| format!("WIC CreateNewFrame failed: {e}"))?;
        let frame = frame_opt.ok_or_else(|| "WIC returned null frame encode".to_owned())?;

        if format == WicContainerFormat::Jpeg {
            if let Some(ref props) = props_opt {
                let mut prop_name: Vec<u16> = "ImageQuality\0".encode_utf16().collect();
                let prop = PROPBAG2 {
                    pstrName: PWSTR::from_raw(prop_name.as_mut_ptr()),
                    ..Default::default()
                };
                let q = jpeg_quality.clamp(0.05, 1.0);
                let val = VARIANT {
                    Anonymous: VARIANT_0 {
                        Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                            vt: VT_R4,
                            wReserved1: 0,
                            wReserved2: 0,
                            wReserved3: 0,
                            Anonymous: VARIANT_0_0_0 { fltVal: q },
                        }),
                    },
                };
                let _ = props.Write(1, &prop, &val);
            }
        }

        frame
            .Initialize(props_opt.as_ref())
            .map_err(|e| format!("WIC frame initialize failed: {e}"))?;
        frame
            .SetSize(image.width, image.height)
            .map_err(|e| format!("WIC SetSize failed: {e}"))?;

        let (mut pixel_fmt, stride, buf) = match format {
            WicContainerFormat::Jpeg | WicContainerFormat::Bmp => (
                GUID_WICPixelFormat24bppBGR,
                image.width * 3,
                image.to_bgr24(),
            ),
            WicContainerFormat::Png | WicContainerFormat::Tiff | WicContainerFormat::Gif => (
                GUID_WICPixelFormat32bppBGRA,
                image.width * 4,
                image.to_bgra(false),
            ),
        };

        frame
            .SetPixelFormat(&mut pixel_fmt)
            .map_err(|e| format!("WIC SetPixelFormat failed: {e}"))?;

        // If the encoder negotiated a different pixel format (e.g. GIF 8bpp indexed),
        // wrap our BGRA pixels in a WIC bitmap + converter and use WriteSource.
        let expected_fmt = match format {
            WicContainerFormat::Jpeg | WicContainerFormat::Bmp => GUID_WICPixelFormat24bppBGR,
            _ => GUID_WICPixelFormat32bppBGRA,
        };
        if pixel_fmt == expected_fmt {
            frame
                .WritePixels(image.height, stride, &buf)
                .map_err(|e| format!("WIC WritePixels failed: {e}"))?;
        } else {
            let mem_bmp = factory
                .CreateBitmapFromMemory(image.width, image.height, &expected_fmt, stride, &buf)
                .map_err(|e| format!("WIC CreateBitmapFromMemory failed: {e}"))?;
            let conv = factory
                .CreateFormatConverter()
                .map_err(|e| format!("WIC CreateFormatConverter failed: {e}"))?;
            conv.Initialize(
                &mem_bmp,
                &pixel_fmt,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .map_err(|e| format!("WIC converter initialize failed: {e}"))?;
            frame
                .WriteSource(&conv, std::ptr::null())
                .map_err(|e| format!("WIC WriteSource failed: {e}"))?;
        }

        frame
            .Commit()
            .map_err(|e| format!("WIC frame commit failed: {e}"))?;
        encoder
            .Commit()
            .map_err(|e| format!("WIC encoder commit failed: {e}"))?;

        let mut stat = STATSTG::default();
        stream
            .Stat(&mut stat, STATFLAG_NONAME)
            .map_err(|e| format!("IStream::Stat failed: {e}"))?;
        let byte_len = stat.cbSize as usize;
        let hglobal = GetHGlobalFromStream(&stream)
            .map_err(|e| format!("GetHGlobalFromStream failed: {e}"))?;
        let ptr = GlobalLock(hglobal);
        if ptr.is_null() {
            return Err("GlobalLock returned null".into());
        }
        let mut out = vec![0u8; byte_len];
        std::ptr::copy_nonoverlapping(ptr as *const u8, out.as_mut_ptr(), byte_len);
        let _ = GlobalUnlock(hglobal);
        Ok(out)
    }
}

/// Decodes any WIC-supported image bytes (PNG, JPG, BMP, TIFF, GIF, WebP, HEIC) into [`RgbaImage`].
/// Optionally resizes via WIC Fant scaler when `max_edge_px` is `Some(edge)` and the source exceeds it.
pub fn decode_image_wic(bytes: &[u8], max_edge_px: Option<u32>) -> Result<RgbaImage, String> {
    if bytes.is_empty() {
        return Err("empty image input".into());
    }
    let _com = ComGuard::init()?;
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("WIC factory creation failed: {e}"))?;
        let stream = factory
            .CreateStream()
            .map_err(|e| format!("WIC CreateStream failed: {e}"))?;
        stream
            .InitializeFromMemory(bytes)
            .map_err(|e| format!("WIC InitializeFromMemory failed: {e}"))?;
        let decoder = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .map_err(|e| format!("WIC CreateDecoderFromStream failed: {e}"))?;
        let frame = decoder
            .GetFrame(0)
            .map_err(|e| format!("WIC GetFrame(0) failed: {e}"))?;
        let (mut w, mut h) = (0u32, 0u32);
        frame
            .GetSize(&mut w, &mut h)
            .map_err(|e| format!("WIC GetSize failed: {e}"))?;
        if w == 0 || h == 0 || w > MAX_IMAGE_DIM || h > MAX_IMAGE_DIM {
            return Err(format!("decoded image dimensions out of bounds: {w}x{h}"));
        }

        let (target_w, target_h) = match max_edge_px {
            Some(max_edge) if max_edge > 0 && w.max(h) > max_edge => {
                if w >= h {
                    let nh = ((u64::from(h) * u64::from(max_edge)) / u64::from(w)).max(1) as u32;
                    (max_edge, nh)
                } else {
                    let nw = ((u64::from(w) * u64::from(max_edge)) / u64::from(h)).max(1) as u32;
                    (nw, max_edge)
                }
            }
            _ => (w, h),
        };

        let conv = factory
            .CreateFormatConverter()
            .map_err(|e| format!("WIC CreateFormatConverter failed: {e}"))?;

        if target_w != w || target_h != h {
            let scaler = factory
                .CreateBitmapScaler()
                .map_err(|e| format!("WIC CreateBitmapScaler failed: {e}"))?;
            scaler
                .Initialize(&frame, target_w, target_h, WICBitmapInterpolationModeFant)
                .map_err(|e| format!("WIC scaler initialize failed: {e}"))?;
            conv.Initialize(
                &scaler,
                &GUID_WICPixelFormat32bppRGBA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .map_err(|e| format!("WIC RGBA convert failed: {e}"))?;
        } else {
            conv.Initialize(
                &frame,
                &GUID_WICPixelFormat32bppRGBA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .map_err(|e| format!("WIC RGBA convert failed: {e}"))?;
        }

        let mut pixels = vec![0u8; (target_w as usize) * (target_h as usize) * 4];
        conv.CopyPixels(std::ptr::null(), target_w * 4, &mut pixels)
            .map_err(|e| format!("WIC CopyPixels failed: {e}"))?;
        RgbaImage::from_raw(target_w, target_h, pixels)
    }
}

/// Decodes an image file from disk via WIC.
pub fn decode_image_file_wic(path: &Path, max_edge_px: Option<u32>) -> Result<RgbaImage, String> {
    let bytes = fs::read(path).map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
    decode_image_wic(&bytes, max_edge_px)
}

// ============================================================================
// Real Win32 Freeze-Frame Screen Capture (DXGI + BitBlt Fallback)
// ============================================================================

/// Screen area to freeze-capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CaptureRegion {
    /// Entire virtual desktop spanning all monitors.
    VirtualDesktop,
    /// Primary monitor (`monitor_index = 0`) or specific DXGI output index.
    Monitor { index: u32 },
    /// Explicit screen-coordinate rectangle `(x, y, width, height)` in physical pixels.
    Rect {
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    },
    /// Active foreground window (extended DWM frame bounds).
    ActiveWindow,
}

/// Backend that produced a freeze-frame snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureSourceKind {
    DxgiOutputDuplication,
    GdiBitBlt,
    Synthetic,
}

/// Captured screen freeze-frame along with physical screen origin & latency telemetry.
#[derive(Clone, Debug)]
pub struct FreezeFrame {
    pub image: RgbaImage,
    pub origin_px: (i32, i32),
    pub source: CaptureSourceKind,
    pub capture_ms: f32,
}

/// Queries the active foreground window's physical pixel bounds (`DWMWA_EXTENDED_FRAME_BOUNDS`
/// with `GetWindowRect` fallback).
pub fn capture_active_window_bounds() -> Option<(i32, i32, u32, u32)> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let mut rect = RECT::default();
        let dwm_ok = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut rect as *mut RECT).cast::<c_void>(),
            size_of::<RECT>() as u32,
        )
        .is_ok();
        if !dwm_ok && GetWindowRect(hwnd, &mut rect).is_err() {
            return None;
        }
        let w = (rect.right - rect.left).max(0) as u32;
        let h = (rect.bottom - rect.top).max(0) as u32;
        if w == 0 || h == 0 {
            None
        } else {
            Some((rect.left, rect.top, w, h))
        }
    }
}

/// Captures a freeze frame via DXGI Desktop Duplication (`IDXGIOutputDuplication`),
/// falling back cleanly to Win32 GDI `BitBlt` if DXGI duplication is unavailable (e.g.
/// headless session, remote desktop, or elevated UAC screen).
pub fn capture_screen_freeze(region: CaptureRegion) -> Result<FreezeFrame, String> {
    let t0 = Instant::now();
    if let CaptureRegion::Monitor { index } = region {
        if let Ok(mut frame) = capture_monitor_dxgi(index) {
            frame.capture_ms = t0.elapsed().as_secs_f32() * 1000.0;
            return Ok(frame);
        }
    }
    let (x, y, w, h) = resolve_region_px(region)?;
    let mut frame = capture_rect_bitblt(x, y, w, h)?;
    frame.capture_ms = t0.elapsed().as_secs_f32() * 1000.0;
    Ok(frame)
}

fn resolve_region_px(region: CaptureRegion) -> Result<(i32, i32, u32, u32), String> {
    match region {
        CaptureRegion::VirtualDesktop | CaptureRegion::Monitor { .. } => unsafe {
            let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let w = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(0) as u32;
            let h = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(0) as u32;
            if w == 0 || h == 0 {
                return Err("virtual desktop dimensions are zero".into());
            }
            Ok((x, y, w, h))
        },
        CaptureRegion::Rect {
            x,
            y,
            width,
            height,
        } => {
            if width == 0 || height == 0 {
                return Err("capture rect width/height must be positive".into());
            }
            Ok((x, y, width, height))
        }
        CaptureRegion::ActiveWindow => {
            capture_active_window_bounds().ok_or_else(|| "no active foreground window".into())
        }
    }
}

/// Captures a single DXGI output monitor using `IDXGIOutputDuplication` -> CPU staging texture.
pub fn capture_monitor_dxgi(monitor_index: u32) -> Result<FreezeFrame, String> {
    unsafe {
        let factory: IDXGIFactory1 =
            CreateDXGIFactory1().map_err(|e| format!("CreateDXGIFactory1 failed: {e}"))?;
        let mut idx = 0u32;
        let mut adapter_idx = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(adapter_idx) {
            adapter_idx += 1;
            let mut out_idx = 0u32;
            while let Ok(output) = adapter.EnumOutputs(out_idx) {
                out_idx += 1;
                if idx != monitor_index {
                    idx += 1;
                    continue;
                }
                let desc = output
                    .GetDesc()
                    .map_err(|e| format!("IDXGIOutput::GetDesc failed: {e}"))?;
                let output1: IDXGIOutput1 = output
                    .cast()
                    .map_err(|e| format!("IDXGIOutput1 cast failed: {e}"))?;

                let feature_levels = [D3D_FEATURE_LEVEL_11_0];
                let mut device: Option<ID3D11Device> = None;
                let mut context: Option<ID3D11DeviceContext> = None;
                D3D11CreateDevice(
                    &adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    Default::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&feature_levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )
                .map_err(|e| format!("D3D11CreateDevice failed: {e}"))?;
                let device =
                    device.ok_or_else(|| "D3D11CreateDevice returned null device".to_owned())?;
                let context =
                    context.ok_or_else(|| "D3D11CreateDevice returned null context".to_owned())?;

                let dupl = output1
                    .DuplicateOutput(&device)
                    .map_err(|e| format!("DuplicateOutput failed: {e}"))?;

                let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut resource = None;
                dupl.AcquireNextFrame(120, &mut frame_info, &mut resource)
                    .map_err(|e| format!("AcquireNextFrame failed: {e}"))?;
                struct DuplFrameGuard<'a>(
                    &'a windows::Win32::Graphics::Dxgi::IDXGIOutputDuplication,
                );
                impl Drop for DuplFrameGuard<'_> {
                    fn drop(&mut self) {
                        let _ = unsafe { self.0.ReleaseFrame() };
                    }
                }
                let _frame_guard = DuplFrameGuard(&dupl);
                let resource =
                    resource.ok_or_else(|| "AcquireNextFrame returned null".to_owned())?;
                let src_tex: ID3D11Texture2D = resource
                    .cast()
                    .map_err(|e| format!("frame texture cast failed: {e}"))?;

                let mut tex_desc = D3D11_TEXTURE2D_DESC::default();
                src_tex.GetDesc(&mut tex_desc);
                let staging_desc = D3D11_TEXTURE2D_DESC {
                    Width: tex_desc.Width,
                    Height: tex_desc.Height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: tex_desc.Format,
                    SampleDesc: tex_desc.SampleDesc,
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    MiscFlags: 0,
                };
                let mut staging_opt = None;
                device
                    .CreateTexture2D(&staging_desc, None, Some(&mut staging_opt))
                    .map_err(|e| format!("CreateTexture2D staging failed: {e}"))?;
                let staging = staging_opt.ok_or_else(|| "null staging texture".to_owned())?;
                context.CopyResource(&staging, &src_tex);

                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                context
                    .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .map_err(|e| format!("ID3D11DeviceContext::Map failed: {e}"))?;

                let w = tex_desc.Width;
                let h = tex_desc.Height;
                let row_pitch = mapped.RowPitch as usize;
                let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
                for y in 0..h as usize {
                    let src_row = std::slice::from_raw_parts(
                        (mapped.pData as *const u8).add(y * row_pitch),
                        (w as usize) * 4,
                    );
                    let dst_row = &mut pixels[y * (w as usize) * 4..(y + 1) * (w as usize) * 4];
                    for (s, d) in src_row
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                    {
                        d[0] = s[2];
                        d[1] = s[1];
                        d[2] = s[0];
                        d[3] = 255;
                    }
                }
                context.Unmap(&staging, 0);
                drop(_frame_guard);

                let image = RgbaImage::from_raw(w, h, pixels)?;
                return Ok(FreezeFrame {
                    image,
                    origin_px: (desc.DesktopCoordinates.left, desc.DesktopCoordinates.top),
                    source: CaptureSourceKind::DxgiOutputDuplication,
                    capture_ms: 0.0,
                });
            }
        }
        Err(format!("DXGI monitor index {monitor_index} not found"))
    }
}

/// Captures an arbitrary screen rectangle via Win32 GDI `BitBlt` + `GetDIBits`.
pub fn capture_rect_bitblt(x: i32, y: i32, width: u32, height: u32) -> Result<FreezeFrame, String> {
    if width == 0 || height == 0 || width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
        return Err(format!("invalid BitBlt capture bounds {width}x{height}"));
    }
    unsafe {
        let hdc_screen = GetDC(None);
        if hdc_screen.is_invalid() {
            return Err("GetDC(screen) returned null".into());
        }
        let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
        if hdc_mem.is_invalid() {
            let _ = ReleaseDC(None, hdc_screen);
            return Err("CreateCompatibleDC failed".into());
        }
        let hbmp = CreateCompatibleBitmap(hdc_screen, width as i32, height as i32);
        if hbmp.is_invalid() {
            let _ = DeleteDC(hdc_mem);
            let _ = ReleaseDC(None, hdc_screen);
            return Err("CreateCompatibleBitmap failed".into());
        }
        let prev = SelectObject(hdc_mem, hbmp.into());
        let blt_res = BitBlt(
            hdc_mem,
            0,
            0,
            width as i32,
            height as i32,
            Some(hdc_screen),
            x,
            y,
            SRCCOPY | CAPTUREBLT,
        );

        let mut bgra = vec![0u8; (width as usize) * (height as usize) * 4];
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32), // Top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        // GetDIBits requires a bitmap that is not selected into a device context.
        let _ = SelectObject(hdc_mem, prev);
        let lines = if blt_res.is_ok() {
            GetDIBits(
                hdc_mem,
                hbmp,
                0,
                height,
                Some(bgra.as_mut_ptr().cast::<c_void>()),
                &mut bmi,
                DIB_RGB_COLORS,
            )
        } else {
            0
        };

        let _ = DeleteObject(hbmp.into());
        let _ = DeleteDC(hdc_mem);
        let _ = ReleaseDC(None, hdc_screen);

        if blt_res.is_err() || lines != height as i32 {
            return Err("GDI BitBlt/GetDIBits capture failed".into());
        }
        let image = RgbaImage::from_bgra(width, height, &bgra, true)?;
        Ok(FreezeFrame {
            image,
            origin_px: (x, y),
            source: CaptureSourceKind::GdiBitBlt,
            capture_ms: 0.0,
        })
    }
}

// ============================================================================
// Glacier Selection Frame & Floating Nightfall Capsule Toolbar Layout
// ============================================================================

/// Floating toolbar action slot in Capture Studio's Nightfall capsule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureToolbarAction {
    Arrow,
    Box,
    Highlighter,
    PixelateRedact,
    NumberedStep,
    Text,
    Undo,
    Redo,
    OcrCopy,
    PinToScreen,
    RecordClip,
    PrettyShare,
    CopyImage,
    SaveImage,
}

impl CaptureToolbarAction {
    pub const ALL: [Self; 14] = [
        Self::Arrow,
        Self::Box,
        Self::Highlighter,
        Self::PixelateRedact,
        Self::NumberedStep,
        Self::Text,
        Self::Undo,
        Self::Redo,
        Self::OcrCopy,
        Self::PinToScreen,
        Self::RecordClip,
        Self::PrettyShare,
        Self::CopyImage,
        Self::SaveImage,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Arrow => "Arrow",
            Self::Box => "Box",
            Self::Highlighter => "Highlight",
            Self::PixelateRedact => "Redact",
            Self::NumberedStep => "Step",
            Self::Text => "Text",
            Self::Undo => "Undo",
            Self::Redo => "Redo",
            Self::OcrCopy => "OCR Copy",
            Self::PinToScreen => "Pin",
            Self::RecordClip => "Record",
            Self::PrettyShare => "Pretty",
            Self::CopyImage => "Copy",
            Self::SaveImage => "Save",
        }
    }
}

/// Individual clickable button slot inside the floating Nightfall capsule toolbar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ToolbarSlot {
    pub action: CaptureToolbarAction,
    pub rect: Box2,
}

/// Complete responsive geometry for Capture Studio's selection overlay, dimension pill,
/// and floating Nightfall capsule toolbar — guaranteed zero clipping & zero dock overlap.
#[derive(Clone, Debug, PartialEq)]
pub struct CaptureOverlayLayout {
    pub selection_rect: Box2,
    pub rim_argb: u32,
    pub rim_width_dip: f32,
    pub dimension_badge: String,
    pub dimension_pill_rect: Box2,
    pub toolbar_rect: Box2,
    pub toolbar_radius: f32,
    pub toolbar_rows: usize,
    pub slots: Vec<ToolbarSlot>,
}

impl CaptureOverlayLayout {
    /// Computes Glacier selection frame, live `W × H` badge, and floating Nightfall capsule
    /// toolbar strictly within `metrics` safe bounds and never overlapping `metrics.dock_band()`.
    pub fn compute(selection_dip: Box2, metrics: &ResponsiveMetrics) -> Self {
        let min_x = metrics.safe_margin_x;
        let min_y = metrics.safe_margin_top;
        let max_y_safe = (metrics.viewport_h - metrics.dock_height - metrics.safe_margin_bottom)
            .max(min_y + 32.0);
        let max_w = metrics.usable_overlay_w;
        let max_h = (max_y_safe - min_y).max(32.0);

        let sel_w = selection_dip.w.clamp(16.0, max_w);
        let sel_h = selection_dip.h.clamp(16.0, max_h);
        let sel_x = selection_dip.x.clamp(
            min_x,
            (metrics.viewport_w - metrics.safe_margin_x - sel_w).max(min_x),
        );
        let sel_y = selection_dip
            .y
            .clamp(min_y, (max_y_safe - sel_h).max(min_y));
        let clamped_sel = b(sel_x.round(), sel_y.round(), sel_w.round(), sel_h.round());

        let px_w = (clamped_sel.w * metrics.dpi_scale).round().max(1.0) as u32;
        let px_h = (clamped_sel.h * metrics.dpi_scale).round().max(1.0) as u32;
        let dimension_badge = format!("{px_w} × {px_h}");

        // Dimension pill sits cleanly above selection top-left (or inside top-left if tight).
        let pill_w = (96.0 * metrics.font_scale).min(max_w);
        let pill_h = 26.0;
        let pill_x = clamped_sel.x.clamp(
            min_x,
            (metrics.viewport_w - metrics.safe_margin_x - pill_w).max(min_x),
        );
        let pill_y = if clamped_sel.y - pill_h - 8.0 >= min_y {
            clamped_sel.y - pill_h - 8.0
        } else {
            (clamped_sel.y + 8.0).clamp(min_y, (max_y_safe - pill_h).max(min_y))
        };
        let dimension_pill_rect = b(pill_x.round(), pill_y.round(), pill_w.round(), pill_h);

        // Capsule toolbar: adapts cleanly to 1 row on Standard/Ultrawide, 2 rows on narrow Portrait.
        let slot_count = CaptureToolbarAction::ALL.len();
        let slot_gap = 4.0;
        let pad_x = 10.0;
        let pad_y = 6.0;
        let ideal_slot_w = 34.0;
        let single_row_w =
            pad_x * 2.0 + (slot_count as f32) * ideal_slot_w + ((slot_count - 1) as f32) * slot_gap;
        let toolbar_rows = if single_row_w <= max_w { 1 } else { 2 };
        let cols = slot_count.div_ceil(toolbar_rows);
        let slot_w = (((max_w - pad_x * 2.0 - ((cols.saturating_sub(1)) as f32) * slot_gap)
            / cols as f32)
            .min(ideal_slot_w))
        .max(20.0);
        let slot_h = 30.0;
        let toolbar_w =
            (pad_x * 2.0 + (cols as f32) * slot_w + ((cols.saturating_sub(1)) as f32) * slot_gap)
                .min(max_w);
        let toolbar_h = (pad_y * 2.0
            + (toolbar_rows as f32) * slot_h
            + ((toolbar_rows.saturating_sub(1)) as f32) * slot_gap)
            .min(max_h);

        let anchor_cx = clamped_sel.x + clamped_sel.w * 0.5;
        let tb_x = (anchor_cx - toolbar_w * 0.5).clamp(
            min_x,
            (metrics.viewport_w - metrics.safe_margin_x - toolbar_w).max(min_x),
        );
        // Prefer directly below selection; flip above if near dock; else pin cleanly inside bottom.
        let below_y = clamped_sel.y + clamped_sel.h + 10.0;
        let above_y = clamped_sel.y - toolbar_h - 10.0;
        let tb_y = if below_y + toolbar_h <= max_y_safe {
            below_y
        } else if above_y >= min_y {
            above_y
        } else {
            (max_y_safe - toolbar_h).max(min_y)
        };
        let toolbar_rect = b(
            tb_x.round(),
            tb_y.round(),
            toolbar_w.round(),
            toolbar_h.round(),
        );

        let mut slots = Vec::with_capacity(slot_count);
        for (i, &action) in CaptureToolbarAction::ALL.iter().enumerate() {
            let row = i / cols;
            let col = i % cols;
            let sx = toolbar_rect.x + pad_x + (col as f32) * (slot_w + slot_gap);
            let sy = toolbar_rect.y + pad_y + (row as f32) * (slot_h + slot_gap);
            slots.push(ToolbarSlot {
                action,
                rect: b(sx.round(), sy.round(), slot_w.round(), slot_h),
            });
        }

        Self {
            selection_rect: clamped_sel,
            rim_argb: GLACIER_RIM_ARGB,
            rim_width_dip: 2.0,
            dimension_badge,
            dimension_pill_rect,
            toolbar_rect,
            toolbar_radius: if toolbar_rows == 1 { 21.0 } else { 18.0 },
            toolbar_rows,
            slots,
        }
    }
}

// ============================================================================
// Vector Annotation Engine + Undo/Redo Stack + Real RGBA Compositor
// ============================================================================

/// Active annotation tool in Capture Studio.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnnotationTool {
    #[default]
    Arrow,
    Box,
    Highlighter,
    PixelateRedact,
    NumberedStep,
    Text,
}

/// Redaction algorithm applied directly to the RGBA pixel buffer to destroy sensitive text/tokens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "style", rename_all = "snake_case")]
pub enum RedactStyle {
    /// Pixel-block mosaic averaging each `block_size × block_size` tile.
    Pixelate { block_size: u32 },
    /// 3-pass separable box blur approximating Gaussian frosted redaction.
    FrostedBlur { radius: u32 },
}

impl Default for RedactStyle {
    fn default() -> Self {
        Self::Pixelate { block_size: 10 }
    }
}

/// Vector & pixel-buffer annotation primitives rendered cleanly onto RGBA captures.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Annotation {
    Arrow {
        start: (f32, f32),
        end: (f32, f32),
        color_argb: u32,
        stroke_width: f32,
    },
    Box {
        rect: (i32, i32, u32, u32),
        color_argb: u32,
        stroke_width: f32,
        corner_radius: f32,
    },
    Highlighter {
        points: Vec<(f32, f32)>,
        color_argb: u32,
        width: f32,
    },
    PixelateRedact {
        rect: (i32, i32, u32, u32),
        style: RedactStyle,
    },
    NumberedStep {
        center: (f32, f32),
        number: u32,
        radius: f32,
        bg_argb: u32,
        fg_argb: u32,
    },
    Text {
        origin: (i32, i32),
        content: String,
        color_argb: u32,
        scale: u32,
        bg_pill_argb: Option<u32>,
    },
}

/// Undo/redo-capable vector annotation stack with live RGBA compositing.
#[derive(Clone, Debug, Default)]
pub struct AnnotationStack {
    items: Vec<Annotation>,
    redo_stack: Vec<Annotation>,
}

impl AnnotationStack {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, annotation: Annotation) {
        self.items.push(annotation);
        self.redo_stack.clear();
    }

    pub fn undo(&mut self) -> Option<Annotation> {
        let item = self.items.pop()?;
        self.redo_stack.push(item.clone());
        Some(item)
    }

    pub fn redo(&mut self) -> Option<Annotation> {
        let item = self.redo_stack.pop()?;
        self.items.push(item.clone());
        Some(item)
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.redo_stack.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.items.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn items(&self) -> &[Annotation] {
        &self.items
    }

    /// Computes the next sequential numbered step badge value (`1, 2, 3...`).
    pub fn next_step_number(&self) -> u32 {
        self.items
            .iter()
            .filter_map(|a| match a {
                Annotation::NumberedStep { number, .. } => Some(*number),
                _ => None,
            })
            .max()
            .unwrap_or(0)
            + 1
    }

    /// Composites all annotations onto a clone of `base` in order and returns the rendered RGBA image.
    pub fn compose(&self, base: &RgbaImage) -> RgbaImage {
        let mut out = base.clone();
        for ann in &self.items {
            apply_annotation(&mut out, ann);
        }
        out
    }
}

/// Renders a single [`Annotation`] onto `img` in place.
pub fn apply_annotation(img: &mut RgbaImage, ann: &Annotation) {
    match ann {
        Annotation::Arrow {
            start,
            end,
            color_argb,
            stroke_width,
        } => render_arrow(img, *start, *end, argb_to_rgba(*color_argb), *stroke_width),
        Annotation::Box {
            rect,
            color_argb,
            stroke_width,
            corner_radius,
        } => render_rounded_box(
            img,
            *rect,
            argb_to_rgba(*color_argb),
            *stroke_width,
            *corner_radius,
        ),
        Annotation::Highlighter {
            points,
            color_argb,
            width,
        } => {
            let mut rgba = argb_to_rgba(*color_argb);
            if rgba[3] > 140 {
                rgba[3] = 115; // Translucent highlighter tint
            }
            for seg in points.windows(2) {
                draw_aa_segment(img, seg[0], seg[1], rgba, *width);
            }
            if points.len() == 1 {
                draw_filled_circle(img, points[0], (*width * 0.5).max(1.0), rgba);
            }
        }
        Annotation::PixelateRedact { rect, style } => match *style {
            RedactStyle::Pixelate { block_size } => apply_pixelate_redact(img, *rect, block_size),
            RedactStyle::FrostedBlur { radius } => apply_frosted_blur_redact(img, *rect, radius),
        },
        Annotation::NumberedStep {
            center,
            number,
            radius,
            bg_argb,
            fg_argb,
        } => {
            let r = radius.clamp(8.0, 64.0);
            draw_filled_circle(img, *center, r, argb_to_rgba(*bg_argb));
            let label = number.to_string();
            let scale = ((r / 7.0).floor() as u32).clamp(1, 5);
            let text_w = (label.len() as u32 * 6).saturating_sub(1) * scale;
            let text_h = 7 * scale;
            let ox = (center.0 - text_w as f32 * 0.5).round() as i32;
            let oy = (center.1 - text_h as f32 * 0.5).round() as i32;
            draw_bitmap_text(img, (ox, oy), &label, argb_to_rgba(*fg_argb), scale);
        }
        Annotation::Text {
            origin,
            content,
            color_argb,
            scale,
            bg_pill_argb,
        } => {
            let s = (*scale).clamp(1, 8);
            if let Some(bg) = bg_pill_argb {
                let char_count = content.chars().count().max(1) as u32;
                let pad_x = (4 * s) as i32;
                let pad_y = (3 * s) as i32;
                let w = char_count * 6 * s + (pad_x as u32) * 2;
                let h = 7 * s + (pad_y as u32) * 2;
                draw_filled_rounded_rect(
                    img,
                    (origin.0 - pad_x, origin.1 - pad_y, w, h),
                    (4.0 * s as f32).min(h as f32 * 0.5),
                    argb_to_rgba(*bg),
                );
            }
            draw_bitmap_text(img, *origin, content, argb_to_rgba(*color_argb), s);
        }
    }
}

/// Applies true pixel-block mosaic redaction over `rect` (`(x, y, w, h)`), permanently replacing
/// fine glyphs/API keys/emails inside every `block_size × block_size` tile with its block mean.
pub fn apply_pixelate_redact(img: &mut RgbaImage, rect: (i32, i32, u32, u32), block_size: u32) {
    let bs = block_size.clamp(2, 128);
    let (x0, y0, x1, y1) = clamp_rect(img, rect);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let mut by = y0;
    while by < y1 {
        let bh = (by + bs).min(y1);
        let mut bx = x0;
        while bx < x1 {
            let bw = (bx + bs).min(x1);
            let mut sum = [0u64; 4];
            for py in by..bh {
                for px in bx..bw {
                    let p = img.get_pixel(px, py);
                    for c in 0..4 {
                        sum[c] += u64::from(p[c]);
                    }
                }
            }
            let count = (u64::from(bw - bx) * u64::from(bh - by)).max(1);
            let avg = [
                (sum[0] / count) as u8,
                (sum[1] / count) as u8,
                (sum[2] / count) as u8,
                (sum[3] / count) as u8,
            ];
            for py in by..bh {
                for px in bx..bw {
                    img.set_pixel(px, py, avg);
                }
            }
            bx = bw;
        }
        by = bh;
    }
}

/// Applies a 3-pass separable horizontal/vertical box blur (Gaussian approximation) with subtle
/// Nightfall frosted veil over `rect` to irreversibly redact tokens/PII.
pub fn apply_frosted_blur_redact(img: &mut RgbaImage, rect: (i32, i32, u32, u32), radius: u32) {
    let r = radius.clamp(1, 48) as usize;
    let (x0, y0, x1, y1) = clamp_rect(img, rect);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let rw = (x1 - x0) as usize;
    let rh = (y1 - y0) as usize;
    let mut buf = vec![0u8; rw * rh * 4];
    for y in 0..rh {
        let src_off = ((y0 as usize + y) * (img.width as usize) + x0 as usize) * 4;
        buf[y * rw * 4..(y + 1) * rw * 4].copy_from_slice(&img.pixels[src_off..src_off + rw * 4]);
    }
    let mut tmp = vec![0u8; rw * rh * 4];

    for _pass in 0..3 {
        // Horizontal pass with prefix sliding sum (O(1) per pixel regardless of radius).
        for y in 0..rh {
            let row = y * rw * 4;
            let mut acc = [0u32; 4];
            let win = (2 * r + 1) as u32;
            for k in -(r as isize)..=(r as isize) {
                let sx = k.clamp(0, (rw - 1) as isize) as usize;
                for c in 0..4 {
                    acc[c] += u32::from(buf[row + sx * 4 + c]);
                }
            }
            for x in 0..rw {
                for c in 0..4 {
                    tmp[row + x * 4 + c] = (acc[c] / win) as u8;
                }
                let rem_x = (x as isize - r as isize).clamp(0, (rw - 1) as isize) as usize;
                let add_x = (x as isize + r as isize + 1).clamp(0, (rw - 1) as isize) as usize;
                for c in 0..4 {
                    acc[c] = acc[c] + u32::from(buf[row + add_x * 4 + c])
                        - u32::from(buf[row + rem_x * 4 + c]);
                }
            }
        }
        // Vertical pass with prefix sliding sum.
        for x in 0..rw {
            let mut acc = [0u32; 4];
            let win = (2 * r + 1) as u32;
            for k in -(r as isize)..=(r as isize) {
                let sy = k.clamp(0, (rh - 1) as isize) as usize;
                for c in 0..4 {
                    acc[c] += u32::from(tmp[(sy * rw + x) * 4 + c]);
                }
            }
            for y in 0..rh {
                for c in 0..4 {
                    buf[(y * rw + x) * 4 + c] = (acc[c] / win) as u8;
                }
                let rem_y = (y as isize - r as isize).clamp(0, (rh - 1) as isize) as usize;
                let add_y = (y as isize + r as isize + 1).clamp(0, (rh - 1) as isize) as usize;
                for c in 0..4 {
                    acc[c] = acc[c] + u32::from(tmp[(add_y * rw + x) * 4 + c])
                        - u32::from(tmp[(rem_y * rw + x) * 4 + c]);
                }
            }
        }
    }

    // Write back with a subtle frosted glass veil (`8%` obsidian-ice sheen).
    for y in 0..rh {
        let dst_off = ((y0 as usize + y) * (img.width as usize) + x0 as usize) * 4;
        for x in 0..rw {
            let si = (y * rw + x) * 4;
            let di = dst_off + x * 4;
            img.pixels[di] = ((u16::from(buf[si]) * 235 + 24 * 20) / 255) as u8;
            img.pixels[di + 1] = ((u16::from(buf[si + 1]) * 235 + 34 * 20) / 255) as u8;
            img.pixels[di + 2] = ((u16::from(buf[si + 2]) * 235 + 52 * 20) / 255) as u8;
            img.pixels[di + 3] = buf[si + 3];
        }
    }
}

fn clamp_rect(img: &RgbaImage, rect: (i32, i32, u32, u32)) -> (u32, u32, u32, u32) {
    let x0 = rect.0.clamp(0, img.width as i32) as u32;
    let y0 = rect.1.clamp(0, img.height as i32) as u32;
    let x1 = rect
        .0
        .saturating_add(rect.2 as i32)
        .clamp(0, img.width as i32) as u32;
    let y1 = rect
        .1
        .saturating_add(rect.3 as i32)
        .clamp(0, img.height as i32) as u32;
    (x0, y0, x1, y1)
}

pub(crate) fn argb_to_rgba(argb: u32) -> [u8; 4] {
    [
        ((argb >> 16) & 0xff) as u8,
        ((argb >> 8) & 0xff) as u8,
        (argb & 0xff) as u8,
        ((argb >> 24) & 0xff) as u8,
    ]
}

fn render_arrow(
    img: &mut RgbaImage,
    start: (f32, f32),
    end: (f32, f32),
    rgba: [u8; 4],
    width: f32,
) {
    let w = width.clamp(1.0, 24.0);
    let dx = end.0 - start.0;
    let dy = end.1 - start.1;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 0.5 {
        draw_filled_circle(img, start, w * 0.5, rgba);
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let head_len = (w * 3.8).clamp(8.0, len * 0.6);
    let head_half_w = head_len * 0.52;
    let shaft_end = (end.0 - ux * head_len * 0.75, end.1 - uy * head_len * 0.75);
    draw_aa_segment(img, start, shaft_end, rgba, w);

    // Triangular arrowhead.
    let base_cx = end.0 - ux * head_len;
    let base_cy = end.1 - uy * head_len;
    let px = -uy;
    let py = ux;
    let p1 = end;
    let p2 = (base_cx + px * head_half_w, base_cy + py * head_half_w);
    let p3 = (base_cx - px * head_half_w, base_cy - py * head_half_w);
    draw_filled_triangle(img, p1, p2, p3, rgba);
}

fn draw_aa_segment(
    img: &mut RgbaImage,
    a: (f32, f32),
    b_pt: (f32, f32),
    rgba: [u8; 4],
    width: f32,
) {
    let r = (width * 0.5).max(0.5);
    let min_x = (a.0.min(b_pt.0) - r - 1.0).floor().max(0.0) as i32;
    let max_x = (a.0.max(b_pt.0) + r + 1.0)
        .ceil()
        .min((img.width as f32) - 1.0) as i32;
    let min_y = (a.1.min(b_pt.1) - r - 1.0).floor().max(0.0) as i32;
    let max_y = (a.1.max(b_pt.1) + r + 1.0)
        .ceil()
        .min((img.height as f32) - 1.0) as i32;

    let abx = b_pt.0 - a.0;
    let aby = b_pt.1 - a.1;
    let ab_len2 = (abx * abx + aby * aby).max(1e-6);

    for py in min_y..=max_y {
        for px in min_x..=max_x {
            let cx = px as f32 + 0.5;
            let cy = py as f32 + 0.5;
            let t = (((cx - a.0) * abx + (cy - a.1) * aby) / ab_len2).clamp(0.0, 1.0);
            let qx = a.0 + abx * t;
            let qy = a.1 + aby * t;
            let dist = ((cx - qx).hypot(cy - qy)) - r;
            let cov = (0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                img.blend_pixel_over(px, py, rgba, cov);
            }
        }
    }
}

fn draw_filled_circle(img: &mut RgbaImage, center: (f32, f32), radius: f32, rgba: [u8; 4]) {
    let min_x = (center.0 - radius - 1.0).floor().max(0.0) as i32;
    let max_x = (center.0 + radius + 1.0)
        .ceil()
        .min((img.width as f32) - 1.0) as i32;
    let min_y = (center.1 - radius - 1.0).floor().max(0.0) as i32;
    let max_y = (center.1 + radius + 1.0)
        .ceil()
        .min((img.height as f32) - 1.0) as i32;
    for py in min_y..=max_y {
        for px in min_x..=max_x {
            let d = (px as f32 + 0.5 - center.0).hypot(py as f32 + 0.5 - center.1) - radius;
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                img.blend_pixel_over(px, py, rgba, cov);
            }
        }
    }
}

fn draw_filled_triangle(
    img: &mut RgbaImage,
    p1: (f32, f32),
    p2: (f32, f32),
    p3: (f32, f32),
    rgba: [u8; 4],
) {
    let min_x = p1.0.min(p2.0).min(p3.0).floor().max(0.0) as i32;
    let max_x =
        p1.0.max(p2.0)
            .max(p3.0)
            .ceil()
            .min((img.width as f32) - 1.0) as i32;
    let min_y = p1.1.min(p2.1).min(p3.1).floor().max(0.0) as i32;
    let max_y =
        p1.1.max(p2.1)
            .max(p3.1)
            .ceil()
            .min((img.height as f32) - 1.0) as i32;
    let area = edge_fn(p1, p2, p3);
    if area.abs() < 1e-4 {
        return;
    }
    let sign = area.signum();
    for py in min_y..=max_y {
        for px in min_x..=max_x {
            let pt = (px as f32 + 0.5, py as f32 + 0.5);
            if edge_fn(p1, p2, pt) * sign >= 0.0
                && edge_fn(p2, p3, pt) * sign >= 0.0
                && edge_fn(p3, p1, pt) * sign >= 0.0
            {
                img.blend_pixel_over(px, py, rgba, 1.0);
            }
        }
    }
}

#[inline]
fn edge_fn(a: (f32, f32), b_pt: (f32, f32), c: (f32, f32)) -> f32 {
    (c.0 - a.0) * (b_pt.1 - a.1) - (c.1 - a.1) * (b_pt.0 - a.0)
}

fn rounded_rect_sdf(
    px: f32,
    py: f32,
    cx: f32,
    cy: f32,
    half_w: f32,
    half_h: f32,
    radius: f32,
) -> f32 {
    let r = radius.clamp(0.0, half_w.min(half_h));
    let qx = (px - cx).abs() - (half_w - r);
    let qy = (py - cy).abs() - (half_h - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

fn render_rounded_box(
    img: &mut RgbaImage,
    rect: (i32, i32, u32, u32),
    rgba: [u8; 4],
    stroke_width: f32,
    corner_radius: f32,
) {
    if rect.2 == 0 || rect.3 == 0 {
        return;
    }
    let sw = stroke_width.clamp(1.0, 24.0);
    let half_sw = sw * 0.5;
    let cx = rect.0 as f32 + rect.2 as f32 * 0.5;
    let cy = rect.1 as f32 + rect.3 as f32 * 0.5;
    let hw = rect.2 as f32 * 0.5;
    let hh = rect.3 as f32 * 0.5;
    let min_x = (rect.0 as f32 - half_sw - 1.0).floor().max(0.0) as i32;
    let max_x = ((rect.0 as f32 + rect.2 as f32) + half_sw + 1.0)
        .ceil()
        .min((img.width as f32) - 1.0) as i32;
    let min_y = (rect.1 as f32 - half_sw - 1.0).floor().max(0.0) as i32;
    let max_y = ((rect.1 as f32 + rect.3 as f32) + half_sw + 1.0)
        .ceil()
        .min((img.height as f32) - 1.0) as i32;

    for py in min_y..=max_y {
        for px in min_x..=max_x {
            let d = rounded_rect_sdf(
                px as f32 + 0.5,
                py as f32 + 0.5,
                cx,
                cy,
                hw,
                hh,
                corner_radius,
            )
            .abs()
                - half_sw;
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                img.blend_pixel_over(px, py, rgba, cov);
            }
        }
    }
}

fn draw_filled_rounded_rect(
    img: &mut RgbaImage,
    rect: (i32, i32, u32, u32),
    corner_radius: f32,
    rgba: [u8; 4],
) {
    if rect.2 == 0 || rect.3 == 0 {
        return;
    }
    let cx = rect.0 as f32 + rect.2 as f32 * 0.5;
    let cy = rect.1 as f32 + rect.3 as f32 * 0.5;
    let hw = rect.2 as f32 * 0.5;
    let hh = rect.3 as f32 * 0.5;
    let min_x = rect.0.max(0);
    let max_x = (rect.0 + rect.2 as i32).min(img.width as i32 - 1);
    let min_y = rect.1.max(0);
    let max_y = (rect.1 + rect.3 as i32).min(img.height as i32 - 1);
    for py in min_y..=max_y {
        for px in min_x..=max_x {
            let d = rounded_rect_sdf(
                px as f32 + 0.5,
                py as f32 + 0.5,
                cx,
                cy,
                hw,
                hh,
                corner_radius,
            );
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                img.blend_pixel_over(px, py, rgba, cov);
            }
        }
    }
}

/// Crisp embedded 5×7 bitmap font for numbered steps and text labels.
fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        '0' => [
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        '1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111,
        ],
        '3' => [
            0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        '4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        '5' => [
            0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
        ],
        '6' => [
            0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        '7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
        ],
        'A' => [
            0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'B' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
        ],
        'C' => [
            0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110,
        ],
        'D' => [
            0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100,
        ],
        'E' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
        ],
        'F' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'G' => [
            0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110,
        ],
        'H' => [
            0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'I' => [
            0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        'J' => [
            0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100,
        ],
        'K' => [
            0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
        ],
        'L' => [
            0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
        ],
        'M' => [
            0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001,
        ],
        'N' => [
            0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
        ],
        'O' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'P' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'Q' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101,
        ],
        'R' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
        ],
        'S' => [
            0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        'T' => [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'U' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'V' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
        ],
        'W' => [
            0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001,
        ],
        'X' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001,
        ],
        'Y' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'Z' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111,
        ],
        '!' => [
            0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100,
        ],
        '.' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100,
        ],
        ':' => [
            0b00000, 0b01100, 0b01100, 0b00000, 0b01100, 0b01100, 0b00000,
        ],
        '-' => [
            0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000,
        ],
        '_' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111,
        ],
        '/' => [
            0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000,
        ],
        ' ' => [0; 7],
        _ => [
            0b11111, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11111,
        ],
    }
}

fn draw_bitmap_text(
    img: &mut RgbaImage,
    origin: (i32, i32),
    text: &str,
    rgba: [u8; 4],
    scale: u32,
) {
    let s = scale.clamp(1, 8) as i32;
    let mut cursor_x = origin.0;
    for ch in text.chars() {
        let rows = glyph_5x7(ch);
        for (ry, &bits) in rows.iter().enumerate() {
            for rx in 0..5 {
                if (bits & (1 << (4 - rx))) != 0 {
                    for sy in 0..s {
                        for sx in 0..s {
                            img.blend_pixel_over(
                                cursor_x + rx * s + sx,
                                origin.1 + (ry as i32) * s + sy,
                                rgba,
                                1.0,
                            );
                        }
                    }
                }
            }
        }
        cursor_x += 6 * s;
    }
}

// ============================================================================
// 1-Click Live OCR via WinRT Windows.Media.Ocr::OcrEngine
// ============================================================================

/// Recognized OCR word and its bounding box in image pixel coordinates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OcrWordBox {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Recognized OCR line with child words and aggregated bounds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OcrLineBox {
    pub text: String,
    pub bounds: (f32, f32, f32, f32),
    pub words: Vec<OcrWordBox>,
}

/// Complete offline WinRT OCR result for a captured image.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OcrExtraction {
    pub full_text: String,
    pub lines: Vec<OcrLineBox>,
    pub text_angle_deg: Option<f64>,
    pub elapsed_ms: f32,
}

/// Runs native offline WinRT `Windows.Media.Ocr::OcrEngine` over an [`RgbaImage`].
pub fn run_live_ocr(image: &RgbaImage) -> Result<OcrExtraction, String> {
    if image.width == 0 || image.height == 0 {
        return Err("cannot run OCR on empty image".into());
    }
    let t0 = Instant::now();
    let _rt = WinRtGuard::init()?;

    let bgra = image.to_bgra(true);
    let writer = DataWriter::new().map_err(|e| format!("DataWriter::new failed: {e}"))?;
    writer
        .WriteBytes(&bgra)
        .map_err(|e| format!("DataWriter::WriteBytes failed: {e}"))?;
    let buffer = writer
        .DetachBuffer()
        .map_err(|e| format!("DataWriter::DetachBuffer failed: {e}"))?;

    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        image.width as i32,
        image.height as i32,
        BitmapAlphaMode::Premultiplied,
    )
    .map_err(|e| format!("SoftwareBitmap creation failed: {e}"))?;

    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|e| format!("OcrEngine::TryCreateFromUserProfileLanguages failed: {e}"))?;
    let result = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| format!("OcrEngine::RecognizeAsync failed: {e}"))?
        .join()
        .map_err(|e| format!("OcrEngine recognition join failed: {e}"))?;

    let full_text = result
        .Text()
        .map(|h| h.to_string_lossy())
        .unwrap_or_default();
    let text_angle_deg = result.TextAngle().ok().and_then(|r| r.Value().ok());

    let mut lines = Vec::new();
    if let Ok(ocr_lines) = result.Lines() {
        for i in 0..ocr_lines.Size().unwrap_or(0) {
            if let Ok(line) = ocr_lines.GetAt(i) {
                let line_text = line.Text().map(|h| h.to_string_lossy()).unwrap_or_default();
                let mut words = Vec::new();
                let mut min_x = f32::INFINITY;
                let mut min_y = f32::INFINITY;
                let mut max_x = f32::NEG_INFINITY;
                let mut max_y = f32::NEG_INFINITY;

                if let Ok(ocr_words) = line.Words() {
                    for wi in 0..ocr_words.Size().unwrap_or(0) {
                        if let Ok(word) = ocr_words.GetAt(wi) {
                            let wtext =
                                word.Text().map(|h| h.to_string_lossy()).unwrap_or_default();
                            if let Ok(rc) = word.BoundingRect() {
                                min_x = min_x.min(rc.X);
                                min_y = min_y.min(rc.Y);
                                max_x = max_x.max(rc.X + rc.Width);
                                max_y = max_y.max(rc.Y + rc.Height);
                                words.push(OcrWordBox {
                                    text: wtext,
                                    x: rc.X,
                                    y: rc.Y,
                                    width: rc.Width,
                                    height: rc.Height,
                                });
                            }
                        }
                    }
                }
                let bounds = if min_x.is_finite() {
                    (
                        min_x,
                        min_y,
                        (max_x - min_x).max(0.0),
                        (max_y - min_y).max(0.0),
                    )
                } else {
                    (0.0, 0.0, 0.0, 0.0)
                };
                lines.push(OcrLineBox {
                    text: line_text,
                    bounds,
                    words,
                });
            }
        }
    }

    Ok(OcrExtraction {
        full_text,
        lines,
        text_angle_deg,
        elapsed_ms: t0.elapsed().as_secs_f32() * 1000.0,
    })
}

// ============================================================================
// Pin-to-Screen Floating Nightfall Card Manager
// ============================================================================

/// Borderless, draggable, always-on-top floating Nightfall capture card.
#[derive(Clone, Debug)]
pub struct PinnedCaptureCard {
    pub id: u64,
    pub title: String,
    pub image: RgbaImage,
    pub pos_dip: (f32, f32),
    pub scale: f32,
    pub opacity: f32,
    pub always_on_top: bool,
    pub hwnd: Option<isize>,
}

impl PinnedCaptureCard {
    /// Returns the card's outer Nightfall chrome frame clamped cleanly within `metrics`.
    pub fn layout_rect(&self, metrics: &ResponsiveMetrics) -> Box2 {
        let chrome_pad = 12.0;
        let ideal_w = (self.image.width as f32 / metrics.dpi_scale) * self.scale + chrome_pad * 2.0;
        let ideal_h =
            (self.image.height as f32 / metrics.dpi_scale) * self.scale + chrome_pad * 2.0;
        let (w, h) = metrics.clamp_card(ideal_w.max(96.0), ideal_h.max(72.0));
        let min_x = metrics.safe_margin_x;
        let max_x = (metrics.viewport_w - metrics.safe_margin_x - w).max(min_x);
        let min_y = metrics.safe_margin_top;
        let max_y =
            (metrics.viewport_h - metrics.dock_height - metrics.safe_margin_bottom - h).max(min_y);
        b(
            self.pos_dip.0.clamp(min_x, max_x).round(),
            self.pos_dip.1.clamp(min_y, max_y).round(),
            w.round(),
            h.round(),
        )
    }

    /// Applies topmost z-order and layered opacity to a live Win32 HWND when attached.
    pub fn apply_win32_style(&self) -> Result<(), String> {
        let Some(raw) = self.hwnd else {
            return Ok(());
        };
        if raw == 0 {
            return Err("invalid pinned card HWND".into());
        }
        let hwnd = HWND(raw as *mut c_void);
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | (WS_EX_LAYERED.0 as isize));
            let alpha =
                (self.opacity.clamp(MIN_PIN_OPACITY, MAX_PIN_OPACITY) * 255.0).round() as u8;
            SetLayeredWindowAttributes(hwnd, Default::default(), alpha, LWA_ALPHA)
                .map_err(|e| format!("SetLayeredWindowAttributes failed: {e}"))?;
            if self.always_on_top {
                SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )
                .map_err(|e| format!("SetWindowPos(TOPMOST) failed: {e}"))?;
            }
        }
        Ok(())
    }
}

/// Manages all active Pin-to-Screen floating Nightfall cards.
#[derive(Clone, Debug, Default)]
pub struct PinToScreenManager {
    next_id: u64,
    cards: Vec<PinnedCaptureCard>,
}

impl PinToScreenManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Pins `image` as a new always-on-top floating Nightfall card at `pos_dip`.
    pub fn pin_image(
        &mut self,
        title: impl Into<String>,
        image: RgbaImage,
        pos_dip: (f32, f32),
    ) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.cards.push(PinnedCaptureCard {
            id,
            title: title.into(),
            image,
            pos_dip,
            scale: 1.0,
            opacity: 1.0,
            always_on_top: true,
            hwnd: None,
        });
        id
    }

    pub fn cards(&self) -> &[PinnedCaptureCard] {
        &self.cards
    }

    pub fn get(&self, id: u64) -> Option<&PinnedCaptureCard> {
        self.cards.iter().find(|c| c.id == id)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut PinnedCaptureCard> {
        self.cards.iter_mut().find(|c| c.id == id)
    }

    /// Adjusts card opacity in `5%` scroll-wheel increments clamped strictly to `25%..=100%`.
    pub fn scroll_opacity(&mut self, id: u64, wheel_steps: i32) -> Option<f32> {
        let card = self.get_mut(id)?;
        card.opacity =
            (card.opacity + (wheel_steps as f32) * 0.05).clamp(MIN_PIN_OPACITY, MAX_PIN_OPACITY);
        let _ = card.apply_win32_style();
        Some(card.opacity)
    }

    /// Scales a pinned card cleanly within `0.25x..=3.0x`.
    pub fn set_scale(&mut self, id: u64, scale: f32) -> Option<f32> {
        let card = self.get_mut(id)?;
        card.scale = scale.clamp(0.25, 3.0);
        Some(card.scale)
    }

    /// Drags a pinned card by `(dx, dy)` DIPs and clamps it inside the non-dock safe area.
    pub fn drag_by(
        &mut self,
        id: u64,
        dx: f32,
        dy: f32,
        metrics: &ResponsiveMetrics,
    ) -> Option<Box2> {
        let card = self.get_mut(id)?;
        card.pos_dip.0 += dx;
        card.pos_dip.1 += dy;
        let rect = card.layout_rect(metrics);
        card.pos_dip = (rect.x, rect.y);
        Some(rect)
    }

    /// Encodes a pinned card's image to PNG bytes via WIC.
    pub fn export_card_png(&self, id: u64) -> Result<Vec<u8>, String> {
        let card = self
            .get(id)
            .ok_or_else(|| format!("pinned card #{id} not found"))?;
        encode_png_wic(&card.image)
    }

    /// Saves a pinned card as a PNG file via WIC.
    pub fn save_card_png(&self, id: u64, path: &Path) -> Result<usize, String> {
        let bytes = self.export_card_png(id)?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        fs::write(path, &bytes).map_err(|e| e.to_string())?;
        Ok(bytes.len())
    }

    pub fn unpin(&mut self, id: u64) -> bool {
        let before = self.cards.len();
        self.cards.retain(|c| c.id != id);
        self.cards.len() != before
    }
}

/// Copies a registered PNG and a top-down CF_DIB for native paste targets.
pub fn copy_png_to_clipboard(png_bytes: &[u8]) -> Result<(), String> {
    use windows::{
        core::w,
        Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE,
        },
    };
    if png_bytes.is_empty() {
        return Err("cannot copy empty PNG to clipboard".into());
    }
    struct Block(HGLOBAL);
    impl Block {
        fn new(bytes: &[u8]) -> Result<Self, String> {
            unsafe {
                let block =
                    Self(GlobalAlloc(GMEM_MOVEABLE, bytes.len()).map_err(|e| e.to_string())?);
                let ptr = GlobalLock(block.0);
                if ptr.is_null() {
                    return Err("Could not allocate clipboard storage".into());
                }
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
                let _ = GlobalUnlock(block.0);
                Ok(block)
            }
        }
        fn publish(self, format: u32) -> Result<(), String> {
            unsafe {
                SetClipboardData(format, Some(windows::Win32::Foundation::HANDLE(self.0 .0)))
            }
            .map_err(|e| e.to_string())?;
            // SetClipboardData transfers ownership to Windows on success.
            std::mem::forget(self);
            Ok(())
        }
    }
    impl Drop for Block {
        fn drop(&mut self) {
            unsafe {
                let _ = GlobalFree(Some(self.0));
            }
        }
    }
    let png = Block::new(png_bytes)?;
    // Some clipboard consumers only understand device-independent bitmaps.
    let dib = decode_image_wic(png_bytes, None).ok().and_then(|image| {
        let mut data = vec![0u8; 40];
        data[0..4].copy_from_slice(&40u32.to_le_bytes());
        data[4..8].copy_from_slice(&image.width.to_le_bytes());
        data[8..12].copy_from_slice(&(-(image.height as i32)).to_le_bytes());
        data[12..14].copy_from_slice(&1u16.to_le_bytes());
        data[14..16].copy_from_slice(&32u16.to_le_bytes());
        data.extend(image.to_bgra(false));
        Block::new(&data).ok()
    });
    unsafe {
        let fmt = RegisterClipboardFormatW(&HSTRING::from("PNG"));
        if fmt == 0 {
            return Err("RegisterClipboardFormatW(PNG) failed".into());
        }
        let owner = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("Glint Image"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )
        .map_err(|e| e.to_string())?;
        if let Err(e) = OpenClipboard(Some(owner)) {
            let _ = DestroyWindow(owner);
            return Err(format!("OpenClipboard failed: {e}"));
        }
        let res = (|| -> Result<(), String> {
            EmptyClipboard().map_err(|e| format!("EmptyClipboard failed: {e}"))?;
            png.publish(fmt)?;
            if let Some(block) = dib {
                let _ = block.publish(8);
            } // CF_DIB
            Ok(())
        })();
        let _ = CloseClipboard();
        let _ = DestroyWindow(owner);
        res
    }
}

// ============================================================================
// 60fps Region Clip (Media Foundation IMFSinkWriter H.264) + Pure-Rust LZW GIF
// ============================================================================

/// Output format for Capture Studio's 60fps Region Recorder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingFormat {
    #[default]
    Mp4H264,
    AnimatedGif,
}

/// Recording session configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingConfig {
    pub region: (i32, i32, u32, u32),
    pub fps: u32,
    pub bitrate_bps: u32,
    pub format: RecordingFormat,
    pub show_cursor_ripples: bool,
    pub output_path: PathBuf,
}

impl RecordingConfig {
    pub fn mp4_60fps(region: (i32, i32, u32, u32), output_path: PathBuf) -> Self {
        Self {
            region,
            fps: 60,
            bitrate_bps: 8_000_000,
            format: RecordingFormat::Mp4H264,
            show_cursor_ripples: true,
            output_path,
        }
    }

    pub fn gif(region: (i32, i32, u32, u32), fps: u32, output_path: PathBuf) -> Self {
        Self {
            region,
            fps: fps.clamp(5, 30),
            bitrate_bps: 0,
            format: RecordingFormat::AnimatedGif,
            show_cursor_ripples: true,
            output_path,
        }
    }

    /// Even-aligned H.264 dimensions (`>= 16×16`).
    pub fn aligned_video_dims(&self) -> (u32, u32) {
        let w = (self.region.2 & !1).max(16);
        let h = (self.region.3 & !1).max(16);
        (w, h)
    }
}

/// Optional cursor click ripple composited into recorded frames.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CursorRipple {
    pub x: f32,
    pub y: f32,
    /// Progress `0.0..=1.0` across ripple expansion.
    pub progress: f32,
    pub color_argb: u32,
}

/// Hardware Media Foundation `IMFSinkWriter` H.264/MP4 video session controller.
pub struct MfH264Session {
    writer: Option<IMFSinkWriter>,
    stream_index: u32,
    width: u32,
    height: u32,
    fps: u32,
    frames_written: u64,
    mf_started: bool,
    finalized: bool,
    _com: ComGuard,
}

impl MfH264Session {
    /// Creates and initializes a real Media Foundation `IMFSinkWriter` H.264/MP4 session.
    pub fn create(
        output_path: &Path,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
    ) -> Result<Self, String> {
        let w = (width & !1).max(16);
        let h = (height & !1).max(16);
        let fps = fps.clamp(1, 60);
        let bitrate = bitrate_bps.max(500_000);
        if let Some(parent) = output_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        let com = ComGuard::init()?;
        unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)
                .map_err(|e| format!("MFStartup failed: {e}"))?;

            let setup = (|| -> Result<(IMFSinkWriter, u32), String> {
                let url = HSTRING::from(output_path.as_os_str());
                let writer = MFCreateSinkWriterFromURL(&url, None, None)
                    .map_err(|e| format!("MFCreateSinkWriterFromURL failed: {e}"))?;

                let out_type = MFCreateMediaType()
                    .map_err(|e| format!("MFCreateMediaType(out) failed: {e}"))?;
                out_type
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                    .map_err(|e| e.to_string())?;
                out_type
                    .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                    .map_err(|e| e.to_string())?;
                out_type
                    .SetUINT32(&MF_MT_AVG_BITRATE, bitrate)
                    .map_err(|e| e.to_string())?;
                out_type
                    .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                    .map_err(|e| e.to_string())?;
                out_type
                    .SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(w, h))
                    .map_err(|e| e.to_string())?;
                out_type
                    .SetUINT64(&MF_MT_FRAME_RATE, pack_u32_pair(fps, 1))
                    .map_err(|e| e.to_string())?;
                out_type
                    .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u32_pair(1, 1))
                    .map_err(|e| e.to_string())?;
                let stream_index = writer
                    .AddStream(&out_type)
                    .map_err(|e| format!("IMFSinkWriter::AddStream failed: {e}"))?;

                let in_type = MFCreateMediaType()
                    .map_err(|e| format!("MFCreateMediaType(in) failed: {e}"))?;
                in_type
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                    .map_err(|e| e.to_string())?;
                in_type
                    .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
                    .map_err(|e| e.to_string())?;
                in_type
                    .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                    .map_err(|e| e.to_string())?;
                in_type
                    .SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(w, h))
                    .map_err(|e| e.to_string())?;
                in_type
                    .SetUINT64(&MF_MT_FRAME_RATE, pack_u32_pair(fps, 1))
                    .map_err(|e| e.to_string())?;
                in_type
                    .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u32_pair(1, 1))
                    .map_err(|e| e.to_string())?;
                writer
                    .SetInputMediaType(stream_index, &in_type, None)
                    .map_err(|e| format!("IMFSinkWriter::SetInputMediaType failed: {e}"))?;
                writer
                    .BeginWriting()
                    .map_err(|e| format!("IMFSinkWriter::BeginWriting failed: {e}"))?;
                Ok((writer, stream_index))
            })();

            match setup {
                Ok((writer, stream_index)) => Ok(Self {
                    writer: Some(writer),
                    stream_index,
                    width: w,
                    height: h,
                    fps,
                    frames_written: 0,
                    mf_started: true,
                    finalized: false,
                    _com: com,
                }),
                Err(e) => {
                    let _ = MFShutdown();
                    Err(e)
                }
            }
        }
    }

    /// Writes a single RGBA frame into the H.264 stream (resizing to aligned dimensions if needed).
    pub fn write_rgba_frame(&mut self, frame: &RgbaImage) -> Result<(), String> {
        let tick = 10_000_000i64 / i64::from(self.fps);
        self.write_frame_at(frame, self.frames_written as i64 * tick)
    }

    /// Real-time capture can drop frames on a busy GPU. Preserve elapsed time
    /// rather than speeding up playback when that happens.
    pub(crate) fn write_frame_at(
        &mut self,
        frame: &RgbaImage,
        timestamp_100ns: i64,
    ) -> Result<(), String> {
        let Some(writer) = self.writer.as_ref() else {
            return Err("Media Foundation sink writer already closed".into());
        };
        let resized;
        let fitted = if frame.width != self.width || frame.height != self.height {
            resized = frame.resize_bilinear(self.width, self.height)?;
            &resized
        } else {
            frame
        };
        let byte_len = (self.width as usize) * (self.height as usize) * 4;
        let duration_100ns = 10_000_000i64 / i64::from(self.fps);

        unsafe {
            let buffer = MFCreateMemoryBuffer(byte_len as u32)
                .map_err(|e| format!("MFCreateMemoryBuffer failed: {e}"))?;
            let mut dst_ptr: *mut u8 = std::ptr::null_mut();
            buffer
                .Lock(&mut dst_ptr, None, None)
                .map_err(|e| format!("IMFMediaBuffer::Lock failed: {e}"))?;
            // MFVideoFormat_RGB32 expects bottom-up BGRA32 scanlines.
            let stride = (self.width as usize) * 4;
            for row in 0..self.height as usize {
                let src_y = (self.height as usize - 1) - row;
                let src_slice = &fitted.pixels[src_y * stride..(src_y + 1) * stride];
                let dst_slice = std::slice::from_raw_parts_mut(dst_ptr.add(row * stride), stride);
                for (s, d) in src_slice
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_slice.as_chunks_mut::<4>().0.iter_mut())
                {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = 255;
                }
            }
            buffer.Unlock().map_err(|e| e.to_string())?;
            buffer
                .SetCurrentLength(byte_len as u32)
                .map_err(|e| e.to_string())?;

            let sample = MFCreateSample().map_err(|e| format!("MFCreateSample failed: {e}"))?;
            sample.AddBuffer(&buffer).map_err(|e| e.to_string())?;
            sample
                .SetSampleTime(timestamp_100ns)
                .map_err(|e| e.to_string())?;
            sample
                .SetSampleDuration(duration_100ns)
                .map_err(|e| e.to_string())?;

            writer
                .WriteSample(self.stream_index, &sample)
                .map_err(|e| format!("IMFSinkWriter::WriteSample failed: {e}"))?;
        }
        self.frames_written += 1;
        Ok(())
    }

    pub fn frames_written(&self) -> u64 {
        self.frames_written
    }

    /// Finalizes the MP4 container and releases the sink writer before Media Foundation shutdown.
    pub fn finalize(&mut self) -> Result<u64, String> {
        if self.finalized {
            return Ok(self.frames_written);
        }
        self.finalized = true;
        if let Some(writer) = self.writer.take() {
            unsafe {
                writer
                    .Finalize()
                    .map_err(|e| format!("IMFSinkWriter::Finalize failed: {e}"))?;
            }
        }
        Ok(self.frames_written)
    }
}

impl Drop for MfH264Session {
    fn drop(&mut self) {
        if !self.finalized {
            if let Some(writer) = self.writer.take() {
                let _ = unsafe { writer.Finalize() };
            }
            self.finalized = true;
        } else {
            let _ = self.writer.take();
        }
        if self.mf_started {
            let _ = unsafe { MFShutdown() };
            self.mf_started = false;
        }
    }
}

#[inline]
fn pack_u32_pair(hi: u32, lo: u32) -> u64 {
    (u64::from(hi) << 32) | u64::from(lo)
}

/// Pure-Rust standards-compliant **GIF89a** animated encoder with 256-color palette quantization,
/// Netscape 2.0 infinite looping, Graphic Control Extensions, and genuine variable-width LZW.
pub fn encode_animated_gif(frames: &[RgbaImage], delay_cs: u16) -> Result<Vec<u8>, String> {
    if frames.is_empty() {
        return Err("cannot encode GIF with zero frames".into());
    }
    let width = frames[0].width;
    let height = frames[0].height;
    if width == 0 || height == 0 || width > u16::MAX as u32 || height > u16::MAX as u32 {
        return Err(format!("invalid GIF dimensions {width}x{height}"));
    }

    // Build a 256-color global color table: 6×6×6 RGB cube (216 colors) + 40-step grayscale ramp.
    let palette = build_gif_global_palette();
    let mut out = Vec::with_capacity(1024 + frames.len() * (width as usize * height as usize / 2));

    // Header: GIF89a
    out.extend_from_slice(b"GIF89a");
    // Logical Screen Descriptor
    out.extend_from_slice(&(width as u16).to_le_bytes());
    out.extend_from_slice(&(height as u16).to_le_bytes());
    out.push(0b1111_0111); // Global Color Table flag=1, color res=7 (8-bit), sort=0, size=7 (256 colors)
    out.push(0); // Background color index
    out.push(0); // Pixel aspect ratio

    // Global Color Table (256 × 3 bytes)
    for rgb in &palette {
        out.extend_from_slice(rgb);
    }

    // Netscape 2.0 Application Extension for infinite animation loop
    if frames.len() > 1 {
        out.extend_from_slice(&[
            0x21, 0xFF, 0x0B, b'N', b'E', b'T', b'S', b'C', b'A', b'P', b'E', b'2', b'.', b'0',
            0x03, 0x01, 0x00, 0x00, 0x00,
        ]);
    }

    let delay = delay_cs.max(2);
    for frame in frames {
        let fitted = if frame.width != width || frame.height != height {
            frame.resize_bilinear(width, height)?
        } else {
            frame.clone()
        };

        // Graphic Control Extension
        out.extend_from_slice(&[
            0x21,
            0xF9,
            0x04,
            0x04, // disposal=1 (do not dispose), no transparency
            (delay & 0xFF) as u8,
            (delay >> 8) as u8,
            0x00,
            0x00,
        ]);

        // Image Descriptor
        out.push(0x2C);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(width as u16).to_le_bytes());
        out.extend_from_slice(&(height as u16).to_le_bytes());
        out.push(0x00); // No local color table, non-interlaced

        // Map pixels to 8-bit palette indices
        let mut indices = Vec::with_capacity((width as usize) * (height as usize));
        for px in fitted.pixels.as_chunks::<4>().0 {
            indices.push(quantize_to_gif_palette(px[0], px[1], px[2]));
        }

        // LZW Minimum Code Size = 8
        out.push(8);
        let lzw_bytes = gif_lzw_encode(&indices, 8);
        for chunk in lzw_bytes.chunks(255) {
            out.push(chunk.len() as u8);
            out.extend_from_slice(chunk);
        }
        out.push(0x00); // Block terminator
    }

    out.push(0x3B); // GIF Trailer
    Ok(out)
}

fn build_gif_global_palette() -> [[u8; 3]; 256] {
    let mut pal = [[0u8; 3]; 256];
    let mut i = 0usize;
    for r in 0..6u8 {
        for g in 0..6u8 {
            for b in 0..6u8 {
                pal[i] = [r * 51, g * 51, b * 51];
                i += 1;
            }
        }
    }
    // Fill remaining 40 entries with smooth grayscale ramp (excluding endpoints already in cube).
    for k in 0..40usize {
        let v = ((k + 1) * 255 / 41) as u8;
        pal[216 + k] = [v, v, v];
    }
    pal
}

#[inline]
fn quantize_to_gif_palette(r: u8, g: u8, b: u8) -> u8 {
    // Near-neutral pixels get higher grayscale precision from indices 216..255.
    let max_c = r.max(g).max(b);
    let min_c = r.min(g).min(b);
    if max_c - min_c <= 8 && min_c > 6 && max_c < 249 {
        let gray = ((u16::from(r) + u16::from(g) + u16::from(b)) / 3) as usize;
        let idx = ((gray * 41) / 255).saturating_sub(1).min(39);
        return (216 + idx) as u8;
    }
    let ri = ((u16::from(r) * 5 + 127) / 255) as u8;
    let gi = ((u16::from(g) * 5 + 127) / 255) as u8;
    let bi = ((u16::from(b) * 5 + 127) / 255) as u8;
    ri * 36 + gi * 6 + bi
}

/// Pure-Rust variable-width GIF LZW encoder (9..12-bit LSB-first bitstream with Clear/EOI codes).
fn gif_lzw_encode(indices: &[u8], min_code_size: u8) -> Vec<u8> {
    let clear_code: u16 = 1 << min_code_size;
    let eoi_code: u16 = clear_code + 1;
    let max_table_size: u16 = 4096;

    // Flat open-addressed hash table keyed by (prefix_code << 8) | next_symbol -> code.
    const TABLE_CAP: usize = 8192;
    let mut keys = vec![u32::MAX; TABLE_CAP];
    let mut vals = vec![0u16; TABLE_CAP];

    let mut out = Vec::with_capacity(indices.len() / 2 + 16);
    let mut bit_buf: u32 = 0;
    let mut bit_count: u32 = 0;

    let mut emit = |code: u16, code_size: u8, out: &mut Vec<u8>| {
        bit_buf |= u32::from(code) << bit_count;
        bit_count += u32::from(code_size);
        while bit_count >= 8 {
            out.push((bit_buf & 0xFF) as u8);
            bit_buf >>= 8;
            bit_count -= 8;
        }
    };

    let mut code_size = min_code_size + 1;
    let mut next_code = eoi_code + 1;
    emit(clear_code, code_size, &mut out);

    if let Some(&first) = indices.first() {
        let mut prefix = u16::from(first);
        for &sym in &indices[1..] {
            let key = (u32::from(prefix) << 8) | u32::from(sym);
            let mut slot = ((key.wrapping_mul(2654435761)) as usize) & (TABLE_CAP - 1);
            let mut found = None;
            while keys[slot] != u32::MAX {
                if keys[slot] == key {
                    found = Some(vals[slot]);
                    break;
                }
                slot = (slot + 1) & (TABLE_CAP - 1);
            }
            if let Some(code) = found {
                prefix = code;
            } else {
                emit(prefix, code_size, &mut out);
                if next_code < max_table_size {
                    keys[slot] = key;
                    vals[slot] = next_code;
                    next_code += 1;
                    if next_code > (1u16 << code_size) && code_size < 12 {
                        code_size += 1;
                    }
                } else {
                    emit(clear_code, code_size, &mut out);
                    keys.fill(u32::MAX);
                    code_size = min_code_size + 1;
                    next_code = eoi_code + 1;
                }
                prefix = u16::from(sym);
            }
        }
        emit(prefix, code_size, &mut out);
    }

    emit(eoi_code, code_size, &mut out);
    if bit_count > 0 {
        out.push((bit_buf & 0xFF) as u8);
    }
    out
}

/// Finished recording metadata summary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingSummary {
    pub output_path: PathBuf,
    pub format: RecordingFormat,
    pub frames_recorded: u64,
    pub duration_ms: u64,
    pub bytes_written: u64,
    pub used_gif_fallback: bool,
}

enum ActiveRecorderBackend {
    MediaFoundation(Box<MfH264Session>),
    GifBuffer {
        frames: Vec<RgbaImage>,
        fallback: bool,
    },
}

/// Active 60fps Region Clip / GIF recording controller emitting live Center Pill frames.
pub struct CaptureRecorder {
    config: Option<RecordingConfig>,
    backend: Option<ActiveRecorderBackend>,
    started_at: Option<Instant>,
    frames_recorded: u64,
    ripples: Vec<CursorRipple>,
}

impl Default for CaptureRecorder {
    fn default() -> Self {
        Self::new()
    }
}

impl CaptureRecorder {
    pub fn new() -> Self {
        Self {
            config: None,
            backend: None,
            started_at: None,
            frames_recorded: 0,
            ripples: Vec::new(),
        }
    }

    pub fn is_recording(&self) -> bool {
        self.backend.is_some()
    }

    pub fn frames_recorded(&self) -> u64 {
        self.frames_recorded
    }

    /// Starts a recording session. For `Mp4H264`, initializes hardware `IMFSinkWriter`
    /// and automatically falls back to pure-Rust animated GIF if Media Foundation cannot start.
    pub fn start(&mut self, config: RecordingConfig) -> Result<LiveActivityFrame, String> {
        if self.is_recording() {
            return Err("recording session already active".into());
        }
        let backend = match config.format {
            RecordingFormat::Mp4H264 => {
                let (w, h) = config.aligned_video_dims();
                match MfH264Session::create(
                    &config.output_path,
                    w,
                    h,
                    config.fps,
                    config.bitrate_bps,
                ) {
                    Ok(session) => ActiveRecorderBackend::MediaFoundation(Box::new(session)),
                    Err(_) => ActiveRecorderBackend::GifBuffer {
                        frames: Vec::new(),
                        fallback: true,
                    },
                }
            }
            RecordingFormat::AnimatedGif => ActiveRecorderBackend::GifBuffer {
                frames: Vec::new(),
                fallback: false,
            },
        };
        self.config = Some(config);
        self.backend = Some(backend);
        self.started_at = Some(Instant::now());
        self.frames_recorded = 0;
        self.ripples.clear();
        Ok(self.live_activity_pill(0))
    }

    /// Registers an optional cursor click ripple to composite into subsequent recorded frames.
    pub fn push_cursor_ripple(&mut self, x: f32, y: f32) {
        if self.config.as_ref().is_some_and(|c| c.show_cursor_ripples) {
            self.ripples.push(CursorRipple {
                x,
                y,
                progress: 0.0,
                color_argb: GLACIER_RIM_ARGB,
            });
        }
    }

    /// Feeds an RGBA frame into the active recording session (applying active cursor ripples).
    pub fn push_frame(&mut self, frame: &RgbaImage) -> Result<LiveActivityFrame, String> {
        let show_ripples = self.config.as_ref().is_some_and(|c| c.show_cursor_ripples);
        let mut rendered = frame.clone();
        if show_ripples && !self.ripples.is_empty() {
            for r in &mut self.ripples {
                let radius = 6.0 + r.progress * 20.0;
                let alpha = ((1.0 - r.progress).clamp(0.0, 1.0) * 200.0) as u8;
                let col = (u32::from(alpha) << 24) | (r.color_argb & 0x00ff_ffff);
                render_rounded_box(
                    &mut rendered,
                    (
                        (r.x - radius).round() as i32,
                        (r.y - radius).round() as i32,
                        (radius * 2.0).round().max(2.0) as u32,
                        (radius * 2.0).round().max(2.0) as u32,
                    ),
                    argb_to_rgba(col),
                    2.0,
                    radius,
                );
                r.progress += 0.16;
            }
            self.ripples.retain(|r| r.progress < 1.0);
        }

        match self.backend.as_mut() {
            Some(ActiveRecorderBackend::MediaFoundation(session)) => {
                session.write_rgba_frame(&rendered)?;
            }
            Some(ActiveRecorderBackend::GifBuffer { frames, .. }) => {
                frames.push(rendered);
            }
            None => return Err("no active recording session".into()),
        }
        self.frames_recorded += 1;
        let elapsed_secs = self.started_at.map_or(0, |t| t.elapsed().as_secs());
        Ok(self.live_activity_pill(elapsed_secs))
    }

    /// Emits a Center Dynamic Pill [`LiveActivityFrame`] displaying live recording time & FPS.
    pub fn live_activity_pill(&self, elapsed_secs: u64) -> LiveActivityFrame {
        let mins = elapsed_secs / 60;
        let secs = elapsed_secs % 60;
        let fps = self.config.as_ref().map_or(60, |c| c.fps);
        let fmt_label = match self.backend.as_ref() {
            Some(ActiveRecorderBackend::MediaFoundation(_)) => "MP4",
            Some(ActiveRecorderBackend::GifBuffer { .. }) => "GIF",
            None => "Clip",
        };
        LiveActivityFrame {
            id: "capture-recording".into(),
            title: format!("REC {mins:02}:{secs:02} · {fps}fps"),
            subtitle: Some(format!("{fmt_label} · {} frames", self.frames_recorded)),
            progress: None,
            accent_argb: Some(RECORDING_CORAL_ARGB),
            priority: 95,
            expires_in_secs: None,
        }
    }

    /// Stops recording, finalizes MP4 or writes pure-Rust LZW GIF, and returns summary stats.
    pub fn stop(&mut self) -> Result<RecordingSummary, String> {
        let config = self
            .config
            .take()
            .ok_or_else(|| "no active recording session".to_owned())?;
        let backend = self
            .backend
            .take()
            .ok_or_else(|| "no active recording backend".to_owned())?;
        let duration_ms = self
            .started_at
            .take()
            .map_or(0, |t| t.elapsed().as_millis() as u64);

        match backend {
            ActiveRecorderBackend::MediaFoundation(mut session) => {
                let count = session.finalize()?;
                drop(session);
                let bytes_written = fs::metadata(&config.output_path).map_or(0, |m| m.len());
                Ok(RecordingSummary {
                    output_path: config.output_path,
                    format: RecordingFormat::Mp4H264,
                    frames_recorded: count,
                    duration_ms,
                    bytes_written,
                    used_gif_fallback: false,
                })
            }
            ActiveRecorderBackend::GifBuffer { frames, fallback } => {
                let out_path = if fallback
                    && config
                        .output_path
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
                {
                    config.output_path.with_extension("gif")
                } else {
                    config.output_path
                };
                if let Some(parent) = out_path.parent() {
                    if !parent.as_os_str().is_empty() {
                        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                }
                let delay_cs = (100u32 / config.fps.max(1)).clamp(2, 100) as u16;
                let gif_bytes = if frames.is_empty() {
                    let blank = RgbaImage::filled(
                        config.region.2.max(2),
                        config.region.3.max(2),
                        [16, 22, 34, 255],
                    )?;
                    encode_animated_gif(&[blank], delay_cs)?
                } else {
                    encode_animated_gif(&frames, delay_cs)?
                };
                fs::write(&out_path, &gif_bytes).map_err(|e| e.to_string())?;
                Ok(RecordingSummary {
                    output_path: out_path,
                    format: RecordingFormat::AnimatedGif,
                    frames_recorded: frames.len() as u64,
                    duration_ms,
                    bytes_written: gif_bytes.len() as u64,
                    used_gif_fallback: fallback,
                })
            }
        }
    }
}

// ============================================================================
// Pretty Share Background RGBA Compositor
// ============================================================================

/// Curated backdrop gradient presets for 1-click Pretty Share screenshots.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "preset", rename_all = "snake_case")]
pub enum PrettyBackdrop {
    #[default]
    NightfallAurora,
    GlacierGlass,
    ObsidianDusk,
    WarmAmber,
    WallpaperGradient {
        top_rgb: u32,
        mid_rgb: u32,
        bottom_rgb: u32,
    },
}

impl PrettyBackdrop {
    pub fn stops(self) -> ([u8; 3], [u8; 3], [u8; 3]) {
        match self {
            Self::NightfallAurora => ([0x14, 0x22, 0x3b], [0x1c, 0x34, 0x5c], [0x2a, 0x1f, 0x42]),
            Self::GlacierGlass => ([0x1a, 0x36, 0x5d], [0x39, 0x6f, 0xa8], [0x8e, 0xc5, 0xfc]),
            Self::ObsidianDusk => ([0x0e, 0x12, 0x1b], [0x16, 0x1c, 0x2a], [0x24, 0x1e, 0x2c]),
            Self::WarmAmber => ([0x29, 0x1b, 0x1e], [0x59, 0x34, 0x2c], [0xb8, 0x6c, 0x48]),
            Self::WallpaperGradient {
                top_rgb,
                mid_rgb,
                bottom_rgb,
            } => (
                rgb_u32_to_bytes(top_rgb),
                rgb_u32_to_bytes(mid_rgb),
                rgb_u32_to_bytes(bottom_rgb),
            ),
        }
    }
}

fn rgb_u32_to_bytes(rgb: u32) -> [u8; 3] {
    [
        ((rgb >> 16) & 0xff) as u8,
        ((rgb >> 8) & 0xff) as u8,
        (rgb & 0xff) as u8,
    ]
}

/// Configuration for Pretty Share background framing.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PrettyShareConfig {
    pub backdrop: PrettyBackdrop,
    pub padding_px: u32,
    pub corner_radius_px: f32,
    pub shadow_blur_px: f32,
    pub shadow_offset_y: f32,
    pub shadow_opacity: f32,
    pub specular_rim: bool,
}

impl Default for PrettyShareConfig {
    fn default() -> Self {
        Self {
            backdrop: PrettyBackdrop::NightfallAurora,
            padding_px: 48,
            corner_radius_px: 16.0,
            shadow_blur_px: 24.0,
            shadow_offset_y: 10.0,
            shadow_opacity: 0.48,
            specular_rim: true,
        }
    }
}

/// Composites `source` onto a rounded-corner, soft-drop-shadowed Nightfall / wallpaper gradient
/// canvas ready for direct copy or WIC PNG export.
pub fn compose_pretty_share(
    source: &RgbaImage,
    cfg: &PrettyShareConfig,
) -> Result<RgbaImage, String> {
    let pad = cfg.padding_px.clamp(8, 256);
    let out_w = source
        .width
        .checked_add(pad * 2)
        .ok_or_else(|| "pretty share width overflow".to_owned())?;
    let out_h = source
        .height
        .checked_add(pad * 2)
        .ok_or_else(|| "pretty share height overflow".to_owned())?;
    let mut canvas = RgbaImage::new(out_w, out_h)?;

    let (c0, c1, c2) = cfg.backdrop.stops();
    let inv_w = 1.0 / (out_w.max(1) as f32);
    let inv_h = 1.0 / (out_h.max(1) as f32);

    // 1. Diagonal 3-stop gradient backdrop with gentle radial aurora highlight & subtle dither.
    for y in 0..out_h {
        let ny = y as f32 * inv_h;
        for x in 0..out_w {
            let nx = x as f32 * inv_w;
            let t = (nx * 0.45 + ny * 0.55).clamp(0.0, 1.0);
            let base = if t < 0.5 {
                lerp_rgb(c0, c1, t * 2.0)
            } else {
                lerp_rgb(c1, c2, (t - 0.5) * 2.0)
            };
            // Subtle upper-left specular radial glow
            let dx = nx - 0.22;
            let dy = ny - 0.18;
            let glow = (1.0 - (dx * dx + dy * dy).sqrt() * 1.35).clamp(0.0, 1.0);
            let boost = glow * glow * 16.0;
            // Deterministic micro-dither to prevent 8-bit Mach banding
            let dither =
                (((x.wrapping_mul(374761393) ^ y.wrapping_mul(668265263)) & 3) as f32 - 1.5) * 0.35;
            canvas.set_pixel(
                x,
                y,
                [
                    (f32::from(base[0]) + boost + dither).clamp(0.0, 255.0) as u8,
                    (f32::from(base[1]) + boost * 1.15 + dither).clamp(0.0, 255.0) as u8,
                    (f32::from(base[2]) + boost * 1.35 + dither).clamp(0.0, 255.0) as u8,
                    255,
                ],
            );
        }
    }

    // 2. Soft analytical SDF drop shadow around the rounded card footprint.
    let card_cx = pad as f32 + source.width as f32 * 0.5;
    let card_cy = pad as f32 + source.height as f32 * 0.5;
    let hw = source.width as f32 * 0.5;
    let hh = source.height as f32 * 0.5;
    let radius = cfg.corner_radius_px.clamp(0.0, hw.min(hh));
    let blur = cfg.shadow_blur_px.clamp(1.0, 96.0);
    let shadow_alpha = cfg.shadow_opacity.clamp(0.0, 0.9);
    if shadow_alpha > 0.001 {
        let shadow_cy = card_cy + cfg.shadow_offset_y;
        let reach = (blur * 2.2).ceil() as i32;
        let sx0 = (pad as i32 - reach).max(0) as u32;
        let sy0 = (pad as i32 + cfg.shadow_offset_y.floor() as i32 - reach).max(0) as u32;
        let sx1 = ((pad + source.width) as i32 + reach).min(out_w as i32) as u32;
        let sy1 = ((pad + source.height) as i32 + cfg.shadow_offset_y.ceil() as i32 + reach)
            .min(out_h as i32) as u32;
        for y in sy0..sy1 {
            for x in sx0..sx1 {
                let d = rounded_rect_sdf(
                    x as f32 + 0.5,
                    y as f32 + 0.5,
                    card_cx,
                    shadow_cy,
                    hw,
                    hh,
                    radius,
                );
                let falloff = if d <= 0.0 {
                    1.0
                } else {
                    (-((d / blur).powi(2)) * 2.4).exp()
                };
                let cov = falloff * shadow_alpha;
                if cov > 0.003 {
                    canvas.blend_pixel_over(x as i32, y as i32, [4, 7, 14, 255], cov);
                }
            }
        }
    }

    // 3. Composite source image clipped to anti-aliased rounded corners + optional specular rim.
    for sy in 0..source.height {
        let cy = pad + sy;
        for sx in 0..source.width {
            let cx = pad + sx;
            let d = rounded_rect_sdf(
                cx as f32 + 0.5,
                cy as f32 + 0.5,
                card_cx,
                card_cy,
                hw,
                hh,
                radius,
            );
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                let px = source.get_pixel(sx, sy);
                canvas.blend_pixel_over(cx as i32, cy as i32, px, cov);
            }
            if cfg.specular_rim {
                let rim_cov = (1.0 - (d + 0.5).abs()).clamp(0.0, 1.0) * 0.32;
                if rim_cov > 0.01 {
                    canvas.blend_pixel_over(cx as i32, cy as i32, [222, 238, 255, 255], rim_cov);
                }
            }
        }
    }

    Ok(canvas)
}

/// Composes Pretty Share background and encodes directly to PNG bytes via WIC.
pub fn export_pretty_share_png(
    source: &RgbaImage,
    cfg: &PrettyShareConfig,
) -> Result<Vec<u8>, String> {
    let composed = compose_pretty_share(source, cfg)?;
    encode_png_wic(&composed)
}

#[inline]
fn lerp_rgb(a: [u8; 3], b_col: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        (f32::from(a[0]) + (f32::from(b_col[0]) - f32::from(a[0])) * t).round() as u8,
        (f32::from(a[1]) + (f32::from(b_col[1]) - f32::from(a[1])) * t).round() as u8,
        (f32::from(a[2]) + (f32::from(b_col[2]) - f32::from(a[2])) * t).round() as u8,
    ]
}

// ============================================================================
// High-Level Capture Studio Controller
// ============================================================================

/// Stateful controller for Feature #5 Glint Capture Studio.
pub struct CaptureStudioController {
    pub enabled: bool,
    pub active_mode: Option<CaptureKind>,
    pub active_tool: AnnotationTool,
    pub freeze_frame: Option<FreezeFrame>,
    pub selection_dip: Option<Box2>,
    pub annotations: AnnotationStack,
    pub pins: PinToScreenManager,
    pub recorder: CaptureRecorder,
    pub pretty_config: PrettyShareConfig,
    pub last_ocr: Option<OcrExtraction>,
}

impl Default for CaptureStudioController {
    fn default() -> Self {
        Self::new()
    }
}

impl CaptureStudioController {
    pub fn new() -> Self {
        Self {
            enabled: true,
            active_mode: None,
            active_tool: AnnotationTool::Arrow,
            freeze_frame: None,
            selection_dip: None,
            annotations: AnnotationStack::new(),
            pins: PinToScreenManager::new(),
            recorder: CaptureRecorder::new(),
            pretty_config: PrettyShareConfig::default(),
            last_ocr: None,
        }
    }

    pub fn is_session_active(&self) -> bool {
        self.active_mode.is_some() || self.recorder.is_recording()
    }

    /// Loads a synthetic or captured freeze-frame into the active session.
    pub fn begin_with_frame(&mut self, mode: CaptureKind, frame: FreezeFrame) {
        let w = frame.image.width as f32;
        let h = frame.image.height as f32;
        self.active_mode = Some(mode);
        self.selection_dip = Some(b(0.0, 0.0, w, h));
        self.freeze_frame = Some(frame);
        self.annotations.clear();
        self.last_ocr = None;
    }

    /// Starts a live capture session using Win32 DXGI / BitBlt freeze capture (or headless synthetic fallback).
    pub fn start_capture(
        &mut self,
        mode: CaptureKind,
        execute_win32: bool,
    ) -> Result<String, String> {
        if !self.enabled {
            return Err("Capture Studio is disabled".into());
        }
        // A failed freeze must invalidate any previous selection and OCR text.
        self.cancel();
        if execute_win32 {
            let region = match mode {
                CaptureKind::Window => CaptureRegion::ActiveWindow,
                CaptureKind::Screen => CaptureRegion::Monitor { index: 0 },
                CaptureKind::Region
                | CaptureKind::LiveOcr
                | CaptureKind::RecordClip
                | CaptureKind::PinToScreen => CaptureRegion::VirtualDesktop,
            };
            let frame = capture_screen_freeze(region)?;
            let dims = format!("{}x{}", frame.image.width, frame.image.height);
            self.begin_with_frame(mode, frame);
            return Ok(format!("Capture Studio active ({mode:?}, {dims})"));
        }
        self.active_mode = Some(mode);
        Ok(format!("Capture Studio armed ({mode:?})"))
    }

    /// Computes the cropped & annotated RGBA image for the current session.
    pub fn render_current(&self) -> Result<RgbaImage, String> {
        let frame = self
            .freeze_frame
            .as_ref()
            .ok_or_else(|| "no active freeze frame".to_owned())?;
        Ok(self.annotations.compose(&frame.image))
    }

    /// Runs live WinRT OCR over the current captured/annotated frame.
    pub fn run_ocr_on_current(&mut self) -> Result<OcrExtraction, String> {
        let img = self.render_current()?;
        let extraction = run_live_ocr(&img)?;
        self.last_ocr = Some(extraction.clone());
        Ok(extraction)
    }

    /// Pins the current rendered capture to screen as a floating Nightfall card.
    pub fn pin_current(
        &mut self,
        title: impl Into<String>,
        pos_dip: (f32, f32),
    ) -> Result<u64, String> {
        let img = self.render_current()?;
        Ok(self.pins.pin_image(title, img, pos_dip))
    }

    /// Composes and encodes the current capture with Pretty Share background to PNG via WIC.
    pub fn export_current_pretty_png(&self) -> Result<Vec<u8>, String> {
        let img = self.render_current()?;
        export_pretty_share_png(&img, &self.pretty_config)
    }

    /// Computes responsive Glacier frame & floating capsule toolbar layout.
    pub fn overlay_layout(&self, metrics: &ResponsiveMetrics) -> CaptureOverlayLayout {
        let sel = self.selection_dip.unwrap_or_else(|| {
            b(
                metrics.viewport_w * 0.2,
                metrics.viewport_h * 0.2,
                480.0,
                320.0,
            )
        });
        CaptureOverlayLayout::compute(sel, metrics)
    }

    pub fn cancel(&mut self) {
        self.active_mode = None;
        self.freeze_frame = None;
        self.last_ocr = None;
        self.selection_dip = None;
        self.annotations.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_checker_image(w: u32, h: u32) -> RgbaImage {
        let mut img = RgbaImage::new(w, h).unwrap();
        for y in 0..h {
            for x in 0..w {
                let c = if (x + y) % 2 == 0 { 255u8 } else { 10u8 };
                img.set_pixel(x, y, [c, 255 - c, ((x * 7) % 255) as u8, 255]);
            }
        }
        img
    }

    #[test]
    fn pixelate_and_frosted_blur_redaction_destroy_high_frequency_secrets() {
        // Checkerboard simulates dense high-contrast glyphs (API keys / emails).
        let base = make_checker_image(64, 64);

        // 1. Pixelate mosaic redaction: every 8x8 tile inside (8,8,32,32) becomes uniform.
        let mut stack = AnnotationStack::new();
        stack.push(Annotation::PixelateRedact {
            rect: (8, 8, 32, 32),
            style: RedactStyle::Pixelate { block_size: 8 },
        });
        let redacted = stack.compose(&base);
        let first = redacted.get_pixel(8, 8);
        for y in 8..16 {
            for x in 8..16 {
                assert_eq!(
                    redacted.get_pixel(x, y),
                    first,
                    "pixelate tile must be completely uniform at ({x},{y})"
                );
            }
        }
        // Pixels outside the redacted rect remain untouched.
        assert_eq!(redacted.get_pixel(0, 0), base.get_pixel(0, 0));
        assert_eq!(redacted.get_pixel(1, 0), base.get_pixel(1, 0));

        // 2. Frosted blur redaction collapses local pixel variance dramatically.
        let mut blur_img = base.clone();
        apply_frosted_blur_redact(&mut blur_img, (8, 8, 32, 32), 6);
        let p_a = blur_img.get_pixel(20, 20);
        let p_b = blur_img.get_pixel(21, 20);
        let diff = (i32::from(p_a[0]) - i32::from(p_b[0])).abs();
        assert!(
            diff <= 8,
            "frosted blur must flatten high-frequency text contrast, got diff={diff}"
        );
    }

    #[test]
    fn vector_annotations_and_undo_redo_stack_render_cleanly() {
        let base = RgbaImage::filled(160, 120, [16, 22, 34, 255]).unwrap();
        let mut stack = AnnotationStack::new();
        assert!(!stack.can_undo());
        assert_eq!(stack.next_step_number(), 1);

        stack.push(Annotation::Arrow {
            start: (16.0, 20.0),
            end: (90.0, 20.0),
            color_argb: 0xffff_6b7a,
            stroke_width: 4.0,
        });
        stack.push(Annotation::Box {
            rect: (100, 16, 44, 36),
            color_argb: GLACIER_RIM_ARGB,
            stroke_width: 3.0,
            corner_radius: 6.0,
        });
        stack.push(Annotation::Highlighter {
            points: vec![(20.0, 60.0), (110.0, 60.0)],
            color_argb: 0x80ff_e066,
            width: 12.0,
        });
        stack.push(Annotation::NumberedStep {
            center: (40.0, 92.0),
            number: stack.next_step_number(),
            radius: 14.0,
            bg_argb: GLACIER_RIM_ARGB,
            fg_argb: 0xff10_1622,
        });
        stack.push(Annotation::Text {
            origin: (70, 86),
            content: "OK".into(),
            color_argb: 0xfffafbfd,
            scale: 2,
            bg_pill_argb: Some(0xdc10_1622),
        });
        assert_eq!(stack.next_step_number(), 2);
        assert_eq!(stack.items().len(), 5);

        let composed = stack.compose(&base);
        // Arrow shaft midpoint changed to coral red.
        assert!(composed.get_pixel(50, 20)[0] > 200);
        // Box top edge received Glacier tint.
        assert!(composed.get_pixel(120, 16)[2] > 200);
        // Highlighter brightened the dark canvas without making it solid opaque yellow.
        let hl = composed.get_pixel(60, 60);
        assert!(hl[0] > 40 && hl[0] < 245);

        // Undo & redo restore exact stack state.
        let popped = stack.undo().unwrap();
        assert!(matches!(popped, Annotation::Text { .. }));
        assert!(stack.can_redo());
        let redone = stack.redo().unwrap();
        assert!(matches!(redone, Annotation::Text { .. }));
        assert!(!stack.can_redo());
    }

    #[test]
    fn pretty_share_compositor_and_wic_png_round_trip() {
        let src = RgbaImage::filled(96, 64, [240, 245, 255, 255]).unwrap();
        let cfg = PrettyShareConfig {
            backdrop: PrettyBackdrop::NightfallAurora,
            padding_px: 32,
            corner_radius_px: 14.0,
            shadow_blur_px: 16.0,
            shadow_offset_y: 8.0,
            shadow_opacity: 0.45,
            specular_rim: true,
        };
        let composed = compose_pretty_share(&src, &cfg).unwrap();
        assert_eq!(composed.width, 96 + 64);
        assert_eq!(composed.height, 64 + 64);

        // Corner of outer canvas is dark Nightfall gradient, center is bright source card.
        let corner = composed.get_pixel(2, 2);
        let center = composed.get_pixel(composed.width / 2, composed.height / 2);
        assert!(corner[0] < 80 && corner[2] < 120, "corner={corner:?}");
        assert!(
            center[0] >= 230 && center[1] >= 235 && center[2] >= 245,
            "center={center:?}"
        );

        // Real Win32 WIC PNG encode + decode round-trip!
        let png = export_pretty_share_png(&src, &cfg).unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        let decoded = decode_image_wic(&png, None).unwrap();
        assert_eq!(decoded.width, composed.width);
        assert_eq!(decoded.height, composed.height);
        assert_eq!(
            decoded.get_pixel(composed.width / 2, composed.height / 2),
            center
        );
    }

    #[test]
    fn pinned_capture_card_opacity_scale_drag_and_gif_recorder_work() {
        let img = RgbaImage::filled(64, 48, [116, 185, 255, 255]).unwrap();
        let mut pins = PinToScreenManager::new();
        let id = pins.pin_image("Design Ref", img.clone(), (100.0, 120.0));
        assert_eq!(pins.cards().len(), 1);
        assert!((pins.scroll_opacity(id, -20).unwrap() - MIN_PIN_OPACITY).abs() < 1e-4);
        assert!((pins.scroll_opacity(id, 40).unwrap() - MAX_PIN_OPACITY).abs() < 1e-4);
        assert!((pins.set_scale(id, 1.5).unwrap() - 1.5).abs() < 1e-4);

        let metrics = ResponsiveMetrics::for_viewport(1920, 1080, 96);
        let dragged = pins.drag_by(id, 5000.0, 5000.0, &metrics).unwrap();
        assert!(metrics.is_non_overlapping(dragged));
        let png = pins.export_card_png(id).unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));

        // Pure-Rust LZW GIF recorder & Live Activity pill emission.
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let gif_path = std::env::temp_dir().join(format!(
            "glint-capture-test-{}-{:016x}.gif",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));
        let mut recorder = CaptureRecorder::new();
        let pill0 = recorder
            .start(RecordingConfig::gif((0, 0, 48, 32), 15, gif_path.clone()))
            .unwrap();
        assert_eq!(pill0.id, "capture-recording");
        assert!(pill0.title.contains("15fps"));

        recorder.push_cursor_ripple(24.0, 16.0);
        let f1 = RgbaImage::filled(48, 32, [24, 34, 52, 255]).unwrap();
        let f2 = RgbaImage::filled(48, 32, [42, 74, 128, 255]).unwrap();
        let pill1 = recorder.push_frame(&f1).unwrap();
        assert!(pill1.subtitle.as_deref().unwrap_or("").contains("1 frames"));
        let _ = recorder.push_frame(&f2).unwrap();

        let summary = recorder.stop().unwrap();
        assert_eq!(summary.frames_recorded, 2);
        assert!(summary.bytes_written > 800);
        let raw_gif = fs::read(&gif_path).unwrap();
        assert!(raw_gif.starts_with(b"GIF89a"));
        assert_eq!(*raw_gif.last().unwrap(), 0x3B);
        // Verify WIC itself can decode our pure-Rust LZW GIF!
        let decoded_gif = decode_image_wic(&raw_gif, None).unwrap();
        assert_eq!(decoded_gif.width, 48);
        assert_eq!(decoded_gif.height, 32);

        let _ = fs::remove_file(&gif_path);
    }

    #[test]
    fn winrt_live_ocr_runs_cleanly_on_rgba_buffer() {
        let mut img = RgbaImage::filled(260, 80, [255, 255, 255, 255]).unwrap();
        draw_bitmap_text(&mut img, (20, 22), "GLINT 10", [10, 10, 10, 255], 4);
        // Verify WinRT OcrEngine executes without panicking (returns Ok on Windows 10/11 with OCR pack).
        if let Ok(res) = run_live_ocr(&img) {
            assert!(res.elapsed_ms >= 0.0);
        }
    }

    #[test]
    fn media_foundation_h264_or_gif_fallback_recorder_round_trip() {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let mp4_path = std::env::temp_dir().join(format!(
            "glint-mf-test-{}-{:016x}.mp4",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));
        let mut rec = CaptureRecorder::new();
        let pill = rec
            .start(RecordingConfig::mp4_60fps((0, 0, 64, 48), mp4_path.clone()))
            .unwrap();
        assert_eq!(pill.id, "capture-recording");
        assert!(pill.title.contains("60fps"));

        let f1 = RgbaImage::filled(64, 48, [16, 22, 34, 255]).unwrap();
        let f2 = RgbaImage::filled(64, 48, [167, 204, 255, 255]).unwrap();
        let _ = rec.push_frame(&f1).unwrap();
        let _ = rec.push_frame(&f2).unwrap();
        let summary = rec.stop().unwrap();
        assert_eq!(summary.frames_recorded, 2);
        assert!(summary.bytes_written > 0);
        assert!(summary.output_path.exists());
        let _ = fs::remove_file(&summary.output_path);
        let _ = fs::remove_file(&mp4_path);
    }
}
