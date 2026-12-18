#![allow(dead_code)] // Wave 4 unified runtime orchestrator consumed by Glint UI & integration surfaces.
//! Unified Live Orchestrator (`SuiteRuntime`) for all 50 Glint 1.0 Features.
//!
//! Owns:
//! - Wave 0 Core: [`ThemeStudio`] (`#11`), [`GamingYieldEngine`] (`#20`), [`SuiteConfig`],
//!   [`SuiteBus`], [`SuiteHub`], and optional Win32 [`NamedPipeServer`] (`\\.\pipe\GlintLiveActivity`).
//! - All 10 disjoint domain controllers covering the remaining 48 features (`#1..=#50` exact 50/50 coverage).
//!
//! Responsibilities:
//! - Unified `SuiteAction` dispatch with cross-domain propagation (`#4 -> #3/#9/#7/#46/#20`,
//!   `#3 <-> #6`, `#25 -> #7/#6/#50`, `#42 -> notifications + window exclusion`, `#8 -> #12/#6`,
//!   `#23/#33 -> #6`, `#11/#40 -> ThemeTokens`).
//! - Yield-aware, `PerfTier`-paced `tick_background()` guaranteeing 0% background poll/GPU work
//!   during fullscreen games (`#20`) and sub-millisecond frame overhead.
//! - Zero-allocation-friendly paint snapshots (`palette_query()`, `dock_overlay_snapshot()`) ready
//!   for `src/ui.rs`, `src/paint.rs`, and `src/dock_shape.rs`.

use crate::{
    suite::{
        bus::{
            DirtyFlags, HubSnapshot, LiveActivityFrame, NamedPipeServer, PipeHandle, SuiteBus,
            SuiteEvent, SuiteHub, DEFAULT_LIVE_ACTIVITY_PIPE,
        },
        capture::CaptureDomain,
        continuity::ContinuityDomain,
        hardware::{visualizer::SpectrumFrame, HardwareDomain},
        overlays::{
            caffeine::{CaffeineController, MockExecutionStateBackend},
            eyecare::{EyeCareConfig, EyeCareController},
            live_activity::{DynamicPillView, LiveActivityEngine, MockMicBackend},
            power_overlay::{MockPowerBackend, PowerOverlayController},
            prism_pet::{CompanionGeometry, PrismCompanion},
            privacy_shield::{
                MockDisplayAffinityBackend, PrivacyShieldController, RedactedNotification,
                SensitiveSurfaceKind,
            },
            OverlaysDomain,
        },
        palette::{
            command_palette::{PaletteLayout, PaletteSnapshot},
            PaletteDomain,
        },
        perf::{
            AdaptiveBudget, GamingYieldEngine, HardwareProfile, PerfTier, YieldReason,
            YieldTransition,
        },
        productivity::ProductivityDomain,
        shell_dock::{
            redesign::DockRedesignLayout,
            topbar::{ShellBarSplit, TopBarLayout},
            ShellDockDomain,
        },
        vaults::VaultsDomain,
        widgets_v2::WidgetsV2Domain,
        window_mgr::WindowMgrDomain,
        ActionOutcome, FeatureHealth, FeatureId, FeatureRuntime, SuiteAction, SuiteConfig,
    },
    theme_studio::{
        load_theme_from_path, MaterialFamily, ResponsiveMetrics, ThemeStudio, ThemeTokens,
    },
};
use std::{
    io,
    path::{Path, PathBuf},
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use windows::Win32::Foundation::HWND;

/// Summary returned by [`SuiteRuntime::tick_background`] for diagnostics and frame pacing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TickSummary {
    pub now_ms: u64,
    pub dt_ms: u64,
    pub perf_tier: PerfTier,
    pub yielded: bool,
    pub polls_run: usize,
    pub pipe_events_ingested: usize,
    pub active_activities: usize,
    pub dirty: DirtyFlags,
}

/// Complete instant Command Palette snapshot ready for `src/ui.rs` / `src/paint.rs`.
#[derive(Clone, Debug, PartialEq)]
pub struct PaletteUiSnapshot {
    pub snapshot: PaletteSnapshot,
    pub layout: PaletteLayout,
    pub tokens: ThemeTokens,
    pub elapsed_us: u64,
}

/// Complete dock & shell overlay snapshot ready for `src/paint.rs` and `src/dock_shape.rs`.
#[derive(Clone, Debug, PartialEq)]
pub struct DockSuiteSnapshot {
    pub theme_revision: u64,
    pub theme_family: MaterialFamily,
    pub tokens: ThemeTokens,
    pub budget: AdaptiveBudget,
    pub gaming_yielding: bool,
    pub effective_frost_sigma: f32,
    pub dock_layout: DockRedesignLayout,
    pub top_bar_layout: Option<TopBarLayout>,
    pub bar_split: ShellBarSplit,
    pub dynamic_pill: DynamicPillView,
    pub active_badge_count: usize,
    pub active_progress_count: usize,
    pub visualizer_frame: SpectrumFrame,
    pub prism_companion: Option<CompanionGeometry>,
    pub streamer_shield_active: bool,
    pub panic_blur_active: bool,
    pub keep_awake_active: bool,
}

/// Unified Glint 1.0 live orchestrator spanning Wave 0 core + all 10 domain controllers (50/50 features).
pub struct SuiteRuntime {
    pub theme_studio: ThemeStudio,
    pub gaming_yield: GamingYieldEngine,
    pub config: SuiteConfig,
    pub bus: SuiteBus,
    pub hub: SuiteHub,
    pipe_server: Option<PipeHandle>,
    pub shell_dock: ShellDockDomain,
    pub window_mgr: WindowMgrDomain,
    pub overlays: OverlaysDomain,
    pub hardware: HardwareDomain,
    pub palette: PaletteDomain,
    pub vaults: VaultsDomain,
    pub capture: CaptureDomain,
    pub continuity: ContinuityDomain,
    pub widgets_v2: WidgetsV2Domain,
    pub productivity: ProductivityDomain,
    live_mode: bool,
    material_studio_open: bool,
    last_tick_ms: Option<u64>,
    last_poll_ms: u64,
    app_count_hint: usize,
    last_cursor_dip: Option<(f32, f32)>,
}

