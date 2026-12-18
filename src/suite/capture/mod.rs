#![allow(dead_code)] // Consumed across Wave 2–4 suite integration & command palette dispatch.
//! Glint 1.0 Capture Studio, Color/Ruler, Batch Converter & Dynamic Wallpaper Domain
//! (`#5`, `#26`, `#37`, `#40`).
//!
//! Exports all four production-quality native Rust + Win32/WinRT subsystems:
//! - [`capture_studio`]: `#5` Glint Capture Studio (Instant Snip, 60fps H.264/GIF Clip,
//!   Vector Annotations + Pixelate/Blur Redaction, Pin-to-Screen, Live WinRT OCR, Pretty Share)
//! - [`color_ruler`]: `#26` Screen Color Picker, `128px` Crystal Loupe, OKLCH/Tailwind/WCAG 2.1,
//!   and `<0.5ms` Sobel Edge-Snapping Pixel Ruler
//! - [`batch_convert`]: `#37` Native Multi-Threaded WIC Batch Converter, EXIF/PNG Metadata
//!   Stripper, Discord `<8 MB` Optimizer, Pure-Rust `Images -> PDF` & `PDF Merge`
//! - [`wallpaper_engine`]: `#40` Ambient Wallpaper Reactive Engine (`IDesktopWallpaper` + `<8ms`
//!   Median-Cut Palette -> `ThemeTokens`) & Dynamic 5-Phase Solar Day/Night Wallpapers

pub mod batch_convert;
pub mod capture_studio;
pub mod color_ruler;
pub mod wallpaper_engine;

use crate::{
    suite::{
        bus::DirtyFlags, ActionOutcome, FeatureHealth, FeatureId, FeatureRuntime, SuiteAction,
    },
    theme_studio::{MaterialFamily, ResponsiveMetrics, ThemeTokens},
};
use std::path::PathBuf;

#[allow(unused_imports)]
pub use batch_convert::{
    build_pdf_from_images, compress_image_to_byte_budget, format_bytes, format_savings_badge,
    merge_pdfs, strip_jpeg_metadata, strip_png_metadata, BatchConverterController,
    BatchConverterLayout, BatchItemResult, BatchPreset, BatchSummary, BudgetCompressResult,
    DEFAULT_RESIZE_MAX_EDGE, DISCORD_TARGET_BYTES,
};
#[allow(unused_imports)]
pub use capture_studio::{
    apply_annotation, apply_frosted_blur_redact, apply_pixelate_redact,
    capture_active_window_bounds, capture_monitor_dxgi, capture_rect_bitblt, capture_screen_freeze,
    compose_pretty_share, copy_png_to_clipboard, decode_image_file_wic, decode_image_wic,
    encode_animated_gif, encode_image_wic, encode_png_wic, export_pretty_share_png, run_live_ocr,
    Annotation, AnnotationStack, AnnotationTool, CaptureOverlayLayout, CaptureRecorder,
    CaptureRegion, CaptureSourceKind, CaptureStudioController, CaptureToolbarAction, CursorRipple,
    FreezeFrame, MfH264Session, OcrExtraction, OcrLineBox, OcrWordBox, PinToScreenManager,
    PinnedCaptureCard, PrettyBackdrop, PrettyShareConfig, RecordingConfig, RecordingFormat,
    RecordingSummary, RedactStyle, RgbaImage, ToolbarSlot, WicContainerFormat,
};
#[allow(unused_imports)]
pub use color_ruler::{
    compute_loupe_layout, measure_edges_sobel, nearest_tailwind_token, srgb_to_oklab,
    wcag_contrast_ratio, wcag_relative_luminance, ColorCopyFormat, ColorPaletteHistory,
    ColorRulerController, ColorRulerMode, ColorSample, CrystalLoupeConfig, CrystalLoupeSample,
    PixelRulerMeasurement, RulerGuideSegment, TailwindMatch, WcagContrastReport, WcagGrade,
    CRYSTAL_LOUPE_DIAMETER_DIP, MAX_LOUPE_ZOOM, MAX_PALETTE_SWATCHES, MIN_LOUPE_ZOOM,
};
#[allow(unused_imports)]
pub use wallpaper_engine::{
    evaluate_solar_state, extract_wallpaper_palette, harmonize_accent_for_theme,
    render_solar_wallpaper_frame, solar_elevation_deg, CustomSolarPack, MemoryWallpaperBackend,
    MonitorWallpaper, PaletteSwatch, SolarPackId, SolarPhase, SolarState, WallpaperBackend,
    WallpaperEngineController, WallpaperPalette, WallpaperStudioLayout, WallpaperSyncOutcome,
    Win32DesktopWallpaper,
};

