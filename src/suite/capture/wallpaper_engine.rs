//! Feature #40: Ambient Wallpaper Reactive Engine & Dynamic Solar Day/Night Wallpapers.
//!
//! Native Rust + Win32 implementation providing:
//! - Real Win32 `IDesktopWallpaper` reader/setter (`GetWallpaper`, `SetWallpaper`,
//!   per-monitor enumeration, background color) with clean `CoTaskMemFree` hygiene.
//! - Fast downsampled **Median-Cut** dominant palette extractor (`<8ms`, even on 4K wallpapers)
//!   producing tasteful, ultra-low-saturation harmonious accent tints fed directly into
//!   [`crate::theme_studio::ThemeTokens::with_wallpaper_tint`].
//! - Astronomical **Solar Elevation Calculator** (`Dawn`, `Noon`, `GoldenHour`, `Twilight`,
//!   `Midnight`) driving smooth crossfades across 3 curated bundled solar packs (`Nightfall`,
//!   `Alpine`, `Horizon`) and auto-syncing Material Studio (`FrostedFrost` day <->
//!   `NightfallObsidian` night).

use crate::{
    paint::Box2,
    suite::capture::capture_studio::{decode_image_file_wic, encode_png_wic, ComGuard, RgbaImage},
    theme_studio::{MaterialFamily, ResponsiveMetrics, ThemeTokens},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    f64::consts::PI,
    fs,
    path::{Path, PathBuf},
    time::Instant,
};
use windows::{
    core::{HSTRING, PCWSTR},
    Win32::{
        System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL},
        UI::Shell::{DesktopWallpaper, IDesktopWallpaper},
    },
};

/// Maximum downsample edge for `<8ms` median-cut wallpaper palette extraction.
const PALETTE_SAMPLE_GRID: u32 = 64;

// ============================================================================
// Real Win32 IDesktopWallpaper Reader / Setter
// ============================================================================

/// Per-monitor wallpaper metadata returned by Win32 `IDesktopWallpaper`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorWallpaper {
    pub monitor_id: String,
    pub wallpaper_path: PathBuf,
    pub rect: (i32, i32, i32, i32),
}

/// Abstract desktop wallpaper backend (production Win32 `IDesktopWallpaper` or headless mock).
pub trait WallpaperBackend {
    fn get_wallpaper(&self, monitor_id: Option<&str>) -> Result<PathBuf, String>;
    fn set_wallpaper(&mut self, monitor_id: Option<&str>, path: &Path) -> Result<(), String>;
    fn enumerate_monitors(&self) -> Result<Vec<MonitorWallpaper>, String>;
}

/// Production Win32 `IDesktopWallpaper` COM backend.
#[derive(Clone, Copy, Debug, Default)]
pub struct Win32DesktopWallpaper;

impl Win32DesktopWallpaper {
    pub fn read_current_wallpaper(monitor_id: Option<&str>) -> Result<PathBuf, String> {
        let _com = ComGuard::init()?;
        unsafe {
            let desktop: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)
                .map_err(|e| format!("IDesktopWallpaper CoCreateInstance failed: {e}"))?;
            let mon_hstr = monitor_id.map(HSTRING::from);
            let mon_pcwstr = mon_hstr
                .as_ref()
                .map_or(PCWSTR::null(), |h| PCWSTR(h.as_ptr()));
            let raw_pwstr = desktop
                .GetWallpaper(mon_pcwstr)
                .map_err(|e| format!("IDesktopWallpaper::GetWallpaper failed: {e}"))?;
            let path_str = raw_pwstr.to_string().unwrap_or_default();
            CoTaskMemFree(Some(raw_pwstr.0.cast()));
            if path_str.is_empty() {
                return Err("desktop wallpaper path is empty (solid color or slideshow)".into());
            }
            Ok(PathBuf::from(path_str))
        }
    }

    pub fn apply_wallpaper(monitor_id: Option<&str>, path: &Path) -> Result<(), String> {
        if !path.exists() {
            return Err(format!("wallpaper file does not exist: {}", path.display()));
        }
        let _com = ComGuard::init()?;
        unsafe {
            let desktop: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)
                .map_err(|e| format!("IDesktopWallpaper CoCreateInstance failed: {e}"))?;
            let mon_hstr = monitor_id.map(HSTRING::from);
            let mon_pcwstr = mon_hstr
                .as_ref()
                .map_or(PCWSTR::null(), |h| PCWSTR(h.as_ptr()));
            let wall_hstr = HSTRING::from(path.as_os_str());
            desktop
                .SetWallpaper(mon_pcwstr, &wall_hstr)
                .map_err(|e| format!("IDesktopWallpaper::SetWallpaper failed: {e}"))
        }
    }

    pub fn list_monitors() -> Result<Vec<MonitorWallpaper>, String> {
        let _com = ComGuard::init()?;
        unsafe {
            let desktop: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)
                .map_err(|e| format!("IDesktopWallpaper CoCreateInstance failed: {e}"))?;
            let count = desktop
                .GetMonitorDevicePathCount()
                .map_err(|e| format!("GetMonitorDevicePathCount failed: {e}"))?;
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count {
                let Ok(mon_pwstr) = desktop.GetMonitorDevicePathAt(i) else {
                    continue;
                };
                let monitor_id = mon_pwstr.to_string().unwrap_or_default();
                let wall_path = match desktop.GetWallpaper(PCWSTR(mon_pwstr.0)) {
                    Ok(wp) => {
                        let s = wp.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(wp.0.cast()));
                        PathBuf::from(s)
                    }
                    Err(_) => PathBuf::new(),
                };
                let rect = match desktop.GetMonitorRECT(PCWSTR(mon_pwstr.0)) {
                    Ok(r) => (r.left, r.top, r.right, r.bottom),
                    Err(_) => (0, 0, 0, 0),
                };
                CoTaskMemFree(Some(mon_pwstr.0.cast()));
                out.push(MonitorWallpaper {
                    monitor_id,
                    wallpaper_path: wall_path,
                    rect,
                });
            }
            Ok(out)
        }
    }

    pub fn get_background_color() -> Result<u32, String> {
        let _com = ComGuard::init()?;
        unsafe {
            let desktop: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)
                .map_err(|e| format!("IDesktopWallpaper CoCreateInstance failed: {e}"))?;
            let colorref = desktop
                .GetBackgroundColor()
                .map_err(|e| format!("GetBackgroundColor failed: {e}"))?;
            // COLORREF is 0x00BBGGRR -> convert to 0x00RRGGBB.
            let r = colorref.0 & 0xff;
            let g = (colorref.0 >> 8) & 0xff;
            let b = (colorref.0 >> 16) & 0xff;
            Ok((r << 16) | (g << 8) | b)
        }
    }
}

