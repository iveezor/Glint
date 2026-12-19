//! Glint 1.0 Dynamic Pill, Overlays & Wellness Domain (`#6`, `#21`, `#22`, `#42`, `#49`, `#50`).
//!
//! Exports all six production-quality native Rust + Win32 subsystems:
//! - [`live_activity`]: `#6` Dynamic Pill Live Activities & Hardware Mic/Cam Privacy Guard
//! - [`power_overlay`]: `#21` Native Power, Sleep, Shutdown & Lock Overlay
//! - [`caffeine`]: `#22` Native "Caffeine / Awake" Keep-Awake & Presentation Mode
//! - [`privacy_shield`]: `#42` Streamer & Creator Privacy Shield
//! - [`eyecare`]: `#49` Eye-Care 20-20-20 Break Guard & Posture Nudge
//! - [`prism_pet`]: `#50` Interactive Desktop Ambient Companion (Opt-In Prism Pet)
//!
//! Wires all 6 features through [`OverlaysDomain`] implementing [`crate::suite::FeatureRuntime`].

pub mod caffeine;
pub mod eyecare;
pub mod live_activity;
pub mod power_overlay;
pub mod prism_pet;
pub mod privacy_shield;

use crate::{
    suite::{
        bus::{DirtyFlags, LiveActivityFrame},
        ActionOutcome, FeatureHealth, FeatureId, FeatureRuntime, SuiteAction,
    },
    theme_studio::ResponsiveMetrics,
};
use caffeine::{AwakePreset, CaffeineController};
use eyecare::{EyeCareController, EyeCarePhase, EyeCareYieldContext};
use live_activity::{now_epoch_ms, LiveActivityEngine, PillLayer};
use power_overlay::{PowerOverlayController, ScheduledPowerKind};
use prism_pet::{CompanionSpecies, PrismCompanion, PrismStepOutcome, PrismTickContext};
use privacy_shield::PrivacyShieldController;

/// Canonical list of the 6 Glint 1.0 features owned by the Overlays domain.
pub const OWNED_FEATURES: [FeatureId; 6] = [
    FeatureId::F06DynamicPill,
    FeatureId::F21PowerOverlay,
    FeatureId::F22KeepAwake,
    FeatureId::F42StreamerShield,
    FeatureId::F49EyeCareGuard,
    FeatureId::F50PrismCompanion,
];

/// Stateful runtime controller for the Overlays domain (`#6`, `#21`, `#22`, `#42`, `#49`, `#50`).
#[derive(Default)]
pub struct OverlaysDomain {
    pub live_activity: LiveActivityEngine,
    pub power_overlay: PowerOverlayController,
    pub caffeine: CaffeineController,
    pub privacy_shield: PrivacyShieldController,
    pub eyecare: EyeCareController,
    pub prism_pet: PrismCompanion,
    pub gaming_yielding: bool,
    pub focus_active: bool,
    pub reduce_motion: bool,
    pub power_error: Option<String>,
    pub awake_error: Option<String>,
    last_metrics: Option<ResponsiveMetrics>,
}

impl OverlaysDomain {
    /// Constructs an `OverlaysDomain` explicitly wired with real Win32 production backends.
    pub fn with_live_win32() -> Self {
        Self {
            live_activity: LiveActivityEngine::new(),
            power_overlay: PowerOverlayController::new(),
            caffeine: CaffeineController::new(),
            privacy_shield: PrivacyShieldController::new(),
            eyecare: EyeCareController::new(eyecare::EyeCareConfig::default()),
            prism_pet: PrismCompanion::new(),
            gaming_yielding: false,
            focus_active: false,
            reduce_motion: false,
            power_error: None,
            awake_error: None,
            last_metrics: None,
        }
    }

    /// Updates cross-suite shell flags (Gaming Auto-Yield `#20`, Focus `#25`, Reduce Motion).
    pub fn set_environment_flags(
        &mut self,
        gaming_yielding: bool,
        focus_active: bool,
        reduce_motion: bool,
    ) {
        if (gaming_yielding && !self.gaming_yielding) || (reduce_motion && !self.reduce_motion) {
            self.prism_pet.reset_motion();
        }
        self.gaming_yielding = gaming_yielding;
        self.focus_active = focus_active;
        self.reduce_motion = reduce_motion;
    }

    pub fn set_viewport_metrics(&mut self, metrics: ResponsiveMetrics) {
        self.last_metrics = Some(metrics);
    }

    pub fn viewport_metrics(&self) -> ResponsiveMetrics {
        self.last_metrics
            .unwrap_or_else(|| ResponsiveMetrics::for_viewport(1920, 1080, 96))
    }

