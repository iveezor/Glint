//! Feature #32: Unified Network, VPN & Tailscale/WireGuard Switcher + DNS Toggle.
//!
//! Pure native Rust + Win32 implementation:
//! - Real Win32 `GetAdaptersAddresses` enumerating active interfaces, link speed (bps + formatted
//!   `Gbps`/`Mbps`), local IPv4/IPv6 addresses, DNS servers, and gateway presence.
//! - Native Windows RAS VPN enumeration (`RasEnumEntriesW`, `RasEnumConnectionsW`) plus safe
//!   `RasDialDlgW` / `RasHangUpW` dial/hangup wrappers and WireGuard tunnel adapter detection.
//! - Local Tailscale CLI/status JSON parser (`BackendState`, self IPs, connected state, available
//!   and active exit nodes).
//! - Live TCP RTT latency probe (`ms`).
//! - Adapter-specific IPv4 DNS presets (`Auto`, `Cloudflare 1.1.1.1`, `Quad9 9.9.9.9`,
//!   `AdGuard 94.140.14.14`) with validated argument building and active-preset detection.

use crate::{
    paint::{b, Box2},
    theme_studio::ResponsiveMetrics,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    mem::size_of,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream},
    os::windows::process::CommandExt,
    process::Command,
    time::{Duration, Instant},
};
use windows::{
    core::{GUID, HSTRING, PCWSTR, PWSTR},
    Win32::{
        Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS},
        NetworkManagement::{
            IpHelper::{
                FreeInterfaceDnsSettings, GetAdaptersAddresses, GetInterfaceDnsSettings,
                SetInterfaceDnsSettings, DNS_INTERFACE_SETTINGS, DNS_INTERFACE_SETTINGS_VERSION1,
                DNS_SETTING_NAMESERVER, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_INCLUDE_PREFIX,
                IP_ADAPTER_ADDRESSES_LH,
            },
            Ndis::IfOperStatusUp,
            Rras::{
                RASCS_Connected, RASET_Vpn, RasDialDlgW, RasEnumConnectionsW, RasEnumEntriesW,
                RasGetConnectStatusW, RasGetEntryPropertiesW, RasHangUpW, HRASCONN, RASCONNSTATUSW,
                RASCONNW, RASDIALDLG, RASENTRYNAMEW, RASENTRYW,
            },
        },
        Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR, SOCKADDR_IN, SOCKADDR_IN6},
    },
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const ERROR_RAS_BUFFER_TOO_SMALL: u32 = 603;
const IF_TYPE_ETHERNET_CSMACD: u32 = 6;
const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
const IF_TYPE_PROP_VIRTUAL: u32 = 53;
const IF_TYPE_IEEE80211: u32 = 71;
const IF_TYPE_TUNNEL: u32 = 131;

/// High-level network adapter classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdapterKind {
    Wifi,
    Ethernet,
    WireGuard,
    Tailscale,
    VpnTunnel,
    Other,
}

/// Active network interface telemetry from Win32 `GetAdaptersAddresses`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkAdapterInfo {
    pub adapter_id: String,
    pub friendly_name: String,
    pub description: String,
    pub kind: AdapterKind,
    pub up: bool,
    pub tx_link_bps: u64,
    pub rx_link_bps: u64,
    pub ipv4_addrs: Vec<String>,
    pub ipv6_addrs: Vec<String>,
    pub dns_servers: Vec<String>,
    pub has_gateway: bool,
}

impl NetworkAdapterInfo {
    pub fn primary_ipv4(&self) -> Option<&str> {
        self.ipv4_addrs.first().map(String::as_str)
    }

    pub fn formatted_speed(&self) -> String {
        format_link_speed(self.tx_link_bps.max(self.rx_link_bps))
    }
}

/// Formats link speed in bits/sec into compact human-readable form (`1.2 Gbps`, `100 Mbps`, etc.).
pub fn format_link_speed(bps: u64) -> String {
    if bps == 0 || bps == u64::MAX {
        return "—".into();
    }
    if bps >= 1_000_000_000 {
        let gbps = bps as f64 / 1_000_000_000.0;
        if (gbps - gbps.round()).abs() < 0.05 {
            format!("{} Gbps", gbps.round() as u64)
        } else {
            format!("{gbps:.1} Gbps")
        }
    } else if bps >= 1_000_000 {
        format!("{} Mbps", (bps as f64 / 1_000_000.0).round() as u64)
    } else if bps >= 1_000 {
        format!("{} Kbps", bps / 1_000)
    } else {
        format!("{bps} bps")
    }
}

/// VPN transport provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VpnKind {
    WindowsRas,
    WireGuard,
    Tailscale,
}

/// Discovered VPN profile or tunnel entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VpnProfile {
    pub name: String,
    pub kind: VpnKind,
    pub connected: bool,
    pub device_name: String,
    pub ras_handle: isize,
}

/// Tailscale exit node entry parsed from `tailscale status --json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailscaleExitNode {
    pub id: String,
    pub host_name: String,
    pub dns_name: String,
    pub tailscale_ip: Option<String>,
    pub country: Option<String>,
    pub city: Option<String>,
    pub online: bool,
    pub active: bool,
}

/// Parsed Tailscale daemon state.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailscaleStatus {
    pub installed: bool,
    pub backend_state: String,
    pub connected: bool,
    pub self_host_name: String,
    pub self_ips: Vec<String>,
    pub active_exit_node_id: Option<String>,
    pub exit_nodes: Vec<TailscaleExitNode>,
}

/// 1-click Privacy DNS presets (#32).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DnsPreset {
    #[default]
    Auto,
    Cloudflare,
    Quad9,
    AdGuard,
}

