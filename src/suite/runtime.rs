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
            eyecare::{EyeCareConfig, EyeCareController, MockIdleProbe},
            live_activity::{
                DynamicPillView, LiveActivityEngine, MockMicBackend, PrivacyRegistryWatcher,
            },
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
    last_wall_ms: Option<u64>,
    last_poll_ms: Option<u64>,
    last_probe_ms: Option<u64>,
    pub(crate) yield_override: Option<bool>,
    motion_allowed: bool,
    privacy_watcher: Option<PrivacyRegistryWatcher>,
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
            last_wall_ms: None,
            last_poll_ms: None,
            last_probe_ms: None,
            yield_override: None,
            motion_allowed: true,
            privacy_watcher: None,
            app_count_hint: 9,
            last_cursor_dip: None,
        };
        rt.sync_theme_tokens_everywhere();
        rt.sync_environment_gates_everywhere();
        rt
    }

    /// Loads persisted suite configuration, active `.glinttheme`, profiles, and vaults from `%LOCALAPPDATA%\Glint`.
    pub fn load_or_default() -> Self {
        let mut config = SuiteConfig::load();
        config.gaming_yield.enabled = config.is_enabled(FeatureId::F20GamingAutoYield);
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
            last_wall_ms: None,
            last_poll_ms: None,
            last_probe_ms: None,
            yield_override: None,
            motion_allowed: true,
            privacy_watcher: None,
            app_count_hint: 9,
            last_cursor_dip: None,
        };
        rt.apply_config_feature_overrides();
        rt.sync_privacy_watcher();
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
        overlays.eyecare = EyeCareController::with_idle_probe(
            EyeCareConfig::default(),
            Box::new(MockIdleProbe::new(0)),
        );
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
            last_wall_ms: None,
            last_poll_ms: None,
            last_probe_ms: None,
            yield_override: None,
            motion_allowed: true,
            privacy_watcher: None,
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
        if !self.config.is_enabled(FeatureId::F06DynamicPill) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Dynamic Pill disabled",
            ));
        }
        self.stop_live_activity_pipe();
        let target = pipe_name.unwrap_or(DEFAULT_LIVE_ACTIVITY_PIPE);
        let handle = NamedPipeServer::start(target, self.bus.clone(), self.hub.clone())?;
        self.pipe_server = Some(handle);
        Ok(())
    }

    pub fn stop_live_activity_pipe(&mut self) {
        if let Some(handle) = self.pipe_server.take() {
            handle.stop();
            self.hub.clear_activities();
            self.overlays.live_activity.clear_external();
            self.bus.mark_dirty(DirtyFlags::CENTER_PILL);
        }
    }

    pub fn has_live_activity_pipe(&self) -> bool {
        self.pipe_server.is_some()
    }

    fn sync_privacy_watcher(&mut self) {
        if !self.live_mode {
            return;
        }
        if !self.config.is_enabled(FeatureId::F06DynamicPill) {
            self.privacy_watcher = None;
            self.hub.set_privacy_state(false, false, None);
        } else if self.privacy_watcher.is_none() {
            self.privacy_watcher =
                PrivacyRegistryWatcher::start(self.bus.clone(), self.hub.clone()).ok();
            if let Some(watcher) = &self.privacy_watcher {
                self.overlays
                    .live_activity
                    .set_privacy_snapshot(watcher.latest_snapshot());
            } else {
                self.overlays.live_activity.refresh_privacy_live();
            }
        }
    }

    pub fn set_motion_allowed(&mut self, allowed: bool) {
        self.motion_allowed = allowed;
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

    /// Entry point for the local power panel after its second confirmation.
    pub(crate) fn confirmed_power_action(
        &mut self,
        action: crate::suite::PowerAction,
    ) -> ActionOutcome {
        if !self.config.is_enabled(FeatureId::F21PowerOverlay) {
            return ActionOutcome::rejected(FeatureId::F21PowerOverlay, "Power overlay disabled");
        }
        let out = self
            .overlays
            .handle_action(&SuiteAction::TriggerPowerAction { action });
        if out.is_handled() {
            self.overlays.power_error = None;
            self.bus
                .mark_dirty(DirtyFlags::DOCK | DirtyFlags::CENTER_PILL);
        }
        out
    }

    /// Unified dispatch routing EVERY `SuiteAction` across all 50 features with cross-domain sync.
    pub fn dispatch(&mut self, action: &SuiteAction) -> ActionOutcome {
        let now_ms = now_epoch_ms();
        if let Some(id) = action_feature(action) {
            if !self.config.is_enabled(id) {
                return ActionOutcome::rejected(id, format!("{} is disabled", id.title()));
            }
        }
        if let SuiteAction::ToggleFeature { feature } = action {
            if matches!(
                feature,
                FeatureId::F02ClipboardVault
                    | FeatureId::F06DynamicPill
                    | FeatureId::F20GamingAutoYield
                    | FeatureId::F21PowerOverlay
                    | FeatureId::F22KeepAwake
                    | FeatureId::F49EyeCareGuard
                    | FeatureId::F50PrismCompanion
            ) {
                return self.dispatch(&SuiteAction::SetFeatureEnabled {
                    feature: *feature,
                    enabled: !self.config.is_enabled(*feature),
                });
            }
        }
        // No generic action (including a queued bus command) may arm or
        // execute a live power change. The local panel confirms a specific row.
        if self.live_mode
            && (matches!(action, SuiteAction::TriggerPowerAction { .. })
                || matches!(action, SuiteAction::Custom {feature:FeatureId::F21PowerOverlay,command,..} if command.trim().eq_ignore_ascii_case("schedule_shutdown")))
        {
            return ActionOutcome::rejected(
                FeatureId::F21PowerOverlay,
                "Confirm this action in the Power panel",
            );
        }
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
                self.yield_override = *force_yield;
                self.last_probe_ms = None;
                let transition = self.gaming_yield.set_manual_override(*force_yield, now_ms);
                self.on_yield_transition(&transition, now_ms);
                ActionOutcome::handled(
                    FeatureId::F20GamingAutoYield,
                    match force_yield {
                        Some(true) => "Gaming yield active",
                        Some(false) => "Automatic detection paused",
                        None => "Automatic detection enabled",
                    },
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
            SuiteAction::SetFeatureEnabled {
                feature: FeatureId::F20GamingAutoYield,
                enabled,
            } => {
                self.gaming_yield.config.enabled = *enabled;
                self.config.gaming_yield.enabled = *enabled;
                self.config
                    .set_enabled(FeatureId::F20GamingAutoYield, *enabled);
                self.last_probe_ms = None;
                if !enabled {
                    self.yield_override = None;
                    let tr = self.gaming_yield.set_manual_override(None, now_ms);
                    self.on_yield_transition(&tr, now_ms);
                }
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

        if let ActionOutcome::Handled { dirty, feature, .. } = &outcome {
            if *feature == FeatureId::F22KeepAwake {
                self.overlays.awake_error = None;
                self.sync_environment_gates_everywhere();
            }
            if let SuiteAction::SetFeatureEnabled {
                feature: FeatureId::F06DynamicPill,
                enabled,
            } = action
            {
                self.sync_privacy_watcher();
                if !enabled {
                    self.stop_live_activity_pipe();
                } else if self.live_mode && !self.has_live_activity_pipe() {
                    let _ = self.start_live_activity_pipe(None);
                }
                self.sync_environment_gates_everywhere();
            }
            if *dirty != 0 {
                self.bus.mark_dirty(DirtyFlags(*dirty));
            }
        }
        outcome
    }

    /// Timers use elapsed awake time. Only integration steps for visual
    /// animation are capped. Simulated runs use the caller's clock throughout.
    pub fn tick_background(&mut self, now_ms: u64, viewport: ResponsiveMetrics) -> TickSummary {
        let clock = if self.live_mode {
            awake_clock_ms().unwrap_or(now_ms)
        } else {
            now_ms
        };
        self.tick_at(now_ms, clock, viewport)
    }

    fn tick_at(&mut self, now_ms: u64, clock: u64, viewport: ResponsiveMetrics) -> TickSummary {
        let dt_ms = self
            .last_tick_ms
            .replace(clock)
            .map_or(0, |prev| clock.saturating_sub(prev));
        let dt_sec = dt_ms.min(250) as f32 / 1_000.0;
        let wall_elapsed = self
            .last_wall_ms
            .replace(now_ms)
            .map_or(0, |prev| now_ms.saturating_sub(prev));
        // A resume or a forward wall-clock adjustment can leave a sleep
        // deadline in the past. Never put a just-woken machine back to sleep.
        if wall_elapsed.saturating_sub(dt_ms) > 5_000
            && self
                .overlays
                .power_overlay
                .scheduled_timer()
                .is_some_and(|timer| timer.is_due(now_ms))
        {
            self.overlays.power_overlay.cancel_schedule();
            self.overlays.power_error =
                Some("Sleep timer cancelled after resume or clock change".into());
            self.overlays.live_activity.clear_activity("power-schedule");
            self.bus
                .mark_dirty(DirtyFlags::DOCK | DirtyFlags::CENTER_PILL);
        }

        self.overlays.set_viewport_metrics(viewport);
        self.capture.set_viewport_metrics(viewport);
        self.continuity.set_viewport_metrics(viewport);
        self.widgets_v2.set_viewport_metrics(viewport);

        let drained = self.bus.drain_events();
        let pipe_events_ingested = self.overlays.live_activity.ingest_events(&drained, now_ms);
        if drained
            .iter()
            .any(|e| matches!(e, SuiteEvent::PrivacyStateChanged { .. }))
        {
            if let Some(watcher) = &self.privacy_watcher {
                self.overlays
                    .live_activity
                    .set_privacy_snapshot(watcher.latest_snapshot());
                let _ = self.overlays.live_activity.refresh_mute();
            }
        }
        for ev in &drained {
            if let SuiteEvent::Action(act) = ev {
                let _ = self.dispatch(act);
            }
        }

        // This cadence must advance even when the telemetry poll is suspended.
        if self.live_mode
            && self.gaming_yield.config.enabled
            && self.yield_override.is_none()
            && cadence_due(&mut self.last_probe_ms, clock, 500)
        {
            let tr = self.gaming_yield.poll_live(now_ms);
            self.on_yield_transition(&tr, now_ms);
        }

        self.sync_environment_gates_everywhere();
        let perf_tier = self.gaming_yield.effective_perf_tier();
        let yielded =
            self.gaming_yield.should_yield_gpu() || self.gaming_yield.should_suspend_polls();
        let budget = self.gaming_yield.adaptive_budget();
        let mut tick_dirty = DirtyFlags::NONE;
        let mut polls_run = 0;

        if !yielded {
            if budget.animations_enabled && !self.overlays.reduce_motion {
                self.shell_dock.tick(dt_sec, &budget);
            }
            let _ = self.vaults.tick(now_ms);
            if cadence_due(&mut self.last_poll_ms, clock, budget.poll_interval_ms) {
                polls_run = 1;
                if self.live_mode && self.overlays.live_activity.is_enabled() {
                    if self
                        .privacy_watcher
                        .as_ref()
                        .is_none_or(|watcher| !watcher.is_monitoring_both())
                    {
                        self.overlays.live_activity.refresh_privacy_live();
                        tick_dirty |= DirtyFlags::CENTER_PILL;
                    }
                    if self.overlays.live_activity.privacy_snapshot().mic_active
                        && self.overlays.live_activity.refresh_mute().unwrap_or(false)
                    {
                        tick_dirty |= DirtyFlags::CENTER_PILL | DirtyFlags::AUDIO;
                    }
                }
                self.sync_cross_domain_live_activities(now_ms);
                // The widget domain also handles #28 and gates its features independently.
                tick_dirty |= self.widgets_v2.tick(now_ms, dt_sec);
            }
        }

        // Do not defer a keep-awake release or retain stale reminders while
        // yielded. The overlay controller skips visual work in this state.
        tick_dirty |= self.overlays.tick(now_ms, dt_ms, self.last_cursor_dip);
        // Return paint invalidations directly. Posting a wake from our own
        // frame would create a self-sustaining WM_APP loop for animations.
        TickSummary {
            now_ms,
            dt_ms,
            perf_tier,
            yielded,
            polls_run,
            pipe_events_ingested,
            active_activities: self.overlays.live_activity.activity_count(),
            dirty: self.bus.take_dirty() | tick_dirty,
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

        for row in &mut report {
            if !self.config.is_enabled(row.feature)
                && row.status != crate::suite::DomainStatus::Degraded
            {
                *row = FeatureHealth::disabled(
                    row.feature,
                    format!("{} disabled", row.feature.title()),
                );
            }
        }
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
        let visualizer_frame =
            if gaming_yielding || !self.config.is_enabled(FeatureId::F48MediaVisualizer) {
                SpectrumFrame::default()
            } else {
                self.hardware.visualizer.current_frame()
            };
        let prism_companion = if self.overlays.prism_pet.is_enabled()
            && !gaming_yielding
            && !self.config.reduce_motion
            && self.motion_allowed
            && self.config.is_enabled(FeatureId::F50PrismCompanion)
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
        if self.config.is_enabled(FeatureId::F07WidgetEngine) {
            let _ = self.widgets_v2.handle_action(&action);
        }

        // Propagate to Smart Home LAN Controls (#46).
        if self.config.is_enabled(FeatureId::F46SmartHomeControls) {
            let _ = self.productivity.on_workspace_profile_activated(profile);
        }

        // Propagate hardware audio device (#3), DDC/CI brightness (#9), and Gaming Yield (#20).
        if let Some(prof) = self.window_mgr.tiling.store.profile(profile).cloned() {
            if let Some(dev_id) = prof
                .audio_device_id
                .as_ref()
                .filter(|s| !s.is_empty() && self.config.is_enabled(FeatureId::F03AudioStudio))
            {
                let _ = self
                    .hardware
                    .handle_action(&SuiteAction::SetMasterAudioDevice {
                        device_id: dev_id.clone(),
                    });
                dirty |= DirtyFlags::AUDIO;
            }
            if let Some(pct) = prof
                .monitor_brightness_pct
                .filter(|_| self.config.is_enabled(FeatureId::F09MonitorStudio))
            {
                let _ = self
                    .hardware
                    .handle_action(&SuiteAction::SetMonitorBrightness {
                        monitor_id: "all".into(),
                        percent: pct,
                    });
                dirty |= DirtyFlags::DISPLAYS;
            }
            if self.config.is_enabled(FeatureId::F20GamingAutoYield) {
                self.yield_override = prof.gaming_auto_yield.then_some(true);
                self.last_probe_ms = None;
                let tr = self
                    .gaming_yield
                    .set_manual_override(self.yield_override, now_ms);
                self.on_yield_transition(&tr, now_ms);
            }
            if prof.hide_widgets && self.config.is_enabled(FeatureId::F07WidgetEngine) {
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
        if self.live_mode {
            // Audio Studio already performed the write. Verify the resulting
            // endpoint state instead of writing to a possibly different device.
            if self.overlays.live_activity.refresh_mute().is_err()
                || self.overlays.live_activity.is_mic_muted() != target_muted
            {
                return ActionOutcome::rejected(
                    FeatureId::F03AudioStudio,
                    "Could not verify microphone mute status",
                );
            }
        } else {
            let _ = self.overlays.live_activity.set_mic_muted(target_muted);
        }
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
        if self.config.is_enabled(FeatureId::F07WidgetEngine) {
            let _ = self.widgets_v2.handle_action(&action);
        }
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
                self.last_poll_ms = None;
                if self.gaming_yield.config.enabled
                    && self.gaming_yield.config.show_exit_summary_pill
                    && summary.duration_secs > 0
                {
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
        let suspend = self.gaming_yield.should_suspend_polls();
        let yielding = self.gaming_yield.should_yield_gpu() || suspend;
        self.config.presentation_mode = self.overlays.caffeine.is_presentation_mode();
        let reduce_motion = self.config.reduce_motion || !self.motion_allowed;
        let presentation = self.config.presentation_mode;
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
        if !self.overlays.live_activity.is_enabled() {
            return;
        }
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
            let out =
                self.dispatch_to_domains(&SuiteAction::SetFeatureEnabled { feature, enabled });
            if feature == FeatureId::F02ClipboardVault && enabled && !out.is_handled() {
                self.config.set_enabled(feature, false);
            }
        }
    }
}

impl Drop for SuiteRuntime {
    fn drop(&mut self) {
        self.stop_live_activity_pipe();
    }
}

fn cadence_due(last: &mut Option<u64>, now: u64, interval: u64) -> bool {
    if last.is_some_and(|prev| now >= prev && now - prev < interval) {
        return false;
    }
    *last = Some(now);
    true
}

// Unlike the epoch clock, this counter excludes suspend and hibernation.
// The windows crate's WindowsProgramming bindings aren't part of this build.
fn awake_clock_ms() -> Option<u64> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryUnbiasedInterruptTime(time: *mut u64) -> i32;
    }
    let mut value = 0;
    (unsafe { QueryUnbiasedInterruptTime(&mut value) } != 0).then_some(value / 10_000)
}

/// Resolve ownership before dispatch so a shortcut or queued action cannot
/// bypass the same configuration check applied to the native panel.
fn action_feature(action: &SuiteAction) -> Option<FeatureId> {
    use FeatureId::*;
    use SuiteAction::*;
    Some(match action {
        ToggleFeature { .. } | SetFeatureEnabled { .. } => return None,
        OpenFeature { feature } | Custom { feature, .. } => *feature,
        OpenCommandPalette { .. } => F01CommandPalette,
        OpenClipboardVault { .. } | PasteClipboardItem { .. } => F02ClipboardVault,
        ToggleMicMute | RouteAppAudio { .. } | SetMasterAudioDevice { .. } => F03AudioStudio,
        ApplyWorkspaceProfile { .. } | SnapActiveWindow { .. } => F04WindowTiling,
        StartCapture { .. } => F05CaptureStudio,
        PushLiveActivity { .. } | ClearLiveActivity { .. } => F06DynamicPill,
        ToggleWidgetStack { .. } | RefreshWidgets => F07WidgetEngine,
        OpenPocket | StageFilesInPocket { .. } => F08GlintPocket,
        SetMonitorBrightness { .. } | SetMonitorInput { .. } | SetNightShiftKelvin { .. } => {
            F09MonitorStudio
        }
        QuickLookFile { .. } => F10QuickLook,
        ApplyThemeFamily { .. } | ApplyThemeFile { .. } => F11MaterialStudio,
        PhoneSyncClipboard | PhoneStartContinuityCamera => F12PhoneBridge,
        OpenSystemTrayHub => F13SystemTrayHub,
        OpenEmojiPicker { .. } => F15EmojiPicker,
        OpenExpose { .. } | MoveWindowToDesktop { .. } => F16ExposePro,
        CycleWindows { .. } => F17FastAltTab,
        ExpandSnippet { .. } => F19TextSnippets,
        SetGamingYieldOverride { .. } => F20GamingAutoYield,
        OpenPowerOverlay | TriggerPowerAction { .. } => F21PowerOverlay,
        SetKeepAwake { .. } => F22KeepAwake,
        JoinMeetingUrl { .. } => F23CalendarSync,
        StartFocusSession { .. } => F25FocusStudio,
        StartColorPicker | StartPixelRuler => F26ColorPickerRuler,
        EndProcess { .. } | SetProcessEcoMode { .. } => F28ActivityMonitorPro,
        ExportProfile { .. } | ImportProfile { .. } => F29ProfileSync,
        ToggleAlwaysOnTop { .. } | AdjustWindowOpacity { .. } | StartRegionPip => F30WindowPinPip,
        OpenDockStack { .. } => F31DockStacks,
        ToggleVpn { .. } | SetDnsPreset { .. } => F32NetworkVpnSwitcher,
        KillListeningPort { .. } | ToggleContainer { .. } => F35DevCommandHub,
        AiQuickAsk { .. } => F36AiQuickAsk,
        BatchConvertFiles { .. } => F37BatchConverter,
        GenerateQr { .. } | ScanScreenQr => F41QrTool,
        ToggleStreamerShield | TogglePanicBlur => F42StreamerShield,
        CleanUninstallApp { .. } => F43AppUninstaller,
        LookupOrTranslate { .. } => F44TranslatorDictionary,
        SmartHomeCommand { .. } => F46SmartHomeControls,
        TriggerEyeBreak { .. } => F49EyeCareGuard,
        TriggerPrismCelebration => F50PrismCompanion,
    })
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suite::{
        overlays::{
            caffeine::{AwakePreset, ExecutionMode},
            eyecare::EyeCarePhase,
        },
        PowerAction,
    };

    fn simulated() -> SuiteRuntime {
        SuiteRuntime::new_simulated(
            HardwareProfile::default(),
            std::env::temp_dir().join("glint-simulated-overlays"),
        )
    }
    fn set(rt: &mut SuiteRuntime, feature: FeatureId, enabled: bool) {
        assert!(rt
            .dispatch(&SuiteAction::SetFeatureEnabled { feature, enabled })
            .is_handled());
    }

    #[test]
    fn probes_are_independent_of_background_polls_and_zero_is_a_valid_start_time() {
        let mut probe = None;
        let mut poll = None;
        let mut probes = Vec::new();
        let mut polls = Vec::new();
        for time in (0..=3_000).step_by(10) {
            if cadence_due(&mut probe, time, 500) {
                probes.push(time);
            }
            if !(500..=2_200).contains(&time) && cadence_due(&mut poll, time, 2_000) {
                polls.push(time);
            }
        }
        assert_eq!(probes, [0, 500, 1000, 1500, 2000, 2500, 3000]);
        assert_eq!(polls, [0, 2210]);
    }

    #[test]
    fn eye_timer_counts_active_seconds_and_expiry_still_runs_during_yield() {
        let mut rt = simulated();
        let vp = ResponsiveMetrics::for_viewport(1920, 1080, 96);
        let mock = MockExecutionStateBackend::new();
        rt.overlays.caffeine = CaffeineController::with_backend(Box::new(mock.clone()));
        rt.overlays
            .caffeine
            .activate_preset_with_midnight(AwakePreset::CustomMinutes(1), true, 0, 60)
            .unwrap();
        set(&mut rt, FeatureId::F49EyeCareGuard, true);
        assert_eq!(rt.tick_background(0, vp).dt_ms, 0);
        for i in 1..=15 {
            assert_eq!(rt.tick_background(i * 2_000, vp).dt_ms, 2_000);
        }
        assert!(matches!(
            rt.overlays.eyecare.phase(),
            EyeCarePhase::Working {
                elapsed_secs: 30,
                ..
            }
        ));
        rt.dispatch(&SuiteAction::SetGamingYieldOverride {
            force_yield: Some(true),
        });
        assert!(rt.tick_background(60_000, vp).yielded);
        assert_eq!(mock.last_mode(), Some(ExecutionMode::Normal));
        assert!(matches!(
            rt.overlays.eyecare.phase(),
            EyeCarePhase::Yielded { .. }
        ));
        set(&mut rt, FeatureId::F20GamingAutoYield, false);
        assert!(!rt.gaming_yield.should_yield_gpu());
        assert!(!rt
            .dispatch(&SuiteAction::SetGamingYieldOverride {
                force_yield: Some(true)
            })
            .is_handled());
        assert!(!rt.tick_background(180_000, vp).yielded);
        assert!(matches!(
            rt.overlays.eyecare.phase(),
            EyeCarePhase::Working {
                elapsed_secs: 30,
                ..
            }
        ));
        rt.tick_background(1_350_000, vp);
        assert_eq!(
            *rt.overlays.eyecare.phase(),
            EyeCarePhase::Countdown { remaining_secs: 10 }
        );
        rt.tick_background(1_360_000, vp);
        assert!(rt
            .overlays
            .live_activity
            .current_view()
            .title
            .starts_with("Look 20 feet away"));
    }

    #[test]
    fn suspended_time_does_not_advance_reminders_or_trigger_overdue_sleep() {
        let mut rt = simulated();
        let vp = ResponsiveMetrics::for_viewport(1920, 1080, 96);
        let mock = MockPowerBackend::new();
        rt.overlays.power_overlay = PowerOverlayController::with_backend(Box::new(mock.clone()));
        rt.overlays
            .power_overlay
            .execute(PowerAction::ScheduleSleepMinutes(1), 1000)
            .unwrap();
        set(&mut rt, FeatureId::F49EyeCareGuard, true);
        rt.tick_at(1000, 1000, vp);
        let resumed = rt.tick_at(3_601_000, 3000, vp);
        assert_eq!(resumed.dt_ms, 2000);
        assert!(matches!(
            rt.overlays.eyecare.phase(),
            EyeCarePhase::Working {
                elapsed_secs: 2,
                ..
            }
        ));
        assert!(rt.overlays.power_overlay.scheduled_timer().is_none());
        assert!(rt.overlays.power_error.is_some());
        assert!(mock.recorded().is_empty());
    }

    #[test]
    fn disabled_features_drop_timers_state_and_pending_frame_work() {
        let mut rt = simulated();
        let vp = ResponsiveMetrics::for_viewport(1920, 1080, 96);
        let mock = MockPowerBackend::new();
        rt.overlays.power_overlay = PowerOverlayController::with_backend(Box::new(mock.clone()));
        assert!(!rt.vaults.clipboard.enabled);
        let schedule = PowerAction::ScheduleSleepMinutes(30);
        assert!(rt.confirmed_power_action(schedule).is_handled());
        set(&mut rt, FeatureId::F21PowerOverlay, false);
        assert!(rt.overlays.power_overlay.scheduled_timer().is_none());
        assert!(!rt.confirmed_power_action(PowerAction::Sleep).is_handled());
        assert!(mock.recorded().is_empty());
        assert!(rt
            .dispatch(&SuiteAction::SetKeepAwake {
                minutes: None,
                presentation: true
            })
            .is_handled());
        set(&mut rt, FeatureId::F22KeepAwake, false);
        assert!(!rt.overlays.caffeine.is_awake());
        assert!(!rt.config.presentation_mode);
        set(&mut rt, FeatureId::F06DynamicPill, false);
        rt.bus.publish(SuiteEvent::PrivacyStateChanged {
            mic_active: true,
            cam_active: true,
            app_name: None,
        });
        rt.tick_background(0, vp);
        assert!(!rt.overlays.live_activity.privacy_snapshot().any_active());
        set(&mut rt, FeatureId::F50PrismCompanion, true);
        assert!(rt
            .dispatch(&SuiteAction::TriggerPrismCelebration)
            .is_handled());
        let summary = rt.tick_background(42, vp);
        assert!(summary.dirty.contains(DirtyFlags::DOCK));
        assert!(!rt.bus.is_wake_pending());
        assert!(rt.dock_overlay_snapshot(vp).prism_companion.is_some());
        rt.set_motion_allowed(false);
        rt.tick_background(84, vp);
        assert!(rt.dock_overlay_snapshot(vp).prism_companion.is_none());
        assert!(rt.overlays.prism_pet.particles().is_empty());
        assert!(!rt
            .dispatch(&SuiteAction::TriggerPrismCelebration)
            .is_handled());
    }
}
