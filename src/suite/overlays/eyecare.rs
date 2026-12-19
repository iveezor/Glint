//! Feature #49: Eye-Care 20-20-20 Break Guard & Posture Nudge.
//!
//! Strictly opt-in (`enabled = false` by default) respectful wellness state machine:
//! - Real Win32 `GetLastInputInfo` idle-time probe automatically resetting the 20-minute
//!   timer whenever the user naturally steps away from mouse & keyboard.
//! - Gentle 10-second Dynamic Pill countdown (`Rest eyes in 10s · [Skip] [+5m]`).
//! - Tranquil 20-second frosted Nightfall breathing vignette (`Look 20 feet away · 18s`)
//!   paired with a rotating posture nudge.
//! - Strictly auto-yields whenever Gaming Auto-Yield (`#20`), Hardware Mic/Cam call (`#6`),
//!   or Presentation Mode (`#22`) is active — never interrupting games, calls, or talks!

use crate::{
    paint::{b, Box2},
    suite::bus::LiveActivityFrame,
    theme_studio::{ResponsiveMetrics, ThemeTokens},
};
use serde::{Deserialize, Serialize};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use windows::Win32::{
    System::SystemInformation::GetTickCount,
    UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
};

/// Nightfall tranquil sea-glass Glacier accent for Eye-Care countdown & breathing halo.
pub const EYECARE_HALO_GLACIER: u32 = 0xff9d_e0ff;

const POSTURE_NUDGES: &[&str] = &[
    "Look 20 feet away · Soften your gaze & blink slowly",
    "Drop your shoulders · Unclench your jaw & breathe deeply",
    "Lengthen your spine · Rest your wrists neutrally",
    "Focus on a distant point · Let your eyes relax completely",
];

// ============================================================================
// Win32 GetLastInputInfo Idle-Time Probe
// ============================================================================

/// Abstraction for querying elapsed user idle time since last mouse/keyboard input.
pub trait IdleProbe: Send + Sync {
    fn idle_duration_ms(&self) -> u64;
}

/// Real Win32 `GetLastInputInfo` + `GetTickCount` idle-time probe (read-only, zero hooks).
#[derive(Clone, Copy, Debug, Default)]
pub struct Win32IdleProbe;

/// Computes live user idle time in milliseconds via Win32 `GetLastInputInfo`.
pub fn query_system_idle_ms() -> u64 {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    let ok = unsafe { GetLastInputInfo(&mut info) }.as_bool();
    if !ok {
        return 0;
    }
    let now_tick = unsafe { GetTickCount() };
    // Wrapping 32-bit difference handles the ~49.7-day GetTickCount rollover cleanly.
    u64::from(now_tick.wrapping_sub(info.dwTime))
}

impl IdleProbe for Win32IdleProbe {
    fn idle_duration_ms(&self) -> u64 {
        query_system_idle_ms()
    }
}

/// Deterministic mock idle probe for unit testing.
#[derive(Clone, Default)]
pub struct MockIdleProbe {
    idle_ms: Arc<AtomicU64>,
}

impl MockIdleProbe {
    pub fn new(initial_idle_ms: u64) -> Self {
        Self {
            idle_ms: Arc::new(AtomicU64::new(initial_idle_ms)),
        }
    }

    pub fn set_idle_ms(&self, ms: u64) {
        self.idle_ms.store(ms, Ordering::Release);
    }
}

impl IdleProbe for MockIdleProbe {
    fn idle_duration_ms(&self) -> u64 {
        self.idle_ms.load(Ordering::Acquire)
    }
}

// ============================================================================
// Configuration, Auto-Yield Context & Phase State Machine
// ============================================================================

/// Tunable 20-20-20 wellness timings (defaults: 20m work, 10s pill warning, 20s break, 5m snooze).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EyeCareConfig {
    pub work_interval_secs: u32,
    pub countdown_secs: u32,
    pub break_duration_secs: u32,
    pub default_snooze_minutes: u32,
    /// Natural user idle duration (seconds) that auto-resets the work timer.
    pub natural_idle_reset_secs: u32,
    pub show_posture_nudge: bool,
}

impl Default for EyeCareConfig {
    fn default() -> Self {
        Self {
            work_interval_secs: 20 * 60,
            countdown_secs: 10,
            break_duration_secs: 20,
            default_snooze_minutes: 5,
            natural_idle_reset_secs: 20,
            show_posture_nudge: true,
        }
    }
}

