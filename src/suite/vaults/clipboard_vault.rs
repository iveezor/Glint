//! Feature #2: Glint Clipboard & Visual Asset Vault.
//!
//! Pure native Rust + Win32 / WinRT implementation:
//! - **Event-Driven Win32 Clipboard Listener**: zero-polling message-only window registered with
//!   `AddClipboardFormatListener` / `RemoveClipboardFormatListener`, reading `CF_UNICODETEXT`,
//!   `CF_DIB` / `CF_DIBV5`, and `CF_HDROP` via `OpenClipboard` / `GetClipboardData`.
//! - **Strict Password-Manager Privacy Guard**: inspects `CanIncludeInClipboardHistory == 0`,
//!   `ExcludeClipboardContentFromMonitorProcessing`, `Clipboard Viewer Ignore`, and ignored
//!   password-manager process names so secrets from 1Password, Bitwarden, or KeePass are NEVER
//!   captured or written to disk.
//! - **Rich Automatic Content Classifier**: Color (`#RGB`, `#RRGGBB`, `rgb()`, `hsl()`, `oklch()`
//!   with live swatch & 1-click conversion), Code (language heuristic + syntax token tinting),
//!   URL/Link (domain extraction), Image/Screenshot (BGRA thumbnail + async `Windows.Media.Ocr`
//!   full-text indexing), Files (`CF_HDROP`), and Text.
//! - **Pinboards, Filter Tabs, Instant Fuzzy Search & Plain-Text Paste**: `All`, `Pinned`,
//!   `Images`, `Code`, `Colors`, `Links` tabs, named pinboards, `<1ms` fuzzy search including
//!   screenshot OCR text, and `Shift+Enter` stripped plain-text paste via `SendInput`.
//! - **ChaCha20-Poly1305 Encrypted Persistence**: atomic AEAD-encrypted vault storage under
//!   `%LOCALAPPDATA%\Glint\vault\` with DPAPI-wrapped master key and size/retention pruning.
//! - **Responsive Horizontal Card Strip Layout**: mathematically clamped via `ResponsiveMetrics`.

use crate::{
    paint::{b, Box2},
    shell,
    suite::bus::{DirtyFlags, SuiteBus},
    theme_studio::ResponsiveMetrics,
};
use chacha20poly1305::{AeadInOut, ChaCha20Poly1305, KeyInit, Nonce};
use serde::{Deserialize, Serialize};
use std::{
    ffi::c_void,
    fs,
    io::{self, Write},
    mem::size_of,
    path::{Path, PathBuf},
    ptr,
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc, Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{SystemTime, UNIX_EPOCH},
};
use windows::{
    core::{w, HSTRING, PCWSTR, PWSTR},
    Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Storage::Streams::DataWriter,
    Win32::{
        Foundation::{
            CloseHandle, GlobalFree, LocalFree, HGLOBAL, HLOCAL, HWND, LPARAM, LRESULT, WPARAM,
        },
        Graphics::Gdi::BITMAPINFOHEADER,
        Security::Cryptography::{
            CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        },
        System::{
            Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED},
            DataExchange::{
                AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
                GetClipboardOwner, GetClipboardSequenceNumber, IsClipboardFormatAvailable,
                OpenClipboard, RegisterClipboardFormatW, RemoveClipboardFormatListener,
                SetClipboardData,
            },
            LibraryLoader::GetModuleHandleW,
            Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE},
            Threading::{
                OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION,
            },
        },
        UI::{
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD,
                KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, VIRTUAL_KEY,
                VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT, VK_V,
            },
            Shell::{DragQueryFileW, HDROP},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
                GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, PostMessageW,
                RegisterClassExW, UnregisterClassW, HWND_MESSAGE, MSG, WINDOW_EX_STYLE,
                WINDOW_STYLE, WM_CLIPBOARDUPDATE, WM_CLOSE, WNDCLASSEXW,
            },
        },
    },
};

/// `dwExtraInfo` tag on all synthetic `SendInput` events emitted by `src/suite/vaults/`.
pub const GLINT_VAULT_INPUT_MARK: usize = 0x474C_494E_5456_4C54;

/// Standard Win32 clipboard format constants.
const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const CF_DIBV5: u32 = 17;

/// Standard Windows + password-manager privacy clipboard format names.
pub const FMT_CAN_INCLUDE_IN_HISTORY: &str = "CanIncludeInClipboardHistory";
pub const FMT_CAN_UPLOAD_TO_CLOUD: &str = "CanUploadToCloudClipboard";
pub const FMT_EXCLUDE_FROM_MONITOR: &str = "ExcludeClipboardContentFromMonitorProcessing";
pub const FMT_CLIPBOARD_VIEWER_IGNORE: &str = "Clipboard Viewer Ignore";

/// Encrypted vault file header magic (`GLNTCLPV`) + format version.
const VAULT_MAGIC: &[u8; 8] = b"GLNTCLPV";
const VAULT_FORMAT_VERSION: u16 = 1;
const VAULT_DATA_FILENAME: &str = "clipboard-vault.enc";
const VAULT_KEY_FILENAME: &str = "vault.key";

/// Maximum thumbnail edge in pixels for compact visual cards.
const MAX_THUMB_W: u32 = 240;
const MAX_THUMB_H: u32 = 150;
/// Maximum raw text bytes captured from a single clipboard copy (4 MiB safety bound).
const MAX_CAPTURE_TEXT_BYTES: usize = 4 * 1024 * 1024;
/// Maximum raw bitmap dimensions accepted for thumbnail + OCR extraction.
const MAX_CAPTURE_IMAGE_DIM: u32 = 8192;

// ============================================================================
// Privacy Policy & Password-Manager Protection
// ============================================================================

/// Snapshot of Windows & password-manager privacy clipboard formats observed on the clipboard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardPrivacyFlags {
    /// Value of `"CanIncludeInClipboardHistory"` DWORD if present (`Some(0)` => MUST NOT capture).
    pub can_include_in_history: Option<u32>,
    /// Value of `"CanUploadToCloudClipboard"` DWORD if present (`Some(0)` => do not cloud sync).
    pub can_upload_to_cloud: Option<u32>,
    /// True if `"ExcludeClipboardContentFromMonitorProcessing"` format is present.
    pub exclude_from_monitor_processing: bool,
    /// True if `"Clipboard Viewer Ignore"` format (KeePass / 1Password / Bitwarden) is present.
    pub clipboard_viewer_ignore: bool,
}

impl ClipboardPrivacyFlags {
    pub fn allows_cloud_sync(&self) -> bool {
        self.can_upload_to_cloud != Some(0)
    }
}

/// Specific reason a clipboard update was strictly rejected for user privacy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrivacyDenyReason {
    CanIncludeInHistoryZero,
    ExcludeFromMonitorProcessing,
    ClipboardViewerIgnore,
    IgnoredPasswordManagerApp(String),
}

/// Decision emitted by [`evaluate_privacy_policy`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrivacyDecision {
    Allow { cloud_sync_allowed: bool },
    Deny(PrivacyDenyReason),
}

impl PrivacyDecision {
    pub fn is_allowed(&self) -> bool {
        matches!(self, Self::Allow { .. })
    }
}

/// Default list of password managers whose copies are never recorded even if they omit Win32 flags.
pub fn default_ignored_apps() -> Vec<String> {
    vec![
        "1password.exe".into(),
        "bitwarden.exe".into(),
        "keepass.exe".into(),
        "keepassxc.exe".into(),
        "enpass.exe".into(),
        "dashlane.exe".into(),
        "lastpass.exe".into(),
        "roboform.exe".into(),
    ]
}

/// Pure, deterministic privacy evaluator enforced BEFORE reading or storing any clipboard data.
pub fn evaluate_privacy_policy(
    flags: &ClipboardPrivacyFlags,
    source_app: Option<&str>,
    ignored_apps: &[String],
) -> PrivacyDecision {
    if flags.can_include_in_history == Some(0) {
        return PrivacyDecision::Deny(PrivacyDenyReason::CanIncludeInHistoryZero);
    }
    if flags.exclude_from_monitor_processing {
        return PrivacyDecision::Deny(PrivacyDenyReason::ExcludeFromMonitorProcessing);
    }
    if flags.clipboard_viewer_ignore {
        return PrivacyDecision::Deny(PrivacyDenyReason::ClipboardViewerIgnore);
    }
    if let Some(app) = source_app {
        let norm = normalize_exe_name(app);
        if !norm.is_empty()
            && ignored_apps
                .iter()
                .any(|ignored| normalize_exe_name(ignored) == norm)
        {
            return PrivacyDecision::Deny(PrivacyDenyReason::IgnoredPasswordManagerApp(norm));
        }
    }
    PrivacyDecision::Allow {
        cloud_sync_allowed: flags.allows_cloud_sync(),
    }
}

// ============================================================================
// Rich Content Classification: Color, Code, Link, Image, Files, Text
// ============================================================================

/// Supported 1-click color output formats on Color Swatch cards.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorFormat {
    Hex,
    Rgb,
    Hsl,
    Oklch,
}

/// Parsed color metadata with exact sRGB RGBA, ARGB swatch value, and format conversion.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ColorMeta {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
    /// Original parsed syntax family (e.g. `ColorFormat::Hex`, `ColorFormat::Oklch`).
    pub source_format: ColorFormat,
    /// Direct2D/Composition ARGB swatch value (`0xAARRGGBB`).
    pub argb: u32,
}

impl ColorMeta {
    pub fn from_rgba(r: u8, g: u8, b: u8, a: u8, source_format: ColorFormat) -> Self {
        let argb = ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
        Self {
            r,
            g,
            b,
            a,
            source_format,
            argb,
        }
    }

    pub fn to_hex(&self) -> String {
        if self.a == 255 {
            format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
        } else {
            format!("#{:02X}{:02X}{:02X}{:02X}", self.r, self.g, self.b, self.a)
        }
    }

    pub fn to_rgb_css(&self) -> String {
        if self.a == 255 {
            format!("rgb({}, {}, {})", self.r, self.g, self.b)
        } else {
            let alpha = (self.a as f32 / 255.0 * 100.0).round() / 100.0;
            format!("rgba({}, {}, {}, {alpha:.2})", self.r, self.g, self.b)
        }
    }

    pub fn to_hsl(&self) -> (f32, f32, f32) {
        let r = self.r as f32 / 255.0;
        let g = self.g as f32 / 255.0;
        let b = self.b as f32 / 255.0;
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let l = (max + min) * 0.5;
        let d = max - min;
        if d <= 1e-6 {
            return (0.0, 0.0, l * 100.0);
        }
        let s = if l > 0.5 {
            d / (2.0 - max - min)
        } else {
            d / (max + min)
        };
        let mut h = if (max - r).abs() <= 1e-6 {
            (g - b) / d + if g < b { 6.0 } else { 0.0 }
        } else if (max - g).abs() <= 1e-6 {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        h *= 60.0;
        (h.rem_euclid(360.0), s * 100.0, l * 100.0)
    }

    pub fn to_hsl_css(&self) -> String {
        let (h, s, l) = self.to_hsl();
        if self.a == 255 {
            format!("hsl({:.0}, {:.0}%, {:.0}%)", h, s, l)
        } else {
            let alpha = self.a as f32 / 255.0;
            format!("hsla({:.0}, {:.0}%, {:.0}%, {alpha:.2})", h, s, l)
        }
    }

    /// Converts sRGB to perceptual OKLCH `(L in 0..=1, C >= 0, H in 0..360)`.
    pub fn to_oklch(&self) -> (f32, f32, f32) {
        let r = srgb_to_linear(self.r as f32 / 255.0);
        let g = srgb_to_linear(self.g as f32 / 255.0);
        let b = srgb_to_linear(self.b as f32 / 255.0);

        let l_ = (0.41222146 * r + 0.53633255 * g + 0.051445995 * b).cbrt();
        let m_ = (0.2119035 * r + 0.6806995 * g + 0.10739696 * b).cbrt();
        let s_ = (0.08830246 * r + 0.28171885 * g + 0.6299787 * b).cbrt();

        let big_l = 0.21045426 * l_ + 0.7936178 * m_ - 0.004072047 * s_;
        let a = 1.9779985 * l_ - 2.4285922 * m_ + 0.4505937 * s_;
        let b_lab = 0.025904037 * l_ + 0.78277177 * m_ - 0.80867577 * s_;

        let c = (a * a + b_lab * b_lab).sqrt();
        let h = if c < 1e-5 {
            0.0
        } else {
            b_lab.atan2(a).to_degrees().rem_euclid(360.0)
        };
        (big_l.clamp(0.0, 1.0), c.max(0.0), h)
    }

    pub fn to_oklch_css(&self) -> String {
        let (l, c, h) = self.to_oklch();
        if self.a == 255 {
            format!("oklch({:.1}% {:.3} {:.1})", l * 100.0, c, h)
        } else {
            let alpha = self.a as f32 / 255.0;
            format!("oklch({:.1}% {:.3} {:.1} / {alpha:.2})", l * 100.0, c, h)
        }
    }

    pub fn format_as(&self, fmt: ColorFormat) -> String {
        match fmt {
            ColorFormat::Hex => self.to_hex(),
            ColorFormat::Rgb => self.to_rgb_css(),
            ColorFormat::Hsl => self.to_hsl_css(),
            ColorFormat::Oklch => self.to_oklch_css(),
        }
    }

    /// Relative luminance for picking crisp light/dark text ink over a full-bleed color swatch.
    pub fn prefers_dark_ink(&self) -> bool {
        let l = 0.2126 * srgb_to_linear(self.r as f32 / 255.0)
            + 0.7152 * srgb_to_linear(self.g as f32 / 255.0)
            + 0.0722 * srgb_to_linear(self.b as f32 / 255.0);
        l > 0.36
    }
}

/// Parses `#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`, `rgb()`, `rgba()`, `hsl()`, `hsla()`, `oklch()`.
pub fn parse_color(input: &str) -> Option<ColorMeta> {
    let s = input.trim();
    if s.is_empty() || s.len() > 72 || s.contains('\n') {
        return None;
    }
    if let Some(hex) = s.strip_prefix('#') {
        return parse_hex_color(hex);
    }
    let lower = s.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("rgba(")
        .or_else(|| lower.strip_prefix("rgb("))
        .and_then(|v| v.strip_suffix(')'))
    {
        return parse_rgb_color(inner);
    }
    if let Some(inner) = lower
        .strip_prefix("hsla(")
        .or_else(|| lower.strip_prefix("hsl("))
        .and_then(|v| v.strip_suffix(')'))
    {
        return parse_hsl_color(inner);
    }
    if let Some(inner) = lower
        .strip_prefix("oklch(")
        .and_then(|v| v.strip_suffix(')'))
    {
        return parse_oklch_color(inner);
    }
    None
}

fn parse_hex_color(hex: &str) -> Option<ColorMeta> {
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let (r, g, b, a) = match hex.len() {
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            (r, g, b, 255)
        }
        4 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            let a = u8::from_str_radix(&hex[3..4], 16).ok()? * 17;
            (r, g, b, a)
        }
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            (r, g, b, 255)
        }
        8 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
            (r, g, b, a)
        }
        _ => return None,
    };
    Some(ColorMeta::from_rgba(r, g, b, a, ColorFormat::Hex))
}