impl Default for SuiteRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl SuiteRuntime {
    /// Creates a production `SuiteRuntime` wired to real Win32/WinRT backends with zero startup threads.
    pub fn new() -> Self {
        let config = SuiteConfig::default();
        let theme_studio = ThemeStudio::default();
        let gaming_yield = GamingYieldEngine::new(config.gaming_yield.clone());
        let mut rt = Self {
            theme_studio,
            gaming_yield,
            config,
            bus: SuiteBus::new(),
            hub: SuiteHub::new(),
            pipe_server: None,
            shell_dock: ShellDockDomain::const_new(),
            window_mgr: WindowMgrDomain::new(),
            overlays: OverlaysDomain::with_live_win32(),
            hardware: HardwareDomain::new(),
            palette: PaletteDomain::new(),
            vaults: VaultsDomain::new(),
            capture: CaptureDomain::new(),
            continuity: ContinuityDomain::new(),
            widgets_v2: WidgetsV2Domain::new(),
            productivity: ProductivityDomain::new(),
            live_mode: true,
            material_studio_open: false,
            last_tick_ms: None,
            last_poll_ms: 0,
            app_count_hint: 9,
            last_cursor_dip: None,
        };
        rt.sync_theme_tokens_everywhere();
        rt.sync_environment_gates_everywhere();
        rt
    }

    /// Loads persisted suite configuration, active `.glinttheme`, profiles, and vaults from `%LOCALAPPDATA%\Glint`.
    pub fn load_or_default() -> Self {
        let config = SuiteConfig::load();
        let theme_studio = ThemeStudio::load_or_default();
        let mut gaming_yield = GamingYieldEngine::new(config.gaming_yield.clone());
        gaming_yield.set_perf_override(config.perf_override);
        let mut rt = Self {
            theme_studio,
            gaming_yield,
            config,
            bus: SuiteBus::new(),
            hub: SuiteHub::new(),
            pipe_server: None,
            shell_dock: ShellDockDomain::new(),
            window_mgr: WindowMgrDomain::load_or_default(),
            overlays: OverlaysDomain::with_live_win32(),
            hardware: HardwareDomain::new(),
            palette: PaletteDomain::new(),
            vaults: VaultsDomain::load_or_default(),
            capture: CaptureDomain::new(),
            continuity: ContinuityDomain::new(),
            widgets_v2: WidgetsV2Domain::new(),
            productivity: ProductivityDomain::new(),
            live_mode: true,
            material_studio_open: false,
            last_tick_ms: None,
            last_poll_ms: 0,
            app_count_hint: 9,
            last_cursor_dip: None,
        };
        rt.apply_config_feature_overrides();
        rt.sync_theme_tokens_everywhere();
        rt.sync_environment_gates_everywhere();
        rt
    }

    /// Creates a deterministic, side-effect-free `SuiteRuntime` backed by mock OS executors
    /// (safe for exhaustive unit/stress tests without altering host power, mic, gamma, or DNS).
    pub fn new_simulated(hardware: HardwareProfile, marketplace_dir: PathBuf) -> Self {
        let config = SuiteConfig::default();
        let theme_studio = ThemeStudio::default();
        let gaming_yield = GamingYieldEngine::with_hardware(config.gaming_yield.clone(), hardware);

        let mut overlays = OverlaysDomain::default();
        overlays.live_activity =
            LiveActivityEngine::with_mic_backend(Box::new(MockMicBackend::new(false)));
        overlays.power_overlay =
            PowerOverlayController::with_backend(Box::new(MockPowerBackend::new()));
        overlays.caffeine =
            CaffeineController::with_backend(Box::new(MockExecutionStateBackend::new()));
        overlays.privacy_shield = PrivacyShieldController::with_affinity_backend(Box::new(
            MockDisplayAffinityBackend::new(),
        ));
        overlays.eyecare = EyeCareController::new(EyeCareConfig::default());
        overlays.prism_pet = PrismCompanion::new();

        let mut rt = Self {
            theme_studio,
            gaming_yield,
            config,
            bus: SuiteBus::new(),
            hub: SuiteHub::new(),
            pipe_server: None,
            shell_dock: ShellDockDomain::const_new(),
            window_mgr: WindowMgrDomain::new_headless(),
            overlays,
            hardware: HardwareDomain::new_simulated(),
            palette: PaletteDomain::new_simulated(),
            vaults: VaultsDomain::new_headless(),
            capture: CaptureDomain::new_headless(),
            continuity: ContinuityDomain::new_simulated(),
            widgets_v2: WidgetsV2Domain::new_simulated(marketplace_dir),
            productivity: ProductivityDomain::new_simulated(),
            live_mode: false,
            material_studio_open: false,
            last_tick_ms: None,
            last_poll_ms: 0,
            app_count_hint: 9,
            last_cursor_dip: None,
        };
        rt.sync_theme_tokens_everywhere();
        rt.sync_environment_gates_everywhere();
        rt
    }

    /// Starts the native Win32 Named Pipe server (`\\.\pipe\GlintLiveActivity` by default)
    /// feeding external CLI/CI/download frames directly into `SuiteBus` + `SuiteHub`.
    pub fn start_live_activity_pipe(&mut self, pipe_name: Option<&str>) -> io::Result<()> {
        self.stop_live_activity_pipe();
        let target = pipe_name.unwrap_or(DEFAULT_LIVE_ACTIVITY_PIPE);
        let handle = NamedPipeServer::start(target, self.bus.clone(), self.hub.clone())?;
        self.pipe_server = Some(handle);
        Ok(())
    }

