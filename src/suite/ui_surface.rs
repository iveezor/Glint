#![allow(dead_code)] // Wave 4B interactive Glint 1.0 Suite Studio Direct2D surface.
//! Interactive Glint 1.0 Suite Studio Surface (`Mode::Suite(SuitePanelTab)`).
//!
//! Renders a responsive, `ThemeTokens`-styled Nightfall glass control center directly in Direct2D
//! with 6 interactive tabs covering ALL 50 Glint 1.0 features:
//! - `Overview`: Live 50/50 Feature Health Matrix & 1-click toggles + Hardware `PerfTier` & Gaming Auto-Yield (`#20`)
//! - `Material`: `#11` Material & Theme Studio (6 live clickable Material Family swatches, optical sliders, `.glinttheme` export/reload)
//! - `Clipboard`: `#2` Clipboard & Visual Asset Vault (visual cards w/ color swatches, OCR/code/link badges, filter pills, pin/copy)
//! - `Audio`: `#3` & `#39` Audio Studio (live stereo VU meters polled strictly while open, output switcher, per-app sliders, Mic Guard, BT Hi-Fi A2DP Lock)
//! - `Displays`: `#9` & `#40` External Monitor DDC/CI Studio (brightness/input chips, `Link All`, Circadian Night Shift `6500K <-> 2700K`, Wallpaper/Solar)
//! - `Tools`: Interactive launchers & live status cards for `#4, #5, #7, #8, #10, #12, #13, #15, #19, #21, #22, #23–#50`.

use crate::{
    model::{Action, State},
    paint::{b, inset, tile_surface, Box2, Canvas, BLUE, GOLD, HOVER, TILE},
    suite::{
        overlays::{live_activity::PillLayer, prism_pet::CompanionGeometry},
        perf::PerfTier,
        runtime::SuiteRuntime,
        vaults::clipboard_vault::{ClipContentKind, ClipFilterTab},
        CaptureKind, DomainStatus, FeatureHealth, FeatureId, PowerAction,
    },
    theme_studio::{MaterialFamily, ResponsiveMetrics, ThemeTokens},
    ui::Hits,
};

pub const SUITE_PANEL_W: f32 = 700.0;
pub const SUITE_PANEL_H: f32 = 540.0;
pub const OVERVIEW_PER_PAGE: usize = 8;
pub const TOOLS_TOTAL_PAGES: usize = 2;

/// Active tab inside Glint 1.0 Suite Studio (`Mode::Suite(tab)`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SuitePanelTab {
    #[default]
    Overview,
    Material,
    Clipboard,
    Audio,
    Displays,
    Tools,
}

impl SuitePanelTab {
    pub const ALL: [Self; 6] = [
        Self::Overview,
        Self::Material,
        Self::Clipboard,
        Self::Audio,
        Self::Displays,
        Self::Tools,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Material => "Material",
            Self::Clipboard => "Clipboard",
            Self::Audio => "Audio",
            Self::Displays => "Displays",
            Self::Tools => "Tools",
        }
    }

    pub const fn glyph(self) -> &'static str {
        match self {
            Self::Overview => "\u{e80f}",
            Self::Material => "\u{e790}",
            Self::Clipboard => "\u{e77f}",
            Self::Audio => "\u{e9e9}",
            Self::Displays => "\u{e7f8}",
            Self::Tools => "\u{e90f}",
        }
    }
}

/// Zero-allocation `Copy` UI command enum embedded inside `crate::model::Action::Suite`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuiteUiCmd {
    DetailRow(usize),
    DetailKey(u16),
    OpenTab(SuitePanelTab),
    OverviewPage(i8),
    ToolsPage(i8),
    ToggleFeature(FeatureId),
    TriggerFeature(FeatureId),
    SelectMaterial(MaterialFamily),
    AdjustFrost(i8),
    AdjustRim(i8),
    AdjustCorner(i8),
    AdjustDockScale(i8),
    AdjustPrismStretch(i8),
    ExportTheme,
    ReloadSavedTheme,
    ClipboardFilter(u8),
    ClipboardPaste(usize),
    ClipboardPin(usize),
    ClipboardClear,
    AudioToggleMic,
    AudioToggleA2dpLock,
    AudioSelectDevice(usize),
    AudioAppVolume(usize, i8),
    AudioToggleAppMute(usize),
    DisplayBrightness(usize, i8),
    DisplayInput(usize, u16),
    DisplayToggleLinkAll,
    NightShiftDelta(i16),
    NightShiftReset,
    WallpaperToggleReactive,
    WallpaperNextSolarPack,
    ApplyWorkspace(u8),
    StartCapture(CaptureKind),
    TriggerPower(PowerAction),
    ToggleKeepAwake,
    TogglePresentation,
    ToggleGamingYield,
    ToggleStreamerShield,
    TogglePanicBlur,
    ToggleTopBar,
    ToggleVisualizer,
    ToggleAcoustics,
    ToggleEyeCare,
    TogglePrismPet,
    TriggerPrismCelebrate,
    CopyPaletteAnswer,
    ActivityToggleConsumers,
    ActivityEcoProcess(u32),
}

/// Live Command Palette Answer Card snapshot rendered at top of `Mode::Search`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PaletteAnswerUi {
    pub badge: String,
    pub primary: String,
    pub secondary: String,
    pub copy_text: String,
}

/// Compact Clipboard card preview for `#2` Clipboard Vault tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipCardPreview {
    pub id: String,
    pub kind_badge: String,
    pub title: String,
    pub preview: String,
    pub pinned: bool,
    pub swatch_argb: Option<u32>,
    pub has_ocr: bool,
}

/// Compact audio device row for `#3` Audio Studio tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDeviceRow {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub volume_pct: u8,
}

/// Compact per-app audio session row for `#3` Audio Studio tab.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioSessionRow {
    pub session_id: String,
    pub pid: u32,
    pub app_name: String,
    pub volume_pct: u8,
    pub muted: bool,
    pub peak: f32,
}

/// Compact physical display row for `#9` Monitor DDC/CI Studio tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonitorRow {
    pub id: String,
    pub label: String,
    pub brightness: u8,
    pub ddcci_supported: bool,
    pub input_label: String,
}

/// Compact grouped process row for `#28` Activity Monitor Pro inside `396x432` System Activity.
#[derive(Clone, Debug, PartialEq)]
pub struct ConsumerRow {
    pub pid: u32,
    pub name: String,
    pub cpu_pct: f32,
    pub mem_mb: u64,
    pub eco_mode: bool,
    pub protected: bool,
}

/// Compact per-app dock badge / progress overlay cue for `#18`.
#[derive(Clone, Debug, PartialEq)]
pub struct DockAppOverlay {
    pub key: String,
    pub badge_text: Option<String>,
    pub progress: Option<(f32, u32)>,
}

/// Read-only snapshot carried on `crate::model::State` so `ui.rs`, `desktop.rs`, and `ui_surface.rs`
/// paint live Glint 1.0 Suite state without borrowing `SuiteRuntime` during Direct2D paint closures.
#[derive(Clone, Debug)]
pub struct SuiteUiSnapshot {
    pub detail: Option<crate::actions::Detail>,
    pub enabled: [bool; 50],
    pub tab: SuitePanelTab,
    pub overview_page: usize,
    pub tools_page: usize,
    pub tokens: ThemeTokens,
    pub family: MaterialFamily,
    pub theme_name: String,
    pub theme_revision: u64,
    pub perf_tier: PerfTier,
    pub gaming_yielding: bool,
    pub gaming_reason: String,
    pub held_notifications: u32,
    pub effective_frost_sigma: f32,
    // Dynamic Pill (#6)
    pub pill_layer: PillLayer,
    pub pill_title: String,
    pub pill_subtitle: String,
    pub pill_progress: Option<f32>,
    pub pill_accent: u32,
    pub pill_cam_active: bool,
    pub pill_mic_active: bool,
    pub pill_mic_muted: bool,
    // Dock badges/progress (#18), visualizer (#48), prism companion (#50)
    pub app_overlays: Vec<DockAppOverlay>,
    pub visualizer_bars: [f32; 16],
    pub visualizer_active: bool,
    pub prism_pet: Option<CompanionGeometry>,
    // Environment flags (#22, #42, #47)
    pub streamer_shield_active: bool,
    pub panic_blur_active: bool,
    pub keep_awake_active: bool,
    pub presentation_active: bool,
    pub topbar_enabled: bool,
    pub acoustics_enabled: bool,
    pub eyecare_enabled: bool,
    // Command Palette (#1) live answer & indexed file hits `(name, parent_dir, full_path)`
    pub palette_answer: Option<PaletteAnswerUi>,
    pub palette_files: Vec<(String, String, String)>,
    // Activity Monitor Pro (#28)
    pub show_consumers: bool,
    pub top_consumers: Vec<ConsumerRow>,
    // 50-feature health table
    pub health_50: Vec<FeatureHealth>,
    // Clipboard Vault (#2)
    pub clipboard_filter: u8,
    pub clipboard_cards: Vec<ClipCardPreview>,
    // Audio Studio (#3 & #39)
    pub audio_devices: Vec<AudioDeviceRow>,
    pub audio_sessions: Vec<AudioSessionRow>,
    pub master_vu_l: f32,
    pub master_vu_r: f32,
    pub mic_vu: f32,
    pub a2dp_lock: bool,
    // Displays & Wallpaper (#9 & #40)
    pub monitors: Vec<MonitorRow>,
    pub link_all_displays: bool,
    pub night_shift_kelvin: u16,
    pub wallpaper_reactive: bool,
    pub solar_pack_name: String,
    // Tools & Continuity summary badges
    pub active_workspace: String,
    pub phone_status: String,
    pub tray_count: usize,
    pub peripheral_batteries: Vec<(String, u8)>,
    pub pocket_count: usize,
    pub startup_count: usize,
    pub listening_ports_count: usize,
    pub status_banner: String,
}

impl Default for SuiteUiSnapshot {
    fn default() -> Self {
        Self {
            detail: None,
            enabled: [false; 50],
            tab: SuitePanelTab::Overview,
            overview_page: 0,
            tools_page: 0,
            tokens: MaterialFamily::NightfallObsidian.default_tokens(),
            family: MaterialFamily::NightfallObsidian,
            theme_name: MaterialFamily::NightfallObsidian.display_name().to_owned(),
            theme_revision: 1,
            perf_tier: PerfTier::Balanced,
            gaming_yielding: false,
            gaming_reason: "Active".into(),
            held_notifications: 0,
            effective_frost_sigma: 20.0,
            pill_layer: PillLayer::Idle,
            pill_title: String::new(),
            pill_subtitle: String::new(),
            pill_progress: None,
            pill_accent: BLUE,
            pill_cam_active: false,
            pill_mic_active: false,
            pill_mic_muted: false,
            app_overlays: Vec::new(),
            visualizer_bars: [0.0; 16],
            visualizer_active: false,
            prism_pet: None,
            streamer_shield_active: false,
            panic_blur_active: false,
            keep_awake_active: false,
            presentation_active: false,
            topbar_enabled: false,
            acoustics_enabled: false,
            eyecare_enabled: false,
            palette_answer: None,
            palette_files: Vec::new(),
            show_consumers: false,
            top_consumers: Vec::new(),
            health_50: Vec::new(),
            clipboard_filter: 0,
            clipboard_cards: Vec::new(),
            audio_devices: Vec::new(),
            audio_sessions: Vec::new(),
            master_vu_l: 0.0,
            master_vu_r: 0.0,
            mic_vu: 0.0,
            a2dp_lock: false,
            monitors: Vec::new(),
            link_all_displays: false,
            night_shift_kelvin: 6500,
            wallpaper_reactive: false,
            solar_pack_name: "Nightfall Peaks".into(),
            active_workspace: "coding".into(),
            phone_status: "Link phone".into(),
            tray_count: 0,
            peripheral_batteries: Vec::new(),
            pocket_count: 0,
            startup_count: 0,
            listening_ports_count: 0,
            status_banner: String::new(),
        }
    }
}

