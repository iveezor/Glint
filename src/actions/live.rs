//! Local Studio controls for the Dynamic Pill, gaming yield and overlays.

use super::Page;
use crate::{
    suite::{
        bus::{DirtyFlags, LiveActivityFrame},
        overlays::{
            eyecare::EyeCarePhase,
            live_activity::{now_epoch_ms, PillLayer},
            prism_pet::CompanionSpecies,
        },
        ActionOutcome,
        FeatureId::{self, *},
        PowerAction, SuiteAction,
    },
    App,
};
use windows::Win32::{Foundation::POINT, UI::WindowsAndMessaging::GetCursorPos};

#[derive(Default)]
pub(crate) struct State {
    last_refresh: u64,
    announced_rest: bool,
    last_timer_error: Option<String>,
}

fn duration(seconds: u32) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn eye_status(phase: &EyeCarePhase) -> String {
    match phase {
        EyeCarePhase::Disabled => "Reminders off".into(),
        EyeCarePhase::Working {
            elapsed_secs,
            interval_secs,
        } => format!(
            "Next reminder in {} of active time",
            duration(interval_secs.saturating_sub(*elapsed_secs))
        ),
        EyeCarePhase::Yielded { reason } => reason.label().into(),
        EyeCarePhase::Countdown { remaining_secs } => {
            format!("Rest your eyes in {remaining_secs}s")
        }
        EyeCarePhase::BreakVignette {
            remaining_secs,
            posture_nudge,
            ..
        } => format!("Look 20 feet away for {remaining_secs}s · {posture_nudge}"),
        EyeCarePhase::Snoozed { remaining_secs } => {
            format!("Snoozed for {}", duration(*remaining_secs))
        }
    }
}

fn power_page(app: &App, now: u64) -> Page {
    let overlays = &app.suite.overlays;
    let controller = &overlays.power_overlay;
    let caps = controller.capabilities();
    let timer = controller.scheduled_timer();
    let summary = timer
        .map(|t| t.format_badge(now))
        .or_else(|| overlays.power_error.clone())
        .unwrap_or_else(|| "Choose an action, then confirm. Esc cancels.".into());
    let mut page = Page::new(summary, "");
    if timer.is_some() {
        page.row(
            1,
            "Cancel sleep timer",
            "Keep using this PC without the scheduled sleep request",
        );
    } else if caps.sleep_supported {
        page.confirm(
            2,
            "Sleep in 30 minutes",
            "Cancel here before the timer ends. Exiting Glint cancels it.",
        );
    }
    page.confirm(3, "Lock this PC", "Return to the Windows sign-in screen");
    if caps.sleep_supported {
        page.confirm(4, "Sleep now", "Suspend this PC until you wake it");
    }
    if caps.hibernate_supported {
        page.confirm(
            5,
            "Hibernate",
            "Save the current session to disk and power down",
        );
    }
    page.confirm(6, "Restart Windows", "Save your work before restarting");
    page.confirm(7, "Shut down", "Save your work before powering off");
    page
}