/// Cross-feature yield signals that strictly suppress Eye-Care interruptions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EyeCareYieldContext {
    pub gaming_yielding: bool,
    pub mic_active: bool,
    pub cam_active: bool,
    pub presentation_mode: bool,
    pub reduce_motion: bool,
}

impl EyeCareYieldContext {
    pub fn yield_reason(&self) -> Option<EyeCareYieldReason> {
        if self.gaming_yielding {
            Some(EyeCareYieldReason::GamingAutoYield)
        } else if self.mic_active || self.cam_active {
            Some(EyeCareYieldReason::ActiveCallMicOrCam)
        } else if self.presentation_mode {
            Some(EyeCareYieldReason::PresentationMode)
        } else {
            None
        }
    }
}

/// Explains why Eye-Care is respectfully yielding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EyeCareYieldReason {
    GamingAutoYield,
    ActiveCallMicOrCam,
    PresentationMode,
}

impl EyeCareYieldReason {
    pub const fn label(self) -> &'static str {
        match self {
            Self::GamingAutoYield => "Yielded for Gaming Mode",
            Self::ActiveCallMicOrCam => "Yielded during active Mic/Cam call",
            Self::PresentationMode => "Yielded for Presentation Mode",
        }
    }
}

/// Current stage of the 20-20-20 Eye-Care break guard.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum EyeCarePhase {
    Disabled,
    Yielded {
        reason: EyeCareYieldReason,
    },
    Working {
        elapsed_secs: u32,
        interval_secs: u32,
    },
    Countdown {
        remaining_secs: u32,
    },
    BreakVignette {
        remaining_secs: u32,
        total_secs: u32,
        /// Smooth breathing halo phase `0.0..=1.0` (`0.5` when Reduce Motion is enabled).
        breath_phase: f32,
        posture_nudge: String,
    },
    Snoozed {
        remaining_secs: u32,
    },
}

/// Layout for the tranquil 20-second frosted breathing vignette overlay.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EyeCareVignetteLayout {
    pub screen_rect: Box2,
    pub card_rect: Box2,
    pub halo_center: (f32, f32),
    pub halo_radius: f32,
    pub card_radius: f32,
}

impl EyeCareVignetteLayout {
    pub fn compute(metrics: &ResponsiveMetrics, tokens: &ThemeTokens, breath_phase: f32) -> Self {
        let card_rect = metrics.centered_overlay(440.0, 212.0);
        let base_r = (card_rect.h * 0.24).clamp(24.0, 46.0);
        let halo_radius = base_r * (0.88 + 0.24 * breath_phase.clamp(0.0, 1.0));
        let halo_center = (
            card_rect.x + card_rect.w * 0.5,
            card_rect.y + card_rect.h * 0.36,
        );
        Self {
            screen_rect: b(0.0, 0.0, metrics.viewport_w, metrics.viewport_h),
            card_rect,
            halo_center,
            halo_radius,
            card_radius: tokens.scaled_radius(28.0),
        }
    }
}

/// Stateful controller for Feature #49 Eye-Care 20-20-20 Break Guard & Posture Nudge.
pub struct EyeCareController {
    enabled: bool,
    config: EyeCareConfig,
    phase: EyeCarePhase,
    elapsed_work_ms: u64,
    phase_elapsed_ms: u64,
    snooze_total_ms: u64,
    nudge_index: usize,
    completed_breaks: u32,
    natural_idle_resets: u32,
    skipped_breaks: u32,
    idle_probe: Box<dyn IdleProbe>,
}

impl Default for EyeCareController {
    fn default() -> Self {
        #[cfg(test)]
        let probe: Box<dyn IdleProbe> = Box::new(MockIdleProbe::new(0));
        #[cfg(not(test))]
        let probe: Box<dyn IdleProbe> = Box::new(Win32IdleProbe);
        Self::with_idle_probe(EyeCareConfig::default(), probe)
    }
}

impl EyeCareController {
    pub fn new(config: EyeCareConfig) -> Self {
        Self::with_idle_probe(config, Box::new(Win32IdleProbe))
    }