impl WallpaperBackend for Win32DesktopWallpaper {
    fn get_wallpaper(&self, monitor_id: Option<&str>) -> Result<PathBuf, String> {
        Self::read_current_wallpaper(monitor_id)
    }

    fn set_wallpaper(&mut self, monitor_id: Option<&str>, path: &Path) -> Result<(), String> {
        Self::apply_wallpaper(monitor_id, path)
    }

    fn enumerate_monitors(&self) -> Result<Vec<MonitorWallpaper>, String> {
        Self::list_monitors()
    }
}

/// Deterministic in-memory wallpaper backend for headless unit tests & simulation.
#[derive(Clone, Debug, Default)]
pub struct MemoryWallpaperBackend {
    pub default_path: Option<PathBuf>,
    pub per_monitor: BTreeMap<String, PathBuf>,
    pub set_history: Vec<(Option<String>, PathBuf)>,
}

impl WallpaperBackend for MemoryWallpaperBackend {
    fn get_wallpaper(&self, monitor_id: Option<&str>) -> Result<PathBuf, String> {
        if let Some(id) = monitor_id {
            if let Some(p) = self.per_monitor.get(id) {
                return Ok(p.clone());
            }
        }
        self.default_path
            .clone()
            .ok_or_else(|| "no wallpaper configured in memory backend".into())
    }

    fn set_wallpaper(&mut self, monitor_id: Option<&str>, path: &Path) -> Result<(), String> {
        let owned = path.to_path_buf();
        match monitor_id {
            Some(id) => {
                self.per_monitor.insert(id.to_owned(), owned.clone());
            }
            None => {
                self.default_path = Some(owned.clone());
            }
        }
        self.set_history
            .push((monitor_id.map(str::to_owned), owned));
        Ok(())
    }

    fn enumerate_monitors(&self) -> Result<Vec<MonitorWallpaper>, String> {
        Ok(self
            .per_monitor
            .iter()
            .map(|(id, p)| MonitorWallpaper {
                monitor_id: id.clone(),
                wallpaper_path: p.clone(),
                rect: (0, 0, 1920, 1080),
            })
            .collect())
    }
}

// ============================================================================
// Fast Downsampled Median-Cut Dominant Palette Extractor (<8ms)
// ============================================================================

/// Single dominant color cluster produced by median-cut quantization.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PaletteSwatch {
    pub rgb: [u8; 3],
    pub hex_u32: u32,
    pub weight: f32,
}

/// Extracted ambient wallpaper palette and harmonious Glint theme tint.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WallpaperPalette {
    pub dominant_rgb: u32,
    pub raw_accent_rgb: u32,
    /// Tasteful low-saturation harmonious accent fed into `ThemeTokens::with_wallpaper_tint`.
    pub harmonized_accent_rgb: u32,
    pub swatches: Vec<PaletteSwatch>,
    pub average_luminance: f32,
    pub extraction_ms: f32,
}

impl WallpaperPalette {
    /// Applies this wallpaper's harmonized accent tint onto `base` via `ThemeTokens::with_wallpaper_tint`.
    pub fn apply_to_theme(&self, base: ThemeTokens, strength: f32) -> ThemeTokens {
        let accent = harmonize_accent_for_theme(self.raw_accent_rgb, base.palette.is_light);
        base.with_wallpaper_tint(accent, strength)
    }
}