    pub fn stop_live_activity_pipe(&mut self) {
        if let Some(handle) = self.pipe_server.take() {
            handle.stop();
        }
    }

    pub fn has_live_activity_pipe(&self) -> bool {
        self.pipe_server.is_some()
    }

    pub fn bind_ui_hwnd(&self, hwnd: HWND, msg: u32) {
        self.bus.bind_hwnd(hwnd, msg);
    }

    pub fn unbind_ui_hwnd(&self) {
        self.bus.unbind_hwnd();
    }

    pub fn set_cursor_dip(&mut self, cursor: Option<(f32, f32)>) {
        self.last_cursor_dip = cursor;
    }

    pub fn set_app_count_hint(&mut self, count: usize) {
        self.app_count_hint = count.max(1);
    }

    pub fn hub_snapshot(&self) -> HubSnapshot {
        self.hub.snapshot()
    }

    /// Applies Feature #42 Privacy Shield notification redaction when shielding is active.
    pub fn redact_notification(&self, app: &str, title: &str, body: &str) -> RedactedNotification {
        self.overlays
            .privacy_shield
            .redact_notification(app, title, body)
    }

    /// Registers a sensitive Glint overlay HWND for Win32 `WDA_EXCLUDEFROMCAPTURE` (#42).
    pub fn register_sensitive_window(&mut self, hwnd: isize, kind: SensitiveSurfaceKind) {
        let _ = self
            .overlays
            .privacy_shield
            .register_sensitive_window(hwnd, kind);
    }

    /// Broadcasts direct `theme_studio` optical/reload edits to all domains, hub, and event bus.
    pub fn sync_after_theme_edit(&mut self) {
        let rev = self.theme_studio.revision();
        self.on_theme_updated(rev);
    }