pub(crate) fn page(app: &mut App, id: FeatureId, _input: &str) -> Page {
    if app.s.demo || !app.suite.config.is_enabled(id) {
        return Page::new("Live controls unavailable", "");
    }
    let rt = &app.suite;
    let overlay = &rt.overlays;
    let now = now_epoch_ms();
    match id {
        F06DynamicPill => {
            let pill = &overlay.live_activity;
            let view = pill.current_view();
            let headline = if view.layer == PillLayer::Idle {
                if app.s.song.title.is_empty() {
                    "No activity".to_string()
                } else {
                    app.s.song.title.clone()
                }
            } else {
                view.title
            };
            let mut page = Page::new(
                format!("{headline} · {} activities", view.queued_activity_count),
                "Optional status to show on the dock",
            );
            page.row(
                1,
                "Check camera and microphone",
                "Refresh the activity Windows reports for this user",
            );
            if rt.config.is_enabled(F03AudioStudio) {
                page.row(
                    2,
                    "Toggle microphone mute",
                    "Change mute on the default input in Windows",
                );
            }
            page.row(
                3,
                "Show status for 15 seconds",
                "Camera and microphone activity take priority",
            );
            page.row(
                4,
                "Clear my status",
                "Leave other activities and transfers running",
            );
            if rt.has_live_activity_pipe() {
                page.row(
                    5,
                    "Stop local activity feed",
                    "Pause updates from other apps until restarted",
                );
            } else {
                page.row(
                    6,
                    "Start local activity feed",
                    "Allow activity messages from apps running as this user",
                );
            }
            page
        }
        F20GamingAutoYield => {
            let status = if rt.gaming_yield.should_yield_gpu() {
                rt.gaming_yield.active_reason().label()
            } else if rt.yield_override == Some(false) {
                "Automatic detection paused".into()
            } else {
                "Watching for fullscreen apps".into()
            };
            let mut page = Page::new(
                format!("{status} · {:?}", rt.gaming_yield.effective_perf_tier()),
                "",
            );
            page.row(
                1,
                "Use automatic detection",
                "Resume when the fullscreen app closes",
            );
            page.row(
                2,
                "Yield now",
                "Pause dock animation and background polling",
            );
            page.row(
                3,
                "Keep Glint active",
                "Ignore fullscreen apps until you resume detection or exit",
            );
            page
        }
        F21PowerOverlay => power_page(app, now),
        F22KeepAwake => {
            let snap = overlay.caffeine.snapshot(now);
            let mut page = Page::new(overlay.awake_error.clone().unwrap_or(snap.summary), "");
            page.row(
                1,
                "Release keep-awake",
                "Let Windows use its normal sleep settings",
            );
            page.row(
                2,
                "Stay awake for 30 minutes",
                "Keep the display and system awake",
            );
            page.row(
                3,
                "Stay awake for 2 hours",
                "Keep the display and system awake",
            );
            page.row(
                4,
                "Stay awake until midnight",
                "Use the local time on this PC",
            );
            page.row(
                5,
                "Stay awake until stopped",
                "Release here or quit Glint to stop",
            );
            page.row(
                6,
                "Start presentation mode",
                "Keep the display awake and pause Glint eye reminders",
            );
            page
        }
        F49EyeCareGuard => {
            let eye = &overlay.eyecare;
            let mut page = Page::new(eye_status(eye.phase()), "");
            page.row(
                1,
                "Start a break",
                "10-second warning, then look 20 feet away for 20 seconds",
            );
            page.row(
                2,
                "Snooze for 5 minutes",
                "Pause the reminder, then restart the warning",
            );
            page.row(
                3,
                "Reset the 20-minute timer",
                format!("{} completed breaks this session", eye.completed_breaks()),
            );
            page
        }
        F50PrismCompanion => {
            let pet = &overlay.prism_pet;
            let species = match pet.species() {
                CompanionSpecies::OrigamiPrism => "Origami Prism",
                CompanionSpecies::LuminescentFox => "Luminescent Fox",
            };
            let paused = !app.s.motion || rt.config.reduce_motion || overlay.gaming_yielding;
            let mut page = Page::new(
                if paused {
                    format!("{species} · animation paused")
                } else {
                    format!("{species} · {:?}", pet.mood())
                },
                "",
            );
            if !paused {
                page.row(
                    1,
                    "Celebrate",
                    "Make the companion hop and scatter starlight",
                );
            }
            page.row(
                2,
                "Origami Prism",
                "Use the folded crystal shape for this session",
            );
            page.row(
                3,
                "Luminescent Fox",
                "Use the pointed ears and fox face for this session",
            );
            page
        }
        _ => Page::new("Unsupported control", ""),
    }
}

fn result(outcome: ActionOutcome) -> Result<String, String> {
    match outcome {
        ActionOutcome::Handled { message, .. } => Ok(message),
        ActionOutcome::Rejected { reason, .. } => Err(reason),
        ActionOutcome::Unhandled => Err("Control unavailable".into()),
    }
}

pub(crate) fn review_power(app: &mut App, action: PowerAction) -> windows::core::Result<()> {
    app.run_suite_feature(F21PowerOverlay)?;
    if let Some(view) = app
        .s
        .suite_ui
        .detail
        .as_mut()
        .filter(|v| v.id == F21PowerOverlay)
    {
        if let Some(i) = view
            .page
            .rows
            .iter()
            .position(|r| r.confirm && power_action(r.key) == Some(action))
        {
            view.selected = i;
            view.pending = Some(i);
        } else {
            view.message = "This action is unavailable. Review the available options.".into();
        }
        app.v.draw(&app.s)?;
    }
    Ok(())
}

fn power_action(key: u32) -> Option<PowerAction> {
    Some(match key {
        2 => PowerAction::ScheduleSleepMinutes(30),
        3 => PowerAction::Lock,
        4 => PowerAction::Sleep,
        5 => PowerAction::Hibernate,
        6 => PowerAction::Restart,
        7 => PowerAction::Shutdown,
        _ => return None,
    })
}

