use super::*;
use ddcci::CircadianNightShift;

fn parse_schedule(input: &str) -> Result<CircadianNightShift, String> {
    let mut plan = CircadianNightShift {
        enabled: true,
        ..Default::default()
    };
    if input.trim().is_empty() {
        return Ok(plan);
    }
    let parts = input.split_whitespace().collect::<Vec<_>>();
    let [dusk, dawn, kelvin] = parts.as_slice() else {
        return Err("Enter evening, morning and kelvin, e.g. 19:30 07:00 3400".into());
    };
    let hour = |s: &str| -> Result<f32, String> {
        let (h, m) = s.split_once(':').ok_or("Use HH:MM")?;
        let h = h.parse::<u8>().map_err(|_| "Invalid hour")?;
        let m = m.parse::<u8>().map_err(|_| "Invalid minute")?;
        if h >= 24 || m >= 60 {
            return Err("Invalid local time".into());
        }
        Ok(f32::from(h) + f32::from(m) / 60.)
    };
    plan.sunset_hour = hour(dusk)?;
    plan.sunrise_hour = hour(dawn)?;
    if plan.sunrise_hour < 0.5
        || plan.sunset_hour > 23.5
        || plan.sunrise_hour + 1. > plan.sunset_hour
    {
        return Err("Allow 30 minutes around dawn and dusk, with dawn first".into());
    }
    plan.night_kelvin = kelvin
        .parse::<u16>()
        .ok()
        .filter(|k| (2700..6500).contains(k))
        .ok_or("Use 2700–6499 K")?;
    Ok(plan)
}

fn local_hour() -> f32 {
    let time = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    f32::from(time.wHour) + f32::from(time.wMinute) / 60.
}

fn describe(plan: &CircadianNightShift) -> String {
    let clock = |hour: f32| {
        let min = (hour * 60.).round() as u16;
        format!("{:02}:{:02}", min / 60, min % 60)
    };
    format!(
        "{}–{} · {} K",
        clock(plan.sunset_hour),
        clock(plan.sunrise_hour),
        plan.night_kelvin
    )
}

fn scan(app: &mut App) -> Feedback {
    start_job(app, F09MonitorStudio, || {
        Completed::Monitors(ddcci::probe_physical_monitors())
    })
}

pub(super) fn page(app: &mut App, opening: bool, input: &str) -> Menu {
    let error = if opening && !app.actions.devices.jobs.contains_key(&F09MonitorStudio) {
        scan(app).err()
    } else {
        None
    };
    let displays = &app.suite.hardware.monitors;
    let plan = displays.night_shift();
    let status = error
        .or_else(|| displays.gamma_error.clone())
        .unwrap_or_else(|| {
            if plan.enabled && plan.auto_schedule {
                format!(
                    "Scheduled · {} · target {} K",
                    describe(plan),
                    plan.current_kelvin
                )
            } else if plan.enabled {
                format!("Manual · {} K", plan.current_kelvin)
            } else {
                "Night Shift off · schedule uses local time".into()
            }
        });
    let mut menu = Menu::new(status, "Evening, morning, kelvin · 19:30 07:00 3400");
    let schedule = parse_schedule(input)
        .map(|p| format!("{} · 1 h fades · until exit", describe(&p)))
        .unwrap_or_else(|e| e);
    menu.confirm(
        Command::Schedule,
        "Schedule Night Shift on all displays",
        schedule,
    );
    menu.row(
        Command::Restore,
        "Stop and restore calibration",
        "Restore only ramps saved by Glint",
    );
    if app.actions.devices.jobs.contains_key(&F09MonitorStudio) {
        menu.page.summary = "Reading DDC/CI controls…".into();
        return menu;
    }
    menu.row(
        Command::Displays,
        "Rescan displays",
        format!(
            "{} connected · read hardware values",
            displays.monitors().len()
        ),
    );
    if displays
        .monitors()
        .iter()
        .filter(|m| m.ddcci_supported)
        .count()
        > 1
    {
        let link = displays.is_link_all_enabled();
        menu.row(
            Command::Link(!link),
            if link {
                "Unlink displays"
            } else {
                "Link brightness"
            },
            "Scale DDC/CI displays proportionally",
        );
    }
    for display in displays.monitors() {
        let id = &display.id;
        let name = format!("{} · {}", display.description, id);
        if !display.ddcci_supported {
            menu.row(
                Command::Settings("ms-settings:display"),
                name,
                "DDC/CI unavailable · open Windows Display",
            );
            continue;
        }
        for (level, kind, code) in [
            (Some(display.brightness), "Brightness", ddcci::VCP_LUMINANCE),
            (display.contrast, "Contrast", ddcci::VCP_CONTRAST),
        ] {
            let Some(level) = level else { continue };
            let status = displays
                .reports
                .get(&(id.clone(), code))
                .map(String::as_str)
                .unwrap_or("Read from monitor");
            for target in [level.saturating_sub(5), level.saturating_add(5).min(100)] {
                if target == level {
                    continue;
                }
                let cmd = if code == ddcci::VCP_LUMINANCE {
                    Command::Brightness(id.clone(), target)
                } else {
                    Command::Contrast(id.clone(), target)
                };
                menu.row(
                    cmd,
                    format!("{kind} {level}% → {target}% · {name}"),
                    format!("{id} · {status}"),
                );
            }
        }
        if let Some(current) = display.current_input {
            let status = displays
                .reports
                .get(&(id.clone(), ddcci::VCP_INPUT_SOURCE))
                .map(String::as_str)
                .unwrap_or("Signal may be lost");
            for input in MonitorInputSource::PRESETS
                .into_iter()
                .filter(|i| *i != current)
            {
                menu.confirm(
                    Command::Source(id.clone(), input),
                    format!("{} → {} · {name}", current.label(), input.label()),
                    format!("{id} · {status} · check cable first"),
                );
            }
        }
    }
    menu
}

