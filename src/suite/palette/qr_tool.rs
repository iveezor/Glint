//! Feature #41: Instant QR Code Generator & Pure-Rust Screen QR/Barcode Decoder.
//!
//! Pure native Rust + Win32 implementation:
//! - Generates crisp QR matrices via existing `qrcodegen` crate and emits Direct2D
//!   rounded-module geometry (`QrRenderSpec`: dedicated rounded finder rings/eyes +
//!   horizontal run-merged rounded data pills snapped to device pixels with 4-module quiet zone).
//! - Exports valid PNG bytes (`encode_png_rgba`) for 1-click `Copy PNG`.
//! - Complete pure-Rust QR decoder (`decode_qr_from_luma`): Otsu binarization, 1:1:3:1:1
//!   finder pattern localization & triangle orientation, affine grid sampling, BCH(15,5) format
//!   decoding, unmasking, zig-zag codeword extraction, GF(256) Reed-Solomon error correction
//!   (Berlekamp-Massey + Chien + Forney), and Numeric/Alphanumeric/Byte bitstream decoding!
//! - Live GDI screen/region capture helper (`scan_screen_region_qr`).
//! - Smart payload parser for URLs (`OpenLink`), Wi-Fi (`WIFI:T:...;S:...;P:...;;`), TOTP
//!   (`otpauth://totp/...`), Email, Phone, and PlainText.

use crate::{
    paint::{b, Box2},
    theme_studio::ResponsiveMetrics,
};
use qrcodegen::{QrCode, QrCodeEcc};
use serde::{Deserialize, Serialize};
use std::mem::size_of;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
    HGDIOBJ, SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

// ============================================================================
// 1. QR Generation, D2D Rounded-Module Geometry & Pure-Rust PNG Export
// ============================================================================

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QrEccLevel {
    Low,
    #[default]
    Medium,
    Quartile,
    High,
}

impl QrEccLevel {
    fn to_qrcodegen(self) -> QrCodeEcc {
        match self {
            Self::Low => QrCodeEcc::Low,
            Self::Medium => QrCodeEcc::Medium,
            Self::Quartile => QrCodeEcc::Quartile,
            Self::High => QrCodeEcc::High,
        }
    }
}

/// Generated QR code module matrix.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QrMatrix {
    pub size: usize,
    pub version: u8,
    pub ecc: QrEccLevel,
    pub payload: String,
    /// Row-major `size * size` dark-module flags (`true` = dark).
    pub modules: Vec<bool>,
}

impl QrMatrix {
    pub fn generate(payload: &str, ecc: QrEccLevel) -> Result<Self, String> {
        let trimmed = payload.trim();
        if trimmed.is_empty() {
            return Err("QR payload cannot be empty".into());
        }
        let qr = QrCode::encode_text(trimmed, ecc.to_qrcodegen())
            .map_err(|e| format!("QR encode failed: {e:?}"))?;
        let size = qr.size() as usize;
        let version = ((size.saturating_sub(17)) / 4) as u8;
        let mut modules = Vec::with_capacity(size * size);
        for y in 0..size {
            for x in 0..size {
                modules.push(qr.get_module(x as i32, y as i32));
            }
        }
        Ok(Self {
            size,
            version,
            ecc,
            payload: trimmed.to_owned(),
            modules,
        })
    }

    #[inline]
    pub fn get(&self, x: usize, y: usize) -> bool {
        x < self.size && y < self.size && self.modules[y * self.size + x]
    }

    /// Renders the QR matrix to an 8-bit grayscale luma image `(width, height, pixels)`.
    pub fn render_luma(&self, module_px: usize, quiet_modules: usize) -> (usize, usize, Vec<u8>) {
        let m = module_px.max(1);
        let q = quiet_modules.max(2);
        let total_mods = self.size + 2 * q;
        let dim = total_mods * m;
        let mut luma = vec![255u8; dim * dim];
        for my in 0..self.size {
            for mx in 0..self.size {
                if !self.get(mx, my) {
                    continue;
                }
                let x0 = (mx + q) * m;
                let y0 = (my + q) * m;
                for dy in 0..m {
                    let row_start = (y0 + dy) * dim + x0;
                    luma[row_start..row_start + m].fill(16);
                }
            }
        }
        (dim, dim, luma)
    }

    /// Renders crisp RGBA pixels (`#101722` Nightfall ink on `#FFFFFF` card) for PNG export.
    pub fn render_rgba(&self, module_px: usize, quiet_modules: usize) -> (usize, usize, Vec<u8>) {
        let (w, h, luma) = self.render_luma(module_px, quiet_modules);
        let mut rgba = Vec::with_capacity(w * h * 4);
        for lum in luma {
            if lum < 128 {
                rgba.extend_from_slice(&[0x10, 0x17, 0x22, 0xff]);
            } else {
                rgba.extend_from_slice(&[0xff, 0xff, 0xff, 0xff]);
            }
        }
        (w, h, rgba)
    }

    /// Encodes this QR code as a standalone valid PNG image byte buffer (for `Copy PNG`).
    pub fn to_png_bytes(&self, module_px: usize) -> Vec<u8> {
        let (w, h, rgba) = self.render_rgba(module_px.max(4), 4);
        encode_png_rgba(w as u32, h as u32, &rgba)
    }
}

/// A single Direct2D rounded-rectangle primitive in logical DIPs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QrRoundedPrimitive {
    pub rect: Box2,
    pub radius: f32,
    pub color_argb: u32,
    pub is_finder: bool,
}

/// Complete Direct2D Nightfall rounded-module QR render specification.
#[derive(Clone, Debug, PartialEq)]
pub struct QrRenderSpec {
    pub plate_rect: Box2,
    pub plate_radius: f32,
    pub plate_color_argb: u32,
    pub module_dip: f32,
    pub matrix_size: usize,
    pub primitives: Vec<QrRoundedPrimitive>,
}