fn split_css_channels(inner: &str) -> (Vec<&str>, Option<&str>) {
    if let Some((left, alpha)) = inner.split_once('/') {
        let chans = left
            .split([',', ' ', '\t'])
            .filter(|t| !t.is_empty())
            .collect();
        (chans, Some(alpha.trim()))
    } else {
        let mut parts: Vec<&str> = inner
            .split([',', ' ', '\t'])
            .filter(|t| !t.is_empty())
            .collect();
        let alpha = if parts.len() == 4 { parts.pop() } else { None };
        (parts, alpha)
    }
}

fn parse_alpha(raw: Option<&str>) -> Option<u8> {
    let Some(s) = raw else {
        return Some(255);
    };
    let val = if let Some(pct) = s.strip_suffix('%') {
        pct.trim().parse::<f32>().ok()? / 100.0
    } else {
        s.parse::<f32>().ok()?
    };
    if !val.is_finite() || !(0.0..=1.0).contains(&val) {
        return None;
    }
    Some((val * 255.0).round().clamp(0.0, 255.0) as u8)
}

fn parse_rgb_channel(tok: &str) -> Option<u8> {
    if let Some(pct) = tok.strip_suffix('%') {
        let p = pct.parse::<f32>().ok()?;
        if !p.is_finite() || !(0.0..=100.0).contains(&p) {
            return None;
        }
        Some((p * 2.55).round().clamp(0.0, 255.0) as u8)
    } else {
        let v = tok.parse::<f32>().ok()?;
        if !v.is_finite() || !(0.0..=255.0).contains(&v) {
            return None;
        }
        Some(v.round().clamp(0.0, 255.0) as u8)
    }
}

fn parse_rgb_color(inner: &str) -> Option<ColorMeta> {
    let (chans, alpha) = split_css_channels(inner);
    if chans.len() != 3 {
        return None;
    }
    let r = parse_rgb_channel(chans[0])?;
    let g = parse_rgb_channel(chans[1])?;
    let b = parse_rgb_channel(chans[2])?;
    let a = parse_alpha(alpha)?;
    Some(ColorMeta::from_rgba(r, g, b, a, ColorFormat::Rgb))
}

fn parse_angle_deg(tok: &str) -> Option<f32> {
    let v = if let Some(d) = tok.strip_suffix("deg") {
        d.parse::<f32>().ok()?
    } else if let Some(t) = tok.strip_suffix("turn") {
        t.parse::<f32>().ok()? * 360.0
    } else if let Some(r) = tok.strip_suffix("rad") {
        r.parse::<f32>().ok()?.to_degrees()
    } else {
        tok.parse::<f32>().ok()?
    };
    v.is_finite().then(|| v.rem_euclid(360.0))
}

fn parse_hsl_color(inner: &str) -> Option<ColorMeta> {
    let (chans, alpha) = split_css_channels(inner);
    if chans.len() != 3 {
        return None;
    }
    let h = parse_angle_deg(chans[0])?;
    let s = chans[1].strip_suffix('%')?.parse::<f32>().ok()? / 100.0;
    let l = chans[2].strip_suffix('%')?.parse::<f32>().ok()? / 100.0;
    if !s.is_finite() || !l.is_finite() || !(0.0..=1.0).contains(&s) || !(0.0..=1.0).contains(&l) {
        return None;
    }
    let a = parse_alpha(alpha)?;
    let (r, g, b) = hsl_to_rgb(h, s, l);
    Some(ColorMeta::from_rgba(r, g, b, a, ColorFormat::Hsl))
}

fn parse_oklch_color(inner: &str) -> Option<ColorMeta> {
    let (chans, alpha) = split_css_channels(inner);
    if chans.len() != 3 {
        return None;
    }
    let l = if let Some(pct) = chans[0].strip_suffix('%') {
        pct.parse::<f32>().ok()? / 100.0
    } else {
        chans[0].parse::<f32>().ok()?
    };
    let c = chans[1].parse::<f32>().ok()?;
    let h = parse_angle_deg(chans[2])?;
    if !l.is_finite() || !c.is_finite() || !(0.0..=1.0).contains(&l) || !(0.0..=0.5).contains(&c) {
        return None;
    }
    let a = parse_alpha(alpha)?;
    let (r, g, b) = oklch_to_srgb(l, c, h);
    Some(ColorMeta::from_rgba(r, g, b, a, ColorFormat::Oklch))
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (u8, u8, u8) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c * 0.5;
    let (r1, g1, b1) = match h {
        h if h < 60.0 => (c, x, 0.0),
        h if h < 120.0 => (x, c, 0.0),
        h if h < 180.0 => (0.0, c, x),
        h if h < 240.0 => (0.0, x, c),
        h if h < 300.0 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (
        ((r1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    )
}

fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

fn oklch_to_srgb(big_l: f32, c: f32, h_deg: f32) -> (u8, u8, u8) {
    let rad = h_deg.to_radians();
    let a = c * rad.cos();
    let b = c * rad.sin();

    let l_ = big_l + 0.39633778 * a + 0.21580376 * b;
    let m_ = big_l - 0.105561346 * a - 0.06385417 * b;
    let s_ = big_l - 0.08948418 * a - 1.2914855 * b;

    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;

    let r_lin = 4.0767417 * l - 3.3077116 * m + 0.23096994 * s;
    let g_lin = -1.268438 * l + 2.6097574 * m - 0.34131938 * s;
    let b_lin = -0.0041960863 * l - 0.7034186 * m + 1.7076147 * s;

    (
        (linear_to_srgb(r_lin) * 255.0).round().clamp(0.0, 255.0) as u8,
        (linear_to_srgb(g_lin) * 255.0).round().clamp(0.0, 255.0) as u8,
        (linear_to_srgb(b_lin) * 255.0).round().clamp(0.0, 255.0) as u8,
    )
}

/// Detected programming language for monospace syntax-tinted code cards.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodeLanguage {
    Rust,
    TypeScript,
    JavaScript,
    Python,
    Luau,
    Sql,
    Json,
    HtmlCss,
    CSharpCpp,
    Shell,
    TomlYaml,
    GenericCode,
}

impl CodeLanguage {
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Rust => "RUST",
            Self::TypeScript => "TS",
            Self::JavaScript => "JS",
            Self::Python => "PY",
            Self::Luau => "LUAU",
            Self::Sql => "SQL",
            Self::Json => "JSON",
            Self::HtmlCss => "WEB",
            Self::CSharpCpp => "C++",
            Self::Shell => "SH",
            Self::TomlYaml => "CFG",
            Self::GenericCode => "CODE",
        }
    }
}

/// Syntax token tint category for Nightfall monospace preview cards.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyntaxTokenKind {
    Keyword,
    String,
    Comment,
    Number,
    Type,
    Operator,
    Plain,
}

impl SyntaxTokenKind {
    /// Nightfall obsidian syntax tint color (`0xAARRGGBB`).
    pub const fn nightfall_argb(self) -> u32 {
        match self {
            Self::Keyword => 0xffa7ccff,  // Glacier azure
            Self::String => 0xff9ee6b8,   // Mint leaf
            Self::Comment => 0xff7f8aa3,  // Muted slate
            Self::Number => 0xffffba8e,   // Warm amber
            Self::Type => 0xffd1b3ff,     // Soft lavender
            Self::Operator => 0xff8ed8f8, // Ice cyan
            Self::Plain => 0xfffafbfd,    // Crisp white ink
        }
    }
}

/// A syntax-tinted run inside a code preview line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyntaxToken {
    pub text: String,
    pub kind: SyntaxTokenKind,
}

/// Metadata attached to classified Code items.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeMeta {
    pub language: CodeLanguage,
    pub line_count: usize,
    pub preview_lines: Vec<Vec<SyntaxToken>>,
}

/// Metadata attached to classified URL/Link items.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkMeta {
    pub scheme: String,
    pub domain: String,
    pub path_summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// OCR indexing status for copied images/screenshots.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OcrStatus {
    #[default]
    Pending,
    Completed,
    Empty,
    Unavailable,
}

/// Metadata + compact preview thumbnail + OCR full-text index for Image/Screenshot items.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageMeta {
    pub width: u32,
    pub height: u32,
    pub byte_size: usize,
    pub thumb_w: u32,
    pub thumb_h: u32,
    /// Premultiplied/straight BGRA8 thumbnail bytes (`thumb_w * thumb_h * 4`).
    #[serde(default)]
    pub thumb_bgra: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ocr_text: Option<String>,
    #[serde(default)]
    pub ocr_status: OcrStatus,
}

/// Metadata for copied file lists (`CF_HDROP`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilesMeta {
    pub paths: Vec<String>,
    pub primary_name: String,
    pub extension_badge: String,
    pub total_bytes: u64,
}

/// Metadata for plain/rich text items.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextMeta {
    pub char_count: usize,
    pub word_count: usize,
    pub line_count: usize,
    pub has_rich_formatting: bool,
}

/// Rich automatic classification tag for every captured vault card.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ClipContentKind {
    Color(ColorMeta),
    Code(CodeMeta),
    Link(LinkMeta),
    Image(ImageMeta),
    Files(FilesMeta),
    Text(TextMeta),
}

/// Top filter tabs matching the Nightfall Clipboard Vault strip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipFilterTab {
    #[default]
    All,
    Pinned,
    Images,
    Code,
    Colors,
    Links,
}

impl ClipFilterTab {
    pub const ALL: [Self; 6] = [
        Self::All,
        Self::Pinned,
        Self::Images,
        Self::Code,
        Self::Colors,
        Self::Links,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Pinned => "Pinned",
            Self::Images => "Images",
            Self::Code => "Code",
            Self::Colors => "Colors",
            Self::Links => "Links",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" | "" => Some(Self::All),
            "pinned" | "pin" | "pins" => Some(Self::Pinned),
            "images" | "image" | "img" | "screenshots" => Some(Self::Images),
            "code" | "dev" => Some(Self::Code),
            "colors" | "color" | "swatches" => Some(Self::Colors),
            "links" | "link" | "urls" | "url" => Some(Self::Links),
            _ => None,
        }
    }
}

