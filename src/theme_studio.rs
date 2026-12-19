#![allow(dead_code)] // Wave 0 foundational API consumed across Wave 1–3 suite modules.
//! Feature #11: Glint Material & Theme Studio core + Responsive Multi-Resolution/Multi-DPI Engine.
//!
//! Provides:
//! - All 6 curated Material Families (`NightfallObsidian`, `FrostedFrost`, `LiquidGlass`,
//!   `OledPureBlack`, `WarmSlate`, `SolarAdaptive`).
//! - Live optical tokens (`frost_sigma`, `specular_rim_opacity`, `corner_radius_scale`,
//!   `dock_scale`, `dock_spacing`, `prism_tint`, `prism_velocity_stretch`, `prism_magnetic_pull`)
//!   with smooth interpolation, wallpaper-reactive tinting, and Gaming/Low-Spec blur scaling.
//! - `.glinttheme` JSON serialization, strict validation, and atomic persistence under
//!   `%LOCALAPPDATA%\Glint\themes\`.
//! - `ResponsiveMetrics::for_viewport(width_px, height_px, dpi)` guaranteeing zero overlap,
//!   zero clipping, clamped card dimensions, and adaptive dock compaction across every
//!   resolution and DPI from 720p laptops to 4K@200%, 3440×1440 ultrawide, and 1080×1920 portrait.

use crate::{
    paint::{b, comp_color, Box2},
    screens::Monitor,
    shell,
};
use serde::{Deserialize, Serialize};
use std::{
    fmt, fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use windows::{
    core::{Interface, Result as WinResult},
    UI::Composition::{
        CompositionBrush, CompositionMappingMode, CompositionRadialGradientBrush, Compositor,
    },
};
use windows_numerics::Vector2;

pub const THEME_SCHEMA_VERSION: u32 = 1;
pub const THEME_FILE_EXTENSION: &str = "glinttheme";
const MAX_THEME_JSON_BYTES: usize = 64 * 1024;
const MAX_TEXT_LEN: usize = 64;

pub const FROST_SIGMA_RANGE: (f32, f32) = (0.0, 48.0);
pub const RIM_OPACITY_RANGE: (f32, f32) = (0.0, 1.0);
pub const CORNER_SCALE_RANGE: (f32, f32) = (0.5, 1.5);
pub const DOCK_SCALE_RANGE: (f32, f32) = (0.75, 1.35);
pub const DOCK_SPACING_RANGE: (f32, f32) = (4.0, 18.0);
pub const PRISM_STRETCH_RANGE: (f32, f32) = (0.0, 2.0);
pub const PRISM_PULL_RANGE: (f32, f32) = (0.0, 2.0);

/// All 6 curated Glint 1.0 Material Families.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialFamily {
    /// Signature deep midnight obsidian glass (Glint default).
    #[default]
    NightfallObsidian,
    /// Daylight luminous frosted crystal surface.
    FrostedFrost,
    /// High-refraction liquid glass with pronounced specular rim and magnetic Prism warp.
    LiquidGlass,
    /// True `#000000` pixel-off OLED theme with ultra-fine hairline borders for zero burn-in.
    OledPureBlack,
    /// Editorial warm charcoal-slate with subtle amber-gold highlights.
    WarmSlate,
    /// Dynamically transitions between Frosted Frost (daylight) and Nightfall Obsidian (night).
    SolarAdaptive,
}