impl QrRenderSpec {
    /// Produces crisp device-pixel-snapped rounded-module D2D geometry with 4-module quiet zone.
    pub fn from_matrix(matrix: &QrMatrix, container: Box2, dpi_scale: f32) -> Self {
        let scale = dpi_scale.max(0.5);
        let side_dip = container.w.min(container.h).max(64.0);
        let plate_x = container.x + (container.w - side_dip) * 0.5;
        let plate_y = container.y + (container.h - side_dip) * 0.5;
        let plate_rect = b(
            plate_x.round(),
            plate_y.round(),
            side_dip.round(),
            side_dip.round(),
        );

        let n = matrix.size;
        let k_px = ((side_dip * scale) / (n + 8) as f32).floor().max(1.0);
        let module_dip = k_px / scale;
        let code_px = n as f32 * k_px;
        let origin_x_px = ((plate_rect.x + plate_rect.w * 0.5) * scale - code_px * 0.5).round();
        let origin_y_px = ((plate_rect.y + plate_rect.h * 0.5) * scale - code_px * 0.5).round();

        let ink = 0xff10_1722;
        let plate_bg = 0xffff_ffff;
        let mut primitives = Vec::with_capacity(n * n / 3 + 12);

        // 1. Emit the 3 iconic rounded Nightfall finder patterns (outer 7x7, cutout 5x5, eye 3x3).
        for (fx, fy) in [(0usize, 0usize), (n - 7, 0), (0, n - 7)] {
            let x0 = (origin_x_px + fx as f32 * k_px) / scale;
            let y0 = (origin_y_px + fy as f32 * k_px) / scale;
            primitives.push(QrRoundedPrimitive {
                rect: b(x0, y0, 7.0 * module_dip, 7.0 * module_dip),
                radius: module_dip * 1.65,
                color_argb: ink,
                is_finder: true,
            });
            primitives.push(QrRoundedPrimitive {
                rect: b(
                    x0 + module_dip,
                    y0 + module_dip,
                    5.0 * module_dip,
                    5.0 * module_dip,
                ),
                radius: module_dip * 1.05,
                color_argb: plate_bg,
                is_finder: true,
            });
            primitives.push(QrRoundedPrimitive {
                rect: b(
                    x0 + 2.0 * module_dip,
                    y0 + 2.0 * module_dip,
                    3.0 * module_dip,
                    3.0 * module_dip,
                ),
                radius: module_dip * 0.75,
                color_argb: ink,
                is_finder: true,
            });
        }

        // 2. Run-length merge non-finder dark modules horizontally into clean rounded pills.
        let pill_radius = (module_dip * 0.34).min(module_dip * 0.5);
        for y in 0..n {
            let mut x = 0usize;
            while x < n {
                if is_in_finder(x, y, n) || !matrix.get(x, y) {
                    x += 1;
                    continue;
                }
                let start = x;
                while x < n && !is_in_finder(x, y, n) && matrix.get(x, y) {
                    x += 1;
                }
                let run_len = (x - start) as f32;
                primitives.push(QrRoundedPrimitive {
                    rect: b(
                        (origin_x_px + start as f32 * k_px) / scale,
                        (origin_y_px + y as f32 * k_px) / scale,
                        run_len * module_dip,
                        module_dip,
                    ),
                    radius: pill_radius,
                    color_argb: ink,
                    is_finder: false,
                });
            }
        }

        Self {
            plate_rect,
            plate_radius: (side_dip * 0.09).clamp(12.0, 22.0),
            plate_color_argb: plate_bg,
            module_dip,
            matrix_size: n,
            primitives,
        }
    }
}

#[inline]
fn is_in_finder(x: usize, y: usize, n: usize) -> bool {
    (x < 7 && y < 7) || (x + 7 >= n && y < 7) || (x < 7 && y + 7 >= n)
}

/// Pure-Rust valid PNG encoder (uncompressed ZLIB stored blocks + CRC32 + Adler32).
pub fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let mut png = Vec::with_capacity(rgba.len() + 256);
    png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
    write_png_chunk(&mut png, b"IHDR", &ihdr);

    let row_bytes = (width as usize) * 4;
    let mut raw = Vec::with_capacity((row_bytes + 1) * (height as usize));
    for y in 0..height as usize {
        raw.push(0); // filter type None
        let start = (y * row_bytes).min(rgba.len());
        let end = (start + row_bytes).min(rgba.len());
        raw.extend_from_slice(&rgba[start..end]);
    }

    // Wrap raw scanlines in valid ZLIB stream (CM=8, CINFO=7 -> 0x78, FLG=0x01, stored blocks).
    let mut zlib = Vec::with_capacity(raw.len() + 64);
    zlib.push(0x78);
    zlib.push(0x01);
    let mut pos = 0usize;
    while pos < raw.len() {
        let chunk_len = (raw.len() - pos).min(65_535);
        let is_last = pos + chunk_len >= raw.len();
        zlib.push(u8::from(is_last));
        let len_u16 = chunk_len as u16;
        zlib.extend_from_slice(&len_u16.to_le_bytes());
        zlib.extend_from_slice(&(!len_u16).to_le_bytes());
        zlib.extend_from_slice(&raw[pos..pos + chunk_len]);
        pos += chunk_len;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
    write_png_chunk(&mut png, b"IDAT", &zlib);
    write_png_chunk(&mut png, b"IEND", &[]);
    png
}

fn write_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc = 0xffff_ffffu32;
    for &b in kind.iter().chain(data.iter()) {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if (crc & 1) != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    out.extend_from_slice(&(!crc).to_be_bytes());
}