impl DnsPreset {
    pub const ALL: [Self; 4] = [Self::Auto, Self::Cloudflare, Self::Quad9, Self::AdGuard];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Cloudflare => "cloudflare",
            Self::Quad9 => "quad9",
            Self::AdGuard => "adguard",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (ISP)",
            Self::Cloudflare => "Cloudflare 1.1.1.1",
            Self::Quad9 => "Quad9 9.9.9.9",
            Self::AdGuard => "AdGuard Ad-Block",
        }
    }

    pub const fn ipv4_servers(self) -> &'static [&'static str] {
        match self {
            Self::Auto => &[],
            Self::Cloudflare => &["1.1.1.1", "1.0.0.1"],
            Self::Quad9 => &["9.9.9.9", "149.112.112.112"],
            Self::AdGuard => &["94.140.14.14", "94.140.15.15"],
        }
    }

    pub const fn doh_template(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::Cloudflare => Some("https://cloudflare-dns.com/dns-query"),
            Self::Quad9 => Some("https://dns.quad9.net/dns-query"),
            Self::AdGuard => Some("https://dns.adguard-dns.com/dns-query"),
        }
    }

    pub fn from_name(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" | "dhcp" | "isp" | "default" => Some(Self::Auto),
            "cloudflare" | "1.1.1.1" | "cf" => Some(Self::Cloudflare),
            "quad9" | "9.9.9.9" => Some(Self::Quad9),
            "adguard" | "94.140.14.14" | "adblock" => Some(Self::AdGuard),
            _ => None,
        }
    }

    /// Infers the active DNS preset from an adapter's configured DNS IP list.
    pub fn detect_from_servers(servers: &[String]) -> Self {
        for srv in servers {
            let s = srv.trim();
            if s == "1.1.1.1" || s == "1.0.0.1" || s == "2606:4700:4700::1111" {
                return Self::Cloudflare;
            }
            if s == "9.9.9.9" || s == "149.112.112.112" || s == "2620:fe::fe" {
                return Self::Quad9;
            }
            if s == "94.140.14.14" || s == "94.140.15.15" || s == "2a10:50c0::ad1:ff" {
                return Self::AdGuard;
            }
        }
        Self::Auto
    }
}

// ============================================================================
// Win32 `GetAdaptersAddresses` Enumeration
// ============================================================================

fn classify_adapter(if_type: u32, friendly: &str, desc: &str) -> AdapterKind {
    let lower = format!(
        "{} {}",
        friendly.to_ascii_lowercase(),
        desc.to_ascii_lowercase()
    );
    if lower.contains("tailscale") {
        AdapterKind::Tailscale
    } else if lower.contains("wireguard") || lower.contains("wg-quick") {
        AdapterKind::WireGuard
    } else if lower.contains("vpn")
        || lower.contains("wintun")
        || lower.contains("tap-windows")
        || lower.contains("openvpn")
        || if_type == IF_TYPE_TUNNEL
        || if_type == IF_TYPE_PROP_VIRTUAL
    {
        AdapterKind::VpnTunnel
    } else if if_type == IF_TYPE_IEEE80211 || lower.contains("wi-fi") || lower.contains("wireless")
    {
        AdapterKind::Wifi
    } else if if_type == IF_TYPE_ETHERNET_CSMACD || lower.contains("ethernet") {
        AdapterKind::Ethernet
    } else {
        AdapterKind::Other
    }
}

unsafe fn sockaddr_to_ip(sa: *const SOCKADDR) -> Option<IpAddr> {
    if sa.is_null() {
        return None;
    }
    let family = (*sa).sa_family;
    if family == AF_INET {
        let sin = &*(sa as *const SOCKADDR_IN);
        let octets = sin.sin_addr.S_un.S_addr.to_ne_bytes();
        Some(IpAddr::V4(Ipv4Addr::from(octets)))
    } else if family == AF_INET6 {
        let sin6 = &*(sa as *const SOCKADDR_IN6);
        let bytes = sin6.sin6_addr.u.Byte;
        Some(IpAddr::V6(Ipv6Addr::from(bytes)))
    } else {
        None
    }
}

unsafe fn pwstr_to_string(p: windows::core::PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    p.to_string().unwrap_or_default()
}

