use super::*;
use crate::suite::{
    bus::LiveActivityFrame,
    productivity::focus_v2::{
        FocusPhase as Phase, FocusShieldNudge, ShieldAction, SoundLayer, SoundscapeMix,
    },
    widgets_v2::activity_pro::{reveal_process_file, ProcessSortKey},
    ActionOutcome, SuiteAction,
};

pub(super) fn focus(app: &App) -> Page {
    let f = &app.suite.productivity.focus;
    let now = now_epoch_secs();
    let rem = f.remaining_secs(now);
    let report = f.analytics.weekly_analytics(now / 86400);
    let mut p = Page::new(
        format!(
            "{:?} · {:02}:{:02} · {} min this week · {} day streak",
            f.phase,
            rem / 60,
            rem % 60,
            report.total_week_minutes,
            report.current_streak_days
        ),
        "Optional session label or minutes and label",
    );
    match f.phase {
        Phase::Idle | Phase::Completed => {
            for (key, duration, detail) in [
                (25, "Pomodoro · 25 min", "5 min break"),
                (50, "Deep focus · 50 min", "10 min break"),
                (90, "Deep work · 90 min", "Extended break"),
                (
                    1,
                    "Custom session",
                    "Enter 1 to 240 minutes and an optional label",
                ),
            ] {
                p.row(key, duration, detail)
            }
        }
        phase => {
            if phase != Phase::Break {
                p.row(
                    2,
                    if phase == Phase::Paused {
                        "Resume"
                    } else {
                        "Pause"
                    },
                    f.tag.label(),
                );
            }
            p.row(
                3,
                "Stop session",
                if phase == Phase::Break {
                    "End break"
                } else {
                    "Log elapsed time"
                },
            );
        }
    }
    p.row(
        4,
        if f.shield_config.enabled {
            "Disable Focus Shield"
        } else {
            "Enable Focus Shield"
        },
        "Show a reminder when a distraction is foreground",
    );
    if f.phase == Phase::Working {
        p.row(
            5,
            "Pause Focus Shield",
            "Allow distractions for five minutes",
        );
    }
    p.row(6, "Silence all sounds", "Reset the six layers");
    for (i, l) in SoundLayer::ALL.into_iter().enumerate() {
        p.row(
            i as u32 + 100,
            l.label(),
            format!(
                "{:.0}% · Raise by 25% or wrap to off",
                f.mix.layer_level(l) * 100.
            ),
        )
    }
    p
}
fn log(
    app: &mut App,
    record: crate::suite::productivity::focus_v2::FocusSessionRecord,
) -> Result<(), String> {
    if record.duration_secs >= 60 {
        app.suite
            .widgets_v2
            .pro_widgets
            .focus_streak
            .record_session(
                record.ended_epoch_s / 86400,
                (record.duration_secs / 60) as u32,
            );
    }
    if !app
        .actions
        .productivity
        .load_errors
        .contains_key(&F25FocusStudio)
    {
        app.suite
            .productivity
            .focus
            .analytics
            .save_to(&FocusAnalyticsStore::default_path())
            .map_err(error)?;
    }
    Ok(())
}
pub(super) fn focus_action(app: &mut App, key: u32, input: &str) -> Reply {
    let now = now_epoch_secs();
    let f = &mut app.suite.productivity.focus;
    match key {
        1 | 25 | 50 | 90 if matches!(f.phase, Phase::Idle | Phase::Completed) => {
            let (mins, label) = if key == 1 {
                let (minutes, label) = input.split_once(' ').unwrap_or((input, ""));
                (
                    minutes
                        .parse::<u32>()
                        .ok()
                        .filter(|m| (1..=240).contains(m))
                        .ok_or("Enter 1 to 240 minutes")?,
                    label,
                )
            } else {
                (key, input)
            };
            let action = SuiteAction::StartFocusSession {
                minutes: mins,
                label: (!label.is_empty()).then(|| label.to_string()),
            };
            match app.suite.dispatch(&action) {
                ActionOutcome::Handled { message, .. } => return Ok(message),
                ActionOutcome::Rejected { reason, .. } => return Err(reason),
                _ => return Err("Could not start focus session".into()),
            }
        }
        2 if f.phase == Phase::Paused => f.resume(now, true),
        2 if f.phase == Phase::Working => f.pause(now),
        3 => {
            let rec = f.stop_and_record(now);
            app.suite.overlays.focus_active = false;
            app.suite
                .overlays
                .live_activity
                .clear_activity("focus:session");
            app.suite
                .overlays
                .live_activity
                .clear_activity("focus:nudge");
            if let Some(rec) = rec {
                log(app, rec)?;
            }
            return Ok("Stopped session".into());
        }
        4 => f.shield_config.enabled = !f.shield_config.enabled,
        5 => {
            f.respond_to_shield(ShieldAction::Pause5m, now);
        }
        6 => {
            f.set_mix(SoundscapeMix::silent());
            f.stop_soundscape();
        }
        100..=105 => {
            let l = SoundLayer::ALL[(key - 100) as usize];
            let level = f.mix.layer_level(l);
            f.set_sound_layer(
                l,
                if level >= 0.99 {
                    0.
                } else {
                    (level + 0.25).min(1.)
                },
            );
            if !f.mix.is_audible() {
                f.stop_soundscape();
            } else if f.phase == Phase::Working
                && !f.is_soundscape_playing()
                && !f.start_soundscape()
            {
                return Err("Audio output unavailable".into());
            }
        }
        _ => return Err("The focus phase changed".into()),
    }
    app.suite.overlays.focus_active = f.phase == Phase::Working;
    Ok(format!("{} · {:?}", f.tag.label(), f.phase))
}
pub(super) fn tick(app: &mut App, now_ms: u64) {
    let f = &mut app.suite.productivity.focus;
    let now = (now_ms / 1000) as i64;
    let old = f.phase;
    let record = if !f.enabled && !matches!(old, Phase::Idle | Phase::Completed) {
        f.stop_and_record(now)
    } else {
        f.tick(now)
    };
    let overlays = &mut app.suite.overlays;
    overlays.focus_active = f.phase == Phase::Working;
    if matches!(f.phase, Phase::Completed | Phase::Idle) {
        overlays.live_activity.clear_activity("focus:session");
    }
    if !overlays.focus_active || !f.shield_config.enabled {
        overlays.live_activity.clear_activity("focus:nudge");
    } else if now_ms.saturating_sub(app.actions.productivity.last_shield_check) >= 3000 {
        app.actions.productivity.last_shield_check = now_ms;
        if let FocusShieldNudge::Active { message, .. } = f.poll_live_shield(now) {
            overlays.live_activity.push_activity(
                LiveActivityFrame {
                    id: "focus:nudge".into(),
                    title: message,
                    subtitle: Some("Focus Shield".into()),
                    priority: 78,
                    expires_in_secs: Some(5),
                    progress: None,
                    accent_argb: None,
                },
                now_ms,
            );
        }
    }
    if let Some(record) = record {
        if let Err(e) = log(app, record) {
            app.s.suite_ui.status_banner = e;
        }
    }
    if app
        .s
        .suite_ui
        .detail
        .as_ref()
        .is_some_and(|view| view.id == F25FocusStudio)
    {
        app.actions.refresh = true;
    }
}

