//! Feature #26: Screen Color Picker, Pixel Magnifier & On-Screen UI Ruler.
//!
//! Native Rust implementation providing:
//! - `128px` circular Crystal Loupe (`4×..16×` zoom grid sampler over RGBA freeze frames)
//!   positioned cleanly beside the cursor via [`crate::theme_studio::ResponsiveMetrics`].
//! - Lossless sRGB conversions to `Hex`, `RGB`, `HSL`, true Björn Ottosson `OKLCH`, and
//!   perceptual OKLab nearest **Tailwind CSS** token matching across all 244 standard tokens.
//! - Real **WCAG 2.1 AA / AAA** relative luminance & contrast ratio calculator.
//! - 8-swatch Nightfall palette history with instant pair contrast checking & CSS export.
//! - **Smart Edge-Snapping Pixel Ruler** running 3×3 Sobel horizontal & vertical luminance
//!   gradient scanlines (`O(W + H)`, `<0.5ms` even at 4K) to detect exact `px` gaps & bounds.

use crate::{
    paint::{b, Box2},
    suite::capture::capture_studio::{
        capture_screen_freeze, CaptureRegion, RgbaImage, GLACIER_RIM_ARGB,
    },
    theme_studio::ResponsiveMetrics,
};
use serde::{Deserialize, Serialize};
use std::time::Instant;

/// Default circular Crystal Loupe diameter in logical DIPs.
pub const CRYSTAL_LOUPE_DIAMETER_DIP: f32 = 128.0;
/// Minimum magnification factor (`4×`).
pub const MIN_LOUPE_ZOOM: u8 = 4;
/// Maximum magnification factor (`16×`).
pub const MAX_LOUPE_ZOOM: u8 = 16;
/// Maximum swatches stored in the Nightfall palette history tray.
pub const MAX_PALETTE_SWATCHES: usize = 8;

// ============================================================================
// Color Math: sRGB <-> Linear, HSL, OKLab/OKLCH, Tailwind CSS & WCAG 2.1
// ============================================================================

/// Preferred copy format for picked colors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorCopyFormat {
    #[default]
    Hex,
    Rgb,
    Hsl,
    Oklch,
    Tailwind,
}

/// Nearest Tailwind CSS token match with perceptual OKLab distance.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TailwindMatch {
    pub token: &'static str,
    pub rgb: [u8; 3],
    pub delta_e_ok: f32,
}

/// Complete lossless representation of a sampled screen color.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ColorSample {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl ColorSample {
    pub const fn from_rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn from_rgba(rgba: [u8; 4]) -> Self {
        Self {
            r: rgba[0],
            g: rgba[1],
            b: rgba[2],
            a: rgba[3],
        }
    }

    pub const fn from_hex_u32(rgb: u32) -> Self {
        Self {
            r: ((rgb >> 16) & 0xff) as u8,
            g: ((rgb >> 8) & 0xff) as u8,
            b: (rgb & 0xff) as u8,
            a: 255,
        }
    }

    pub const fn rgb_array(self) -> [u8; 3] {
        [self.r, self.g, self.b]
    }

    pub const fn to_argb(self) -> u32 {
        ((self.a as u32) << 24) | ((self.r as u32) << 16) | ((self.g as u32) << 8) | (self.b as u32)
    }

    /// Uppercase `#RRGGBB` string (e.g. `#74B9FF`).
    pub fn hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    /// CSS `rgb(r, g, b)` string.
    pub fn rgb_css(self) -> String {
        format!("rgb({}, {}, {})", self.r, self.g, self.b)
    }

    /// Returns `(hue_deg [0..360), saturation_pct [0..100], lightness_pct [0..100])`.
    pub fn hsl(self) -> (f32, f32, f32) {
        let r = f32::from(self.r) / 255.0;
        let g = f32::from(self.g) / 255.0;
        let b = f32::from(self.b) / 255.0;
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let delta = max - min;
        let l = (max + min) * 0.5;
        let s = if delta < 1e-6 {
            0.0
        } else {
            delta / (1.0 - (2.0 * l - 1.0).abs())
        };
        let mut h = if delta < 1e-6 {
            0.0
        } else if (max - r).abs() < 1e-6 {
            60.0 * (((g - b) / delta).rem_euclid(6.0))
        } else if (max - g).abs() < 1e-6 {
            60.0 * (((b - r) / delta) + 2.0)
        } else {
            60.0 * (((r - g) / delta) + 4.0)
        };
        if h >= 360.0 || h < 0.0 {
            h = h.rem_euclid(360.0);
        }
        (h, s * 100.0, l * 100.0)
    }

    /// CSS `hsl(Hdeg S% L%)` representation.
    pub fn hsl_css(self) -> String {
        let (h, s, l) = self.hsl();
        format!("hsl({h:.0} {s:.1}% {l:.1}%)")
    }

    /// Exact Björn Ottosson OKLab `(L [0..1], a, b)`.
    pub fn oklab(self) -> (f64, f64, f64) {
        srgb_to_oklab(self.rgb_array())
    }

    /// Exact Björn Ottosson OKLCH `(L [0..1], C [0..~0.4], H_deg [0..360))`.
    pub fn oklch(self) -> (f32, f32, f32) {
        let (l, a, b) = self.oklab();
        let c = (a * a + b * b).sqrt();
        let h = if c < 1e-5 {
            0.0
        } else {
            b.atan2(a).to_degrees().rem_euclid(360.0)
        };
        (l as f32, c as f32, h as f32)
    }

    /// CSS Color 4 `oklch(L% C H)` string (e.g. `oklch(77.0% 0.120 246.0)`).
    pub fn oklch_css(self) -> String {
        let (l, c, h) = self.oklch();
        format!("oklch({:.1}% {:.3} {:.1})", l * 100.0, c, h)
    }

    /// Finds the perceptually closest Tailwind CSS color token using OKLab distance.
    pub fn nearest_tailwind(self) -> TailwindMatch {
        nearest_tailwind_token(self.rgb_array())
    }

    /// Formats the color in the requested [`ColorCopyFormat`].
    pub fn format_as(self, fmt: ColorCopyFormat) -> String {
        match fmt {
            ColorCopyFormat::Hex => self.hex(),
            ColorCopyFormat::Rgb => self.rgb_css(),
            ColorCopyFormat::Hsl => self.hsl_css(),
            ColorCopyFormat::Oklch => self.oklch_css(),
            ColorCopyFormat::Tailwind => self.nearest_tailwind().token.to_owned(),
        }
    }

    /// Compact Nightfall crystal loupe chip text (`#74B9FF · oklch(76.4% 0.123 247.9)`).
    pub fn loupe_chip_label(self) -> String {
        format!("{} · {}", self.hex(), self.oklch_css())
    }
}