impl MaterialFamily {
    pub const ALL: [Self; 6] = [
        Self::NightfallObsidian,
        Self::FrostedFrost,
        Self::LiquidGlass,
        Self::OledPureBlack,
        Self::WarmSlate,
        Self::SolarAdaptive,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Self::NightfallObsidian => "nightfall-obsidian",
            Self::FrostedFrost => "frosted-frost",
            Self::LiquidGlass => "liquid-glass",
            Self::OledPureBlack => "oled-pure-black",
            Self::WarmSlate => "warm-slate",
            Self::SolarAdaptive => "solar-adaptive",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::NightfallObsidian => "Nightfall Obsidian",
            Self::FrostedFrost => "Frosted Frost",
            Self::LiquidGlass => "Liquid Glass",
            Self::OledPureBlack => "OLED Pure Black",
            Self::WarmSlate => "Warm Slate",
            Self::SolarAdaptive => "Solar Adaptive",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::NightfallObsidian => "Signature deep obsidian glass with Glacier azure accents",
            Self::FrostedFrost => "Daylight frosted crystal with crisp graphite ink",
            Self::LiquidGlass => "High-refraction glass with luminous specular rim & Prism warp",
            Self::OledPureBlack => "True #000000 pixel-off surfaces with ultra-fine hairline edges",
            Self::WarmSlate => "Editorial warm graphite glass with amber-gold highlights",
            Self::SolarAdaptive => {
                "Smoothly shifts from Frosted Frost at noon to Nightfall at night"
            }
        }
    }

    pub const fn is_pro(self) -> bool {
        matches!(
            self,
            Self::LiquidGlass | Self::OledPureBlack | Self::SolarAdaptive
        )
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|f| f.id().eq_ignore_ascii_case(id.trim()))
    }

    /// Returns the curated default `ThemeTokens` for this material family.
    pub fn default_tokens(self) -> ThemeTokens {
        match self {
            Self::NightfallObsidian => ThemeTokens {
                optics: OpticalTokens {
                    frost_sigma: 20.0,
                    specular_rim_opacity: 0.22,
                    corner_radius_scale: 1.0,
                    dock_scale: 1.0,
                    dock_spacing: 9.0,
                    prism_tint: 0xffb8f2ff,
                    prism_velocity_stretch: 1.0,
                    prism_magnetic_pull: 1.0,
                },
                palette: SurfacePalette {
                    surface_top: 0xaa192336,
                    surface_mid: 0xa4101622,
                    surface_bottom: 0xb0201d2a,
                    rim_top: 0xffdeeeff,
                    rim_mid: 0xffffffff,
                    rim_bottom: 0xffc8daff,
                    ink_primary: 0xfffafbfd,
                    ink_secondary: 0xffbec4d6,
                    ink_muted: 0xff9ea8b9,
                    accent_primary: 0xffa7ccff,
                    accent_warm: 0xffffba8e,
                    accent_danger: 0xffff6b7a,
                    tile_fill: 0x16eef3ff,
                    hover_fill: 0x17f1f6ff,
                    is_light: false,
                },
            },
            Self::FrostedFrost => ThemeTokens {
                optics: OpticalTokens {
                    frost_sigma: 26.0,
                    specular_rim_opacity: 0.42,
                    corner_radius_scale: 1.05,
                    dock_scale: 1.0,
                    dock_spacing: 9.0,
                    prism_tint: 0xff7cc6ff,
                    prism_velocity_stretch: 0.9,
                    prism_magnetic_pull: 0.95,
                },
                palette: SurfacePalette {
                    surface_top: 0xa8eff5fc,
                    surface_mid: 0xa0e4ecf7,
                    surface_bottom: 0xaad9e4f2,
                    rim_top: 0xffffffff,
                    rim_mid: 0xfff0f6ff,
                    rim_bottom: 0xffc2d7f0,
                    ink_primary: 0xff101828,
                    ink_secondary: 0xff3b495e,
                    ink_muted: 0xff62728a,
                    accent_primary: 0xff2563eb,
                    accent_warm: 0xffd97706,
                    accent_danger: 0xffdc2626,
                    tile_fill: 0x16101828,
                    hover_fill: 0x201d4ed8,
                    is_light: true,
                },
            },
            Self::LiquidGlass => ThemeTokens {
                optics: OpticalTokens {
                    frost_sigma: 28.0,
                    specular_rim_opacity: 0.48,
                    corner_radius_scale: 1.12,
                    dock_scale: 1.02,
                    dock_spacing: 10.0,
                    prism_tint: 0xffccf6ff,
                    prism_velocity_stretch: 1.35,
                    prism_magnetic_pull: 1.25,
                },
                palette: SurfacePalette {
                    // True Apple/VisionOS-inspired Liquid Glass (~50% sapphire tint over
                    // live 7.5 DIP GPU Gaussian blur): faint dreamy blurred silhouettes &
                    // colors glow cleanly behind crisp white text with zero sharp bleed.
                    surface_top: 0x80162844,
                    surface_mid: 0x760e1a2e,
                    surface_bottom: 0x8616243d,
                    rim_top: 0xfff2faff,
                    rim_mid: 0xffffffff,
                    rim_bottom: 0xff8ed8ff,
                    ink_primary: 0xfffcfdff,
                    ink_secondary: 0xffd2def0,
                    ink_muted: 0xff9fb4d0,
                    accent_primary: 0xff8ad4ff,
                    accent_warm: 0xffffc799,
                    accent_danger: 0xffff7385,
                    tile_fill: 0x22f0f8ff,
                    hover_fill: 0x2cd8f0ff,
                    is_light: false,
                },
            },
            Self::OledPureBlack => ThemeTokens {
                optics: OpticalTokens {
                    frost_sigma: 0.0,
                    specular_rim_opacity: 0.14,
                    corner_radius_scale: 0.96,
                    dock_scale: 1.0,
                    dock_spacing: 8.0,
                    prism_tint: 0xff8ec8ff,
                    prism_velocity_stretch: 0.85,
                    prism_magnetic_pull: 0.9,
                },
                palette: SurfacePalette {
                    surface_top: 0xff000000,
                    surface_mid: 0xff000000,
                    surface_bottom: 0xff000000,
                    rim_top: 0xffd2e4ff,
                    rim_mid: 0xffa8b4c8,
                    rim_bottom: 0xff708098,
                    ink_primary: 0xfffafbfd,
                    ink_secondary: 0xffb4bccb,
                    ink_muted: 0xff7c8596,
                    accent_primary: 0xff93c5fd,
                    accent_warm: 0xfffdba74,
                    accent_danger: 0xfff87171,
                    tile_fill: 0x14ffffff,
                    hover_fill: 0x20ffffff,
                    is_light: false,
                },
            },
            Self::WarmSlate => ThemeTokens {
                optics: OpticalTokens {
                    frost_sigma: 18.0,
                    specular_rim_opacity: 0.20,
                    corner_radius_scale: 0.92,
                    dock_scale: 1.0,
                    dock_spacing: 9.0,
                    prism_tint: 0xffffd8b8,
                    prism_velocity_stretch: 0.95,
                    prism_magnetic_pull: 1.0,
                },
                palette: SurfacePalette {
                    surface_top: 0xaa252126,
                    surface_mid: 0xa41b181d,
                    surface_bottom: 0xb0262022,
                    rim_top: 0xffffede0,
                    rim_mid: 0xfff6ebe2,
                    rim_bottom: 0xffe4ccb8,
                    ink_primary: 0xfffdfaf7,
                    ink_secondary: 0xffcfc6be,
                    ink_muted: 0xff9f968e,
                    accent_primary: 0xffffba8e,
                    accent_warm: 0xfff6a868,
                    accent_danger: 0xffff6f6f,
                    tile_fill: 0x16fff3e8,
                    hover_fill: 0x1dffe4cc,
                    is_light: false,
                },
            },
            Self::SolarAdaptive => ThemeTokens {
                optics: OpticalTokens {
                    frost_sigma: 22.0,
                    specular_rim_opacity: 0.28,
                    corner_radius_scale: 1.0,
                    dock_scale: 1.0,
                    dock_spacing: 9.0,
                    prism_tint: 0xffffd294,
                    prism_velocity_stretch: 1.0,
                    prism_magnetic_pull: 1.0,
                },
                palette: SurfacePalette {
                    surface_top: 0xf4192036,
                    surface_mid: 0xf21e2135,
                    surface_bottom: 0xf52e232c,
                    rim_top: 0xffffe8c4,
                    rim_mid: 0xffe4d7d4,
                    rim_bottom: 0xffb8a49c,
                    ink_primary: 0xfffcf9f2,
                    ink_secondary: 0xffd3d8e6,
                    ink_muted: 0xff9fa8bd,
                    accent_primary: 0xffffc97a,
                    accent_warm: 0xfff59e4b,
                    accent_danger: 0xffff747e,
                    tile_fill: 0x1afff5e4,
                    hover_fill: 0x24ffe0b0,
                    is_light: false,
                },
            },
        }
    }

    pub fn preset_file(self) -> GlintThemeFile {
        GlintThemeFile {
            schema_version: THEME_SCHEMA_VERSION,
            id: self.id().to_owned(),
            name: self.display_name().to_owned(),
            author: "Glint Studio".to_owned(),
            family: self,
            tokens: self.default_tokens(),
            signature: None,
        }
    }
}

/// Live optical tuning sliders exposed by Material & Theme Studio (#11).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpticalTokens {
    /// Backdrop Gaussian blur sigma in DIPs (`0.0..=48.0`).
    pub frost_sigma: f32,
    /// Specular hairline rim opacity (`0.0..=1.0`).
    pub specular_rim_opacity: f32,
    /// Corner radius multiplier across pills and cards (`0.5..=1.5`).
    pub corner_radius_scale: f32,
    /// Dock overall geometry scale multiplier (`0.75..=1.35`).
    pub dock_scale: f32,
    /// Inter-pill spacing in DIPs (`4.0..=18.0`).
    pub dock_spacing: f32,
    /// Liquid Prism cursor glow tint (`0xAARRGGBB`).
    pub prism_tint: u32,
    /// Liquid Prism cursor velocity stretch sensitivity (`0.0..=2.0`).
    pub prism_velocity_stretch: f32,
    /// Liquid Prism magnetic attraction intensity (`0.0..=2.0`).
    pub prism_magnetic_pull: f32,
}

impl Default for OpticalTokens {
    fn default() -> Self {
        MaterialFamily::NightfallObsidian.default_tokens().optics
    }
}

impl OpticalTokens {
    pub fn clamped(self) -> Self {
        Self {
            frost_sigma: sanitize_clamp(self.frost_sigma, FROST_SIGMA_RANGE, 20.0),
            specular_rim_opacity: sanitize_clamp(
                self.specular_rim_opacity,
                RIM_OPACITY_RANGE,
                0.22,
            ),
            corner_radius_scale: sanitize_clamp(self.corner_radius_scale, CORNER_SCALE_RANGE, 1.0),
            dock_scale: sanitize_clamp(self.dock_scale, DOCK_SCALE_RANGE, 1.0),
            dock_spacing: sanitize_clamp(self.dock_spacing, DOCK_SPACING_RANGE, 9.0),
            prism_tint: self.prism_tint,
            prism_velocity_stretch: sanitize_clamp(
                self.prism_velocity_stretch,
                PRISM_STRETCH_RANGE,
                1.0,
            ),
            prism_magnetic_pull: sanitize_clamp(self.prism_magnetic_pull, PRISM_PULL_RANGE, 1.0),
        }
    }