    /// Builds the live cross-feature Eye-Care yield context from `#20`, `#6`, and `#22`.
    pub fn eyecare_yield_context(&self) -> EyeCareYieldContext {
        let privacy = self.live_activity.privacy_snapshot();
        EyeCareYieldContext {
            gaming_yielding: self.gaming_yielding,
            mic_active: privacy.mic_active,
            cam_active: privacy.cam_active,
            presentation_mode: self.caffeine.is_presentation_mode(),
            reduce_motion: self.reduce_motion,
        }
    }

    /// Builds the live Prism Companion tick context respecting Gaming Yield & Reduce Motion.
    pub fn prism_tick_context(&self, cursor_dip: Option<(f32, f32)>) -> PrismTickContext {
        PrismTickContext {
            cursor_dip,
            focus_active: self.focus_active,
            gaming_yielding: self.gaming_yielding,
            reduce_motion: self.reduce_motion,
        }
    }

    /// Synchronizes cross-feature indicators (peripheral pill dots, scheduled countdowns, eye-care pill).
    pub fn sync_cross_feature_state(&mut self, now_ms: u64) {
        if !self.live_activity.is_enabled() {
            return;
        }
        self.live_activity.set_peripheral_flags(
            self.privacy_shield.is_shield_active(),
            self.caffeine.is_awake(),
        );

        if let Some(timer) = self.power_overlay.scheduled_timer() {
            self.live_activity
                .push_activity(timer.to_live_activity(now_ms), now_ms);
        } else {
            self.live_activity.clear_activity("power-schedule");
        }

        if let Some(frame) = self.eyecare.pill_countdown_frame() {
            self.live_activity.push_activity(frame, now_ms);
        } else {
            self.live_activity.clear_activity("eyecare-countdown");
        }
    }

    /// Unified periodic tick for scheduled power timers, caffeine expiry, live-activity TTLs,
    /// Eye-Care 20-20-20 progression, and Prism Pet physics.
    pub fn tick(&mut self, now_ms: u64, dt_ms: u64, cursor_dip: Option<(f32, f32)>) -> DirtyFlags {
        let mut dirty = DirtyFlags::NONE;

        if !self.live_activity.prune_expired(now_ms).is_empty() {
            dirty |= DirtyFlags::CENTER_PILL;
        }
        if let Some(timer) = self.power_overlay.scheduled_timer() {
            if timer.is_due(now_ms) {
                self.power_error = if self.gaming_yielding {
                    self.power_overlay.cancel_schedule();
                    Some("Timer cancelled during gaming yield".into())
                } else {
                    self.power_overlay.tick(now_ms).err()
                };
                dirty |= DirtyFlags::DOCK | DirtyFlags::CENTER_PILL;
            }
        }
        // Expiry and release must run even when telemetry and animation yield.
        match self.caffeine.tick(now_ms) {
            Ok(true) => {
                self.awake_error = None;
                dirty |= DirtyFlags::DOCK | DirtyFlags::CENTER_PILL;
            }
            Err(error) => {
                self.awake_error = Some(error);
                dirty |= DirtyFlags::DOCK;
            }
            Ok(false) => {}
        }

        let prev_phase = self.eyecare.phase().clone();
        let yield_ctx = self.eyecare_yield_context();
        let next_phase = self.eyecare.tick(dt_ms, yield_ctx).clone();
        if next_phase != prev_phase {
            dirty |= DirtyFlags::CENTER_PILL | DirtyFlags::DOCK;
        }

        if self.gaming_yielding {
            if !dirty.is_empty() {
                self.sync_cross_feature_state(now_ms);
            }
            return dirty;
        }
        let metrics = self.viewport_metrics();
        let prism_ctx = self.prism_tick_context(cursor_dip);
        if self
            .prism_pet
            .step(dt_ms as f32 / 1_000.0, &metrics, prism_ctx)
            == (PrismStepOutcome::Updated {
                needs_repaint: true,
            })
        {
            dirty |= DirtyFlags::DOCK;
        }

        self.sync_cross_feature_state(now_ms);
        if self.power_overlay.scheduled_timer().is_some() {
            dirty |= DirtyFlags::CENTER_PILL;
        }
        dirty
    }

