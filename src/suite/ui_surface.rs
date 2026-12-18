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
        CaptureKind, DomainStatus, FeatureHealth, FeatureId,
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
    TriggerPower(u8),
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
    // Command Palette (#1) live answer
    pub palette_answer: Option<PaletteAnswerUi>,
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
            palette_answer: None,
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
            phone_status: "Ready (AES-GCM LAN)".into(),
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

        // Clipboard Vault (#2)
        let filter_tab = match self.clipboard_filter {
            1 => ClipFilterTab::Pinned,
            2 => ClipFilterTab::Images,
            3 => ClipFilterTab::Code,
            4 => ClipFilterTab::Colors,
            5 => ClipFilterTab::Links,
            _ => ClipFilterTab::All,
        };
        let hits = rt.vaults.clipboard.search("", filter_tab, None);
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
            "Ready · AES-256-GCM LAN".into()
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
    hit.clear();
    let ui = &s.suite_ui;
    let pal = ui.tokens.palette;
    let ink = pal.ink_primary;
    let dim = pal.ink_secondary;
    let faint = pal.ink_muted;
    let accent = pal.accent_primary;
    let warm = pal.accent_warm;
    let danger = pal.accent_danger;

    // Header bar
    c.bold("Glint 1.0 Suite", b(20.0, 12.0, 185.0, 32.0), 19, ink);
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
            "50/50 Ready"
        }
    );
    let badge_rect = b(208.0, 16.0, 178.0, 24.0);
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

    // Quick Gaming Yield toggle pill + Close button
    let yield_btn = b((c.w - 154.0).max(392.0), 15.0, 100.0, 26.0);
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

    let close = b(c.w - 46.0, 14.0, 30.0, 30.0);
    hit.push((close, Action::Back));
    let hot_close = hover.is_some_and(|(a, _, _)| a == Action::Back);
    if hot_close {
        c.fill(close, 10.0, HOVER);
    }
    c.sym("\u{e711}", close, 13, if hot_close { ink } else { dim });

    // Top Navigation Tabs (6 tabs)
    let tab_y = 50.0;
    let tab_pad = 16.0;
    let tab_gap = 6.0;
    let tab_w = ((c.w - tab_pad * 2.0 - tab_gap * 5.0) / 6.0).max(52.0);
    for (i, t) in SuitePanelTab::ALL.into_iter().enumerate() {
        let r = b(tab_pad + i as f32 * (tab_w + tab_gap), tab_y, tab_w, 30.0);
        let active = t == tab;
        let act = Action::Suite(SuiteUiCmd::OpenTab(t));
        hit.push((r, act));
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
        c.mid(t.label(), r, 12, if active { ink } else { dim });
    }

    c.line(16.0, 88.0, c.w - 16.0, 88.0, 0x24ff_ffff, 0.7);

    let body = b(
        16.0,
        96.0,
        (c.w - 32.0).max(200.0),
        (c.h - 134.0).max(160.0),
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
    let footer_y = c.h - 32.0;
    let footer_text = if !ui.status_banner.is_empty() {
        ui.status_banner.as_str()
    } else {
        "Alt+Space Palette · Win+Shift+V Clipboard · Ctrl+Shift+M Mic · Win+Shift+G Suite"
    };
    c.text(footer_text, b(18.0, footer_y, c.w - 36.0, 24.0), 11, faint);
}