/// Extracts a dominant color palette from `image` using stride-downsampled **Median-Cut**
/// quantization (`<= 64×64` sample grid -> `< 1ms` typical, guaranteed `< 8ms` even on 4K).
pub fn extract_wallpaper_palette(image: &RgbaImage, cluster_count: usize) -> WallpaperPalette {
    let t0 = Instant::now();
    let k = cluster_count.clamp(1, 16);

    let step_x = (image.width / PALETTE_SAMPLE_GRID).max(1) as usize;
    let step_y = (image.height / PALETTE_SAMPLE_GRID).max(1) as usize;
    let mut samples: Vec<[u8; 3]> = Vec::with_capacity(
        ((image.width as usize / step_x) + 1) * ((image.height as usize / step_y) + 1),
    );

    let mut luma_sum = 0.0f64;
    let w = image.width as usize;
    let mut y = 0usize;
    while y < image.height as usize {
        let row_off = y * w * 4;
        let mut x = 0usize;
        while x < w {
            let i = row_off + x * 4;
            let r = image.pixels[i];
            let g = image.pixels[i + 1];
            let b = image.pixels[i + 2];
            samples.push([r, g, b]);
            luma_sum +=
                (0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b)) / 255.0;
            x += step_x;
        }
        y += step_y;
    }

    if samples.is_empty() {
        return WallpaperPalette {
            dominant_rgb: 0x101622,
            raw_accent_rgb: 0xa7ccff,
            harmonized_accent_rgb: 0xa7ccff,
            swatches: Vec::new(),
            average_luminance: 0.1,
            extraction_ms: t0.elapsed().as_secs_f32() * 1000.0,
        };
    }

    let total_samples = samples.len() as f32;
    let avg_luma = (luma_sum / samples.len() as f64) as f32;

    // Recursive median-cut partitioning.
    let mut buckets: Vec<Vec<[u8; 3]>> = vec![samples];
    while buckets.len() < k {
        // Choose bucket with largest (channel_range * sqrt(len)) so populous vivid clusters split cleanly.
        let mut best_idx = None;
        let mut best_score = 0.0f64;
        let mut best_channel = 0usize;

        for (idx, bucket) in buckets.iter().enumerate() {
            if bucket.len() < 2 {
                continue;
            }
            let (ch, range) = widest_channel(bucket);
            if range == 0 {
                continue;
            }
            let score = f64::from(range) * (bucket.len() as f64).sqrt();
            if score > best_score {
                best_score = score;
                best_idx = Some(idx);
                best_channel = ch;
            }
        }

        let Some(split_idx) = best_idx else {
            break;
        };
        let mut bucket = buckets.swap_remove(split_idx);
        let mid = bucket.len() / 2;
        bucket.select_nth_unstable_by_key(mid, |px| px[best_channel]);
        let right = bucket.split_off(mid);
        buckets.push(bucket);
        buckets.push(right);
    }

    let mut swatches: Vec<PaletteSwatch> = buckets
        .into_iter()
        .filter(|b| !b.is_empty())
        .map(|bucket| {
            let n = bucket.len() as u64;
            let (mut sr, mut sg, mut sb) = (0u64, 0u64, 0u64);
            for p in &bucket {
                sr += u64::from(p[0]);
                sg += u64::from(p[1]);
                sb += u64::from(p[2]);
            }
            let rgb = [(sr / n) as u8, (sg / n) as u8, (sb / n) as u8];
            PaletteSwatch {
                rgb,
                hex_u32: rgb_to_u32(rgb),
                weight: n as f32 / total_samples,
            }
        })
        .collect();

    swatches.sort_by(|a, b| b.weight.total_cmp(&a.weight));
    let dominant_rgb = swatches.first().map_or(0x101622, |s| s.hex_u32);

    // Pick best accent candidate balancing vividness (saturation) and coverage weight.
    let raw_accent_rgb = swatches
        .iter()
        .max_by(|a, b| accent_suitability(a).total_cmp(&accent_suitability(b)))
        .map_or(dominant_rgb, |s| s.hex_u32);

    let harmonized_accent_rgb = harmonize_accent_for_theme(raw_accent_rgb, false);

    WallpaperPalette {
        dominant_rgb,
        raw_accent_rgb,
        harmonized_accent_rgb,
        swatches,
        average_luminance: avg_luma,
        extraction_ms: t0.elapsed().as_secs_f32() * 1000.0,
    }
}

fn widest_channel(bucket: &[[u8; 3]]) -> (usize, u8) {
    let mut min_c = [255u8; 3];
    let mut max_c = [0u8; 3];
    for p in bucket {
        for c in 0..3 {
            min_c[c] = min_c[c].min(p[c]);
            max_c[c] = max_c[c].max(p[c]);
        }
    }
    let mut best_ch = 0;
    let mut best_range = 0;
    for c in 0..3 {
        let r = max_c[c] - min_c[c];
        if r > best_range {
            best_range = r;
            best_ch = c;
        }
    }
    (best_ch, best_range)
}

fn accent_suitability(s: &PaletteSwatch) -> f32 {
    let (_, sat, light) = rgb_to_hsl(s.rgb);
    // Avoid pure black/white background dominance when a genuine colored swatch exists.
    let light_penalty = 1.0 - (light - 0.5).abs() * 1.4;
    (sat * 0.75 + 0.15) * light_penalty.clamp(0.1, 1.0) * s.weight.sqrt()
}

/// Harmonizes any raw wallpaper hue into a tasteful, low-saturation Nightfall / Frost accent
/// (never garish neon, never muddy gray).
pub fn harmonize_accent_for_theme(raw_rgb: u32, is_light_theme: bool) -> u32 {
    let rgb = [
        ((raw_rgb >> 16) & 0xff) as u8,
        ((raw_rgb >> 8) & 0xff) as u8,
        (raw_rgb & 0xff) as u8,
    ];
    let (h, s, l) = rgb_to_hsl(rgb);
    // If wallpaper is virtually monochrome, fall back gently toward Glint Glacier blue.
    if s < 0.06 {
        return if is_light_theme { 0x3b6ea5 } else { 0x9ec2eb };
    }
    let tuned_s = s.clamp(0.22, 0.48);
    let tuned_l = if is_light_theme {
        l.clamp(0.36, 0.52)
    } else {
        l.clamp(0.58, 0.76)
    };
    rgb_to_u32(hsl_to_rgb(h, tuned_s, tuned_l))
}

#[inline]
fn rgb_to_u32(rgb: [u8; 3]) -> u32 {
    (u32::from(rgb[0]) << 16) | (u32::from(rgb[1]) << 8) | u32::from(rgb[2])
}