    pub fn validate(&self) -> Result<(), ThemeError> {
        check_range("frost_sigma", self.frost_sigma, FROST_SIGMA_RANGE)?;
        check_range(
            "specular_rim_opacity",
            self.specular_rim_opacity,
            RIM_OPACITY_RANGE,
        )?;
        check_range(
            "corner_radius_scale",
            self.corner_radius_scale,
            CORNER_SCALE_RANGE,
        )?;
        check_range("dock_scale", self.dock_scale, DOCK_SCALE_RANGE)?;
        check_range("dock_spacing", self.dock_spacing, DOCK_SPACING_RANGE)?;
        check_range(
            "prism_velocity_stretch",
            self.prism_velocity_stretch,
            PRISM_STRETCH_RANGE,
        )?;
        check_range(
            "prism_magnetic_pull",
            self.prism_magnetic_pull,
            PRISM_PULL_RANGE,
        )?;
        Ok(())
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            frost_sigma: lerp_f32(self.frost_sigma, other.frost_sigma, t),
            specular_rim_opacity: lerp_f32(
                self.specular_rim_opacity,
                other.specular_rim_opacity,
                t,
            ),
            corner_radius_scale: lerp_f32(self.corner_radius_scale, other.corner_radius_scale, t),
            dock_scale: lerp_f32(self.dock_scale, other.dock_scale, t),
            dock_spacing: lerp_f32(self.dock_spacing, other.dock_spacing, t),
            prism_tint: lerp_argb(self.prism_tint, other.prism_tint, t),
            prism_velocity_stretch: lerp_f32(
                self.prism_velocity_stretch,
                other.prism_velocity_stretch,
                t,
            ),
            prism_magnetic_pull: lerp_f32(self.prism_magnetic_pull, other.prism_magnetic_pull, t),
        }
    }
}

/// ARGB (`0xAARRGGBB`) color palette matching Glint's Direct2D and Composition conventions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfacePalette {
    pub surface_top: u32,
    pub surface_mid: u32,
    pub surface_bottom: u32,
    pub rim_top: u32,
    pub rim_mid: u32,
    pub rim_bottom: u32,
    pub ink_primary: u32,
    pub ink_secondary: u32,
    pub ink_muted: u32,
    pub accent_primary: u32,
    pub accent_warm: u32,
    pub accent_danger: u32,
    pub tile_fill: u32,
    pub hover_fill: u32,
    pub is_light: bool,
}

impl Default for SurfacePalette {
    fn default() -> Self {
        MaterialFamily::NightfallObsidian.default_tokens().palette
    }
}

impl SurfacePalette {
    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        // Preserve high-contrast text inks across dark <-> light solar transitions instead of
        // blending white and near-black into low-contrast mid-gray near `t = 0.5`.
        let use_other_ink = t >= 0.55;
        let (ink_primary, ink_secondary, ink_muted, is_light) = if use_other_ink {
            (
                other.ink_primary,
                other.ink_secondary,
                other.ink_muted,
                other.is_light,
            )
        } else {
            (
                self.ink_primary,
                self.ink_secondary,
                self.ink_muted,
                self.is_light,
            )
        };
        Self {
            surface_top: lerp_argb(self.surface_top, other.surface_top, t),
            surface_mid: lerp_argb(self.surface_mid, other.surface_mid, t),
            surface_bottom: lerp_argb(self.surface_bottom, other.surface_bottom, t),
            rim_top: lerp_argb(self.rim_top, other.rim_top, t),
            rim_mid: lerp_argb(self.rim_mid, other.rim_mid, t),
            rim_bottom: lerp_argb(self.rim_bottom, other.rim_bottom, t),
            ink_primary,
            ink_secondary,
            ink_muted,
            accent_primary: lerp_argb(self.accent_primary, other.accent_primary, t),
            accent_warm: lerp_argb(self.accent_warm, other.accent_warm, t),
            accent_danger: lerp_argb(self.accent_danger, other.accent_danger, t),
            tile_fill: lerp_argb(self.tile_fill, other.tile_fill, t),
            hover_fill: lerp_argb(self.hover_fill, other.hover_fill, t),
            is_light,
        }
    }
}

/// Complete hot-swappable token bundle read by `dock`, `surfaces`, `expose`, and `widget_host`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThemeTokens {
    pub optics: OpticalTokens,
    pub palette: SurfacePalette,
}

impl Default for ThemeTokens {
    fn default() -> Self {
        MaterialFamily::NightfallObsidian.default_tokens()
    }
}

impl ThemeTokens {
    /// Keep the chosen tint only over a blurred backdrop. Without blur, sharp
    /// desktop content would show through the text. Never mutate the preset.
    pub fn for_backdrop(mut self, has_blur_visual: bool) -> Self {
        if !has_blur_visual || self.optics.frost_sigma <= 0.5 {
            self.optics.frost_sigma = 0.0;
            self.palette.surface_top |= 0xff00_0000;
            self.palette.surface_mid |= 0xff00_0000;
            self.palette.surface_bottom |= 0xff00_0000;
        }
        self
    }

    pub fn clamped(self) -> Self {
        Self {
            optics: self.optics.clamped(),
            palette: self.palette,
        }
    }

    pub fn validate(&self) -> Result<(), ThemeError> {
        self.optics.validate()
    }

    pub fn lerp(&self, other: &Self, t: f32) -> Self {
        Self {
            optics: self.optics.lerp(other.optics, t),
            palette: self.palette.lerp(other.palette, t),
        }
    }

    /// Interpolates between Nightfall Obsidian (`daylight = 0.0`) and Frosted Frost (`1.0`).
    pub fn solar_at(daylight: f32) -> Self {
        let night = MaterialFamily::NightfallObsidian.default_tokens();
        let day = MaterialFamily::FrostedFrost.default_tokens();
        night.lerp(&day, daylight.clamp(0.0, 1.0))
    }

    /// Computes Solar Adaptive tokens from local 24-hour clock time (`0.0..=24.0`).
    /// Smoothly rises across dawn (6:00–9:00) and settles across dusk (17:30–20:30).
    pub fn for_solar_hour(hour: f32) -> Self {
        let h = hour.rem_euclid(24.0);
        let daylight = if h < 6.0 || h >= 20.5 {
            0.0
        } else if h < 9.0 {
            smoothstep((h - 6.0) / 3.0)
        } else if h <= 17.5 {
            1.0
        } else {
            1.0 - smoothstep((h - 17.5) / 3.0)
        };
        Self::solar_at(daylight)
    }

    /// Infuses a subtle wallpaper-reactive ambient tint (#40) without washing out legibility.
    pub fn with_wallpaper_tint(mut self, wallpaper_rgb: u32, strength: f32) -> Self {
        let s = strength.clamp(0.0, 0.35);
        let tint_opaque = 0xff00_0000 | (wallpaper_rgb & 0x00ff_ffff);
        self.optics.prism_tint = lerp_argb(self.optics.prism_tint, tint_opaque, s * 1.4);
        self.palette.accent_primary = lerp_argb(self.palette.accent_primary, tint_opaque, s);
        self.palette.rim_top = lerp_argb(self.palette.rim_top, tint_opaque, s * 0.75);
        self
    }