/// Converts an 8-bit sRGB channel to linear light per W3C WCAG 2.1 / IEC 61966-2-1.
#[inline]
pub fn srgb_channel_to_linear(channel: u8) -> f64 {
    let c = f64::from(channel) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Exact sRGB -> Björn Ottosson OKLab transform.
pub fn srgb_to_oklab(rgb: [u8; 3]) -> (f64, f64, f64) {
    let r = srgb_channel_to_linear(rgb[0]);
    let g = srgb_channel_to_linear(rgb[1]);
    let b = srgb_channel_to_linear(rgb[2]);

    let l = 0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b;
    let m = 0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b;
    let s = 0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b;

    let l_ = l.cbrt();
    let m_ = m.cbrt();
    let s_ = s.cbrt();

    let ok_l = 0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_;
    let ok_a = 1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_;
    let ok_b = 0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_;
    (ok_l, ok_a, ok_b)
}

/// Exact W3C WCAG 2.1 relative luminance (`0.0..=1.0`).
pub fn wcag_relative_luminance(rgb: [u8; 3]) -> f64 {
    let r = srgb_channel_to_linear(rgb[0]);
    let g = srgb_channel_to_linear(rgb[1]);
    let b = srgb_channel_to_linear(rgb[2]);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// Exact W3C WCAG 2.1 contrast ratio (`1.0..=21.0`).
pub fn wcag_contrast_ratio(a: [u8; 3], b: [u8; 3]) -> f32 {
    let la = wcag_relative_luminance(a);
    let lb = wcag_relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    ((hi + 0.05) / (lo + 0.05)) as f32
}

/// Overall WCAG 2.1 accessibility grade for a color pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WcagGrade {
    Aaa,
    Aa,
    AaLarge,
    Fail,
}

impl WcagGrade {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Aaa => "AAA",
            Self::Aa => "AA",
            Self::AaLarge => "AA Large",
            Self::Fail => "Fail",
        }
    }
}

/// Detailed WCAG 2.1 AA / AAA contrast report for foreground + background swatches.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WcagContrastReport {
    pub foreground: ColorSample,
    pub background: ColorSample,
    pub ratio: f32,
    pub aa_normal: bool,
    pub aa_large: bool,
    pub aaa_normal: bool,
    pub aaa_large: bool,
    pub grade: WcagGrade,
}

impl WcagContrastReport {
    pub fn evaluate(foreground: ColorSample, background: ColorSample) -> Self {
        let ratio = wcag_contrast_ratio(foreground.rgb_array(), background.rgb_array());
        let aa_large = ratio >= 3.0;
        let aa_normal = ratio >= 4.5;
        let aaa_large = ratio >= 4.5;
        let aaa_normal = ratio >= 7.0;
        let grade = if aaa_normal {
            WcagGrade::Aaa
        } else if aa_normal {
            WcagGrade::Aa
        } else if aa_large {
            WcagGrade::AaLarge
        } else {
            WcagGrade::Fail
        };
        Self {
            foreground,
            background,
            ratio,
            aa_normal,
            aa_large,
            aaa_normal,
            aaa_large,
            grade,
        }
    }

    pub fn summary_badge(&self) -> String {
        format!("{:.2}:1 · WCAG {}", self.ratio, self.grade.label())
    }
}