pub(crate) fn run(app: &mut App, id: FeatureId, key: u32, input: &str) -> Result<String, String> {
    if app.s.demo || !app.suite.config.is_enabled(id) {
        return Err("Live controls unavailable".into());
    }
    let rt = &mut app.suite;
    let custom = |command: &str| SuiteAction::Custom {
        feature: id,
        command: command.into(),
        payload: None,
    };
    let action = match (id, key) {
        (F06DynamicPill, 1) => {
            let pill = &mut rt.overlays.live_activity;
            let mute_known = pill.refresh_mute().is_ok();
            let muted = pill.is_mic_muted();
            let privacy = pill.refresh_privacy_live();
            rt.hub.set_privacy_state(
                privacy.mic_active,
                privacy.cam_active,
                privacy.primary_app_name(),
            );
            rt.bus
                .mark_dirty(DirtyFlags::CENTER_PILL | DirtyFlags::PRIVACY_GUARD);
            return Ok(if !privacy.any_active() {
                "Windows reports no active camera or microphone".into()
            } else if privacy.mic_active && !mute_known {
                "Microphone in use · mute status unavailable".into()
            } else {
                privacy.format_headline(muted)
            });
        }
        (F06DynamicPill, 2) => SuiteAction::ToggleMicMute,
        (F06DynamicPill, 3) => {
            let title = input.trim();
            if title.is_empty()
                || title.chars().count() > 120
                || title.chars().any(char::is_control)
            {
                return Err("Enter a single line of up to 120 characters".into());
            }
            let frame = LiveActivityFrame {
                id: "glint-local-status".into(),
                title: title.into(),
                subtitle: None,
                progress: None,
                accent_argb: None,
                priority: 61,
                expires_in_secs: Some(15),
            };
            rt.overlays
                .live_activity
                .push_activity(frame, now_epoch_ms())
                .ok_or("Could not show status")?;
            rt.bus.mark_dirty(DirtyFlags::CENTER_PILL);
            return Ok("Status queued for 15 seconds".into());
        }
        (F06DynamicPill, 4) => SuiteAction::ClearLiveActivity {
            id: "glint-local-status".into(),
        },
        (F06DynamicPill, 5) => {
            rt.stop_live_activity_pipe();
            return Ok("Local activity feed stopped".into());
        }
        (F06DynamicPill, 6) => {
            rt.start_live_activity_pipe(None)
                .map_err(|e| format!("Activity feed unavailable ({e})"))?;
            return Ok("Local activity feed started".into());
        }
        (F20GamingAutoYield, 1..=3) => SuiteAction::SetGamingYieldOverride {
            force_yield: match key {
                2 => Some(true),
                3 => Some(false),
                _ => None,
            },
        },
        (F21PowerOverlay, 1) => custom("cancel_schedule"),
        (F21PowerOverlay, _) => {
            let power = power_action(key).ok_or("Unknown power action")?;
            return result(rt.confirmed_power_action(power));
        }
        (F22KeepAwake, 1) => custom("awake_off"),
        (F22KeepAwake, 2) => custom("preset_30m"),
        (F22KeepAwake, 3) => custom("preset_2h"),
        (F22KeepAwake, 4) => custom("preset_midnight"),
        (F22KeepAwake, 5) => custom("preset_indefinite"),
        (F22KeepAwake, 6) => SuiteAction::SetKeepAwake {
            minutes: None,
            presentation: true,
        },
        (F49EyeCareGuard, 1..=3) => SuiteAction::TriggerEyeBreak {
            skip: key == 3,
            snooze_minutes: (key == 2).then_some(5),
        },
        (F50PrismCompanion, 1) if app.s.motion && !rt.config.reduce_motion => {
            SuiteAction::TriggerPrismCelebration
        }
        (F50PrismCompanion, 2) => custom("species_prism"),
        (F50PrismCompanion, 3) => custom("species_fox"),
        _ => return Err("Control unavailable".into()),
    };
    result(rt.dispatch(&action))
}

pub(crate) fn tick(app: &mut App, now_ms: u64) {
    if app.s.demo {
        return;
    }
    if app.s.motion
        && !app.suite.config.reduce_motion
        && app.suite.overlays.prism_pet.is_enabled()
        && !app.hidden
        && !app.v.tucked
    {
        let mut point = POINT::default();
        let screen = &app.v.screen;
        let cursor = unsafe { GetCursorPos(&mut point) }.ok().map(|_| {
            (
                (point.x - screen.bounds.left) as f32 / screen.scale,
                (point.y - screen.bounds.top) as f32 / screen.scale,
            )
        });
        app.suite.set_cursor_dip(cursor);
    }
    let state = &mut app.actions.live;
    let overlay = &app.suite.overlays;
    let resting = matches!(overlay.eyecare.phase(), EyeCarePhase::BreakVignette { .. });
    let notify = resting && !state.announced_rest && !overlay.live_activity.is_enabled();
    state.announced_rest = resting;
    let failure = overlay
        .power_error
        .as_ref()
        .or(overlay.awake_error.as_ref());
    let changed_error = failure != state.last_timer_error.as_ref();
    if changed_error {
        state.last_timer_error = failure.cloned();
    }
    if now_ms.saturating_sub(state.last_refresh) >= 1_000 || now_ms < state.last_refresh {
        state.last_refresh = now_ms;
        if app.s.suite_ui.detail.as_ref().is_some_and(|detail| {
            matches!(
                detail.id,
                F06DynamicPill
                    | F20GamingAutoYield
                    | F21PowerOverlay
                    | F22KeepAwake
                    | F49EyeCareGuard
                    | F50PrismCompanion
            )
        }) {
            app.actions.refresh = true;
        }
    }
    if notify {
        let _ = app.note("Eye break · look 20 feet away for 20 seconds");
    } else if changed_error {
        if let Some(message) = failure.cloned() {
            let _ = app.note(&message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn power_keys_are_fixed_and_cancel_is_not_an_execution_key() {
        assert_eq!(power_action(1), None);
        assert_eq!(power_action(2), Some(PowerAction::ScheduleSleepMinutes(30)));
        assert_eq!(power_action(7), Some(PowerAction::Shutdown));
        assert_eq!(power_action(8), None);
    }
}