impl SuiteUiSnapshot {
    /// Synchronizes UI-ready snapshot fields from the live [`SuiteRuntime`].
    pub fn sync_from(
        &mut self,
        rt: &SuiteRuntime,
        viewport: ResponsiveMetrics,
        include_full_studio: bool,
    ) {
        let dock_snap = rt.dock_overlay_snapshot(viewport);
        self.tokens = dock_snap.tokens;
        self.family = dock_snap.theme_family;
        self.theme_name = rt.theme_studio.active().name.clone();
        self.theme_revision = dock_snap.theme_revision;
        self.perf_tier = rt.gaming_yield.effective_perf_tier();
        self.gaming_yielding = dock_snap.gaming_yielding;
        self.gaming_reason = rt.gaming_yield.active_reason().label();
        self.held_notifications = rt.gaming_yield.held_notification_count();
        self.effective_frost_sigma = dock_snap.effective_frost_sigma;

        // Dynamic Pill (#6)
        self.pill_layer = dock_snap.dynamic_pill.layer;
        self.pill_title = dock_snap.dynamic_pill.title;
        self.pill_subtitle = dock_snap.dynamic_pill.subtitle.unwrap_or_default();
        self.pill_progress = dock_snap.dynamic_pill.progress;
        self.pill_accent = dock_snap.dynamic_pill.accent_argb;
        self.pill_cam_active = dock_snap.dynamic_pill.dots.camera_green;
        self.pill_mic_active =
            dock_snap.dynamic_pill.dots.mic_amber || dock_snap.dynamic_pill.dots.mic_muted_coral;
        self.pill_mic_muted = rt.overlays.live_activity.is_mic_muted();

        // Visualizer (#48) & Prism Pet (#50)
        self.visualizer_bars = dock_snap.visualizer_frame.bars;
        self.visualizer_active = dock_snap.visualizer_frame.active;
        self.prism_pet = dock_snap.prism_companion;

        // Shell flags (#22, #42, #47)
        self.streamer_shield_active = dock_snap.streamer_shield_active;
        self.panic_blur_active = dock_snap.panic_blur_active;
        self.keep_awake_active = dock_snap.keep_awake_active;
        self.presentation_active = rt.overlays.caffeine.is_presentation_mode();
        self.topbar_enabled = rt.shell_dock.topbar.config.enabled;
        self.acoustics_enabled = rt.config.is_enabled(FeatureId::F45GlintAcoustics);
        self.eyecare_enabled = rt.config.is_enabled(FeatureId::F49EyeCareGuard);

        // Top Consumers (#28) when Activity Monitor Pro panel is open
        if self.show_consumers {
            self.top_consumers = rt
                .widgets_v2
                .activity
                .top_consumers(5)
                .iter()
                .map(|g| ConsumerRow {
                    pid: g.primary_pid,
                    name: g.display_name.clone(),
                    cpu_pct: g.total_cpu_pct,
                    mem_mb: g.total_working_set_bytes / (1024 * 1024),
                    eco_mode: g.eco_mode_enabled,
                    protected: g.protected_system,
                })
                .collect();
        }

        if !include_full_studio {
            return;
        }

        // Full 50/50 Feature Health Matrix
        self.health_50 = rt.all_50_health();
        for h in &self.health_50 {
            self.enabled[h.feature.meta().rank as usize - 1] = rt.config.is_enabled(h.feature);
        }

        // Clipboard Vault (#2)
        let filter_tab = match self.clipboard_filter {
            1 => ClipFilterTab::Pinned,
            2 => ClipFilterTab::Images,
            3 => ClipFilterTab::Code,
            4 => ClipFilterTab::Colors,
            5 => ClipFilterTab::Links,
            _ => ClipFilterTab::All,
        };
        let hits =
            if rt.config.is_enabled(FeatureId::F02ClipboardVault) && rt.vaults.clipboard.enabled {
                rt.vaults.clipboard.search("", filter_tab, None)
            } else {
                Vec::new()
            };
        self.clipboard_cards = hits
            .into_iter()
            .take(6)
            .filter_map(|h| rt.vaults.clipboard.get(&h.item_id))
            .map(|item| {
                let (kind_badge, swatch_argb, has_ocr) = match &item.kind {
                    ClipContentKind::Color(c) => ("Color".into(), Some(c.argb), false),
                    ClipContentKind::Code(c) => (format!("{:?}", c.language), None, false),
                    ClipContentKind::Link(l) => (l.domain.clone(), None, false),
                    ClipContentKind::Image(im) => ("Image".into(), None, im.ocr_text.is_some()),
                    ClipContentKind::Files(f) => {
                        (format!("{} file(s)", f.paths.len()), None, false)
                    }
                    ClipContentKind::Text(_) => ("Text".into(), None, false),
                };
                let raw_preview = if !item.plain_text.is_empty() {
                    item.plain_text.as_str()
                } else {
                    item.text_payload.as_str()
                };
                ClipCardPreview {
                    id: item.id.clone(),
                    kind_badge,
                    title: item
                        .source_app
                        .clone()
                        .unwrap_or_else(|| "Clipboard".into()),
                    preview: raw_preview.chars().take(68).collect(),
                    pinned: item.pinned,
                    swatch_argb,
                    has_ocr,
                }
            })
            .collect();

        // Audio Studio (#3 & #39)
        let audio_snap = rt.hardware.audio.snapshot();
        self.audio_devices = audio_snap
            .outputs
            .iter()
            .take(4)
            .map(|d| AudioDeviceRow {
                id: d.id.clone(),
                name: d.name.clone(),
                is_default: d.is_default_multimedia,
                volume_pct: d.volume_pct,
            })
            .collect();
        let default_vu = audio_snap
            .outputs
            .iter()
            .find(|d| d.is_default_multimedia)
            .or_else(|| audio_snap.outputs.first())
            .map(|d| d.vu)
            .unwrap_or_default();
        self.master_vu_l = default_vu.left.clamp(0.0, 1.0);
        self.master_vu_r = default_vu.right.clamp(0.0, 1.0);
        self.mic_vu = audio_snap.mic_peak.clamp(0.0, 1.0);
        self.audio_sessions = audio_snap
            .sessions
            .iter()
            .take(4)
            .map(|s| AudioSessionRow {
                session_id: s.session_id.clone(),
                pid: s.pid,
                app_name: s.app_name.clone(),
                volume_pct: s.volume_pct,
                muted: s.muted,
                peak: s.vu.peak.clamp(0.0, 1.0),
            })
            .collect();
        self.a2dp_lock = rt.hardware.codec_guard.is_a2dp_stereo_lock_enabled();

        // Displays & Wallpaper (#9 & #40)
        self.monitors = rt
            .hardware
            .monitors
            .monitors()
            .iter()
            .take(3)
            .map(|m| MonitorRow {
                id: m.id.clone(),
                label: if m.description.is_empty() {
                    m.device_name.clone()
                } else {
                    m.description.clone()
                },
                brightness: m.brightness,
                ddcci_supported: m.ddcci_supported,
                input_label: m
                    .current_input
                    .map(|src| src.label().to_owned())
                    .unwrap_or_else(|| "Auto".into()),
            })
            .collect();
        self.link_all_displays = rt.hardware.monitors.is_link_all_enabled();
        self.night_shift_kelvin = rt.hardware.monitors.night_shift().current_kelvin;
        self.wallpaper_reactive = rt.capture.wallpaper.reactive_tint_enabled;
        self.solar_pack_name = rt.capture.wallpaper.active_pack.display_name().to_owned();

        // Tools & Continuity summary telemetry
        self.active_workspace = rt.config.active_workspace_profile.clone();
        self.phone_status = if let Some(dev) = rt.continuity.phone_bridge.telemetry() {
            format!("{} · {}%", dev.model, dev.battery_pct)
        } else {
            "Link phone".into()
        };
        self.tray_count = rt.hardware.tray.icons().len();
        self.peripheral_batteries = rt
            .hardware
            .tray
            .batteries()
            .iter()
            .take(4)
            .map(|b| (b.name.clone(), b.percent))
            .collect();
        self.pocket_count = rt.continuity.pocket.items().len();
        self.startup_count = rt.continuity.startup_audit.entries().len();
        self.listening_ports_count = rt.palette.dev_hub.ports.len();
    }

    /// Populates `#18` per-app badge and Liquid Glass progress underlays for visible dock app keys.
    pub fn sync_app_overlays<'a>(
        &mut self,
        rt: &SuiteRuntime,
        app_keys: impl IntoIterator<Item = &'a str>,
    ) {
        self.app_overlays.clear();
        let tokens = rt.theme_studio.tokens();
        for raw in app_keys {
            let key = raw.trim().to_ascii_lowercase();
            if key.is_empty() {
                continue;
            }
            let badge_text = rt.shell_dock.badges.badges.get(&key).and_then(|b| {
                if !b.badge.is_visible() {
                    None
                } else {
                    Some(b.badge.display_text().unwrap_or_else(|| "•".into()))
                }
            });
            let progress = rt.shell_dock.badges.progress.get(&key).and_then(|p| {
                if !p.state.is_active() {
                    None
                } else {
                    let color = match p.state {
                        crate::suite::shell_dock::badges::TaskbarProgressState::Paused {
                            ..
                        } => tokens.palette.accent_warm,
                        crate::suite::shell_dock::badges::TaskbarProgressState::Error {
                            ..
                        } => tokens.palette.accent_danger,
                        _ => tokens.palette.accent_primary,
                    };
                    let frac = p.state.fraction().unwrap_or(0.42).clamp(0.05, 1.0);
                    Some((frac, color))
                }
            });
            if badge_text.is_some() || progress.is_some() {
                self.app_overlays.push(DockAppOverlay {
                    key,
                    badge_text,
                    progress,
                });
            }
        }
    }

    pub fn overlay_for(&self, name_or_key: &str) -> Option<&DockAppOverlay> {
        let needle = name_or_key.trim().to_ascii_lowercase();
        self.app_overlays.iter().find(|o| o.key == needle)
    }
}