/// Canonical list of the 4 Glint 1.0 features owned by the Capture & Visual domain.
pub const OWNED_FEATURES: [FeatureId; 4] = [
    FeatureId::F05CaptureStudio,
    FeatureId::F26ColorPickerRuler,
    FeatureId::F37BatchConverter,
    FeatureId::F40WallpaperReactive,
];

/// Stateful runtime controller for the Capture & Visual domain (`#5`, `#26`, `#37`, `#40`).
pub struct CaptureDomain {
    pub capture: CaptureStudioController,
    pub color_ruler: ColorRulerController,
    pub batch: BatchConverterController,
    pub wallpaper: WallpaperEngineController,
    /// When `false`, skips live Win32 display/desktop mutations (ideal for deterministic tests).
    pub execute_win32: bool,
    last_metrics: Option<ResponsiveMetrics>,
}

impl Default for CaptureDomain {
    fn default() -> Self {
        Self::new()
    }
}

impl CaptureDomain {
    /// Creates a production `CaptureDomain` wired for real Win32/WinRT execution.
    pub fn new() -> Self {
        Self {
            capture: CaptureStudioController::new(),
            color_ruler: ColorRulerController::new(),
            batch: BatchConverterController::new(),
            wallpaper: WallpaperEngineController::new(),
            execute_win32: true,
            last_metrics: None,
        }
    }

    /// Creates a deterministic non-Win32 `CaptureDomain` for isolated unit tests & simulation.
    pub fn new_headless() -> Self {
        Self {
            execute_win32: false,
            ..Self::new()
        }
    }

    pub fn set_viewport_metrics(&mut self, metrics: ResponsiveMetrics) {
        self.last_metrics = Some(metrics);
    }

    pub fn viewport_metrics(&self) -> ResponsiveMetrics {
        self.last_metrics
            .unwrap_or_else(|| ResponsiveMetrics::for_viewport(1920, 1080, 96))
    }

    fn set_feature_enabled(&mut self, feature: FeatureId, enabled: bool) -> ActionOutcome {
        match feature {
            FeatureId::F05CaptureStudio => {
                self.capture.enabled = enabled;
                if !enabled {
                    self.capture.cancel();
                }
                ActionOutcome::handled(
                    feature,
                    format!(
                        "Capture Studio {}",
                        if enabled { "enabled" } else { "disabled" }
                    ),
                    DirtyFlags::SUITE_CONFIG | DirtyFlags::DOCK,
                )
            }
            FeatureId::F26ColorPickerRuler => {
                self.color_ruler.enabled = enabled;
                if !enabled {
                    self.color_ruler.dismiss();
                }
                ActionOutcome::handled(
                    feature,
                    format!(
                        "Color Picker & Ruler {}",
                        if enabled { "enabled" } else { "disabled" }
                    ),
                    DirtyFlags::SUITE_CONFIG | DirtyFlags::DOCK,
                )
            }
            FeatureId::F37BatchConverter => {
                self.batch.enabled = enabled;
                ActionOutcome::handled(
                    feature,
                    format!(
                        "Batch Converter {}",
                        if enabled { "enabled" } else { "disabled" }
                    ),
                    DirtyFlags::SUITE_CONFIG | DirtyFlags::POCKET,
                )
            }
            FeatureId::F40WallpaperReactive => {
                self.wallpaper.enabled = enabled;
                ActionOutcome::handled(
                    feature,
                    format!(
                        "Wallpaper Reactive Engine {}",
                        if enabled { "enabled" } else { "disabled" }
                    ),
                    DirtyFlags::SUITE_CONFIG | DirtyFlags::THEME,
                )
            }
            _ => ActionOutcome::Unhandled,
        }
    }