pub(super) fn activity(app: &mut App, input: &str) -> Page {
    let mon = &mut app.suite.widgets_v2.activity;
    let mut p = Page::new(
        "Process groups · Eco mode targets the displayed PID only",
        "Filter by app, executable or PID",
    );
    p.row(1, "Open Activity panel", "Live graphs and top consumers");
    p.row(2, "Refresh now", "Take a fresh process snapshot");
    p.row(
        3,
        format!("Sort by {:?}", mon.sort_key()),
        "Cycle CPU, memory and name",
    );
    if mon.last_snapshot().is_none() {
        mon.set_panel_open(true);
        let sample = mon.poll_if_open(crate::suite::vaults::clipboard_vault::now_epoch_ms());
        if let Some(Err(e)) = sample {
            p.summary = e
        }
        mon.set_panel_open(false);
    }
    let term = input.trim().to_lowercase();
    for row in mon.top_consumers(usize::MAX).iter().filter(|r| {
        r.display_name.to_lowercase().contains(&term)
            || r.exe_name.to_lowercase().contains(&term)
            || r.primary_pid.to_string().contains(&term)
    }) {
        let pid = row.primary_pid;
        if pid >= 0x4000_0000 {
            continue;
        }
        if !row.protected_system {
            p.confirm(
                pid | 0x4000_0000,
                format!(
                    "{} · PID {pid} · Eco {}",
                    row.display_name,
                    if mon.eco_pid(pid) { "off" } else { "on" }
                ),
                format!(
                    "{} processes · {} total",
                    row.process_count,
                    row.format_memory()
                ),
            );
        }
        if let Some(file) = row.primary_exe_path.as_ref() {
            p.row(
                pid | 0x8000_0000,
                format!("Reveal {} · PID {pid}", row.exe_name),
                file,
            );
        }
    }
    p
}
pub(super) fn activity_action(app: &mut App, key: u32) -> Reply {
    let mon = &mut app.suite.widgets_v2.activity;
    match key {
        1 => {
            app.s.suite_ui.show_consumers = true;
            mon.set_panel_open(true);
            let _ = mon.poll_if_open(crate::suite::vaults::clipboard_vault::now_epoch_ms());
            app.sync_suite_ui(false).map_err(error)?;
            app.fly(crate::Owner::Activity, app.v.layout.cpu)
                .map_err(error)?;
            Ok("Activity panel".into())
        }
        2 => {
            let samples = crate::suite::widgets_v2::activity_pro::probe_live_processes()?;
            let snap = mon.ingest_samples(
                samples,
                crate::suite::vaults::clipboard_vault::now_epoch_ms(),
            );
            Ok(format!("{} live processes", snap.total_processes))
        }
        3 => {
            mon.set_sort_key(match mon.sort_key() {
                ProcessSortKey::Cpu => ProcessSortKey::Memory,
                ProcessSortKey::Memory => ProcessSortKey::Name,
                ProcessSortKey::Name => ProcessSortKey::Cpu,
            });
            Ok(format!("Sorted by {:?}", mon.sort_key()))
        }
        _ => {
            let pid = key & 0x3fff_ffff;
            let row = mon
                .top_consumers(usize::MAX)
                .iter()
                .find(|r| r.primary_pid == pid)
                .ok_or("Process list changed")?;
            if key & 0x8000_0000 != 0 {
                reveal_process_file(row.primary_exe_path.as_deref().ok_or("File unavailable")?)?;
                return Ok("Opened Explorer".into());
            }
            mon.set_eco_mode(pid, !mon.eco_pid(pid), true)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::suite::productivity::focus_v2::{FocusPreset, FocusStudioController, FocusTag};
    #[test]
    fn focus_sleep_through_break_records_once() {
        let mut f = FocusStudioController::new();
        f.start_session(FocusPreset::Pomodoro25_5, FocusTag::Coding, 100, false);
        let rec = f.tick(2000).unwrap();
        assert_eq!(rec.ended_epoch_s, 1600);
        assert_eq!(f.phase, Phase::Completed);
        assert!(f.tick(2100).is_none());
        assert_eq!(f.analytics.records.len(), 1);
    }
}