    /// Unified dispatch routing EVERY `SuiteAction` across all 50 features with cross-domain sync.
    pub fn dispatch(&mut self, action: &SuiteAction) -> ActionOutcome {
        let now_ms = now_epoch_ms();
        let outcome = match action {
            // ----------------------------------------------------------------
            // Wave 0: #11 Material & Theme Studio
            // ----------------------------------------------------------------
            SuiteAction::ApplyThemeFamily { family } => {
                let rev = self.theme_studio.select_family(*family);
                self.on_theme_updated(rev);
                ActionOutcome::handled(
                    FeatureId::F11MaterialStudio,
                    format!(
                        "Applied Material Family {} (rev {rev})",
                        family.display_name()
                    ),
                    DirtyFlags::THEME | DirtyFlags::DOCK | DirtyFlags::WIDGETS,
                )
            }
            SuiteAction::ApplyThemeFile { path } => match load_theme_from_path(Path::new(path)) {
                Ok(theme) => match self.theme_studio.apply_theme(theme) {
                    Ok(rev) => {
                        self.on_theme_updated(rev);
                        ActionOutcome::handled(
                            FeatureId::F11MaterialStudio,
                            format!(
                                "Applied .glinttheme `{}` (rev {rev})",
                                self.theme_studio.active().name
                            ),
                            DirtyFlags::THEME | DirtyFlags::DOCK | DirtyFlags::WIDGETS,
                        )
                    }
                    Err(e) => ActionOutcome::rejected(FeatureId::F11MaterialStudio, e.to_string()),
                },
                Err(e) => ActionOutcome::rejected(FeatureId::F11MaterialStudio, e.to_string()),
            },
            SuiteAction::OpenFeature {
                feature: FeatureId::F11MaterialStudio,
            } => {
                self.material_studio_open = true;
                ActionOutcome::handled(
                    FeatureId::F11MaterialStudio,
                    "Opened Glint Material & Theme Studio",
                    DirtyFlags::THEME | DirtyFlags::DOCK,
                )
            }
            SuiteAction::ToggleFeature {
                feature: FeatureId::F11MaterialStudio,
            } => {
                self.material_studio_open = !self.material_studio_open;
                ActionOutcome::handled(
                    FeatureId::F11MaterialStudio,
                    if self.material_studio_open {
                        "Opened Glint Material & Theme Studio"
                    } else {
                        "Closed Glint Material & Theme Studio"
                    },
                    DirtyFlags::THEME | DirtyFlags::DOCK,
                )
            }
            SuiteAction::SetFeatureEnabled {
                feature: FeatureId::F11MaterialStudio,
                enabled,
            } => {
                self.config
                    .set_enabled(FeatureId::F11MaterialStudio, *enabled);
                if !*enabled {
                    self.material_studio_open = false;
                }
                ActionOutcome::handled(
                    FeatureId::F11MaterialStudio,
                    format!(
                        "Material Studio {}",
                        if *enabled { "enabled" } else { "disabled" }
                    ),
                    DirtyFlags::THEME | DirtyFlags::SUITE_CONFIG,
                )
            }
            SuiteAction::Custom {
                feature: FeatureId::F11MaterialStudio,
                command,
                payload,
            } => self.handle_material_studio_custom(command, payload.as_deref()),

            // ----------------------------------------------------------------
            // Wave 0: #20 Global Gaming & Fullscreen Auto-Yield Mode
            // ----------------------------------------------------------------
            SuiteAction::SetGamingYieldOverride { force_yield } => {
                let transition = self.gaming_yield.set_manual_override(*force_yield, now_ms);
                self.on_yield_transition(&transition, now_ms);
                ActionOutcome::handled(
                    FeatureId::F20GamingAutoYield,
                    format!(
                        "Gaming Auto-Yield override={force_yield:?} (active={})",
                        self.gaming_yield.should_yield_gpu()
                    ),
                    DirtyFlags::GAMING_YIELD
                        | DirtyFlags::DOCK
                        | DirtyFlags::WIDGETS
                        | DirtyFlags::CENTER_PILL,
                )
            }
            SuiteAction::OpenFeature {
                feature: FeatureId::F20GamingAutoYield,
            } => ActionOutcome::handled(
                FeatureId::F20GamingAutoYield,
                format!(
                    "Gaming Auto-Yield status: {} (tier {:?})",
                    self.gaming_yield.active_reason().label(),
                    self.gaming_yield.effective_perf_tier()
                ),
                DirtyFlags::GAMING_YIELD,
            ),
            SuiteAction::ToggleFeature {
                feature: FeatureId::F20GamingAutoYield,
            } => {
                let next = !self.gaming_yield.config.enabled;
                self.gaming_yield.config.enabled = next;
                self.config.gaming_yield.enabled = next;
                self.config.set_enabled(FeatureId::F20GamingAutoYield, next);
                if !next {
                    let tr = self.gaming_yield.set_manual_override(Some(false), now_ms);
                    self.on_yield_transition(&tr, now_ms);
                    let _ = self.gaming_yield.set_manual_override(None, now_ms);
                }
                self.sync_environment_gates_everywhere();
                ActionOutcome::handled(
                    FeatureId::F20GamingAutoYield,
                    format!(
                        "Gaming Auto-Yield {}",
                        if next { "enabled" } else { "disabled" }
                    ),
                    DirtyFlags::GAMING_YIELD | DirtyFlags::SUITE_CONFIG,
                )
            }
            SuiteAction::SetFeatureEnabled {
                feature: FeatureId::F20GamingAutoYield,
                enabled,
            } => {
                self.gaming_yield.config.enabled = *enabled;
                self.config.gaming_yield.enabled = *enabled;
                self.config
                    .set_enabled(FeatureId::F20GamingAutoYield, *enabled);
                self.sync_environment_gates_everywhere();
                ActionOutcome::handled(
                    FeatureId::F20GamingAutoYield,
                    format!(
                        "Gaming Auto-Yield {}",
                        if *enabled { "enabled" } else { "disabled" }
                    ),
                    DirtyFlags::GAMING_YIELD | DirtyFlags::SUITE_CONFIG,
                )
            }
            SuiteAction::Custom {
                feature: FeatureId::F20GamingAutoYield,
                command,
                payload,
            } => self.handle_gaming_yield_custom(command, payload.as_deref(), now_ms),

            // ----------------------------------------------------------------
            // Cross-Domain Orchestrated Actions
            // ----------------------------------------------------------------
            SuiteAction::ApplyWorkspaceProfile { profile } => {
                self.dispatch_workspace_profile(profile, now_ms)
            }
            SuiteAction::ToggleMicMute => self.dispatch_mic_mute_sync(),
            SuiteAction::StartFocusSession { minutes, label } => {
                self.dispatch_focus_session(*minutes, label.clone(), now_ms)
            }
            SuiteAction::ToggleStreamerShield | SuiteAction::TogglePanicBlur => {
                let out = self.overlays.handle_action(action);
                self.config.streamer_shield_enabled =
                    self.overlays.privacy_shield.is_shield_active();
                let _ = self.overlays.privacy_shield.sync_capture_exclusions();
                self.sync_environment_gates_everywhere();
                out
            }
            SuiteAction::SetKeepAwake { .. } => {
                let out = self.overlays.handle_action(action);
                self.config.presentation_mode = self.overlays.caffeine.is_presentation_mode();
                self.sync_environment_gates_everywhere();
                out
            }
            SuiteAction::JoinMeetingUrl { .. } => {
                let out = self.productivity.handle_action(action);
                if out.is_handled() {
                    out
                } else {
                    self.overlays.handle_action(action)
                }
            }
            SuiteAction::Custom {
                feature: FeatureId::F08GlintPocket,
                ..
            } => {
                let out = self.continuity.handle_action(action);
                self.sync_cross_domain_live_activities(now_ms);
                out
            }
            SuiteAction::Custom {
                feature: FeatureId::F40WallpaperReactive,
                ..
            } => {
                let out = self.capture.handle_action(action);
                if let Some(solar) = self.capture.wallpaper.last_solar {
                    if self.theme_studio.active().family == MaterialFamily::SolarAdaptive {
                        let rev = self.theme_studio.select_family(solar.recommended_family);
                        self.on_theme_updated(rev);
                    }
                }
                out
            }

            // ----------------------------------------------------------------
            // Standard Single-Owner Domain Routing across all 10 domains
            // ----------------------------------------------------------------
            _ => {
                let out = self.dispatch_to_domains(action);
                if let SuiteAction::SetFeatureEnabled { feature, enabled } = action {
                    if out.is_handled() {
                        self.config.set_enabled(*feature, *enabled);
                    }
                } else if let SuiteAction::ToggleFeature { feature } = action {
                    if out.is_handled() {
                        let next = !self.config.is_enabled(*feature);
                        self.config.set_enabled(*feature, next);
                    }
                }
                if matches!(
                    action,
                    SuiteAction::StageFilesInPocket { .. }
                        | SuiteAction::PhoneSyncClipboard
                        | SuiteAction::PhoneStartContinuityCamera
                ) {
                    self.sync_cross_domain_live_activities(now_ms);
                }
                out
            }
        };

        if let ActionOutcome::Handled { dirty, .. } = &outcome {
            if *dirty != 0 {
                self.bus.mark_dirty(DirtyFlags(*dirty));
            }
        }
        outcome
    }