    pub fn with_idle_probe(config: EyeCareConfig, idle_probe: Box<dyn IdleProbe>) -> Self {
        Self {
            // Strictly opt-in by default per Product Bible & FeatureId::F49EyeCareGuard.
            enabled: false,
            config,
            phase: EyeCarePhase::Disabled,
            elapsed_work_ms: 0,
            phase_elapsed_ms: 0,
            snooze_total_ms: 0,
            nudge_index: 0,
            completed_breaks: 0,
            natural_idle_resets: 0,
            skipped_breaks: 0,
            idle_probe,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn config(&self) -> EyeCareConfig {
        self.config
    }

    pub fn set_config(&mut self, config: EyeCareConfig) {
        self.config = EyeCareConfig {
            work_interval_secs: config.work_interval_secs.max(10),
            countdown_secs: config.countdown_secs.max(1),
            break_duration_secs: config.break_duration_secs.max(5),
            default_snooze_minutes: config.default_snooze_minutes.max(1),
            natural_idle_reset_secs: config.natural_idle_reset_secs.max(5),
            show_posture_nudge: config.show_posture_nudge,
        };
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled == enabled {
            return;
        }
        self.enabled = enabled;
        self.snooze_total_ms = 0;
        self.elapsed_work_ms = 0;
        self.phase_elapsed_ms = 0;
        self.phase = if enabled {
            EyeCarePhase::Working {
                elapsed_secs: 0,
                interval_secs: self.config.work_interval_secs,
            }
        } else {
            EyeCarePhase::Disabled
        };
    }

    pub fn phase(&self) -> &EyeCarePhase {
        &self.phase
    }

    pub fn completed_breaks(&self) -> u32 {
        self.completed_breaks
    }

    pub fn natural_idle_resets(&self) -> u32 {
        self.natural_idle_resets
    }

    pub fn skipped_breaks(&self) -> u32 {
        self.skipped_breaks
    }

    /// Skips the current countdown or active break vignette cleanly back to a fresh 20m cycle.
    pub fn skip_break(&mut self) {
        if !self.enabled {
            return;
        }
        self.skipped_breaks = self.skipped_breaks.saturating_add(1);
        self.reset_to_working();
    }

    /// Snoozes the break guard (e.g. `+5m`) without shaming or nagging.
    pub fn snooze(&mut self, minutes: u32) {
        if !self.enabled {
            return;
        }
        let mins = minutes.clamp(1, 120);
        let secs = mins * 60;
        self.snooze_total_ms = u64::from(secs) * 1_000;
        self.phase_elapsed_ms = 0;
        self.phase = EyeCarePhase::Snoozed {
            remaining_secs: secs,
        };
    }

    /// Manually triggers the respectful 10s countdown immediately (unless yielding or disabled).
    pub fn trigger_countdown_now(&mut self, ctx: EyeCareYieldContext) -> bool {
        if !self.enabled {
            return false;
        }
        if let Some(reason) = ctx.yield_reason() {
            self.phase = EyeCarePhase::Yielded { reason };
            return false;
        }
        self.phase_elapsed_ms = 0;
        self.snooze_total_ms = 0;
        self.phase = EyeCarePhase::Countdown {
            remaining_secs: self.config.countdown_secs,
        };
        true
    }

    /// Advances the Eye-Care timer by `dt_ms`, querying `GetLastInputInfo` idle awareness
    /// and enforcing Gaming (`#20`), Mic/Cam Call (`#6`), and Presentation (`#22`) auto-yield.
    pub fn tick(&mut self, dt_ms: u64, ctx: EyeCareYieldContext) -> &EyeCarePhase {
        if !self.enabled {
            self.phase = EyeCarePhase::Disabled;
            return &self.phase;
        }

        if let Some(reason) = ctx.yield_reason() {
            // A snooze pauses across a call. Restart an interrupted warning from
            // the work phase rather than showing a half-finished break.
            if self.snooze_total_ms == 0 {
                self.phase_elapsed_ms = 0;
            }
            self.phase = EyeCarePhase::Yielded { reason };
            return &self.phase;
        }

        let resumed = matches!(self.phase, EyeCarePhase::Yielded { .. });
        let dt_ms = if resumed { 0 } else { dt_ms };
        if resumed {
            self.phase = if self.snooze_total_ms != 0 {
                EyeCarePhase::Snoozed { remaining_secs: 0 }
            } else {
                EyeCarePhase::Working {
                    elapsed_secs: (self.elapsed_work_ms / 1_000) as u32,
                    interval_secs: self.config.work_interval_secs,
                }
            };
        }

        // 2. Natural idle detection via Win32 GetLastInputInfo:
        // If user already stepped away for >= natural_idle_reset_secs, reset work timer cleanly!
        let idle_ms = self.idle_probe.idle_duration_ms();
        let reset_threshold_ms = u64::from(self.config.natural_idle_reset_secs) * 1_000;
        if idle_ms >= reset_threshold_ms
            && matches!(
                self.phase,
                EyeCarePhase::Working { .. } | EyeCarePhase::Countdown { .. }
            )
        {
            if self.elapsed_work_ms > 0 || matches!(self.phase, EyeCarePhase::Countdown { .. }) {
                self.natural_idle_resets = self.natural_idle_resets.saturating_add(1);
            }
            self.reset_to_working();
            return &self.phase;
        }

        // A single active-time position carries fractional seconds and overshoot
        // across phase boundaries, even when polls are several seconds apart.
        let work = u64::from(self.config.work_interval_secs.max(1)) * 1_000;
        let warning = u64::from(self.config.countdown_secs.max(1)) * 1_000;
        let rest = u64::from(self.config.break_duration_secs.max(1)) * 1_000;
        let cycle = work + warning + rest;
        let position = match self.phase {
            EyeCarePhase::Working { .. } => self.elapsed_work_ms.saturating_add(dt_ms),
            EyeCarePhase::Countdown { .. } => (work + self.phase_elapsed_ms).saturating_add(dt_ms),
            EyeCarePhase::BreakVignette { .. } => {
                (work + warning + self.phase_elapsed_ms).saturating_add(dt_ms)
            }
            EyeCarePhase::Snoozed { .. } => {
                self.phase_elapsed_ms = self.phase_elapsed_ms.saturating_add(dt_ms);
                if self.phase_elapsed_ms < self.snooze_total_ms {
                    self.phase = EyeCarePhase::Snoozed {
                        remaining_secs: (self.snooze_total_ms - self.phase_elapsed_ms)
                            .div_ceil(1_000) as u32,
                    };
                    return &self.phase;
                }
                let extra = self.phase_elapsed_ms - self.snooze_total_ms;
                self.snooze_total_ms = 0;
                work.saturating_add(extra)
            }
            _ => return &self.phase,
        };
        let cycles = position / cycle;
        self.completed_breaks = self
            .completed_breaks
            .saturating_add(cycles.min(u32::MAX as u64) as u32);
        let offset = position % cycle;
        self.elapsed_work_ms = offset.min(work);
        self.phase = if offset < work {
            self.phase_elapsed_ms = 0;
            EyeCarePhase::Working {
                elapsed_secs: (offset / 1_000) as u32,
                interval_secs: self.config.work_interval_secs,
            }
        } else if offset < work + warning {
            self.phase_elapsed_ms = offset - work;
            EyeCarePhase::Countdown {
                remaining_secs: (warning - self.phase_elapsed_ms).div_ceil(1_000) as u32,
            }
        } else {
            self.phase_elapsed_ms = offset - work - warning;
            let posture_nudge = match &self.phase {
                EyeCarePhase::BreakVignette { posture_nudge, .. } if cycles == 0 => {
                    posture_nudge.clone()
                }
                _ => self.next_posture_nudge(),
            };
            let breath_phase = if ctx.reduce_motion {
                0.5
            } else {
                let t_secs = self.phase_elapsed_ms as f32 / 1_000.0;
                0.5 - 0.5 * (t_secs * std::f32::consts::TAU / 5.0).cos()
            };
            EyeCarePhase::BreakVignette {
                remaining_secs: (rest - self.phase_elapsed_ms).div_ceil(1_000) as u32,
                total_secs: self.config.break_duration_secs,
                breath_phase,
                posture_nudge,
            }
        };
        &self.phase
    }

    /// Projects the 10-second pre-break warning cleanly into Feature #6's Dynamic Pill.
    pub fn pill_countdown_frame(&self) -> Option<LiveActivityFrame> {
        match &self.phase {
            EyeCarePhase::Countdown { remaining_secs } => {
                let total = self.config.countdown_secs.max(1) as f32;
                let progress = (1.0 - (*remaining_secs as f32 / total)).clamp(0.0, 1.0);
                Some(LiveActivityFrame {
                    id: "eyecare-countdown".into(),
                    title: format!("Rest eyes in {remaining_secs}s"),
                    subtitle: Some("Skip or snooze in Eye Care".into()),
                    progress: Some(progress),
                    accent_argb: Some(EYECARE_HALO_GLACIER),
                    priority: 98,
                    expires_in_secs: Some(remaining_secs.saturating_add(2)),
                })
            }
            EyeCarePhase::BreakVignette {
                remaining_secs,
                posture_nudge,
                ..
            } => Some(LiveActivityFrame {
                id: "eyecare-countdown".into(),
                title: self.vignette_caption()?,
                subtitle: Some(posture_nudge.clone()),
                progress: None,
                accent_argb: Some(EYECARE_HALO_GLACIER),
                priority: 98,
                expires_in_secs: Some(remaining_secs.saturating_add(2)),
            }),
            _ => None,
        }
    }

    /// Formats the calm vignette copy (`"Look 20 feet away · 18s"`).
    pub fn vignette_caption(&self) -> Option<String> {
        match &self.phase {
            EyeCarePhase::BreakVignette { remaining_secs, .. } => {
                Some(format!("Look 20 feet away · {remaining_secs}s"))
            }
            _ => None,
        }
    }

    fn reset_to_working(&mut self) {
        self.snooze_total_ms = 0;
        self.elapsed_work_ms = 0;
        self.phase_elapsed_ms = 0;
        self.phase = EyeCarePhase::Working {
            elapsed_secs: 0,
            interval_secs: self.config.work_interval_secs,
        };
    }

    fn next_posture_nudge(&mut self) -> String {
        if !self.config.show_posture_nudge {
            return "Look 20 feet away".into();
        }
        let msg = POSTURE_NUDGES[self.nudge_index % POSTURE_NUDGES.len()];
        self.nudge_index = self.nudge_index.wrapping_add(1);
        msg.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme_studio::MaterialFamily;

    #[test]
    fn live_win32_idle_probe_returns_valid_duration() {
        // Real read-only Win32 GetLastInputInfo probe (must not panic).
        let _idle_ms = Win32IdleProbe.idle_duration_ms();
    }

    #[test]
    fn eyecare_is_opt_in_by_default_and_runs_20_20_20_lifecycle_with_skip_and_snooze() {
        let idle = MockIdleProbe::new(0);
        let cfg = EyeCareConfig {
            work_interval_secs: 60,
            countdown_secs: 10,
            break_duration_secs: 20,
            default_snooze_minutes: 5,
            natural_idle_reset_secs: 20,
            show_posture_nudge: true,
        };
        let mut ctrl = EyeCareController::with_idle_probe(cfg, Box::new(idle.clone()));
        assert!(!ctrl.is_enabled());
        assert_eq!(*ctrl.phase(), EyeCarePhase::Disabled);

        // Enable opt-in Eye-Care.
        ctrl.set_enabled(true);
        let ctx = EyeCareYieldContext::default();

        // Advance 60s -> enters 10s pill countdown.
        ctrl.tick(60_000, ctx);
        assert_eq!(
            *ctrl.phase(),
            EyeCarePhase::Countdown { remaining_secs: 10 }
        );
        let pill = ctrl.pill_countdown_frame().expect("countdown pill frame");
        assert!(pill.title.contains("Rest eyes in 10s"));

        // Snooze +5m -> enters Snoozed, then re-enters Countdown after 5m.
        ctrl.snooze(5);
        assert_eq!(
            *ctrl.phase(),
            EyeCarePhase::Snoozed {
                remaining_secs: 300
            }
        );
        ctrl.tick(300_000, ctx);
        assert_eq!(
            *ctrl.phase(),
            EyeCarePhase::Countdown { remaining_secs: 10 }
        );

        // Complete 10s countdown -> enters 20s BreakVignette with breathing halo & posture nudge.
        ctrl.tick(10_000, ctx);
        assert!(matches!(
            ctrl.phase(),
            EyeCarePhase::BreakVignette {
                remaining_secs: 20,
                total_secs: 20,
                ..
            }
        ));
        ctrl.tick(2_500, ctx);
        if let EyeCarePhase::BreakVignette {
            breath_phase,
            remaining_secs,
            ..
        } = *ctrl.phase()
        {
            assert_eq!(remaining_secs, 18);
            assert!(
                breath_phase > 0.9,
                "peak inhale at 2.5s of 5s cycle: {breath_phase}"
            );
        } else {
            panic!("expected BreakVignette");
        }
        assert_eq!(
            ctrl.vignette_caption().as_deref(),
            Some("Look 20 feet away · 18s")
        );

        // Complete remaining 17.5s -> increments completed_breaks and resets to Working.
        ctrl.tick(17_500, ctx);
        assert_eq!(ctrl.completed_breaks(), 1);
        assert!(matches!(
            ctrl.phase(),
            EyeCarePhase::Working {
                elapsed_secs: 0,
                ..
            }
        ));

        // Skip works immediately during countdown.
        ctrl.tick(60_000, ctx);
        assert!(matches!(ctrl.phase(), EyeCarePhase::Countdown { .. }));
        ctrl.skip_break();
        assert_eq!(ctrl.skipped_breaks(), 1);
        assert!(matches!(
            ctrl.phase(),
            EyeCarePhase::Working {
                elapsed_secs: 0,
                ..
            }
        ));
    }

    #[test]
    fn sparse_and_dense_ticks_agree_across_boundaries_and_yield_pauses_snooze() {
        let mut sparse = EyeCareController::default();
        let mut dense = EyeCareController::default();
        let normal = EyeCareYieldContext::default();
        sparse.set_enabled(true);
        dense.set_enabled(true);
        sparse.tick(1_213_250, normal);
        for _ in 0..4853 {
            dense.tick(250, normal);
        }
        assert_eq!(sparse.phase(), dense.phase());
        assert!(sparse.pill_countdown_frame().unwrap().title.contains("17s"));
        sparse.snooze(1);
        sparse.tick(12_000, normal);
        sparse.tick(
            50_000,
            EyeCareYieldContext {
                gaming_yielding: true,
                ..normal
            },
        );
        sparse.tick(75_000, normal);
        assert_eq!(
            *sparse.phase(),
            EyeCarePhase::Snoozed { remaining_secs: 48 }
        );
        sparse.tick(49_000, normal);
        assert_eq!(
            *sparse.phase(),
            EyeCarePhase::Countdown { remaining_secs: 9 }
        );
    }

    #[test]
    fn eyecare_auto_resets_on_natural_idle_and_yields_to_gaming_calls_and_presentation() {
        let idle = MockIdleProbe::new(0);
        let mut ctrl = EyeCareController::with_idle_probe(
            EyeCareConfig {
                work_interval_secs: 60,
                natural_idle_reset_secs: 20,
                ..EyeCareConfig::default()
            },
            Box::new(idle.clone()),
        );
        ctrl.set_enabled(true);
        let normal = EyeCareYieldContext::default();

        // Work for 45s, then naturally step away for 22s -> timer auto-resets to 0!
        ctrl.tick(45_000, normal);
        assert!(matches!(
            ctrl.phase(),
            EyeCarePhase::Working {
                elapsed_secs: 45,
                ..
            }
        ));
        idle.set_idle_ms(22_000);
        ctrl.tick(1_000, normal);
        assert_eq!(ctrl.natural_idle_resets(), 1);
        assert!(matches!(
            ctrl.phase(),
            EyeCarePhase::Working {
                elapsed_secs: 0,
                ..
            }
        ));

        // Return to desk and enter countdown.
        idle.set_idle_ms(0);
        ctrl.tick(60_000, normal);
        assert!(matches!(ctrl.phase(), EyeCarePhase::Countdown { .. }));

        // Gaming Auto-Yield (#20) immediately yields and cancels countdown.
        ctrl.tick(
            1_000,
            EyeCareYieldContext {
                gaming_yielding: true,
                ..Default::default()
            },
        );
        assert_eq!(
            *ctrl.phase(),
            EyeCarePhase::Yielded {
                reason: EyeCareYieldReason::GamingAutoYield
            }
        );

        // Active Mic/Cam call (#6) yields immediately.
        ctrl.tick(
            1_000,
            EyeCareYieldContext {
                mic_active: true,
                ..Default::default()
            },
        );
        assert_eq!(
            *ctrl.phase(),
            EyeCarePhase::Yielded {
                reason: EyeCareYieldReason::ActiveCallMicOrCam
            }
        );

        // Presentation Mode (#22) yields immediately.
        ctrl.tick(
            1_000,
            EyeCareYieldContext {
                presentation_mode: true,
                ..Default::default()
            },
        );
        assert_eq!(
            *ctrl.phase(),
            EyeCarePhase::Yielded {
                reason: EyeCareYieldReason::PresentationMode
            }
        );

        // Layout fits cleanly across all 9 resolutions.
        let tokens = MaterialFamily::NightfallObsidian.default_tokens();
        for (w, h, dpi) in [
            (1280, 720, 96),
            (1366, 768, 96),
            (1920, 1080, 96),
            (1920, 1080, 120),
            (2560, 1440, 144),
            (3440, 1440, 96),
            (3840, 2160, 192),
            (1080, 1920, 96),
            (1080, 1920, 144),
        ] {
            let m = ResponsiveMetrics::for_viewport(w, h, dpi);
            let layout = EyeCareVignetteLayout::compute(&m, &tokens, 0.5);
            assert!(m.is_non_overlapping(layout.card_rect), "{w}x{h}@{dpi}");
        }
    }
}