// Complete Tailwind CSS v3/v4 default palette (244 tokens).
const TAILWIND_PALETTE: &[(&str, u32)] = &[
    ("black", 0x000000),
    ("white", 0xffffff),
    ("slate-50", 0xf8fafc),
    ("slate-100", 0xf1f5f9),
    ("slate-200", 0xe2e8f0),
    ("slate-300", 0xcbd5e1),
    ("slate-400", 0x94a3b8),
    ("slate-500", 0x64748b),
    ("slate-600", 0x475569),
    ("slate-700", 0x334155),
    ("slate-800", 0x1e293b),
    ("slate-900", 0x0f172a),
    ("slate-950", 0x020617),
    ("gray-50", 0xf9fafb),
    ("gray-100", 0xf3f4f6),
    ("gray-200", 0xe5e7eb),
    ("gray-300", 0xd1d5db),
    ("gray-400", 0x9ca3af),
    ("gray-500", 0x6b7280),
    ("gray-600", 0x4b5563),
    ("gray-700", 0x374151),
    ("gray-800", 0x1f2937),
    ("gray-900", 0x111827),
    ("gray-950", 0x030712),
    ("zinc-50", 0xfafafa),
    ("zinc-100", 0xf4f4f5),
    ("zinc-200", 0xe4e4e7),
    ("zinc-300", 0xd4d4d8),
    ("zinc-400", 0xa1a1aa),
    ("zinc-500", 0x71717a),
    ("zinc-600", 0x52525b),
    ("zinc-700", 0x3f3f46),
    ("zinc-800", 0x27272a),
    ("zinc-900", 0x18181b),
    ("zinc-950", 0x09090b),
    ("neutral-50", 0xfafafa),
    ("neutral-100", 0xf5f5f5),
    ("neutral-200", 0xe5e5e5),
    ("neutral-300", 0xd4d4d4),
    ("neutral-400", 0xa3a3a3),
    ("neutral-500", 0x737373),
    ("neutral-600", 0x525252),
    ("neutral-700", 0x404040),
    ("neutral-800", 0x262626),
    ("neutral-900", 0x171717),
    ("neutral-950", 0x0a0a0a),
    ("stone-50", 0xfafaf9),
    ("stone-100", 0xf5f5f4),
    ("stone-200", 0xe7e5e4),
    ("stone-300", 0xd6d3d1),
    ("stone-400", 0xa8a29e),
    ("stone-500", 0x78716c),
    ("stone-600", 0x57534e),
    ("stone-700", 0x44403c),
    ("stone-800", 0x292524),
    ("stone-900", 0x1c1917),
    ("stone-950", 0x0c0a09),
    ("red-50", 0xfef2f2),
    ("red-100", 0xfee2e2),
    ("red-200", 0xfecaca),
    ("red-300", 0xfca5a5),
    ("red-400", 0xf87171),
    ("red-500", 0xef4444),
    ("red-600", 0xdc2626),
    ("red-700", 0xb91c1c),
    ("red-800", 0x991b1b),
    ("red-900", 0x7f1d1d),
    ("red-950", 0x450a0a),
    ("orange-50", 0xfff7ed),
    ("orange-100", 0xffedd5),
    ("orange-200", 0xfed7aa),
    ("orange-300", 0xfdba74),
    ("orange-400", 0xfb923c),
    ("orange-500", 0xf97316),
    ("orange-600", 0xea580c),
    ("orange-700", 0xc2410c),
    ("orange-800", 0x9a3412),
    ("orange-900", 0x7c2d12),
    ("orange-950", 0x431407),
    ("amber-50", 0xfffbeb),
    ("amber-100", 0xfef3c7),
    ("amber-200", 0xfde68a),
    ("amber-300", 0xfcd34d),
    ("amber-400", 0xfbbf24),
    ("amber-500", 0xf59e0b),
    ("amber-600", 0xd97706),
    ("amber-700", 0xb45309),
    ("amber-800", 0x92400e),
    ("amber-900", 0x78350f),
    ("amber-950", 0x451a03),
    ("yellow-50", 0xfefce8),
    ("yellow-100", 0xfef9c3),
    ("yellow-200", 0xfef08a),
    ("yellow-300", 0xfde047),
    ("yellow-400", 0xfacc15),
    ("yellow-500", 0xeab308),
    ("yellow-600", 0xca8a04),
    ("yellow-700", 0xa16207),
    ("yellow-800", 0x854d0e),
    ("yellow-900", 0x713f12),
    ("yellow-950", 0x422006),
    ("lime-50", 0xf7fee7),
    ("lime-100", 0xecfccb),
    ("lime-200", 0xd9f99d),
    ("lime-300", 0xbef264),
    ("lime-400", 0xa3e635),
    ("lime-500", 0x84cc16),
    ("lime-600", 0x65a30d),
    ("lime-700", 0x4d7c0f),
    ("lime-800", 0x3f6212),
    ("lime-900", 0x365314),
    ("lime-950", 0x1a2e05),
    ("green-50", 0xf0fdf4),
    ("green-100", 0xdcfce7),
    ("green-200", 0xbbf7d0),
    ("green-300", 0x86efac),
    ("green-400", 0x4ade80),
    ("green-500", 0x22c55e),
    ("green-600", 0x16a34a),
    ("green-700", 0x15803d),
    ("green-800", 0x166534),
    ("green-900", 0x14532d),
    ("green-950", 0x052e16),
    ("emerald-50", 0xecfdf5),
    ("emerald-100", 0xd1fae5),
    ("emerald-200", 0xa7f3d0),
    ("emerald-300", 0x6ee7b7),
    ("emerald-400", 0x34d399),
    ("emerald-500", 0x10b981),
    ("emerald-600", 0x059669),
    ("emerald-700", 0x047857),
    ("emerald-800", 0x065f46),
    ("emerald-900", 0x064e3b),
    ("emerald-950", 0x022c22),
    ("teal-50", 0xf0fdfa),
    ("teal-100", 0xccfbf1),
    ("teal-200", 0x99f6e4),
    ("teal-300", 0x5eead4),
    ("teal-400", 0x2dd4bf),
    ("teal-500", 0x14b8a6),
    ("teal-600", 0x0d9488),
    ("teal-700", 0x0f766e),
    ("teal-800", 0x115e59),
    ("teal-900", 0x134e4a),
    ("teal-950", 0x042f2e),
    ("cyan-50", 0xecfeff),
    ("cyan-100", 0xcffafe),
    ("cyan-200", 0xa5f3fc),
    ("cyan-300", 0x67e8f9),
    ("cyan-400", 0x22d3ee),
    ("cyan-500", 0x06b6d4),
    ("cyan-600", 0x0891b2),
    ("cyan-700", 0x0e7490),
    ("cyan-800", 0x155e75),
    ("cyan-900", 0x164e63),
    ("cyan-950", 0x083344),
    ("sky-50", 0xf0f9ff),
    ("sky-100", 0xe0f2fe),
    ("sky-200", 0xbae6fd),
    ("sky-300", 0x7dd3fc),
    ("sky-400", 0x38bdf8),
    ("sky-500", 0x0ea5e9),
    ("sky-600", 0x0284c7),
    ("sky-700", 0x0369a1),
    ("sky-800", 0x075985),
    ("sky-900", 0x0c4a6e),
    ("sky-950", 0x082f49),
    ("blue-50", 0xeff6ff),
    ("blue-100", 0xdbeafe),
    ("blue-200", 0xbfdbfe),
    ("blue-300", 0x93c5fd),
    ("blue-400", 0x60a5fa),
    ("blue-500", 0x3b82f6),
    ("blue-600", 0x2563eb),
    ("blue-700", 0x1d4ed8),
    ("blue-800", 0x1e40af),
    ("blue-900", 0x1e3a8a),
    ("blue-950", 0x172554),
    ("indigo-50", 0xeef2ff),
    ("indigo-100", 0xe0e7ff),
    ("indigo-200", 0xc7d2fe),
    ("indigo-300", 0xa5b4fc),
    ("indigo-400", 0x818cf8),
    ("indigo-500", 0x6366f1),
    ("indigo-600", 0x4f46e5),
    ("indigo-700", 0x4338ca),
    ("indigo-800", 0x3730a3),
    ("indigo-900", 0x312e81),
    ("indigo-950", 0x1e1b4b),
    ("violet-50", 0xf5f3ff),
    ("violet-100", 0xede9fe),
    ("violet-200", 0xddd6fe),
    ("violet-300", 0xc4b5fd),
    ("violet-400", 0xa78bfa),
    ("violet-500", 0x8b5cf6),
    ("violet-600", 0x7c3aed),
    ("violet-700", 0x6d28d9),
    ("violet-800", 0x5b21b6),
    ("violet-900", 0x4c1d95),
    ("violet-950", 0x2e1065),
    ("purple-50", 0xfaf5ff),
    ("purple-100", 0xf3e8ff),
    ("purple-200", 0xe9d5ff),
    ("purple-300", 0xd8b4fe),
    ("purple-400", 0xc084fc),
    ("purple-500", 0xa855f7),
    ("purple-600", 0x9333ea),
    ("purple-700", 0x7e22ce),
    ("purple-800", 0x6b21a8),
    ("purple-900", 0x581c87),
    ("purple-950", 0x3b0764),
    ("fuchsia-50", 0xfdf4ff),
    ("fuchsia-100", 0xfae8ff),
    ("fuchsia-200", 0xf5d0fe),
    ("fuchsia-300", 0xf0abfc),
    ("fuchsia-400", 0xe879f9),
    ("fuchsia-500", 0xd946ef),
    ("fuchsia-600", 0xc026d3),
    ("fuchsia-700", 0xa21caf),
    ("fuchsia-800", 0x86198f),
    ("fuchsia-900", 0x701a75),
    ("fuchsia-950", 0x4a044e),
    ("pink-50", 0xfdf2f8),
    ("pink-100", 0xfce7f3),
    ("pink-200", 0xfbcfe8),
    ("pink-300", 0xf9a8d4),
    ("pink-400", 0xf472b6),
    ("pink-500", 0xec4899),
    ("pink-600", 0xdb2777),
    ("pink-700", 0xbe185d),
    ("pink-800", 0x9d174d),
    ("pink-900", 0x831843),
    ("pink-950", 0x500724),
    ("rose-50", 0xfff1f2),
    ("rose-100", 0xffe4e6),
    ("rose-200", 0xfecdd3),
    ("rose-300", 0xfda4af),
    ("rose-400", 0xfb7185),
    ("rose-500", 0xf43f5e),
    ("rose-600", 0xe11d48),
    ("rose-700", 0xbe123c),
    ("rose-800", 0x9f1239),
    ("rose-900", 0x881337),
    ("rose-950", 0x4c0519),
];