    fn handle_custom(
        &mut self,
        feature: FeatureId,
        command: &str,
        payload: Option<&str>,
    ) -> ActionOutcome {
        let cmd = command.trim().to_ascii_lowercase();
        match (feature, cmd.as_str()) {
            (FeatureId::F05CaptureStudio, "cancel") => {
                self.capture.cancel();
                ActionOutcome::handled(
                    feature,
                    "Capture Studio session cancelled",
                    DirtyFlags::DOCK,
                )
            }
            (FeatureId::F05CaptureStudio, "ocr") => match self.capture.run_ocr_on_current() {
                Ok(res) => ActionOutcome::handled(
                    feature,
                    format!("OCR extracted {} line(s)", res.lines.len()),
                    DirtyFlags::CLIPBOARD,
                ),
                Err(e) => ActionOutcome::rejected(feature, e),
            },
            (FeatureId::F05CaptureStudio, "pin") => {
                let title = payload
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Pinned Snip");
                match self.capture.pin_current(title, (96.0, 96.0)) {
                    Ok(id) => ActionOutcome::handled(
                        feature,
                        format!("pinned capture card #{id}"),
                        DirtyFlags::DOCK,
                    ),
                    Err(e) => ActionOutcome::rejected(feature, e),
                }
            }
            (FeatureId::F05CaptureStudio, "pretty_share") => {
                match self.capture.export_current_pretty_png() {
                    Ok(bytes) => ActionOutcome::handled(
                        feature,
                        format!(
                            "Pretty Share PNG composed ({})",
                            format_bytes(bytes.len() as u64)
                        ),
                        DirtyFlags::CLIPBOARD,
                    ),
                    Err(e) => ActionOutcome::rejected(feature, e),
                }
            }
            (FeatureId::F26ColorPickerRuler, "dismiss") => {
                self.color_ruler.dismiss();
                ActionOutcome::handled(feature, "Color Picker & Ruler dismissed", DirtyFlags::DOCK)
            }
            (FeatureId::F26ColorPickerRuler, "clear_history") => {
                self.color_ruler.history.clear();
                ActionOutcome::handled(feature, "cleared 8-swatch color history", DirtyFlags::DOCK)
            }
            (FeatureId::F40WallpaperReactive, "set_solar_pack") => {
                let Some(pack) = payload.and_then(SolarPackId::from_id) else {
                    return ActionOutcome::rejected(
                        feature,
                        "unknown solar pack (expected nightfall-peaks, alpine-glacier, or horizon-dunes)",
                    );
                };
                self.wallpaper.active_pack = pack;
                ActionOutcome::handled(
                    feature,
                    format!("active solar pack set to {}", pack.display_name()),
                    DirtyFlags::THEME | DirtyFlags::DOCK,
                )
            }
            (FeatureId::F40WallpaperReactive, "evaluate_solar") => {
                let hour = payload
                    .and_then(|p| p.trim().parse::<f64>().ok())
                    .unwrap_or(12.0);
                let solar = evaluate_solar_state(172, hour, self.wallpaper.latitude_deg);
                self.wallpaper.last_solar = Some(solar);
                ActionOutcome::handled(
                    feature,
                    format!(
                        "solar phase {} ({:.1}°) -> {}",
                        solar.phase.label(),
                        solar.elevation_deg,
                        solar.recommended_family.display_name()
                    ),
                    DirtyFlags::THEME | DirtyFlags::DOCK,
                )
            }
            (FeatureId::F40WallpaperReactive, "analyze_wallpaper") => {
                if !self.execute_win32 {
                    return ActionOutcome::rejected(
                        feature,
                        "live IDesktopWallpaper disabled in headless mode",
                    );
                }
                let backend = Win32DesktopWallpaper;
                match self
                    .wallpaper
                    .analyze_current_wallpaper(&backend, ThemeTokens::default())
                {
                    Ok((pal, _)) => ActionOutcome::handled(
                        feature,
                        format!(
                            "extracted wallpaper palette (#{:06X} in {:.1}ms)",
                            pal.harmonized_accent_rgb, pal.extraction_ms
                        ),
                        DirtyFlags::THEME | DirtyFlags::DOCK | DirtyFlags::WIDGETS,
                    ),
                    Err(e) => ActionOutcome::rejected(feature, e),
                }
            }
            (FeatureId::F40WallpaperReactive, "toggle_reactive_tint") => {
                self.wallpaper.reactive_tint_enabled = !self.wallpaper.reactive_tint_enabled;
                ActionOutcome::handled(
                    feature,
                    format!(
                        "wallpaper reactive tint {}",
                        if self.wallpaper.reactive_tint_enabled {
                            "enabled"
                        } else {
                            "disabled"
                        }
                    ),
                    DirtyFlags::THEME | DirtyFlags::DOCK,
                )
            }
            _ => ActionOutcome::rejected(
                feature,
                format!("unsupported capture custom command `{command}`"),
            ),
        }
    }
}

