use super::*;
use tray_hub::BatterySource;

pub(super) fn scan(app: &mut App, gatt: bool, overflow: bool) -> Feedback {
    app.actions.devices.last_scan = crate::suite::vaults::clipboard_vault::now_epoch_ms();
    start_job(app, F13SystemTrayHub, move || {
        if overflow {
            if let Err(e) = tray_hub::toggle_overflow() {
                return Completed::Message(Err(e));
            }
            std::thread::sleep(std::time::Duration::from_millis(350));
        }
        let icons = tray_hub::enumerate_system_tray_icons();
        let batteries = tray_hub::merge_peripheral_batteries(
            tray_hub::probe_pnp_bluetooth_batteries(),
            tray_hub::probe_xinput_gamepads(),
            if gatt {
                tray_hub::probe_gatt_batteries()
            } else {
                Vec::new()
            },
        );
        Completed::Tray(icons, batteries)
    })
}

fn battery_label(device: &PeripheralBattery) -> String {
    if device.source == BatterySource::XInputGamepad {
        return if device.charging {
            "Wired".into()
        } else {
            match device.percent {
                0..=5 => "Empty",
                6..=14 => "Low",
                15..=60 => "Medium",
                _ => "Full",
            }
            .into()
        };
    }
    format!(
        "{}%{}",
        device.percent,
        if device.charging {
            " · Charging"
        } else if device.low_battery {
            " · Low"
        } else {
            ""
        }
    )
}

pub(super) fn page(app: &mut App, opening: bool) -> Menu {
    let mut status = None;
    if opening && !app.actions.devices.jobs.contains_key(&F13SystemTrayHub) {
        status = scan(app, false, false).err();
    }
    let tray = &app.suite.hardware.tray;
    let scanning = app.actions.devices.jobs.contains_key(&F13SystemTrayHub);
    let mut menu = Menu::new(
        status.unwrap_or_else(|| {
            if scanning {
                "Reading Windows tray and batteries…".into()
            } else {
                format!(
                    "{} tray icons · {} battery sources",
                    tray.icons().len(),
                    tray.batteries().len()
                )
            }
        }),
        "",
    );
    if !scanning {
        menu.row(
            Command::Overflow,
            "Toggle hidden tray icons",
            "Ask Explorer to show or hide overflow, then rescan",
        );
        menu.row(
            Command::ScanTray(false),
            "Refresh icons and batteries",
            "Bluetooth device properties and gamepads",
        );
        menu.row(
            Command::ScanTray(true),
            "Read connected Bluetooth LE batteries",
            "Also query the GATT Battery Service",
        );
    }
    for device in tray.batteries() {
        menu.row(
            Command::Settings("ms-settings:bluetooth"),
            format!("{} · {}", battery_label(device), device.name),
            format!("{} · Bluetooth settings", device.detail),
        );
    }
    let icons = tray.partitioned_icons();
    for icon in icons.pinned.into_iter().chain(icons.overflow) {
        let name = icon.name.lines().next().unwrap_or(&icon.name);
        menu.row(
            Command::Icon(icon.clone(), TrayClickKind::Left),
            format!("Open · {name}"),
            format!("{:?} · Windows tray", icon.container),
        );
        menu.row(
            Command::Icon(icon.clone(), TrayClickKind::Right),
            format!("Menu · {name}"),
            "Request the app’s context menu",
        );
    }
    menu.row(
        Command::Settings("ms-settings:taskbar"),
        "Windows taskbar settings",
        "Choose which icons appear in the tray",
    );
    menu
}

pub(super) fn run(app: &mut App, cmd: Command) -> Feedback {
    match cmd {
        Command::ScanTray(gatt) => scan(app, gatt, false),
        Command::Overflow => scan(app, false, true),
        Command::Icon(icon, kind) => start_job(app, F13SystemTrayHub, move || {
            Completed::Message(
                tray_hub::dispatch_tray_click(&icon, kind)
                    .map(|_| "Explorer accepted the tray request".into()),
            )
        }),
        _ => Err("Unknown tray action".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn xinput_levels_are_not_presented_as_measured_percentages() {
        let mut pad = PeripheralBattery::new(
            "pad",
            "Gamepad",
            60,
            false,
            BatterySource::XInputGamepad,
            "",
        );
        assert_eq!(battery_label(&pad), "Medium");
        pad.charging = true;
        assert_eq!(battery_label(&pad), "Wired");
    }
}