/// Classifies a URL/Link string and extracts scheme, host/domain, and concise path summary.
pub fn parse_link(input: &str) -> Option<LinkMeta> {
    let s = input.trim();
    if s.is_empty() || s.len() > 2048 || s.chars().any(char::is_whitespace) {
        return None;
    }
    if let Some(addr) = s.strip_prefix("mailto:") {
        let (_, domain) = addr.split_once('@')?;
        if domain.is_empty() || !domain.contains('.') {
            return None;
        }
        return Some(LinkMeta {
            scheme: "mailto".into(),
            domain: domain.to_ascii_lowercase(),
            path_summary: addr.to_owned(),
            title: None,
        });
    }
    let (scheme, rest) = s.split_once("://")?;
    let scheme_lc = scheme.to_ascii_lowercase();
    if !matches!(scheme_lc.as_str(), "http" | "https" | "ftp" | "ws" | "wss") {
        return None;
    }
    let (authority, path) = match rest.find(['/', '?', '#']) {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if host_port.starts_with('[') {
        host_port
            .split(']')
            .next()
            .unwrap_or(host_port)
            .trim_start_matches('[')
    } else {
        host_port.split(':').next().unwrap_or(host_port)
    };
    if host.is_empty() || (!host.contains('.') && !host.eq_ignore_ascii_case("localhost")) {
        return None;
    }
    let domain = host.trim_start_matches("www.").to_ascii_lowercase();
    let path_summary = if path.is_empty() || path == "/" {
        "/".into()
    } else {
        path.chars().take(64).collect()
    };
    Some(LinkMeta {
        scheme: scheme_lc,
        domain,
        path_summary,
        title: None,
    })
}

/// Heuristic source-code classifier + syntax token preview generator.
pub fn detect_code(input: &str) -> Option<CodeMeta> {
    let s = input.trim();
    if s.len() < 8 {
        return None;
    }

    // Fast JSON object/array check
    if ((s.starts_with('{') && s.ends_with('}')) || (s.starts_with('[') && s.ends_with(']')))
        && serde_json::from_str::<serde_json::Value>(s).is_ok()
    {
        return Some(build_code_meta(s, CodeLanguage::Json));
    }

    let lines: Vec<&str> = s.lines().collect();
    let mut scores: [(CodeLanguage, i32); 10] = [
        (CodeLanguage::Rust, 0),
        (CodeLanguage::TypeScript, 0),
        (CodeLanguage::JavaScript, 0),
        (CodeLanguage::Python, 0),
        (CodeLanguage::Luau, 0),
        (CodeLanguage::Sql, 0),
        (CodeLanguage::HtmlCss, 0),
        (CodeLanguage::CSharpCpp, 0),
        (CodeLanguage::Shell, 0),
        (CodeLanguage::TomlYaml, 0),
    ];

    let mut bump = |lang: CodeLanguage, pts: i32| {
        if let Some((_, sc)) = scores.iter_mut().find(|(l, _)| *l == lang) {
            *sc += pts;
        }
    };

    // Rust indicators
    if s.contains("fn ") && (s.contains("->") || s.contains('{')) {
        bump(CodeLanguage::Rust, 4);
    }
    if s.contains("pub struct ")
        || s.contains("pub enum ")
        || s.contains("impl ")
        || s.contains("let mut ")
        || s.contains("#[derive(")
        || s.contains("::")
    {
        bump(CodeLanguage::Rust, 3);
    }
    if s.contains("println!(") || s.contains("match ") && s.contains("=>") {
        bump(CodeLanguage::Rust, 2);
    }

    // TypeScript / JavaScript indicators
    if s.contains("interface ") || s.contains(": string") || s.contains(": number") {
        bump(CodeLanguage::TypeScript, 4);
    }
    if s.contains("const ") || s.contains("export ") || s.contains("async function ") {
        bump(CodeLanguage::TypeScript, 2);
        bump(CodeLanguage::JavaScript, 3);
    }
    if s.contains("=>") && (s.contains("const ") || s.contains("return ") || s.contains('{')) {
        bump(CodeLanguage::JavaScript, 2);
        bump(CodeLanguage::TypeScript, 2);
    }
    if s.contains("console.log(") {
        bump(CodeLanguage::JavaScript, 3);
    }

    // Python indicators
    if s.contains("def ") && s.contains(':') {
        bump(CodeLanguage::Python, 4);
    }
    if s.contains("import ") && !s.contains(';') {
        bump(CodeLanguage::Python, 2);
    }
    if s.contains("elif ") || s.contains("__init__") || s.contains("if __name__ ==") {
        bump(CodeLanguage::Python, 4);
    }

    // Luau indicators
    if s.contains("local function ") || (s.contains("local ") && s.contains("end")) {
        bump(CodeLanguage::Luau, 4);
    }
    if s.contains("game:GetService(") || s.contains("task.wait(") || s.contains("export type ") {
        bump(CodeLanguage::Luau, 4);
    }

    // SQL indicators
    let upper = s.to_ascii_uppercase();
    if (upper.contains("SELECT ") && upper.contains(" FROM "))
        || upper.starts_with("INSERT INTO ")
        || upper.starts_with("CREATE TABLE ")
        || upper.starts_with("UPDATE ") && upper.contains(" SET ")
    {
        bump(CodeLanguage::Sql, 5);
    }

    // HTML/CSS indicators
    if (s.contains("<div") || s.contains("<span") || s.contains("</")) && s.contains('>') {
        bump(CodeLanguage::HtmlCss, 4);
    }
    if s.contains('{')
        && s.contains('}')
        && (s.contains("display:") || s.contains("color:") || s.contains("background:"))
    {
        bump(CodeLanguage::HtmlCss, 4);
    }

    // C/C++/C# indicators
    if s.contains("#include <") || s.contains("std::") || s.contains("namespace ") {
        bump(CodeLanguage::CSharpCpp, 4);
    }
    if s.contains("public class ") || s.contains("private readonly ") {
        bump(CodeLanguage::CSharpCpp, 4);
    }

    // Shell / PowerShell indicators
    if s.starts_with("#!/")
        || s.contains("cargo ")
        || s.contains("git ")
        || s.contains("Get-ChildItem")
    {
        bump(CodeLanguage::Shell, 3);
    }
    if s.contains(" | ") && (s.contains("--") || s.contains("Select-Object")) {
        bump(CodeLanguage::Shell, 2);
    }

    // TOML / YAML indicators
    if lines.len() >= 2 && s.starts_with('[') && s.contains(" = ") {
        bump(CodeLanguage::TomlYaml, 3);
    }

    let (best_lang, best_score) = scores
        .into_iter()
        .max_by_key(|(_, sc)| *sc)
        .unwrap_or((CodeLanguage::GenericCode, 0));

    if best_score >= 3 {
        return Some(build_code_meta(s, best_lang));
    }

    // Fallback generic code structural check (must have multiple code symbols & multiline or braces)
    let symbol_hits = s
        .bytes()
        .filter(|b| matches!(b, b'{' | b'}' | b';' | b'=' | b'(' | b')'))
        .count();
    let has_structural = (s.contains('{') && s.contains('}'))
        || (lines.len() >= 3
            && lines
                .iter()
                .any(|l| l.starts_with("    ") || l.starts_with('\t')));
    if has_structural && symbol_hits >= 5 {
        return Some(build_code_meta(s, CodeLanguage::GenericCode));
    }
    None
}

fn build_code_meta(text: &str, language: CodeLanguage) -> CodeMeta {
    let line_count = text.lines().count().max(1);
    let preview_lines = tokenize_code_preview(text, language, 6);
    CodeMeta {
        language,
        line_count,
        preview_lines,
    }
}

/// Lightweight single-pass lexer producing syntax-tinted tokens for Nightfall code preview cards.
pub fn tokenize_code_preview(
    text: &str,
    lang: CodeLanguage,
    max_lines: usize,
) -> Vec<Vec<SyntaxToken>> {
    text.lines()
        .take(max_lines)
        .map(|line| tokenize_code_line(line, lang))
        .collect()
}

fn tokenize_code_line(line: &str, lang: CodeLanguage) -> Vec<SyntaxToken> {
    let trimmed_comment_prefix = match lang {
        CodeLanguage::Python | CodeLanguage::Shell | CodeLanguage::TomlYaml => "#",
        CodeLanguage::Luau | CodeLanguage::Sql => "--",
        _ => "//",
    };

    let mut out = Vec::new();
    let chars: Vec<char> = line.chars().take(120).collect();
    let n = chars.len();
    let mut i = 0;

    while i < n {
        // Line comment check
        if trimmed_comment_prefix.len() == 2
            && i + 1 < n
            && chars[i] == trimmed_comment_prefix.as_bytes()[0] as char
            && chars[i + 1] == trimmed_comment_prefix.as_bytes()[1] as char
        {
            out.push(SyntaxToken {
                text: chars[i..].iter().collect(),
                kind: SyntaxTokenKind::Comment,
            });
            break;
        }
        if trimmed_comment_prefix.len() == 1
            && chars[i] == trimmed_comment_prefix.as_bytes()[0] as char
        {
            out.push(SyntaxToken {
                text: chars[i..].iter().collect(),
                kind: SyntaxTokenKind::Comment,
            });
            break;
        }

        // Quoted string literal
        if matches!(chars[i], '"' | '\'' | '`') {
            let quote = chars[i];
            let start = i;
            i += 1;
            while i < n {
                if chars[i] == '\\' && i + 1 < n {
                    i += 2;
                    continue;
                }
                if chars[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push(SyntaxToken {
                text: chars[start..i].iter().collect(),
                kind: SyntaxTokenKind::String,
            });
            continue;
        }

        // Numeric literal
        if chars[i].is_ascii_digit() {
            let start = i;
            i += 1;
            while i < n && (chars[i].is_ascii_alphanumeric() || matches!(chars[i], '.' | '_')) {
                i += 1;
            }
            out.push(SyntaxToken {
                text: chars[start..i].iter().collect(),
                kind: SyntaxTokenKind::Number,
            });
            continue;
        }

        // Identifier / keyword / type
        if chars[i].is_ascii_alphabetic() || chars[i] == '_' {
            let start = i;
            i += 1;
            while i < n && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let kind = if is_keyword(&word, lang) {
                SyntaxTokenKind::Keyword
            } else if word.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                SyntaxTokenKind::Type
            } else {
                SyntaxTokenKind::Plain
            };
            out.push(SyntaxToken { text: word, kind });
            continue;
        }

        // Operators
        if matches!(
            chars[i],
            '=' | '>' | '<' | '+' | '-' | '*' | '/' | ':' | '!' | '&' | '|' | '?'
        ) {
            let start = i;
            i += 1;
            while i < n && matches!(chars[i], '=' | '>' | '<' | ':' | '&' | '|' | '-' | '+') {
                i += 1;
            }
            out.push(SyntaxToken {
                text: chars[start..i].iter().collect(),
                kind: SyntaxTokenKind::Operator,
            });
            continue;
        }

        // Plain punctuation / whitespace run
        let start = i;
        i += 1;
        while i < n
            && !chars[i].is_ascii_alphanumeric()
            && chars[i] != '_'
            && !matches!(
                chars[i],
                '"' | '\''
                    | '`'
                    | '='
                    | '>'
                    | '<'
                    | '+'
                    | '-'
                    | '*'
                    | '/'
                    | ':'
                    | '!'
                    | '&'
                    | '|'
                    | '?'
                    | '#'
            )
        {
            i += 1;
        }
        out.push(SyntaxToken {
            text: chars[start..i].iter().collect(),
            kind: SyntaxTokenKind::Plain,
        });
    }

    out
}

fn is_keyword(word: &str, lang: CodeLanguage) -> bool {
    let lc = word.to_ascii_lowercase();
    match lang {
        CodeLanguage::Sql => matches!(
            lc.as_str(),
            "select"
                | "from"
                | "where"
                | "insert"
                | "into"
                | "update"
                | "set"
                | "delete"
                | "create"
                | "table"
                | "join"
                | "left"
                | "inner"
                | "on"
                | "order"
                | "by"
                | "group"
                | "limit"
                | "and"
                | "or"
                | "as"
        ),
        _ => matches!(
            word,
            "fn" | "pub"
                | "let"
                | "mut"
                | "const"
                | "struct"
                | "enum"
                | "impl"
                | "trait"
                | "match"
                | "if"
                | "else"
                | "elif"
                | "for"
                | "while"
                | "loop"
                | "return"
                | "async"
                | "await"
                | "use"
                | "mod"
                | "import"
                | "export"
                | "from"
                | "function"
                | "local"
                | "end"
                | "then"
                | "def"
                | "class"
                | "interface"
                | "type"
                | "true"
                | "false"
                | "null"
                | "nil"
                | "None"
                | "Some"
                | "Ok"
                | "Err"
                | "self"
                | "Self"
        ),
    }
}

/// Automatically classifies text payloads into Color -> Link -> Code -> Text.
pub fn classify_text(text: &str, has_rich_formatting: bool) -> ClipContentKind {
    if let Some(color) = parse_color(text) {
        return ClipContentKind::Color(color);
    }
    if let Some(link) = parse_link(text) {
        return ClipContentKind::Link(link);
    }
    if let Some(code) = detect_code(text) {
        return ClipContentKind::Code(code);
    }
    ClipContentKind::Text(TextMeta {
        char_count: text.chars().count(),
        word_count: text.split_whitespace().count(),
        line_count: text.lines().count().max(1),
        has_rich_formatting,
    })
}

// ============================================================================
// Vault Entry, Pinboards, Retention Policy & Encrypted Persistence
// ============================================================================

/// A single captured item inside the Glint Clipboard & Visual Asset Vault.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClipboardItem {
    pub id: String,
    pub content_hash: u64,
    pub kind: ClipContentKind,
    /// Raw text payload (for Text/Code/Color/Link) or newline-joined paths (Files) or summary (Image).
    pub text_payload: String,
    /// Stripped plain-text representation pasted on `Shift+Enter`.
    pub plain_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_app: Option<String>,
    pub captured_at_ms: u64,
    pub last_used_ms: u64,
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinboard: Option<String>,
    pub cloud_sync_allowed: bool,
    pub estimated_bytes: usize,
}

impl ClipboardItem {
    pub fn matches_tab(&self, tab: ClipFilterTab) -> bool {
        match tab {
            ClipFilterTab::All => true,
            ClipFilterTab::Pinned => self.pinned,
            ClipFilterTab::Images => matches!(self.kind, ClipContentKind::Image(_)),
            ClipFilterTab::Code => matches!(self.kind, ClipContentKind::Code(_)),
            ClipFilterTab::Colors => matches!(self.kind, ClipContentKind::Color(_)),
            ClipFilterTab::Links => matches!(self.kind, ClipContentKind::Link(_)),
        }
    }

    pub fn ocr_text(&self) -> Option<&str> {
        match &self.kind {
            ClipContentKind::Image(img) => img.ocr_text.as_deref(),
            _ => None,
        }
    }

    /// Concise card header badge (e.g. `"#7CC6FF"`, `"RUST"`, `"github.com"`, `"OCR"`, `"FILES"`).
    pub fn badge_label(&self) -> String {
        match &self.kind {
            ClipContentKind::Color(c) => c.to_hex(),
            ClipContentKind::Code(c) => c.language.badge().to_owned(),
            ClipContentKind::Link(l) => l.domain.clone(),
            ClipContentKind::Image(img) => {
                if img
                    .ocr_text
                    .as_deref()
                    .is_some_and(|t| !t.trim().is_empty())
                {
                    format!("OCR · {}×{}", img.width, img.height)
                } else {
                    format!("IMG · {}×{}", img.width, img.height)
                }
            }
            ClipContentKind::Files(f) => {
                if f.paths.len() == 1 {
                    f.extension_badge.clone()
                } else {
                    format!("{} FILES", f.paths.len())
                }
            }
            ClipContentKind::Text(_) => "TEXT".into(),
        }
    }
}

/// Retention and disk-budget rules for automatic pruning.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultRetentionPolicy {
    /// Maximum number of unpinned items retained (Free = 25, Pro = 500+).
    pub max_items: usize,
    /// Maximum total estimated vault bytes on disk (default 64 MiB).
    pub max_disk_bytes: usize,
    /// Maximum age in seconds for unpinned entries (default 30 days).
    pub max_age_secs: u64,
    /// When true, pinned entries are shielded from count/age eviction.
    pub preserve_pinned: bool,
}

impl Default for VaultRetentionPolicy {
    fn default() -> Self {
        Self {
            max_items: 250,
            max_disk_bytes: 64 * 1024 * 1024,
            max_age_secs: 30 * 24 * 3600,
            preserve_pinned: true,
        }
    }
}

/// Raw clipboard capture payload supplied either by live Win32 reader or deterministic tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RawClipboardPayload {
    Text {
        text: String,
        has_rich_formatting: bool,
    },
    ImageBgra {
        width: u32,
        height: u32,
        bgra: Vec<u8>,
    },
    Files(Vec<String>),
}