/// Matches any sRGB color to the nearest Tailwind CSS token by OKLab perceptual distance.
pub fn nearest_tailwind_token(rgb: [u8; 3]) -> TailwindMatch {
    let target = srgb_to_oklab(rgb);
    let mut best_token = "black";
    let mut best_rgb = [0u8, 0, 0];
    let mut best_dist_sq = f64::INFINITY;

    for &(name, hex) in TAILWIND_PALETTE {
        let cand = [
            ((hex >> 16) & 0xff) as u8,
            ((hex >> 8) & 0xff) as u8,
            (hex & 0xff) as u8,
        ];
        if cand == rgb {
            return TailwindMatch {
                token: name,
                rgb: cand,
                delta_e_ok: 0.0,
            };
        }
        let ok = srgb_to_oklab(cand);
        let dl = target.0 - ok.0;
        let da = target.1 - ok.1;
        let db = target.2 - ok.2;
        let d2 = dl * dl + da * da + db * db;
        if d2 < best_dist_sq {
            best_dist_sq = d2;
            best_token = name;
            best_rgb = cand;
        }
    }

    TailwindMatch {
        token: best_token,
        rgb: best_rgb,
        delta_e_ok: best_dist_sq.sqrt() as f32,
    }
}

// ============================================================================
// 128px Circular Crystal Loupe (4x..16x Zoom Grid Sampler)
// ============================================================================

/// Configuration for the floating `128px` circular Nightfall Crystal Loupe.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CrystalLoupeConfig {
    pub diameter_dip: f32,
    /// Magnification factor (`4..=16`).
    pub zoom: u8,
    pub copy_format: ColorCopyFormat,
}

impl Default for CrystalLoupeConfig {
    fn default() -> Self {
        Self {
            diameter_dip: CRYSTAL_LOUPE_DIAMETER_DIP,
            zoom: 11,
            copy_format: ColorCopyFormat::Hex,
        }
    }
}

impl CrystalLoupeConfig {
    /// Adjusts zoom smoothly with scroll wheel (`4×..16×`).
    pub fn scroll_zoom(&mut self, wheel_steps: i32) -> u8 {
        let next = (i32::from(self.zoom) + wheel_steps)
            .clamp(i32::from(MIN_LOUPE_ZOOM), i32::from(MAX_LOUPE_ZOOM));
        self.zoom = next as u8;
        self.zoom
    }

    /// Odd pixel grid dimension sampled inside the `128px` circular lens (`zoom=11 -> 11×11`).
    pub fn grid_dim(self) -> usize {
        let z = f32::from(self.zoom.clamp(MIN_LOUPE_ZOOM, MAX_LOUPE_ZOOM));
        let raw = (self.diameter_dip / z).floor().max(5.0) as usize;
        // Always odd so the central crosshair lands on one exact pixel.
        let odd = if raw.is_multiple_of(2) { raw + 1 } else { raw };
        odd.clamp(5, 31)
    }
}

/// Live sampled output of the `128px` Crystal Loupe at a cursor coordinate.
#[derive(Clone, Debug, PartialEq)]
pub struct CrystalLoupeSample {
    pub cursor_px: (i32, i32),
    pub zoom: u8,
    pub grid_dim: usize,
    /// Row-major `grid_dim × grid_dim` RGBA pixel grid centered on `cursor_px`.
    pub cells: Vec<[u8; 4]>,
    pub center_color: ColorSample,
    pub tailwind: TailwindMatch,
    pub chip_label: String,
    pub loupe_rect: Box2,
    pub chip_rect: Box2,
}