    /// Scales a base radius (e.g., `nightfall::PANEL_RADIUS`) by `corner_radius_scale`.
    pub fn scaled_radius(&self, base_radius: f32) -> f32 {
        (base_radius * self.optics.corner_radius_scale).clamp(2.0, base_radius * 1.5)
    }

    /// Computes effective GPU Gaussian blur sigma respecting DPI scale, Gaming Auto-Yield (#20),
    /// and Low-Spec adaptive budget.
    pub fn effective_frost_sigma(&self, dpi_scale: f32, yield_gpu: bool, low_spec: bool) -> f32 {
        if yield_gpu || self.optics.frost_sigma <= 0.01 {
            return 0.0;
        }
        let mult = if low_spec { 0.5 } else { 1.0 };
        (self.optics.frost_sigma * dpi_scale.max(0.5) * mult).clamp(0.0, 48.0)
    }

    /// 3-stop surface linear gradient matching `nightfall::finish(comp, false)`.
    pub fn surface_stops(&self) -> [(f32, u32); 3] {
        [
            (0.0, self.palette.surface_top),
            (0.58, self.palette.surface_mid),
            (1.0, self.palette.surface_bottom),
        ]
    }

    /// 3-stop specular hairline rim gradient scaled by `specular_rim_opacity`.
    pub fn rim_stops(&self) -> [(f32, u32); 3] {
        let k = self.optics.specular_rim_opacity.clamp(0.0, 1.0);
        // Baseline Nightfall rim alphas at k = 0.22 are approximately 0x22, 0x0d, 0x03.
        let top_a = ((k * 0.606).clamp(0.0, 1.0) * 255.0).round() as u8;
        let mid_a = ((k * 0.232).clamp(0.0, 1.0) * 255.0).round() as u8;
        let bot_a = ((k * 0.055).clamp(0.0, 1.0) * 255.0).round() as u8;
        [
            (0.0, with_alpha(self.palette.rim_top, top_a)),
            (0.53, with_alpha(self.palette.rim_mid, mid_a)),
            (1.0, with_alpha(self.palette.rim_bottom, bot_a)),
        ]
    }

    /// 7-stop Gaussian Liquid Prism cursor glow fade (zero Mach banding) tinted by `prism_tint`.
    pub fn prism_glow_stops(&self) -> [(f32, u32); 7] {
        let base = self.optics.prism_tint;
        let tail = lerp_argb(base, 0xff78_7ce6, 0.45);
        [
            (0.00, with_alpha(base, 0x44)),
            (0.20, with_alpha(lerp_argb(base, tail, 0.25), 0x30)),
            (0.40, with_alpha(lerp_argb(base, tail, 0.55), 0x1c)),
            (0.60, with_alpha(tail, 0x0c)),
            (0.76, with_alpha(tail, 0x04)),
            (0.90, with_alpha(tail, 0x01)),
            (1.00, with_alpha(tail, 0x00)),
        ]
    }
}

/// Builds a `Windows.UI.Composition` linear gradient brush directly from `ThemeTokens`.
pub fn surface_brush(
    comp: &Compositor,
    tokens: &ThemeTokens,
    rim: bool,
) -> WinResult<CompositionBrush> {
    let gradient = comp.CreateLinearGradientBrush()?;
    gradient.SetStartPoint(Vector2::new(0.12, 0.0))?;
    gradient.SetEndPoint(Vector2::new(0.85, 1.0))?;
    let stops = if rim {
        tokens.rim_stops()
    } else {
        tokens.surface_stops()
    };
    for (pos, argb) in stops {
        gradient
            .ColorStops()?
            .Append(&comp.CreateColorGradientStopWithOffsetAndColor(pos, comp_color(argb))?)?;
    }
    gradient.cast()
}

/// Builds a 7-stop Gaussian Liquid Prism radial glow brush from `ThemeTokens`.
pub fn prism_glow_brush(
    comp: &Compositor,
    tokens: &ThemeTokens,
) -> WinResult<CompositionRadialGradientBrush> {
    let brush = comp.CreateRadialGradientBrush()?;
    brush.SetMappingMode(CompositionMappingMode::Absolute)?;
    let stops = brush.ColorStops()?;
    for (pos, argb) in tokens.prism_glow_stops() {
        stops.Append(&comp.CreateColorGradientStopWithOffsetAndColor(pos, comp_color(argb))?)?;
    }
    Ok(brush)
}

/// Portable `.glinttheme` JSON document schema for Material Studio export/import and Marketplace.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GlintThemeFile {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub author: String,
    pub family: MaterialFamily,
    pub tokens: ThemeTokens,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

impl Default for GlintThemeFile {
    fn default() -> Self {
        MaterialFamily::NightfallObsidian.preset_file()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ThemeError {
    PayloadTooLarge(usize),
    InvalidJson(String),
    UnsupportedSchemaVersion(u32),
    InvalidField(&'static str),
    NonFiniteToken(&'static str),
    OutOfRange {
        field: &'static str,
        min: f32,
        max: f32,
        got: f32,
    },
    Io(String),
}

impl fmt::Display for ThemeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PayloadTooLarge(n) => write!(f, "theme file exceeds max size ({n} bytes)"),
            Self::InvalidJson(e) => write!(f, "invalid .glinttheme JSON: {e}"),
            Self::UnsupportedSchemaVersion(v) => write!(f, "unsupported theme schema version {v}"),
            Self::InvalidField(field) => write!(f, "invalid theme metadata field `{field}`"),
            Self::NonFiniteToken(field) => write!(f, "non-finite optical token `{field}`"),
            Self::OutOfRange {
                field,
                min,
                max,
                got,
            } => write!(
                f,
                "optical token `{field}` out of range [{min}, {max}] (got {got})"
            ),
            Self::Io(e) => write!(f, "theme I/O error: {e}"),
        }
    }
}

impl std::error::Error for ThemeError {}

impl GlintThemeFile {
    pub fn validate(&self) -> Result<(), ThemeError> {
        if self.schema_version != THEME_SCHEMA_VERSION {
            return Err(ThemeError::UnsupportedSchemaVersion(self.schema_version));
        }
        if !is_valid_slug(&self.id) {
            return Err(ThemeError::InvalidField("id"));
        }
        if self.name.trim().is_empty()
            || self.name.chars().count() > MAX_TEXT_LEN
            || self.name.chars().any(char::is_control)
        {
            return Err(ThemeError::InvalidField("name"));
        }
        if self.author.chars().count() > MAX_TEXT_LEN || self.author.chars().any(char::is_control) {
            return Err(ThemeError::InvalidField("author"));
        }
        if let Some(sig) = &self.signature {
            if sig.len() > 512 || sig.chars().any(|c| !c.is_ascii_hexdigit()) {
                return Err(ThemeError::InvalidField("signature"));
            }
        }
        self.tokens.validate()
    }

    pub fn to_json_pretty(&self) -> Result<String, ThemeError> {
        self.validate()?;
        serde_json::to_string_pretty(self).map_err(|e| ThemeError::InvalidJson(e.to_string()))
    }