    /// Background tick honoring Feature #20 Gaming Auto-Yield (`0.0%` work when yielding)
    /// and `PerfTier` cadence (`LowSpec` 5s / `Balanced` 2s / `HighRefresh` 1.5s).
    pub fn tick_background(&mut self, now_ms: u64, viewport: ResponsiveMetrics) -> TickSummary {
        let dt_ms = self
            .last_tick_ms
            .map_or(16, |prev| now_ms.saturating_sub(prev).min(250));
        self.last_tick_ms = Some(now_ms);
        let dt_sec = dt_ms as f32 / 1_000.0;

        self.overlays.set_viewport_metrics(viewport);
        self.capture.set_viewport_metrics(viewport);
        self.continuity.set_viewport_metrics(viewport);
        self.widgets_v2.set_viewport_metrics(viewport);

        // 1. Drain coalesced bus events (including Win32 Named Pipe Live Activities & IPC actions).
        let drained = self.bus.drain_events();
        let mut pipe_events_ingested = 0usize;
        if !drained.is_empty() {
            pipe_events_ingested += self.overlays.live_activity.ingest_events(&drained, now_ms);
            for ev in &drained {
                if let SuiteEvent::Action(act) = ev {
                    let _ = self.dispatch(act);
                    pipe_events_ingested += 1;
                }
            }
        }

        // 2. Refresh Gaming Auto-Yield live probe when in production live mode.
        if self.live_mode && now_ms.saturating_sub(self.last_poll_ms) >= 500 {
            let tr = self.gaming_yield.poll_live(now_ms);
            self.on_yield_transition(&tr, now_ms);
        }

        self.sync_environment_gates_everywhere();

        let perf_tier = self.gaming_yield.effective_perf_tier();
        let yielded =
            self.gaming_yield.should_yield_gpu() || self.gaming_yield.should_suspend_polls();

        // 3. Gaming Auto-Yield fast path: 0% telemetry polls, 0% GPU/spring work.
        if yielded {
            let dirty = self.bus.take_dirty();
            return TickSummary {
                now_ms,
                dt_ms,
                perf_tier,
                yielded: true,
                polls_run: 0,
                pipe_events_ingested,
                active_activities: self.overlays.live_activity.activity_count(),
                dirty,
            };
        }

        // 4. Lightweight non-blocking frame-step animations (skipped on LowSpec when animations off).
        let budget = self.gaming_yield.adaptive_budget();
        let mut tick_dirty = DirtyFlags::NONE;
        if budget.animations_enabled {
            self.shell_dock.tick(dt_sec, &budget);
        }
        tick_dirty |= self.overlays.tick(now_ms, dt_ms, self.last_cursor_dip);
        let _ = self.vaults.tick(now_ms);

        // 5. Cadence-gated background polls governed by PerfTier (`LowSpec` 5s / `Balanced` 2s / `HighRefresh` 1.5s).
        let mut polls_run = 0usize;
        let poll_due = self.last_poll_ms == 0
            || now_ms.saturating_sub(self.last_poll_ms) >= budget.poll_interval_ms;
        if poll_due {
            self.last_poll_ms = now_ms;
            polls_run += 1;
            self.sync_cross_domain_live_activities(now_ms);
            tick_dirty |= self.widgets_v2.tick(now_ms, dt_sec);
        }

        if !tick_dirty.is_empty() {
            self.bus.mark_dirty(tick_dirty);
        }
        let dirty = self.bus.take_dirty();
        TickSummary {
            now_ms,
            dt_ms,
            perf_tier,
            yielded: false,
            polls_run,
            pipe_events_ingested,
            active_activities: self.overlays.live_activity.activity_count(),
            dirty,
        }
    }

    /// Returns exact 50/50 health coverage sorted by canonical rank `#1..=#50`.
    pub fn all_50_health(&self) -> Vec<FeatureHealth> {
        let mut report = Vec::with_capacity(50);

        // Wave 0 Feature #11: Material & Theme Studio
        report.push(if !self.config.is_enabled(FeatureId::F11MaterialStudio) {
            FeatureHealth::disabled(FeatureId::F11MaterialStudio, "Material Studio disabled")
        } else if self.material_studio_open {
            FeatureHealth::active(
                FeatureId::F11MaterialStudio,
                format!(
                    "Open · {} (rev {})",
                    self.theme_studio.active().name,
                    self.theme_studio.revision()
                ),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F11MaterialStudio,
                format!(
                    "{} · frost {:.0}px (rev {})",
                    self.theme_studio.active().name,
                    self.theme_studio.tokens().optics.frost_sigma,
                    self.theme_studio.revision()
                ),
            )
        });

        // Wave 0 Feature #20: Global Gaming & Fullscreen Auto-Yield Mode
        report.push(if !self.gaming_yield.config.enabled {
            FeatureHealth::disabled(FeatureId::F20GamingAutoYield, "Gaming Auto-Yield disabled")
        } else if self.gaming_yield.should_yield_gpu() {
            FeatureHealth::yielded(
                FeatureId::F20GamingAutoYield,
                format!(
                    "Yielding ({}, {} held)",
                    self.gaming_yield.active_reason().label(),
                    self.gaming_yield.held_notification_count()
                ),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F20GamingAutoYield,
                format!(
                    "Active · {:?} ({} cores, {} MB, {} Hz)",
                    self.gaming_yield.effective_perf_tier(),
                    self.gaming_yield.hardware().logical_cpus,
                    self.gaming_yield.hardware().total_ram_mb,
                    self.gaming_yield.hardware().max_refresh_hz
                ),
            )
        });

        // All 10 disjoint domain controllers (48 features)
        report.extend(self.shell_dock.health_report());
        report.extend(self.window_mgr.health_report());
        report.extend(self.overlays.health_report());
        report.extend(self.hardware.health_report());
        report.extend(self.palette.health_report());
        report.extend(self.vaults.health_report());
        report.extend(self.capture.health_report());
        report.extend(self.continuity.health_report());
        report.extend(self.widgets_v2.health_report());
        report.extend(self.productivity.health_report());

        report.sort_by_key(|h| h.feature.rank());
        report
    }

    /// Evaluates a live Command Palette query (`#1`) with `<1ms` ranking, Answer Card, and responsive layout.
    pub fn palette_query(&mut self, query: &str, viewport: ResponsiveMetrics) -> PaletteUiSnapshot {
        let started = Instant::now();
        let snapshot = self.palette.palette.set_query(query);
        let tokens = self.theme_studio.tokens();
        let layout = PaletteLayout::compute(
            &viewport,
            &tokens,
            snapshot.answer_card.is_some(),
            snapshot.action_sheet_open,
        );
        PaletteUiSnapshot {
            snapshot,
            layout,
            tokens,
            elapsed_us: started.elapsed().as_micros() as u64,
        }
    }