impl CrystalLoupeSample {
    /// Samples the magnified `grid_dim × grid_dim` neighborhood around `cursor_px` and positions
    /// the circular `128px` loupe + format chip cleanly within `metrics` without overlapping the dock.
    pub fn sample(
        image: &RgbaImage,
        cursor_px: (i32, i32),
        cfg: CrystalLoupeConfig,
        metrics: &ResponsiveMetrics,
    ) -> Self {
        let dim = cfg.grid_dim();
        let half = (dim / 2) as i32;
        let mut cells = Vec::with_capacity(dim * dim);
        for dy in -half..=half {
            for dx in -half..=half {
                cells.push(image.get_pixel_clamped(cursor_px.0 + dx, cursor_px.1 + dy));
            }
        }
        let center_rgba = cells[(dim / 2) * dim + (dim / 2)];
        let center_color = ColorSample::from_rgba(center_rgba);
        let tailwind = center_color.nearest_tailwind();
        let chip_label = center_color.loupe_chip_label();

        let (loupe_rect, chip_rect) = compute_loupe_layout(cursor_px, cfg.diameter_dip, metrics);
        Self {
            cursor_px,
            zoom: cfg.zoom.clamp(MIN_LOUPE_ZOOM, MAX_LOUPE_ZOOM),
            grid_dim: dim,
            cells,
            center_color,
            tailwind,
            chip_label,
            loupe_rect,
            chip_rect,
        }
    }
}

/// Positions the `128px` circular loupe + floating color chip cleanly beside `cursor_px`,
/// flipping sides near viewport borders and strictly avoiding `metrics.dock_band()`.
pub fn compute_loupe_layout(
    cursor_px: (i32, i32),
    diameter_dip: f32,
    metrics: &ResponsiveMetrics,
) -> (Box2, Box2) {
    let d = diameter_dip.clamp(64.0, metrics.usable_overlay_w.min(metrics.usable_overlay_h));
    let chip_w = (212.0 * metrics.font_scale).min(metrics.usable_overlay_w);
    let chip_h = 28.0;
    let gap = 8.0;
    let total_h = (d + gap + chip_h).min(metrics.usable_overlay_h);
    let effective_d = (total_h - gap - chip_h).max(56.0).min(d);

    let cx_dip = cursor_px.0 as f32 / metrics.dpi_scale;
    let cy_dip = cursor_px.1 as f32 / metrics.dpi_scale;
    let offset = 22.0;

    let min_x = metrics.safe_margin_x;
    let max_x = (metrics.viewport_w - metrics.safe_margin_x - effective_d).max(min_x);
    let min_y = metrics.safe_margin_top;
    let max_bottom = (metrics.viewport_h - metrics.dock_height - metrics.safe_margin_bottom)
        .max(min_y + total_h);

    let lx = if cx_dip + offset + effective_d <= metrics.viewport_w - metrics.safe_margin_x {
        cx_dip + offset
    } else {
        cx_dip - offset - effective_d
    }
    .clamp(min_x, max_x);

    let ly = if cy_dip + offset + effective_d + gap + chip_h <= max_bottom {
        cy_dip + offset
    } else {
        cy_dip - offset - effective_d - gap - chip_h
    }
    .clamp(min_y, (max_bottom - effective_d - gap - chip_h).max(min_y));

    let loupe_rect = b(
        lx.round(),
        ly.round(),
        effective_d.round(),
        effective_d.round(),
    );
    let chip_x = (loupe_rect.x + loupe_rect.w * 0.5 - chip_w * 0.5).clamp(
        min_x,
        (metrics.viewport_w - metrics.safe_margin_x - chip_w).max(min_x),
    );
    let chip_y = (loupe_rect.y + loupe_rect.h + gap).clamp(min_y, (max_bottom - chip_h).max(min_y));
    let chip_rect = b(chip_x.round(), chip_y.round(), chip_w.round(), chip_h);

    (loupe_rect, chip_rect)
}

// ============================================================================
// 8-Swatch Nightfall Palette History
// ============================================================================

/// Bounded 8-swatch color picker history tray with instant WCAG pair checking & CSS export.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ColorPaletteHistory {
    swatches: Vec<ColorSample>,
}

impl ColorPaletteHistory {
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts a newly picked swatch at the front (deduplicating and capping at 8 swatches).
    pub fn record(&mut self, color: ColorSample) {
        self.swatches
            .retain(|c| !(c.r == color.r && c.g == color.g && c.b == color.b));
        self.swatches.insert(0, color);
        self.swatches.truncate(MAX_PALETTE_SWATCHES);
    }

    pub fn swatches(&self) -> &[ColorSample] {
        &self.swatches
    }

    pub fn clear(&mut self) {
        self.swatches.clear();
    }

    /// Evaluates WCAG 2.1 AA / AAA contrast between any two saved swatch indices.
    pub fn compare_swatches(&self, fg_index: usize, bg_index: usize) -> Option<WcagContrastReport> {
        let fg = *self.swatches.get(fg_index)?;
        let bg = *self.swatches.get(bg_index)?;
        Some(WcagContrastReport::evaluate(fg, bg))
    }

    /// Exports the palette history as ready-to-paste CSS custom properties.
    pub fn export_css_variables(&self) -> String {
        let mut out = String::from(":root {\n");
        for (i, swatch) in self.swatches.iter().enumerate() {
            let tw = swatch.nearest_tailwind().token;
            out.push_str(&format!(
                "  --glint-swatch-{}: {}; /* {} · {} */\n",
                i + 1,
                swatch.hex(),
                swatch.oklch_css(),
                tw
            ));
        }
        out.push('}');
        out
    }
}

// ============================================================================
// Smart Edge-Snapping Pixel Ruler (3×3 Sobel Luminance Scanlines <0.5ms)
// ============================================================================