    pub fn from_json(json: &str) -> Result<Self, ThemeError> {
        if json.len() > MAX_THEME_JSON_BYTES {
            return Err(ThemeError::PayloadTooLarge(json.len()));
        }
        let parsed: Self =
            serde_json::from_str(json).map_err(|e| ThemeError::InvalidJson(e.to_string()))?;
        parsed.validate()?;
        Ok(parsed)
    }
}

/// Canonical persistence directory: `%LOCALAPPDATA%\Glint\themes\`.
pub fn themes_dir() -> PathBuf {
    shell::data_file("themes")
}

/// Canonical active theme file path: `%LOCALAPPDATA%\Glint\themes\active.glinttheme`.
pub fn active_theme_path() -> PathBuf {
    themes_dir().join(format!("active.{THEME_FILE_EXTENSION}"))
}

/// Atomically persists a validated `.glinttheme` file into `dir/<id>.glinttheme`.
pub fn save_theme_to_dir(dir: &Path, theme: &GlintThemeFile) -> Result<PathBuf, ThemeError> {
    let json = theme.to_json_pretty()?;
    fs::create_dir_all(dir).map_err(|e| ThemeError::Io(e.to_string()))?;
    let path = dir.join(format!("{}.{THEME_FILE_EXTENSION}", theme.id));
    write_atomic(&path, json.as_bytes())?;
    Ok(path)
}

pub fn load_theme_from_path(path: &Path) -> Result<GlintThemeFile, ThemeError> {
    let meta = fs::metadata(path).map_err(|e| ThemeError::Io(e.to_string()))?;
    if meta.len() as usize > MAX_THEME_JSON_BYTES {
        return Err(ThemeError::PayloadTooLarge(meta.len() as usize));
    }
    let raw = fs::read_to_string(path).map_err(|e| ThemeError::Io(e.to_string()))?;
    GlintThemeFile::from_json(&raw)
}

pub fn list_themes_in_dir(dir: &Path) -> Vec<GlintThemeFile> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case(THEME_FILE_EXTENSION))
            && path.file_stem().and_then(|s| s.to_str()) != Some("active")
        {
            if let Ok(theme) = load_theme_from_path(&path) {
                out.push(theme);
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub fn save_active_theme(theme: &GlintThemeFile) -> Result<PathBuf, ThemeError> {
    let json = theme.to_json_pretty()?;
    let path = active_theme_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| ThemeError::Io(e.to_string()))?;
    }
    write_atomic(&path, json.as_bytes())?;
    Ok(path)
}

pub fn load_active_theme() -> GlintThemeFile {
    load_theme_from_path(&active_theme_path()).unwrap_or_default()
}

/// Hot-swappable Material Studio state manager with O(1) lock-free revision tracking.
pub struct ThemeStudio {
    active: GlintThemeFile,
    revision: AtomicU64,
}

impl Default for ThemeStudio {
    fn default() -> Self {
        Self::new(GlintThemeFile::default())
    }
}

impl ThemeStudio {
    pub fn new(active: GlintThemeFile) -> Self {
        Self {
            active,
            revision: AtomicU64::new(1),
        }
    }

    pub fn load_or_default() -> Self {
        Self::new(load_active_theme())
    }

    pub fn active(&self) -> &GlintThemeFile {
        &self.active
    }