    /// Produces a complete, zero-overlap dock & shell paint snapshot for `src/paint.rs` & `src/dock_shape.rs`.
    pub fn dock_overlay_snapshot(&self, viewport: ResponsiveMetrics) -> DockSuiteSnapshot {
        let tokens = self.theme_studio.tokens();
        let budget = self.gaming_yield.adaptive_budget();
        let gaming_yielding = self.gaming_yield.should_yield_gpu();
        let low_spec = self.gaming_yield.effective_perf_tier() == PerfTier::LowSpec;
        let effective_frost_sigma =
            tokens.effective_frost_sigma(viewport.dpi_scale, gaming_yielding, low_spec);

        let (dock_layout, top_bar_layout, bar_split) =
            self.shell_dock
                .compute_primary_dock_layout(&viewport, &budget, self.app_count_hint);

        let dynamic_pill = self.overlays.live_activity.current_view();
        let visualizer_frame = if gaming_yielding {
            SpectrumFrame::default()
        } else {
            self.hardware.visualizer.current_frame()
        };
        let prism_companion = if self.overlays.prism_pet.is_enabled()
            && !gaming_yielding
            && !self.config.reduce_motion
        {
            Some(self.overlays.prism_pet.build_geometry(&viewport, &tokens))
        } else {
            None
        };

        DockSuiteSnapshot {
            theme_revision: self.theme_studio.revision(),
            theme_family: self.theme_studio.active().family,
            tokens,
            budget,
            gaming_yielding,
            effective_frost_sigma,
            dock_layout,
            top_bar_layout,
            bar_split,
            dynamic_pill,
            active_badge_count: self.shell_dock.badges.badges.active_count(),
            active_progress_count: self.shell_dock.badges.progress.active_count(),
            visualizer_frame,
            prism_companion,
            streamer_shield_active: self.overlays.privacy_shield.is_shield_active(),
            panic_blur_active: self.overlays.privacy_shield.panic_blur_state().active,
            keep_awake_active: self.overlays.caffeine.is_awake(),
        }
    }

    // ========================================================================
    // Internal Cross-Domain Propagation Helpers
    // ========================================================================

    fn dispatch_to_domains(&mut self, action: &SuiteAction) -> ActionOutcome {
        let domains: [&mut dyn FeatureRuntime; 10] = [
            &mut self.shell_dock,
            &mut self.window_mgr,
            &mut self.overlays,
            &mut self.hardware,
            &mut self.palette,
            &mut self.vaults,
            &mut self.capture,
            &mut self.continuity,
            &mut self.widgets_v2,
            &mut self.productivity,
        ];
        for domain in domains {
            let outcome = domain.handle_action(action);
            if !matches!(outcome, ActionOutcome::Unhandled) {
                return outcome;
            }
        }
        ActionOutcome::Unhandled
    }

    fn dispatch_workspace_profile(&mut self, profile: &str, now_ms: u64) -> ActionOutcome {
        let action = SuiteAction::ApplyWorkspaceProfile {
            profile: profile.to_owned(),
        };
        let primary = self.window_mgr.handle_action(&action);
        if !primary.is_handled() {
            return primary;
        }

        let mut dirty = DirtyFlags::DOCK | DirtyFlags::WIDGETS | DirtyFlags::SUITE_CONFIG;

        // Propagate to Widget Engine 2.0 (#7).
        let _ = self.widgets_v2.handle_action(&action);

        // Propagate to Smart Home LAN Controls (#46).
        let _ = self.productivity.on_workspace_profile_activated(profile);

        // Propagate hardware audio device (#3), DDC/CI brightness (#9), and Gaming Yield (#20).
        if let Some(prof) = self.window_mgr.tiling.store.profile(profile).cloned() {
            if let Some(dev_id) = prof.audio_device_id.as_ref().filter(|s| !s.is_empty()) {
                let _ = self
                    .hardware
                    .handle_action(&SuiteAction::SetMasterAudioDevice {
                        device_id: dev_id.clone(),
                    });
                dirty |= DirtyFlags::AUDIO;
            }
            if let Some(pct) = prof.monitor_brightness_pct {
                let _ = self
                    .hardware
                    .handle_action(&SuiteAction::SetMonitorBrightness {
                        monitor_id: "all".into(),
                        percent: pct,
                    });
                dirty |= DirtyFlags::DISPLAYS;
            }
            let override_yield = if prof.gaming_auto_yield {
                Some(true)
            } else {
                None
            };
            let tr = self
                .gaming_yield
                .set_manual_override(override_yield, now_ms);
            self.on_yield_transition(&tr, now_ms);
            if prof.hide_widgets {
                self.widgets_v2.engine.set_gaming_yielded(true);
            }
            dirty |= DirtyFlags::GAMING_YIELD;
        }

        self.config.active_workspace_profile = profile.to_owned();
        self.hub.set_active_theme_and_profile(
            self.theme_studio.active().id.clone(),
            self.config.active_workspace_profile.clone(),
        );
        self.sync_environment_gates_everywhere();

        match primary {
            ActionOutcome::Handled {
                feature,
                message,
                dirty: d,
            } => ActionOutcome::Handled {
                feature,
                message,
                dirty: d | dirty.bits(),
            },
            other => other,
        }
    }

    fn dispatch_mic_mute_sync(&mut self) -> ActionOutcome {
        let hw_out = self.hardware.handle_action(&SuiteAction::ToggleMicMute);
        if !hw_out.is_handled() {
            return hw_out;
        }
        let target_muted = if self.live_mode {
            self.hardware.audio.mic_muted()
        } else {
            !self.overlays.live_activity.is_mic_muted()
        };
        let _ = self.overlays.live_activity.set_mic_muted(target_muted);
        let privacy = self.overlays.live_activity.privacy_snapshot();
        self.hub.set_privacy_state(
            privacy.mic_active,
            privacy.cam_active,
            privacy.primary_app_name(),
        );
        hw_out
    }