    fn handle_custom(
        &mut self,
        feature: FeatureId,
        command: &str,
        payload: Option<&str>,
        now_ms: u64,
    ) -> ActionOutcome {
        let cmd = command.trim().to_ascii_lowercase();
        match (feature, cmd.as_str()) {
            (FeatureId::F06DynamicPill, "expand_hud") => {
                self.live_activity.set_expanded(true);
                ActionOutcome::handled(
                    feature,
                    "expanded Dynamic Pill HUD",
                    DirtyFlags::CENTER_PILL,
                )
            }
            (FeatureId::F06DynamicPill, "collapse_hud") => {
                self.live_activity.set_expanded(false);
                ActionOutcome::handled(
                    feature,
                    "collapsed Dynamic Pill HUD",
                    DirtyFlags::CENTER_PILL,
                )
            }
            (FeatureId::F06DynamicPill, "refresh_privacy") => {
                let muted = self.live_activity.is_mic_muted();
                let msg = self
                    .live_activity
                    .refresh_privacy_live()
                    .format_headline(muted);
                self.sync_cross_feature_state(now_ms);
                ActionOutcome::handled(
                    feature,
                    msg,
                    DirtyFlags::CENTER_PILL | DirtyFlags::PRIVACY_GUARD,
                )
            }
            (FeatureId::F21PowerOverlay, "dismiss") => {
                self.power_overlay.dismiss();
                ActionOutcome::handled(feature, "dismissed Power Overlay", DirtyFlags::DOCK)
            }
            (FeatureId::F21PowerOverlay, "cancel_schedule") => {
                let canceled = self.power_overlay.cancel_schedule();
                self.sync_cross_feature_state(now_ms);
                ActionOutcome::handled(
                    feature,
                    if canceled {
                        "cancelled scheduled power timer"
                    } else {
                        "no scheduled power timer active"
                    },
                    DirtyFlags::CENTER_PILL | DirtyFlags::DOCK,
                )
            }
            (FeatureId::F21PowerOverlay, "schedule_shutdown") => {
                let mins = payload
                    .and_then(|p| p.trim().parse::<u32>().ok())
                    .unwrap_or(60);
                match self
                    .power_overlay
                    .schedule(ScheduledPowerKind::Shutdown, mins, now_ms)
                {
                    Ok(timer) => {
                        self.sync_cross_feature_state(now_ms);
                        ActionOutcome::handled(
                            feature,
                            timer.format_badge(now_ms),
                            DirtyFlags::CENTER_PILL | DirtyFlags::DOCK,
                        )
                    }
                    Err(e) => ActionOutcome::rejected(feature, e),
                }
            }
            (FeatureId::F22KeepAwake, "preset_indefinite") => {
                match self
                    .caffeine
                    .activate_preset(AwakePreset::Indefinite, true, now_ms)
                {
                    Ok(snap) => {
                        self.sync_cross_feature_state(now_ms);
                        ActionOutcome::handled(
                            feature,
                            snap.summary,
                            DirtyFlags::DOCK | DirtyFlags::CENTER_PILL,
                        )
                    }
                    Err(e) => ActionOutcome::rejected(feature, e),
                }
            }
            (FeatureId::F22KeepAwake, "preset_30m") => {
                match self
                    .caffeine
                    .activate_preset(AwakePreset::Minutes30, true, now_ms)
                {
                    Ok(snap) => {
                        self.sync_cross_feature_state(now_ms);
                        ActionOutcome::handled(
                            feature,
                            snap.summary,
                            DirtyFlags::DOCK | DirtyFlags::CENTER_PILL,
                        )
                    }
                    Err(e) => ActionOutcome::rejected(feature, e),
                }
            }
            (FeatureId::F22KeepAwake, "preset_2h") => {
                match self
                    .caffeine
                    .activate_preset(AwakePreset::Hours2, true, now_ms)
                {
                    Ok(snap) => {
                        self.sync_cross_feature_state(now_ms);
                        ActionOutcome::handled(
                            feature,
                            snap.summary,
                            DirtyFlags::DOCK | DirtyFlags::CENTER_PILL,
                        )
                    }
                    Err(e) => ActionOutcome::rejected(feature, e),
                }
            }
            (FeatureId::F22KeepAwake, "preset_midnight") => {
                match self
                    .caffeine
                    .activate_preset(AwakePreset::UntilMidnight, true, now_ms)
                {
                    Ok(snap) => {
                        self.sync_cross_feature_state(now_ms);
                        ActionOutcome::handled(
                            feature,
                            snap.summary,
                            DirtyFlags::DOCK | DirtyFlags::CENTER_PILL,
                        )
                    }
                    Err(e) => ActionOutcome::rejected(feature, e),
                }
            }
            (FeatureId::F22KeepAwake, "awake_off") => match self.caffeine.deactivate_manual(now_ms)
            {
                Ok(snap) => {
                    self.sync_cross_feature_state(now_ms);
                    ActionOutcome::handled(
                        feature,
                        snap.summary,
                        DirtyFlags::DOCK | DirtyFlags::CENTER_PILL | DirtyFlags::NOTIFICATIONS,
                    )
                }
                Err(e) => ActionOutcome::rejected(feature, e),
            },
            (FeatureId::F42StreamerShield, "poll_broadcasts") => {
                let active = self.privacy_shield.poll_broadcasts_live();
                self.sync_cross_feature_state(now_ms);
                ActionOutcome::handled(
                    feature,
                    if active {
                        self.privacy_shield.status_summary()
                    } else {
                        "no broadcast apps active".into()
                    },
                    DirtyFlags::PRIVACY_GUARD | DirtyFlags::CENTER_PILL | DirtyFlags::NOTIFICATIONS,
                )
            }
            (FeatureId::F50PrismCompanion, "species_fox") => {
                self.prism_pet.set_species(CompanionSpecies::LuminescentFox);
                ActionOutcome::handled(
                    feature,
                    "switched companion to Luminescent Fox",
                    DirtyFlags::DOCK,
                )
            }
            (FeatureId::F50PrismCompanion, "species_prism") => {
                self.prism_pet.set_species(CompanionSpecies::OrigamiPrism);
                ActionOutcome::handled(
                    feature,
                    "switched companion to Origami Prism",
                    DirtyFlags::DOCK,
                )
            }
            _ => ActionOutcome::rejected(
                feature,
                format!("unsupported overlays custom command `{command}`"),
            ),
        }
    }
}