    pub fn tokens(&self) -> ThemeTokens {
        self.active.tokens
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    pub fn select_family(&mut self, family: MaterialFamily) -> u64 {
        self.active = family.preset_file();
        self.bump()
    }

    pub fn apply_theme(&mut self, theme: GlintThemeFile) -> Result<u64, ThemeError> {
        theme.validate()?;
        self.active = theme;
        Ok(self.bump())
    }

    pub fn update_optics(&mut self, update: impl FnOnce(&mut OpticalTokens)) -> u64 {
        update(&mut self.active.tokens.optics);
        self.active.tokens.optics = self.active.tokens.optics.clamped();
        self.bump()
    }

    pub fn update_solar_hour(&mut self, local_hour: f32) -> Option<u64> {
        if self.active.family != MaterialFamily::SolarAdaptive {
            return None;
        }
        self.active.tokens = ThemeTokens::for_solar_hour(local_hour);
        Some(self.bump())
    }

    pub fn export_json(&self) -> Result<String, ThemeError> {
        self.active.to_json_pretty()
    }

    pub fn import_json(&mut self, json: &str) -> Result<u64, ThemeError> {
        let theme = GlintThemeFile::from_json(json)?;
        self.apply_theme(theme)
    }

    fn bump(&self) -> u64 {
        self.revision.fetch_add(1, Ordering::AcqRel) + 1
    }
}

// ============================================================================
// Responsive Multi-Resolution / Multi-DPI Layout Engine
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewportClass {
    Portrait,
    Compact,
    Standard,
    Ultrawide,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockCompaction {
    /// All 6 segmented Nightfall pills at full width on a single row.
    Full,
    /// Tightened pill widths and gaps to fit 720p/768p laptops cleanly on a single row.
    Compact,
    /// Two-tier folded dock layout for portrait or ultra-narrow displays (<1120 DIPs).
    SplitStacked,
}

/// Mathematically clamped layout metrics for every Glint 1.0 surface across any screen and DPI.
///
/// All coordinates and dimensions are in logical DIPs (`px / (dpi / 96.0)`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResponsiveMetrics {
    pub width_px: u32,
    pub height_px: u32,
    pub dpi: u32,
    pub dpi_scale: f32,
    pub viewport_w: f32,
    pub viewport_h: f32,
    pub class: ViewportClass,
    pub compaction: DockCompaction,
    pub safe_margin_x: f32,
    pub safe_margin_top: f32,
    pub safe_margin_bottom: f32,
    pub dock_height: f32,
    pub dock_pill_height: f32,
    pub dock_center_pill_w: f32,
    pub dock_gap: f32,
    pub dock_max_app_cols: usize,
    pub dock_max_total_w: f32,
    pub usable_overlay_w: f32,
    pub usable_overlay_h: f32,
    pub palette_w: f32,
    pub palette_max_h: f32,
    pub clipboard_strip_w: f32,
    pub clipboard_strip_h: f32,
    pub clipboard_card_w: f32,
    pub audio_panel_w: f32,
    pub audio_panel_max_h: f32,
    pub quick_look_w: f32,
    pub quick_look_h: f32,
    pub studio_panel_w: f32,
    pub studio_panel_h: f32,
    pub popup_card_w: f32,
    pub popup_card_max_h: f32,
    pub widget_columns: usize,
    pub widget_card_w: f32,
    pub widget_gutter: f32,
    pub font_scale: f32,
}

impl ResponsiveMetrics {
    /// Computes zero-overlap, zero-clipping layout metrics for any physical resolution and DPI.
    pub fn for_viewport(width_px: u32, height_px: u32, dpi: u32) -> Self {
        let width_px = width_px.max(320);
        let height_px = height_px.max(240);
        let dpi = dpi.max(48);
        let dpi_scale = dpi as f32 / 96.0;
        let viewport_w = width_px as f32 / dpi_scale;
        let viewport_h = height_px as f32 / dpi_scale;
        let aspect = viewport_w / viewport_h.max(1.0);

        let class = if viewport_h > viewport_w {
            ViewportClass::Portrait
        } else if aspect >= 2.0 && viewport_w >= 2200.0 {
            ViewportClass::Ultrawide
        } else if viewport_w <= 1400.0 || viewport_h <= 800.0 {
            ViewportClass::Compact
        } else {
            ViewportClass::Standard
        };

        let compaction = if viewport_w < 1120.0 || class == ViewportClass::Portrait {
            DockCompaction::SplitStacked
        } else if viewport_w < 1440.0 || class == ViewportClass::Compact {
            DockCompaction::Compact
        } else {
            DockCompaction::Full
        };

        let (safe_margin_x, safe_margin_top, safe_margin_bottom) = match class {
            ViewportClass::Portrait => (12.0, 14.0, 10.0),
            ViewportClass::Compact => (12.0, 12.0, 8.0),
            ViewportClass::Standard => (20.0, 16.0, 10.0),
            ViewportClass::Ultrawide => (32.0, 20.0, 12.0),
        };

        let (dock_pill_height, dock_gap, dock_center_pill_w, dock_height) = match compaction {
            DockCompaction::Full => (42.0, 9.0, 324.0, 64.0),
            DockCompaction::Compact => (36.0, 6.0, 264.0, 54.0),
            DockCompaction::SplitStacked => (
                36.0,
                6.0,
                (viewport_w - 2.0 * safe_margin_x).clamp(220.0, 324.0),
                96.0,
            ),
        };

        let usable_overlay_w = (viewport_w - 2.0 * safe_margin_x).max(240.0);
        let usable_overlay_h =
            (viewport_h - safe_margin_top - dock_height - safe_margin_bottom).max(160.0);

        let dock_max_total_w = match class {
            ViewportClass::Ultrawide => usable_overlay_w.min(1880.0),
            _ => usable_overlay_w,
        };

        // Fixed non-app pill footprint (clock + status + center + cpu + desk + 5 gaps).
        let fixed_wings = match compaction {
            DockCompaction::Full => {
                204.0 + 130.0 + dock_center_pill_w + 110.0 + 80.0 + 5.0 * dock_gap
            }
            DockCompaction::Compact => {
                154.0 + 112.0 + dock_center_pill_w + 96.0 + 68.0 + 5.0 * dock_gap
            }
            // SplitStacked places the app strip cleanly on its own tier.
            DockCompaction::SplitStacked => 18.0,
        };
        let dock_max_app_cols =
            (((dock_max_total_w - fixed_wings - 18.0) / 32.0).floor() as usize).clamp(4, 18);

        let clamp_pair = |ideal_w: f32, ideal_h: f32| -> (f32, f32) {
            (
                ideal_w
                    .min(usable_overlay_w)
                    .max(220.0_f32.min(usable_overlay_w)),
                ideal_h
                    .min(usable_overlay_h)
                    .max(140.0_f32.min(usable_overlay_h)),
            )
        };

        let (palette_w, palette_max_h) = match class {
            ViewportClass::Ultrawide => clamp_pair(760.0, 600.0),
            ViewportClass::Standard => clamp_pair(720.0, 560.0),
            ViewportClass::Compact => clamp_pair(660.0, 460.0),
            ViewportClass::Portrait => clamp_pair(680.0, 560.0),
        };

        let (clipboard_strip_w, clipboard_strip_h) = match class {
            ViewportClass::Ultrawide => clamp_pair(1560.0, 280.0),
            ViewportClass::Standard => clamp_pair(1380.0, 268.0),
            ViewportClass::Compact => clamp_pair(1180.0, 232.0),
            ViewportClass::Portrait => clamp_pair(usable_overlay_w, 248.0),
        };
        let clipboard_card_w = match class {
            ViewportClass::Compact => 224.0,
            ViewportClass::Portrait => (clipboard_strip_w * 0.34).clamp(184.0, 240.0),
            _ => 248.0,
        };

        let (audio_panel_w, audio_panel_max_h) = match class {
            ViewportClass::Compact => clamp_pair(420.0, 520.0),
            _ => clamp_pair(440.0, 620.0),
        };

        let (quick_look_w, quick_look_h) = match class {
            ViewportClass::Ultrawide => clamp_pair(880.0, 620.0),
            ViewportClass::Standard => clamp_pair(760.0, 520.0),
            ViewportClass::Compact => clamp_pair(720.0, 480.0),
            ViewportClass::Portrait => clamp_pair(740.0, 580.0),
        };

        let (studio_panel_w, studio_panel_h) = match class {
            ViewportClass::Ultrawide => clamp_pair(680.0, 560.0),
            ViewportClass::Standard => clamp_pair(640.0, 520.0),
            ViewportClass::Compact => clamp_pair(620.0, 496.0),
            ViewportClass::Portrait => clamp_pair(640.0, 540.0),
        };

        let (popup_card_w, popup_card_max_h) = match class {
            ViewportClass::Compact => clamp_pair(340.0, 430.0),
            _ => clamp_pair(360.0, 470.0),
        };

        let widget_gutter = match class {
            ViewportClass::Compact | ViewportClass::Portrait => 12.0,
            _ => 16.0,
        };
        let widget_columns: usize = match class {
            ViewportClass::Ultrawide => 6,
            ViewportClass::Standard => 4,
            ViewportClass::Compact => 3,
            ViewportClass::Portrait => {
                if usable_overlay_w >= 820.0 {
                    3
                } else {
                    2
                }
            }
        };
        let widget_card_w = ((usable_overlay_w.min(1840.0)
            - widget_gutter * (widget_columns.saturating_sub(1) as f32))
            / widget_columns as f32)
            .clamp(168.0, 310.0);

        let font_scale = match class {
            ViewportClass::Compact => 0.95,
            ViewportClass::Ultrawide => 1.04,
            _ => 1.0,
        };

        Self {
            width_px,
            height_px,
            dpi,
            dpi_scale,
            viewport_w,
            viewport_h,
            class,
            compaction,
            safe_margin_x,
            safe_margin_top,
            safe_margin_bottom,
            dock_height,
            dock_pill_height,
            dock_center_pill_w,
            dock_gap,
            dock_max_app_cols,
            dock_max_total_w,
            usable_overlay_w,
            usable_overlay_h,
            palette_w,
            palette_max_h,
            clipboard_strip_w,
            clipboard_strip_h,
            clipboard_card_w,
            audio_panel_w,
            audio_panel_max_h,
            quick_look_w,
            quick_look_h,
            studio_panel_w,
            studio_panel_h,
            popup_card_w,
            popup_card_max_h,
            widget_columns,
            widget_card_w,
            widget_gutter,
            font_scale,
        }
    }

    pub fn for_monitor(m: &Monitor) -> Self {
        let w = (m.bounds.right - m.bounds.left).max(320) as u32;
        let h = (m.bounds.bottom - m.bounds.top).max(240) as u32;
        Self::for_viewport(w, h, m.dpi)
    }

    /// Applies user `dock_scale` and `dock_spacing` from `ThemeTokens` while strictly preserving
    /// zero-overlap and zero-clipping invariants.
    pub fn with_tokens(mut self, tokens: &ThemeTokens) -> Self {
        let optics = tokens.optics.clamped();
        let max_dock_h = (self.viewport_h * 0.22).max(52.0);
        self.dock_pill_height = (self.dock_pill_height * optics.dock_scale).clamp(30.0, 56.0);
        self.dock_height = (self.dock_height * optics.dock_scale).clamp(48.0, max_dock_h);
        self.dock_gap = optics.dock_spacing.clamp(4.0, 18.0);
        self.usable_overlay_h =
            (self.viewport_h - self.safe_margin_top - self.dock_height - self.safe_margin_bottom)
                .max(160.0);
        self.palette_max_h = self.palette_max_h.min(self.usable_overlay_h);
        self.clipboard_strip_h = self.clipboard_strip_h.min(self.usable_overlay_h);
        self.audio_panel_max_h = self.audio_panel_max_h.min(self.usable_overlay_h);
        self.quick_look_h = self.quick_look_h.min(self.usable_overlay_h);
        self.studio_panel_h = self.studio_panel_h.min(self.usable_overlay_h);
        self.popup_card_max_h = self.popup_card_max_h.min(self.usable_overlay_h);
        self
    }