fn rgb_to_hsl(rgb: [u8; 3]) -> (f32, f32, f32) {
    let r = f32::from(rgb[0]) / 255.0;
    let g = f32::from(rgb[1]) / 255.0;
    let b = f32::from(rgb[2]) / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let l = (max + min) * 0.5;
    let s = if d < 1e-6 {
        0.0
    } else {
        d / (1.0 - (2.0 * l - 1.0).abs())
    };
    let h = if d < 1e-6 {
        0.0
    } else if (max - r).abs() < 1e-6 {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if (max - g).abs() < 1e-6 {
        60.0 * (((b - r) / d) + 2.0)
    } else {
        60.0 * (((r - g) / d) + 4.0)
    };
    (h.rem_euclid(360.0), s.clamp(0.0, 1.0), l.clamp(0.0, 1.0))
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> [u8; 3] {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h.rem_euclid(360.0) / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r1, g1, b1) = if hp < 1.0 {
        (c, x, 0.0)
    } else if hp < 2.0 {
        (x, c, 0.0)
    } else if hp < 3.0 {
        (0.0, c, x)
    } else if hp < 4.0 {
        (0.0, x, c)
    } else if hp < 5.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    let m = l - c * 0.5;
    [
        ((r1 + m).clamp(0.0, 1.0) * 255.0).round() as u8,
        ((g1 + m).clamp(0.0, 1.0) * 255.0).round() as u8,
        ((b1 + m).clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

// ============================================================================
// Astronomical Solar Elevation Calculator & 5-Phase Dynamic Solar Wallpapers
// ============================================================================

/// The 5 atmospheric phases of Glint's Dynamic Solar Day/Night Wallpapers (#40).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SolarPhase {
    Dawn,
    Noon,
    GoldenHour,
    Twilight,
    Midnight,
}

impl SolarPhase {
    pub const ALL: [Self; 5] = [
        Self::Dawn,
        Self::Noon,
        Self::GoldenHour,
        Self::Twilight,
        Self::Midnight,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Dawn => "Dawn",
            Self::Noon => "Noon",
            Self::GoldenHour => "Golden Hour",
            Self::Twilight => "Twilight",
            Self::Midnight => "Midnight",
        }
    }

    pub const fn is_daytime(self) -> bool {
        matches!(self, Self::Dawn | Self::Noon | Self::GoldenHour)
    }
}

/// Complete solar position & crossfade state at a given date, time, and geographic latitude.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SolarState {
    pub phase: SolarPhase,
    pub next_phase: SolarPhase,
    /// Crossfade factor `0.0..=1.0` from `phase` into `next_phase`.
    pub blend_t: f32,
    /// Solar elevation angle in degrees (`-90°..+90°`).
    pub elevation_deg: f64,
    /// Continuous daylight luminance factor (`0.0` = deep night, `1.0` = bright noon).
    pub daylight_factor: f32,
    /// Material Studio theme recommendation (`FrostedFrost` day <-> `NightfallObsidian` night).
    pub recommended_family: MaterialFamily,
}

/// Computes astronomical solar elevation angle (in degrees) using NOAA/Spencer declination
/// and hour-angle equations for `day_of_year` (`1..=365`), `local_solar_hour` (`0.0..24.0`),
/// and `latitude_deg` (`-90.0..=90.0`).
pub fn solar_elevation_deg(day_of_year: u16, local_solar_hour: f64, latitude_deg: f64) -> f64 {
    let n = f64::from(day_of_year.clamp(1, 366));
    let lat = latitude_deg.clamp(-89.9, 89.9).to_radians();
    let decl = (23.44f64 * (2.0 * PI * (284.0 + n) / 365.0).sin()).to_radians();
    let hour_angle = (15.0 * (local_solar_hour.rem_euclid(24.0) - 12.0)).to_radians();
    let sin_el =
        (lat.sin() * decl.sin() + lat.cos() * decl.cos() * hour_angle.cos()).clamp(-1.0, 1.0);
    sin_el.asin().to_degrees()
}

/// Evaluates the full [`SolarState`] (phase, next phase, smooth crossfade `blend_t`, daylight
/// factor, and Material Studio Day/Night recommendation) from solar elevation and local hour.
pub fn evaluate_solar_state(
    day_of_year: u16,
    local_solar_hour: f64,
    latitude_deg: f64,
) -> SolarState {
    let h = local_solar_hour.rem_euclid(24.0);
    let el = solar_elevation_deg(day_of_year, h, latitude_deg);
    let morning = h < 12.0;

    let (phase, next_phase, blend_t) = if el < -12.0 {
        let next = if morning {
            SolarPhase::Dawn
        } else {
            SolarPhase::Midnight
        };
        let t = if morning {
            ((el + 24.0) / 12.0).clamp(0.0, 1.0) as f32 * 0.25
        } else {
            0.0
        };
        (SolarPhase::Midnight, next, t)
    } else if el < -1.0 {
        if morning {
            let t = ((el + 12.0) / 11.0).clamp(0.0, 1.0) as f32;
            (SolarPhase::Twilight, SolarPhase::Dawn, smoothstep(t))
        } else {
            let t = ((-1.0 - el) / 11.0).clamp(0.0, 1.0) as f32;
            (SolarPhase::Twilight, SolarPhase::Midnight, smoothstep(t))
        }
    } else if el < 12.0 {
        if morning {
            let t = ((el + 1.0) / 13.0).clamp(0.0, 1.0) as f32;
            (SolarPhase::Dawn, SolarPhase::Noon, smoothstep(t))
        } else {
            let t = ((12.0 - el) / 13.0).clamp(0.0, 1.0) as f32;
            (SolarPhase::GoldenHour, SolarPhase::Twilight, smoothstep(t))
        }
    } else {
        // High sun (Noon)
        let next = if morning {
            SolarPhase::Noon
        } else {
            SolarPhase::GoldenHour
        };
        let t = if !morning && el < 24.0 {
            smoothstep(((24.0 - el) / 12.0).clamp(0.0, 1.0) as f32) * 0.35
        } else {
            0.0
        };
        (SolarPhase::Noon, next, t)
    };

    let daylight_factor = smoothstep(((el + 4.0) / 22.0).clamp(0.0, 1.0) as f32);
    let recommended_family = if daylight_factor >= 0.5 {
        MaterialFamily::FrostedFrost
    } else {
        MaterialFamily::NightfallObsidian
    };

    SolarState {
        phase,
        next_phase,
        blend_t,
        elevation_deg: el,
        daylight_factor,
        recommended_family,
    }
}

#[inline]
fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Curated bundled solar dynamic wallpaper packs shipped with Glint 1.0 (#40).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SolarPackId {
    #[default]
    NightfallPeaks,
    AlpineGlacier,
    HorizonDunes,
}

impl SolarPackId {
    pub const ALL: [Self; 3] = [
        Self::NightfallPeaks,
        Self::AlpineGlacier,
        Self::HorizonDunes,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Self::NightfallPeaks => "nightfall-peaks",
            Self::AlpineGlacier => "alpine-glacier",
            Self::HorizonDunes => "horizon-dunes",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::NightfallPeaks => "Nightfall Peaks",
            Self::AlpineGlacier => "Alpine Glacier",
            Self::HorizonDunes => "Horizon Dunes",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        let key = id.trim().to_ascii_lowercase();
        match key.as_str() {
            "nightfall" | "nightfall-peaks" | "nightfall_peaks" => Some(Self::NightfallPeaks),
            "alpine" | "alpine-glacier" | "alpine_glacier" => Some(Self::AlpineGlacier),
            "horizon" | "horizon-dunes" | "horizon_dunes" => Some(Self::HorizonDunes),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct PhasePalette {
    sky_top: [u8; 3],
    sky_horizon: [u8; 3],
    sun_glow: [u8; 3],
    ridge_far: [u8; 3],
    ridge_near: [u8; 3],
}

fn pack_phase_palette(pack: SolarPackId, phase: SolarPhase) -> PhasePalette {
    match (pack, phase) {
        (SolarPackId::NightfallPeaks, SolarPhase::Dawn) => PhasePalette {
            sky_top: [38, 56, 98],
            sky_horizon: [224, 152, 134],
            sun_glow: [255, 208, 168],
            ridge_far: [56, 62, 92],
            ridge_near: [26, 30, 48],
        },
        (SolarPackId::NightfallPeaks, SolarPhase::Noon) => PhasePalette {
            sky_top: [54, 120, 206],
            sky_horizon: [176, 214, 246],
            sun_glow: [248, 252, 255],
            ridge_far: [88, 126, 168],
            ridge_near: [42, 66, 98],
        },
        (SolarPackId::NightfallPeaks, SolarPhase::GoldenHour) => PhasePalette {
            sky_top: [52, 58, 108],
            sky_horizon: [242, 138, 86],
            sun_glow: [255, 198, 122],
            ridge_far: [82, 54, 78],
            ridge_near: [34, 24, 42],
        },
        (SolarPackId::NightfallPeaks, SolarPhase::Twilight) => PhasePalette {
            sky_top: [18, 28, 56],
            sky_horizon: [86, 66, 112],
            sun_glow: [164, 122, 186],
            ridge_far: [32, 34, 58],
            ridge_near: [16, 20, 34],
        },
        (SolarPackId::NightfallPeaks, SolarPhase::Midnight) => PhasePalette {
            sky_top: [10, 15, 28],
            sky_horizon: [24, 36, 60],
            sun_glow: [148, 192, 248],
            ridge_far: [18, 26, 44],
            ridge_near: [10, 14, 24],
        },
        (SolarPackId::AlpineGlacier, SolarPhase::Dawn) => PhasePalette {
            sky_top: [44, 72, 114],
            sky_horizon: [212, 182, 196],
            sun_glow: [255, 224, 204],
            ridge_far: [92, 116, 144],
            ridge_near: [48, 66, 92],
        },
        (SolarPackId::AlpineGlacier, SolarPhase::Noon) => PhasePalette {
            sky_top: [72, 142, 218],
            sky_horizon: [216, 238, 252],
            sun_glow: [255, 255, 255],
            ridge_far: [146, 184, 216],
            ridge_near: [82, 118, 154],
        },
        (SolarPackId::AlpineGlacier, SolarPhase::GoldenHour) => PhasePalette {
            sky_top: [62, 84, 134],
            sky_horizon: [244, 168, 122],
            sun_glow: [255, 212, 154],
            ridge_far: [112, 92, 118],
            ridge_near: [48, 44, 68],
        },
        (SolarPackId::AlpineGlacier, SolarPhase::Twilight) => PhasePalette {
            sky_top: [22, 40, 74],
            sky_horizon: [74, 108, 150],
            sun_glow: [152, 206, 248],
            ridge_far: [36, 56, 86],
            ridge_near: [18, 28, 46],
        },
        (SolarPackId::AlpineGlacier, SolarPhase::Midnight) => PhasePalette {
            sky_top: [10, 20, 38],
            sky_horizon: [28, 52, 82],
            sun_glow: [167, 204, 255],
            ridge_far: [20, 38, 60],
            ridge_near: [12, 22, 36],
        },
        (SolarPackId::HorizonDunes, SolarPhase::Dawn) => PhasePalette {
            sky_top: [68, 62, 98],
            sky_horizon: [238, 174, 132],
            sun_glow: [255, 222, 174],
            ridge_far: [144, 96, 82],
            ridge_near: [84, 52, 48],
        },
        (SolarPackId::HorizonDunes, SolarPhase::Noon) => PhasePalette {
            sky_top: [78, 136, 198],
            sky_horizon: [228, 216, 196],
            sun_glow: [255, 248, 228],
            ridge_far: [198, 162, 126],
            ridge_near: [156, 118, 86],
        },
        (SolarPackId::HorizonDunes, SolarPhase::GoldenHour) => PhasePalette {
            sky_top: [82, 54, 86],
            sky_horizon: [244, 128, 68],
            sun_glow: [255, 192, 108],
            ridge_far: [148, 72, 52],
            ridge_near: [78, 36, 32],
        },
        (SolarPackId::HorizonDunes, SolarPhase::Twilight) => PhasePalette {
            sky_top: [28, 24, 50],
            sky_horizon: [116, 68, 86],
            sun_glow: [196, 122, 118],
            ridge_far: [56, 36, 48],
            ridge_near: [28, 20, 30],
        },
        (SolarPackId::HorizonDunes, SolarPhase::Midnight) => PhasePalette {
            sky_top: [14, 14, 26],
            sky_horizon: [36, 32, 50],
            sun_glow: [176, 184, 224],
            ridge_far: [28, 24, 38],
            ridge_near: [16, 14, 24],
        },
    }
}

fn lerp_rgb(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        (f32::from(a[0]) + (f32::from(b[0]) - f32::from(a[0])) * t).round() as u8,
        (f32::from(a[1]) + (f32::from(b[1]) - f32::from(a[1])) * t).round() as u8,
        (f32::from(a[2]) + (f32::from(b[2]) - f32::from(a[2])) * t).round() as u8,
    ]
}

fn blend_phase_palettes(a: PhasePalette, b: PhasePalette, t: f32) -> PhasePalette {
    PhasePalette {
        sky_top: lerp_rgb(a.sky_top, b.sky_top, t),
        sky_horizon: lerp_rgb(a.sky_horizon, b.sky_horizon, t),
        sun_glow: lerp_rgb(a.sun_glow, b.sun_glow, t),
        ridge_far: lerp_rgb(a.ridge_far, b.ridge_far, t),
        ridge_near: lerp_rgb(a.ridge_near, b.ridge_near, t),
    }
}

/// Renders a crossfaded atmospheric RGBA frame for `pack` at `solar_state` (`width × height`)
/// with zero video-loop GPU overhead, ready to export as PNG and apply via `IDesktopWallpaper`.
pub fn render_solar_wallpaper_frame(
    pack: SolarPackId,
    solar_state: &SolarState,
    width: u32,
    height: u32,
) -> Result<RgbaImage, String> {
    let mut img = RgbaImage::new(width, height)?;
    let p_cur = pack_phase_palette(pack, solar_state.phase);
    let p_next = pack_phase_palette(pack, solar_state.next_phase);
    let pal = blend_phase_palettes(p_cur, p_next, solar_state.blend_t);

    // Sun/moon disc position moves smoothly with solar elevation.
    let sun_x = 0.25 + (1.0 - solar_state.daylight_factor) * 0.50;
    let sun_y = (0.62 - ((solar_state.elevation_deg as f32).clamp(-15.0, 65.0) / 80.0) * 0.44)
        .clamp(0.14, 0.72);
    let inv_w = 1.0 / (width.max(1) as f32);
    let inv_h = 1.0 / (height.max(1) as f32);
    let phase_seed = match pack {
        SolarPackId::NightfallPeaks => 0.0f32,
        SolarPackId::AlpineGlacier => 1.7f32,
        SolarPackId::HorizonDunes => 3.4f32,
    };

    for y in 0..height {
        let ny = y as f32 * inv_h;
        for x in 0..width {
            let nx = x as f32 * inv_w;
            // Atmospheric sky gradient + radial solar/lunar bloom.
            let sky_base = lerp_rgb(pal.sky_top, pal.sky_horizon, ny.powf(0.85));
            let dist = ((nx - sun_x) * 1.45).hypot(ny - sun_y);
            let glow = (1.0 - dist * 1.65).clamp(0.0, 1.0).powi(3);
            let mut rgb = lerp_rgb(sky_base, pal.sun_glow, glow * 0.55);

            // Layered mountain / dune silhouettes.
            let far_ridge_y = match pack {
                SolarPackId::HorizonDunes => {
                    0.66 + 0.05 * (nx * 4.5 + phase_seed).sin() + 0.025 * (nx * 9.0).cos()
                }
                _ => {
                    0.60 + 0.08 * (nx * 6.2 + phase_seed).sin()
                        + 0.045 * (nx * 14.0 + 0.7).cos().abs()
                }
            };
            let near_ridge_y = match pack {
                SolarPackId::HorizonDunes => 0.77 + 0.04 * (nx * 3.8 + phase_seed + 1.2).cos(),
                _ => {
                    0.74 + 0.065 * (nx * 5.0 + phase_seed + 2.1).cos()
                        + 0.03 * (nx * 17.5).sin().abs()
                }
            };

            if ny >= near_ridge_y {
                let depth = ((ny - near_ridge_y) / (1.0 - near_ridge_y).max(0.05)).clamp(0.0, 1.0);
                rgb = lerp_rgb(pal.ridge_near, [8, 12, 20], depth * 0.25);
            } else if ny >= far_ridge_y {
                let mist =
                    ((ny - far_ridge_y) / (near_ridge_y - far_ridge_y).max(0.05)).clamp(0.0, 1.0);
                rgb = lerp_rgb(pal.ridge_far, pal.sky_horizon, (1.0 - mist) * 0.18);
            }

            img.set_pixel(x, y, [rgb[0], rgb[1], rgb[2], 255]);
        }
    }
    Ok(img)
}

/// Optional imported dynamic wallpaper manifest (e.g. macOS `.heic` extracted phases or custom folder).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomSolarPack {
    pub id: String,
    pub name: String,
    pub phase_paths: BTreeMap<String, PathBuf>,
}

/// Responsive layout for the Ambient Wallpaper & Solar Studio card.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WallpaperStudioLayout {
    pub card_rect: Box2,
    pub preview_height: f32,
    pub swatch_count: usize,
    pub pack_columns: usize,
}

impl WallpaperStudioLayout {
    pub fn compute(metrics: &ResponsiveMetrics) -> Self {
        let card_rect = metrics.centered_overlay(metrics.studio_panel_w, metrics.studio_panel_h);
        let preview_height = (card_rect.h * 0.40).clamp(110.0, 220.0);
        let pack_columns = if card_rect.w >= 480.0 { 3 } else { 1 };
        Self {
            card_rect,
            preview_height,
            swatch_count: 8,
            pack_columns,
        }
    }
}

/// Combined outcome from syncing Wallpaper Reactive + Solar Adaptive engines with Material Studio.
#[derive(Clone, Debug, PartialEq)]
pub struct WallpaperSyncOutcome {
    pub solar: SolarState,
    pub palette: Option<WallpaperPalette>,
    pub active_family: MaterialFamily,
    pub synced_tokens: ThemeTokens,
    pub applied_wallpaper: Option<PathBuf>,
}

/// Stateful controller for Feature #40 Ambient Wallpaper Reactive Engine & Dynamic Solar Wallpapers.
#[derive(Clone, Debug)]
pub struct WallpaperEngineController {
    pub enabled: bool,
    pub reactive_tint_enabled: bool,
    pub tint_strength: f32,
    pub solar_dynamic_enabled: bool,
    pub auto_sync_material_studio: bool,
    pub active_pack: SolarPackId,
    pub latitude_deg: f64,
    pub current_wallpaper_path: Option<PathBuf>,
    pub last_palette: Option<WallpaperPalette>,
    pub last_solar: Option<SolarState>,
    pub custom_packs: Vec<CustomSolarPack>,
}

impl Default for WallpaperEngineController {
    fn default() -> Self {
        Self::new()
    }
}

impl WallpaperEngineController {
    pub fn new() -> Self {
        Self {
            enabled: true,
            reactive_tint_enabled: true,
            tint_strength: 0.22,
            solar_dynamic_enabled: true,
            auto_sync_material_studio: true,
            active_pack: SolarPackId::NightfallPeaks,
            latitude_deg: 37.7749, // Sensible mid-latitude default (San Francisco); user-configurable
            current_wallpaper_path: None,
            last_palette: None,
            last_solar: None,
            custom_packs: Vec::new(),
        }
    }

    /// Reads the live wallpaper path via `backend`, decodes via WIC, extracts median-cut palette,
    /// and returns harmonized [`ThemeTokens`].
    pub fn analyze_current_wallpaper(
        &mut self,
        backend: &dyn WallpaperBackend,
        base_tokens: ThemeTokens,
    ) -> Result<(WallpaperPalette, ThemeTokens), String> {
        let path = backend.get_wallpaper(None)?;
        let img = decode_image_file_wic(&path, Some(512))?;
        let palette = extract_wallpaper_palette(&img, 8);
        let tokens = if self.reactive_tint_enabled {
            palette.apply_to_theme(base_tokens, self.tint_strength)
        } else {
            base_tokens
        };
        self.current_wallpaper_path = Some(path);
        self.last_palette = Some(palette.clone());
        Ok((palette, tokens))
    }

    /// Evaluates solar position, renders & applies the crossfaded solar pack wallpaper via
    /// `backend` (when `render_output_dir` is provided), extracts its median-cut palette, and
    /// auto-syncs Material Studio tokens (`FrostedFrost` day <-> `NightfallObsidian` night).
    pub fn update_solar_and_sync(
        &mut self,
        backend: &mut dyn WallpaperBackend,
        day_of_year: u16,
        local_solar_hour: f64,
        render_output_dir: Option<&Path>,
        render_size: (u32, u32),
        base_family: MaterialFamily,
    ) -> Result<WallpaperSyncOutcome, String> {
        let solar = evaluate_solar_state(day_of_year, local_solar_hour, self.latitude_deg);
        self.last_solar = Some(solar);

        let mut applied_wallpaper = None;
        let mut palette = self.last_palette.clone();

        if self.solar_dynamic_enabled {
            let (rw, rh) = (render_size.0.max(64), render_size.1.max(64));
            let frame = render_solar_wallpaper_frame(self.active_pack, &solar, rw, rh)?;
            let extracted = extract_wallpaper_palette(&frame, 8);
            palette = Some(extracted.clone());
            self.last_palette = Some(extracted);

            if let Some(dir) = render_output_dir {
                fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                let file = dir.join(format!("{}_{:?}.png", self.active_pack.id(), solar.phase));
                let png = encode_png_wic(&frame)?;
                fs::write(&file, png).map_err(|e| e.to_string())?;
                backend.set_wallpaper(None, &file)?;
                self.current_wallpaper_path = Some(file.clone());
                applied_wallpaper = Some(file);
            }
        }

        let active_family = if self.auto_sync_material_studio {
            solar.recommended_family
        } else {
            base_family
        };

        let mut tokens =
            if self.auto_sync_material_studio && base_family == MaterialFamily::SolarAdaptive {
                ThemeTokens::solar_at(solar.daylight_factor)
            } else {
                active_family.default_tokens()
            };

        if self.reactive_tint_enabled {
            if let Some(ref pal) = palette {
                tokens = pal.apply_to_theme(tokens, self.tint_strength);
            }
        }

        Ok(WallpaperSyncOutcome {
            solar,
            palette,
            active_family,
            synced_tokens: tokens,
            applied_wallpaper,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_cut_palette_extractor_runs_under_8ms_and_harmonizes_accent_into_theme_tokens() {
        // 1920x1080 wallpaper with deep midnight sky and saturated neon teal mountain streak.
        let mut img = RgbaImage::filled(1920, 1080, [14, 22, 42, 255]).unwrap();
        for y in 400..720 {
            for x in 0..1920 {
                img.set_pixel(x, y, [0, 255, 210, 255]); // Garish raw neon cyan-teal
            }
        }
        let palette = extract_wallpaper_palette(&img, 8);
        assert!(
            palette.extraction_ms < 8.0,
            "median-cut extraction must run in <8ms, took {:.2}ms",
            palette.extraction_ms
        );
        assert!(!palette.swatches.is_empty());

        // Harmonizer must tame raw neon saturation into tasteful low-saturation Nightfall bounds.
        let harm = palette.harmonized_accent_rgb;
        let harm_rgb = [
            ((harm >> 16) & 0xff) as u8,
            ((harm >> 8) & 0xff) as u8,
            (harm & 0xff) as u8,
        ];
        let (_, sat, light) = rgb_to_hsl(harm_rgb);
        assert!(
            (0.20..=0.52).contains(&sat),
            "harmonized accent must avoid garish neon, got sat={sat}"
        );
        assert!(
            (0.55..=0.78).contains(&light),
            "harmonized dark accent must remain legible, got light={light}"
        );

        let base = MaterialFamily::NightfallObsidian.default_tokens();
        let tinted = palette.apply_to_theme(base, 0.25);
        assert_ne!(tinted.palette.accent_primary, base.palette.accent_primary);
        assert_ne!(tinted.optics.prism_tint, base.optics.prism_tint);
    }

    #[test]
    fn solar_elevation_transitions_all_five_phases_and_syncs_material_studio() {
        // Spring equinox (day 80) at latitude 37.8° N.
        let midnight = evaluate_solar_state(80, 1.0, 37.8);
        let dawn = evaluate_solar_state(80, 6.5, 37.8);
        let noon = evaluate_solar_state(80, 12.5, 37.8);
        let golden = evaluate_solar_state(80, 17.5, 37.8);
        let twilight = evaluate_solar_state(80, 18.6, 37.8);

        assert_eq!(midnight.phase, SolarPhase::Midnight);
        assert_eq!(dawn.phase, SolarPhase::Dawn);
        assert_eq!(noon.phase, SolarPhase::Noon);
        assert_eq!(golden.phase, SolarPhase::GoldenHour);
        assert_eq!(twilight.phase, SolarPhase::Twilight);

        assert_eq!(
            midnight.recommended_family,
            MaterialFamily::NightfallObsidian
        );
        assert_eq!(noon.recommended_family, MaterialFamily::FrostedFrost);
        assert!(noon.daylight_factor > 0.95);
        assert!(midnight.daylight_factor < 0.05);

        // Full controller sync renders crossfaded solar frame, writes PNG, sets via backend,
        // extracts palette, and syncs Material Studio Day/Night tokens.
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "glint-solar-test-{}-{:016x}",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));

        let mut backend = MemoryWallpaperBackend::default();
        let mut ctrl = WallpaperEngineController::new();
        ctrl.active_pack = SolarPackId::AlpineGlacier;

        let day_out = ctrl
            .update_solar_and_sync(
                &mut backend,
                80,
                12.5,
                Some(&dir),
                (160, 90),
                MaterialFamily::SolarAdaptive,
            )
            .unwrap();
        assert_eq!(day_out.active_family, MaterialFamily::FrostedFrost);
        assert!(day_out.synced_tokens.palette.is_light);
        assert!(day_out.applied_wallpaper.as_ref().unwrap().exists());

        let night_out = ctrl
            .update_solar_and_sync(
                &mut backend,
                80,
                1.0,
                Some(&dir),
                (160, 90),
                MaterialFamily::SolarAdaptive,
            )
            .unwrap();
        assert_eq!(night_out.active_family, MaterialFamily::NightfallObsidian);
        assert!(!night_out.synced_tokens.palette.is_light);
        assert_eq!(backend.set_history.len(), 2);

        // Also test live read path through MemoryWallpaperBackend -> WIC decode -> palette.
        let (pal, _) = ctrl
            .analyze_current_wallpaper(&backend, MaterialFamily::NightfallObsidian.default_tokens())
            .unwrap();
        assert!(pal.extraction_ms < 8.0);
        assert!(!pal.swatches.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