#[allow(clippy::too_many_arguments)]
fn draw_overview(
    c: &Canvas,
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

    // Header row + pagination
    c.bold(
        &format!("All 50 Native Features (Page {}/{})", page + 1, pages),
        b(body.x, body.y, body.w - 144.0, 24.0),
        13,
        ink,
    );
    pill_button(
        c,
        hit,
        hover,
        b(body.x + body.w - 134.0, body.y, 62.0, 24.0),
        "‹ Prev",
        Action::Suite(SuiteUiCmd::OverviewPage(-1)),
        ink,
        TILE,
    );
    pill_button(
        c,
        hit,
        hover,
        b(body.x + body.w - 66.0, body.y, 66.0, 24.0),
        "Next ›",
        Action::Suite(SuiteUiCmd::OverviewPage(1)),
        ink,
        TILE,
    );

    let list_top = body.y + 32.0;
    let row_h = ((body.h - 36.0) / OVERVIEW_PER_PAGE as f32).clamp(36.0, 46.0);
    let slice = if start < end {
        &ui.health_50[start..end]
    } else {
        &[]
    };

    for (idx, item) in slice.iter().enumerate() {
        let y = list_top + idx as f32 * row_h;
        let row = b(body.x, y, body.w, row_h - 4.0);
        tile_surface(c, row, 11.0);
        let dot_col = match item.status {
            DomainStatus::Active => 0xff5ce6a0,
            DomainStatus::Ready => accent,
            DomainStatus::Yielded => warm,
            DomainStatus::Degraded => 0xffff_9f6b,
            DomainStatus::Disabled => 0xff6e_7787,
        };
        c.fill(
            b(row.x + 12.0, row.y + (row.h - 8.0) * 0.5, 8.0, 8.0),
            4.0,
            dot_col,
        );
        let meta = item.feature.meta();
        c.bold(
            &format!("#{:02}  {}", meta.rank, meta.title),
            b(row.x + 28.0, row.y + 3.0, (row.w - 178.0).max(80.0), 18.0),
            12,
            ink,
        );
        c.text(
            &format!("Tier {} · {}", meta.tier.code(), item.summary),
            b(row.x + 28.0, row.y + 19.0, (row.w - 178.0).max(80.0), 16.0),
            11,
            dim,
        );
        let is_on = item.status != DomainStatus::Disabled;
        pill_button(
            c,
            hit,
            hover,
            b(
                row.x + row.w - 134.0,
                row.y + (row.h - 24.0) * 0.5,
                58.0,
                24.0,
            ),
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
            b(
                row.x + row.w - 70.0,
                row.y + (row.h - 24.0) * 0.5,
                62.0,
                24.0,
            ),
            "Run",
            Action::Suite(SuiteUiCmd::TriggerFeature(item.feature)),
            ink,
            TILE,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_material(
    c: &Canvas,
    ui: &SuiteUiSnapshot,
    body: Box2,
    hover: Option<(Action, f32, f32)>,
    hit: &mut Hits,
    ink: u32,
    dim: u32,
    accent: u32,
) {
    c.bold(
        "6 Curated Material Families (#11)",
        b(body.x, body.y, body.w, 22.0),
        13,
        ink,
    );
    let cols = 3;
    let gap = 10.0;
    let card_w = (body.w - gap * (cols as f32 - 1.0)) / cols as f32;
    let card_h = 66.0;
    for (i, fam) in MaterialFamily::ALL.into_iter().enumerate() {
        let col = i % cols;
        let row = i / cols;
        let r = b(
            body.x + col as f32 * (card_w + gap),
            body.y + 28.0 + row as f32 * (card_h + 8.0),
            card_w,
            card_h,
        );
        let t = fam.default_tokens();
        let selected = fam == ui.family;
        let act = Action::Suite(SuiteUiCmd::SelectMaterial(fam));
        hit.push((r, act));
        c.gradient(r, 14.0, &t.surface_stops());
        c.border(
            inset(r, 0.7),
            13.3,
            if selected { accent } else { t.rim_stops()[0].1 },
            if selected { 1.8 } else { 0.9 },
        );
        // Specular accent swatch dot
        c.fill(
            b(r.x + 12.0, r.y + 12.0, 14.0, 14.0),
            7.0,
            t.palette.accent_primary,
        );
        c.bold(
            fam.display_name(),
            b(r.x + 32.0, r.y + 8.0, r.w - 42.0, 22.0),
            13,
            t.palette.ink_primary,
        );
        c.text(
            if selected {
                "Active Material"
            } else if fam.is_pro() {
                "Glint Pro Preset"
            } else {
                "Core Preset"
            },
            b(r.x + 12.0, r.y + 36.0, r.w - 24.0, 20.0),
            11,
            t.palette.ink_secondary,
        );
    }

    // Live Optical Sliders
    let sliders_y = body.y + 184.0;
    c.bold(
        "Live Optical Tokens (Real-Time Compositor)",
        b(body.x, sliders_y, body.w, 22.0),
        13,
        ink,
    );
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
        let y = sliders_y + 26.0 + i as f32 * 34.0;
        c.text(label, b(body.x, y, 162.0, 26.0), 12, dim);
        let bar = b(body.x + 168.0, y + 9.0, (body.w - 328.0).max(90.0), 8.0);
        c.fill(bar, 4.0, 0x22ff_ffff);
        let fill_w = (bar.w * frac.clamp(0.0, 1.0)).max(6.0);
        c.fill(b(bar.x, bar.y, fill_w, bar.h), 4.0, accent);
        c.right(&val_txt, b(bar.x + bar.w + 8.0, y, 64.0, 26.0), 12, ink);
        pill_button(
            c,
            hit,
            hover,
            b(body.x + body.w - 74.0, y + 1.0, 32.0, 24.0),
            "−",
            Action::Suite(dec),
            ink,
            TILE,
        );
        pill_button(
            c,
            hit,
            hover,
            b(body.x + body.w - 36.0, y + 1.0, 32.0, 24.0),
            "+",
            Action::Suite(inc),
            ink,
            TILE,
        );
    }

    // Export / Reload `.glinttheme` bar
    let act_y = body.y + body.h - 32.0;
    pill_button(
        c,
        hit,
        hover,
        b(body.x, act_y, 178.0, 28.0),
        "Export .glinttheme",
        Action::Suite(SuiteUiCmd::ExportTheme),
        ink,
        (accent & 0x00ff_ffff) | 0x3000_0000,
    );
    pill_button(
        c,
        hit,
        hover,
        b(body.x + 188.0, act_y, 168.0, 28.0),
        "Reload Saved Theme",
        Action::Suite(SuiteUiCmd::ReloadSavedTheme),
        ink,
        TILE,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_clipboard(
    c: &Canvas,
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
    for (i, label) in filters.into_iter().enumerate() {
        let active = ui.clipboard_filter as usize == i;
        pill_button(
            c,
            hit,
            hover,
            b(body.x + i as f32 * 74.0, body.y, 68.0, 26.0),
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
        b(body.x + body.w - 86.0, body.y, 86.0, 26.0),
        "Clear Unpin",
        Action::Suite(SuiteUiCmd::ClipboardClear),
        warm,
        TILE,
    );

    if ui.clipboard_cards.is_empty() {
        let empty = b(body.x, body.y + 40.0, body.w, 120.0);
        tile_surface(c, empty, 14.0);
        c.mid(
            "Clipboard Vault (#2) is ready · Copy text, hex colors, code, links, or screenshots",
            empty,
            13,
            dim,
        );
        return;
    }

    let cols = 2;
    let gap = 10.0;
    let cw = (body.w - gap) / cols as f32;
    let ch = 106.0;
    for (idx, card) in ui.clipboard_cards.iter().take(6).enumerate() {
        let r = b(
            body.x + (idx % cols) as f32 * (cw + gap),
            body.y + 36.0 + (idx / cols) as f32 * (ch + 10.0),
            cw,
            ch,
        );
        tile_surface(c, r, 14.0);
        if let Some(argb) = card.swatch_argb {
            c.fill(b(r.x + 10.0, r.y + 10.0, 32.0, 32.0), 8.0, argb);
            c.border(b(r.x + 10.5, r.y + 10.5, 31.0, 31.0), 7.5, 0x55ff_ffff, 1.0);
        }
        let tx = if card.swatch_argb.is_some() {
            r.x + 50.0
        } else {
            r.x + 12.0
        };
        let badge_txt = if card.has_ocr {
            format!("{} · OCR", card.kind_badge)
        } else {
            card.kind_badge.clone()
        };
        c.bold(&badge_txt, b(tx, r.y + 8.0, r.w - 130.0, 18.0), 11, accent);
        c.text(
            &card.preview,
            b(tx, r.y + 28.0, r.w - (tx - r.x) - 12.0, 42.0),
            12,
            ink,
        );
        pill_button(
            c,
            hit,
            hover,
            b(r.x + 10.0, r.y + r.h - 30.0, 74.0, 22.0),
            "Copy",
            Action::Suite(SuiteUiCmd::ClipboardPaste(idx)),
            ink,
            (accent & 0x00ff_ffff) | 0x2c00_0000,
        );
        pill_button(
            c,
            hit,
            hover,
            b(r.x + 90.0, r.y + r.h - 30.0, 68.0, 22.0),
            if card.pinned { "Pinned" } else { "Pin" },
            Action::Suite(SuiteUiCmd::ClipboardPin(idx)),
            if card.pinned { warm } else { dim },
            TILE,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_audio(
    c: &Canvas,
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
    let master = b(body.x, body.y, body.w, 114.0);
    tile_surface(c, master, 14.0);
    c.bold(
        "Audio Studio (#3) · Master Output & Stereo VU",
        b(master.x + 14.0, master.y + 8.0, master.w - 28.0, 22.0),
        13,
        ink,
    );

    // Output device chips
    for (i, dev) in ui.audio_devices.iter().take(3).enumerate() {
        let chip_w = ((master.w - 40.0) / 3.0).max(90.0);
        let r = b(
            master.x + 14.0 + i as f32 * (chip_w + 6.0),
            master.y + 34.0,
            chip_w,
            26.0,
        );
        let short: String = dev.name.chars().take(20).collect();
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

    // Dual-channel L/R stereo VU bars
    for (ch, (lbl, level)) in [("L", ui.master_vu_l), ("R", ui.master_vu_r)]
        .into_iter()
        .enumerate()
    {
        let y = master.y + 68.0 + ch as f32 * 18.0;
        c.text(lbl, b(master.x + 14.0, y - 2.0, 18.0, 14.0), 11, dim);
        let track = b(master.x + 34.0, y + 1.0, master.w - 50.0, 9.0);
        c.fill(track, 4.5, 0x20ff_ffff);
        if level > 0.01 {
            let w = (track.w * level.clamp(0.0, 1.0)).max(6.0);
            c.gradient(
                b(track.x, track.y, w, track.h),
                4.5,
                &[(0.0, 0xff4c_e89b), (1.0, accent)],
            );
        }
    }

    // Active Per-App Sessions
    let apps_y = body.y + 124.0;
    c.bold(
        "Per-App Mixer & Routing",
        b(body.x, apps_y, body.w, 22.0),
        13,
        ink,
    );
    if ui.audio_sessions.is_empty() {
        let card = b(body.x, apps_y + 26.0, body.w, 130.0);
        tile_surface(c, card, 14.0);
        c.mid("No active playback sessions right now", card, 13, dim);
    } else {
        for (i, sess) in ui.audio_sessions.iter().take(4).enumerate() {
            let y = apps_y + 26.0 + i as f32 * 40.0;
            let row = b(body.x, y, body.w, 34.0);
            tile_surface(c, row, 10.0);
            c.bold(
                &sess.app_name,
                b(row.x + 12.0, row.y + 2.0, 150.0, 18.0),
                12,
                ink,
            );
            // Mini app VU meter
            let vu = b(row.x + 12.0, row.y + 22.0, 138.0, 5.0);
            c.fill(vu, 2.5, 0x1eff_ffff);
            if sess.peak > 0.01 {
                c.fill(
                    b(vu.x, vu.y, (vu.w * sess.peak).max(4.0), 5.0),
                    2.5,
                    0xff5ce6a0,
                );
            }
            let vol_bar = b(row.x + 170.0, row.y + 13.0, (row.w - 360.0).max(80.0), 8.0);
            c.fill(vol_bar, 4.0, 0x20ff_ffff);
            c.fill(
                b(
                    vol_bar.x,
                    vol_bar.y,
                    vol_bar.w * (sess.volume_pct as f32 / 100.0),
                    8.0,
                ),
                4.0,
                if sess.muted { danger } else { accent },
            );
            c.right(
                &format!("{}%", sess.volume_pct),
                b(vol_bar.x + vol_bar.w + 6.0, row.y + 5.0, 42.0, 24.0),
                12,
                ink,
            );
            pill_button(
                c,
                hit,
                hover,
                b(row.x + row.w - 134.0, row.y + 5.0, 28.0, 24.0),
                "−",
                Action::Suite(SuiteUiCmd::AudioAppVolume(i, -5)),
                ink,
                TILE,
            );
            pill_button(
                c,
                hit,
                hover,
                b(row.x + row.w - 102.0, row.y + 5.0, 28.0, 24.0),
                "+",
                Action::Suite(SuiteUiCmd::AudioAppVolume(i, 5)),
                ink,
                TILE,
            );
            pill_button(
                c,
                hit,
                hover,
                b(row.x + row.w - 68.0, row.y + 5.0, 60.0, 24.0),
                if sess.muted { "Muted" } else { "Mute" },
                Action::Suite(SuiteUiCmd::AudioToggleAppMute(i)),
                if sess.muted { danger } else { ink },
                TILE,
            );
        }
    }

    // Bottom Hardware Mic Guard + Bluetooth Hi-Fi A2DP Codec Lock (#39)
    let foot = b(body.x, body.y + body.h - 54.0, body.w, 50.0);
    tile_surface(c, foot, 14.0);
    c.bold(
        "Mic Guard",
        b(foot.x + 12.0, foot.y + 6.0, 82.0, 18.0),
        12,
        ink,
    );
    let mtrack = b(foot.x + 12.0, foot.y + 28.0, 130.0, 8.0);
    c.fill(mtrack, 4.0, 0x20ff_ffff);
    if ui.mic_vu > 0.01 && !ui.pill_mic_muted {
        c.fill(
            b(mtrack.x, mtrack.y, (mtrack.w * ui.mic_vu).max(5.0), 8.0),
            4.0,
            GOLD,
        );
    }
    pill_button(
        c,
        hit,
        hover,
        b(foot.x + 156.0, foot.y + 11.0, 128.0, 28.0),
        if ui.pill_mic_muted {
            "Mic Muted (Unmute)"
        } else {
            "Mute Mic (Ctrl+Shift+M)"
        },
        Action::Suite(SuiteUiCmd::AudioToggleMic),
        if ui.pill_mic_muted { danger } else { ink },
        if ui.pill_mic_muted { 0x30ff_6b7a } else { TILE },
    );
    pill_button(
        c,
        hit,
        hover,
        b(foot.x + foot.w - 210.0, foot.y + 11.0, 198.0, 28.0),
        if ui.a2dp_lock {
            "BT Stereo A2DP Lock: ON"
        } else {
            "Lock BT Stereo Hi-Fi (#39)"
        },
        Action::Suite(SuiteUiCmd::AudioToggleA2dpLock),
        if ui.a2dp_lock { 0xff5ce6a0 } else { ink },
        if ui.a2dp_lock { 0x2a5c_e6a0 } else { TILE },
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_displays(
    c: &Canvas,
    ui: &SuiteUiSnapshot,
    body: Box2,
    hover: Option<(Action, f32, f32)>,
    hit: &mut Hits,
    ink: u32,
    dim: u32,
    accent: u32,
    warm: u32,
) {
    c.bold(
        "External Monitor DDC/CI Studio (#9)",
        b(body.x, body.y, body.w - 130.0, 24.0),
        13,
        ink,
    );
    pill_button(
        c,
        hit,
        hover,
        b(body.x + body.w - 118.0, body.y, 118.0, 24.0),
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

    if ui.monitors.is_empty() {
        let card = b(body.x, body.y + 32.0, body.w, 128.0);
        tile_surface(c, card, 14.0);
        c.mid(
            "DDC/CI monitor discovery ready · Press Refresh or connect external display",
            card,
            12,
            dim,
        );
    } else {
        for (i, mon) in ui.monitors.iter().take(2).enumerate() {
            let r = b(body.x, body.y + 32.0 + i as f32 * 82.0, body.w, 74.0);
            tile_surface(c, r, 14.0);
            let tag = if mon.ddcci_supported {
                "DDC/CI"
            } else {
                "Internal"
            };
            c.bold(
                &format!("{}  ·  {}  ·  {}", mon.label, tag, mon.input_label),
                b(r.x + 12.0, r.y + 6.0, r.w - 140.0, 20.0),
                12,
                ink,
            );
            c.right(
                &format!("{}%", mon.brightness),
                b(r.x + r.w - 120.0, r.y + 6.0, 42.0, 20.0),
                12,
                ink,
            );
            pill_button(
                c,
                hit,
                hover,
                b(r.x + r.w - 72.0, r.y + 5.0, 30.0, 22.0),
                "−",
                Action::Suite(SuiteUiCmd::DisplayBrightness(i, -10)),
                ink,
                TILE,
            );
            pill_button(
                c,
                hit,
                hover,
                b(r.x + r.w - 38.0, r.y + 5.0, 30.0, 22.0),
                "+",
                Action::Suite(SuiteUiCmd::DisplayBrightness(i, 10)),
                ink,
                TILE,
            );
            let bar = b(r.x + 12.0, r.y + 32.0, r.w - 24.0, 8.0);
            c.fill(bar, 4.0, 0x20ff_ffff);
            c.fill(
                b(
                    bar.x,
                    bar.y,
                    (bar.w * mon.brightness as f32 / 100.0).max(6.0),
                    8.0,
                ),
                4.0,
                accent,
            );
            // Input source chips (DP1 = 0x0F, HDMI1 = 0x11, USB-C = 0x1B)
            for (j, (lbl, vcp)) in [("DP 1", 0x0Fu16), ("HDMI 1", 0x11), ("USB-C", 0x1B)]
                .into_iter()
                .enumerate()
            {
                pill_button(
                    c,
                    hit,
                    hover,
                    b(r.x + 12.0 + j as f32 * 76.0, r.y + 46.0, 68.0, 22.0),
                    lbl,
                    Action::Suite(SuiteUiCmd::DisplayInput(i, vcp)),
                    dim,
                    TILE,
                );
            }
        }
    }

    // Circadian Night Shift Card (#9)
    let ns = b(body.x, body.y + 206.0, body.w, 86.0);
    tile_surface(c, ns, 14.0);
    c.bold(
        &format!("Circadian Night Shift  ·  {}K", ui.night_shift_kelvin),
        b(ns.x + 14.0, ns.y + 8.0, ns.w - 28.0, 22.0),
        13,
        warm,
    );
    let warmth = ((6500.0 - ui.night_shift_kelvin as f32) / (6500.0 - 2700.0)).clamp(0.0, 1.0);
    let kbar = b(ns.x + 14.0, ns.y + 36.0, ns.w - 28.0, 8.0);
    c.fill(kbar, 4.0, 0x22ff_ffff);
    c.gradient(
        b(kbar.x, kbar.y, (kbar.w * warmth).max(8.0), 8.0),
        4.0,
        &[(0.0, accent), (1.0, warm)],
    );
    pill_button(
        c,
        hit,
        hover,
        b(ns.x + 14.0, ns.y + 52.0, 108.0, 24.0),
        "Warmer −400K",
        Action::Suite(SuiteUiCmd::NightShiftDelta(-400)),
        warm,
        TILE,
    );
    pill_button(
        c,
        hit,
        hover,
        b(ns.x + 130.0, ns.y + 52.0, 108.0, 24.0),
        "Cooler +400K",
        Action::Suite(SuiteUiCmd::NightShiftDelta(400)),
        accent,
        TILE,
    );
    pill_button(
        c,
        hit,
        hover,
        b(ns.x + 246.0, ns.y + 52.0, 112.0, 24.0),
        "Reset 6500K",
        Action::Suite(SuiteUiCmd::NightShiftReset),
        ink,
        TILE,
    );

    // Wallpaper Reactive & Solar Wallpapers (#40)
    let wp = b(body.x, body.y + 302.0, body.w, 86.0);
    tile_surface(c, wp, 14.0);
    c.bold(
        &format!(
            "Wallpaper Reactive & Solar Packs (#40) · {}",
            ui.solar_pack_name
        ),
        b(wp.x + 14.0, wp.y + 10.0, wp.w - 28.0, 22.0),
        13,
        ink,
    );
    pill_button(
        c,
        hit,
        hover,
        b(wp.x + 14.0, wp.y + 44.0, 186.0, 28.0),
        if ui.wallpaper_reactive {
            "Reactive Tint: ON"
        } else {
            "Enable Reactive Tint"
        },
        Action::Suite(SuiteUiCmd::WallpaperToggleReactive),
        if ui.wallpaper_reactive { accent } else { ink },
        TILE,
    );
    pill_button(
        c,
        hit,
        hover,
        b(wp.x + 210.0, wp.y + 44.0, 180.0, 28.0),
        "Cycle Solar Pack",
        Action::Suite(SuiteUiCmd::WallpaperNextSolarPack),
        ink,
        TILE,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_tools(
    c: &Canvas,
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
    c.bold(
        &format!(
            "Tools, Workspaces & Continuity (Page {}/{})",
            page + 1,
            TOOLS_TOTAL_PAGES
        ),
        b(body.x, body.y, body.w - 144.0, 24.0),
        13,
        ink,
    );
    pill_button(
        c,
        hit,
        hover,
        b(body.x + body.w - 134.0, body.y, 62.0, 24.0),
        "‹ Prev",
        Action::Suite(SuiteUiCmd::ToolsPage(-1)),
        ink,
        TILE,
    );
    pill_button(
        c,
        hit,
        hover,
        b(body.x + body.w - 66.0, body.y, 66.0, 24.0),
        "Next ›",
        Action::Suite(SuiteUiCmd::ToolsPage(1)),
        ink,
        TILE,
    );

    if page == 0 {
        // Row 1: Context Workspace Profiles (#4)
        let ws = b(body.x, body.y + 32.0, body.w, 66.0);
        tile_surface(c, ws, 13.0);
        c.bold(
            &format!(
                "Workspace Profiles (#4)  ·  Active: {}",
                ui.active_workspace
            ),
            b(ws.x + 12.0, ws.y + 6.0, ws.w - 24.0, 20.0),
            12,
            ink,
        );
        for (i, name) in ["Coding", "Design", "Focus", "Gaming"]
            .into_iter()
            .enumerate()
        {
            let bw = (ws.w - 42.0) / 4.0;
            let active = ui.active_workspace.eq_ignore_ascii_case(name);
            pill_button(
                c,
                hit,
                hover,
                b(ws.x + 12.0 + i as f32 * (bw + 6.0), ws.y + 32.0, bw, 26.0),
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
        let cap = b(body.x, body.y + 106.0, body.w, 66.0);
        tile_surface(c, cap, 13.0);
        c.bold(
            "Capture Studio (#5) · Color Picker & Ruler (#26)",
            b(cap.x + 12.0, cap.y + 6.0, cap.w - 24.0, 20.0),
            12,
            ink,
        );
        let cap_btns = [
            ("Snip", SuiteUiCmd::StartCapture(CaptureKind::Region)),
            ("Live OCR", SuiteUiCmd::StartCapture(CaptureKind::LiveOcr)),
            (
                "Pin Card",
                SuiteUiCmd::StartCapture(CaptureKind::PinToScreen),
            ),
            (
                "60fps Clip",
                SuiteUiCmd::StartCapture(CaptureKind::RecordClip),
            ),
            (
                "Color Loupe",
                SuiteUiCmd::TriggerFeature(FeatureId::F26ColorPickerRuler),
            ),
        ];
        let cbw = (cap.w - 48.0) / cap_btns.len() as f32;
        for (i, (lbl, cmd)) in cap_btns.into_iter().enumerate() {
            pill_button(
                c,
                hit,
                hover,
                b(
                    cap.x + 12.0 + i as f32 * (cbw + 6.0),
                    cap.y + 32.0,
                    cbw,
                    26.0,
                ),
                lbl,
                Action::Suite(cmd),
                ink,
                TILE,
            );
        }

        // Row 3: Power Overlay (#21) & Caffeine / Presentation (#22)
        let pwr = b(body.x, body.y + 180.0, body.w, 68.0);
        tile_surface(c, pwr, 13.0);
        c.bold(
            "Power Deck (#21) & Keep-Awake / Presentation (#22)",
            b(pwr.x + 12.0, pwr.y + 6.0, pwr.w - 24.0, 20.0),
            12,
            ink,
        );
        let pbtns = [
            ("Lock", SuiteUiCmd::TriggerPower(0), ink),
            ("Sleep", SuiteUiCmd::TriggerPower(1), ink),
            ("Sleep 30m", SuiteUiCmd::TriggerPower(5), accent),
            ("Shut Down", SuiteUiCmd::TriggerPower(4), danger),
            (
                if ui.keep_awake_active {
                    "Awake: ON"
                } else {
                    "Keep Awake"
                },
                SuiteUiCmd::ToggleKeepAwake,
                if ui.keep_awake_active { warm } else { ink },
            ),
            (
                if ui.presentation_active {
                    "Present: ON"
                } else {
                    "Present"
                },
                SuiteUiCmd::TogglePresentation,
                if ui.presentation_active { accent } else { ink },
            ),
        ];
        let pbw = (pwr.w - 54.0) / pbtns.len() as f32;
        for (i, (lbl, cmd, col)) in pbtns.into_iter().enumerate() {
            pill_button(
                c,
                hit,
                hover,
                b(
                    pwr.x + 12.0 + i as f32 * (pbw + 6.0),
                    pwr.y + 34.0,
                    pbw,
                    26.0,
                ),
                lbl,
                Action::Suite(cmd),
                col,
                TILE,
            );
        }

        // Row 4: Continuity Cards (#8 Pocket, #10 Quick Look, #12 Phone Bridge, #13 Tray & Batteries)
        let c1 = b(body.x, body.y + 258.0, (body.w - 10.0) * 0.5, 118.0);
        let c2 = b(c1.x + c1.w + 10.0, body.y + 258.0, c1.w, 118.0);
        tile_surface(c, c1, 13.0);
        c.bold(
            "Pocket (#8) · Quick Look (#10) · Phone (#12)",
            b(c1.x + 12.0, c1.y + 8.0, c1.w - 24.0, 20.0),
            12,
            ink,
        );
        c.text(
            &format!("Pocket: {} staged · {}", ui.pocket_count, ui.phone_status),
            b(c1.x + 12.0, c1.y + 30.0, c1.w - 24.0, 20.0),
            11,
            dim,
        );
        pill_button(
            c,
            hit,
            hover,
            b(c1.x + 12.0, c1.y + 56.0, 96.0, 26.0),
            "Glint Pocket",
            Action::Suite(SuiteUiCmd::TriggerFeature(FeatureId::F08GlintPocket)),
            ink,
            TILE,
        );
        pill_button(
            c,
            hit,
            hover,
            b(c1.x + 114.0, c1.y + 56.0, 96.0, 26.0),
            "Quick Look",
            Action::Suite(SuiteUiCmd::TriggerFeature(FeatureId::F10QuickLook)),
            ink,
            TILE,
        );
        pill_button(
            c,
            hit,
            hover,
            b(c1.x + 216.0, c1.y + 56.0, (c1.w - 228.0).max(80.0), 26.0),
            "Phone Sync",
            Action::Suite(SuiteUiCmd::TriggerFeature(FeatureId::F12PhoneBridge)),
            accent,
            TILE,
        );

        tile_surface(c, c2, 13.0);
        c.bold(
            &format!(
                "Tray & Peripheral Batteries (#13) · {} icons",
                ui.tray_count
            ),
            b(c2.x + 12.0, c2.y + 8.0, c2.w - 24.0, 20.0),
            12,
            ink,
        );
        if ui.peripheral_batteries.is_empty() {
            c.text(
                "No Bluetooth/XInput battery peripherals reported",
                b(c2.x + 12.0, c2.y + 32.0, c2.w - 24.0, 20.0),
                11,
                dim,
            );
        } else {
            for (bi, (name, pct)) in ui.peripheral_batteries.iter().take(2).enumerate() {
                c.text(
                    &format!("{name} · {pct}%"),
                    b(
                        c2.x + 12.0,
                        c2.y + 30.0 + bi as f32 * 18.0,
                        c2.w - 24.0,
                        18.0,
                    ),
                    11,
                    if *pct < 15 { danger } else { dim },
                );
            }
        }
        pill_button(
            c,
            hit,
            hover,
            b(c2.x + 12.0, c2.y + 82.0, 140.0, 26.0),
            "Refresh Tray/Batt",
            Action::Suite(SuiteUiCmd::TriggerFeature(FeatureId::F13SystemTrayHub)),
            ink,
            TILE,
        );
    } else {
        // Page 2: Productivity, Ecosystem, Dev & Opt-in Sensory Labs (#15, #19, #23-#50)
        let tiles: [(&str, &str, SuiteUiCmd, bool); 12] = [
            (
                "Emoji Studio (#15)",
                "Win+Shift+E",
                SuiteUiCmd::TriggerFeature(FeatureId::F15EmojiPicker),
                false,
            ),
            (
                "Text Snippets (#19)",
                "Dynamic Templates",
                SuiteUiCmd::TriggerFeature(FeatureId::F19TextSnippets),
                false,
            ),
            (
                "Focus Studio (#25)",
                "Procedural Audio",
                SuiteUiCmd::TriggerFeature(FeatureId::F25FocusStudio),
                false,
            ),
            (
                "Calendar Sync (#23)",
                "ICS / Join Pill",
                SuiteUiCmd::TriggerFeature(FeatureId::F23CalendarSync),
                false,
            ),
            (
                "Widget SDK (#24)",
                "Marketplace",
                SuiteUiCmd::TriggerFeature(FeatureId::F24WidgetMarketplace),
                false,
            ),
            (
                "Startup Audit (#34)",
                "Boot Bloat Guard",
                SuiteUiCmd::TriggerFeature(FeatureId::F34SmartStartAuditor),
                false,
            ),
            (
                "Dev Hub Ports (#35)",
                "TCP/Docker/WSL",
                SuiteUiCmd::TriggerFeature(FeatureId::F35DevCommandHub),
                false,
            ),
            (
                "Privacy Shield (#42)",
                "Win+Shift+B",
                SuiteUiCmd::ToggleStreamerShield,
                ui.streamer_shield_active,
            ),
            (
                "Top Menu Bar (#47)",
                "Opt-In Bar",
                SuiteUiCmd::ToggleTopBar,
                ui.topbar_enabled,
            ),
            (
                "FFT Visualizer (#48)",
                "Opt-In Spectrum",
                SuiteUiCmd::ToggleVisualizer,
                ui.visualizer_active,
            ),
            (
                "Acoustics / EyeCare",
                "#45 & #49 Opt-In",
                SuiteUiCmd::ToggleEyeCare,
                false,
            ),
            (
                "Prism Companion (#50)",
                "Opt-In Origami",
                SuiteUiCmd::TogglePrismPet,
                ui.prism_pet.is_some(),
            ),
        ];
        let cols = 3;
        let gap = 10.0;
        let tw = (body.w - gap * 2.0) / cols as f32;
        let th = 78.0;
        for (i, (title, sub, cmd, active)) in tiles.into_iter().enumerate() {
            let r = b(
                body.x + (i % cols) as f32 * (tw + gap),
                body.y + 34.0 + (i / cols) as f32 * (th + 10.0),
                tw,
                th,
            );
            let act = Action::Suite(cmd);
            hit.push((r, act));
            tile_surface(c, r, 13.0);
            if active {
                c.border(inset(r, 0.6), 12.4, accent, 1.4);
            }
            c.bold(title, b(r.x + 12.0, r.y + 12.0, r.w - 24.0, 22.0), 12, ink);
            c.text(
                sub,
                b(r.x + 12.0, r.y + 38.0, r.w - 24.0, 20.0),
                11,
                if active { accent } else { dim },
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn pill_button(
    c: &Canvas,
    hit: &mut Hits,
    hover: Option<(Action, f32, f32)>,
    rect: Box2,
    label: &str,
    action: Action,
    fg: u32,
    bg: u32,
) {
    hit.push((rect, action));
    let hot = hover.is_some_and(|(a, _, _)| a == action);
    c.fill(
        rect,
        (rect.h * 0.36).min(10.0),
        if hot { HOVER } else { bg },
    );
    c.mid(label, rect, 11, fg);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suite::perf::{HardwareProfile, PowerState};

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
}