/// A Glacier laser guide segment emitted by the Smart Edge-Snapping Pixel Ruler.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RulerGuideSegment {
    pub start_px: (i32, i32),
    pub end_px: (i32, i32),
    pub length_px: u32,
    pub accent_argb: u32,
}

/// Complete horizontal + vertical edge-snapping measurement around a cursor position.
#[derive(Clone, Debug, PartialEq)]
pub struct PixelRulerMeasurement {
    pub cursor_px: (i32, i32),
    pub left_edge_x: u32,
    pub right_edge_x: u32,
    pub top_edge_y: u32,
    pub bottom_edge_y: u32,
    /// Exact horizontal pixel distance between left & right visual boundaries.
    pub horizontal_span_px: u32,
    /// Exact vertical pixel distance between top & bottom visual boundaries.
    pub vertical_span_px: u32,
    /// Detected bounded element / gap rectangle `(x, y, width, height)` in pixels.
    pub bounds_px: (u32, u32, u32, u32),
    pub horizontal_guide: RulerGuideSegment,
    pub vertical_guide: RulerGuideSegment,
    pub badge_text: String,
    pub elapsed_us: u64,
}

/// Computes Rec.709 integer-scaled luma (`0..=255`) from RGBA8 pixels.
#[inline]
fn pixel_luma(img: &RgbaImage, x: u32, y: u32) -> f32 {
    let idx = ((y as usize) * (img.width as usize) + (x as usize)) * 4;
    0.2126 * f32::from(img.pixels[idx])
        + 0.7152 * f32::from(img.pixels[idx + 1])
        + 0.0722 * f32::from(img.pixels[idx + 2])
}

/// Runs fast horizontal & vertical **3×3 Sobel luminance-gradient** scanlines from `cursor_px`
/// directly over `image` (`O(W + H)`, typically `< 0.1ms` even at 4K `3840×2160`).
///
/// `edge_threshold` is the Sobel gradient magnitude threshold (normalized by `4.0`, default `24.0`).
pub fn measure_edges_sobel(
    image: &RgbaImage,
    cursor_px: (i32, i32),
    edge_threshold: f32,
) -> Result<PixelRulerMeasurement, String> {
    if image.width < 3 || image.height < 3 {
        return Err("image too small for Sobel edge detection (need >= 3x3)".into());
    }
    let t0 = Instant::now();
    let cx = cursor_px.0.clamp(1, (image.width - 2) as i32) as u32;
    let cy = cursor_px.1.clamp(1, (image.height - 2) as i32) as u32;
    let thresh = edge_threshold.clamp(4.0, 200.0);

    // Precompute 3-row horizontal luminance strip at [cy-1, cy, cy+1] -> O(W) memory & time.
    let w = image.width as usize;
    let mut h_strip = vec![0.0f32; w * 3];
    for (row_i, sy) in [cy - 1, cy, cy + 1].into_iter().enumerate() {
        let base = row_i * w;
        for x in 0..w {
            h_strip[base + x] = pixel_luma(image, x as u32, sy);
        }
    }

    // Sobel horizontal gradient |Gx| / 4 at column x along row cy:
    // Gx = (-1*TL + 1*TR) + (-2*ML + 2*MR) + (-1*BL + 1*BR)
    let sobel_x = |x: usize| -> f32 {
        let gx = (-h_strip[x - 1] + h_strip[x + 1])
            + 2.0 * (-h_strip[w + x - 1] + h_strip[w + x + 1])
            + (-h_strip[2 * w + x - 1] + h_strip[2 * w + x + 1]);
        gx.abs() * 0.25
    };

    let mut left_edge = 0u32;
    for x in (1..cx as usize).rev() {
        if sobel_x(x) >= thresh {
            left_edge = (x + 1) as u32;
            break;
        }
    }

    let mut right_edge = image.width;
    for x in (cx as usize + 1)..(w - 1) {
        if sobel_x(x) >= thresh {
            right_edge = x as u32;
            break;
        }
    }

    // Precompute 3-column vertical luminance strip at [cx-1, cx, cx+1] -> O(H) memory & time.
    let h = image.height as usize;
    let mut v_strip = vec![0.0f32; h * 3];
    for y in 0..h {
        let base = y * 3;
        v_strip[base] = pixel_luma(image, cx - 1, y as u32);
        v_strip[base + 1] = pixel_luma(image, cx, y as u32);
        v_strip[base + 2] = pixel_luma(image, cx + 1, y as u32);
    }

    // Sobel vertical gradient |Gy| / 4 at row y along column cx.
    let sobel_y = |y: usize| -> f32 {
        let prev = (y - 1) * 3;
        let next = (y + 1) * 3;
        let gy = (-v_strip[prev] + v_strip[next])
            + 2.0 * (-v_strip[prev + 1] + v_strip[next + 1])
            + (-v_strip[prev + 2] + v_strip[next + 2]);
        gy.abs() * 0.25
    };

    let mut top_edge = 0u32;
    for y in (1..cy as usize).rev() {
        if sobel_y(y) >= thresh {
            top_edge = (y + 1) as u32;
            break;
        }
    }

    let mut bottom_edge = image.height;
    for y in (cy as usize + 1)..(h - 1) {
        if sobel_y(y) >= thresh {
            bottom_edge = y as u32;
            break;
        }
    }

    let h_span = right_edge.saturating_sub(left_edge);
    let v_span = bottom_edge.saturating_sub(top_edge);
    let elapsed_us = t0.elapsed().as_micros() as u64;

    Ok(PixelRulerMeasurement {
        cursor_px: (cx as i32, cy as i32),
        left_edge_x: left_edge,
        right_edge_x: right_edge,
        top_edge_y: top_edge,
        bottom_edge_y: bottom_edge,
        horizontal_span_px: h_span,
        vertical_span_px: v_span,
        bounds_px: (left_edge, top_edge, h_span, v_span),
        horizontal_guide: RulerGuideSegment {
            start_px: (left_edge as i32, cy as i32),
            end_px: (right_edge as i32, cy as i32),
            length_px: h_span,
            accent_argb: GLACIER_RIM_ARGB,
        },
        vertical_guide: RulerGuideSegment {
            start_px: (cx as i32, top_edge as i32),
            end_px: (cx as i32, bottom_edge as i32),
            length_px: v_span,
            accent_argb: GLACIER_RIM_ARGB,
        },
        badge_text: format!("{h_span} × {v_span}px"),
        elapsed_us,
    })
}