/// Search match returned by instant fuzzy filtering.
#[derive(Clone, Debug, PartialEq)]
pub struct VaultSearchHit {
    pub item_id: String,
    pub score: i32,
    pub matched_ocr: bool,
}

/// Serialized envelope encrypted with ChaCha20-Poly1305.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct VaultDiskState {
    schema_version: u32,
    next_seq: u64,
    pinboards: Vec<String>,
    ignored_apps: Vec<String>,
    retention: VaultRetentionPolicy,
    items: Vec<ClipboardItem>,
}

/// Encrypted ChaCha20-Poly1305 persistence helpers under `%LOCALAPPDATA%\Glint\vault\`.
pub fn vault_dir() -> PathBuf {
    shell::data_file("vault")
}

pub fn default_vault_path() -> PathBuf {
    vault_dir().join(VAULT_DATA_FILENAME)
}

pub fn default_key_path() -> PathBuf {
    vault_dir().join(VAULT_KEY_FILENAME)
}

/// Encrypts arbitrary bytes with ChaCha20-Poly1305 (`GLNTCLPV || version || nonce(12) || ct || tag`).
pub fn encrypt_vault_blob(plaintext: &[u8], key: &[u8; 32]) -> io::Result<Vec<u8>> {
    let mut nonce_bytes = [0u8; 12];
    getrandom::fill(&mut nonce_bytes).map_err(|_| io::Error::other("CSPRNG unavailable"))?;

    let mut header = [0u8; 10];
    header[..8].copy_from_slice(VAULT_MAGIC);
    header[8..10].copy_from_slice(&VAULT_FORMAT_VERSION.to_le_bytes());

    let cipher = ChaCha20Poly1305::new(key.into());
    let nonce = Nonce::from(nonce_bytes);
    let mut buf = plaintext.to_vec();
    cipher
        .encrypt_in_place(&nonce, &header, &mut buf)
        .map_err(|_| io::Error::other("ChaCha20-Poly1305 encryption failed"))?;

    let mut out = Vec::with_capacity(header.len() + nonce_bytes.len() + buf.len());
    out.extend_from_slice(&header);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&buf);
    Ok(out)
}

/// Decrypts and authenticates a ChaCha20-Poly1305 vault blob.
pub fn decrypt_vault_blob(blob: &[u8], key: &[u8; 32]) -> io::Result<Vec<u8>> {
    // 8 magic + 2 version + 12 nonce + 16 Poly1305 tag = 38 bytes minimum
    if blob.len() < 38 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "encrypted vault payload truncated",
        ));
    }
    if &blob[..8] != VAULT_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid vault magic header",
        ));
    }
    let version = u16::from_le_bytes([blob[8], blob[9]]);
    if version != VAULT_FORMAT_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unsupported vault format version {version}"),
        ));
    }
    let header = &blob[..10];
    let nonce_arr: [u8; 12] = blob[10..22]
        .try_into()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid nonce"))?;
    let mut ct = blob[22..].to_vec();
    let cipher = ChaCha20Poly1305::new(key.into());
    cipher
        .decrypt_in_place(&Nonce::from(nonce_arr), header, &mut ct)
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "ChaCha20-Poly1305 authentication failed (wrong key or tampered vault)",
            )
        })?;
    Ok(ct)
}

fn read_dpapi_key(path: &Path) -> io::Result<[u8; 32]> {
    let wrapped = fs::read(path)?;
    if wrapped.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "empty vault key",
        ));
    }
    dpapi_unprotect(&wrapped)?
        .try_into()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "unexpected vault key length"))
}

/// Create a key only for a new vault. Never replace an unreadable key.
pub fn load_or_create_dpapi_key(key_path: &Path) -> io::Result<[u8; 32]> {
    if key_path.try_exists()? || key_path.with_file_name(VAULT_DATA_FILENAME).try_exists()? {
        return read_dpapi_key(key_path);
    }
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).map_err(|_| io::Error::other("CSPRNG unavailable"))?;
    if let Some(parent) = key_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let wrapped = dpapi_protect(&key)?;
    let mut file = fs::File::create_new(key_path)?;
    file.write_all(&wrapped)?;
    file.sync_all()?;
    Ok(key)
}

fn dpapi_protect(plain: &[u8]) -> io::Result<Vec<u8>> {
    unsafe {
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: plain.len() as u32,
            pbData: plain.as_ptr() as *mut u8,
        };
        let mut out_blob = CRYPT_INTEGER_BLOB::default();
        CryptProtectData(
            &in_blob,
            w!("Glint Clipboard Vault Key"),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .map_err(|e| io::Error::other(format!("CryptProtectData failed: {e}")))?;
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let vec = slice.to_vec();
        let _ = LocalFree(Some(HLOCAL(out_blob.pbData.cast())));
        Ok(vec)
    }
}

fn dpapi_unprotect(protected: &[u8]) -> io::Result<Vec<u8>> {
    unsafe {
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: protected.len() as u32,
            pbData: protected.as_ptr() as *mut u8,
        };
        let mut out_blob = CRYPT_INTEGER_BLOB::default();
        CryptUnprotectData(
            &in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .map_err(|e| io::Error::other(format!("CryptUnprotectData failed: {e}")))?;
        if out_blob.pbData.is_null() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "empty key"));
        }
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let vec = slice.to_vec();
        let _ = LocalFree(Some(HLOCAL(out_blob.pbData.cast())));
        Ok(vec)
    }
}

// ============================================================================
// Async WinRT Windows.Media.Ocr::OcrEngine Worker
// ============================================================================

/// Completed OCR extraction pushed back asynchronously from the background OCR worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OcrCompletion {
    pub item_id: String,
    pub status: OcrStatus,
    pub text: Option<String>,
}

struct OcrJob {
    item_id: String,
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}

/// Runs WinRT `Windows.Media.Ocr::OcrEngine` synchronously on a BGRA8 image buffer.
pub fn recognize_bgra_with_winrt_ocr(
    width: u32,
    height: u32,
    bgra: &[u8],
) -> Result<String, String> {
    if width == 0
        || height == 0
        || width > MAX_CAPTURE_IMAGE_DIM
        || height > MAX_CAPTURE_IMAGE_DIM
        || bgra.len() != width as usize * height as usize * 4
    {
        return Err("invalid BGRA image buffer for OCR".into());
    }
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|e| format!("Windows.Media.Ocr unavailable: {e}"))?;

    let writer = DataWriter::new().map_err(|e| format!("DataWriter init failed: {e}"))?;
    writer
        .WriteBytes(bgra)
        .map_err(|e| format!("DataWriter write failed: {e}"))?;
    let ibuf = writer
        .DetachBuffer()
        .map_err(|e| format!("DetachBuffer failed: {e}"))?;

    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &ibuf,
        BitmapPixelFormat::Bgra8,
        width as i32,
        height as i32,
        BitmapAlphaMode::Premultiplied,
    )
    .map_err(|e| format!("SoftwareBitmap create failed: {e}"))?;

    let async_op = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| format!("OcrEngine::RecognizeAsync failed: {e}"))?;
    let result = async_op
        .join()
        .map_err(|e| format!("OcrEngine wait failed: {e}"))?;

    let text = result
        .Text()
        .map_err(|e| format!("OcrResult::Text failed: {e}"))?
        .to_string_lossy();
    Ok(text.trim().to_owned())
}

/// Background worker running `Windows.Media.Ocr` off the UI thread (0% CPU when idle).
pub struct OcrWorker {
    tx: Option<mpsc::Sender<OcrJob>>,
    rx: Arc<Mutex<mpsc::Receiver<OcrCompletion>>>,
    join: Option<JoinHandle<()>>,
}

impl OcrWorker {
    pub fn start(bus: Option<SuiteBus>) -> io::Result<Self> {
        let (job_tx, job_rx) = mpsc::channel::<OcrJob>();
        let (done_tx, done_rx) = mpsc::channel::<OcrCompletion>();
        let join = thread::Builder::new()
            .name("glint-clip-ocr".into())
            .spawn(move || {
                let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
                while let Ok(job) = job_rx.recv() {
                    let completion =
                        match recognize_bgra_with_winrt_ocr(job.width, job.height, &job.bgra) {
                            Ok(txt) if !txt.is_empty() => OcrCompletion {
                                item_id: job.item_id,
                                status: OcrStatus::Completed,
                                text: Some(txt),
                            },
                            Ok(_) => OcrCompletion {
                                item_id: job.item_id,
                                status: OcrStatus::Empty,
                                text: None,
                            },
                            Err(_) => OcrCompletion {
                                item_id: job.item_id,
                                status: OcrStatus::Unavailable,
                                text: None,
                            },
                        };
                    let _ = done_tx.send(completion);
                    if let Some(ref b) = bus {
                        b.mark_dirty(DirtyFlags::CLIPBOARD);
                    }
                }
                if com_ok {
                    unsafe { CoUninitialize() };
                }
            })?;
        Ok(Self {
            tx: Some(job_tx),
            rx: Arc::new(Mutex::new(done_rx)),
            join: Some(join),
        })
    }

    pub fn enqueue(&self, item_id: String, width: u32, height: u32, bgra: Vec<u8>) -> bool {
        self.tx.as_ref().is_some_and(|tx| {
            tx.send(OcrJob {
                item_id,
                width,
                height,
                bgra,
            })
            .is_ok()
        })
    }

    pub fn drain_completions(&self) -> Vec<OcrCompletion> {
        let Ok(rx) = self.rx.lock() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        while let Ok(done) = rx.try_recv() {
            out.push(done);
        }
        out
    }

    pub fn stop(mut self) {
        self.tx.take();
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for OcrWorker {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

// ============================================================================
// Core ClipboardVault Controller
// ============================================================================

/// Stateful controller for Feature #2 Glint Clipboard & Visual Asset Vault.
#[derive(Clone, Debug)]
pub struct ClipboardVault {
    pub enabled: bool,
    pub is_open: bool,
    pub active_tab: ClipFilterTab,
    pub active_pinboard: Option<String>,
    pub search_query: String,
    pub selected_index: usize,
    pub scroll_x_dip: f32,
    pub retention: VaultRetentionPolicy,
    pub ignored_apps: Vec<String>,
    pub pinboards: Vec<String>,
    pub items: Vec<ClipboardItem>,
    pub rejected_privacy_count: u64,
    next_seq: u64,
    // An uninitialized or failed load must never authorize a write on shutdown.
    storage_dir: Option<PathBuf>,
    load_error: Option<String>,
}

impl Default for ClipboardVault {
    fn default() -> Self {
        Self::new()
    }
}

impl ClipboardVault {
    pub fn new() -> Self {
        Self {
            enabled: false,
            is_open: false,
            active_tab: ClipFilterTab::All,
            active_pinboard: None,
            search_query: String::new(),
            selected_index: 0,
            scroll_x_dip: 0.0,
            retention: VaultRetentionPolicy::default(),
            ignored_apps: default_ignored_apps(),
            pinboards: vec!["Work".into(), "Design".into(), "Dev".into()],
            items: Vec::new(),
            rejected_privacy_count: 0,
            next_seq: 1,
            storage_dir: None,
            load_error: None,
        }
    }

    /// Called only after opt-in. A missing file is a fresh vault, a failed
    /// load disables capture and preserves both files until the next retry.
    pub fn load_or_default() -> Self {
        Self::load_store(&vault_dir())
    }

    fn load_store(dir: &Path) -> Self {
        let path = dir.join(VAULT_DATA_FILENAME);
        let key = dir.join(VAULT_KEY_FILENAME);
        let load = || -> io::Result<Self> {
            if path.try_exists()? {
                Self::load_encrypted_from(&path, &read_dpapi_key(&key)?)
            } else {
                if key.try_exists()? {
                    read_dpapi_key(&key)?;
                }
                Ok(Self::new())
            }
        };
        match load() {
            Ok(mut vault) => {
                vault.storage_dir = Some(dir.to_owned());
                vault.enabled = true;
                vault
            }
            Err(error) => Self {
                load_error: Some(format!("Clipboard capture paused. Could not open saved vault ({error}). Repair or restore the vault and key, then enable again.")),
                ..Self::new()
            },
        }
    }

    pub(super) fn set_capture(&mut self, enabled: bool, persistent: bool) -> io::Result<()> {
        if enabled {
            if persistent && self.storage_dir.is_none() {
                *self = Self::load_or_default();
                if let Some(error) = &self.load_error {
                    return Err(io::Error::other(error.clone()));
                }
            }
            self.enabled = true;
        } else {
            self.enabled = false;
            self.is_open = false;
            self.search_query.clear();
            if persistent && self.storage_dir.is_some() {
                // On failure, leave pending changes in memory for an exit retry.
                self.save_default()?;
            }
            *self = Self::new();
        }
        Ok(())
    }

    pub fn persistence_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    pub fn save_default(&self) -> io::Result<()> {
        if let Some(error) = &self.load_error {
            return Err(io::Error::other(error.clone()));
        }
        let Some(dir) = self.storage_dir.as_ref() else {
            return Ok(());
        };
        let key = load_or_create_dpapi_key(&dir.join(VAULT_KEY_FILENAME))?;
        self.save_encrypted_to(&dir.join(VAULT_DATA_FILENAME), &key)
    }

    /// Saves encrypted vault state atomically to `path` with ChaCha20-Poly1305.
    pub fn save_encrypted_to(&self, path: &Path, key: &[u8; 32]) -> io::Result<()> {
        if let Some(error) = &self.load_error {
            return Err(io::Error::other(error.clone()));
        }
        let disk = VaultDiskState {
            schema_version: 1,
            next_seq: self.next_seq,
            pinboards: self.pinboards.clone(),
            ignored_apps: self.ignored_apps.clone(),
            retention: self.retention.clone(),
            items: self.items.clone(),
        };
        let json =
            serde_json::to_vec(&disk).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let encrypted = encrypt_vault_blob(&json, key)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        write_atomic(path, &encrypted)
    }

    /// Loads and decrypts vault state from `path` with ChaCha20-Poly1305.
    pub fn load_encrypted_from(path: &Path, key: &[u8; 32]) -> io::Result<Self> {
        let raw = fs::read(path)?;
        let plain = decrypt_vault_blob(&raw, key)?;
        let disk: VaultDiskState = serde_json::from_slice(&plain)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        if disk.schema_version != 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported clipboard schema",
            ));
        }
        let mut vault = Self::new();
        vault.next_seq = disk.next_seq.max(1);
        if !disk.pinboards.is_empty() {
            vault.pinboards = disk.pinboards;
        }
        if !disk.ignored_apps.is_empty() {
            vault.ignored_apps = disk.ignored_apps;
        }
        vault.retention = disk.retention;
        vault.items = disk.items;
        Ok(vault)
    }