    fn dispatch_focus_session(
        &mut self,
        minutes: u32,
        label: Option<String>,
        now_ms: u64,
    ) -> ActionOutcome {
        let action = SuiteAction::StartFocusSession { minutes, label };
        let prod_out = self.productivity.handle_action(&action);
        if !prod_out.is_handled() {
            return prod_out;
        }
        let _ = self.widgets_v2.handle_action(&action);
        self.overlays.focus_active = true;
        self.sync_cross_domain_live_activities(now_ms);
        prod_out
    }

    fn handle_material_studio_custom(
        &mut self,
        command: &str,
        payload: Option<&str>,
    ) -> ActionOutcome {
        let cmd = command.trim().to_ascii_lowercase();
        match cmd.as_str() {
            "close" => {
                self.material_studio_open = false;
                ActionOutcome::handled(
                    FeatureId::F11MaterialStudio,
                    "Closed Material & Theme Studio",
                    DirtyFlags::THEME | DirtyFlags::DOCK,
                )
            }
            "set_frost" => {
                let Ok(sigma) = payload.unwrap_or("").trim().parse::<f32>() else {
                    return ActionOutcome::rejected(
                        FeatureId::F11MaterialStudio,
                        "expected float frost_sigma payload",
                    );
                };
                let rev = self.theme_studio.update_optics(|o| o.frost_sigma = sigma);
                self.on_theme_updated(rev);
                ActionOutcome::handled(
                    FeatureId::F11MaterialStudio,
                    format!(
                        "Updated frost_sigma={:.1} (rev {rev})",
                        self.theme_studio.tokens().optics.frost_sigma
                    ),
                    DirtyFlags::THEME | DirtyFlags::DOCK,
                )
            }
            "solar_hour" => {
                let Ok(hour) = payload.unwrap_or("12.0").trim().parse::<f32>() else {
                    return ActionOutcome::rejected(
                        FeatureId::F11MaterialStudio,
                        "expected numeric hour payload",
                    );
                };
                if self.theme_studio.active().family != MaterialFamily::SolarAdaptive {
                    let _ = self
                        .theme_studio
                        .select_family(MaterialFamily::SolarAdaptive);
                }
                let rev = self
                    .theme_studio
                    .update_solar_hour(hour)
                    .unwrap_or_else(|| self.theme_studio.revision());
                self.on_theme_updated(rev);
                ActionOutcome::handled(
                    FeatureId::F11MaterialStudio,
                    format!("Updated Solar Adaptive theme for hour {hour:.1} (rev {rev})"),
                    DirtyFlags::THEME | DirtyFlags::DOCK | DirtyFlags::WIDGETS,
                )
            }
            "export_json" => match self.theme_studio.export_json() {
                Ok(json) => ActionOutcome::handled(
                    FeatureId::F11MaterialStudio,
                    format!("Exported .glinttheme ({} bytes)", json.len()),
                    DirtyFlags::NONE,
                ),
                Err(e) => ActionOutcome::rejected(FeatureId::F11MaterialStudio, e.to_string()),
            },
            "import_json" => {
                let Some(raw) = payload else {
                    return ActionOutcome::rejected(
                        FeatureId::F11MaterialStudio,
                        "missing .glinttheme JSON payload",
                    );
                };
                match self.theme_studio.import_json(raw) {
                    Ok(rev) => {
                        self.on_theme_updated(rev);
                        ActionOutcome::handled(
                            FeatureId::F11MaterialStudio,
                            format!(
                                "Imported .glinttheme `{}` (rev {rev})",
                                self.theme_studio.active().name
                            ),
                            DirtyFlags::THEME | DirtyFlags::DOCK | DirtyFlags::WIDGETS,
                        )
                    }
                    Err(e) => ActionOutcome::rejected(FeatureId::F11MaterialStudio, e.to_string()),
                }
            }
            _ => ActionOutcome::rejected(
                FeatureId::F11MaterialStudio,
                format!("unknown Material Studio command `{command}`"),
            ),
        }
    }