impl FeatureRuntime for CaptureDomain {
    fn domain_name(&self) -> &'static str {
        "capture"
    }

    fn owned_features(&self) -> &'static [FeatureId] {
        &OWNED_FEATURES
    }

    fn handle_action(&mut self, action: &SuiteAction) -> ActionOutcome {
        match action {
            SuiteAction::StartCapture { mode } => {
                match self.capture.start_capture(*mode, self.execute_win32) {
                    Ok(msg) => ActionOutcome::handled(
                        FeatureId::F05CaptureStudio,
                        msg,
                        DirtyFlags::DOCK | DirtyFlags::CENTER_PILL,
                    ),
                    Err(e) => ActionOutcome::rejected(FeatureId::F05CaptureStudio, e),
                }
            }
            SuiteAction::StartColorPicker => {
                match self.color_ruler.start_color_picker(self.execute_win32) {
                    Ok(msg) => ActionOutcome::handled(
                        FeatureId::F26ColorPickerRuler,
                        msg,
                        DirtyFlags::DOCK,
                    ),
                    Err(e) => ActionOutcome::rejected(FeatureId::F26ColorPickerRuler, e),
                }
            }
            SuiteAction::StartPixelRuler => {
                match self.color_ruler.start_pixel_ruler(self.execute_win32) {
                    Ok(msg) => ActionOutcome::handled(
                        FeatureId::F26ColorPickerRuler,
                        msg,
                        DirtyFlags::DOCK,
                    ),
                    Err(e) => ActionOutcome::rejected(FeatureId::F26ColorPickerRuler, e),
                }
            }
            SuiteAction::BatchConvertFiles { paths, preset } => {
                let inputs: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
                let Some(parsed) = BatchPreset::from_slug(preset, None) else {
                    return ActionOutcome::rejected(
                        FeatureId::F37BatchConverter,
                        format!("unknown batch preset `{preset}`"),
                    );
                };
                match self.batch.run_batch(&inputs, None, &parsed) {
                    Ok(summary) => ActionOutcome::handled(
                        FeatureId::F37BatchConverter,
                        format!(
                            "converted {}/{} file(s): {}",
                            summary.succeeded_count,
                            summary.items.len(),
                            summary.format_badge()
                        ),
                        DirtyFlags::POCKET | DirtyFlags::CENTER_PILL,
                    ),
                    Err(e) => ActionOutcome::rejected(FeatureId::F37BatchConverter, e),
                }
            }
            SuiteAction::OpenFeature { feature } if OWNED_FEATURES.contains(feature) => {
                match *feature {
                    FeatureId::F05CaptureStudio => {
                        match self
                            .capture
                            .start_capture(crate::suite::CaptureKind::Region, self.execute_win32)
                        {
                            Ok(msg) => ActionOutcome::handled(*feature, msg, DirtyFlags::DOCK),
                            Err(e) => ActionOutcome::rejected(*feature, e),
                        }
                    }
                    FeatureId::F26ColorPickerRuler => {
                        match self.color_ruler.start_color_picker(self.execute_win32) {
                            Ok(msg) => ActionOutcome::handled(*feature, msg, DirtyFlags::DOCK),
                            Err(e) => ActionOutcome::rejected(*feature, e),
                        }
                    }
                    FeatureId::F37BatchConverter => ActionOutcome::handled(
                        *feature,
                        format!(
                            "Batch Converter ready ({} threads, {} saved lifetime)",
                            self.batch.max_threads,
                            format_bytes(self.batch.total_bytes_saved_lifetime)
                        ),
                        DirtyFlags::POCKET,
                    ),
                    FeatureId::F40WallpaperReactive => {
                        let solar = evaluate_solar_state(172, 12.0, self.wallpaper.latitude_deg);
                        self.wallpaper.last_solar = Some(solar);
                        let mut backend = MemoryWallpaperBackend::default();
                        let _ = self.wallpaper.update_solar_and_sync(
                            &mut backend,
                            172,
                            12.0,
                            None,
                            (128, 72),
                            MaterialFamily::SolarAdaptive,
                        );
                        ActionOutcome::handled(
                            *feature,
                            format!(
                                "Wallpaper Engine ready (pack `{}`, phase {})",
                                self.wallpaper.active_pack.display_name(),
                                solar.phase.label()
                            ),
                            DirtyFlags::THEME | DirtyFlags::DOCK,
                        )
                    }
                    _ => ActionOutcome::Unhandled,
                }
            }
            SuiteAction::ToggleFeature { feature } if OWNED_FEATURES.contains(feature) => {
                let current = match *feature {
                    FeatureId::F05CaptureStudio => self.capture.enabled,
                    FeatureId::F26ColorPickerRuler => self.color_ruler.enabled,
                    FeatureId::F37BatchConverter => self.batch.enabled,
                    FeatureId::F40WallpaperReactive => self.wallpaper.enabled,
                    _ => return ActionOutcome::Unhandled,
                };
                self.set_feature_enabled(*feature, !current)
            }
            SuiteAction::SetFeatureEnabled { feature, enabled }
                if OWNED_FEATURES.contains(feature) =>
            {
                self.set_feature_enabled(*feature, *enabled)
            }
            SuiteAction::Custom {
                feature,
                command,
                payload,
            } if OWNED_FEATURES.contains(feature) => {
                self.handle_custom(*feature, command, payload.as_deref())
            }
            _ => ActionOutcome::Unhandled,
        }
    }

    fn health_report(&self) -> Vec<FeatureHealth> {
        let f05 = if !self.capture.enabled {
            FeatureHealth::disabled(FeatureId::F05CaptureStudio, "Capture Studio disabled")
        } else if self.capture.recorder.is_recording() {
            FeatureHealth::active(
                FeatureId::F05CaptureStudio,
                format!(
                    "recording ({} frames, {} pinned)",
                    self.capture.recorder.frames_recorded(),
                    self.capture.pins.cards().len()
                ),
            )
        } else if self.capture.is_session_active() || !self.capture.pins.cards().is_empty() {
            FeatureHealth::active(
                FeatureId::F05CaptureStudio,
                format!(
                    "active ({} pinned card(s))",
                    self.capture.pins.cards().len()
                ),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F05CaptureStudio,
                "ready (DXGI/BitBlt snip, annotations, WinRT OCR, 60fps H.264/GIF, Pin)",
            )
        };

        let f26 = if !self.color_ruler.enabled {
            FeatureHealth::disabled(
                FeatureId::F26ColorPickerRuler,
                "Color Picker & Ruler disabled",
            )
        } else if self.color_ruler.is_active() {
            FeatureHealth::active(
                FeatureId::F26ColorPickerRuler,
                format!(
                    "{:?} active ({} swatches in history)",
                    self.color_ruler.mode,
                    self.color_ruler.history.swatches().len()
                ),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F26ColorPickerRuler,
                format!(
                    "ready (128px {}× loupe, OKLCH/WCAG, <0.5ms Sobel ruler)",
                    self.color_ruler.loupe.zoom
                ),
            )
        };

        let f37 = if !self.batch.enabled {
            FeatureHealth::disabled(FeatureId::F37BatchConverter, "Batch Converter disabled")
        } else if let Some(ref last) = self.batch.last_summary {
            FeatureHealth::active(
                FeatureId::F37BatchConverter,
                format!(
                    "last batch {}/{} ({})",
                    last.succeeded_count,
                    last.items.len(),
                    last.format_badge()
                ),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F37BatchConverter,
                format!(
                    "ready ({} threads offline WIC, EXIF strip, <8MB Discord, PDF tools)",
                    self.batch.max_threads
                ),
            )
        };

        let f40 = if !self.wallpaper.enabled {
            FeatureHealth::disabled(
                FeatureId::F40WallpaperReactive,
                "Wallpaper Reactive Engine disabled",
            )
        } else if let Some(solar) = self.wallpaper.last_solar {
            FeatureHealth::active(
                FeatureId::F40WallpaperReactive,
                format!(
                    "{} · {} ({:.1}°)",
                    self.wallpaper.active_pack.display_name(),
                    solar.phase.label(),
                    solar.elevation_deg
                ),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F40WallpaperReactive,
                format!(
                    "ready (IDesktopWallpaper, <8ms median-cut, pack `{}`)",
                    self.wallpaper.active_pack.display_name()
                ),
            )
        };

        vec![f05, f26, f37, f40]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        paint::b,
        suite::{CaptureKind, DomainStatus},
    };
    use std::fs;

    #[test]
    fn capture_domain_wires_all_four_features_and_actions() {
        let mut domain = CaptureDomain::new_headless();
        assert_eq!(domain.domain_name(), "capture");
        assert_eq!(domain.owned_features(), &OWNED_FEATURES);
        assert_eq!(
            domain.handle_action(&SuiteAction::ToggleMicMute),
            ActionOutcome::Unhandled
        );

        let h0 = domain.health_report();
        assert_eq!(h0.len(), 4);
        assert!(h0.iter().all(|h| h.status == DomainStatus::Ready));

        // #5 Capture Studio
        let r5 = domain.handle_action(&SuiteAction::StartCapture {
            mode: CaptureKind::Region,
        });
        assert!(r5.is_handled());
        domain.capture.begin_with_frame(
            CaptureKind::Region,
            FreezeFrame {
                image: RgbaImage::filled(80, 60, [20, 30, 48, 255]).unwrap(),
                origin_px: (0, 0),
                source: CaptureSourceKind::Synthetic,
                capture_ms: 0.4,
            },
        );
        let pin_out = domain.handle_action(&SuiteAction::Custom {
            feature: FeatureId::F05CaptureStudio,
            command: "pin".into(),
            payload: Some("Spec Card".into()),
        });
        assert!(pin_out.is_handled());
        assert_eq!(domain.capture.pins.cards().len(), 1);

        let pretty_out = domain.handle_action(&SuiteAction::Custom {
            feature: FeatureId::F05CaptureStudio,
            command: "pretty_share".into(),
            payload: None,
        });
        assert!(pretty_out.is_handled());

        // #26 Color Picker & Ruler
        assert!(domain
            .handle_action(&SuiteAction::StartColorPicker)
            .is_handled());
        assert_eq!(domain.color_ruler.mode, ColorRulerMode::ColorPicker);
        assert!(domain
            .handle_action(&SuiteAction::StartPixelRuler)
            .is_handled());
        assert_eq!(domain.color_ruler.mode, ColorRulerMode::PixelRuler);

        // #37 Batch Converter via SuiteAction::BatchConvertFiles
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "glint-domain-batch-{}-{:016x}",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));
        fs::create_dir_all(&dir).unwrap();
        let src_png = dir.join("sample.png");
        let img = RgbaImage::filled(64, 64, [116, 185, 255, 255]).unwrap();
        fs::write(&src_png, encode_png_wic(&img).unwrap()).unwrap();
        let batch_out = domain.handle_action(&SuiteAction::BatchConvertFiles {
            paths: vec![src_png.to_string_lossy().into_owned()],
            preset: "to_jpg".into(),
        });
        assert!(batch_out.is_handled(), "{batch_out:?}");

        // #40 Wallpaper Reactive Engine
        let pack_out = domain.handle_action(&SuiteAction::Custom {
            feature: FeatureId::F40WallpaperReactive,
            command: "set_solar_pack".into(),
            payload: Some("horizon-dunes".into()),
        });
        assert!(pack_out.is_handled());
        assert_eq!(domain.wallpaper.active_pack, SolarPackId::HorizonDunes);
        let solar_out = domain.handle_action(&SuiteAction::Custom {
            feature: FeatureId::F40WallpaperReactive,
            command: "evaluate_solar".into(),
            payload: Some("19.0".into()),
        });
        assert!(solar_out.is_handled());

        // All 4 features now Active.
        let h1 = domain.health_report();
        assert!(
            h1.iter().all(|h| h.status == DomainStatus::Active),
            "{h1:?}"
        );

        // Toggling disables cleanly.
        for feat in OWNED_FEATURES {
            assert!(domain
                .handle_action(&SuiteAction::SetFeatureEnabled {
                    feature: feat,
                    enabled: false,
                })
                .is_handled());
        }
        let h2 = domain.health_report();
        assert!(h2.iter().all(|h| h.status == DomainStatus::Disabled));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn all_nine_viewport_layouts_guarantee_zero_clipping_and_zero_dock_overlap() {
        let viewports = [
            ("1280x720@100%", 1280u32, 720u32, 96u32),
            ("1366x768@100%", 1366, 768, 96),
            ("1920x1080@100%", 1920, 1080, 96),
            ("1920x1080@125%", 1920, 1080, 120),
            ("2560x1440@150%", 2560, 1440, 144),
            ("3440x1440 Ultrawide", 3440, 1440, 96),
            ("3840x2160@200%", 3840, 2160, 192),
            ("1080x1920 Portrait@100%", 1080, 1920, 96),
            ("1080x1920 Portrait@150%", 1080, 1920, 144),
        ];

        let pin_card = PinnedCaptureCard {
            id: 1,
            title: "Reference".into(),
            image: RgbaImage::filled(480, 320, [20, 30, 50, 255]).unwrap(),
            pos_dip: (4000.0, 4000.0), // Stress out-of-bounds clamping
            scale: 1.25,
            opacity: 0.85,
            always_on_top: true,
            hwnd: None,
        };

        for (label, w, h, dpi) in viewports {
            let m = ResponsiveMetrics::for_viewport(w, h, dpi);

            // 1. Capture Studio overlay across centered, bottom-near-dock, and fullscreen selections.
            for (sel_name, sel) in [
                (
                    "centered",
                    b(m.viewport_w * 0.25, m.viewport_h * 0.25, 420.0, 260.0),
                ),
                (
                    "bottom_edge",
                    b(m.viewport_w * 0.5, m.viewport_h - 10.0, 360.0, 240.0),
                ),
                ("fullscreen_stress", b(0.0, 0.0, m.viewport_w, m.viewport_h)),
            ] {
                let lay = CaptureOverlayLayout::compute(sel, &m);
                assert!(
                    m.is_non_overlapping(lay.selection_rect),
                    "{label} capture selection `{sel_name}` overlapped: {:?}",
                    lay.selection_rect
                );
                assert!(
                    m.is_non_overlapping(lay.dimension_pill_rect),
                    "{label} capture badge `{sel_name}` overlapped: {:?}",
                    lay.dimension_pill_rect
                );
                assert!(
                    m.is_non_overlapping(lay.toolbar_rect),
                    "{label} capture toolbar `{sel_name}` overlapped: {:?}",
                    lay.toolbar_rect
                );
                assert_eq!(lay.slots.len(), CaptureToolbarAction::ALL.len());
            }

            // 2. Pinned Capture Card clamped safely.
            let pin_rect = pin_card.layout_rect(&m);
            assert!(
                m.is_non_overlapping(pin_rect),
                "{label} pinned card overlapped: {pin_rect:?}"
            );

            // 3. Crystal Loupe + format chip at all 4 screen corners + center.
            for cursor in [
                (0, 0),
                (w as i32 - 1, 0),
                (0, h as i32 - 1),
                (w as i32 - 1, h as i32 - 1),
                ((w / 2) as i32, (h / 2) as i32),
            ] {
                let (loupe_rect, chip_rect) =
                    compute_loupe_layout(cursor, CRYSTAL_LOUPE_DIAMETER_DIP, &m);
                assert!(
                    m.is_non_overlapping(loupe_rect),
                    "{label} loupe at {cursor:?} overlapped: {loupe_rect:?}"
                );
                assert!(
                    m.is_non_overlapping(chip_rect),
                    "{label} loupe chip at {cursor:?} overlapped: {chip_rect:?}"
                );
            }

            // 4. Batch Converter & Wallpaper Studio cards.
            let batch_lay = BatchConverterLayout::compute(&m);
            assert!(
                m.is_non_overlapping(batch_lay.card_rect),
                "{label} batch converter card overlapped: {:?}",
                batch_lay.card_rect
            );
            let wall_lay = WallpaperStudioLayout::compute(&m);
            assert!(
                m.is_non_overlapping(wall_lay.card_rect),
                "{label} wallpaper studio card overlapped: {:?}",
                wall_lay.card_rect
            );

            // 5. Extreme ThemeTokens optical scaling preserves zero overlap.
            let mut extreme = MaterialFamily::LiquidGlass.default_tokens();
            extreme.optics.dock_scale = 1.35;
            extreme.optics.dock_spacing = 18.0;
            let scaled = m.with_tokens(&extreme);
            let scaled_cap =
                CaptureOverlayLayout::compute(b(0.0, scaled.viewport_h, 500.0, 300.0), &scaled);
            assert!(
                scaled.is_non_overlapping(scaled_cap.toolbar_rect),
                "{label} scaled toolbar"
            );
            assert!(
                scaled.is_non_overlapping(pin_card.layout_rect(&scaled)),
                "{label} scaled pin"
            );
        }
    }
}