fn adler32(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in data {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    (b << 16) | a
}

// ============================================================================
// 2. Payload Action Classification (`OpenLink`, `Copy`, `WifiPayload`, `Totp`)
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WifiPayload {
    pub ssid: String,
    pub security: String,
    pub password: String,
    pub hidden: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TotpPayload {
    pub label: String,
    pub issuer: String,
    pub secret: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QrPayloadKind {
    Url { url: String },
    Wifi(WifiPayload),
    Totp(TotpPayload),
    Email { address: String },
    Phone { number: String },
    PlainText { text: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QrSuggestedAction {
    OpenLink,
    Copy,
    CopyWifiPassword,
    AddTotp,
}

/// Classifies a decoded QR payload and extracts structured Wi-Fi / TOTP / URL metadata.
pub fn parse_qr_payload(raw: &str) -> QrPayloadKind {
    let trimmed = raw.trim();
    if let Some(wifi) = parse_wifi_payload(trimmed) {
        return QrPayloadKind::Wifi(wifi);
    }
    if let Some(totp) = parse_totp_payload(trimmed) {
        return QrPayloadKind::Totp(totp);
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return QrPayloadKind::Url {
            url: trimmed.to_owned(),
        };
    }
    if let Some(addr) = lower.strip_prefix("mailto:") {
        return QrPayloadKind::Email {
            address: addr.trim().to_owned(),
        };
    }
    if let Some(num) = lower.strip_prefix("tel:") {
        return QrPayloadKind::Phone {
            number: num.trim().to_owned(),
        };
    }
    QrPayloadKind::PlainText {
        text: trimmed.to_owned(),
    }
}

pub fn suggested_actions_for(kind: &QrPayloadKind) -> Vec<QrSuggestedAction> {
    match kind {
        QrPayloadKind::Url { .. } => vec![QrSuggestedAction::OpenLink, QrSuggestedAction::Copy],
        QrPayloadKind::Wifi(_) => {
            vec![QrSuggestedAction::CopyWifiPassword, QrSuggestedAction::Copy]
        }
        QrPayloadKind::Totp(_) => vec![QrSuggestedAction::AddTotp, QrSuggestedAction::Copy],
        _ => vec![QrSuggestedAction::Copy],
    }
}

/// Parses `WIFI:T:WPA;S:MyNetwork;P:SuperSecret;H:false;;` handling escaped `\;`, `\:`, `\\`.
pub fn parse_wifi_payload(raw: &str) -> Option<WifiPayload> {
    let body = raw
        .strip_prefix("WIFI:")
        .or_else(|| raw.strip_prefix("wifi:"))?;
    let mut ssid = String::new();
    let mut security = "nopass".to_owned();
    let mut password = String::new();
    let mut hidden = false;

    for field in split_escaped_semicolons(body) {
        if let Some((k, v)) = field.split_once(':') {
            let unescaped = unescape_wifi_value(v);
            match k.to_ascii_uppercase().as_str() {
                "S" => ssid = unescaped,
                "T" => security = unescaped,
                "P" => password = unescaped,
                "H" => hidden = unescaped.eq_ignore_ascii_case("true"),
                _ => {}
            }
        }
    }
    if ssid.is_empty() {
        return None;
    }
    Some(WifiPayload {
        ssid,
        security,
        password,
        hidden,
    })
}

fn split_escaped_semicolons(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut escaped = false;
    for ch in s.chars() {
        if escaped {
            cur.push('\\');
            cur.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == ';' {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn unescape_wifi_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn parse_totp_payload(raw: &str) -> Option<TotpPayload> {
    let rest = raw
        .strip_prefix("otpauth://totp/")
        .or_else(|| raw.strip_prefix("OTPAUTH://TOTP/"))?;
    let (label, query) = rest.split_once('?')?;
    let mut issuer = String::new();
    let mut secret = String::new();
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            match k.to_ascii_lowercase().as_str() {
                "secret" => secret = v.to_owned(),
                "issuer" => issuer = v.replace("%20", " "),
                _ => {}
            }
        }
    }
    if secret.is_empty() {
        return None;
    }
    Some(TotpPayload {
        label: label.replace("%20", " ").replace("%3A", ":"),
        issuer,
        secret,
    })
}

// ============================================================================
// 3. Pure-Rust QR Finder-Pattern Localization & ISO/IEC 18004 Payload Decoder
// ============================================================================

/// Result returned when decoding a QR code from a grayscale image or screen capture.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodedQrResult {
    pub payload: String,
    pub parsed: QrPayloadKind,
    pub version: u8,
    pub ecc: QrEccLevel,
    pub mask: u8,
    pub corrected_errors: usize,
    pub suggested_actions: Vec<QrSuggestedAction>,
}

#[derive(Clone, Copy, Debug)]
struct FinderCluster {
    cx: f64,
    cy: f64,
    mod_size: f64,
    count: usize,
}

/// Decodes a QR code directly from an 8-bit grayscale luma buffer (`width * height` bytes).
pub fn decode_qr_from_luma(
    luma: &[u8],
    width: usize,
    height: usize,
) -> Result<DecodedQrResult, String> {
    if width < 21 || height < 21 || luma.len() < width * height {
        return Err("image buffer too small for QR decoding".into());
    }

    let threshold = otsu_threshold(&luma[..width * height]);
    let dark: Vec<bool> = luma[..width * height]
        .iter()
        .map(|&v| v <= threshold)
        .collect();

    let (tl, tr, bl) = detect_finder_triad(&dark, width, height)?;

    let avg_mod = (tl.mod_size + tr.mod_size + bl.mod_size) / 3.0;
    let dist_top = ((tr.cx - tl.cx).hypot(tr.cy - tl.cy)).max(1.0);
    let dist_left = ((bl.cx - tl.cx).hypot(bl.cy - tl.cy)).max(1.0);
    let est_dim = (((dist_top + dist_left) * 0.5) / avg_mod).round() as isize + 7;
    let est_version = ((est_dim - 17 + 2) / 4).clamp(1, 10) as u8;

    // Try estimated version first, then neighbors (+1 / -1) in case perspective slightly skews pitch.
    let mut candidate_versions = vec![est_version];
    if est_version > 1 {
        candidate_versions.push(est_version - 1);
    }
    if est_version < 10 {
        candidate_versions.push(est_version + 1);
    }

    let mut last_err = "QR payload decode failed".to_owned();
    for version in candidate_versions {
        let dim = (version as usize) * 4 + 17;
        let grid = sample_affine_grid(&dark, width, height, tl, tr, bl, dim);
        match decode_qr_grid(&grid, dim, version) {
            Ok(res) => return Ok(res),
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

fn otsu_threshold(luma: &[u8]) -> u8 {
    let mut hist = [0u64; 256];
    for &p in luma {
        hist[usize::from(p)] += 1;
    }
    let total = luma.len() as f64;
    let mut sum_all = 0.0f64;
    for (i, &c) in hist.iter().enumerate() {
        sum_all += (i as f64) * (c as f64);
    }
    let mut w_bg = 0.0f64;
    let mut sum_bg = 0.0f64;
    let mut best_var = -1.0f64;
    let mut best_t = 127u8;

    for (t, &c) in hist.iter().enumerate() {
        w_bg += c as f64;
        if w_bg == 0.0 {
            continue;
        }
        let w_fg = total - w_bg;
        if w_fg == 0.0 {
            break;
        }
        sum_bg += (t as f64) * (c as f64);
        let m_bg = sum_bg / w_bg;
        let m_fg = (sum_all - sum_bg) / w_fg;
        let diff = m_bg - m_fg;
        let var = w_bg * w_fg * diff * diff;
        if var > best_var {
            best_var = var;
            best_t = t as u8;
        }
    }
    best_t
}

fn check_finder_ratio(counts: [usize; 5]) -> Option<f64> {
    let total: usize = counts.iter().sum();
    if total < 7 {
        return None;
    }
    let unit = total as f64 / 7.0;
    let tol = unit * 0.68;
    let ok = (counts[0] as f64 - unit).abs() <= tol
        && (counts[1] as f64 - unit).abs() <= tol
        && (counts[2] as f64 - 3.0 * unit).abs() <= 3.0 * tol
        && (counts[3] as f64 - unit).abs() <= tol
        && (counts[4] as f64 - unit).abs() <= tol;
    ok.then_some(unit)
}

fn cross_check_vertical(
    dark: &[bool],
    w: usize,
    h: usize,
    start_y: usize,
    cx: usize,
    max_center_count: usize,
) -> Option<(f64, f64)> {
    let mut counts = [0usize; 5];
    let mut y = start_y as isize;
    // Walk up through center dark run
    while y >= 0 && dark[y as usize * w + cx] {
        counts[2] += 1;
        y -= 1;
    }
    if y < 0 {
        return None;
    }
    while y >= 0 && !dark[y as usize * w + cx] && counts[1] <= max_center_count {
        counts[1] += 1;
        y -= 1;
    }
    if y < 0 || counts[1] > max_center_count {
        return None;
    }
    while y >= 0 && dark[y as usize * w + cx] && counts[0] <= max_center_count {
        counts[0] += 1;
        y -= 1;
    }
    if counts[0] == 0 || counts[0] > max_center_count {
        return None;
    }

    // Walk down from start_y + 1
    let mut y2 = start_y + 1;
    while y2 < h && dark[y2 * w + cx] {
        counts[2] += 1;
        y2 += 1;
    }
    if y2 >= h {
        return None;
    }
    while y2 < h && !dark[y2 * w + cx] && counts[3] <= max_center_count {
        counts[3] += 1;
        y2 += 1;
    }
    if y2 >= h || counts[3] > max_center_count {
        return None;
    }
    while y2 < h && dark[y2 * w + cx] && counts[4] <= max_center_count {
        counts[4] += 1;
        y2 += 1;
    }
    if counts[4] == 0 || counts[4] > max_center_count {
        return None;
    }

    let unit = check_finder_ratio(counts)?;
    let cy = (y2 as f64) - (counts[4] + counts[3]) as f64 - (counts[2] as f64) * 0.5;
    Some((cy, unit))
}

fn cross_check_horizontal(
    dark: &[bool],
    w: usize,
    cy: usize,
    start_x: usize,
    max_center_count: usize,
) -> Option<(f64, f64)> {
    let row = &dark[cy * w..(cy + 1) * w];
    let mut counts = [0usize; 5];
    let mut x = start_x as isize;
    while x >= 0 && row[x as usize] {
        counts[2] += 1;
        x -= 1;
    }
    if x < 0 {
        return None;
    }
    while x >= 0 && !row[x as usize] && counts[1] <= max_center_count {
        counts[1] += 1;
        x -= 1;
    }
    if x < 0 || counts[1] > max_center_count {
        return None;
    }
    while x >= 0 && row[x as usize] && counts[0] <= max_center_count {
        counts[0] += 1;
        x -= 1;
    }
    if counts[0] == 0 || counts[0] > max_center_count {
        return None;
    }

    let mut x2 = start_x + 1;
    while x2 < w && row[x2] {
        counts[2] += 1;
        x2 += 1;
    }
    if x2 >= w {
        return None;
    }
    while x2 < w && !row[x2] && counts[3] <= max_center_count {
        counts[3] += 1;
        x2 += 1;
    }
    if x2 >= w || counts[3] > max_center_count {
        return None;
    }
    while x2 < w && row[x2] && counts[4] <= max_center_count {
        counts[4] += 1;
        x2 += 1;
    }
    if counts[4] == 0 || counts[4] > max_center_count {
        return None;
    }

    let unit = check_finder_ratio(counts)?;
    let cx = (x2 as f64) - (counts[4] + counts[3]) as f64 - (counts[2] as f64) * 0.5;
    Some((cx, unit))
}

fn detect_finder_triad(
    dark: &[bool],
    w: usize,
    h: usize,
) -> Result<(FinderCluster, FinderCluster, FinderCluster), String> {
    let mut clusters: Vec<FinderCluster> = Vec::new();
    let y_step = if h > 400 { 2 } else { 1 };

    let mut y = 0usize;
    while y < h {
        let row = &dark[y * w..(y + 1) * w];
        let mut counts = [0usize; 5];
        let mut state = 0usize; // 0=D, 1=L, 2=D, 3=L, 4=D

        for (x, &is_dark) in row.iter().enumerate() {
            if is_dark {
                if state % 2 == 1 {
                    state += 1;
                }
                counts[state] += 1;
            } else if state.is_multiple_of(2) {
                if state == 4 {
                    if let Some(unit_h) = check_finder_ratio(counts) {
                        let est_cx =
                            (x as f64) - (counts[4] + counts[3]) as f64 - (counts[2] as f64) * 0.5;
                        let cx_i = est_cx.round().clamp(0.0, (w - 1) as f64) as usize;
                        if let Some((cy, unit_v)) =
                            cross_check_vertical(dark, w, h, y, cx_i, counts[2])
                        {
                            let cy_i = cy.round().clamp(0.0, (h - 1) as f64) as usize;
                            if let Some((cx, unit_h2)) =
                                cross_check_horizontal(dark, w, cy_i, cx_i, counts[2])
                            {
                                let mod_size = (unit_h + unit_v + unit_h2) / 3.0;
                                merge_finder_cluster(&mut clusters, cx, cy, mod_size);
                            }
                        }
                    }
                    counts[0] = counts[2];
                    counts[1] = counts[3];
                    counts[2] = counts[4];
                    counts[3] = 1;
                    counts[4] = 0;
                    state = 3;
                } else if counts[state] > 0 {
                    state += 1;
                    counts[state] = 1;
                }
            } else {
                counts[state] += 1;
            }
        }
        if state == 4 {
            if let Some(unit_h) = check_finder_ratio(counts) {
                let est_cx = (w as f64) - (counts[4] + counts[3]) as f64 - (counts[2] as f64) * 0.5;
                let cx_i = est_cx.round().clamp(0.0, (w - 1) as f64) as usize;
                if let Some((cy, unit_v)) = cross_check_vertical(dark, w, h, y, cx_i, counts[2]) {
                    let cy_i = cy.round().clamp(0.0, (h - 1) as f64) as usize;
                    if let Some((cx, unit_h2)) =
                        cross_check_horizontal(dark, w, cy_i, cx_i, counts[2])
                    {
                        let mod_size = (unit_h + unit_v + unit_h2) / 3.0;
                        merge_finder_cluster(&mut clusters, cx, cy, mod_size);
                    }
                }
            }
        }
        y += y_step;
    }

    if clusters.len() < 3 {
        return Err(format!(
            "found only {} QR finder pattern(s); expected 3",
            clusters.len()
        ));
    }

    // Keep the 3 strongest finder clusters.
    clusters.sort_by_key(|a| std::cmp::Reverse(a.count));
    let p = [clusters[0], clusters[1], clusters[2]];

    // Identify TL (vertex opposite the longest hypotenuse) and orient TR / BL via cross product.
    let d01 = (p[0].cx - p[1].cx).hypot(p[0].cy - p[1].cy);
    let d12 = (p[1].cx - p[2].cx).hypot(p[1].cy - p[2].cy);
    let d20 = (p[2].cx - p[0].cx).hypot(p[2].cy - p[0].cy);

    let (tl, a, b_pt) = if d12 >= d01 && d12 >= d20 {
        (p[0], p[1], p[2])
    } else if d20 >= d01 && d20 >= d12 {
        (p[1], p[0], p[2])
    } else {
        (p[2], p[0], p[1])
    };

    let cross = (a.cx - tl.cx) * (b_pt.cy - tl.cy) - (a.cy - tl.cy) * (b_pt.cx - tl.cx);
    let (tr, bl) = if cross > 0.0 { (a, b_pt) } else { (b_pt, a) };
    Ok((tl, tr, bl))
}

fn merge_finder_cluster(clusters: &mut Vec<FinderCluster>, cx: f64, cy: f64, mod_size: f64) {
    for c in clusters.iter_mut() {
        let max_dist = (c.mod_size.max(mod_size) * 2.5).max(4.0);
        if (c.cx - cx).abs() <= max_dist
            && (c.cy - cy).abs() <= max_dist
            && (c.mod_size - mod_size).abs() <= c.mod_size.max(mod_size) * 0.45
        {
            let n = c.count as f64;
            c.cx = (c.cx * n + cx) / (n + 1.0);
            c.cy = (c.cy * n + cy) / (n + 1.0);
            c.mod_size = (c.mod_size * n + mod_size) / (n + 1.0);
            c.count += 1;
            return;
        }
    }
    clusters.push(FinderCluster {
        cx,
        cy,
        mod_size,
        count: 1,
    });
}

fn sample_affine_grid(
    dark: &[bool],
    w: usize,
    h: usize,
    tl: FinderCluster,
    tr: FinderCluster,
    bl: FinderCluster,
    dim: usize,
) -> Vec<bool> {
    let span = (dim - 7) as f64;
    let vx_x = (tr.cx - tl.cx) / span;
    let vx_y = (tr.cy - tl.cy) / span;
    let vy_x = (bl.cx - tl.cx) / span;
    let vy_y = (bl.cy - tl.cy) / span;

    let mut grid = vec![false; dim * dim];
    for my in 0..dim {
        let dy = my as f64 - 3.0;
        for mx in 0..dim {
            let dx = mx as f64 - 3.0;
            let ix = (tl.cx + dx * vx_x + dy * vy_x).round() as isize;
            let iy = (tl.cy + dx * vx_y + dy * vy_y).round() as isize;
            if ix >= 0 && iy >= 0 && (ix as usize) < w && (iy as usize) < h {
                grid[my * dim + mx] = dark[(iy as usize) * w + (ix as usize)];
            }
        }
    }
    grid
}

/// Decodes an already-sampled `dim × dim` QR boolean matrix (ISO/IEC 18004 Versions 1..=10).
pub fn decode_qr_grid(grid: &[bool], dim: usize, version: u8) -> Result<DecodedQrResult, String> {
    if dim < 21 || grid.len() < dim.saturating_mul(dim) {
        return Err("invalid QR grid dimensions".into());
    }
    let (ecc, mask) = read_format_info(grid, dim)?;
    let func_mask = build_function_module_mask(dim, version);

    // Unmask & read codewords in ISO/IEC 18004 zig-zag order.
    let mut raw_codewords = Vec::new();
    let mut cur_byte = 0u8;
    let mut bit_count = 0u8;
    let mut upward = true;

    let mut right = dim as isize - 1;
    while right > 0 {
        if right == 6 {
            right -= 1; // Skip vertical timing pattern column 6.
        }
        for step in 0..dim {
            let y = if upward { dim - 1 - step } else { step };
            for dx in 0..2 {
                let x = (right - dx) as usize;
                if func_mask[y * dim + x] {
                    continue;
                }
                let raw_bit = grid[y * dim + x];
                let unmasked = raw_bit ^ apply_qr_mask(mask, x, y);
                cur_byte = (cur_byte << 1) | u8::from(unmasked);
                bit_count += 1;
                if bit_count == 8 {
                    raw_codewords.push(cur_byte);
                    cur_byte = 0;
                    bit_count = 0;
                }
            }
        }
        upward = !upward;
        right -= 2;
    }

    let (data_bytes, corrected_errors) = deinterleave_and_rs_correct(version, ecc, &raw_codewords)?;
    let payload = decode_qr_bitstream(&data_bytes, version)?;
    let parsed = parse_qr_payload(&payload);
    let suggested_actions = suggested_actions_for(&parsed);
    Ok(DecodedQrResult {
        payload,
        parsed,
        version,
        ecc,
        mask,
        corrected_errors,
        suggested_actions,
    })
}

fn read_format_info(grid: &[bool], dim: usize) -> Result<(QrEccLevel, u8), String> {
    let at = |x: usize, y: usize| -> u16 { u16::from(grid[y * dim + x]) };

    // Copy 1: around top-left finder (MSB = bit 14 at (0,8) .. LSB = bit 0 at (8,0)).
    let copy1_coords = [
        (0, 8),
        (1, 8),
        (2, 8),
        (3, 8),
        (4, 8),
        (5, 8),
        (7, 8),
        (8, 8),
        (8, 7),
        (8, 5),
        (8, 4),
        (8, 3),
        (8, 2),
        (8, 1),
        (8, 0),
    ];
    let mut raw1 = 0u16;
    for &(x, y) in &copy1_coords {
        raw1 = (raw1 << 1) | at(x, y);
    }

    // Copy 2: split across bottom-left and top-right finders.
    let mut raw2 = 0u16;
    for i in 0..7 {
        raw2 = (raw2 << 1) | at(8, dim - 1 - i);
    }
    for i in 0..8 {
        raw2 = (raw2 << 1) | at(dim - 8 + i, 8);
    }

    let unmasked1 = raw1 ^ 0x5412;
    let unmasked2 = raw2 ^ 0x5412;

    let mut best_dist = 16u32;
    let mut best_data = 0u16;
    for data in 0u16..32 {
        let cw = encode_bch_15_5(data);
        let d1 = (unmasked1 ^ cw).count_ones();
        let d2 = (unmasked2 ^ cw).count_ones();
        let d = d1.min(d2);
        if d < best_dist {
            best_dist = d;
            best_data = data;
        }
    }
    if best_dist > 3 {
        return Err("unable to decode QR BCH(15,5) format info".into());
    }
    let ecc = match (best_data >> 3) & 0x3 {
        0b01 => QrEccLevel::Low,
        0b00 => QrEccLevel::Medium,
        0b11 => QrEccLevel::Quartile,
        _ => QrEccLevel::High,
    };
    let mask = (best_data & 0x7) as u8;
    Ok((ecc, mask))
}

fn encode_bch_15_5(data: u16) -> u16 {
    let mut rem = data << 10;
    for shift in (0..5).rev() {
        if (rem & (1 << (shift + 10))) != 0 {
            rem ^= 0x537 << shift;
        }
    }
    (data << 10) | rem
}

fn apply_qr_mask(mask: u8, x: usize, y: usize) -> bool {
    match mask {
        0 => (y + x).is_multiple_of(2),
        1 => y.is_multiple_of(2),
        2 => x.is_multiple_of(3),
        3 => (y + x).is_multiple_of(3),
        4 => (y / 2 + x / 3).is_multiple_of(2),
        5 => ((y * x) % 2 + (y * x) % 3) == 0,
        6 => ((y * x) % 2 + (y * x) % 3).is_multiple_of(2),
        7 => ((y + x) % 2 + (y * x) % 3).is_multiple_of(2),
        _ => false,
    }
}

fn alignment_centers(version: u8) -> &'static [usize] {
    match version {
        1 => &[],
        2 => &[6, 18],
        3 => &[6, 22],
        4 => &[6, 26],
        5 => &[6, 30],
        6 => &[6, 34],
        7 => &[6, 22, 38],
        8 => &[6, 24, 42],
        9 => &[6, 26, 46],
        10 => &[6, 28, 50],
        _ => &[],
    }
}

fn build_function_module_mask(dim: usize, version: u8) -> Vec<bool> {
    let mut m = vec![false; dim * dim];
    let mut mark = |x0: usize, y0: usize, w: usize, h: usize| {
        for y in y0..(y0 + h).min(dim) {
            for x in x0..(x0 + w).min(dim) {
                m[y * dim + x] = true;
            }
        }
    };
    // Finders + separators + format info + dark module
    mark(0, 0, 9, 9);
    mark(dim - 8, 0, 8, 9);
    mark(0, dim - 8, 9, 8);
    // Timing patterns
    mark(6, 0, 1, dim);
    mark(0, 6, dim, 1);
    // Alignment patterns
    let centers = alignment_centers(version);
    for &cy in centers {
        for &cx in centers {
            let overlaps_finder =
                (cx <= 8 && cy <= 8) || (cx >= dim - 9 && cy <= 8) || (cx <= 8 && cy >= dim - 9);
            if !overlaps_finder {
                mark(cx - 2, cy - 2, 5, 5);
            }
        }
    }
    // Version information blocks (V >= 7)
    if version >= 7 {
        mark(dim - 11, 0, 3, 6);
        mark(0, dim - 11, 6, 3);
    }
    m
}

/// ISO/IEC 18004 Table 9 RS geometry `(total_codewords, ecc_per_block, num_blocks)` for V1..=V10.
fn rs_block_geometry(version: u8, ecc: QrEccLevel) -> Result<(usize, usize, usize), String> {
    // (total_codewords, [L_ecc, M_ecc, Q_ecc, H_ecc], [L_blks, M_blks, Q_blks, H_blks])
    const TABLE: [(usize, [usize; 4], [usize; 4]); 10] = [
        (26, [7, 10, 13, 17], [1, 1, 1, 1]),   // V1
        (44, [10, 16, 22, 28], [1, 1, 1, 1]),  // V2
        (70, [15, 26, 18, 22], [1, 1, 2, 2]),  // V3
        (100, [20, 18, 26, 16], [1, 2, 2, 4]), // V4
        (134, [26, 24, 18, 22], [1, 2, 4, 4]), // V5
        (172, [18, 16, 24, 28], [2, 4, 4, 4]), // V6
        (196, [20, 18, 18, 26], [2, 4, 6, 5]), // V7
        (242, [24, 22, 22, 26], [2, 4, 6, 6]), // V8
        (292, [30, 22, 20, 24], [2, 5, 8, 8]), // V9
        (346, [18, 26, 24, 28], [4, 5, 8, 8]), // V10
    ];
    let idx = usize::from(version.checked_sub(1).ok_or("invalid QR version 0")?);
    let &(total, eccs, blks) = TABLE
        .get(idx)
        .ok_or_else(|| format!("QR version {version} exceeds V1..=V10 decoder table"))?;
    let e_idx = match ecc {
        QrEccLevel::Low => 0,
        QrEccLevel::Medium => 1,
        QrEccLevel::Quartile => 2,
        QrEccLevel::High => 3,
    };
    Ok((total, eccs[e_idx], blks[e_idx]))
}

fn deinterleave_and_rs_correct(
    version: u8,
    ecc: QrEccLevel,
    raw: &[u8],
) -> Result<(Vec<u8>, usize), String> {
    let (total_cw, ecc_per_block, num_blocks) = rs_block_geometry(version, ecc)?;
    if raw.len() < total_cw {
        return Err("insufficient QR codewords extracted".into());
    }
    let raw = &raw[..total_cw];

    let num_short_blocks = num_blocks - (total_cw % num_blocks);
    let short_block_len = total_cw / num_blocks;
    let short_data_len = short_block_len - ecc_per_block;

    let mut blocks: Vec<Vec<u8>> = (0..num_blocks)
        .map(|i| {
            let len = if i < num_short_blocks {
                short_block_len
            } else {
                short_block_len + 1
            };
            Vec::with_capacity(len)
        })
        .collect();

    let mut pos = 0usize;
    // De-interleave short data columns across all blocks
    for _ in 0..short_data_len {
        for blk in &mut blocks {
            blk.push(raw[pos]);
            pos += 1;
        }
    }
    // Extra 1 data byte for long blocks
    for blk in blocks.iter_mut().skip(num_short_blocks) {
        blk.push(raw[pos]);
        pos += 1;
    }
    // De-interleave ECC bytes across all blocks
    for _ in 0..ecc_per_block {
        for blk in &mut blocks {
            blk.push(raw[pos]);
            pos += 1;
        }
    }

    let mut total_corrected = 0usize;
    let mut data_out = Vec::with_capacity(total_cw - num_blocks * ecc_per_block);
    for blk in &mut blocks {
        let fixed = rs_correct_block(blk, ecc_per_block)?;
        total_corrected += fixed;
        let data_len = blk.len() - ecc_per_block;
        data_out.extend_from_slice(&blk[..data_len]);
    }
    Ok((data_out, total_corrected))
}

// ============================================================================
// GF(256) Reed-Solomon Decoder (poly 0x11D, generator α = 2)
// ============================================================================

struct Gf256 {
    exp: [u8; 512],
    log: [u8; 256],
}

impl Gf256 {
    fn new() -> Self {
        let mut exp = [0u8; 512];
        let mut log = [0u8; 256];
        let mut x = 1u16;
        for i in 0..255 {
            exp[i] = x as u8;
            exp[i + 255] = x as u8;
            log[x as usize] = i as u8;
            x <<= 1;
            if (x & 0x100) != 0 {
                x ^= 0x11d;
            }
        }
        Self { exp, log }
    }

    #[inline]
    fn mul(&self, a: u8, b: u8) -> u8 {
        if a == 0 || b == 0 {
            0
        } else {
            self.exp[usize::from(self.log[usize::from(a)]) + usize::from(self.log[usize::from(b)])]
        }
    }

    #[inline]
    fn inv(&self, a: u8) -> u8 {
        if a == 0 {
            0
        } else {
            self.exp[255 - usize::from(self.log[usize::from(a)])]
        }
    }
}

fn rs_correct_block(block: &mut [u8], ecc_len: usize) -> Result<usize, String> {
    let gf = Gf256::new();
    let n = block.len();

    // 1. Compute syndromes S_j = B(α^j) for j = 0..ecc_len.
    let mut syndromes = vec![0u8; ecc_len];
    let mut any_error = false;
    for (j, s) in syndromes.iter_mut().enumerate() {
        let x = gf.exp[j];
        let mut acc = 0u8;
        for &coeff in block.iter() {
            acc = gf.mul(acc, x) ^ coeff;
        }
        *s = acc;
        if acc != 0 {
            any_error = true;
        }
    }
    if !any_error {
        return Ok(0);
    }

    // 2. Berlekamp-Massey for error-locator polynomial Λ(x) = 1 + Λ_1 x + ... + Λ_L x^L.
    let mut c = vec![0u8; ecc_len + 1];
    let mut b_poly = vec![0u8; ecc_len + 1];
    c[0] = 1;
    b_poly[0] = 1;
    let mut l = 0usize;
    let mut m = 1usize;
    let mut b_val = 1u8;

    for n_iter in 0..ecc_len {
        let mut d = syndromes[n_iter];
        for i in 1..=l {
            d ^= gf.mul(c[i], syndromes[n_iter - i]);
        }
        if d == 0 {
            m += 1;
        } else {
            let t = c.clone();
            let coef = gf.mul(d, gf.inv(b_val));
            for i in m..=ecc_len {
                c[i] ^= gf.mul(coef, b_poly[i - m]);
            }
            if 2 * l <= n_iter {
                l = n_iter + 1 - l;
                b_poly = t;
                b_val = d;
                m = 1;
            } else {
                m += 1;
            }
        }
    }

    if l > ecc_len / 2 {
        return Err("uncorrectable QR Reed-Solomon errors".into());
    }

    // 3. Chien search: find all error positions k where Λ(α^-k) == 0.
    let mut err_positions = Vec::with_capacity(l);
    for k in 0..n {
        let inv_x = gf.exp[(255 - (k % 255)) % 255];
        let mut eval = 0u8;
        let mut pow = 1u8;
        for &ci in &c[..=l] {
            eval ^= gf.mul(ci, pow);
            pow = gf.mul(pow, inv_x);
        }
        if eval == 0 {
            err_positions.push(k);
        }
    }
    if err_positions.len() != l {
        return Err("QR Reed-Solomon Chien search root mismatch".into());
    }

    // 4. Error evaluator Ω(x) = S(x) Λ(x) mod x^ecc_len & Forney magnitudes.
    let mut omega = vec![0u8; ecc_len];
    for i in 0..ecc_len {
        let mut acc = 0u8;
        for j in 0..=i.min(l) {
            acc ^= gf.mul(syndromes[i - j], c[j]);
        }
        omega[i] = acc;
    }

    for &k in &err_positions {
        let x = gf.exp[k % 255];
        let inv_x = gf.inv(x);
        let mut num = 0u8;
        let mut pow = 1u8;
        for &oi in &omega[..l] {
            num ^= gf.mul(oi, pow);
            pow = gf.mul(pow, inv_x);
        }
        // Formal derivative Λ'(inv_x) over GF(2^m): odd terms only.
        let mut denom = 0u8;
        let mut pow2 = 1u8;
        let inv_x2 = gf.mul(inv_x, inv_x);
        let mut i = 1usize;
        while i <= l {
            denom ^= gf.mul(c[i], pow2);
            pow2 = gf.mul(pow2, inv_x2);
            i += 2;
        }
        if denom == 0 {
            return Err("QR Forney zero denominator".into());
        }
        let magnitude = gf.mul(x, gf.mul(num, gf.inv(denom)));
        let idx = n - 1 - k;
        block[idx] ^= magnitude;
    }

    Ok(l)
}

// ============================================================================
// ISO/IEC 18004 Bitstream Segment Decoder (Numeric, Alphanumeric, Byte, ECI)
// ============================================================================

struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    fn remaining(&self) -> usize {
        (self.data.len() * 8).saturating_sub(self.bit_pos)
    }

    fn read_bits(&mut self, n: usize) -> Option<u32> {
        if n > self.remaining() || n > 32 {
            return None;
        }
        let mut val = 0u32;
        for _ in 0..n {
            let byte = self.data[self.bit_pos / 8];
            let bit = (byte >> (7 - (self.bit_pos % 8))) & 1;
            val = (val << 1) | u32::from(bit);
            self.bit_pos += 1;
        }
        Some(val)
    }
}

fn decode_qr_bitstream(data: &[u8], version: u8) -> Result<String, String> {
    const ALNUM: &[u8; 45] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ $%*+-./:";
    let mut reader = BitReader::new(data);
    let mut out_bytes = Vec::new();

    while reader.remaining() >= 4 {
        let mode = reader.read_bits(4).unwrap_or(0);
        match mode {
            0b0000 => break, // Terminator
            0b0001 => {
                // Numeric
                let cc_bits = if version <= 9 { 10 } else { 12 };
                let mut count =
                    reader.read_bits(cc_bits).ok_or("truncated numeric count")? as usize;
                while count >= 3 {
                    let v = reader.read_bits(10).ok_or("truncated numeric triple")?;
                    if v > 999 {
                        return Err("invalid numeric triple".into());
                    }
                    out_bytes.extend_from_slice(format!("{v:03}").as_bytes());
                    count -= 3;
                }
                if count == 2 {
                    let v = reader.read_bits(7).ok_or("truncated numeric double")?;
                    out_bytes.extend_from_slice(format!("{v:02}").as_bytes());
                } else if count == 1 {
                    let v = reader.read_bits(4).ok_or("truncated numeric digit")?;
                    out_bytes.extend_from_slice(format!("{v}").as_bytes());
                }
            }
            0b0010 => {
                // Alphanumeric
                let cc_bits = if version <= 9 { 9 } else { 11 };
                let mut count = reader.read_bits(cc_bits).ok_or("truncated alnum count")? as usize;
                while count >= 2 {
                    let v = reader.read_bits(11).ok_or("truncated alnum pair")? as usize;
                    let a = v / 45;
                    let b = v % 45;
                    if a >= 45 || b >= 45 {
                        return Err("invalid alnum pair".into());
                    }
                    out_bytes.push(ALNUM[a]);
                    out_bytes.push(ALNUM[b]);
                    count -= 2;
                }
                if count == 1 {
                    let v = reader.read_bits(6).ok_or("truncated alnum char")? as usize;
                    if v >= 45 {
                        return Err("invalid alnum char".into());
                    }
                    out_bytes.push(ALNUM[v]);
                }
            }
            0b0100 => {
                // Byte mode (UTF-8 / ISO-8859-1)
                let cc_bits = if version <= 9 { 8 } else { 16 };
                let count = reader.read_bits(cc_bits).ok_or("truncated byte count")? as usize;
                for _ in 0..count {
                    let byte = reader.read_bits(8).ok_or("truncated byte payload")? as u8;
                    out_bytes.push(byte);
                }
            }
            0b0111 => {
                // ECI header
                let first = reader.read_bits(8).ok_or("truncated ECI")?;
                if (first & 0x80) == 0 {
                    // 1-byte ECI
                } else if (first & 0xc0) == 0x80 {
                    let _ = reader.read_bits(8);
                } else {
                    let _ = reader.read_bits(16);
                }
            }
            _ => return Err(format!("unsupported QR segment mode {mode:#06b}")),
        }
    }

    if out_bytes.is_empty() {
        return Err("empty QR payload".into());
    }
    Ok(String::from_utf8_lossy(&out_bytes).into_owned())
}

// ============================================================================
// 4. Live Win32 GDI Screen Region Capture & Responsive Nightfall Card Layout
// ============================================================================

/// Captures a screen rectangle `(x, y, w, h)` (or virtual screen if `None`) and scans for a QR code.
pub fn scan_screen_region_qr(
    region: Option<(i32, i32, i32, i32)>,
) -> Result<DecodedQrResult, String> {
    let (x, y, w, h) = region.unwrap_or_else(|| unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    });
    if w <= 20 || h <= 20 {
        return Err("invalid screen scan region dimensions".into());
    }
    let (cw, ch, luma) = capture_screen_luma(x, y, w, h)?;
    decode_qr_from_luma(&luma, cw, ch)
}

struct ScreenDcGuard(HDC);

impl Drop for ScreenDcGuard {
    fn drop(&mut self) {
        unsafe {
            ReleaseDC(None, self.0);
        }
    }
}

struct MemDcGuard(HDC);

impl Drop for MemDcGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.0);
        }
    }
}

struct BitmapGuard(HBITMAP);

impl Drop for BitmapGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.0.into());
        }
    }
}