    /// Ingests a captured clipboard payload after strictly enforcing the password-manager privacy guard.
    ///
    /// Returns `Ok(Some(item_id))` when accepted/promoted, `Ok(None)` when empty/ignored,
    /// or `Err(PrivacyDenyReason)` when rejected by privacy formats or ignored password-manager apps.
    pub fn ingest(
        &mut self,
        payload: RawClipboardPayload,
        privacy: &ClipboardPrivacyFlags,
        source_app: Option<String>,
        now_ms: u64,
    ) -> Result<Option<String>, PrivacyDenyReason> {
        if !self.enabled || self.load_error.is_some() {
            return Ok(None);
        }
        let cloud_sync_allowed =
            match evaluate_privacy_policy(privacy, source_app.as_deref(), &self.ignored_apps) {
                PrivacyDecision::Allow { cloud_sync_allowed } => cloud_sync_allowed,
                PrivacyDecision::Deny(reason) => {
                    self.rejected_privacy_count = self.rejected_privacy_count.saturating_add(1);
                    return Err(reason);
                }
            };

        let (kind, text_payload, plain_text, hash, estimated_bytes) = match payload {
            RawClipboardPayload::Text {
                text,
                has_rich_formatting,
            } => {
                if text.is_empty() || text.len() > MAX_CAPTURE_TEXT_BYTES {
                    return Ok(None);
                }
                let normalized_plain = strip_rich_whitespace_artifacts(&text);
                let kind = classify_text(&text, has_rich_formatting);
                let hash = fnv1a64(text.as_bytes());
                let bytes = text.len() + normalized_plain.len() + 128;
                (kind, text, normalized_plain, hash, bytes)
            }
            RawClipboardPayload::ImageBgra {
                width,
                height,
                bgra,
            } => {
                if width == 0
                    || height == 0
                    || width > MAX_CAPTURE_IMAGE_DIM
                    || height > MAX_CAPTURE_IMAGE_DIM
                    || bgra.len() != width as usize * height as usize * 4
                {
                    return Ok(None);
                }
                let (thumb_w, thumb_h, thumb_bgra) = downsample_bgra(&bgra, width, height);
                let hash = fnv1a64(&bgra);
                let byte_size = bgra.len();
                let summary = format!("Screenshot {width}×{height}");
                let est = thumb_bgra.len() + 256;
                let kind = ClipContentKind::Image(ImageMeta {
                    width,
                    height,
                    byte_size,
                    thumb_w,
                    thumb_h,
                    thumb_bgra,
                    ocr_text: None,
                    ocr_status: OcrStatus::Pending,
                });
                (kind, summary.clone(), summary, hash, est)
            }
            RawClipboardPayload::Files(paths) => {
                let clean: Vec<String> = paths
                    .into_iter()
                    .map(|p| p.trim().to_owned())
                    .filter(|p| !p.is_empty())
                    .collect();
                if clean.is_empty() {
                    return Ok(None);
                }
                let primary_name = Path::new(&clean[0])
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&clean[0])
                    .to_owned();
                let extension_badge = Path::new(&clean[0])
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_uppercase())
                    .unwrap_or_else(|| "FILE".into());
                let total_bytes: u64 = clean
                    .iter()
                    .filter_map(|p| fs::metadata(p).ok().map(|m| m.len()))
                    .sum();
                let joined = clean.join("\n");
                let hash = fnv1a64(joined.as_bytes());
                let est = joined.len() * 2 + 128;
                let kind = ClipContentKind::Files(FilesMeta {
                    paths: clean,
                    primary_name,
                    extension_badge,
                    total_bytes,
                });
                (kind, joined.clone(), joined, hash, est)
            }
        };

        // Deduplicate: promote identical existing item to top while preserving pin/pinboard/OCR.
        if let Some(pos) = self.items.iter().position(|it| it.content_hash == hash) {
            let mut existing = self.items.remove(pos);
            existing.last_used_ms = now_ms;
            existing.captured_at_ms = now_ms;
            if source_app.is_some() {
                existing.source_app = source_app;
            }
            existing.cloud_sync_allowed = cloud_sync_allowed;
            let id = existing.id.clone();
            self.items.insert(0, existing);
            return Ok(Some(id));
        }

        let id = format!("clip-{:06}", self.next_seq);
        self.next_seq = self.next_seq.saturating_add(1);

        let item = ClipboardItem {
            id: id.clone(),
            content_hash: hash,
            kind,
            text_payload,
            plain_text,
            source_app,
            captured_at_ms: now_ms,
            last_used_ms: now_ms,
            pinned: false,
            pinboard: None,
            cloud_sync_allowed,
            estimated_bytes,
        };
        self.items.insert(0, item);
        self.prune(now_ms);
        Ok(Some(id))
    }

    /// Applies an asynchronous OCR completion to the matching image card.
    pub fn apply_ocr_completion(&mut self, done: OcrCompletion) -> bool {
        let Some(item) = self.items.iter_mut().find(|it| it.id == done.item_id) else {
            return false;
        };
        if let ClipContentKind::Image(ref mut img) = item.kind {
            img.ocr_status = done.status;
            img.ocr_text = done.text.clone();
            if let Some(ref txt) = done.text {
                item.plain_text = txt.clone();
                item.estimated_bytes = item.estimated_bytes.saturating_add(txt.len());
            }
            return true;
        }
        false
    }

    /// Toggles pin status on an item and returns its new pinned state.
    pub fn toggle_pin(&mut self, id: &str) -> Option<bool> {
        let item = self.items.iter_mut().find(|it| it.id == id)?;
        item.pinned = !item.pinned;
        Some(item.pinned)
    }

    /// Creates a named pinboard if it does not already exist.
    pub fn create_pinboard(&mut self, name: &str) -> bool {
        let clean = name.trim();
        if clean.is_empty()
            || clean.len() > 32
            || self.pinboards.iter().any(|p| p.eq_ignore_ascii_case(clean))
        {
            return false;
        }
        self.pinboards.push(clean.to_owned());
        true
    }

    /// Assigns an item to a named pinboard (and auto-pins it so retention never drops it).
    pub fn assign_pinboard(&mut self, item_id: &str, pinboard: Option<&str>) -> bool {
        if let Some(name) = pinboard {
            self.create_pinboard(name);
        }
        let Some(item) = self.items.iter_mut().find(|it| it.id == item_id) else {
            return false;
        };
        item.pinboard = pinboard
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        if item.pinboard.is_some() {
            item.pinned = true;
        }
        true
    }

    pub fn remove_item(&mut self, id: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|it| it.id != id);
        self.items.len() != before
    }

    /// Clears all unpinned items (or everything when `include_pinned == true`).
    pub fn clear(&mut self, include_pinned: bool) -> usize {
        let before = self.items.len();
        if include_pinned {
            self.items.clear();
        } else {
            self.items.retain(|it| it.pinned);
        }
        before - self.items.len()
    }

    pub fn get(&self, id: &str) -> Option<&ClipboardItem> {
        self.items.iter().find(|it| it.id == id)
    }

    /// Applies retention max-age, max-items, and max-disk-bytes pruning (evicting oldest unpinned first).
    pub fn prune(&mut self, now_ms: u64) -> usize {
        let before = self.items.len();
        let max_age_ms = self.retention.max_age_secs.saturating_mul(1_000);

        // 1. Age-based pruning (preserving pinned items when configured)
        if max_age_ms > 0 && now_ms > max_age_ms {
            let cutoff = now_ms - max_age_ms;
            self.items.retain(|it| {
                (self.retention.preserve_pinned && it.pinned) || it.last_used_ms >= cutoff
            });
        }

        // 2. Count-based pruning on unpinned items
        let mut unpinned_seen = 0usize;
        let max_items = self.retention.max_items;
        let preserve_pinned = self.retention.preserve_pinned;
        self.items.retain(|it| {
            if preserve_pinned && it.pinned {
                true
            } else {
                unpinned_seen += 1;
                unpinned_seen <= max_items
            }
        });

        // 3. Disk budget pruning (evict oldest unpinned first; only evict pinned if strictly necessary)
        let mut total_bytes: usize = self.items.iter().map(|it| it.estimated_bytes).sum();
        while total_bytes > self.retention.max_disk_bytes && !self.items.is_empty() {
            let evict_idx = self
                .items
                .iter()
                .rposition(|it| !it.pinned)
                .or_else(|| (!self.retention.preserve_pinned).then_some(self.items.len() - 1));
            let Some(idx) = evict_idx else {
                break;
            };
            total_bytes = total_bytes.saturating_sub(self.items[idx].estimated_bytes);
            self.items.remove(idx);
        }

        before.saturating_sub(self.items.len())
    }

    /// Instant `<1ms` fuzzy search across active filter tab, optional pinboard, text, OCR, color & links.
    pub fn search(
        &self,
        query: &str,
        tab: ClipFilterTab,
        pinboard: Option<&str>,
    ) -> Vec<VaultSearchHit> {
        if !self.enabled {
            return Vec::new();
        }
        let needle = query.trim().to_ascii_lowercase();
        let mut hits = Vec::new();

        for (idx, item) in self.items.iter().enumerate() {
            if !item.matches_tab(tab) {
                continue;
            }
            if let Some(pb) = pinboard {
                if !item
                    .pinboard
                    .as_deref()
                    .is_some_and(|p| p.eq_ignore_ascii_case(pb))
                {
                    continue;
                }
            }
            if needle.is_empty() {
                let recency_bonus = 10_000_i32.saturating_sub(idx as i32 * 10);
                let pin_bonus = if item.pinned { 50 } else { 0 };
                hits.push(VaultSearchHit {
                    item_id: item.id.clone(),
                    score: recency_bonus + pin_bonus,
                    matched_ocr: false,
                });
                continue;
            }

            let mut best_score = fuzzy_score(&needle, &item.text_payload);
            let mut matched_ocr = false;

            if let Some(ocr) = item.ocr_text() {
                if let Some(ocr_sc) = fuzzy_score(&needle, ocr) {
                    if best_score.is_none_or(|b| ocr_sc + 40 > b) {
                        best_score = Some(ocr_sc + 40);
                        matched_ocr = true;
                    }
                }
            }
            if let ClipContentKind::Color(ref c) = item.kind {
                for repr in [c.to_hex(), c.to_rgb_css(), c.to_hsl_css(), c.to_oklch_css()] {
                    if let Some(sc) = fuzzy_score(&needle, &repr) {
                        best_score = Some(best_score.map_or(sc + 30, |b| b.max(sc + 30)));
                    }
                }
            }
            if let ClipContentKind::Code(ref c) = item.kind {
                if let Some(sc) = fuzzy_score(&needle, c.language.badge()) {
                    best_score = Some(best_score.map_or(sc + 20, |b| b.max(sc + 20)));
                }
            }
            if let ClipContentKind::Link(ref l) = item.kind {
                if let Some(sc) = fuzzy_score(&needle, &l.domain) {
                    best_score = Some(best_score.map_or(sc + 25, |b| b.max(sc + 25)));
                }
            }
            if let Some(ref app) = item.source_app {
                if let Some(sc) = fuzzy_score(&needle, app) {
                    best_score = Some(best_score.map_or(sc, |b| b.max(sc)));
                }
            }
            if let Some(ref pb) = item.pinboard {
                if let Some(sc) = fuzzy_score(&needle, pb) {
                    best_score = Some(best_score.map_or(sc + 15, |b| b.max(sc + 15)));
                }
            }

            if let Some(sc) = best_score {
                let pin_bonus = if item.pinned { 20 } else { 0 };
                let recency = (500 - (idx as i32 * 2)).max(0);
                hits.push(VaultSearchHit {
                    item_id: item.id.clone(),
                    score: sc + pin_bonus + recency,
                    matched_ocr,
                });
            }
        }

        hits.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.item_id.cmp(&b.item_id))
        });
        hits
    }

    /// Resolves the exact string pasted for an item (supports `Shift+Enter` plain-text stripping
    /// and 1-click color format conversion).
    pub fn resolve_paste_text(
        &self,
        id: &str,
        plain_text: bool,
        color_override: Option<ColorFormat>,
    ) -> Option<String> {
        let item = self.get(id)?;
        if let (Some(fmt), ClipContentKind::Color(c)) = (color_override, &item.kind) {
            return Some(c.format_as(fmt));
        }
        if plain_text {
            Some(item.plain_text.clone())
        } else {
            Some(item.text_payload.clone())
        }
    }

    /// Pastes an item into the previous foreground window via Win32 clipboard + `SendInput` (`Ctrl+V`).
    pub fn paste_item(
        &mut self,
        id: &str,
        plain_text: bool,
        color_override: Option<ColorFormat>,
        now_ms: u64,
        execute_win32: bool,
    ) -> Result<String, String> {
        if !self.enabled {
            return Err("Clipboard Vault is disabled".into());
        }
        let text = self
            .resolve_paste_text(id, plain_text, color_override)
            .ok_or_else(|| format!("clipboard item `{id}` not found"))?;

        if let Some(it) = self.items.iter_mut().find(|it| it.id == id) {
            it.last_used_ms = now_ms;
        }

        if execute_win32 {
            write_clipboard_unicode_text(&text)?;
            send_ctrl_v_paste()?;
        }
        Ok(text)
    }

    pub fn estimated_total_bytes(&self) -> usize {
        self.items.iter().map(|it| it.estimated_bytes).sum()
    }
}