/// Computes WCAG 2.1 sRGB relative luminance (`0.0..=1.0`) for an `0xAARRGGBB` color.
pub fn relative_luminance(argb: u32) -> f32 {
    fn linearize(channel: u32) -> f32 {
        let s = (channel & 0xff) as f32 / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    let r = linearize(argb >> 16);
    let g = linearize(argb >> 8);
    let b = linearize(argb);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

// Swatches paint directly onto the panel. Keep their colors independent of
// the currently selected theme, including when previewing a translucent one.
fn swatch_stops(family: MaterialFamily) -> [(f32, u32); 3] {
    if family == MaterialFamily::SolarAdaptive {
        [(0.0, 0xff16_1e34), (0.58, 0xff23_243c), (1.0, 0xff3d_2a2d)]
    } else {
        family.default_tokens().for_backdrop(false).surface_stops()
    }
}

/// Primary and secondary text colors for the curated material swatches.
pub fn swatch_inks_for_surface(surface_argb: u32) -> (u32, u32) {
    if relative_luminance(surface_argb) > 0.34 {
        (0xff0f_1726, 0xff36_445a)
    } else {
        (0xfffc_fdff, 0xffd2_dbe8)
    }
}

/// Truncates `text` cleanly with a trailing `'…'` only when it exceeds `max_chars`.
pub fn truncate_ellipsis(text: &str, max_chars: usize) -> String {
    let limit = max_chars.max(2);
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(limit - 1).collect();
    while out.ends_with([' ', '(', '[', '-', '·']) && out.len() > 1 {
        out.pop();
    }
    out.push('…');
    out
}

/// Formats a compact Dynamic Pill live-activity headline (`title · subtitle`) without repeating `pct%`.
pub fn format_live_activity_headline(title: &str, subtitle: &str, pct: Option<u32>) -> String {
    let mut clean = title.trim();
    if let Some(p) = pct {
        let suffix = format!(" · {p}%");
        if let Some(stripped) = clean.strip_suffix(&suffix) {
            clean = stripped.trim();
        }
    }
    let sub = subtitle.trim();
    if sub.is_empty() {
        clean.to_owned()
    } else {
        format!("{clean} · {sub}")
    }
}

/// Computes the exact clamped panel dimensions for `Mode::Suite` across any screen size.
pub fn suite_panel_size(viewport_w: f32, viewport_h: f32) -> (f32, f32) {
    let w = SUITE_PANEL_W.min((viewport_w - 24.0).max(360.0));
    let h = SUITE_PANEL_H.min((viewport_h - 84.0).max(360.0));
    (w, h)
}

/// Paints the active Glint 1.0 Suite Studio tab natively onto the Direct2D `Canvas`.
pub fn draw(
    c: &Canvas,
    s: &State,
    tab: SuitePanelTab,
    hover: Option<(Action, f32, f32)>,
    hit: &mut Hits,
) {
    render_surface(Some(c), c.w, c.h, &s.suite_ui, tab, hover, hit);
}

/// Computes the exact interactive hit rects for `tab` at `(w, h)` using the identical layout pass
/// as [`draw`], enabling deterministic zero-overlap / zero-clipping verification across all screens.
pub fn collect_hits(w: f32, h: f32, ui: &SuiteUiSnapshot, tab: SuitePanelTab) -> Hits {
    let mut hits = Vec::new();
    render_surface(None, w, h, ui, tab, None, &mut hits);
    hits
}

fn render_surface(
    c: Option<&Canvas>,
    w: f32,
    h: f32,
    ui: &SuiteUiSnapshot,
    tab: SuitePanelTab,
    hover: Option<(Action, f32, f32)>,
    hit: &mut Hits,
) {
    hit.clear();
    if let Some(view) = &ui.detail {
        return view.draw(c, (w, h), &ui.tokens, hover, hit);
    }
    let pal = ui.tokens.palette;
    let ink = pal.ink_primary;
    let dim = pal.ink_secondary;
    let faint = pal.ink_muted;
    let accent = pal.accent_primary;
    let warm = pal.accent_warm;
    let danger = pal.accent_danger;

    // Header bar laid out strictly right-to-left so controls never overlap even at narrow widths.
    let close = b((w - 44.0).max(0.0), 13.0, 28.0, 28.0);
    hit.push((close, Action::Back));
    let hot_close = hover.is_some_and(|(a, _, _)| a == Action::Back);
    if let Some(c) = c {
        if hot_close {
            c.fill(close, 10.0, HOVER);
        }
        c.sym("\u{e711}", close, 13, if hot_close { ink } else { dim });
    }

    let yield_w = (w * 0.20).clamp(76.0, 100.0);
    let yield_btn = b((close.x - yield_w - 6.0).max(16.0), 14.0, yield_w, 26.0);
    pill_button(
        c,
        hit,
        hover,
        yield_btn,
        if ui.gaming_yielding {
            "Yield: ON"
        } else {
            "Game Yield"
        },
        Action::Suite(SuiteUiCmd::ToggleGamingYield),
        if ui.gaming_yielding { warm } else { ink },
        if ui.gaming_yielding {
            0x32ff_ba8e
        } else {
            TILE
        },
    );

    let title_w = (yield_btn.x - 24.0).clamp(80.0, 172.0);
    if let Some(c) = c {
        c.bold("Glint 1.0 Suite", b(16.0, 12.0, title_w, 30.0), 18, ink);
        let badge_x = 16.0 + title_w + 8.0;
        let badge_avail = yield_btn.x - badge_x - 8.0;
        if badge_avail >= 116.0 {
            let tier_label = format!(
                "{} · {}",
                match ui.perf_tier {
                    PerfTier::LowSpec => "LowSpec",
                    PerfTier::Balanced => "Balanced",
                    PerfTier::HighRefresh => "HighRefresh",
                },
                if ui.gaming_yielding {
                    "Gaming Yield"
                } else {
                    "50 features"
                }
            );
            let badge_rect = b(badge_x, 15.0, badge_avail.min(182.0), 24.0);
            c.fill(
                badge_rect,
                12.0,
                if ui.gaming_yielding {
                    (warm & 0x00ff_ffff) | 0x3300_0000
                } else {
                    (accent & 0x00ff_ffff) | 0x2600_0000
                },
            );
            c.mid(
                &tier_label,
                badge_rect,
                11,
                if ui.gaming_yielding { warm } else { accent },
            );
        }
    }

    // Top Navigation Tabs (6 tabs strictly clamped inside [16 .. w - 16])
    let tab_y = 48.0;
    let tab_pad = 16.0;
    let tab_gap = 5.0;
    let tab_w = ((w - tab_pad * 2.0 - tab_gap * 5.0) / 6.0).max(20.0);
    for (i, t) in SuitePanelTab::ALL.into_iter().enumerate() {
        let r = b(tab_pad + i as f32 * (tab_w + tab_gap), tab_y, tab_w, 28.0);
        let active = t == tab;
        let act = Action::Suite(SuiteUiCmd::OpenTab(t));
        hit.push((r, act));
        if let Some(c) = c {
            let is_hot = hover.is_some_and(|(a, _, _)| a == act);
            c.fill(
                r,
                10.0,
                if active {
                    (accent & 0x00ff_ffff) | 0x3600_0000
                } else if is_hot {
                    HOVER
                } else {
                    pal.tile_fill
                },
            );
            if active {
                c.border(
                    inset(r, 0.5),
                    9.5,
                    (accent & 0x00ff_ffff) | 0x8800_0000,
                    1.0,
                );
            }
            c.mid(
                t.label(),
                r,
                if tab_w < 64.0 { 10 } else { 12 },
                if active { ink } else { dim },
            );
        }
    }

    if let Some(c) = c {
        c.line(16.0, 84.0, w - 16.0, 84.0, 0x24ff_ffff, 0.7);
    }

    let footer_h = 28.0;
    let body_top = 92.0;
    let body = b(
        16.0,
        body_top,
        (w - 32.0).max(160.0),
        (h - body_top - footer_h - 4.0).max(140.0),
    );
    match tab {
        SuitePanelTab::Overview => draw_overview(c, ui, body, hover, hit, ink, dim, accent, warm),
        SuitePanelTab::Material => draw_material(c, ui, body, hover, hit, ink, dim, accent),
        SuitePanelTab::Clipboard => draw_clipboard(c, ui, body, hover, hit, ink, dim, accent, warm),
        SuitePanelTab::Audio => draw_audio(c, ui, body, hover, hit, ink, dim, accent, danger),
        SuitePanelTab::Displays => draw_displays(c, ui, body, hover, hit, ink, dim, accent, warm),
        SuitePanelTab::Tools => draw_tools(c, ui, body, hover, hit, ink, dim, accent, warm, danger),
    }

    // Bottom status strip
    if let Some(c) = c {
        let footer_y = h - footer_h;
        let footer_text = if !ui.status_banner.is_empty() {
            ui.status_banner.as_str()
        } else {
            "Alt+Space Palette · Win+Shift+V Clipboard · Ctrl+Shift+M Mic · Win+Shift+G Suite"
        };
        c.text(
            footer_text,
            b(18.0, footer_y, (w - 36.0).max(80.0), 22.0),
            11,
            faint,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_overview(
    c: Option<&Canvas>,
    ui: &SuiteUiSnapshot,
    body: Box2,
    hover: Option<(Action, f32, f32)>,
    hit: &mut Hits,
    ink: u32,
    dim: u32,
    accent: u32,
    warm: u32,
) {
    let total = ui.health_50.len().max(50);
    let pages = total.div_ceil(OVERVIEW_PER_PAGE).max(1);
    let page = ui.overview_page % pages;
    let start = page * OVERVIEW_PER_PAGE;
    let end = (start + OVERVIEW_PER_PAGE).min(ui.health_50.len());

    // Header row + pagination strictly right-aligned inside body
    let next_w = 58.0;
    let prev_w = 56.0;
    let next_r = b(body.x + body.w - next_w, body.y, next_w, 24.0);
    let prev_r = b(next_r.x - prev_w - 6.0, body.y, prev_w, 24.0);
    if let Some(c) = c {
        c.bold(
            &format!("All 50 Native Features (Page {}/{})", page + 1, pages),
            b(body.x, body.y, (prev_r.x - body.x - 8.0).max(80.0), 24.0),
            13,
            ink,
        );
    }
    pill_button(
        c,
        hit,
        hover,
        prev_r,
        "‹ Prev",
        Action::Suite(SuiteUiCmd::OverviewPage(-1)),
        ink,
        TILE,
    );
    pill_button(
        c,
        hit,
        hover,
        next_r,
        "Next ›",
        Action::Suite(SuiteUiCmd::OverviewPage(1)),
        ink,
        TILE,
    );

    let list_top = body.y + 30.0;
    let avail_h = (body.y + body.h - list_top).max(40.0);
    let visible_cap = ((avail_h / 32.0).floor() as usize).clamp(1, OVERVIEW_PER_PAGE);
    let slice = if start < end {
        let cap_end = (start + visible_cap).min(end);
        &ui.health_50[start..cap_end]
    } else {
        &[]
    };
    let row_step = (avail_h / visible_cap as f32).min(46.0);
    let row_box_h = (row_step - 4.0).max(26.0);
    let btn_h = (row_box_h - 6.0).clamp(18.0, 24.0);
    let run_w = (body.w * 0.10).clamp(42.0, 58.0);
    let on_w = (body.w * 0.09).clamp(38.0, 54.0);

    for (idx, item) in slice.iter().enumerate() {
        let y = list_top + idx as f32 * row_step;
        let row = b(body.x, y, body.w, row_box_h);
        let run_r = b(
            row.x + row.w - run_w - 6.0,
            row.y + (row.h - btn_h) * 0.5,
            run_w,
            btn_h,
        );
        let on_r = b(run_r.x - on_w - 6.0, run_r.y, on_w, btn_h);
        if let Some(c) = c {
            tile_surface(c, row, 11.0);
            let dot_col = match item.status {
                DomainStatus::Active => 0xff5ce6a0,
                DomainStatus::Ready => accent,
                DomainStatus::Yielded => warm,
                DomainStatus::Degraded => 0xffff_9f6b,
                DomainStatus::Disabled => 0xff6e_7787,
            };
            c.fill(
                b(row.x + 10.0, row.y + (row.h - 8.0) * 0.5, 8.0, 8.0),
                4.0,
                dot_col,
            );
            let meta = item.feature.meta();
            let txt_w = (on_r.x - row.x - 32.0).max(60.0);
            c.bold(
                &format!("#{:02}  {}", meta.rank, meta.title),
                b(row.x + 24.0, row.y + 2.0, txt_w, 17.0),
                12,
                ink,
            );
            if row.h >= 34.0 {
                c.text(
                    &format!("Tier {} · {}", meta.tier.code(), item.summary),
                    b(row.x + 24.0, row.y + 18.0, txt_w, 15.0),
                    11,
                    dim,
                );
            }
        }
        let is_on = ui.enabled[item.feature.meta().rank as usize - 1];
        pill_button(
            c,
            hit,
            hover,
            on_r,
            if is_on { "On" } else { "Off" },
            Action::Suite(SuiteUiCmd::ToggleFeature(item.feature)),
            if is_on { ink } else { dim },
            if is_on {
                (accent & 0x00ff_ffff) | 0x2e00_0000
            } else {
                TILE
            },
        );
        pill_button(
            c,
            hit,
            hover,
            run_r,
            "Run",
            Action::Suite(SuiteUiCmd::TriggerFeature(item.feature)),
            ink,
            TILE,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_material(
    c: Option<&Canvas>,
    ui: &SuiteUiSnapshot,
    body: Box2,
    hover: Option<(Action, f32, f32)>,
    hit: &mut Hits,
    ink: u32,
    dim: u32,
    accent: u32,
) {
    // Anchor bottom export/reload bar first so sliders & family cards adapt strictly above it.
    let act_h = 26.0;
    let act_y = body.y + body.h - act_h;
    let act_gap = 8.0;
    let act_w = ((body.w - act_gap) * 0.5).min(176.0);
    let export_r = b(body.x, act_y, act_w, act_h);
    let reload_r = b(body.x + act_w + act_gap, act_y, act_w, act_h);

    let above_h = (act_y - 6.0 - body.y).max(120.0);
    let grid_top = body.y + 20.0;
    let card_gap_y = 6.0;
    let card_h = ((above_h * 0.36 - card_gap_y) * 0.5).clamp(28.0, 62.0);
    let cols = 3;
    let gap_x = 8.0;
    let card_w = (body.w - gap_x * (cols as f32 - 1.0)) / cols as f32;

    if let Some(c) = c {
        c.bold(
            "6 Curated Material Families (#11)",
            b(body.x, body.y, body.w, 18.0),
            13,
            ink,
        );
    }
    for (i, fam) in MaterialFamily::ALL.into_iter().enumerate() {
        let col = i % cols;
        let row = i / cols;
        let r = b(
            body.x + col as f32 * (card_w + gap_x),
            grid_top + row as f32 * (card_h + card_gap_y),
            card_w,
            card_h,
        );
        let selected = fam == ui.family;
        let act = Action::Suite(SuiteUiCmd::SelectMaterial(fam));
        hit.push((r, act));
        if let Some(c) = c {
            let t = fam.default_tokens();
            let stops = swatch_stops(fam);
            let (swatch_ink, swatch_dim) = swatch_inks_for_surface(stops[1].1);
            c.gradient(r, 12.0, &stops);
            c.border(
                inset(r, 0.7),
                11.3,
                if selected { accent } else { t.rim_stops()[0].1 },
                if selected { 1.8 } else { 0.9 },
            );
            let dot_y = r.y
                + if card_h >= 44.0 {
                    10.0
                } else {
                    (card_h - 10.0) * 0.5
                };
            c.fill(
                b(r.x + 10.0, dot_y, 10.0, 10.0),
                5.0,
                t.palette.accent_primary,
            );
            c.bold(
                fam.display_name(),
                b(
                    r.x + 26.0,
                    r.y + if card_h >= 44.0 { 6.0 } else { 4.0 },
                    (r.w - 32.0).max(30.0),
                    18.0,
                ),
                if card_w < 140.0 { 11 } else { 12 },
                swatch_ink,
            );
            if card_h >= 44.0 {
                c.text(
                    if selected {
                        "Active Material"
                    } else if fam.is_pro() {
                        "Glint Pro Preset"
                    } else {
                        "Core Preset"
                    },
                    b(
                        r.x + 10.0,
                        r.y + card_h - 20.0,
                        (r.w - 20.0).max(30.0),
                        16.0,
                    ),
                    10,
                    swatch_dim,
                );
            }
        }
    }

    // Live Optical Sliders strictly bounded between grid bottom and act_y
    let grid_bottom = grid_top + 2.0 * card_h + card_gap_y;
    let sliders_hdr_y = grid_bottom + 6.0;
    let sliders_top = sliders_hdr_y + 20.0;
    let sliders_avail = (act_y - 6.0 - sliders_top).max(75.0);
    let slider_step = (sliders_avail / 5.0).min(34.0);
    let btn_h = (slider_step - 3.0).clamp(14.0, 24.0);
    let btn_w = 28.0;

    if let Some(c) = c {
        c.bold(
            "Live Optical Tokens (Real-Time Compositor)",
            b(body.x, sliders_hdr_y, body.w, 18.0),
            12,
            ink,
        );
    }

    let optics = ui.tokens.optics;
    let rows = [
        (
            "Frost Blur Sigma",
            format!("{:.0} px", optics.frost_sigma),
            optics.frost_sigma / 48.0,
            SuiteUiCmd::AdjustFrost(-4),
            SuiteUiCmd::AdjustFrost(4),
        ),
        (
            "Specular Rim Opacity",
            format!("{:.0}%", optics.specular_rim_opacity * 100.0),
            optics.specular_rim_opacity,
            SuiteUiCmd::AdjustRim(-5),
            SuiteUiCmd::AdjustRim(5),
        ),
        (
            "Corner Radius Scale",
            format!("{:.2}×", optics.corner_radius_scale),
            (optics.corner_radius_scale - 0.5) / 1.0,
            SuiteUiCmd::AdjustCorner(-5),
            SuiteUiCmd::AdjustCorner(5),
        ),
        (
            "Dock Scale",
            format!("{:.2}×", optics.dock_scale),
            (optics.dock_scale - 0.75) / 0.60,
            SuiteUiCmd::AdjustDockScale(-5),
            SuiteUiCmd::AdjustDockScale(5),
        ),
        (
            "Liquid Prism Stretch",
            format!("{:.2}×", optics.prism_velocity_stretch),
            optics.prism_velocity_stretch / 2.0,
            SuiteUiCmd::AdjustPrismStretch(-10),
            SuiteUiCmd::AdjustPrismStretch(10),
        ),
    ];

    for (i, (label, val_txt, frac, dec, inc)) in rows.into_iter().enumerate() {
        let y = sliders_top + i as f32 * slider_step;
        let by = y + (slider_step - btn_h) * 0.5;
        let inc_r = b(body.x + body.w - btn_w, by, btn_w, btn_h);
        let dec_r = b(inc_r.x - btn_w - 6.0, by, btn_w, btn_h);
        if let Some(c) = c {
            let lbl_w = (body.w * 0.28).clamp(96.0, 158.0);
            let val_w = 50.0;
            let bar_x = body.x + lbl_w + 6.0;
            let bar_w = (dec_r.x - val_w - 10.0 - bar_x).max(24.0);
            c.text(label, b(body.x, y, lbl_w, slider_step), 11, dim);
            let bar = b(bar_x, y + (slider_step - 7.0) * 0.5, bar_w, 7.0);
            c.fill(bar, 3.5, 0x22ff_ffff);
            let fill_w = (bar.w * frac.clamp(0.0, 1.0)).max(5.0);
            c.fill(b(bar.x, bar.y, fill_w, bar.h), 3.5, accent);
            c.right(
                &val_txt,
                b(bar.x + bar.w + 4.0, y, val_w, slider_step),
                11,
                ink,
            );
        }
        pill_button(c, hit, hover, dec_r, "−", Action::Suite(dec), ink, TILE);
        pill_button(c, hit, hover, inc_r, "+", Action::Suite(inc), ink, TILE);
    }

    pill_button(
        c,
        hit,
        hover,
        export_r,
        "Export .glinttheme",
        Action::Suite(SuiteUiCmd::ExportTheme),
        ink,
        (accent & 0x00ff_ffff) | 0x3000_0000,
    );
    pill_button(
        c,
        hit,
        hover,
        reload_r,
        "Reload Saved Theme",
        Action::Suite(SuiteUiCmd::ReloadSavedTheme),
        ink,
        TILE,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_clipboard(
    c: Option<&Canvas>,
    ui: &SuiteUiSnapshot,
    body: Box2,
    hover: Option<(Action, f32, f32)>,
    hit: &mut Hits,
    ink: u32,
    dim: u32,
    accent: u32,
    warm: u32,
) {
    let filters = ["All", "Pinned", "Images", "Code", "Colors", "Links"];
    let clear_w = (body.w * 0.16).clamp(52.0, 86.0);
    let fgap = 4.0;
    let filters_w = (body.w - clear_w - 8.0).max(120.0);
    let fw = (filters_w - fgap * (filters.len() as f32 - 1.0)) / filters.len() as f32;
    for (i, label) in filters.into_iter().enumerate() {
        let active = ui.clipboard_filter as usize == i;
        pill_button(
            c,
            hit,
            hover,
            b(body.x + i as f32 * (fw + fgap), body.y, fw, 24.0),
            label,
            Action::Suite(SuiteUiCmd::ClipboardFilter(i as u8)),
            if active { ink } else { dim },
            if active {
                (accent & 0x00ff_ffff) | 0x3400_0000
            } else {
                TILE
            },
        );
    }
    pill_button(
        c,
        hit,
        hover,
        b(body.x + body.w - clear_w, body.y, clear_w, 24.0),
        if clear_w >= 76.0 {
            "Clear Unpin"
        } else {
            "Clear"
        },
        Action::Suite(SuiteUiCmd::ClipboardClear),
        warm,
        TILE,
    );

    let grid_y = body.y + 32.0;
    let avail_h = (body.y + body.h - grid_y).max(60.0);
    if ui.clipboard_cards.is_empty() {
        if let Some(c) = c {
            let empty = b(body.x, grid_y, body.w, avail_h.min(120.0));
            tile_surface(c, empty, 14.0);
            c.mid(
                "Clipboard Vault (#2) is ready · Copy text, hex colors, code, links, or screenshots",
                empty,
                12,
                dim,
            );
        }
        return;
    }

    let cols = 2;
    let gap = 8.0;
    let cw = (body.w - gap) * 0.5;
    let max_rows = if avail_h >= 240.0 {
        3
    } else if avail_h >= 148.0 {
        2
    } else {
        1
    };
    let ch = ((avail_h - gap * (max_rows as f32 - 1.0)) / max_rows as f32).min(108.0);
    let btn_h = (ch * 0.28).clamp(16.0, 22.0);
    let btn_w = ((cw - 26.0) * 0.5).min(72.0);

    for (idx, card) in ui.clipboard_cards.iter().take(max_rows * cols).enumerate() {
        let r = b(
            body.x + (idx % cols) as f32 * (cw + gap),
            grid_y + (idx / cols) as f32 * (ch + gap),
            cw,
            ch,
        );
        if let Some(c) = c {
            tile_surface(c, r, 12.0);
            if let Some(argb) = card.swatch_argb {
                let sw = (ch * 0.32).clamp(18.0, 30.0);
                c.fill(b(r.x + 8.0, r.y + 8.0, sw, sw), 6.0, argb);
                c.border(
                    b(r.x + 8.5, r.y + 8.5, sw - 1.0, sw - 1.0),
                    5.5,
                    0x55ff_ffff,
                    1.0,
                );
            }
            let tx = if card.swatch_argb.is_some() {
                r.x + (ch * 0.32).clamp(18.0, 30.0) + 14.0
            } else {
                r.x + 10.0
            };
            let badge_txt = if card.has_ocr {
                format!("{} · OCR", card.kind_badge)
            } else {
                card.kind_badge.clone()
            };
            let tw = (r.x + r.w - tx - 8.0).max(40.0);
            c.bold(&badge_txt, b(tx, r.y + 6.0, tw, 16.0), 11, accent);
            let preview_h = (r.h - btn_h - 32.0).max(14.0);
            c.text(&card.preview, b(tx, r.y + 23.0, tw, preview_h), 11, ink);
        }
        let by = r.y + r.h - btn_h - 6.0;
        pill_button(
            c,
            hit,
            hover,
            b(r.x + 8.0, by, btn_w, btn_h),
            "Copy",
            Action::Suite(SuiteUiCmd::ClipboardPaste(idx)),
            ink,
            (accent & 0x00ff_ffff) | 0x2c00_0000,
        );
        pill_button(
            c,
            hit,
            hover,
            b(r.x + 14.0 + btn_w, by, btn_w, btn_h),
            if card.pinned { "Pinned" } else { "Pin" },
            Action::Suite(SuiteUiCmd::ClipboardPin(idx)),
            if card.pinned { warm } else { dim },
            TILE,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_audio(
    c: Option<&Canvas>,
    ui: &SuiteUiSnapshot,
    body: Box2,
    hover: Option<(Action, f32, f32)>,
    hit: &mut Hits,
    ink: u32,
    dim: u32,
    accent: u32,
    danger: u32,
) {
    // Master Output + Live Stereo VU Meters
    let master_h = if body.h >= 340.0 { 108.0 } else { 88.0 };
    let master = b(body.x, body.y, body.w, master_h);
    if let Some(c) = c {
        tile_surface(c, master, 14.0);
        c.bold(
            "Audio Studio (#3) · Master Output & Stereo VU",
            b(master.x + 12.0, master.y + 6.0, master.w - 24.0, 20.0),
            12,
            ink,
        );
    }

    // Output device chips scaled strictly inside master.w
    let dev_count = ui.audio_devices.len().min(3);
    if dev_count > 0 {
        let gap = 6.0;
        let chip_w =
            ((master.w - 24.0 - gap * (dev_count as f32 - 1.0)) / dev_count as f32).max(40.0);
        for (i, dev) in ui.audio_devices.iter().take(dev_count).enumerate() {
            let r = b(
                master.x + 12.0 + i as f32 * (chip_w + gap),
                master.y + 28.0,
                chip_w,
                24.0,
            );
            let max_chars = ((chip_w - 24.0) / 7.2).floor().max(16.0) as usize;
            let short = truncate_ellipsis(&dev.name, max_chars);
            pill_button(
                c,
                hit,
                hover,
                r,
                &short,
                Action::Suite(SuiteUiCmd::AudioSelectDevice(i)),
                if dev.is_default { ink } else { dim },
                if dev.is_default {
                    (accent & 0x00ff_ffff) | 0x3600_0000
                } else {
                    TILE
                },
            );
        }
    }

    // Dual-channel L/R stereo VU bars
    if let Some(c) = c {
        let vu_base = master.y + if master_h >= 100.0 { 62.0 } else { 56.0 };
        let vu_step = if master_h >= 100.0 { 17.0 } else { 14.0 };
        for (ch, (lbl, level)) in [("L", ui.master_vu_l), ("R", ui.master_vu_r)]
            .into_iter()
            .enumerate()
        {
            let y = vu_base + ch as f32 * vu_step;
            c.text(lbl, b(master.x + 12.0, y - 2.0, 16.0, 14.0), 11, dim);
            let track = b(master.x + 30.0, y + 1.0, (master.w - 42.0).max(40.0), 8.0);
            c.fill(track, 4.0, 0x20ff_ffff);
            if level > 0.01 {
                let w = (track.w * level.clamp(0.0, 1.0)).max(6.0);
                c.gradient(
                    b(track.x, track.y, w, track.h),
                    4.0,
                    &[(0.0, 0xff4c_e89b), (1.0, accent)],
                );
            }
        }
    }

    // Bottom Hardware Mic Guard + Bluetooth Hi-Fi A2DP Codec Lock (#39)
    let foot_h = 46.0;
    let foot = b(body.x, body.y + body.h - foot_h, body.w, foot_h);
    let vu_w = (foot.w * 0.20).clamp(58.0, 122.0);
    let btn_zone_x = foot.x + 10.0 + vu_w + 10.0;
    let btn_zone_w = (foot.x + foot.w - 10.0 - btn_zone_x).max(120.0);
    let fgap = 8.0;
    let fbw = (btn_zone_w - fgap) * 0.5;
    let mic_r = b(btn_zone_x, foot.y + 9.0, fbw, 28.0);
    let a2dp_r = b(btn_zone_x + fbw + fgap, foot.y + 9.0, fbw, 28.0);

    // Active Per-App Sessions bounded strictly between master bottom and foot top
    let apps_y = master.y + master.h + 8.0;
    let list_y = apps_y + 20.0;
    let avail_h = (foot.y - 6.0 - list_y).max(0.0);
    if let Some(c) = c {
        c.bold(
            "Per-App Mixer & Routing",
            b(body.x, apps_y, body.w, 18.0),
            12,
            ink,
        );
    }
    if ui.audio_sessions.is_empty() {
        if let Some(c) = c {
            if avail_h >= 24.0 {
                let card = b(body.x, list_y, body.w, avail_h.min(120.0));
                tile_surface(c, card, 12.0);
                c.mid("No active playback sessions right now", card, 12, dim);
            }
        }
    } else {
        let max_rows = ((avail_h / 32.0).floor() as usize).min(4);
        if max_rows > 0 {
            let step = (avail_h / max_rows as f32).min(40.0);
            let row_h = (step - 4.0).max(26.0);
            let bh = (row_h - 6.0).clamp(18.0, 24.0);
            let mute_w = (body.w * 0.11).clamp(44.0, 58.0);
            let pm_w = 24.0;
            for (i, sess) in ui.audio_sessions.iter().take(max_rows).enumerate() {
                let y = list_y + i as f32 * step;
                let row = b(body.x, y, body.w, row_h);
                let by = row.y + (row.h - bh) * 0.5;
                let mute_r = b(row.x + row.w - mute_w - 6.0, by, mute_w, bh);
                let plus_r = b(mute_r.x - pm_w - 4.0, by, pm_w, bh);
                let minus_r = b(plus_r.x - pm_w - 4.0, by, pm_w, bh);
                if let Some(c) = c {
                    tile_surface(c, row, 10.0);
                    let name_w = (row.w * 0.26).clamp(76.0, 146.0);
                    c.bold(
                        &sess.app_name,
                        b(row.x + 10.0, row.y + 2.0, name_w, 17.0),
                        12,
                        ink,
                    );
                    let vu = b(row.x + 10.0, row.y + row.h - 7.0, name_w - 8.0, 4.0);
                    c.fill(vu, 2.0, 0x1eff_ffff);
                    if sess.peak > 0.01 {
                        c.fill(
                            b(vu.x, vu.y, (vu.w * sess.peak).max(4.0), 4.0),
                            2.0,
                            0xff5ce6a0,
                        );
                    }
                    let pct_w = 36.0;
                    let bar_x = row.x + name_w + 14.0;
                    let bar_w = (minus_r.x - pct_w - 8.0 - bar_x).max(20.0);
                    let vol_bar = b(bar_x, row.y + (row.h - 7.0) * 0.5, bar_w, 7.0);
                    c.fill(vol_bar, 3.5, 0x20ff_ffff);
                    c.fill(
                        b(
                            vol_bar.x,
                            vol_bar.y,
                            vol_bar.w * (sess.volume_pct as f32 / 100.0),
                            7.0,
                        ),
                        3.5,
                        if sess.muted { danger } else { accent },
                    );
                    c.right(
                        &format!("{}%", sess.volume_pct),
                        b(vol_bar.x + vol_bar.w + 3.0, row.y, pct_w, row.h),
                        11,
                        ink,
                    );
                }
                pill_button(
                    c,
                    hit,
                    hover,
                    minus_r,
                    "−",
                    Action::Suite(SuiteUiCmd::AudioAppVolume(i, -5)),
                    ink,
                    TILE,
                );
                pill_button(
                    c,
                    hit,
                    hover,
                    plus_r,
                    "+",
                    Action::Suite(SuiteUiCmd::AudioAppVolume(i, 5)),
                    ink,
                    TILE,
                );
                pill_button(
                    c,
                    hit,
                    hover,
                    mute_r,
                    if sess.muted { "Muted" } else { "Mute" },
                    Action::Suite(SuiteUiCmd::AudioToggleAppMute(i)),
                    if sess.muted { danger } else { ink },
                    TILE,
                );
            }
        }
    }

    if let Some(c) = c {
        tile_surface(c, foot, 12.0);
        c.bold(
            "Mic Guard",
            b(foot.x + 10.0, foot.y + 5.0, vu_w, 16.0),
            11,
            ink,
        );
        let mtrack = b(foot.x + 10.0, foot.y + 26.0, vu_w, 7.0);
        c.fill(mtrack, 3.5, 0x20ff_ffff);
        if ui.mic_vu > 0.01 && !ui.pill_mic_muted {
            c.fill(
                b(mtrack.x, mtrack.y, (mtrack.w * ui.mic_vu).max(5.0), 7.0),
                3.5,
                GOLD,
            );
        }
    }
    let mic_lbl = if ui.pill_mic_muted {
        if fbw >= 175.0 {
            "Mic Muted (Unmute)"
        } else {
            "Mic Muted"
        }
    } else if fbw >= 185.0 {
        "Mute Mic (Ctrl+Shift+M)"
    } else {
        "Mute Mic"
    };
    pill_button(
        c,
        hit,
        hover,
        mic_r,
        mic_lbl,
        Action::Suite(SuiteUiCmd::AudioToggleMic),
        if ui.pill_mic_muted { danger } else { ink },
        if ui.pill_mic_muted { 0x30ff_6b7a } else { TILE },
    );
    let a2dp_lbl = if ui.a2dp_lock {
        if fbw >= 175.0 {
            "BT Stereo A2DP: ON"
        } else {
            "A2DP Lock: ON"
        }
    } else if fbw >= 185.0 {
        "Lock BT Stereo Hi-Fi (#39)"
    } else {
        "BT A2DP (#39)"
    };
    pill_button(
        c,
        hit,
        hover,
        a2dp_r,
        a2dp_lbl,
        Action::Suite(SuiteUiCmd::AudioToggleA2dpLock),
        if ui.a2dp_lock { 0xff5ce6a0 } else { ink },
        if ui.a2dp_lock { 0x2a5c_e6a0 } else { TILE },
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_displays(
    c: Option<&Canvas>,
    ui: &SuiteUiSnapshot,
    body: Box2,
    hover: Option<(Action, f32, f32)>,
    hit: &mut Hits,
    ink: u32,
    dim: u32,
    accent: u32,
    warm: u32,
) {
    let link_w = 104.0;
    let link_r = b(body.x + body.w - link_w, body.y, link_w, 24.0);
    if let Some(c) = c {
        c.bold(
            "External Monitor DDC/CI Studio (#9)",
            b(body.x, body.y, (link_r.x - body.x - 8.0).max(80.0), 24.0),
            12,
            ink,
        );
    }
    pill_button(
        c,
        hit,
        hover,
        link_r,
        if ui.link_all_displays {
            "Link All: ON"
        } else {
            "Link All: OFF"
        },
        Action::Suite(SuiteUiCmd::DisplayToggleLinkAll),
        if ui.link_all_displays { accent } else { ink },
        if ui.link_all_displays {
            (accent & 0x00ff_ffff) | 0x3000_0000
        } else {
            TILE
        },
    );

    // Anchor bottom Wallpaper (#40) & Night Shift (#9) cards proportionally inside body.h
    let wp_h = if body.h >= 340.0 { 74.0 } else { 54.0 };
    let ns_h = if body.h >= 340.0 { 80.0 } else { 58.0 };
    let wp = b(body.x, body.y + body.h - wp_h, body.w, wp_h);
    let ns = b(body.x, wp.y - 8.0 - ns_h, body.w, ns_h);

    let mon_top = body.y + 28.0;
    let mon_avail = (ns.y - 8.0 - mon_top).max(48.0);
    if ui.monitors.is_empty() {
        if let Some(c) = c {
            let card = b(body.x, mon_top, body.w, mon_avail.min(120.0));
            tile_surface(c, card, 12.0);
            c.mid(
                "DDC/CI monitor discovery ready · Connect external display",
                card,
                12,
                dim,
            );
        }
    } else {
        let max_mons = if mon_avail >= 134.0 { 2 } else { 1 };
        let mgap = 6.0;
        let mon_h =
            ((mon_avail - if max_mons > 1 { mgap } else { 0.0 }) / max_mons as f32).min(74.0);
        let bh = (mon_h * 0.30).clamp(18.0, 22.0);
        for (i, mon) in ui.monitors.iter().take(max_mons).enumerate() {
            let r = b(body.x, mon_top + i as f32 * (mon_h + mgap), body.w, mon_h);
            let plus_r = b(r.x + r.w - 34.0, r.y + 4.0, 26.0, bh);
            let minus_r = b(plus_r.x - 30.0, r.y + 4.0, 26.0, bh);
            if let Some(c) = c {
                tile_surface(c, r, 12.0);
                let tag = if mon.ddcci_supported {
                    "DDC/CI"
                } else {
                    "Internal"
                };
                c.bold(
                    &format!("{} · {} · {}", mon.label, tag, mon.input_label),
                    b(
                        r.x + 10.0,
                        r.y + 5.0,
                        (minus_r.x - r.x - 52.0).max(60.0),
                        18.0,
                    ),
                    11,
                    ink,
                );
                c.right(
                    &format!("{}%", mon.brightness),
                    b(minus_r.x - 40.0, r.y + 5.0, 36.0, 18.0),
                    11,
                    ink,
                );
                if mon_h >= 58.0 {
                    let bar = b(r.x + 10.0, r.y + 28.0, r.w - 20.0, 6.0);
                    c.fill(bar, 3.0, 0x20ff_ffff);
                    c.fill(
                        b(
                            bar.x,
                            bar.y,
                            (bar.w * mon.brightness as f32 / 100.0).max(6.0),
                            6.0,
                        ),
                        3.0,
                        accent,
                    );
                }
            }
            pill_button(
                c,
                hit,
                hover,
                minus_r,
                "−",
                Action::Suite(SuiteUiCmd::DisplayBrightness(i, -10)),
                ink,
                TILE,
            );
            pill_button(
                c,
                hit,
                hover,
                plus_r,
                "+",
                Action::Suite(SuiteUiCmd::DisplayBrightness(i, 10)),
                ink,
                TILE,
            );
            // Input source chips (DP1 = 0x0F, HDMI1 = 0x11, USB-C = 0x1B)
            let chip_gap = 6.0;
            let chip_w = ((r.w - 20.0 - chip_gap * 2.0) / 3.0).min(68.0);
            let chip_y = r.y + r.h - bh - 4.0;
            for (j, (lbl, vcp)) in [("DP 1", 0x0Fu16), ("HDMI 1", 0x11), ("USB-C", 0x1B)]
                .into_iter()
                .enumerate()
            {
                pill_button(
                    c,
                    hit,
                    hover,
                    b(
                        r.x + 10.0 + j as f32 * (chip_w + chip_gap),
                        chip_y,
                        chip_w,
                        bh,
                    ),
                    lbl,
                    Action::Suite(SuiteUiCmd::DisplayInput(i, vcp)),
                    dim,
                    TILE,
                );
            }
        }
    }

    // Circadian Night Shift Card (#9)
    let ns_bh = if ns_h >= 70.0 { 24.0 } else { 20.0 };
    let ns_gap = 6.0;
    let ns_bw = ((ns.w - 24.0 - ns_gap * 2.0) / 3.0).min(116.0);
    let ns_by = ns.y + ns.h - ns_bh - 6.0;
    if let Some(c) = c {
        tile_surface(c, ns, 12.0);
        c.bold(
            &format!("Circadian Night Shift · {}K", ui.night_shift_kelvin),
            b(ns.x + 12.0, ns.y + 6.0, ns.w - 24.0, 18.0),
            12,
            warm,
        );
        if ns_h >= 70.0 {
            let warmth =
                ((6500.0 - ui.night_shift_kelvin as f32) / (6500.0 - 2700.0)).clamp(0.0, 1.0);
            let kbar = b(ns.x + 12.0, ns.y + 30.0, ns.w - 24.0, 7.0);
            c.fill(kbar, 3.5, 0x22ff_ffff);
            c.gradient(
                b(kbar.x, kbar.y, (kbar.w * warmth).max(8.0), 7.0),
                3.5,
                &[(0.0, accent), (1.0, warm)],
            );
        }
    }
    pill_button(
        c,
        hit,
        hover,
        b(ns.x + 12.0, ns_by, ns_bw, ns_bh),
        if ns_bw >= 96.0 {
            "Warmer −400K"
        } else {
            "−400K"
        },
        Action::Suite(SuiteUiCmd::NightShiftDelta(-400)),
        warm,
        TILE,
    );
    pill_button(
        c,
        hit,
        hover,
        b(ns.x + 12.0 + ns_bw + ns_gap, ns_by, ns_bw, ns_bh),
        if ns_bw >= 96.0 {
            "Cooler +400K"
        } else {
            "+400K"
        },
        Action::Suite(SuiteUiCmd::NightShiftDelta(400)),
        accent,
        TILE,
    );
    pill_button(
        c,
        hit,
        hover,
        b(ns.x + 12.0 + (ns_bw + ns_gap) * 2.0, ns_by, ns_bw, ns_bh),
        if ns_bw >= 96.0 {
            "Reset 6500K"
        } else {
            "6500K"
        },
        Action::Suite(SuiteUiCmd::NightShiftReset),
        ink,
        TILE,
    );

    // Wallpaper Reactive & Solar Wallpapers (#40)
    let wp_bh = if wp_h >= 68.0 { 26.0 } else { 22.0 };
    let wp_gap = 8.0;
    let wp_bw = ((wp.w - 24.0 - wp_gap) * 0.5).min(186.0);
    let wp_by = wp.y + wp.h - wp_bh - 6.0;
    if let Some(c) = c {
        tile_surface(c, wp, 12.0);
        c.bold(
            &format!("Wallpaper Reactive (#40) · {}", ui.solar_pack_name),
            b(wp.x + 12.0, wp.y + 6.0, wp.w - 24.0, 18.0),
            12,
            ink,
        );
    }
    pill_button(
        c,
        hit,
        hover,
        b(wp.x + 12.0, wp_by, wp_bw, wp_bh),
        if ui.wallpaper_reactive {
            "Reactive Tint: ON"
        } else {
            "Reactive Tint"
        },
        Action::Suite(SuiteUiCmd::WallpaperToggleReactive),
        if ui.wallpaper_reactive { accent } else { ink },
        TILE,
    );
    pill_button(
        c,
        hit,
        hover,
        b(wp.x + 12.0 + wp_bw + wp_gap, wp_by, wp_bw, wp_bh),
        "Cycle Solar Pack",
        Action::Suite(SuiteUiCmd::WallpaperNextSolarPack),
        ink,
        TILE,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_tools(
    c: Option<&Canvas>,
    ui: &SuiteUiSnapshot,
    body: Box2,
    hover: Option<(Action, f32, f32)>,
    hit: &mut Hits,
    ink: u32,
    dim: u32,
    accent: u32,
    warm: u32,
    danger: u32,
) {
    let page = ui.tools_page % TOOLS_TOTAL_PAGES;
    let next_w = 58.0;
    let prev_w = 56.0;
    let next_r = b(body.x + body.w - next_w, body.y, next_w, 24.0);
    let prev_r = b(next_r.x - prev_w - 6.0, body.y, prev_w, 24.0);
    if let Some(c) = c {
        c.bold(
            &format!(
                "Tools, Workspaces & Continuity (Page {}/{})",
                page + 1,
                TOOLS_TOTAL_PAGES
            ),
            b(body.x, body.y, (prev_r.x - body.x - 8.0).max(80.0), 24.0),
            12,
            ink,
        );
    }
    pill_button(
        c,
        hit,
        hover,
        prev_r,
        "‹ Prev",
        Action::Suite(SuiteUiCmd::ToolsPage(-1)),
        ink,
        TILE,
    );
    pill_button(
        c,
        hit,
        hover,
        next_r,
        "Next ›",
        Action::Suite(SuiteUiCmd::ToolsPage(1)),
        ink,
        TILE,
    );

    let top = body.y + 28.0;
    let avail_h = (body.y + body.h - top).max(120.0);

    if page == 0 {
        let gap_y = 6.0;
        let row_h = ((avail_h - gap_y * 3.0) * 0.225).clamp(40.0, 66.0);
        let bh = (row_h * 0.42).clamp(18.0, 26.0);

        // Row 1: Context Workspace Profiles (#4)
        let ws = b(body.x, top, body.w, row_h);
        if let Some(c) = c {
            tile_surface(c, ws, 12.0);
            c.bold(
                &format!("Workspace Profiles (#4) · Active: {}", ui.active_workspace),
                b(ws.x + 10.0, ws.y + 4.0, ws.w - 20.0, 18.0),
                11,
                ink,
            );
        }
        let wgap = 5.0;
        let wbw = (ws.w - 20.0 - wgap * 3.0) / 4.0;
        let wby = ws.y + ws.h - bh - 5.0;
        for (i, name) in ["Coding", "Design", "Focus", "Gaming"]
            .into_iter()
            .enumerate()
        {
            let active = ui.active_workspace.eq_ignore_ascii_case(name);
            pill_button(
                c,
                hit,
                hover,
                b(ws.x + 10.0 + i as f32 * (wbw + wgap), wby, wbw, bh),
                name,
                Action::Suite(SuiteUiCmd::ApplyWorkspace(i as u8)),
                if active { ink } else { dim },
                if active {
                    (accent & 0x00ff_ffff) | 0x3600_0000
                } else {
                    TILE
                },
            );
        }

        // Row 2: Capture Studio (#5) & Color/Ruler (#26)
        let cap = b(body.x, ws.y + ws.h + gap_y, body.w, row_h);
        if let Some(c) = c {
            tile_surface(c, cap, 12.0);
            c.bold(
                "Capture Studio (#5) · Color Picker & Ruler (#26)",
                b(cap.x + 10.0, cap.y + 4.0, cap.w - 20.0, 18.0),
                11,
                ink,
            );
        }
        let cap_btns = [
            ("Snip", SuiteUiCmd::StartCapture(CaptureKind::Region)),
            ("OCR", SuiteUiCmd::StartCapture(CaptureKind::LiveOcr)),
            ("Pin", SuiteUiCmd::StartCapture(CaptureKind::PinToScreen)),
            ("Clip", SuiteUiCmd::StartCapture(CaptureKind::RecordClip)),
            (
                "Color",
                SuiteUiCmd::TriggerFeature(FeatureId::F26ColorPickerRuler),
            ),
        ];
        let cgap = 5.0;
        let cbw = (cap.w - 20.0 - cgap * (cap_btns.len() as f32 - 1.0)) / cap_btns.len() as f32;
        let cby = cap.y + cap.h - bh - 5.0;
        for (i, (lbl, cmd)) in cap_btns.into_iter().enumerate() {
            pill_button(
                c,
                hit,
                hover,
                b(cap.x + 10.0 + i as f32 * (cbw + cgap), cby, cbw, bh),
                lbl,
                Action::Suite(cmd),
                ink,
                TILE,
            );
        }

        // Row 3: Power Overlay (#21) & Caffeine / Presentation (#22)
        let pwr = b(body.x, cap.y + cap.h + gap_y, body.w, row_h);
        if let Some(c) = c {
            tile_surface(c, pwr, 12.0);
            c.bold(
                "Power Deck (#21) & Keep-Awake / Presentation (#22)",
                b(pwr.x + 10.0, pwr.y + 4.0, pwr.w - 20.0, 18.0),
                11,
                ink,
            );
        }
        let pbtns = [
            ("Lock", SuiteUiCmd::TriggerPower(PowerAction::Lock), ink),
            ("Sleep", SuiteUiCmd::TriggerPower(PowerAction::Sleep), ink),
            (
                "Sleep 30m",
                SuiteUiCmd::TriggerPower(PowerAction::ScheduleSleepMinutes(30)),
                accent,
            ),
            (
                "Shut Down",
                SuiteUiCmd::TriggerPower(PowerAction::Shutdown),
                danger,
            ),
            (
                if ui.keep_awake_active {
                    "Awake: ON"
                } else {
                    "Awake"
                },
                SuiteUiCmd::ToggleKeepAwake,
                if ui.keep_awake_active { warm } else { ink },
            ),
            (
                if ui.presentation_active {
                    "Pres: ON"
                } else {
                    "Present"
                },
                SuiteUiCmd::TogglePresentation,
                if ui.presentation_active { accent } else { ink },
            ),
        ];
        let pgap = 4.0;
        let pbw = (pwr.w - 20.0 - pgap * (pbtns.len() as f32 - 1.0)) / pbtns.len() as f32;
        let pby = pwr.y + pwr.h - bh - 5.0;
        for (i, (lbl, cmd, col)) in pbtns.into_iter().enumerate() {
            pill_button(
                c,
                hit,
                hover,
                b(pwr.x + 10.0 + i as f32 * (pbw + pgap), pby, pbw, bh),
                lbl,
                Action::Suite(cmd),
                col,
                TILE,
            );
        }

        // Row 4: Continuity Cards (#8, #10, #12, #13) filling exact remaining height
        let row4_y = pwr.y + pwr.h + gap_y;
        let row4_h = (body.y + body.h - row4_y).max(46.0);
        let c1 = b(body.x, row4_y, (body.w - 8.0) * 0.5, row4_h);
        let c2 = b(c1.x + c1.w + 8.0, row4_y, c1.w, row4_h);
        let cbh = bh.min((row4_h * 0.42).max(18.0));
        let cby4 = c1.y + c1.h - cbh - 6.0;

        if let Some(c) = c {
            tile_surface(c, c1, 12.0);
            c.bold(
                "Pocket (#8) · Quick Look (#10) · Phone (#12)",
                b(c1.x + 10.0, c1.y + 6.0, c1.w - 20.0, 18.0),
                11,
                ink,
            );
            if row4_h >= 72.0 {
                c.text(
                    &format!("Pocket: {} staged · {}", ui.pocket_count, ui.phone_status),
                    b(c1.x + 10.0, c1.y + 26.0, c1.w - 20.0, 18.0),
                    10,
                    dim,
                );
            }
        }
        let c1_gap = 4.0;
        let c1_bw = (c1.w - 20.0 - c1_gap * 2.0) / 3.0;
        for (j, (lbl, fid, col)) in [
            ("Pocket", FeatureId::F08GlintPocket, ink),
            ("QuickLook", FeatureId::F10QuickLook, ink),
            ("Phone", FeatureId::F12PhoneBridge, accent),
        ]
        .into_iter()
        .enumerate()
        {
            pill_button(
                c,
                hit,
                hover,
                b(c1.x + 10.0 + j as f32 * (c1_bw + c1_gap), cby4, c1_bw, cbh),
                lbl,
                Action::Suite(SuiteUiCmd::TriggerFeature(fid)),
                col,
                TILE,
            );
        }

        if let Some(c) = c {
            tile_surface(c, c2, 12.0);
            c.bold(
                &format!("Tray & Batteries (#13) · {} icons", ui.tray_count),
                b(c2.x + 10.0, c2.y + 6.0, c2.w - 20.0, 18.0),
                11,
                ink,
            );
            if row4_h >= 72.0 {
                if ui.peripheral_batteries.is_empty() {
                    c.text(
                        "No BT/XInput batteries reported",
                        b(c2.x + 10.0, c2.y + 26.0, c2.w - 20.0, 18.0),
                        10,
                        dim,
                    );
                } else {
                    for (bi, (name, pct)) in ui.peripheral_batteries.iter().take(2).enumerate() {
                        c.text(
                            &format!("{name} · {pct}%"),
                            b(
                                c2.x + 10.0,
                                c2.y + 26.0 + bi as f32 * 16.0,
                                c2.w - 20.0,
                                16.0,
                            ),
                            10,
                            if *pct < 15 { danger } else { dim },
                        );
                    }
                }
            }
        }
        pill_button(
            c,
            hit,
            hover,
            b(c2.x + 10.0, cby4, (c2.w - 20.0).min(144.0), cbh),
            "Refresh Tray/Batt",
            Action::Suite(SuiteUiCmd::TriggerFeature(FeatureId::F13SystemTrayHub)),
            ink,
            TILE,
        );
    } else {
        // Page 2: Productivity, Ecosystem, Dev & Opt-in Sensory Labs (#15, #19, #23-#50)
        // Slot 10 splits cleanly into two non-overlapping toggles: Acoustics (#45) & Eye-Care (#49).
        enum ToolSlot {
            Single(&'static str, &'static str, SuiteUiCmd, bool),
            Dual(
                (&'static str, SuiteUiCmd, bool),
                (&'static str, SuiteUiCmd, bool),
            ),
        }
        let tiles = [
            ToolSlot::Single(
                "Emoji Studio (#15)",
                "Win+Shift+E",
                SuiteUiCmd::TriggerFeature(FeatureId::F15EmojiPicker),
                false,
            ),
            ToolSlot::Single(
                "Text Snippets (#19)",
                "Dynamic Templates",
                SuiteUiCmd::TriggerFeature(FeatureId::F19TextSnippets),
                false,
            ),
            ToolSlot::Single(
                "Focus Studio (#25)",
                "Procedural Audio",
                SuiteUiCmd::TriggerFeature(FeatureId::F25FocusStudio),
                false,
            ),
            ToolSlot::Single(
                "Calendar Sync (#23)",
                "ICS / Join Pill",
                SuiteUiCmd::TriggerFeature(FeatureId::F23CalendarSync),
                false,
            ),
            ToolSlot::Single(
                "Widget SDK (#24)",
                "Marketplace",
                SuiteUiCmd::TriggerFeature(FeatureId::F24WidgetMarketplace),
                false,
            ),
            ToolSlot::Single(
                "Startup Audit (#34)",
                "Boot Bloat Guard",
                SuiteUiCmd::TriggerFeature(FeatureId::F34SmartStartAuditor),
                false,
            ),
            ToolSlot::Single(
                "Dev Hub Ports (#35)",
                "TCP/Docker/WSL",
                SuiteUiCmd::TriggerFeature(FeatureId::F35DevCommandHub),
                false,
            ),
            ToolSlot::Single(
                "Privacy Shield (#42)",
                "Win+Shift+B",
                SuiteUiCmd::ToggleStreamerShield,
                ui.streamer_shield_active,
            ),
            ToolSlot::Single(
                "Top Menu Bar (#47)",
                "Opt-In Bar",
                SuiteUiCmd::ToggleTopBar,
                ui.topbar_enabled,
            ),
            ToolSlot::Single(
                "FFT Visualizer (#48)",
                "Opt-In Spectrum",
                SuiteUiCmd::ToggleVisualizer,
                ui.visualizer_active,
            ),
            ToolSlot::Dual(
                (
                    "Acoustics #45",
                    SuiteUiCmd::ToggleAcoustics,
                    ui.acoustics_enabled,
                ),
                (
                    "Eye-Care #49",
                    SuiteUiCmd::ToggleEyeCare,
                    ui.eyecare_enabled,
                ),
            ),
            ToolSlot::Single(
                "Prism Companion (#50)",
                "Opt-In Origami",
                SuiteUiCmd::TogglePrismPet,
                ui.prism_pet.is_some(),
            ),
        ];
        let cols = 3;
        let rows_n = 4;
        let gap = 8.0;
        let tw = (body.w - gap * (cols as f32 - 1.0)) / cols as f32;
        let th = ((avail_h - gap * (rows_n as f32 - 1.0)) / rows_n as f32).min(82.0);
        for (i, slot) in tiles.into_iter().enumerate() {
            let r = b(
                body.x + (i % cols) as f32 * (tw + gap),
                top + (i / cols) as f32 * (th + gap),
                tw,
                th,
            );
            match slot {
                ToolSlot::Single(title, sub, cmd, active) => {
                    let act = Action::Suite(cmd);
                    hit.push((r, act));
                    if let Some(c) = c {
                        tile_surface(c, r, 12.0);
                        if active {
                            c.border(inset(r, 0.6), 11.4, accent, 1.4);
                        }
                        c.bold(
                            title,
                            b(r.x + 10.0, r.y + 8.0, (r.w - 20.0).max(40.0), 18.0),
                            11,
                            ink,
                        );
                        if th >= 44.0 {
                            c.text(
                                sub,
                                b(r.x + 10.0, r.y + th - 22.0, (r.w - 20.0).max(40.0), 18.0),
                                10,
                                if active { accent } else { dim },
                            );
                        }
                    }
                }
                ToolSlot::Dual((l_lbl, l_cmd, l_on), (r_lbl, r_cmd, r_on)) => {
                    let dgap = 4.0;
                    let half_h = (r.h - dgap) * 0.5;
                    let top_r = b(r.x, r.y, r.w, half_h);
                    let bot_r = b(r.x, r.y + half_h + dgap, r.w, half_h);
                    pill_button(
                        c,
                        hit,
                        hover,
                        top_r,
                        l_lbl,
                        Action::Suite(l_cmd),
                        if l_on { accent } else { ink },
                        if l_on {
                            (accent & 0x00ff_ffff) | 0x2e00_0000
                        } else {
                            TILE
                        },
                    );
                    pill_button(
                        c,
                        hit,
                        hover,
                        bot_r,
                        r_lbl,
                        Action::Suite(r_cmd),
                        if r_on { accent } else { ink },
                        if r_on {
                            (accent & 0x00ff_ffff) | 0x2e00_0000
                        } else {
                            TILE
                        },
                    );
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn pill_button(
    c: Option<&Canvas>,
    hit: &mut Hits,
    hover: Option<(Action, f32, f32)>,
    rect: Box2,
    label: &str,
    action: Action,
    fg: u32,
    bg: u32,
) {
    hit.push((rect, action));
    if let Some(c) = c {
        let hot = hover.is_some_and(|(a, _, _)| a == action);
        c.fill(
            rect,
            (rect.h * 0.36).min(10.0),
            if hot { HOVER } else { bg },
        );
        c.mid(label, rect, if rect.h < 20.0 { 10 } else { 11 }, fg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suite::perf::{HardwareProfile, PowerState};

    fn rects_overlap(a: Box2, b: Box2) -> bool {
        let ox = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
        let oy = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
        ox > 0.5 && oy > 0.5
    }

    #[test]
    fn suite_ui_snapshot_syncs_all_50_features_and_panel_clamps_across_9_resolutions() {
        let mut nonce = [0u8; 8];
        let _ = getrandom::fill(&mut nonce);
        let dir = std::env::temp_dir().join(format!(
            "glint-ui-surf-{}-{:016x}",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));
        let hw = HardwareProfile::from_metrics(16, 32_768, 165, PowerState::default());
        let rt = SuiteRuntime::new_simulated(hw, dir.clone());
        let mut snap = SuiteUiSnapshot::default();
        let vp = ResponsiveMetrics::for_viewport(1920, 1080, 96);
        snap.sync_from(&rt, vp, true);
        assert_eq!(snap.health_50.len(), 50);
        let mut launchers = Vec::new();
        for page in 0..50usize.div_ceil(OVERVIEW_PER_PAGE) {
            snap.overview_page = page;
            for (_, action) in collect_hits(700., 540., &snap, SuitePanelTab::Overview) {
                if let Action::Suite(SuiteUiCmd::TriggerFeature(id)) = action {
                    launchers.push(id);
                    assert_eq!(
                        snap.enabled[id.meta().rank as usize - 1],
                        rt.config.is_enabled(id)
                    );
                }
            }
        }
        assert_eq!(launchers, FeatureId::ALL);
        snap.overview_page = 0;
        assert_eq!(snap.family, MaterialFamily::NightfallObsidian);
        assert_eq!(SuitePanelTab::ALL.len(), 6);

        for (w, h, dpi) in [
            (1280u32, 720u32, 96u32),
            (1366, 768, 96),
            (1920, 1080, 96),
            (1920, 1080, 120),
            (2560, 1440, 144),
            (3440, 1440, 96),
            (3840, 2160, 192),
            (1080, 1920, 96),
            (1440, 900, 120),
        ] {
            let m = ResponsiveMetrics::for_viewport(w, h, dpi);
            let (pw, ph) = suite_panel_size(m.viewport_w, m.viewport_h);
            assert!(pw > 0.0 && pw <= m.viewport_w);
            assert!(ph > 0.0 && ph <= m.viewport_h);
            for tab in SuitePanelTab::ALL {
                let lay = crate::model::Layout::new(
                    m.viewport_w.max(640.0),
                    m.viewport_h.max(540.0),
                    crate::model::Mode::Suite(tab),
                );
                assert!(lay.main.w > 0.0 && lay.main.h > 0.0);
                assert!(lay.main.x >= 0.0);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn all_six_tabs_and_tools_pages_have_zero_overlap_and_stay_in_bounds_across_all_sizes() {
        let mut nonce = [0u8; 8];
        let _ = getrandom::fill(&mut nonce);
        let dir = std::env::temp_dir().join(format!(
            "glint-ui-geo-{}-{:016x}",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));
        let hw = HardwareProfile::from_metrics(16, 32_768, 165, PowerState::default());
        let rt = SuiteRuntime::new_simulated(hw, dir.clone());
        let mut ui = SuiteUiSnapshot::default();
        ui.sync_from(&rt, ResponsiveMetrics::for_viewport(1920, 1080, 96), true);

        // Populate realistic cards/rows across Clipboard, Audio, and Displays so every branch is audited.
        ui.clipboard_cards = (0..6)
            .map(|i| ClipCardPreview {
                id: format!("clip-{i}"),
                kind_badge: "Color".into(),
                title: "Code".into(),
                preview: format!("#7CC6FF sample item {i}"),
                pinned: i == 0,
                swatch_argb: Some(0xff7c_c6ff),
                has_ocr: i == 1,
            })
            .collect();
        ui.audio_devices = (0..3)
            .map(|i| AudioDeviceRow {
                id: format!("dev-{i}"),
                name: format!("Studio DAC Output {i}"),
                is_default: i == 0,
                volume_pct: 75,
            })
            .collect();
        ui.audio_sessions = (0..4)
            .map(|i| AudioSessionRow {
                session_id: format!("sess-{i}"),
                pid: 1000 + i as u32,
                app_name: format!("App {i}"),
                volume_pct: 80,
                muted: i == 1,
                peak: 0.45,
            })
            .collect();
        ui.monitors = (0..2)
            .map(|i| MonitorRow {
                id: format!("mon-{i}"),
                label: format!("Dell U2723QE #{i}"),
                brightness: 70,
                ddcci_supported: true,
                input_label: "DP 1".into(),
            })
            .collect();

        // Test all 9 canonical resolutions PLUS stress narrow/short clamped panel dimensions.
        let mut sizes: Vec<(f32, f32)> = [
            (1280u32, 720u32, 96u32),
            (1366, 768, 96),
            (1920, 1080, 96),
            (1920, 1080, 120),
            (2560, 1440, 144),
            (3440, 1440, 96),
            (3840, 2160, 192),
            (1080, 1920, 96),
            (1440, 900, 120),
        ]
        .into_iter()
        .map(|(w, h, dpi)| {
            let m = ResponsiveMetrics::for_viewport(w, h, dpi);
            suite_panel_size(m.viewport_w, m.viewport_h)
        })
        .collect();
        sizes.extend([
            (516.0, 540.0),
            (700.0, 396.0),
            (360.0, 360.0),
            (480.0, 420.0),
        ]);

        for (pw, ph) in sizes {
            for tab in SuitePanelTab::ALL {
                let pages = if tab == SuitePanelTab::Tools { 2 } else { 1 };
                for tp in 0..pages {
                    ui.tools_page = tp;
                    let hits = collect_hits(pw, ph, &ui, tab);
                    assert!(
                        !hits.is_empty(),
                        "expected hit boxes for {tab:?} page {tp} at {pw}x{ph}"
                    );
                    for (i, &(ra, act_a)) in hits.iter().enumerate() {
                        assert!(
                            ra.w > 0.0
                                && ra.h > 0.0
                                && ra.x >= -0.5
                                && ra.y >= -0.5
                                && ra.x + ra.w <= pw + 0.5
                                && ra.y + ra.h <= ph + 0.5,
                            "clipped hit rect {ra:?} ({act_a:?}) in {tab:?} p{tp} at {pw}x{ph}"
                        );
                        for &(rb, act_b) in &hits[i + 1..] {
                            assert!(
                                !rects_overlap(ra, rb),
                                "overlapping hit rects {ra:?} ({act_a:?}) vs {rb:?} ({act_b:?}) in {tab:?} p{tp} at {pw}x{ph}"
                            );
                        }
                    }
                }
            }
        }

        // Verify Power Deck actions are exact PowerAction variants and both Acoustics & EyeCare are reachable!
        ui.tools_page = 0;
        let p0_hits = collect_hits(700.0, 540.0, &ui, SuitePanelTab::Tools);
        assert!(p0_hits
            .iter()
            .any(|(_, a)| *a == Action::Suite(SuiteUiCmd::TriggerPower(PowerAction::Shutdown))));
        assert!(p0_hits.iter().any(|(_, a)| {
            *a == Action::Suite(SuiteUiCmd::TriggerPower(PowerAction::ScheduleSleepMinutes(
                30,
            )))
        }));
        ui.tools_page = 1;
        let p1_hits = collect_hits(700.0, 540.0, &ui, SuitePanelTab::Tools);
        assert!(p1_hits
            .iter()
            .any(|(_, a)| *a == Action::Suite(SuiteUiCmd::ToggleAcoustics)));
        assert!(p1_hits
            .iter()
            .any(|(_, a)| *a == Action::Suite(SuiteUiCmd::ToggleEyeCare)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn suite_ui_overlays_and_search_labels_sync_badges_progress_and_answers() {
        let mut nonce = [0u8; 8];
        let _ = getrandom::fill(&mut nonce);
        let dir = std::env::temp_dir().join(format!(
            "glint-ui-ov-{}-{:016x}",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));
        let hw = HardwareProfile::from_metrics(8, 16_384, 120, PowerState::default());
        let mut rt = SuiteRuntime::new_simulated(hw, dir.clone());
        rt.shell_dock.badges.badges.set_badge(
            "slack",
            crate::suite::shell_dock::badges::BadgeKind::Count { count: 7 },
            1_000,
        );
        rt.shell_dock.badges.progress.set_progress(
            "slack",
            crate::suite::shell_dock::badges::TaskbarProgressState::Normal { value: 0.65 },
        );

        let mut st = crate::model::State::new(true, true);
        st.suite_ui
            .sync_from(&rt, ResponsiveMetrics::for_viewport(1920, 1080, 96), true);
        st.suite_ui.sync_app_overlays(&rt, ["Slack", "Code"]);
        let ov = st.suite_ui.overlay_for("Slack").expect("Slack overlay");
        assert_eq!(ov.badge_text.as_deref(), Some("7"));
        let (frac, _col) = ov.progress.expect("Slack progress");
        assert!((frac - 0.65).abs() < 0.01);

        st.suite_ui.palette_answer = Some(PaletteAnswerUi {
            badge: "Calc".into(),
            primary: "42".into(),
            secondary: "6 * 7".into(),
            copy_text: "42".into(),
        });
        assert_eq!(st.label(crate::model::Target::SuiteAnswer), ("42", "Calc"));
        let (title, sub) = st.label(crate::model::Target::SuiteFeature(
            FeatureId::F11MaterialStudio,
        ));
        assert!(title.contains("Material"));
        assert_eq!(sub, "Glint 1.0 Feature");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn material_swatches_meet_wcag_contrast_at_every_stop() {
        fn contrast(a: u32, b: u32) -> f32 {
            let la = relative_luminance(a);
            let lb = relative_luminance(b);
            (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
        }
        for fam in MaterialFamily::ALL {
            let stops = swatch_stops(fam);
            let (ink, dim) = swatch_inks_for_surface(stops[1].1);
            for (pos, surface) in stops {
                assert_eq!(surface >> 24, 255, "{fam:?} translucent swatch at {pos}");
                assert!(
                    contrast(ink, surface) >= 7.0,
                    "{fam:?} primary swatch ink failed WCAG AAA at {pos}"
                );
                assert!(
                    contrast(dim, surface) >= 4.5,
                    "{fam:?} secondary swatch ink failed WCAG AA at {pos}"
                );
            }
        }
    }

    #[test]
    fn audio_and_activity_pills_format_cleanly() {
        // Dynamic audio chip width leaves Realtek output name untruncated on wide pills.
        let full = "Speakers (Realtek(R) Audio)";
        let wide_budget = ((644.0f32 - 24.0) / 7.2).floor().max(16.0) as usize;
        assert_eq!(truncate_ellipsis(full, wide_budget), full);
        let narrow = truncate_ellipsis(full, 18);
        assert!(narrow.ends_with('…'));
        assert!(narrow.chars().count() <= 18);

        // Dynamic Pill strips redundant "%", includes subtitle, and never duplicates "%".
        assert_eq!(
            format_live_activity_headline("Build #42 · 84%", "Release x64", Some(84)),
            "Build #42 · Release x64"
        );
        assert_eq!(
            format_live_activity_headline("Build #42 · 84%", "", Some(84)),
            "Build #42"
        );
    }
}