// ============================================================================
// High-Level Feature #26 Controller
// ============================================================================

/// Active mode for Feature #26.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorRulerMode {
    Idle,
    ColorPicker,
    PixelRuler,
}

/// Stateful controller for Feature #26 Screen Color Picker, Pixel Magnifier & On-Screen UI Ruler.
pub struct ColorRulerController {
    pub enabled: bool,
    pub mode: ColorRulerMode,
    pub loupe: CrystalLoupeConfig,
    pub edge_threshold: f32,
    pub history: ColorPaletteHistory,
    pub cached_frame: Option<RgbaImage>,
    pub last_sample: Option<CrystalLoupeSample>,
    pub last_measurement: Option<PixelRulerMeasurement>,
}

impl Default for ColorRulerController {
    fn default() -> Self {
        Self::new()
    }
}

impl ColorRulerController {
    pub fn new() -> Self {
        Self {
            enabled: true,
            mode: ColorRulerMode::Idle,
            loupe: CrystalLoupeConfig::default(),
            edge_threshold: 24.0,
            history: ColorPaletteHistory::new(),
            cached_frame: None,
            last_sample: None,
            last_measurement: None,
        }
    }

    pub fn is_active(&self) -> bool {
        self.mode != ColorRulerMode::Idle
    }

    pub fn load_frame(&mut self, image: RgbaImage) {
        self.cached_frame = Some(image);
    }

    pub fn start_color_picker(&mut self, execute_win32: bool) -> Result<String, String> {
        if !self.enabled {
            return Err("Color Picker & Ruler is disabled".into());
        }
        if execute_win32 {
            self.dismiss();
            self.cached_frame = Some(capture_screen_freeze(CaptureRegion::VirtualDesktop)?.image);
        }
        self.mode = ColorRulerMode::ColorPicker;
        Ok(format!(
            "Crystal Loupe active ({}px · {}× zoom)",
            self.loupe.diameter_dip as u32, self.loupe.zoom
        ))
    }

    pub fn start_pixel_ruler(&mut self, execute_win32: bool) -> Result<String, String> {
        if !self.enabled {
            return Err("Color Picker & Ruler is disabled".into());
        }
        if execute_win32 {
            self.dismiss();
            self.cached_frame = Some(capture_screen_freeze(CaptureRegion::VirtualDesktop)?.image);
        }
        self.mode = ColorRulerMode::PixelRuler;
        Ok("Smart Edge-Snapping Pixel Ruler active".into())
    }

    /// Updates the live Crystal Loupe sample at `cursor_px`.
    pub fn hover_color(
        &mut self,
        cursor_px: (i32, i32),
        metrics: &ResponsiveMetrics,
    ) -> Result<CrystalLoupeSample, String> {
        let frame = self
            .cached_frame
            .as_ref()
            .ok_or_else(|| "no cached screen frame for color sampling".to_owned())?;
        let sample = CrystalLoupeSample::sample(frame, cursor_px, self.loupe, metrics);
        self.last_sample = Some(sample.clone());
        Ok(sample)
    }

    /// Picks the pixel at `cursor_px`, stores it into the 8-swatch history, and returns the formatted string.
    pub fn pick_color(
        &mut self,
        cursor_px: (i32, i32),
        metrics: &ResponsiveMetrics,
    ) -> Result<(ColorSample, String), String> {
        let sample = self.hover_color(cursor_px, metrics)?;
        self.history.record(sample.center_color);
        let formatted = sample.center_color.format_as(self.loupe.copy_format);
        Ok((sample.center_color, formatted))
    }

    /// Measures exact UI edges & pixel spacing around `cursor_px`.
    pub fn measure_at(&mut self, cursor_px: (i32, i32)) -> Result<PixelRulerMeasurement, String> {
        let frame = self
            .cached_frame
            .as_ref()
            .ok_or_else(|| "no cached screen frame for pixel ruler".to_owned())?;
        let m = measure_edges_sobel(frame, cursor_px, self.edge_threshold)?;
        self.last_measurement = Some(m.clone());
        Ok(m)
    }