struct SelectedObjGuard {
    dc: HDC,
    prev: HGDIOBJ,
}

impl Drop for SelectedObjGuard {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.prev);
        }
    }
}

fn capture_screen_luma(x: i32, y: i32, w: i32, h: i32) -> Result<(usize, usize, Vec<u8>), String> {
    unsafe {
        let screen_dc_raw = GetDC(None);
        if screen_dc_raw.is_invalid() {
            return Err("GetDC(screen) failed".into());
        }
        let screen_dc = ScreenDcGuard(screen_dc_raw);

        let mem_dc_raw = CreateCompatibleDC(Some(screen_dc.0));
        if mem_dc_raw.is_invalid() {
            return Err("CreateCompatibleDC failed".into());
        }
        let mem_dc = MemDcGuard(mem_dc_raw);

        let bmp_raw = CreateCompatibleBitmap(screen_dc.0, w, h);
        if bmp_raw.is_invalid() {
            return Err("CreateCompatibleBitmap failed".into());
        }
        let bmp = BitmapGuard(bmp_raw);

        let lines = {
            let prev = SelectObject(mem_dc.0, bmp.0.into());
            let _sel_guard = SelectedObjGuard { dc: mem_dc.0, prev };
            let blt = BitBlt(mem_dc.0, 0, 0, w, h, Some(screen_dc.0), x, y, SRCCOPY);

            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
            let got = if blt.is_ok() {
                GetDIBits(
                    mem_dc.0,
                    bmp.0,
                    0,
                    h as u32,
                    Some(bgra.as_mut_ptr().cast()),
                    &mut bmi,
                    DIB_RGB_COLORS,
                )
            } else {
                0
            };
            (got, bgra)
        };

        let (lines_read, bgra) = lines;
        if lines_read <= 0 {
            return Err("GDI screen capture returned 0 scanlines".into());
        }
        let mut luma = Vec::with_capacity((w as usize) * (h as usize));
        for px in bgra.as_chunks::<4>().0 {
            // ITU-R BT.601 luma from BGRA
            let y_val = ((u32::from(px[2]) * 77 + u32::from(px[1]) * 150 + u32::from(px[0]) * 29)
                >> 8) as u8;
            luma.push(y_val);
        }
        Ok((w as usize, h as usize, luma))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QrCardLayout {
    pub card: Box2,
    pub qr_stage: Box2,
    pub caption_rect: Box2,
    pub primary_btn: Box2,
    pub secondary_btn: Box2,
    pub radius: f32,
}

impl QrCardLayout {
    pub fn compute(metrics: &ResponsiveMetrics) -> Self {
        let card = metrics.centered_overlay(340.0, 410.0);
        let pad = 18.0;
        let inner_w = (card.w - 2.0 * pad).max(120.0);
        let btn_h = 36.0;
        let caption_h = 40.0;
        let qr_side = inner_w
            .min((card.h - 2.0 * pad - caption_h - btn_h - 24.0).max(96.0))
            .max(96.0);
        let qr_stage = b(
            card.x + (card.w - qr_side) * 0.5,
            card.y + pad,
            qr_side,
            qr_side,
        );
        let caption_rect = b(
            card.x + pad,
            qr_stage.y + qr_stage.h + 10.0,
            inner_w,
            caption_h,
        );
        let btn_y = (card.y + card.h - pad - btn_h).max(caption_rect.y + caption_rect.h + 6.0);
        let gap = 10.0;
        let btn_w = ((inner_w - gap) * 0.5).max(48.0);
        Self {
            card,
            qr_stage,
            caption_rect,
            primary_btn: b(card.x + pad, btn_y, btn_w, btn_h),
            secondary_btn: b(card.x + pad + btn_w + gap, btn_y, btn_w, btn_h),
            radius: 24.0,
        }
    }
}

/// Stateful controller for Feature #41 QR Generator & Screen Decoder.
#[derive(Default)]
pub struct QrToolController {
    pub open: bool,
    pub active_matrix: Option<QrMatrix>,
    pub last_decoded: Option<DecodedQrResult>,
    pub last_status: String,
}

impl QrToolController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn generate(&mut self, payload: &str) -> Result<&QrMatrix, String> {
        let mat = QrMatrix::generate(payload, QrEccLevel::Medium)?;
        self.open = true;
        self.last_status = format!("Generated V{} QR ({}×{})", mat.version, mat.size, mat.size);
        Ok(&*self.active_matrix.insert(mat))
    }

    pub fn decode_luma(
        &mut self,
        luma: &[u8],
        w: usize,
        h: usize,
    ) -> Result<&DecodedQrResult, String> {
        let decoded = decode_qr_from_luma(luma, w, h)?;
        self.open = true;
        self.last_status = format!("Decoded V{} QR ({})", decoded.version, decoded.payload);
        Ok(&*self.last_decoded.insert(decoded))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_generate_d2d_geometry_png_and_round_trip_luma_decoder() {
        let payloads = [
            "https://getglint.app",
            "WIFI:T:WPA;S:Nightfall\\;5G;P:GlacierPass\\:2026;H:false;;",
            "otpauth://totp/Glint:ada?secret=JBSWY3DPEHPK3PXP&issuer=Glint",
            "12345678901234567890",
            "GLINT 1.0 SUITE",
        ];

        for &payload in &payloads {
            let mat = QrMatrix::generate(payload, QrEccLevel::Medium).unwrap();
            assert!(mat.size >= 21);

            // Verify Direct2D rounded-module geometry contains 9 finder primitives + data pills
            let spec = QrRenderSpec::from_matrix(&mat, b(0.0, 0.0, 240.0, 240.0), 1.5);
            let finder_prims = spec.primitives.iter().filter(|p| p.is_finder).count();
            assert_eq!(finder_prims, 9);
            assert!(spec.primitives.len() > 20);

            // Verify valid PNG magic header + IEND
            let png = mat.to_png_bytes(4);
            assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
            assert!(png.windows(4).any(|w| w == b"IEND"));

            // Round-trip: render to grayscale luma with scale 6 & quiet margin 5, then decode!
            let (w, h, luma) = mat.render_luma(6, 5);
            let decoded = decode_qr_from_luma(&luma, w, h)
                .unwrap_or_else(|e| panic!("failed decoding `{payload}`: {e}"));
            assert_eq!(decoded.payload, payload);
            assert_eq!(decoded.version, mat.version);
        }
    }

    #[test]
    fn qr_reed_solomon_recovers_corrupted_data_modules() {
        let mat = QrMatrix::generate("https://getglint.app/pro", QrEccLevel::High).unwrap();
        let (w, h, mut luma) = mat.render_luma(6, 6);
        // Flip 2 interior data modules (away from finder patterns & format info)
        for &(mx, my) in &[(12usize, 12usize), (15usize, 14usize)] {
            let px = (mx + 6) * 6;
            let py = (my + 6) * 6;
            for dy in 0..6 {
                for dx in 0..6 {
                    let idx = (py + dy) * w + (px + dx);
                    luma[idx] = 255 - luma[idx];
                }
            }
        }
        let decoded = decode_qr_from_luma(&luma, w, h).unwrap();
        assert_eq!(decoded.payload, "https://getglint.app/pro");
        assert!(decoded.corrected_errors >= 1);
    }

    #[test]
    fn qr_payload_parsers_extract_wifi_totp_and_urls() {
        let wifi = parse_qr_payload("WIFI:T:WPA2;S:Studio\\;Lab;P:p\\:ass\\\\1;H:true;;");
        assert_eq!(
            wifi,
            QrPayloadKind::Wifi(WifiPayload {
                ssid: "Studio;Lab".into(),
                security: "WPA2".into(),
                password: "p:ass\\1".into(),
                hidden: true,
            })
        );
        assert!(suggested_actions_for(&wifi).contains(&QrSuggestedAction::CopyWifiPassword));

        let url = parse_qr_payload("https://getglint.app");
        assert!(matches!(url, QrPayloadKind::Url { .. }));
        assert_eq!(
            suggested_actions_for(&url),
            vec![QrSuggestedAction::OpenLink, QrSuggestedAction::Copy]
        );

        let totp = parse_qr_payload("otpauth://totp/Glint:user?secret=ABCDEF2345&issuer=Glint");
        assert!(matches!(
            totp,
            QrPayloadKind::Totp(TotpPayload { ref secret, .. }) if secret == "ABCDEF2345"
        ));
    }
}
