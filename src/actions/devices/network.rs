use super::*;
use network_vpn::{AdapterKind, NetworkAdapterInfo};

fn servers(values: &[Ipv4Addr]) -> String {
    if values.is_empty() {
        return "Automatic".into();
    }
    values
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

fn dns_menu(app: &App, adapter: &NetworkAdapterInfo) -> Menu {
    let mut menu = Menu::new(format!("{} · IPv4 DNS", adapter.friendly_name), "");
    menu.row(
        Command::Back,
        "‹ All adapters and VPNs",
        "Return to network overview",
    );
    let id = &adapter.adapter_id;
    match network_vpn::read_dns(id) {
        Ok(expected) => {
            menu.page.summary = format!("{} · {}", adapter.friendly_name, servers(&expected));
            if let Some(old) = app.actions.devices.dns_originals.get(id) {
                menu.confirm(
                    Command::Dns {
                        adapter: id.clone(),
                        expected: expected.clone(),
                        preset: None,
                    },
                    format!("Restore · {}", servers(old)),
                    "Use the configuration from before this session’s first change",
                );
            }
            for preset in DnsPreset::ALL {
                let dns = preset.ipv4_servers();
                let label = if dns.is_empty() {
                    "Automatic IPv4 DNS"
                } else {
                    preset.label()
                };
                menu.confirm(
                    Command::Dns {
                        adapter: id.clone(),
                        expected: expected.clone(),
                        preset: Some(preset),
                    },
                    format!("{label} · {}", adapter.friendly_name),
                    format!("{} · Requires admin · IPv6 unchanged", dns.join(", ")),
                );
            }
        }
        Err(err) => menu.page.summary = err,
    }
    menu.row(
        Command::Settings("ms-settings:network-advancedsettings"),
        "Windows adapter settings",
        "Manage DNS and permissions",
    );
    menu
}

pub(super) fn page(app: &mut App) -> Menu {
    if app
        .actions
        .devices
        .jobs
        .contains_key(&F32NetworkVpnSwitcher)
    {
        return Menu::new("Waiting for Windows RAS to confirm the connection…", "");
    }
    let network = &mut app.suite.hardware.network;
    network.refresh_live(false, false);
    if let Some(id) = &app.actions.devices.adapter {
        if let Some(adapter) = network
            .adapters()
            .iter()
            .find(|a| a.adapter_id == *id)
            .cloned()
        {
            return dns_menu(app, &adapter);
        }
        app.actions.devices.adapter = None;
    }
    let mut menu = Menu::new("Windows RAS profiles and active network adapters", "");
    if let Some(error) = &network.ras_error {
        menu.page.summary = error.clone();
    }
    for vpn in network
        .vpns()
        .iter()
        .filter(|vpn| vpn.kind == network_vpn::VpnKind::WindowsRas)
    {
        let title = format!(
            "{} · {}",
            if vpn.connected {
                "Disconnect"
            } else {
                "Connect"
            },
            vpn.name
        );
        let detail = if vpn.connected {
            "Windows RAS · network access may change"
        } else {
            "Windows handles sign-in and connection prompts"
        };
        menu.confirm(Command::Vpn(vpn.clone()), title, detail);
    }
    menu.row(
        Command::Settings("ms-settings:network-vpn"),
        "Windows VPN settings",
        "Create a profile or sign in",
    );
    for adapter in network.adapters() {
        let name = format!(
            "{} · {}",
            adapter.friendly_name,
            adapter.primary_ipv4().unwrap_or("No IPv4 address")
        );
        let detail = format!(
            "{} · DNS {}",
            adapter.formatted_speed(),
            adapter.dns_servers.join(", ")
        );
        if matches!(adapter.kind, AdapterKind::Ethernet | AdapterKind::Wifi)
            && adapter.primary_ipv4().is_some()
        {
            menu.row(
                Command::Adapter(adapter.adapter_id.clone()),
                format!("Edit DNS · {name}"),
                detail,
            );
        } else {
            menu.row(
                Command::Settings("ms-settings:network-advancedsettings"),
                name,
                detail,
            );
        }
    }
    menu.row(
        Command::Settings("ms-settings:network-status"),
        "Windows Network settings",
        "Review connectivity and adapter state",
    );
    menu
}

pub(super) fn run(app: &mut App, cmd: Command) -> Feedback {
    match cmd {
        Command::Vpn(vpn) => start_job(app, F32NetworkVpnSwitcher, move || {
            Completed::Message(network_vpn::change_ras(&vpn))
        }),
        Command::Adapter(id) => {
            app.actions.devices.adapter = Some(id);
            Ok("Restore is available until Glint exits".into())
        }
        Command::Dns {
            adapter,
            expected,
            preset,
        } => {
            let history = &mut app.actions.devices.dns_originals;
            let desired = if let Some(p) = preset {
                p.ipv4_servers()
                    .iter()
                    .map(|v| v.parse::<Ipv4Addr>().map_err(|_| "Invalid DNS preset"))
                    .collect::<Result<Vec<_>, _>>()?
            } else {
                history
                    .get(&adapter)
                    .cloned()
                    .ok_or("No previous DNS settings")?
            };
            if expected == desired {
                return Ok("Already configured".into());
            }
            history
                .entry(adapter.clone())
                .or_insert_with(|| expected.clone());
            network_vpn::change_dns(&adapter, &expected, &desired)?;
            if preset.is_none() {
                history.remove(&adapter);
            }
            Ok(format!("IPv4 DNS confirmed · {}", servers(&desired)))
        }
        _ => Err("Unknown network action".into()),
    }
}