/// Enumerates live Windows network adapters via Win32 `GetAdaptersAddresses` (read-only).
pub fn probe_network_adapters(include_down: bool) -> Vec<NetworkAdapterInfo> {
    let flags = GAA_FLAG_INCLUDE_PREFIX | GAA_FLAG_INCLUDE_GATEWAYS;
    let mut buf_len = 16_384u32;
    let mut buffer = vec![0u64; (buf_len as usize).div_ceil(8)];

    for attempt in 0..4 {
        let rc = unsafe {
            GetAdaptersAddresses(
                u32::from(AF_UNSPEC.0),
                flags,
                None,
                Some(buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>()),
                &mut buf_len,
            )
        };
        if rc == ERROR_SUCCESS.0 {
            break;
        }
        if rc == ERROR_BUFFER_OVERFLOW.0 && attempt < 3 {
            buffer.resize((buf_len as usize).div_ceil(8), 0);
            continue;
        }
        return Vec::new();
    }

    let mut out = Vec::new();
    unsafe {
        let mut cur = buffer.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        while !cur.is_null() {
            let a = &*cur;
            cur = a.Next;

            if a.IfType == IF_TYPE_SOFTWARE_LOOPBACK {
                continue;
            }
            let up = a.OperStatus == IfOperStatusUp;
            if !include_down && !up {
                continue;
            }
            let friendly_name = pwstr_to_string(a.FriendlyName);
            let description = pwstr_to_string(a.Description);
            let adapter_id = if a.AdapterName.is_null() {
                friendly_name.clone()
            } else {
                a.AdapterName
                    .to_string()
                    .unwrap_or_else(|_| friendly_name.clone())
            };
            let kind = classify_adapter(a.IfType, &friendly_name, &description);

            let mut ipv4_addrs = Vec::new();
            let mut ipv6_addrs = Vec::new();
            let mut uni = a.FirstUnicastAddress;
            while !uni.is_null() {
                let u = &*uni;
                if let Some(ip) = sockaddr_to_ip(u.Address.lpSockaddr) {
                    match ip {
                        IpAddr::V4(v4) if !v4.is_link_local() => ipv4_addrs.push(v4.to_string()),
                        IpAddr::V4(v4) if ipv4_addrs.is_empty() => ipv4_addrs.push(v4.to_string()),
                        IpAddr::V6(v6) => ipv6_addrs.push(v6.to_string()),
                        _ => {}
                    }
                }
                uni = u.Next;
            }

            let mut dns_servers = Vec::new();
            let mut dns = a.FirstDnsServerAddress;
            while !dns.is_null() {
                let d = &*dns;
                if let Some(ip) = sockaddr_to_ip(d.Address.lpSockaddr) {
                    dns_servers.push(ip.to_string());
                }
                dns = d.Next;
            }

            out.push(NetworkAdapterInfo {
                adapter_id,
                friendly_name,
                description,
                kind,
                up,
                tx_link_bps: a.TransmitLinkSpeed,
                rx_link_bps: a.ReceiveLinkSpeed,
                ipv4_addrs,
                ipv6_addrs,
                dns_servers,
                has_gateway: !a.FirstGatewayAddress.is_null(),
            });
        }
    }

    out.sort_by(|a, b| {
        b.has_gateway
            .cmp(&a.has_gateway)
            .then_with(|| b.up.cmp(&a.up))
            .then_with(|| b.tx_link_bps.cmp(&a.tx_link_bps))
            .then_with(|| a.friendly_name.cmp(&b.friendly_name))
    });
    out
}

// ============================================================================
// Native Windows RAS VPN (`RasEnumEntriesW`, `RasEnumConnectionsW`, Dial/HangUp)
// ============================================================================

fn wide_buf_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len]).trim().to_owned()
}

fn enumerate_active_ras_connections() -> Result<Vec<(String, HRASCONN, String)>, String> {
    let mut capacity = 4usize;
    for _ in 0..4 {
        let mut conns = vec![
            RASCONNW {
                dwSize: size_of::<RASCONNW>() as u32,
                ..Default::default()
            };
            capacity
        ];
        let mut cb = (conns.len() * size_of::<RASCONNW>()) as u32;
        let mut count = 0u32;
        let rc = unsafe { RasEnumConnectionsW(Some(conns.as_mut_ptr()), &mut cb, &mut count) };
        if rc == 0 {
            return Ok(conns
                .into_iter()
                .take(count as usize)
                .filter(|c| wide_buf_to_string(&c.szDeviceType).eq_ignore_ascii_case("vpn"))
                .map(|c| {
                    (
                        wide_buf_to_string(&c.szEntryName),
                        c.hrasconn,
                        wide_buf_to_string(&c.szDeviceName),
                    )
                })
                .filter(|(name, _, _)| !name.is_empty())
                .collect());
        }
        if rc == ERROR_RAS_BUFFER_TOO_SMALL {
            capacity = ((cb as usize) / size_of::<RASCONNW>()).max(capacity * 2) + 1;
            continue;
        }
        return Err(format!("Cannot list active RAS connections ({rc})"));
    }
    Err("RAS connections changed during refresh".into())
}

/// Enumerates configured Windows RAS VPN profiles + active connection state (read-only).
pub fn probe_ras_vpns() -> Vec<VpnProfile> {
    checked_ras_profiles().unwrap_or_default()
}

// The RAS phonebook can also contain metered dial-up entries. Only allow
// Windows VPN entries, and fail closed for unreadable or ambiguous names.
fn is_vpn_entry(name: &str) -> bool {
    let entry = HSTRING::from(name);
    let mut bytes = size_of::<RASENTRYW>() as u32;
    for _ in 0..2 {
        let mut info =
            vec![RASENTRYW::default(); (bytes as usize).div_ceil(size_of::<RASENTRYW>())];
        info[0].dwSize = size_of::<RASENTRYW>() as u32;
        let rc = unsafe {
            RasGetEntryPropertiesW(
                PCWSTR::null(),
                &entry,
                Some(info.as_mut_ptr()),
                &mut bytes,
                None,
                None,
            )
        };
        if rc == 0 {
            return info[0].dwType == RASET_Vpn;
        }
        if rc != ERROR_RAS_BUFFER_TOO_SMALL || !(1..=1048576).contains(&bytes) {
            break;
        }
    }
    false
}