pub(super) fn run(app: &mut App, cmd: Command, input: &str) -> Feedback {
    let displays = &mut app.suite.hardware.monitors;
    match cmd {
        Command::Displays => return scan(app),
        Command::Brightness(id, percent) => {
            let n = displays.set_brightness(&id, percent)?;
            return Ok(format!("Queued for {n} displays · awaiting readback"));
        }
        Command::Contrast(id, percent) => displays.set_contrast(&id, percent)?,
        Command::Source(id, source) => displays.set_input_source(&id, source.vcp_code())?,
        Command::Link(enabled) => {
            displays.set_link_all(enabled);
            return Ok("Brightness linking updated".into());
        }
        Command::Schedule => {
            displays.schedule(parse_schedule(input)?);
            app.actions.devices.last_schedule =
                Some(crate::suite::vaults::clipboard_vault::now_epoch_ms() / 60000);
            displays.tick_schedule(local_hour())?;
            return Ok("Schedule active until exit".into());
        }
        Command::Restore => {
            displays.restore_night_shift(true);
            if let Some(error) = &displays.gamma_error {
                return Err(error.clone());
            }
            return Ok("No pending calibration changes".into());
        }
        _ => return Err("Invalid monitor command".into()),
    }
    Ok("Queued · awaiting readback".into())
}

pub(super) fn tick(app: &mut App, now_ms: u64) {
    let open = active(app, F09MonitorStudio);
    let displays = &mut app.suite.hardware.monitors;
    if let Some(result) = displays.collect_results() {
        app.suite.bus.mark_dirty(DirtyFlags::DISPLAYS);
        if let Some(view) = app
            .s
            .suite_ui
            .detail
            .as_mut()
            .filter(|view| view.id == F09MonitorStudio)
        {
            view.error = result.is_err();
            view.message = result.unwrap_or_else(|e| e);
            app.actions.refresh = true;
        }
    }
    let resumed = displays.resumed();
    let plan = displays.night_shift();
    if resumed && plan.enabled && !plan.auto_schedule {
        let _ = displays.set_night_shift_kelvin(plan.current_kelvin, true);
        app.actions.refresh |= open;
        return;
    }
    let minute = now_ms / 60000;
    if plan.enabled
        && plan.auto_schedule
        && (resumed || app.actions.devices.last_schedule != Some(minute))
    {
        app.actions.devices.last_schedule = Some(minute);
        let _ = displays.tick_schedule(local_hour());
        app.actions.refresh |= open;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn schedule_wraps_midnight_and_rejects_invalid_input() {
        let plan = parse_schedule("20:00 06:30 3200").unwrap();
        assert_eq!(plan.kelvin_at_hour(0.), 3200);
        assert_eq!(plan.kelvin_at_hour(13.), 6500);
        assert_eq!(plan.kelvin_at_hour(20.), 4850);
        assert_eq!(describe(&plan), "20:00–06:30 · 3200 K");
        for bad in [
            "24:00 07:00 3400",
            "19:60 07:00 3400",
            "06:00 20:00 2700",
            "19:30 06:30 1100",
        ] {
            assert!(parse_schedule(bad).is_err());
        }
    }
}