impl FeatureRuntime for OverlaysDomain {
    fn domain_name(&self) -> &'static str {
        "overlays"
    }

    fn owned_features(&self) -> &'static [FeatureId] {
        &OWNED_FEATURES
    }

    fn handle_action(&mut self, action: &SuiteAction) -> ActionOutcome {
        let now_ms = now_epoch_ms();
        match action {
            SuiteAction::PushLiveActivity {
                id,
                title,
                progress_pct,
                accent_argb,
            } => {
                let frame = LiveActivityFrame {
                    id: id.clone(),
                    title: title.clone(),
                    subtitle: None,
                    progress: progress_pct.map(|p| f32::from(p.min(100)) / 100.0),
                    accent_argb: *accent_argb,
                    priority: 75,
                    expires_in_secs: None,
                };
                match self.live_activity.push_activity(frame, now_ms) {
                    Some(clean) => ActionOutcome::handled(
                        FeatureId::F06DynamicPill,
                        format!("updated live activity `{}`", clean.id),
                        DirtyFlags::CENTER_PILL,
                    ),
                    None => ActionOutcome::rejected(
                        FeatureId::F06DynamicPill,
                        "live activity id and title must be non-empty",
                    ),
                }
            }
            SuiteAction::ClearLiveActivity { id } => {
                let removed = self.live_activity.clear_activity(id);
                ActionOutcome::handled(
                    FeatureId::F06DynamicPill,
                    if removed {
                        format!("cleared live activity `{id}`")
                    } else {
                        format!("live activity `{id}` not found")
                    },
                    DirtyFlags::CENTER_PILL,
                )
            }
            SuiteAction::JoinMeetingUrl { url } => match self.live_activity.join_meeting_url(url) {
                Ok(valid) => ActionOutcome::handled(
                    FeatureId::F06DynamicPill,
                    format!("joining meeting {valid}"),
                    DirtyFlags::CENTER_PILL,
                ),
                Err(reason) => ActionOutcome::rejected(FeatureId::F06DynamicPill, reason),
            },
            SuiteAction::ToggleMicMute => match self.live_activity.toggle_mic_mute() {
                Ok(muted) => ActionOutcome::handled(
                    FeatureId::F06DynamicPill,
                    if muted {
                        "microphone muted via Privacy Guard"
                    } else {
                        "microphone unmuted via Privacy Guard"
                    },
                    DirtyFlags::CENTER_PILL | DirtyFlags::PRIVACY_GUARD | DirtyFlags::AUDIO,
                ),
                Err(reason) => ActionOutcome::rejected(FeatureId::F06DynamicPill, reason),
            },
            SuiteAction::OpenPowerOverlay => {
                self.power_overlay.open();
                ActionOutcome::handled(
                    FeatureId::F21PowerOverlay,
                    "opened Nightfall Power Overlay",
                    DirtyFlags::DOCK,
                )
            }
            SuiteAction::TriggerPowerAction { action } => {
                match self.power_overlay.execute(*action, now_ms) {
                    Ok(()) => {
                        self.sync_cross_feature_state(now_ms);
                        ActionOutcome::handled(
                            FeatureId::F21PowerOverlay,
                            self.power_overlay
                                .scheduled_timer()
                                .filter(|_| {
                                    matches!(
                                        action,
                                        crate::suite::PowerAction::ScheduleSleepMinutes(_)
                                    )
                                })
                                .map_or_else(
                                    || format!("Windows accepted {action:?}"),
                                    |timer| timer.format_badge(now_ms),
                                ),
                            DirtyFlags::DOCK | DirtyFlags::CENTER_PILL,
                        )
                    }
                    Err(reason) => ActionOutcome::rejected(FeatureId::F21PowerOverlay, reason),
                }
            }
            SuiteAction::SetKeepAwake {
                minutes,
                presentation,
            } => {
                let res = if *presentation {
                    self.caffeine.set_presentation_mode(true, now_ms)
                } else {
                    match minutes {
                        Some(0) => self.caffeine.deactivate_manual(now_ms),
                        Some(30) => {
                            self.caffeine
                                .activate_preset(AwakePreset::Minutes30, true, now_ms)
                        }
                        Some(120) => {
                            self.caffeine
                                .activate_preset(AwakePreset::Hours2, true, now_ms)
                        }
                        Some(m) => self.caffeine.activate_preset(
                            AwakePreset::CustomMinutes(*m),
                            true,
                            now_ms,
                        ),
                        None => {
                            self.caffeine
                                .activate_preset(AwakePreset::Indefinite, true, now_ms)
                        }
                    }
                };
                match res {
                    Ok(snap) => {
                        self.sync_cross_feature_state(now_ms);
                        ActionOutcome::handled(
                            FeatureId::F22KeepAwake,
                            snap.summary,
                            DirtyFlags::DOCK
                                | DirtyFlags::CENTER_PILL
                                | DirtyFlags::WIDGETS
                                | DirtyFlags::NOTIFICATIONS,
                        )
                    }
                    Err(reason) => ActionOutcome::rejected(FeatureId::F22KeepAwake, reason),
                }
            }
            SuiteAction::ToggleStreamerShield => {
                let active = self.privacy_shield.toggle_manual_shield();
                self.sync_cross_feature_state(now_ms);
                ActionOutcome::handled(
                    FeatureId::F42StreamerShield,
                    if active {
                        "Streamer Privacy Shield active"
                    } else {
                        "Streamer Privacy Shield off"
                    },
                    DirtyFlags::PRIVACY_GUARD | DirtyFlags::CENTER_PILL | DirtyFlags::NOTIFICATIONS,
                )
            }
            SuiteAction::TogglePanicBlur => {
                let active = self.privacy_shield.toggle_panic_blur(now_ms);
                self.sync_cross_feature_state(now_ms);
                ActionOutcome::handled(
                    FeatureId::F42StreamerShield,
                    if active {
                        "Panic Blur Be Right Back veil engaged"
                    } else {
                        "Panic Blur veil dismissed"
                    },
                    DirtyFlags::PRIVACY_GUARD
                        | DirtyFlags::CENTER_PILL
                        | DirtyFlags::NOTIFICATIONS
                        | DirtyFlags::DOCK,
                )
            }
            SuiteAction::TriggerEyeBreak {
                skip,
                snooze_minutes,
            } => {
                if !self.eyecare.is_enabled() {
                    return ActionOutcome::rejected(
                        FeatureId::F49EyeCareGuard,
                        "Eye-Care Guard is opt-in and currently disabled",
                    );
                }
                let msg = if *skip {
                    self.eyecare.skip_break();
                    "Eye-Care break skipped"
                } else if let Some(mins) = snooze_minutes {
                    self.eyecare.snooze(*mins);
                    "Eye-Care break snoozed"
                } else {
                    let ctx = self.eyecare_yield_context();
                    if self.eyecare.trigger_countdown_now(ctx) {
                        "Eye-Care 10s countdown started"
                    } else {
                        "Eye-Care yielded (game, call, or presentation active)"
                    }
                };
                self.sync_cross_feature_state(now_ms);
                ActionOutcome::handled(
                    FeatureId::F49EyeCareGuard,
                    msg,
                    DirtyFlags::CENTER_PILL | DirtyFlags::DOCK,
                )
            }
            SuiteAction::TriggerPrismCelebration => {
                if self.gaming_yielding || self.reduce_motion {
                    return ActionOutcome::rejected(
                        FeatureId::F50PrismCompanion,
                        "Animation paused by gaming yield or reduced motion",
                    );
                }
                let metrics = self.viewport_metrics();
                if self.prism_pet.trigger_celebration(&metrics) {
                    ActionOutcome::handled(
                        FeatureId::F50PrismCompanion,
                        "Prism Companion Glacier starlight burst triggered",
                        DirtyFlags::DOCK,
                    )
                } else {
                    ActionOutcome::rejected(
                        FeatureId::F50PrismCompanion,
                        "Prism Companion is opt-in and currently disabled",
                    )
                }
            }
            SuiteAction::OpenFeature { feature } if OWNED_FEATURES.contains(feature) => {
                match *feature {
                    FeatureId::F06DynamicPill => {
                        self.live_activity.set_expanded(true);
                        ActionOutcome::handled(
                            *feature,
                            "expanded Dynamic Pill HUD",
                            DirtyFlags::CENTER_PILL,
                        )
                    }
                    FeatureId::F21PowerOverlay => {
                        self.power_overlay.open();
                        ActionOutcome::handled(*feature, "opened Power Overlay", DirtyFlags::DOCK)
                    }
                    FeatureId::F22KeepAwake => ActionOutcome::handled(
                        *feature,
                        self.caffeine.snapshot(now_ms).summary,
                        DirtyFlags::CENTER_PILL,
                    ),
                    FeatureId::F42StreamerShield => {
                        self.privacy_shield.set_manual_shield(true);
                        self.sync_cross_feature_state(now_ms);
                        ActionOutcome::handled(
                            *feature,
                            "Streamer Privacy Shield active",
                            DirtyFlags::PRIVACY_GUARD | DirtyFlags::CENTER_PILL,
                        )
                    }
                    FeatureId::F49EyeCareGuard => {
                        if !self.eyecare.is_enabled() {
                            return ActionOutcome::rejected(*feature, "Enable Eye Care first");
                        }
                        ActionOutcome::handled(
                            *feature,
                            "Eye-Care Guard enabled",
                            DirtyFlags::CENTER_PILL,
                        )
                    }
                    FeatureId::F50PrismCompanion => {
                        if !self.prism_pet.is_enabled() {
                            return ActionOutcome::rejected(
                                *feature,
                                "Enable Prism Companion first",
                            );
                        }
                        ActionOutcome::handled(
                            *feature,
                            "Prism Companion enabled",
                            DirtyFlags::DOCK,
                        )
                    }
                    _ => ActionOutcome::Unhandled,
                }
            }
            SuiteAction::ToggleFeature { feature } if OWNED_FEATURES.contains(feature) => {
                let enabled = match *feature {
                    FeatureId::F06DynamicPill => {
                        let next = !self.live_activity.is_enabled();
                        self.live_activity.set_enabled(next);
                        next
                    }
                    FeatureId::F21PowerOverlay => {
                        let next = !self.power_overlay.is_enabled();
                        self.power_overlay.set_enabled(next);
                        next
                    }
                    FeatureId::F22KeepAwake => {
                        let next = !self.caffeine.is_enabled();
                        if let Err(error) = self.caffeine.set_enabled(next) {
                            return ActionOutcome::rejected(*feature, error);
                        }
                        next
                    }
                    FeatureId::F42StreamerShield => self.privacy_shield.toggle_manual_shield(),
                    FeatureId::F49EyeCareGuard => {
                        let next = !self.eyecare.is_enabled();
                        self.eyecare.set_enabled(next);
                        next
                    }
                    FeatureId::F50PrismCompanion => {
                        let next = !self.prism_pet.is_enabled();
                        self.prism_pet.set_enabled(next);
                        next
                    }
                    _ => return ActionOutcome::Unhandled,
                };
                self.sync_cross_feature_state(now_ms);
                ActionOutcome::handled(
                    *feature,
                    format!(
                        "{} -> {}",
                        feature.slug(),
                        if enabled { "on" } else { "off" }
                    ),
                    DirtyFlags::DOCK | DirtyFlags::CENTER_PILL | DirtyFlags::PRIVACY_GUARD,
                )
            }
            SuiteAction::SetFeatureEnabled { feature, enabled }
                if OWNED_FEATURES.contains(feature) =>
            {
                match *feature {
                    FeatureId::F06DynamicPill => self.live_activity.set_enabled(*enabled),
                    FeatureId::F21PowerOverlay => {
                        self.power_overlay.set_enabled(*enabled);
                        self.power_error = None;
                    }
                    FeatureId::F22KeepAwake => {
                        if let Err(error) = self.caffeine.set_enabled(*enabled) {
                            return ActionOutcome::rejected(*feature, error);
                        }
                        self.awake_error = None;
                    }
                    FeatureId::F42StreamerShield => self.privacy_shield.set_enabled(*enabled),
                    FeatureId::F49EyeCareGuard => self.eyecare.set_enabled(*enabled),
                    FeatureId::F50PrismCompanion => self.prism_pet.set_enabled(*enabled),
                    _ => return ActionOutcome::Unhandled,
                }
                self.sync_cross_feature_state(now_ms);
                ActionOutcome::handled(
                    *feature,
                    format!("set {} enabled={enabled}", feature.slug()),
                    DirtyFlags::DOCK | DirtyFlags::CENTER_PILL | DirtyFlags::SUITE_CONFIG,
                )
            }
            SuiteAction::Custom {
                feature,
                command,
                payload,
            } if OWNED_FEATURES.contains(feature) => {
                self.handle_custom(*feature, command, payload.as_deref(), now_ms)
            }
            _ => ActionOutcome::Unhandled,
        }
    }

    fn health_report(&self) -> Vec<FeatureHealth> {
        let now_ms = now_epoch_ms();
        let pill_view = self.live_activity.current_view();
        let f06 = if !self.live_activity.is_enabled() {
            FeatureHealth::disabled(FeatureId::F06DynamicPill, "Dynamic Pill disabled")
        } else if pill_view.layer >= PillLayer::ProgressRing {
            FeatureHealth::active(
                FeatureId::F06DynamicPill,
                format!("{:?}: {}", pill_view.layer, pill_view.title),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F06DynamicPill,
                "Dynamic Pill & Privacy Guard ready",
            )
        };

        let f21 = if !self.power_overlay.is_enabled() {
            FeatureHealth::disabled(FeatureId::F21PowerOverlay, "Power overlay disabled")
        } else if let Some(error) = &self.power_error {
            FeatureHealth::degraded(FeatureId::F21PowerOverlay, error)
        } else if self.power_overlay.is_visible() {
            FeatureHealth::active(FeatureId::F21PowerOverlay, "Power Deck overlay visible")
        } else if let Some(timer) = self.power_overlay.scheduled_timer() {
            FeatureHealth::active(FeatureId::F21PowerOverlay, timer.format_badge(now_ms))
        } else {
            FeatureHealth::ready(FeatureId::F21PowerOverlay, "Native Power Overlay ready")
        };

        let caff_snap = self.caffeine.snapshot(now_ms);
        let f22 = if let Some(error) = &self.awake_error {
            FeatureHealth::degraded(FeatureId::F22KeepAwake, error)
        } else if !self.caffeine.is_enabled() {
            FeatureHealth::disabled(FeatureId::F22KeepAwake, "Keep-Awake disabled")
        } else if caff_snap.awake {
            FeatureHealth::active(FeatureId::F22KeepAwake, caff_snap.summary)
        } else {
            FeatureHealth::ready(FeatureId::F22KeepAwake, caff_snap.summary)
        };

        let f42 = if !self.privacy_shield.is_enabled() {
            FeatureHealth::disabled(FeatureId::F42StreamerShield, "Privacy Shield disabled")
        } else if self.privacy_shield.is_shield_active() {
            FeatureHealth::active(
                FeatureId::F42StreamerShield,
                self.privacy_shield.status_summary(),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F42StreamerShield,
                self.privacy_shield.status_summary(),
            )
        };

        let f49 = match self.eyecare.phase() {
            EyeCarePhase::Disabled => FeatureHealth::disabled(
                FeatureId::F49EyeCareGuard,
                "Opt-in Eye-Care Guard disabled (0% CPU)",
            ),
            EyeCarePhase::Yielded { reason } => {
                FeatureHealth::yielded(FeatureId::F49EyeCareGuard, reason.label())
            }
            EyeCarePhase::Countdown { remaining_secs } => FeatureHealth::active(
                FeatureId::F49EyeCareGuard,
                format!("Rest eyes in {remaining_secs}s"),
            ),
            EyeCarePhase::BreakVignette { remaining_secs, .. } => FeatureHealth::active(
                FeatureId::F49EyeCareGuard,
                format!("Eye break active ({remaining_secs}s left)"),
            ),
            EyeCarePhase::Snoozed { remaining_secs } => FeatureHealth::ready(
                FeatureId::F49EyeCareGuard,
                format!("Snoozed ({}m left)", remaining_secs.div_ceil(60)),
            ),
            EyeCarePhase::Working {
                elapsed_secs,
                interval_secs,
            } => FeatureHealth::ready(
                FeatureId::F49EyeCareGuard,
                format!("20-20-20 active ({elapsed_secs}/{interval_secs}s)"),
            ),
        };

        let f50 = if !self.prism_pet.is_enabled() {
            FeatureHealth::disabled(
                FeatureId::F50PrismCompanion,
                "Opt-in Prism Companion hidden (0% CPU)",
            )
        } else if self.gaming_yielding || self.reduce_motion {
            FeatureHealth::yielded(
                FeatureId::F50PrismCompanion,
                "Prism Companion yielded at 0% CPU",
            )
        } else {
            FeatureHealth::active(
                FeatureId::F50PrismCompanion,
                format!(
                    "{:?} ({:?})",
                    self.prism_pet.species(),
                    self.prism_pet.mood()
                ),
            )
        };

        vec![f06, f21, f22, f42, f49, f50]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suite::{DomainStatus, PowerAction};

    #[test]
    fn overlays_domain_wires_all_six_features_and_cross_feature_coordination() {
        let mut domain = OverlaysDomain::default();
        assert_eq!(domain.domain_name(), "overlays");
        assert_eq!(domain.owned_features(), &OWNED_FEATURES);

        // Initial health: F06/F21/F22/F42 ready; strictly opt-in F49 & F50 disabled.
        let health = domain.health_report();
        assert_eq!(health.len(), 6);
        assert_eq!(health[4].feature, FeatureId::F49EyeCareGuard);
        assert_eq!(health[4].status, DomainStatus::Disabled);
        assert_eq!(health[5].feature, FeatureId::F50PrismCompanion);
        assert_eq!(health[5].status, DomainStatus::Disabled);

        // #6 Live Activity push & 1-click Mic Mute
        let res = domain.handle_action(&SuiteAction::PushLiveActivity {
            id: "ci-1".into(),
            title: "Cargo Test".into(),
            progress_pct: Some(75),
            accent_argb: None,
        });
        assert!(res.is_handled());
        assert_eq!(
            domain.live_activity.current_view().layer,
            PillLayer::ProgressRing
        );

        assert!(domain
            .handle_action(&SuiteAction::ToggleMicMute)
            .is_handled());
        assert!(domain.live_activity.is_mic_muted());

        // #21 Power Overlay open & schedule sleep -> syncs countdown into Dynamic Pill!
        assert!(domain
            .handle_action(&SuiteAction::OpenPowerOverlay)
            .is_handled());
        assert!(domain.power_overlay.is_visible());
        assert!(domain
            .handle_action(&SuiteAction::TriggerPowerAction {
                action: PowerAction::ScheduleSleepMinutes(30),
            })
            .is_handled());
        assert!(domain.power_overlay.scheduled_timer().is_some());

        // #22 Keep-Awake + Presentation Mode -> sets caffeine amber dot & yields Eye-Care!
        assert!(domain
            .handle_action(&SuiteAction::SetKeepAwake {
                minutes: None,
                presentation: true,
            })
            .is_handled());
        assert!(domain.caffeine.is_presentation_mode());
        assert!(domain.live_activity.current_view().dots.caffeine_amber);

        // #49 Opt-in Eye-Care enabled, but strictly yields because Presentation Mode (#22) is on!
        assert!(domain
            .handle_action(&SuiteAction::SetFeatureEnabled {
                feature: FeatureId::F49EyeCareGuard,
                enabled: true,
            })
            .is_handled());
        domain.tick(now_epoch_ms(), 1_000, None);
        assert!(matches!(
            domain.eyecare.phase(),
            EyeCarePhase::Yielded {
                reason: eyecare::EyeCareYieldReason::PresentationMode
            }
        ));
        assert_eq!(domain.health_report()[4].status, DomainStatus::Yielded);

        // #42 Streamer Privacy Shield & Panic Blur -> lights violet dot on Dynamic Pill!
        assert!(domain
            .handle_action(&SuiteAction::ToggleStreamerShield)
            .is_handled());
        assert!(
            domain
                .live_activity
                .current_view()
                .dots
                .streamer_shield_violet
        );
        assert!(domain
            .handle_action(&SuiteAction::TogglePanicBlur)
            .is_handled());
        assert!(domain.privacy_shield.panic_blur_state().active);

        // #50 Opt-in Prism Companion rejects celebration while disabled, then celebrates once enabled.
        let rejected = domain.handle_action(&SuiteAction::TriggerPrismCelebration);
        assert!(matches!(rejected, ActionOutcome::Rejected { .. }));
        assert!(domain
            .handle_action(&SuiteAction::SetFeatureEnabled {
                feature: FeatureId::F50PrismCompanion,
                enabled: true,
            })
            .is_handled());
        assert!(domain
            .handle_action(&SuiteAction::TriggerPrismCelebration)
            .is_handled());
        assert!(!domain.prism_pet.particles().is_empty());

        // Gaming Auto-Yield yields Prism Companion cleanly in health_report().
        domain.set_environment_flags(true, false, false);
        assert_eq!(domain.health_report()[5].status, DomainStatus::Yielded);

        // Unowned actions cleanly return Unhandled.
        assert_eq!(
            domain.handle_action(&SuiteAction::OpenPocket),
            ActionOutcome::Unhandled
        );
    }
}