pub(crate) fn checked_ras_profiles() -> Result<Vec<VpnProfile>, String> {
    let active = enumerate_active_ras_connections()?;
    let mut complete = false;
    let mut entries_out = Vec::new();
    let mut capacity = 8usize;

    for _ in 0..4 {
        let mut entries = vec![
            RASENTRYNAMEW {
                dwSize: size_of::<RASENTRYNAMEW>() as u32,
                ..Default::default()
            };
            capacity
        ];
        let mut cb = (entries.len() * size_of::<RASENTRYNAMEW>()) as u32;
        let mut count = 0u32;
        let rc = unsafe {
            RasEnumEntriesW(
                PCWSTR::null(),
                PCWSTR::null(),
                Some(entries.as_mut_ptr()),
                &mut cb,
                &mut count,
            )
        };
        if rc == 0 {
            complete = true;
            for e in entries.into_iter().take(count as usize) {
                let name = wide_buf_to_string(&e.szEntryName);
                if name.is_empty() || !is_vpn_entry(&name) {
                    continue;
                }
                let matched = active
                    .iter()
                    .find(|(n, _, _)| n.eq_ignore_ascii_case(&name));
                entries_out.push(VpnProfile {
                    name,
                    kind: VpnKind::WindowsRas,
                    connected: matched.is_some(),
                    device_name: matched.map(|m| m.2.clone()).unwrap_or_default(),
                    ras_handle: matched.map_or(0, |m| m.1 .0 as isize),
                });
            }
            break;
        }
        if rc == ERROR_RAS_BUFFER_TOO_SMALL {
            capacity = ((cb as usize) / size_of::<RASENTRYNAMEW>()).max(capacity * 2) + 1;
            continue;
        }
        break;
    }

    if !complete {
        return Err("Cannot read Windows RAS phonebook".into());
    }
    // Include any active RAS connections not listed in the default phonebook.
    for (name, handle, dev) in active {
        if !entries_out
            .iter()
            .any(|p| p.name.eq_ignore_ascii_case(&name))
        {
            entries_out.push(VpnProfile {
                name,
                kind: VpnKind::WindowsRas,
                connected: true,
                device_name: dev,
                ras_handle: handle.0 as isize,
            });
        }
    }
    Ok(entries_out)
}

fn same_profile(selected: &VpnProfile, live: &[VpnProfile]) -> bool {
    let mut matches = live
        .iter()
        .filter(|p| p.name.eq_ignore_ascii_case(&selected.name));
    selected.kind == VpnKind::WindowsRas
        && matches.next() == Some(selected)
        && matches.next().is_none()
}