    /// Returns the reserved bottom dock band rectangle in DIPs.
    pub fn dock_band(&self) -> Box2 {
        b(
            self.safe_margin_x,
            self.viewport_h - self.dock_height,
            self.dock_max_total_w,
            self.dock_height,
        )
    }

    /// Clamps any arbitrary overlay `(ideal_w, ideal_h)` to guarantee zero clipping and zero dock overlap.
    pub fn clamp_card(&self, ideal_w: f32, ideal_h: f32) -> (f32, f32) {
        (
            ideal_w.clamp(1.0, self.usable_overlay_w),
            ideal_h.clamp(1.0, self.usable_overlay_h),
        )
    }

    /// Places an overlay cleanly centered inside the non-dock safe area.
    pub fn centered_overlay(&self, ideal_w: f32, ideal_h: f32) -> Box2 {
        let (w, h) = self.clamp_card(ideal_w, ideal_h);
        let x = ((self.viewport_w - w) * 0.5)
            .clamp(self.safe_margin_x, self.viewport_w - self.safe_margin_x - w);
        let y = (self.safe_margin_top + (self.usable_overlay_h - h) * 0.5).clamp(
            self.safe_margin_top,
            self.viewport_h - self.dock_height - self.safe_margin_bottom - h,
        );
        b(x.round(), y.round(), w, h)
    }

    /// Places a flyout/card anchored cleanly above the dock band at `anchor_center_x`.
    pub fn dock_anchored_panel(&self, ideal_w: f32, ideal_h: f32, anchor_center_x: f32) -> Box2 {
        let (w, h) = self.clamp_card(ideal_w, ideal_h);
        let min_x = self.safe_margin_x;
        let max_x = (self.viewport_w - self.safe_margin_x - w).max(min_x);
        let x = (anchor_center_x - w * 0.5).clamp(min_x, max_x);
        let y = (self.viewport_h - self.dock_height - self.safe_margin_bottom - h)
            .max(self.safe_margin_top);
        b(x.round(), y.round(), w, h)
    }

    /// Returns `true` iff `rect` lies strictly within the viewport bounds and does not overlap `dock_band()`.
    pub fn is_non_overlapping(&self, rect: Box2) -> bool {
        let eps = 0.01;
        let in_bounds = rect.x >= -eps
            && rect.y >= -eps
            && rect.x + rect.w <= self.viewport_w + eps
            && rect.y + rect.h <= self.viewport_h + eps;
        let dock = self.dock_band();
        let disjoint_from_dock = rect.y + rect.h <= dock.y + eps
            || rect.y >= dock.y + dock.h - eps
            || rect.x + rect.w <= dock.x + eps
            || rect.x >= dock.x + dock.w - eps;
        in_bounds && disjoint_from_dock
    }
}

// ============================================================================
// Helpers
// ============================================================================

fn sanitize_clamp(v: f32, (min, max): (f32, f32), fallback: f32) -> f32 {
    if v.is_finite() {
        v.clamp(min, max)
    } else {
        fallback
    }
}

fn check_range(field: &'static str, v: f32, (min, max): (f32, f32)) -> Result<(), ThemeError> {
    if !v.is_finite() {
        return Err(ThemeError::NonFiniteToken(field));
    }
    if v < min || v > max {
        return Err(ThemeError::OutOfRange {
            field,
            min,
            max,
            got: v,
        });
    }
    Ok(())
}

fn is_valid_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_TEXT_LEN
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        && !s.starts_with('-')
        && !s.ends_with('-')
}

fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    (a as f32 + (b as f32 - a as f32) * t)
        .round()
        .clamp(0.0, 255.0) as u8
}

fn lerp_argb(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let aa = lerp_u8((a >> 24) as u8, (b >> 24) as u8, t) as u32;
    let rr = lerp_u8((a >> 16) as u8, (b >> 16) as u8, t) as u32;
    let gg = lerp_u8((a >> 8) as u8, (b >> 8) as u8, t) as u32;
    let bb = lerp_u8(a as u8, b as u8, t) as u32;
    (aa << 24) | (rr << 16) | (gg << 8) | bb
}

fn with_alpha(argb: u32, alpha: u8) -> u32 {
    ((alpha as u32) << 24) | (argb & 0x00ff_ffff)
}

fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn write_atomic(path: &Path, data: &[u8]) -> Result<(), ThemeError> {
    let parent = path
        .parent()
        .ok_or_else(|| ThemeError::Io("invalid target path".into()))?;
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(|_| ThemeError::Io("randomness unavailable".into()))?;
    let stem = path.file_name().and_then(|s| s.to_str()).unwrap_or("theme");
    let tmp = parent.join(format!(
        "{stem}.{}.{:016x}.tmp",
        std::process::id(),
        u64::from_le_bytes(nonce)
    ));
    fs::write(&tmp, data).map_err(|e| ThemeError::Io(e.to_string()))?;
    if fs::rename(&tmp, path).is_ok() {
        return Ok(());
    }
    let res = fs::write(path, data).map_err(|e| ThemeError::Io(e.to_string()));
    let _ = fs::remove_file(&tmp);
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn liquid_glass_needs_an_active_blur_for_translucency() {
        let glass = MaterialFamily::LiquidGlass.default_tokens();
        assert_eq!(glass.for_backdrop(true), glass);
        for (_, tint) in glass.surface_stops() {
            assert!((1..255).contains(&(tint >> 24)));
        }
        let mut disabled = glass;
        disabled.optics.frost_sigma = 0.5;
        for fallback in [glass.for_backdrop(false), disabled.for_backdrop(true)] {
            assert_eq!(fallback.optics.frost_sigma, 0.0);
            for ((pos, color), (original_pos, tint)) in fallback
                .surface_stops()
                .into_iter()
                .zip(glass.surface_stops())
            {
                assert_eq!(pos, original_pos);
                assert_eq!(color, tint | 0xff00_0000);
            }
        }
    }

    #[test]
    fn all_six_material_families_validate_and_have_distinct_identities() {
        assert_eq!(MaterialFamily::ALL.len(), 6);
        let mut ids = std::collections::HashSet::new();
        for family in MaterialFamily::ALL {
            assert!(ids.insert(family.id()), "duplicate id {}", family.id());
            assert_eq!(MaterialFamily::from_id(family.id()), Some(family));
            let file = family.preset_file();
            file.validate()
                .unwrap_or_else(|e| panic!("{family:?} preset invalid: {e}"));
            assert!(!family.display_name().is_empty());
            assert!(!family.description().is_empty());
            assert_eq!(file.tokens.surface_stops().len(), 3);
            assert_eq!(file.tokens.rim_stops().len(), 3);
            assert_eq!(file.tokens.prism_glow_stops().len(), 7);
        }
        // OLED Pure Black guarantees #000000 pixel-off stops and zero blur sigma.
        let oled = MaterialFamily::OledPureBlack.default_tokens();
        assert_eq!(oled.palette.surface_top & 0x00ff_ffff, 0);
        assert_eq!(oled.palette.surface_mid & 0x00ff_ffff, 0);
        assert_eq!(oled.palette.surface_bottom & 0x00ff_ffff, 0);
        assert_eq!(oled.optics.frost_sigma, 0.0);
        assert!(
            MaterialFamily::FrostedFrost
                .default_tokens()
                .palette
                .is_light
        );
        assert!(
            !MaterialFamily::NightfallObsidian
                .default_tokens()
                .palette
                .is_light
        );
    }

    #[test]
    fn glinttheme_round_trip_persistence_and_validation() {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "glint-theme-test-{}-{:016x}",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));

        for family in MaterialFamily::ALL {
            let mut theme = family.preset_file();
            theme.tokens.optics.prism_velocity_stretch = 1.4;
            theme.tokens.optics.prism_magnetic_pull = 1.2;
            let json = theme.to_json_pretty().unwrap();
            let decoded = GlintThemeFile::from_json(&json).unwrap();
            assert_eq!(decoded, theme);

            let saved_path = save_theme_to_dir(&dir, &theme).unwrap();
            assert!(saved_path.exists());
            let loaded = load_theme_from_path(&saved_path).unwrap();
            assert_eq!(loaded, theme);
        }

        let listed = list_themes_in_dir(&dir);
        assert_eq!(listed.len(), 6);

        // Reject invalid payloads cleanly.
        let mut bad = MaterialFamily::LiquidGlass.preset_file();
        bad.id = "../escape".into();
        assert_eq!(bad.validate(), Err(ThemeError::InvalidField("id")));

        bad.id = "liquid-glass".into();
        bad.tokens.optics.frost_sigma = 999.0;
        assert!(matches!(
            bad.validate(),
            Err(ThemeError::OutOfRange {
                field: "frost_sigma",
                ..
            })
        ));

        bad.tokens.optics.frost_sigma = f32::NAN;
        assert_eq!(
            bad.validate(),
            Err(ThemeError::NonFiniteToken("frost_sigma"))
        );

        bad.tokens.optics.frost_sigma = 24.0;
        bad.schema_version = 99;
        assert_eq!(
            bad.validate(),
            Err(ThemeError::UnsupportedSchemaVersion(99))
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn solar_adaptive_and_gaming_yield_blur_scaling() {
        let midnight = ThemeTokens::for_solar_hour(1.0);
        let noon = ThemeTokens::for_solar_hour(13.0);
        let dusk = ThemeTokens::for_solar_hour(19.0);
        assert!(!midnight.palette.is_light);
        assert!(noon.palette.is_light);
        assert!(dusk.optics.frost_sigma >= midnight.optics.frost_sigma);
        assert!(dusk.optics.frost_sigma <= noon.optics.frost_sigma);

        let studio = MaterialFamily::LiquidGlass.default_tokens();
        assert_eq!(studio.effective_frost_sigma(1.5, true, false), 0.0);
        assert!(
            studio.effective_frost_sigma(1.0, false, true)
                < studio.effective_frost_sigma(1.0, false, false)
        );
    }

    #[test]
    fn responsive_metrics_guarantees_zero_overlap_across_all_8_resolution_profiles() {
        let profiles = [
            (
                "1280x720@100%",
                1280u32,
                720u32,
                96u32,
                ViewportClass::Compact,
                DockCompaction::Compact,
            ),
            (
                "1366x768@100%",
                1366,
                768,
                96,
                ViewportClass::Compact,
                DockCompaction::Compact,
            ),
            (
                "1920x1080@100%",
                1920,
                1080,
                96,
                ViewportClass::Standard,
                DockCompaction::Full,
            ),
            (
                "1920x1080@125%",
                1920,
                1080,
                120,
                ViewportClass::Standard,
                DockCompaction::Full,
            ),
            (
                "2560x1440@150%",
                2560,
                1440,
                144,
                ViewportClass::Standard,
                DockCompaction::Full,
            ),
            (
                "3440x1440 Ultrawide",
                3440,
                1440,
                96,
                ViewportClass::Ultrawide,
                DockCompaction::Full,
            ),
            (
                "3840x2160@200%",
                3840,
                2160,
                192,
                ViewportClass::Standard,
                DockCompaction::Full,
            ),
            (
                "1080x1920 Portrait",
                1080,
                1920,
                96,
                ViewportClass::Portrait,
                DockCompaction::SplitStacked,
            ),
            (
                "1080x1920 Portrait@150%",
                1080,
                1920,
                144,
                ViewportClass::Portrait,
                DockCompaction::SplitStacked,
            ),
        ];

        for (label, w, h, dpi, expected_class, expected_compaction) in profiles {
            let m = ResponsiveMetrics::for_viewport(w, h, dpi);
            assert_eq!(m.class, expected_class, "{label}");
            assert_eq!(m.compaction, expected_compaction, "{label}");
            assert!(
                m.dock_max_total_w <= m.viewport_w - 2.0 * m.safe_margin_x + 0.01,
                "{label}"
            );
            assert!(m.dock_max_app_cols >= 4, "{label}");

            let dock = m.dock_band();
            assert!(
                dock.x >= 0.0 && dock.x + dock.w <= m.viewport_w + 0.01,
                "{label}"
            );
            assert!(
                dock.y >= 0.0 && dock.y + dock.h <= m.viewport_h + 0.01,
                "{label}"
            );

            for (name, rect) in [
                ("palette", m.centered_overlay(m.palette_w, m.palette_max_h)),
                (
                    "clipboard",
                    m.dock_anchored_panel(
                        m.clipboard_strip_w,
                        m.clipboard_strip_h,
                        m.viewport_w * 0.5,
                    ),
                ),
                (
                    "audio",
                    m.dock_anchored_panel(
                        m.audio_panel_w,
                        m.audio_panel_max_h,
                        m.viewport_w * 0.15,
                    ),
                ),
                (
                    "quick_look",
                    m.centered_overlay(m.quick_look_w, m.quick_look_h),
                ),
                (
                    "studio",
                    m.centered_overlay(m.studio_panel_w, m.studio_panel_h),
                ),
                (
                    "popup_left",
                    m.dock_anchored_panel(m.popup_card_w, m.popup_card_max_h, 0.0),
                ),
                (
                    "popup_right",
                    m.dock_anchored_panel(m.popup_card_w, m.popup_card_max_h, m.viewport_w),
                ),
                ("oversized_stress", m.centered_overlay(4000.0, 4000.0)),
            ] {
                assert!(
                    m.is_non_overlapping(rect),
                    "{label} surface `{name}` clipped or overlapped dock: rect={rect:?}, dock={dock:?}, vp={}x{}",
                    m.viewport_w,
                    m.viewport_h
                );
            }

            // Applying extreme user optical scales must still preserve zero overlap.
            let mut big_tokens = MaterialFamily::LiquidGlass.default_tokens();
            big_tokens.optics.dock_scale = 1.35;
            big_tokens.optics.dock_spacing = 18.0;
            let scaled = m.with_tokens(&big_tokens);
            let card = scaled.dock_anchored_panel(
                scaled.studio_panel_w,
                scaled.studio_panel_h,
                scaled.viewport_w * 0.5,
            );
            assert!(
                scaled.is_non_overlapping(card),
                "{label} scaled studio overlapped"
            );
        }
    }
}