// ============================================================================
// Responsive Horizontal Card Strip Layout (ResponsiveMetrics)
// ============================================================================

/// Clickable filter tab pill geometry inside the Clipboard Vault header bar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClipTabRect {
    pub tab: ClipFilterTab,
    pub rect: Box2,
}

/// Visual card slot in the horizontal Nightfall Clipboard Vault strip (`20px` radius).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClipCardSlot {
    pub index: usize,
    pub rect: Box2,
    pub radius: f32,
    pub visible: bool,
}

/// Complete mathematically clamped layout for the horizontal Clipboard Vault strip.
#[derive(Clone, Debug, PartialEq)]
pub struct ClipboardStripLayout {
    pub strip_rect: Box2,
    pub header_rect: Box2,
    pub search_rect: Box2,
    pub tab_rects: Vec<ClipTabRect>,
    pub cards_viewport: Box2,
    pub card_slots: Vec<ClipCardSlot>,
    pub total_content_w: f32,
}

/// Computes the zero-overlap horizontal Nightfall card strip layout for any screen/DPI.
pub fn compute_strip_layout(
    metrics: &ResponsiveMetrics,
    item_count: usize,
    scroll_x_dip: f32,
) -> ClipboardStripLayout {
    let strip_rect = metrics.dock_anchored_panel(
        metrics.clipboard_strip_w,
        metrics.clipboard_strip_h,
        metrics.viewport_w * 0.5,
    );
    let pad = 14.0_f32.min(strip_rect.w * 0.05);
    let header_h = 34.0_f32.min((strip_rect.h - 2.0 * pad) * 0.25).max(24.0);
    let header_rect = b(
        strip_rect.x + pad,
        strip_rect.y + pad,
        (strip_rect.w - 2.0 * pad).max(1.0),
        header_h,
    );

    let search_w = (header_rect.w * 0.28).clamp(120.0_f32.min(header_rect.w * 0.5), 260.0);
    let search_rect = b(header_rect.x, header_rect.y, search_w, header_h);

    let tabs_x = search_rect.x + search_rect.w + 10.0;
    let tabs_avail = (header_rect.x + header_rect.w - tabs_x).max(0.0);
    let tab_gap = 6.0;
    let tab_count = ClipFilterTab::ALL.len() as f32;
    let tab_w = ((tabs_avail - tab_gap * (tab_count - 1.0)) / tab_count).clamp(32.0, 84.0);

    let mut tab_rects = Vec::with_capacity(ClipFilterTab::ALL.len());
    let mut cursor_x = tabs_x;
    for tab in ClipFilterTab::ALL {
        let w = tab_w.min((header_rect.x + header_rect.w - cursor_x).max(0.0));
        if w >= 20.0 {
            tab_rects.push(ClipTabRect {
                tab,
                rect: b(cursor_x, header_rect.y + 3.0, w, (header_h - 6.0).max(16.0)),
            });
            cursor_x += w + tab_gap;
        }
    }

    let cards_y = header_rect.y + header_rect.h + 10.0;
    let cards_h = (strip_rect.y + strip_rect.h - pad - cards_y).max(64.0);
    let cards_viewport = b(
        strip_rect.x + pad,
        cards_y,
        (strip_rect.w - 2.0 * pad).max(1.0),
        cards_h,
    );

    let card_gap = 12.0;
    let card_w = metrics
        .clipboard_card_w
        .min(cards_viewport.w)
        .max(120.0_f32.min(cards_viewport.w));
    let scroll = scroll_x_dip.max(0.0);
    let total_content_w = if item_count == 0 {
        0.0
    } else {
        item_count as f32 * card_w + (item_count.saturating_sub(1)) as f32 * card_gap
    };

    let mut card_slots = Vec::with_capacity(item_count);
    for idx in 0..item_count {
        let x = cards_viewport.x + idx as f32 * (card_w + card_gap) - scroll;
        let rect = b(x, cards_viewport.y, card_w, cards_viewport.h);
        let visible =
            rect.x + rect.w > cards_viewport.x && rect.x < cards_viewport.x + cards_viewport.w;
        card_slots.push(ClipCardSlot {
            index: idx,
            rect,
            radius: 20.0,
            visible,
        });
    }

    ClipboardStripLayout {
        strip_rect,
        header_rect,
        search_rect,
        tab_rects,
        cards_viewport,
        card_slots,
        total_content_w,
    }
}

// ============================================================================
// Real Win32 Event-Driven Clipboard Listener & DataExchange Integration
// ============================================================================

/// Live clipboard event delivered from the `AddClipboardFormatListener` worker thread.
#[derive(Clone, Debug)]
pub struct LiveClipboardCapture {
    pub sequence_number: u32,
    pub privacy: ClipboardPrivacyFlags,
    pub source_app: Option<String>,
    pub payload: Option<RawClipboardPayload>,
}

/// Background event-driven Win32 clipboard monitor using `AddClipboardFormatListener`.
pub struct ClipboardListener {
    hwnd_raw: Arc<AtomicU64>,
    stop_flag: Arc<AtomicBool>,
    self_paste_guard: Arc<AtomicBool>,
    rx: Arc<Mutex<mpsc::Receiver<LiveClipboardCapture>>>,
    join: Option<JoinHandle<()>>,
}

struct ListenerContext {
    tx: mpsc::Sender<LiveClipboardCapture>,
    last_seq: AtomicU32,
    self_paste_guard: Arc<AtomicBool>,
    bus: Option<SuiteBus>,
}

static LISTENER_CTX: Mutex<Option<Arc<ListenerContext>>> = Mutex::new(None);

impl ClipboardListener {
    /// Starts a zero-polling message-only window registered with `AddClipboardFormatListener`.
    pub fn start(bus: Option<SuiteBus>) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel::<LiveClipboardCapture>();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<io::Result<u64>>(1);
        let stop_flag = Arc::new(AtomicBool::new(false));
        let self_paste_guard = Arc::new(AtomicBool::new(false));
        let hwnd_raw = Arc::new(AtomicU64::new(0));

        let ctx = Arc::new(ListenerContext {
            tx,
            last_seq: AtomicU32::new(unsafe { GetClipboardSequenceNumber() }),
            self_paste_guard: Arc::clone(&self_paste_guard),
            bus,
        });
        if let Ok(mut slot) = LISTENER_CTX.lock() {
            *slot = Some(Arc::clone(&ctx));
        }