pub(crate) fn change_ras(selected: &VpnProfile) -> Result<String, String> {
    if !same_profile(selected, &checked_ras_profiles()?) || selected.name.trim() != selected.name {
        return Err("RAS profile changed or ambiguous. Refresh first.".into());
    }
    let name = &selected.name;
    if selected.connected {
        let handle = HRASCONN(selected.ras_handle as *mut _);
        let rc = unsafe { RasHangUpW(handle) };
        if rc != 0 {
            return Err(format!("RAS disconnect failed ({rc})"));
        }
        for _ in 0..30 {
            if !enumerate_active_ras_connections()?
                .iter()
                .any(|(n, _, _)| n.eq_ignore_ascii_case(name))
            {
                return Ok(format!("Disconnected {name}"));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        return Err("Disconnect pending or unconfirmed. Refresh to check.".into());
    }
    // Let Windows handle stored credentials, MFA, errors and cancellation.
    // Neither passwords nor connection tokens need to pass through Glint.
    let mut dialog = RASDIALDLG {
        dwSize: size_of::<RASDIALDLG>() as u32,
        ..Default::default()
    };
    if !unsafe {
        RasDialDlgW(
            PCWSTR::null(),
            &HSTRING::from(name.as_str()),
            PCWSTR::null(),
            &mut dialog,
        )
    }
    .as_bool()
    {
        let code = dialog.dwError;
        return Err(if code == 0 {
            "VPN connection cancelled".into()
        } else {
            format!("VPN connection failed (RAS {code})")
        });
    }
    let (_, handle, _) = enumerate_active_ras_connections()?
        .into_iter()
        .find(|(n, _, _)| n.eq_ignore_ascii_case(name))
        .ok_or("Connection unconfirmed. Check Windows VPN.")?;
    let mut status = RASCONNSTATUSW {
        dwSize: size_of::<RASCONNSTATUSW>() as u32,
        ..Default::default()
    };
    let rc = unsafe { RasGetConnectStatusW(handle, &mut status) };
    if rc == 0 && status.rasconnstate == RASCS_Connected && status.dwError == 0 {
        Ok(format!("Connected {name}"))
    } else {
        Err(format!(
            "Connection unconfirmed (RAS {rc}). Check Windows VPN."
        ))
    }
}

// ============================================================================
// Tailscale Status JSON Parser + Exit Node Control
// ============================================================================

/// Parses `tailscale status --json` output cleanly into `TailscaleStatus`.
pub fn parse_tailscale_status_json(raw: &str) -> Result<TailscaleStatus, String> {
    let root: Value =
        serde_json::from_str(raw).map_err(|e| format!("invalid Tailscale JSON: {e}"))?;
    let backend_state = root
        .get("BackendState")
        .and_then(Value::as_str)
        .unwrap_or("Unknown")
        .to_owned();
    let connected = backend_state.eq_ignore_ascii_case("Running");

    let self_obj = root.get("Self");
    let self_host_name = self_obj
        .and_then(|s| s.get("HostName"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let self_ips = self_obj
        .and_then(|s| s.get("TailscaleIPs"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let active_exit_node_id = root
        .get("ExitNodeStatus")
        .and_then(|e| e.get("ID"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let mut exit_nodes = Vec::new();
    if let Some(peers) = root.get("Peer").and_then(Value::as_object) {
        for (peer_key, peer) in peers {
            let is_exit_option = peer
                .get("ExitNodeOption")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let is_active_exit = peer
                .get("ExitNode")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !is_exit_option && !is_active_exit {
                continue;
            }
            let id = peer
                .get("ID")
                .and_then(Value::as_str)
                .unwrap_or(peer_key.as_str())
                .to_owned();
            let host_name = peer
                .get("HostName")
                .and_then(Value::as_str)
                .unwrap_or("exit-node")
                .to_owned();
            let dns_name = peer
                .get("DNSName")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim_end_matches('.')
                .to_owned();
            let tailscale_ip = peer
                .get("TailscaleIPs")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(Value::as_str)
                .map(str::to_owned);
            let location = peer.get("Location");
            let country = location
                .and_then(|l| l.get("Country"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let city = location
                .and_then(|l| l.get("City"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let online = peer.get("Online").and_then(Value::as_bool).unwrap_or(false);
            let active = is_active_exit || active_exit_node_id.as_deref() == Some(id.as_str());

            exit_nodes.push(TailscaleExitNode {
                id,
                host_name,
                dns_name,
                tailscale_ip,
                country,
                city,
                online,
                active,
            });
        }
    }
    exit_nodes.sort_by(|a, b| {
        b.active
            .cmp(&a.active)
            .then_with(|| b.online.cmp(&a.online))
            .then_with(|| a.host_name.to_lowercase().cmp(&b.host_name.to_lowercase()))
    });

    Ok(TailscaleStatus {
        installed: true,
        backend_state,
        connected,
        self_host_name,
        self_ips,
        active_exit_node_id,
        exit_nodes,
    })
}

/// Probes local `tailscale status --json` without flashing a console window.
pub fn probe_tailscale_live() -> TailscaleStatus {
    let Ok(output) = Command::new("tailscale")
        .args(["status", "--json"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return TailscaleStatus::default();
    };
    if !output.status.success() {
        return TailscaleStatus {
            installed: true,
            backend_state: "Stopped".into(),
            connected: false,
            ..Default::default()
        };
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_tailscale_status_json(&stdout).unwrap_or(TailscaleStatus {
        installed: true,
        backend_state: "ParseError".into(),
        ..Default::default()
    })
}

/// Switches or clears the active Tailscale exit node cleanly.
pub fn set_tailscale_exit_node(target: Option<&str>) -> Result<String, String> {
    let arg = match target {
        Some(node) if !node.trim().is_empty() => {
            let clean = node.trim();
            if !clean
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | ':' | '_'))
            {
                return Err("invalid Tailscale exit node identifier".into());
            }
            format!("--exit-node={clean}")
        }
        _ => "--exit-node=".into(),
    };
    let out = Command::new("tailscale")
        .args(["set", &arg])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("failed to run tailscale CLI: {e}"))?;
    if out.status.success() {
        Ok(format!("Tailscale updated ({arg})"))
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

// ============================================================================
// Live TCP Latency Probe & Privacy DNS Toggle
// ============================================================================

/// Measures real TCP handshake latency to `addr` in milliseconds (bounded by `timeout`).
pub fn probe_tcp_latency(addr: SocketAddr, timeout: Duration) -> Option<u32> {
    let start = Instant::now();
    TcpStream::connect_timeout(&addr, timeout).ok()?;
    Some(start.elapsed().as_millis().min(u128::from(u32::MAX)) as u32)
}

/// Validates an adapter friendly name and builds safe `netsh` argument lists (zero shell quoting).
pub fn build_netsh_dns_commands(
    interface_alias: &str,
    preset: DnsPreset,
) -> Result<Vec<Vec<String>>, String> {
    let alias = interface_alias.trim();
    if alias.is_empty()
        || alias.len() > 128
        || alias
            .chars()
            .any(|c| c.is_control() || matches!(c, '"' | '\'' | ';' | '&' | '|' | '`'))
    {
        return Err("invalid network interface name".into());
    }
    let name_arg = format!("name={alias}");
    match preset.ipv4_servers() {
        [] => Ok(vec![vec![
            "interface".into(),
            "ip".into(),
            "set".into(),
            "dns".into(),
            name_arg,
            "source=dhcp".into(),
        ]]),
        servers => {
            let mut cmds = vec![vec![
                "interface".into(),
                "ip".into(),
                "set".into(),
                "dns".into(),
                name_arg.clone(),
                "source=static".into(),
                format!("address={}", servers[0]),
                "validate=no".into(),
            ]];
            for (idx, srv) in servers.iter().enumerate().skip(1) {
                cmds.push(vec![
                    "interface".into(),
                    "ip".into(),
                    "add".into(),
                    "dns".into(),
                    name_arg.clone(),
                    format!("address={srv}"),
                    format!("index={}", idx + 1),
                    "validate=no".into(),
                ]);
            }
            Ok(cmds)
        }
    }
}

/// The native API can replace both IPv4 servers in one call, by interface
/// GUID. This leaves IPv6, search lists, profile DNS and other adapters alone.
fn interface_guid(id: &str) -> Result<GUID, String> {
    if id.len() != 38 || !id.starts_with('{') || !id.ends_with('}') {
        return Err("Missing adapter GUID".into());
    }
    unsafe { windows::Win32::System::Com::CLSIDFromString(&HSTRING::from(id)) }
        .map_err(|_| "Invalid adapter GUID".into())
}

fn parse_servers(value: &str) -> Result<Vec<Ipv4Addr>, String> {
    value
        .split([',', ' '])
        .filter(|v| !v.is_empty())
        .map(|ip| {
            ip.parse::<Ipv4Addr>()
                .map_err(|_| "Cannot safely restore current DNS list".to_owned())
        })
        .collect()
}

pub(crate) fn read_dns(id: &str) -> Result<Vec<Ipv4Addr>, String> {
    let guid = interface_guid(id)?;
    let mut settings = DNS_INTERFACE_SETTINGS {
        Version: DNS_INTERFACE_SETTINGS_VERSION1,
        ..Default::default()
    };
    unsafe {
        let rc = GetInterfaceDnsSettings(guid, &mut settings);
        if rc != ERROR_SUCCESS {
            return Err(format!("Cannot read adapter DNS ({})", rc.0));
        }
        let raw = if settings.NameServer.is_null() {
            Ok(String::new())
        } else {
            settings.NameServer.to_string()
        };
        FreeInterfaceDnsSettings(&mut settings);
        parse_servers(&raw.map_err(|_| "Invalid DNS list")?)
    }
}

fn write_dns(id: &str, values: &[Ipv4Addr]) -> Result<(), String> {
    let guid = interface_guid(id)?;
    let list = values
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let mut wide = list.encode_utf16().chain([0]).collect::<Vec<_>>();
    let settings = DNS_INTERFACE_SETTINGS {
        Version: DNS_INTERFACE_SETTINGS_VERSION1,
        Flags: DNS_SETTING_NAMESERVER.into(),
        NameServer: PWSTR(wide.as_mut_ptr()),
        ..Default::default()
    };
    let rc = unsafe { SetInterfaceDnsSettings(guid, &settings) };
    if rc == ERROR_SUCCESS {
        Ok(())
    } else if rc.0 == 5 {
        Err("Windows requires administrator access. Use adapter settings.".into())
    } else {
        Err(format!("Windows rejected DNS change ({})", rc.0))
    }
}

fn verified_dns_change(
    expected: &[Ipv4Addr],
    desired: &[Ipv4Addr],
    mut read: impl FnMut() -> Result<Vec<Ipv4Addr>, String>,
    mut write: impl FnMut(&[Ipv4Addr]) -> Result<(), String>,
) -> Result<(), String> {
    if read()? != expected {
        return Err("DNS changed externally. Refresh first.".into());
    }
    if expected == desired {
        return Ok(());
    }
    write(desired)?;
    if read().is_ok_and(|v| v == desired) {
        return Ok(());
    }
    if write(expected).is_ok() && read().is_ok_and(|v| v == expected) {
        Err("DNS change unconfirmed. Restored previous settings.".into())
    } else {
        Err("DNS rollback unconfirmed. Check Windows adapter settings.".into())
    }
}

pub(crate) fn change_dns(
    id: &str,
    expected: &[Ipv4Addr],
    desired: &[Ipv4Addr],
) -> Result<(), String> {
    if !probe_network_adapters(false)
        .iter()
        .any(|a| a.adapter_id == id)
    {
        return Err("Adapter disconnected. Refresh first.".into());
    }
    verified_dns_change(expected, desired, || read_dns(id), |v| write_dns(id, v))
}

pub fn apply_dns_preset(interface_alias: &str, preset: DnsPreset) -> Result<String, String> {
    let adapters = probe_network_adapters(false);
    let mut matching = adapters
        .iter()
        .filter(|a| a.friendly_name == interface_alias);
    let Some(adapter) = matching.next() else {
        return Err("Adapter unavailable".into());
    };
    if matching.next().is_some() {
        return Err("Ambiguous adapter name".into());
    }
    let original = read_dns(&adapter.adapter_id)?;
    let desired = parse_servers(&preset.ipv4_servers().join(","))?;
    change_dns(&adapter.adapter_id, &original, &desired)?;
    Ok(format!("IPv4 DNS confirmed on {interface_alias}"))
}

// ============================================================================
// Unified Network/VPN Controller & Responsive Layout
// ============================================================================

/// Stateful controller for Feature #32 Unified Network, VPN & Tailscale Switcher + DNS Toggle.
pub struct NetworkVpnController {
    adapters: Vec<NetworkAdapterInfo>,
    vpns: Vec<VpnProfile>,
    pub(crate) ras_error: Option<String>,
    tailscale: TailscaleStatus,
    active_dns_preset: DnsPreset,
    latency_ms: Option<u32>,
}

impl Default for NetworkVpnController {
    fn default() -> Self {
        Self::new()
    }
}

impl NetworkVpnController {
    pub fn new() -> Self {
        Self {
            adapters: Vec::new(),
            vpns: Vec::new(),
            ras_error: None,
            tailscale: TailscaleStatus::default(),
            active_dns_preset: DnsPreset::Auto,
            latency_ms: None,
        }
    }

    pub fn adapters(&self) -> &[NetworkAdapterInfo] {
        &self.adapters
    }

    pub fn primary_adapter(&self) -> Option<&NetworkAdapterInfo> {
        self.adapters
            .iter()
            .find(|a| a.up && a.has_gateway)
            .or_else(|| self.adapters.first())
    }

    pub fn vpns(&self) -> &[VpnProfile] {
        &self.vpns
    }

    pub fn tailscale(&self) -> &TailscaleStatus {
        &self.tailscale
    }

    pub fn active_dns_preset(&self) -> DnsPreset {
        self.active_dns_preset
    }

    pub fn latency_ms(&self) -> Option<u32> {
        self.latency_ms
    }

    /// Refreshes adapters, RAS/WireGuard VPNs, optional Tailscale status, and optional RTT probe.
    pub fn refresh_live(&mut self, probe_tailscale: bool, probe_rtt: bool) {
        self.adapters = probe_network_adapters(false);
        let result = checked_ras_profiles();
        self.ras_error = result.as_ref().err().cloned();
        let mut vpns = result.unwrap_or_default();

        // Append any active WireGuard tunnel interfaces discovered via GetAdaptersAddresses.
        for adapter in &self.adapters {
            if adapter.kind == AdapterKind::WireGuard {
                vpns.push(VpnProfile {
                    name: adapter.friendly_name.clone(),
                    kind: VpnKind::WireGuard,
                    connected: adapter.up,
                    device_name: adapter.description.clone(),
                    ras_handle: 0,
                });
            }
        }
        if probe_tailscale {
            self.tailscale = probe_tailscale_live();
            if self.tailscale.installed {
                vpns.push(VpnProfile {
                    name: "Tailscale".into(),
                    kind: VpnKind::Tailscale,
                    connected: self.tailscale.connected,
                    device_name: self.tailscale.self_host_name.clone(),
                    ras_handle: 0,
                });
            }
        }
        self.vpns = vpns;

        if let Some(primary) = self.primary_adapter() {
            self.active_dns_preset = DnsPreset::detect_from_servers(&primary.dns_servers);
        }
        if probe_rtt {
            self.latency_ms = probe_tcp_latency(
                SocketAddr::from(([1, 1, 1, 1], 443)),
                Duration::from_millis(800),
            );
        }
    }

    /// Toggles a named Windows RAS VPN or Tailscale connection.
    pub fn toggle_vpn(&mut self, name: &str) -> Result<String, String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err("empty VPN name".into());
        }
        if trimmed.eq_ignore_ascii_case("tailscale") {
            let subcmd = if self.tailscale.connected {
                "down"
            } else {
                "up"
            };
            let out = Command::new("tailscale")
                .arg(subcmd)
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .map_err(|e| format!("tailscale CLI unavailable: {e}"))?;
            if out.status.success() {
                self.tailscale.connected = !self.tailscale.connected;
                return Ok(format!("Tailscale {subcmd}"));
            }
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
        }

        let profile = self
            .vpns
            .iter()
            .find(|v| v.kind == VpnKind::WindowsRas && v.name.eq_ignore_ascii_case(trimmed))
            .ok_or("Refresh VPN profiles first")?;
        let result = change_ras(profile);
        self.refresh_live(false, false);
        result
    }

    /// Switches DNS preset on the primary active adapter (or records preset if `apply_system` is false).
    pub fn set_dns_preset(
        &mut self,
        preset: DnsPreset,
        apply_system: bool,
    ) -> Result<String, String> {
        if !apply_system {
            self.active_dns_preset = preset;
            return Ok(format!("DNS preset selected: {}", preset.label()));
        }
        let alias = self
            .primary_adapter()
            .map(|a| a.friendly_name.clone())
            .ok_or_else(|| "no active network interface found".to_owned())?;
        let message = apply_dns_preset(&alias, preset)?;
        self.active_dns_preset = preset;
        Ok(message)
    }
}

/// Responsive Nightfall Network & VPN Quick Switcher layout (#32).
#[derive(Clone, Debug, PartialEq)]
pub struct NetworkPanelLayout {
    pub card: Box2,
    pub connection_header: Box2,
    pub vpn_section: Box2,
    pub dns_pills_row: Box2,
}

impl NetworkPanelLayout {
    pub fn compute(metrics: &ResponsiveMetrics, anchor_x: f32) -> Self {
        let pad = 16.0_f32;
        let card = metrics.dock_anchored_panel(metrics.popup_card_w, 420.0, anchor_x);
        let inner_w = (card.w - 2.0 * pad).max(160.0);
        let header_h = 88.0_f32.min(card.h * 0.28);
        let dns_h = 84.0_f32.min(card.h * 0.26);
        let connection_header = b(card.x + pad, card.y + pad, inner_w, header_h);
        let dns_pills_row = b(card.x + pad, card.y + card.h - pad - dns_h, inner_w, dns_h);
        let vpn_y = connection_header.y + connection_header.h + 10.0;
        let vpn_h = (dns_pills_row.y - vpn_y - 10.0).max(48.0);
        let vpn_section = b(card.x + pad, vpn_y, inner_w, vpn_h);
        Self {
            card,
            connection_header,
            vpn_section,
            dns_pills_row,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn live_win32_adapter_and_ras_vpn_safe_probes() {
        let adapters = probe_network_adapters(true);
        assert!(
            !adapters.is_empty(),
            "at least one adapter should enumerate"
        );
        for a in &adapters {
            assert!(!a.friendly_name.is_empty());
            let _ = a.formatted_speed();
        }
        assert_eq!(format_link_speed(1_200_000_000), "1.2 Gbps");
        assert_eq!(format_link_speed(1_000_000_000), "1 Gbps");
        assert_eq!(format_link_speed(100_000_000), "100 Mbps");

        // Safe read-only RAS VPN probe.
        let vpns = probe_ras_vpns();
        for v in &vpns {
            assert!(!v.name.is_empty());
        }
    }

    #[test]
    fn tailscale_status_json_parser_extracts_state_ips_and_exit_nodes() {
        let sample = r#"{
            "BackendState": "Running",
            "Self": {
                "HostName": "glint-workstation",
                "TailscaleIPs": ["100.64.0.10", "fd7a:115c:a1e0::10"]
            },
            "ExitNodeStatus": {
                "ID": "node-tokyo"
            },
            "Peer": {
                "k1": {
                    "ID": "node-tokyo",
                    "HostName": "tokyo-exit",
                    "DNSName": "tokyo-exit.tailnet.ts.net.",
                    "TailscaleIPs": ["100.64.0.99"],
                    "Online": true,
                    "ExitNode": true,
                    "ExitNodeOption": true,
                    "Location": { "Country": "Japan", "City": "Tokyo" }
                },
                "k2": {
                    "ID": "node-nyc",
                    "HostName": "nyc-exit",
                    "DNSName": "nyc-exit.tailnet.ts.net.",
                    "TailscaleIPs": ["100.64.0.88"],
                    "Online": true,
                    "ExitNode": false,
                    "ExitNodeOption": true,
                    "Location": { "Country": "United States", "City": "New York" }
                },
                "k3": {
                    "ID": "node-phone",
                    "HostName": "iphone",
                    "Online": true,
                    "ExitNodeOption": false
                }
            }
        }"#;

        let parsed = parse_tailscale_status_json(sample).unwrap();
        assert!(parsed.installed);
        assert!(parsed.connected);
        assert_eq!(parsed.self_host_name, "glint-workstation");
        assert_eq!(parsed.self_ips.len(), 2);
        assert_eq!(parsed.active_exit_node_id.as_deref(), Some("node-tokyo"));
        assert_eq!(parsed.exit_nodes.len(), 2);
        assert!(parsed.exit_nodes[0].active);
        assert_eq!(parsed.exit_nodes[0].city.as_deref(), Some("Tokyo"));
        assert_eq!(parsed.exit_nodes[1].host_name, "nyc-exit");
    }

    #[test]
    fn dns_change_preserves_manual_lists_and_automatic_mode() {
        use std::cell::RefCell;
        let custom = parse_servers("192.0.2.1, 192.0.2.2 192.0.2.3").unwrap();
        assert_eq!(custom.len(), 3);
        assert!(parse_servers("192.0.2.1 invalid").is_err());
        let desired = parse_servers("192.0.2.4").unwrap();
        for old in [custom, vec![]] {
            let writes = RefCell::new(Vec::new());
            let result = verified_dns_change(
                &old,
                &desired,
                || Ok(old.clone()),
                |v| {
                    writes.borrow_mut().push(v.to_vec());
                    Ok(())
                },
            );
            assert!(result.is_err());
            assert_eq!(writes.into_inner(), vec![desired.clone(), old]);
        }
        assert!(verified_dns_change(
            &[],
            &desired,
            || Ok(desired.clone()),
            |_| panic!("stale adapter")
        )
        .is_err());
    }

    #[test]
    fn vpn_revalidation_rejects_changed_or_ambiguous_targets() {
        let vpn = VpnProfile {
            name: "Work".into(),
            kind: VpnKind::WindowsRas,
            connected: true,
            ras_handle: 17,
            device_name: "VPN".into(),
        };
        assert!(same_profile(&vpn, std::slice::from_ref(&vpn)));
        assert!(!same_profile(&vpn, &[vpn.clone(), vpn.clone()]));
        assert!(!same_profile(
            &vpn,
            &[VpnProfile {
                ras_handle: 18,
                ..vpn.clone()
            }]
        ));
    }

    #[test]
    fn dns_presets_detect_validate_and_build_safe_netsh_args() {
        assert_eq!(DnsPreset::from_name("1.1.1.1"), Some(DnsPreset::Cloudflare));
        assert_eq!(DnsPreset::from_name("quad9"), Some(DnsPreset::Quad9));
        assert_eq!(DnsPreset::from_name("adguard"), Some(DnsPreset::AdGuard));
        assert_eq!(DnsPreset::from_name("auto"), Some(DnsPreset::Auto));

        assert_eq!(
            DnsPreset::detect_from_servers(&["9.9.9.9".into()]),
            DnsPreset::Quad9
        );
        assert_eq!(
            DnsPreset::detect_from_servers(&["94.140.14.14".into()]),
            DnsPreset::AdGuard
        );

        let cf_cmds = build_netsh_dns_commands("Wi-Fi", DnsPreset::Cloudflare).unwrap();
        assert_eq!(cf_cmds.len(), 2);
        assert!(cf_cmds[0].iter().any(|a| a == "address=1.1.1.1"));
        assert!(cf_cmds[1].iter().any(|a| a == "address=1.0.0.1"));

        let auto_cmds = build_netsh_dns_commands("Ethernet", DnsPreset::Auto).unwrap();
        assert_eq!(auto_cmds.len(), 1);
        assert!(auto_cmds[0].iter().any(|a| a == "source=dhcp"));

        // Reject shell injection characters cleanly.
        assert!(build_netsh_dns_commands("Wi-Fi & calc.exe", DnsPreset::Cloudflare).is_err());
    }

    #[test]
    fn tcp_latency_probe_measures_loopback_rtt() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let _ = listener.accept();
        });
        let rtt = probe_tcp_latency(addr, Duration::from_millis(500));
        let _ = handle.join();
        assert!(rtt.is_some());
        assert!(rtt.unwrap() < 250);
    }

    #[test]
    fn network_panel_layout_fits_all_9_viewports() {
        let profiles = [
            (1280u32, 720u32, 96u32),
            (1366, 768, 96),
            (1920, 1080, 96),
            (1920, 1080, 120),
            (2560, 1440, 144),
            (3440, 1440, 96),
            (3840, 2160, 192),
            (1080, 1920, 96),
            (1080, 1920, 144),
        ];
        for (w, h, dpi) in profiles {
            let m = ResponsiveMetrics::for_viewport(w, h, dpi);
            let layout = NetworkPanelLayout::compute(&m, m.viewport_w * 0.2);
            assert!(m.is_non_overlapping(layout.card), "{w}x{h}@{dpi}");
            assert!(
                layout.connection_header.y + layout.connection_header.h
                    <= layout.vpn_section.y + 0.01
            );
            assert!(layout.vpn_section.y + layout.vpn_section.h <= layout.dns_pills_row.y + 0.01);
        }
    }
}