    fn handle_gaming_yield_custom(
        &mut self,
        command: &str,
        payload: Option<&str>,
        now_ms: u64,
    ) -> ActionOutcome {
        let cmd = command.trim().to_ascii_lowercase();
        match cmd.as_str() {
            "poll_live" => {
                let tr = if self.live_mode {
                    self.gaming_yield.poll_live(now_ms)
                } else {
                    YieldTransition::Unchanged
                };
                self.on_yield_transition(&tr, now_ms);
                ActionOutcome::handled(
                    FeatureId::F20GamingAutoYield,
                    format!(
                        "Gaming yield polled (yielding={})",
                        self.gaming_yield.should_yield_gpu()
                    ),
                    DirtyFlags::GAMING_YIELD,
                )
            }
            "refresh_hardware" => {
                if self.live_mode {
                    self.gaming_yield.refresh_hardware();
                }
                self.sync_environment_gates_everywhere();
                ActionOutcome::handled(
                    FeatureId::F20GamingAutoYield,
                    format!(
                        "Hardware tier: {:?}",
                        self.gaming_yield.effective_perf_tier()
                    ),
                    DirtyFlags::GAMING_YIELD,
                )
            }
            "set_perf_tier" => {
                let tier = match payload
                    .unwrap_or("auto")
                    .trim()
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "low_spec" | "low" => Some(PerfTier::LowSpec),
                    "balanced" => Some(PerfTier::Balanced),
                    "high_refresh" | "high" => Some(PerfTier::HighRefresh),
                    "auto" | "" => None,
                    other => {
                        return ActionOutcome::rejected(
                            FeatureId::F20GamingAutoYield,
                            format!("unknown PerfTier `{other}`"),
                        )
                    }
                };
                self.gaming_yield.set_perf_override(tier);
                self.config.perf_override = tier;
                ActionOutcome::handled(
                    FeatureId::F20GamingAutoYield,
                    format!(
                        "Effective PerfTier set to {:?}",
                        self.gaming_yield.effective_perf_tier()
                    ),
                    DirtyFlags::GAMING_YIELD | DirtyFlags::SUITE_CONFIG,
                )
            }
            "add_allowlist" => {
                let Some(exe) = payload.map(str::trim).filter(|s| !s.is_empty()) else {
                    return ActionOutcome::rejected(
                        FeatureId::F20GamingAutoYield,
                        "missing allowlist executable",
                    );
                };
                self.gaming_yield.config.allowlist.push(exe.to_owned());
                self.config.gaming_yield.allowlist.push(exe.to_owned());
                ActionOutcome::handled(
                    FeatureId::F20GamingAutoYield,
                    format!("Allowlisted `{exe}` from Gaming Auto-Yield"),
                    DirtyFlags::GAMING_YIELD | DirtyFlags::SUITE_CONFIG,
                )
            }
            "add_blocklist" => {
                let Some(exe) = payload.map(str::trim).filter(|s| !s.is_empty()) else {
                    return ActionOutcome::rejected(
                        FeatureId::F20GamingAutoYield,
                        "missing blocklist executable",
                    );
                };
                self.gaming_yield.config.blocklist.push(exe.to_owned());
                self.config.gaming_yield.blocklist.push(exe.to_owned());
                ActionOutcome::handled(
                    FeatureId::F20GamingAutoYield,
                    format!("Added `{exe}` to forced Gaming Auto-Yield list"),
                    DirtyFlags::GAMING_YIELD | DirtyFlags::SUITE_CONFIG,
                )
            }
            _ => ActionOutcome::rejected(
                FeatureId::F20GamingAutoYield,
                format!("unknown Gaming Yield command `{command}`"),
            ),
        }
    }

    fn on_theme_updated(&mut self, revision: u64) {
        let id = self.theme_studio.active().id.clone();
        self.config.active_theme_id = id.clone();
        self.sync_theme_tokens_everywhere();
        self.hub
            .set_active_theme_and_profile(id.clone(), self.config.active_workspace_profile.clone());
        self.bus.publish(SuiteEvent::ThemeChanged {
            theme_id: id,
            revision,
        });
    }

    fn sync_theme_tokens_everywhere(&mut self) {
        let tokens = self.theme_studio.tokens();
        self.shell_dock.theme_family = self.theme_studio.active().family;
        self.shell_dock.set_tokens(tokens);
        self.widgets_v2.sync_theme_tokens(tokens);
        self.hub.set_active_theme_and_profile(
            self.theme_studio.active().id.clone(),
            self.config.active_workspace_profile.clone(),
        );
    }

    fn on_yield_transition(&mut self, transition: &YieldTransition, now_ms: u64) {
        self.sync_environment_gates_everywhere();
        match transition {
            YieldTransition::EnteredYield { reason } => {
                self.bus.publish(SuiteEvent::YieldStateChanged {
                    yielding: true,
                    reason: reason.label(),
                    held_notifications: self.gaming_yield.held_notification_count(),
                });
            }
            YieldTransition::ExitedYield { summary } => {
                if self.gaming_yield.config.show_exit_summary_pill && summary.duration_secs > 0 {
                    let frame = LiveActivityFrame {
                        id: "gaming-session-summary".into(),
                        title: summary.format_pill_summary(),
                        subtitle: summary.process.clone(),
                        progress: None,
                        accent_argb: Some(0xffa7_ccff),
                        priority: 64,
                        expires_in_secs: Some(8),
                    };
                    self.overlays.live_activity.push_activity(frame, now_ms);
                }
                self.bus.publish(SuiteEvent::YieldStateChanged {
                    yielding: false,
                    reason: YieldReason::None.label(),
                    held_notifications: summary.held_notifications,
                });
            }
            YieldTransition::Unchanged => {}
        }
    }

    fn sync_environment_gates_everywhere(&mut self) {
        let yielding = self.gaming_yield.should_yield_gpu();
        let suspend = self.gaming_yield.should_suspend_polls();
        let reduce_motion = self.config.reduce_motion;
        let presentation =
            self.config.presentation_mode || self.overlays.caffeine.is_presentation_mode();
        let privacy = self.overlays.live_activity.privacy_snapshot();
        let in_voice_call = privacy.mic_active;
        let focus_active = self.overlays.focus_active;

        self.overlays
            .set_environment_flags(yielding, focus_active, reduce_motion);
        self.hardware
            .sync_environment_gates(yielding, reduce_motion, presentation, in_voice_call);
        self.widgets_v2
            .sync_environment_gates(yielding, reduce_motion);
        self.hub.set_yield_state(
            yielding,
            suspend,
            self.gaming_yield.held_notification_count(),
        );
    }

    fn sync_cross_domain_live_activities(&mut self, now_ms: u64) {
        let now_s = (now_ms / 1_000) as i64;
        for frame in self.continuity.active_live_activities() {
            self.overlays.live_activity.push_activity(frame, now_ms);
        }
        for frame in self.productivity.collect_live_activity_frames(now_s) {
            self.overlays.live_activity.push_activity(frame, now_ms);
        }
        self.overlays.sync_cross_feature_state(now_ms);
    }

    fn apply_config_feature_overrides(&mut self) {
        let overrides: Vec<(FeatureId, bool)> = self
            .config
            .feature_overrides
            .iter()
            .map(|(&f, &e)| (f, e))
            .collect();
        for (feature, enabled) in overrides {
            let _ = self.dispatch_to_domains(&SuiteAction::SetFeatureEnabled { feature, enabled });
        }
    }
}

impl Drop for SuiteRuntime {
    fn drop(&mut self) {
        self.stop_live_activity_pipe();
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}