        let thread_hwnd = Arc::clone(&hwnd_raw);
        let thread_stop = Arc::clone(&stop_flag);
        let join = thread::Builder::new()
            .name("glint-clipboard-listener".into())
            .spawn(move || unsafe {
                let class_name = HSTRING::from("GlintClipboardVaultListener");
                let hinst = GetModuleHandleW(None).unwrap_or_default();
                let wc = WNDCLASSEXW {
                    cbSize: size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(clipboard_wnd_proc),
                    hInstance: hinst.into(),
                    lpszClassName: PCWSTR(class_name.as_ptr()),
                    ..Default::default()
                };
                let _ = RegisterClassExW(&wc);

                let hwnd = match CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    &class_name,
                    w!("GlintClipboardListener"),
                    WINDOW_STYLE(0),
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    Some(hinst.into()),
                    None,
                ) {
                    Ok(h) => h,
                    Err(e) => {
                        let _ = ready_tx.send(Err(io::Error::other(e.to_string())));
                        return;
                    }
                };

                if let Err(e) = AddClipboardFormatListener(hwnd) {
                    let _ = DestroyWindow(hwnd);
                    let _ = UnregisterClassW(&class_name, Some(hinst.into()));
                    let _ = ready_tx.send(Err(io::Error::other(e.to_string())));
                    return;
                }

                let raw = hwnd.0 as usize as u64;
                thread_hwnd.store(raw, Ordering::Release);
                let _ = ready_tx.send(Ok(raw));

                let mut msg = MSG::default();
                while !thread_stop.load(Ordering::Acquire)
                    && GetMessageW(&mut msg, None, 0, 0).0 > 0
                {
                    DispatchMessageW(&msg);
                }

                let _ = RemoveClipboardFormatListener(hwnd);
                let _ = DestroyWindow(hwnd);
                let _ = UnregisterClassW(&class_name, Some(hinst.into()));
                if let Ok(mut slot) = LISTENER_CTX.lock() {
                    *slot = None;
                }
            })?;

        match ready_rx.recv() {
            Ok(Ok(_)) => Ok(Self {
                hwnd_raw,
                stop_flag,
                self_paste_guard,
                rx: Arc::new(Mutex::new(rx)),
                join: Some(join),
            }),
            Ok(Err(e)) => {
                let _ = join.join();
                Err(e)
            }
            Err(_) => {
                let _ = join.join();
                Err(io::Error::other("clipboard listener failed to initialize"))
            }
        }
    }

    /// Suppresses the next clipboard update caused by Glint's own paste operation.
    pub fn arm_self_paste_guard(&self) {
        self.self_paste_guard.store(true, Ordering::SeqCst);
    }

    pub fn drain_captures(&self) -> Vec<LiveClipboardCapture> {
        let Ok(rx) = self.rx.lock() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        while let Ok(cap) = rx.try_recv() {
            out.push(cap);
        }
        out
    }

    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        if self.stop_flag.swap(true, Ordering::SeqCst) {
            return;
        }
        let raw = self.hwnd_raw.swap(0, Ordering::AcqRel);
        if raw != 0 {
            let hwnd = HWND(raw as usize as *mut c_void);
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for ClipboardListener {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

unsafe extern "system" fn clipboard_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CLIPBOARDUPDATE => {
            let ctx = LISTENER_CTX.lock().ok().and_then(|g| g.clone());
            if let Some(ctx) = ctx {
                let seq = GetClipboardSequenceNumber();
                let prev = ctx.last_seq.swap(seq, Ordering::SeqCst);
                if seq != prev {
                    if ctx.self_paste_guard.swap(false, Ordering::SeqCst) {
                        return LRESULT(0);
                    }
                    if let Ok(capture) = read_live_clipboard_snapshot(seq) {
                        let _ = ctx.tx.send(capture);
                        if let Some(ref b) = ctx.bus {
                            b.mark_dirty(DirtyFlags::CLIPBOARD);
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            windows::Win32::UI::WindowsAndMessaging::PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

struct OpenClipboardGuard;
impl Drop for OpenClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

// WM_CLIPBOARDUPDATE runs on the UI thread. Leave retries to the caller.
fn try_open_clipboard() -> io::Result<OpenClipboardGuard> {
    unsafe { OpenClipboard(None) }
        .map(|_| OpenClipboardGuard)
        .map_err(|_| io::Error::new(io::ErrorKind::WouldBlock, "Clipboard is busy"))
}

fn register_format_id(name: &str) -> u32 {
    let wide = HSTRING::from(name);
    unsafe { RegisterClipboardFormatW(&wide) }
}

unsafe fn read_clipboard_dword_format(fmt_id: u32) -> Option<u32> {
    if fmt_id == 0 || IsClipboardFormatAvailable(fmt_id).is_err() {
        return None;
    }
    let handle = GetClipboardData(fmt_id).ok()?;
    let hglobal = HGLOBAL(handle.0);
    let size = GlobalSize(hglobal);
    if size < 4 {
        return None;
    }
    let ptr = GlobalLock(hglobal);
    if ptr.is_null() {
        return None;
    }
    let val = ptr::read_unaligned(ptr as *const u32);
    let _ = GlobalUnlock(hglobal);
    Some(val)
}

/// Inspects live Windows clipboard privacy formats while clipboard is open.
unsafe fn inspect_open_clipboard_privacy() -> ClipboardPrivacyFlags {
    let fmt_hist = register_format_id(FMT_CAN_INCLUDE_IN_HISTORY);
    let fmt_cloud = register_format_id(FMT_CAN_UPLOAD_TO_CLOUD);
    let fmt_excl = register_format_id(FMT_EXCLUDE_FROM_MONITOR);
    let fmt_ignore = register_format_id(FMT_CLIPBOARD_VIEWER_IGNORE);

    // An advertised marker with an unreadable value must fail closed.
    let marker = |id| {
        if id == 0 {
            Some(0)
        } else if IsClipboardFormatAvailable(id).is_ok() {
            Some(read_clipboard_dword_format(id).unwrap_or(0))
        } else {
            None
        }
    };
    ClipboardPrivacyFlags {
        can_include_in_history: marker(fmt_hist),
        can_upload_to_cloud: marker(fmt_cloud),
        exclude_from_monitor_processing: fmt_excl == 0
            || IsClipboardFormatAvailable(fmt_excl).is_ok(),
        clipboard_viewer_ignore: fmt_ignore == 0 || IsClipboardFormatAvailable(fmt_ignore).is_ok(),
    }
}

/// Reads the live Win32 clipboard snapshot (privacy flags first — skips payload if denied!).
pub fn read_live_clipboard_snapshot(seq: u32) -> io::Result<LiveClipboardCapture> {
    let _guard = try_open_clipboard()?;
    unsafe {
        if seq == 0 || GetClipboardSequenceNumber() != seq {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Clipboard contents changed",
            ));
        }
        let source_app = query_clipboard_source_app();
        let privacy = inspect_open_clipboard_privacy();
        // If privacy flags deny monitoring, never touch the payload bytes!
        if !evaluate_privacy_policy(&privacy, source_app.as_deref(), &default_ignored_apps())
            .is_allowed()
        {
            return Ok(LiveClipboardCapture {
                sequence_number: seq,
                privacy,
                source_app,
                payload: None,
            });
        }

        // Priority: CF_HDROP (files) -> CF_DIBV5/CF_DIB (image) -> CF_UNICODETEXT (text)
        let payload = if IsClipboardFormatAvailable(CF_HDROP).is_ok() {
            read_open_clipboard_hdrop().map(RawClipboardPayload::Files)
        } else if IsClipboardFormatAvailable(CF_DIBV5).is_ok() {
            read_open_clipboard_dib(CF_DIBV5)
        } else if IsClipboardFormatAvailable(CF_DIB).is_ok() {
            read_open_clipboard_dib(CF_DIB)
        } else if IsClipboardFormatAvailable(CF_UNICODETEXT).is_ok() {
            let has_rich = register_format_id("HTML Format") != 0
                && IsClipboardFormatAvailable(register_format_id("HTML Format")).is_ok();
            read_open_clipboard_unicode_text().map(|text| RawClipboardPayload::Text {
                text,
                has_rich_formatting: has_rich,
            })
        } else {
            None
        };

        Ok(LiveClipboardCapture {
            sequence_number: seq,
            privacy,
            source_app,
            payload,
        })
    }
}

unsafe fn read_open_clipboard_unicode_text() -> Option<String> {
    let handle = GetClipboardData(CF_UNICODETEXT).ok()?;
    let hglobal = HGLOBAL(handle.0);
    let bytes = GlobalSize(hglobal);
    if !(2..=MAX_CAPTURE_TEXT_BYTES * 2).contains(&bytes) {
        return None;
    }
    let ptr = GlobalLock(hglobal);
    if ptr.is_null() {
        return None;
    }
    let slice = std::slice::from_raw_parts(ptr as *const u16, bytes / 2);
    let len = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    let text = String::from_utf16_lossy(&slice[..len]);
    let _ = GlobalUnlock(hglobal);
    Some(text)
}

unsafe fn read_open_clipboard_hdrop() -> Option<Vec<String>> {
    let handle = GetClipboardData(CF_HDROP).ok()?;
    let hdrop = HDROP(handle.0);
    let count = DragQueryFileW(hdrop, u32::MAX, None);
    if count == 0 || count > 256 {
        return None;
    }
    let mut paths = Vec::with_capacity(count as usize);
    for idx in 0..count {
        let len = DragQueryFileW(hdrop, idx, None) as usize;
        if len == 0 {
            continue;
        }
        let mut buf = vec![0u16; len + 1];
        let copied = DragQueryFileW(hdrop, idx, Some(&mut buf)) as usize;
        if copied > 0 {
            paths.push(String::from_utf16_lossy(&buf[..copied]));
        }
    }
    (!paths.is_empty()).then_some(paths)
}

unsafe fn read_open_clipboard_dib(format_id: u32) -> Option<RawClipboardPayload> {
    let handle = GetClipboardData(format_id).ok()?;
    let hglobal = HGLOBAL(handle.0);
    let total_size = GlobalSize(hglobal);
    if total_size < size_of::<BITMAPINFOHEADER>() {
        return None;
    }
    let ptr = GlobalLock(hglobal);
    if ptr.is_null() {
        return None;
    }
    let bytes = std::slice::from_raw_parts(ptr as *const u8, total_size);
    let decoded = decode_dib_to_bgra(bytes);
    let _ = GlobalUnlock(hglobal);
    decoded.map(|(width, height, bgra)| RawClipboardPayload::ImageBgra {
        width,
        height,
        bgra,
    })
}

/// Decodes a standard 24-bit or 32-bit BI_RGB/BI_BITFIELDS DIB payload into top-down BGRA8.
pub fn decode_dib_to_bgra(dib: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if dib.len() < size_of::<BITMAPINFOHEADER>() {
        return None;
    }
    let hdr: BITMAPINFOHEADER =
        unsafe { ptr::read_unaligned(dib.as_ptr() as *const BITMAPINFOHEADER) };
    let header_size = hdr.biSize as usize;
    if header_size < size_of::<BITMAPINFOHEADER>() || header_size > dib.len() {
        return None;
    }
    let width = hdr.biWidth.unsigned_abs();
    let height = hdr.biHeight.unsigned_abs();
    let top_down = hdr.biHeight < 0;
    let bpp = hdr.biBitCount;
    if width == 0
        || height == 0
        || width > MAX_CAPTURE_IMAGE_DIM
        || height > MAX_CAPTURE_IMAGE_DIM
        || !matches!(bpp, 24 | 32)
    {
        return None;
    }
    // BI_BITFIELDS (3) on a v1 BITMAPINFOHEADER appends 12 bytes of RGB masks.
    let mask_extra = if hdr.biCompression == 3 && header_size == size_of::<BITMAPINFOHEADER>() {
        12
    } else {
        0
    };
    let pixel_offset = header_size + mask_extra;
    let src_stride = (width as usize * bpp as usize).div_ceil(32) * 4;
    let required = pixel_offset.checked_add(src_stride.checked_mul(height as usize)?)?;
    if dib.len() < required {
        return None;
    }

    let mut out = vec![0u8; width as usize * height as usize * 4];
    for y in 0..height as usize {
        let src_row_idx = if top_down { y } else { height as usize - 1 - y };
        let src_row = &dib[pixel_offset + src_row_idx * src_stride..];
        let dst_row = &mut out[y * width as usize * 4..(y + 1) * width as usize * 4];
        if bpp == 32 {
            dst_row.copy_from_slice(&src_row[..width as usize * 4]);
            // Ensure fully opaque alpha if source DIB wrote 0 alpha across all pixels
            if dst_row.as_chunks::<4>().0.iter().all(|px| px[3] == 0) {
                for px in dst_row.as_chunks_mut::<4>().0 {
                    px[3] = 255;
                }
            }
        } else {
            for x in 0..width as usize {
                dst_row[x * 4] = src_row[x * 3];
                dst_row[x * 4 + 1] = src_row[x * 3 + 1];
                dst_row[x * 4 + 2] = src_row[x * 3 + 2];
                dst_row[x * 4 + 3] = 255;
            }
        }
    }
    Some((width, height, out))
}

/// Reads plain Unicode text from the live Windows clipboard (used by Snippets `{{clipboard}}` too).
pub fn read_clipboard_unicode_text() -> Option<String> {
    let _guard = try_open_clipboard().ok()?;
    unsafe {
        let source = query_clipboard_source_app();
        let privacy = inspect_open_clipboard_privacy();
        if !evaluate_privacy_policy(&privacy, source.as_deref(), &default_ignored_apps())
            .is_allowed()
            || IsClipboardFormatAvailable(CF_UNICODETEXT).is_err()
        {
            return None;
        }
        read_open_clipboard_unicode_text()
    }
}

struct ClipboardOwner(HWND);
impl Drop for ClipboardOwner {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

/// Writes plain Unicode text onto the live Windows clipboard (`CF_UNICODETEXT`).
pub fn write_clipboard_unicode_text(text: &str) -> Result<(), String> {
    // EmptyClipboard assigns ownership to the HWND passed to OpenClipboard.
    // A message-only STATIC also works on worker threads with no UI window.
    let owner = ClipboardOwner(
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("Glint Clipboard"),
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
        }
        .map_err(|e| format!("Clipboard owner unavailable ({e})"))?,
    );
    unsafe { OpenClipboard(Some(owner.0)) }.map_err(|_| "Clipboard is busy".to_string())?;
    let _guard = OpenClipboardGuard;
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let byte_len = wide.len() * size_of::<u16>();

    unsafe {
        let hmem =
            GlobalAlloc(GMEM_MOVEABLE, byte_len).map_err(|e| format!("GlobalAlloc failed: {e}"))?;
        let locked = GlobalLock(hmem);
        if locked.is_null() {
            let _ = GlobalFree(Some(hmem));
            return Err("GlobalLock returned null".into());
        }
        ptr::copy_nonoverlapping(wide.as_ptr(), locked as *mut u16, wide.len());
        let _ = GlobalUnlock(hmem);
        if let Err(error) = EmptyClipboard() {
            let _ = GlobalFree(Some(hmem));
            return Err(format!("EmptyClipboard failed: {error}"));
        }
        if SetClipboardData(
            CF_UNICODETEXT,
            Some(windows::Win32::Foundation::HANDLE(hmem.0)),
        )
        .is_err()
        {
            let _ = GlobalFree(Some(hmem));
            return Err("SetClipboardData failed".into());
        }
    }
    Ok(())
}

/// Sends a clean `Ctrl+V` paste chord via Win32 `SendInput`, releasing any held `Shift` first
/// so `Shift+Enter` plain-text paste never accidentally triggers `Ctrl+Shift+V` unless wanted.
pub fn send_ctrl_v_paste() -> Result<(), String> {
    unsafe {
        let mut seq = Vec::with_capacity(6);
        // Release Shift/Alt/Win if still physically held from hotkey trigger
        for modifier in [VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN] {
            if GetAsyncKeyState(modifier.0 as i32) < 0 {
                seq.push(vk_input(modifier, true));
            }
        }
        seq.push(vk_input(VK_CONTROL, false));
        seq.push(vk_input(VK_V, false));
        seq.push(vk_input(VK_V, true));
        seq.push(vk_input(VK_CONTROL, true));
        let sent = SendInput(&seq, size_of::<INPUT>() as i32) as usize;
        if sent != seq.len() {
            return Err(format!("SendInput sent {sent}/{} paste events", seq.len()));
        }
    }
    Ok(())
}

fn vk_input(vk: VIRTUAL_KEY, key_up: bool) -> INPUT {
    let scan = unsafe { MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC) } as u16;
    let flags = if key_up {
        KEYEVENTF_KEYUP
    } else {
        KEYBD_EVENT_FLAGS(0)
    };
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                dwExtraInfo: GLINT_VAULT_INPUT_MARK,
                ..Default::default()
            },
        },
    }
}

fn query_clipboard_source_app() -> Option<String> {
    unsafe {
        let owner = GetClipboardOwner().ok().filter(|h| !h.0.is_null());
        let hwnd = owner.unwrap_or_else(|| GetForegroundWindow());
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok =
            QueryFullProcessImageNameW(proc, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
                .is_ok();
        let _ = CloseHandle(proc);
        if !ok || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        let exe = normalize_exe_name(&full);
        (!exe.is_empty()).then_some(exe)
    }
}

// ============================================================================
// Pure Utility Helpers
// ============================================================================

pub fn normalize_exe_name(raw: &str) -> String {
    let trimmed = raw.trim();
    let base = trimmed
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    if base.is_empty() || base.ends_with(".exe") {
        base
    } else {
        format!("{base}.exe")
    }
}

fn strip_rich_whitespace_artifacts(text: &str) -> String {
    // Strips BOM, zero-width spaces, and normalizes CRLF -> LF for clean plain-text paste.
    text.replace("\r\n", "\n")
        .replace(['\u{FEFF}', '\u{200B}', '\u{200C}', '\u{200D}'], "")
}

fn downsample_bgra(bgra: &[u8], w: u32, h: u32) -> (u32, u32, Vec<u8>) {
    let scale = (MAX_THUMB_W as f32 / w as f32)
        .min(MAX_THUMB_H as f32 / h as f32)
        .min(1.0);
    let tw = ((w as f32 * scale).round() as u32).max(1);
    let th = ((h as f32 * scale).round() as u32).max(1);
    if tw == w && th == h {
        return (w, h, bgra.to_vec());
    }
    let mut out = vec![0u8; tw as usize * th as usize * 4];
    for dy in 0..th {
        let sy = ((dy as u64 * h as u64) / th as u64).min(h as u64 - 1) as usize;
        for dx in 0..tw {
            let sx = ((dx as u64 * w as u64) / tw as u64).min(w as u64 - 1) as usize;
            let src_i = (sy * w as usize + sx) * 4;
            let dst_i = (dy as usize * tw as usize + dx as usize) * 4;
            out[dst_i..dst_i + 4].copy_from_slice(&bgra[src_i..src_i + 4]);
        }
    }
    (tw, th, out)
}

/// Fast case-insensitive fuzzy scorer (exact > prefix > substring > subsequence).
pub fn fuzzy_score(needle_lower: &str, haystack: &str) -> Option<i32> {
    if needle_lower.is_empty() {
        return Some(0);
    }
    let hay_lower = haystack.to_ascii_lowercase();
    if hay_lower == needle_lower {
        return Some(1_000);
    }
    if hay_lower.starts_with(needle_lower) {
        return Some(850 - (hay_lower.len() as i32).min(200));
    }
    if let Some(pos) = hay_lower.find(needle_lower) {
        let word_boundary = pos == 0
            || hay_lower
                .as_bytes()
                .get(pos - 1)
                .is_some_and(|&b| !b.is_ascii_alphanumeric());
        let bonus = if word_boundary { 120 } else { 0 };
        return Some(650 + bonus - (pos as i32).min(250));
    }

    // Subsequence match
    let mut n_iter = needle_lower.chars();
    let mut cur = n_iter.next()?;
    let mut score = 200i32;
    let mut prev_match: Option<usize> = None;
    let mut prev_char = ' ';
    for (idx, ch) in hay_lower.chars().enumerate() {
        if ch == cur {
            if prev_match.is_some_and(|p| p + 1 == idx) {
                score += 18;
            }
            if !prev_char.is_ascii_alphanumeric() {
                score += 12;
            }
            prev_match = Some(idx);
            match n_iter.next() {
                Some(next) => cur = next,
                None => return Some(score - (idx as i32 / 8).min(150)),
            }
        }
        prev_char = ch;
    }
    None
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub(crate) fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let Some(parent) = path.parent() else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid path"));
    };
    fs::create_dir_all(parent)?;
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(|_| io::Error::other("randomness unavailable"))?;
    let stem = path.file_name().and_then(|n| n.to_str()).unwrap_or("glint");
    let tmp = parent.join(format!(
        "{stem}.{}.{:016x}.tmp",
        std::process::id(),
        u64::from_le_bytes(nonce)
    ));
    let mut file = fs::File::create_new(&tmp)?;
    let write = file.write_all(data).and_then(|_| file.sync_all());
    drop(file);
    write.and_then(|_| fs::rename(&tmp, path)).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreadable_or_unpaired_vault_never_replaces_either_file() {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let dir =
            std::env::temp_dir().join(format!("glint-vault-{:016x}", u64::from_le_bytes(nonce)));
        fs::create_dir(&dir).unwrap();
        let path = dir.join(VAULT_DATA_FILENAME);
        let key = dir.join(VAULT_KEY_FILENAME);
        assert!(!ClipboardVault::new().enabled);
        assert!(ClipboardVault::load_store(&dir).enabled);
        assert!(!key.exists());
        fs::write(&path, b"previous vault").unwrap();
        assert!(load_or_create_dpapi_key(&key).is_err());
        assert!(!key.exists());
        for invalid_key in [None, Some(b"".as_slice()), Some(b"bad key".as_slice())] {
            if let Some(bytes) = invalid_key {
                fs::write(&key, bytes).unwrap();
            }
            let failed = ClipboardVault::load_store(&dir);
            assert!(!failed.enabled);
            assert!(failed.persistence_error().is_some());
            assert!(failed.save_default().is_err());
            assert!(failed.save_encrypted_to(&path, &[42; 32]).is_err());
            assert_eq!(fs::read(&path).unwrap(), b"previous vault");
            assert_eq!(fs::read(&key).ok().as_deref(), invalid_key);
        }
        fs::remove_file(path).unwrap();
        fs::remove_file(key).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn password_manager_privacy_flags_and_apps_are_strictly_rejected() {
        let mut vault = ClipboardVault::new();
        vault.enabled = true;
        let secret = RawClipboardPayload::Text {
            text: "s3cr3t-master-password!".into(),
            has_rich_formatting: false,
        };

        // 1. CanIncludeInClipboardHistory == 0 MUST reject
        let f1 = ClipboardPrivacyFlags {
            can_include_in_history: Some(0),
            ..Default::default()
        };
        assert_eq!(
            vault.ingest(secret.clone(), &f1, Some("chrome.exe".into()), 1_000),
            Err(PrivacyDenyReason::CanIncludeInHistoryZero)
        );
        assert!(vault.items.is_empty());

        // 2. ExcludeClipboardContentFromMonitorProcessing MUST reject
        let f2 = ClipboardPrivacyFlags {
            exclude_from_monitor_processing: true,
            ..Default::default()
        };
        assert_eq!(
            vault.ingest(secret.clone(), &f2, Some("notepad.exe".into()), 1_001),
            Err(PrivacyDenyReason::ExcludeFromMonitorProcessing)
        );
        assert!(vault.items.is_empty());

        // 3. Clipboard Viewer Ignore (KeePass/1Password) MUST reject
        let f3 = ClipboardPrivacyFlags {
            clipboard_viewer_ignore: true,
            ..Default::default()
        };
        assert_eq!(
            vault.ingest(secret.clone(), &f3, Some("explorer.exe".into()), 1_002),
            Err(PrivacyDenyReason::ClipboardViewerIgnore)
        );
        assert!(vault.items.is_empty());

        // 4. Known password manager app MUST reject even with default flags
        assert_eq!(
            vault.ingest(
                secret.clone(),
                &ClipboardPrivacyFlags::default(),
                Some(r"C:\Program Files\1Password\1Password.exe".into()),
                1_003,
            ),
            Err(PrivacyDenyReason::IgnoredPasswordManagerApp(
                "1password.exe".into()
            ))
        );
        assert_eq!(
            vault.ingest(
                secret,
                &ClipboardPrivacyFlags::default(),
                Some("Bitwarden.exe".into()),
                1_004,
            ),
            Err(PrivacyDenyReason::IgnoredPasswordManagerApp(
                "bitwarden.exe".into()
            ))
        );
        assert!(vault.items.is_empty());
        assert_eq!(vault.rejected_privacy_count, 5);

        // 5. CanIncludeInClipboardHistory == 1 with CanUploadToCloudClipboard == 0 allowed locally,
        //    but marked cloud_sync_allowed = false.
        let local_only = ClipboardPrivacyFlags {
            can_include_in_history: Some(1),
            can_upload_to_cloud: Some(0),
            ..Default::default()
        };
        let id = vault
            .ingest(
                RawClipboardPayload::Text {
                    text: "local-only note".into(),
                    has_rich_formatting: false,
                },
                &local_only,
                Some("code.exe".into()),
                1_005,
            )
            .unwrap()
            .unwrap();
        let saved = vault.get(&id).unwrap();
        assert!(!saved.cloud_sync_allowed);
    }

    #[test]
    fn rich_classifier_detects_colors_code_urls_images_and_files() {
        // Color formats: #RGB, #RRGGBB, rgb(), hsl(), oklch()
        let hex3 = parse_color("#7cf").unwrap();
        assert_eq!((hex3.r, hex3.g, hex3.b, hex3.a), (0x77, 0xcc, 0xff, 255));
        assert_eq!(hex3.to_hex(), "#77CCFF");

        let hex6 = parse_color("#7CC6FF").unwrap();
        assert_eq!(hex6.argb, 0xff7c_c6ff);
        assert!(hex6.to_rgb_css().starts_with("rgb(124, 198, 255)"));
        assert!(hex6.to_hsl_css().starts_with("hsl("));
        let oklch_css = hex6.to_oklch_css();
        assert!(oklch_css.starts_with("oklch("));
        // Round-trip OKLCH back to sRGB within +/- 2 channel tolerance
        let rt = parse_color(&oklch_css).unwrap();
        assert!((rt.r as i16 - hex6.r as i16).abs() <= 2);
        assert!((rt.g as i16 - hex6.g as i16).abs() <= 2);
        assert!((rt.b as i16 - hex6.b as i16).abs() <= 2);

        let rgb = parse_color("rgb(255, 186, 142)").unwrap();
        assert_eq!(rgb.to_hex(), "#FFBA8E");

        let hsl = parse_color("hsl(210, 100%, 50%)").unwrap();
        assert_eq!((hsl.r, hsl.g, hsl.b), (0, 128, 255));

        // Code heuristic + syntax tinting
        let rust_code =
            "pub fn greet(name: &str) -> String {\n    // hello\n    format!(\"Hi {name}\")\n}";
        match classify_text(rust_code, false) {
            ClipContentKind::Code(meta) => {
                assert_eq!(meta.language, CodeLanguage::Rust);
                assert_eq!(meta.line_count, 4);
                assert!(meta.preview_lines[0]
                    .iter()
                    .any(|t| t.kind == SyntaxTokenKind::Keyword && t.text == "pub"));
                assert!(meta.preview_lines[1]
                    .iter()
                    .any(|t| t.kind == SyntaxTokenKind::Comment));
            }
            other => panic!("expected Code(Rust), got {other:?}"),
        }

        // URL / Link classification + domain extraction
        match classify_text("https://www.github.com/iveezor/Glint/pulls", false) {
            ClipContentKind::Link(link) => {
                assert_eq!(link.scheme, "https");
                assert_eq!(link.domain, "github.com");
                assert_eq!(link.path_summary, "/iveezor/Glint/pulls");
            }
            other => panic!("expected Link, got {other:?}"),
        }

        // Plain text fallback
        assert!(matches!(
            classify_text("Meet at 4pm by the north lobby", false),
            ClipContentKind::Text(_)
        ));
    }

    #[test]
    fn ocr_search_pinboards_and_chacha20_encrypted_vault_round_trip() {
        let mut vault = ClipboardVault::new();
        vault.enabled = true;
        let flags = ClipboardPrivacyFlags::default();

        let id_color = vault
            .ingest(
                RawClipboardPayload::Text {
                    text: "#7CC6FF".into(),
                    has_rich_formatting: false,
                },
                &flags,
                Some("figma.exe".into()),
                10_000,
            )
            .unwrap()
            .unwrap();
        let id_img = vault
            .ingest(
                RawClipboardPayload::ImageBgra {
                    width: 4,
                    height: 4,
                    bgra: vec![0xff; 64],
                },
                &flags,
                Some("snippingtool.exe".into()),
                11_000,
            )
            .unwrap()
            .unwrap();
        assert!(vault.apply_ocr_completion(OcrCompletion {
            item_id: id_img.clone(),
            status: OcrStatus::Completed,
            text: Some("ERROR_PIPE_CONNECTED invoice #9821".into()),
        }));
        assert!(vault.assign_pinboard(&id_color, Some("Brand Colors")));

        // OCR text makes screenshots full-text searchable!
        let hits = vault.search("invoice 9821", ClipFilterTab::Images, None);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].item_id, id_img);
        assert!(hits[0].matched_ocr);

        // Pinboard filter
        let pb_hits = vault.search("", ClipFilterTab::Pinned, Some("Brand Colors"));
        assert_eq!(pb_hits.len(), 1);
        assert_eq!(pb_hits[0].item_id, id_color);

        // 1-click color conversion paste resolution
        let converted = vault
            .resolve_paste_text(&id_color, false, Some(ColorFormat::Rgb))
            .unwrap();
        assert_eq!(converted, "rgb(124, 198, 255)");

        // ChaCha20-Poly1305 encrypted persistence round-trip + tamper rejection
        let mut key = [0u8; 32];
        getrandom::fill(&mut key).unwrap();
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let path = std::env::temp_dir().join(format!(
            "glint-clip-vault-{}-{:016x}.enc",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));

        vault.save_encrypted_to(&path, &key).unwrap();
        let raw_on_disk = fs::read(&path).unwrap();
        assert_eq!(&raw_on_disk[..8], VAULT_MAGIC);
        // Plaintext OCR / color strings MUST NOT appear unencrypted on disk!
        let raw_lossy = String::from_utf8_lossy(&raw_on_disk);
        assert!(!raw_lossy.contains("invoice #9821"));
        assert!(!raw_lossy.contains("#7CC6FF"));

        let loaded = ClipboardVault::load_encrypted_from(&path, &key).unwrap();
        assert_eq!(loaded.items.len(), 2);
        assert_eq!(
            loaded.get(&id_img).unwrap().ocr_text(),
            Some("ERROR_PIPE_CONNECTED invoice #9821")
        );
        assert!(loaded.get(&id_color).unwrap().pinned);

        // Wrong key must fail Poly1305 authentication
        let mut wrong_key = key;
        wrong_key[0] ^= 0xFF;
        assert!(ClipboardVault::load_encrypted_from(&path, &wrong_key).is_err());

        // Tampered ciphertext byte must fail Poly1305 authentication
        let mut tampered = raw_on_disk;
        let last = tampered.len() - 1;
        tampered[last] ^= 0x01;
        assert!(decrypt_vault_blob(&tampered, &key).is_err());

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn retention_pruning_evicts_oldest_unpinned_while_preserving_pinned() {
        let mut vault = ClipboardVault::new();
        vault.enabled = true;
        vault.retention.max_items = 2;
        vault.retention.preserve_pinned = true;
        let flags = ClipboardPrivacyFlags::default();

        let id1 = vault
            .ingest(
                RawClipboardPayload::Text {
                    text: "pinned alpha".into(),
                    has_rich_formatting: false,
                },
                &flags,
                None,
                1_000,
            )
            .unwrap()
            .unwrap();
        vault.toggle_pin(&id1);

        for i in 2..=5 {
            vault
                .ingest(
                    RawClipboardPayload::Text {
                        text: format!("entry {i}"),
                        has_rich_formatting: false,
                    },
                    &flags,
                    None,
                    i * 1_000,
                )
                .unwrap();
        }
        // 1 pinned + 2 newest unpinned
        assert_eq!(vault.items.len(), 3);
        assert!(vault.get(&id1).is_some());
        assert!(vault.items.iter().any(|it| it.text_payload == "entry 5"));
        assert!(vault.items.iter().any(|it| it.text_payload == "entry 4"));
    }

    #[test]
    fn dib_24bit_decoding_files_ingest_and_deduplication_work() {
        // Construct a minimal 2x2 bottom-up 24-bit DIB (row stride padded to 8 bytes)
        let mut dib = vec![0u8; size_of::<BITMAPINFOHEADER>() + 16];
        let hdr = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: 2,
            biHeight: 2,
            biPlanes: 1,
            biBitCount: 24,
            biCompression: 0,
            biSizeImage: 16,
            ..Default::default()
        };
        unsafe {
            ptr::write_unaligned(dib.as_mut_ptr() as *mut BITMAPINFOHEADER, hdr);
        }
        let off = size_of::<BITMAPINFOHEADER>();
        // Bottom row (y=1 in top-down output): blue pixel (255,0,0) + green pixel (0,255,0)
        dib[off..off + 6].copy_from_slice(&[255, 0, 0, 0, 255, 0]);
        // Top row (y=0 in top-down output): red pixel (0,0,255) + white pixel (255,255,255)
        dib[off + 8..off + 14].copy_from_slice(&[0, 0, 255, 255, 255, 255]);

        let (w, h, bgra) = decode_dib_to_bgra(&dib).unwrap();
        assert_eq!((w, h), (2, 2));
        assert_eq!(&bgra[0..4], &[0, 0, 255, 255]); // top-left = red
        assert_eq!(&bgra[8..12], &[255, 0, 0, 255]); // bottom-left = blue

        // Files payload classification + deduplication promotion
        let mut vault = ClipboardVault::new();
        vault.enabled = true;
        let flags = ClipboardPrivacyFlags::default();
        let f_id = vault
            .ingest(
                RawClipboardPayload::Files(vec![
                    r"C:\Projects\glint\README.md".into(),
                    r"C:\Projects\glint\Cargo.toml".into(),
                ]),
                &flags,
                Some("explorer.exe".into()),
                100,
            )
            .unwrap()
            .unwrap();
        let item = vault.get(&f_id).unwrap();
        assert!(
            matches!(item.kind, ClipContentKind::Files(ref f) if f.paths.len() == 2 && f.primary_name == "README.md")
        );
        assert_eq!(item.badge_label(), "2 FILES");

        let other_id = vault
            .ingest(
                RawClipboardPayload::Text {
                    text: "second copy".into(),
                    has_rich_formatting: false,
                },
                &flags,
                None,
                200,
            )
            .unwrap()
            .unwrap();
        assert_eq!(vault.items[0].id, other_id);

        // Re-copying the exact same file list promotes existing id back to index 0 without duplicating
        let dup_id = vault
            .ingest(
                RawClipboardPayload::Files(vec![
                    r"C:\Projects\glint\README.md".into(),
                    r"C:\Projects\glint\Cargo.toml".into(),
                ]),
                &flags,
                Some("explorer.exe".into()),
                300,
            )
            .unwrap()
            .unwrap();
        assert_eq!(dup_id, f_id);
        assert_eq!(vault.items.len(), 2);
        assert_eq!(vault.items[0].id, f_id);
    }
}
