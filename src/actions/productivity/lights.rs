use super::*;
use crate::suite::{
    productivity::smart_home::{SmartAdapterKind, SmartDevice, SmartDeviceKind},
    widgets_v2::engine_v2::write_atomic_bytes,
    ActionOutcome, SuiteAction,
};
#[derive(Default)]
pub(super) struct Lights {
    selected: Option<String>,
}

fn file() -> PathBuf {
    shell::data_file("local-lights.json")
}
fn device(input: &str, kind: SmartAdapterKind) -> Result<SmartDevice, String> {
    let (addr, label) = input.split_once(' ').unwrap_or((input, ""));
    let ip = addr
        .parse::<std::net::Ipv4Addr>()
        .map_err(|_| "Enter a private IPv4 address and a name")?;
    if !ip.is_private() || matches!(ip.octets()[3], 0 | 255) {
        return Err("Use an individual private LAN address".into());
    }
    let (prefix, port) = match kind {
        SmartAdapterKind::Wled => ("wled", 80),
        SmartAdapterKind::GoveeLan => ("govee", 4003),
        _ => return Err("Unsupported device".into()),
    };
    Ok(SmartDevice {
        id: format!("{prefix}-{ip}"),
        name: if label.trim().is_empty() {
            format!("{prefix} {ip}")
        } else {
            label.trim().chars().take(45).collect()
        },
        adapter: kind,
        kind: SmartDeviceKind::BiasStrip,
        host: ip.to_string(),
        port,
        external_id: format!("{prefix}-{ip}"),
        is_on: false,
        brightness_pct: 0,
        rgb: None,
        kelvin: None,
    })
}
pub(super) fn load(app: &mut App) -> Result<(), String> {
    let file = file();
    let home = &mut app.suite.productivity.smart_home;
    home.enabled = app.suite.config.is_enabled(F46SmartHomeControls);
    if !file.exists() {
        return Ok(());
    }
    let saved: Vec<SmartDevice> = serde_json::from_str(&read_text(&file, 65536)?).map_err(error)?;
    if saved.len() > 16 {
        return Err("Too many lights".into());
    }
    let mut next = home.clone();
    for row in saved {
        let validated = device(&format!("{} {}", row.host, row.name), row.adapter)?;
        next.upsert_device(validated).map_err(error)?;
    }
    *home = next;
    Ok(())
}
pub(super) fn page(app: &App) -> Page {
    let prod = &app.suite.productivity;
    let lights = prod.smart_home.devices();
    let summary = prod.light_error.clone().unwrap_or_else(|| {
        format!(
            "{} local lights · {}",
            lights.len(),
            if prod.lights_busy() {
                "Sending…"
            } else {
                "Workspace scenes enabled"
            }
        )
    });
    let mut p = Page::new(
        summary,
        "Private IP and name · or a light command like #89BFFF 40%",
    );
    if let Some(d) = lights
        .iter()
        .find(|d| Some(&d.id) == app.actions.productivity.light.selected.as_ref())
    {
        p.row(1, "All lights", &d.name);
        let result = prod
            .light_results
            .get(&d.id)
            .map_or(&*d.host, String::as_str);
        for (k, s) in [
            (2, "Turn on"),
            (3, "Turn off"),
            (4, "Send custom color or brightness"),
        ] {
            p.row(k, s, result)
        }
        p.confirm(5, "Forget light", "Remove from all workspace scenes");
    } else {
        for (i, d) in lights.iter().enumerate() {
            p.row(
                100 + i as u32,
                &d.name,
                format!(
                    "{} · {}",
                    d.adapter.label(),
                    prod.light_results.get(&d.id).unwrap_or(&d.host)
                ),
            )
        }
        p.confirm(
            6,
            "Add WLED · LAN",
            "Include this strip in Gaming, Focus and Cozy scenes",
        );
        p.confirm(
            7,
            "Add Govee · LAN",
            "Enable LAN control first · includes workspace scenes",
        );
        if !lights.is_empty() {
            for (key, name, detail) in [
                (8, "Gaming", "Indigo · 40%"),
                (9, "Focus", "Neutral white · 75%"),
                (10, "Cozy", "Warm white · 35%"),
            ] {
                p.confirm(key, format!("Apply {name} to all strips"), detail);
            }
        }
    }
    p
}
pub(super) fn run(app: &mut App, key: u32, input: &str) -> Reply {
    let state = &mut app.actions.productivity.light;
    let prod = &mut app.suite.productivity;
    let home = &mut prod.smart_home;
    if !home.enabled {
        return Err("Enable local lighting first".into());
    }
    let (entity, command) = match key {
        1 => {
            state.selected = None;
            return Ok("All lights".into());
        }
        2..=4 => (
            state.selected.clone().ok_or("Select a light")?,
            match key {
                2 => "on",
                3 => "off",
                _ => input,
            },
        ),
        5..=7 => {
            let mut next = home.clone();
            if key == 5 {
                next.remove_device(state.selected.as_deref().ok_or("Select a light")?);
            } else {
                if home.devices().len() >= 16 {
                    return Err("Remove another light first".into());
                }
                let kind = if key == 6 {
                    SmartAdapterKind::Wled
                } else {
                    SmartAdapterKind::GoveeLan
                };
                next.upsert_device(device(input, kind)?).map_err(error)?;
            }
            write_atomic_bytes(&file(), &serde_json::to_vec(next.devices()).map_err(error)?)
                .map_err(error)?;
            *home = next;
            state.selected = None;
            return Ok("Saved local lights".into());
        }
        8..=10 => (
            "profile".to_string(),
            ["Gaming", "Focus", "Cozy"][(key - 8) as usize],
        ),
        k if k >= 100 => {
            let light = home
                .devices()
                .get((k - 100) as usize)
                .ok_or("Light unavailable")?;
            state.selected = Some(light.id.clone());
            return Ok(light.name.clone());
        }
        _ => return Err("Select a light or a scene".into()),
    };
    match app.suite.dispatch(&SuiteAction::SmartHomeCommand {
        entity,
        command: command.into(),
    }) {
        ActionOutcome::Handled { message, .. } => Ok(message),
        ActionOutcome::Rejected { reason, .. } => Err(reason),
        _ => Err("Lighting unavailable".into()),
    }
}
pub(super) fn tick(app: &mut App) {
    if app.suite.productivity.poll_lights() {
        app.actions.refresh = true;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lan_only_individual_addresses() {
        for ip in [
            "8.8.8.8",
            "127.0.0.1",
            "192.168.1.255",
            "test.com",
            "169.254.169.254",
        ] {
            assert!(device(ip, SmartAdapterKind::Wled).is_err())
        }
        let row = device("10.0.0.27 Desk Light", SmartAdapterKind::GoveeLan).unwrap();
        assert_eq!(row.name, "Desk Light");
        assert_eq!(row.port, 4003);
    }
}