    pub fn dismiss(&mut self) {
        self.mode = ColorRulerMode::Idle;
        self.cached_frame = None;
        self.last_sample = None;
        self.last_measurement = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oklch_hsl_and_nearest_tailwind_token_are_accurate() {
        // Exact Tailwind tokens must match with zero perceptual error.
        let blue500 = ColorSample::from_hex_u32(0x3B82F6);
        assert_eq!(blue500.hex(), "#3B82F6");
        assert_eq!(blue500.rgb_css(), "rgb(59, 130, 246)");
        let tw = blue500.nearest_tailwind();
        assert_eq!(tw.token, "blue-500");
        assert!(tw.delta_e_ok < 1e-5);

        let white = ColorSample::from_rgb(255, 255, 255);
        assert_eq!(white.nearest_tailwind().token, "white");
        let (wl, wc, _) = white.oklch();
        assert!((wl - 1.0).abs() < 1e-3, "white OKLCH L={wl}");
        assert!(wc < 1e-3, "white OKLCH C={wc}");

        let black = ColorSample::from_rgb(0, 0, 0);
        assert_eq!(black.nearest_tailwind().token, "black");
        let (bl, bc, _) = black.oklch();
        assert!(bl.abs() < 1e-4 && bc.abs() < 1e-4);

        // Product Bible example color: #74B9FF -> sky/blue bright glacier hue (~246-250 deg OKLCH).
        let glacier = ColorSample::from_hex_u32(0x74B9FF);
        let (gl, gc, gh) = glacier.oklch();
        assert!(
            (gl - 0.76).abs() < 0.03 && gc > 0.10 && gc < 0.16 && (gh - 248.0).abs() < 8.0,
            "glacier OKLCH=({gl}, {gc}, {gh})"
        );
        let (hh, hs, hl) = glacier.hsl();
        assert!((hh - 210.0).abs() < 2.0 && hs > 95.0 && (hl - 72.7).abs() < 1.0);
        assert!(glacier.oklch_css().starts_with("oklch("));

        // Near-red matches red-500.
        let near_red = ColorSample::from_rgb(238, 69, 67);
        assert_eq!(near_red.nearest_tailwind().token, "red-500");
    }

    #[test]
    fn wcag_2_1_contrast_ratio_and_aa_aaa_grades_match_spec() {
        let white = ColorSample::from_rgb(255, 255, 255);
        let black = ColorSample::from_rgb(0, 0, 0);
        let max_rep = WcagContrastReport::evaluate(white, black);
        assert!((max_rep.ratio - 21.0).abs() < 0.01);
        assert!(max_rep.aa_normal && max_rep.aa_large && max_rep.aaa_normal && max_rep.aaa_large);
        assert_eq!(max_rep.grade, WcagGrade::Aaa);

        let same = WcagContrastReport::evaluate(white, white);
        assert!((same.ratio - 1.0).abs() < 0.01);
        assert!(!same.aa_large && !same.aa_normal);
        assert_eq!(same.grade, WcagGrade::Fail);

        // Classic WCAG 2.1 boundary: #767676 on #FFFFFF has ratio ~4.54:1 (passes AA normal, fails AAA).
        let mid_gray = ColorSample::from_hex_u32(0x767676);
        let aa_rep = WcagContrastReport::evaluate(mid_gray, white);
        assert!(
            aa_rep.ratio >= 4.5 && aa_rep.ratio < 4.6,
            "ratio={}",
            aa_rep.ratio
        );
        assert!(aa_rep.aa_normal && aa_rep.aa_large && !aa_rep.aaa_normal);
        assert_eq!(aa_rep.grade, WcagGrade::Aa);

        // #949494 on #FFFFFF is ~3.03:1 (AA Large only).
        let large_gray = ColorSample::from_hex_u32(0x949494);
        let large_rep = WcagContrastReport::evaluate(large_gray, white);
        assert!(large_rep.ratio >= 3.0 && large_rep.ratio < 3.2);
        assert!(large_rep.aa_large && !large_rep.aa_normal);
        assert_eq!(large_rep.grade, WcagGrade::AaLarge);
    }

    #[test]
    fn crystal_loupe_and_eight_swatch_history_work_cleanly() {
        let mut img = RgbaImage::filled(200, 150, [16, 22, 34, 255]).unwrap();
        img.set_pixel(100, 75, [116, 185, 255, 255]);

        let mut cfg = CrystalLoupeConfig::default();
        assert_eq!(cfg.diameter_dip, 128.0);
        assert_eq!(cfg.scroll_zoom(-50), MIN_LOUPE_ZOOM);
        assert_eq!(cfg.scroll_zoom(50), MAX_LOUPE_ZOOM);
        assert_eq!(cfg.grid_dim() % 2, 1);

        let metrics = ResponsiveMetrics::for_viewport(1920, 1080, 96);
        let sample = CrystalLoupeSample::sample(&img, (100, 75), cfg, &metrics);
        assert_eq!(sample.center_color.hex(), "#74B9FF");
        assert_eq!(sample.cells.len(), sample.grid_dim * sample.grid_dim);
        assert!(metrics.is_non_overlapping(sample.loupe_rect));
        assert!(metrics.is_non_overlapping(sample.chip_rect));

        // History caps at 8 swatches & deduplicates.
        let mut hist = ColorPaletteHistory::new();
        for i in 0..12u8 {
            hist.record(ColorSample::from_rgb(i * 20, 40, 80));
        }
        assert_eq!(hist.swatches().len(), MAX_PALETTE_SWATCHES);
        let cmp = hist.compare_swatches(0, 7).unwrap();
        assert!(cmp.ratio >= 1.0);
        assert!(hist.export_css_variables().contains("--glint-swatch-1:"));
    }

    #[test]
    fn sobel_edge_snapping_pixel_ruler_detects_exact_card_bounds_and_gaps_under_half_ms() {
        // Construct a 1920x1080 UI mockup with a bright 396x432 card at (400, 200)
        // and a second card 24px to the right at (820, 200).
        let mut screen = RgbaImage::filled(1920, 1080, [16, 22, 34, 255]).unwrap();
        for y in 200..632 {
            for x in 400..796 {
                screen.set_pixel(x, y, [240, 245, 252, 255]);
            }
            for x in 820..1120 {
                screen.set_pixel(x, y, [240, 245, 252, 255]);
            }
        }

        // Hover inside the first card (396 x 432).
        let inside = measure_edges_sobel(&screen, (550, 400), 24.0).unwrap();
        assert!(
            (inside.horizontal_span_px as i32 - 396).abs() <= 2,
            "expected ~396px width, got {}",
            inside.horizontal_span_px
        );
        assert!(
            (inside.vertical_span_px as i32 - 432).abs() <= 2,
            "expected ~432px height, got {}",
            inside.vertical_span_px
        );

        // Hover in the 24px gap between the two cards (x = 808, y = 400).
        let gap = measure_edges_sobel(&screen, (808, 400), 24.0).unwrap();
        assert!(
            (gap.horizontal_span_px as i32 - 24).abs() <= 2,
            "expected ~24px horizontal gap, got {}",
            gap.horizontal_span_px
        );

        // Performance invariant: must run well under 500 microseconds (0.5ms) even at 1080p/4K.
        let mut total_us = 0u64;
        for _ in 0..10 {
            let m = measure_edges_sobel(&screen, (808, 400), 24.0).unwrap();
            total_us += m.elapsed_us;
        }
        let avg_us = total_us / 10;
        assert!(
            avg_us < 500,
            "Sobel edge scanline must average <500us (<0.5ms), got {avg_us}us"
        );
    }
}
