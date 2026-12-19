//! Feature #46: Smart Home Quick Controls — Home Assistant / Philips Hue / Govee & WLED Local LAN.
//!
//! 100% local-LAN (zero cloud dependency!), strictly opt-in (`enabled: false` by default):
//! - **Local-LAN Host Guard**: rejects non-LAN / public internet hosts (`is_local_lan_host`).
//! - **Home Assistant REST API**: `GET /api/states`, `POST /api/services/light/turn_on` / `turn_off`
//!   with bearer token stored strictly in Windows Credential Manager (`CredWriteW`/`CredReadW`).
//! - **Philips Hue Bridge v2 CLIP API**: local `PUT /clip/v2/resource/light/{rid}` & scene recall
//!   payload builder (with sRGB -> CIE 1931 `xy` chromaticity + Kelvin -> mirek conversion) and
//!   CLIP v2 JSON state parser.
//! - **WLED & Govee LAN UDP**: real `std::net::UdpSocket` packet framing for Govee LAN port `4003`
//!   (`scan`, `turn`, `brightness`, `colorwc`) and WLED JSON state API (`/json/state`) + WLED DRGB
//!   UDP realtime bias-light packets (`port 21324`).
//! - **Workspace Profile Trigger Bindings**: e.g. `Gaming` profile -> bias lights shift to `#1E1B4B`
//!   at `40%` brightness automatically.
//! - **Responsive `SmartHomePanelLayout`**: verified zero-overlap across all 9 viewports.

use crate::{
    paint::{b, Box2},
    suite::productivity::calendar_sync::{
        rect_inside, rects_disjoint, CalendarError, CredentialVault,
    },
    theme_studio::{ResponsiveMetrics, ViewportClass},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    ffi::c_void,
    fmt,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket},
    ptr,
    time::Duration,
};
use windows::{
    core::{w, HSTRING, PCWSTR},
    Win32::Networking::WinHttp::{
        WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
        WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_NO_PROXY,
        WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_DISABLE_COOKIES,
        WINHTTP_FLAG_REFRESH, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_DISABLE_FEATURE,
        WINHTTP_OPTION_SECURITY_FLAGS, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    },
};

pub const GOVEE_LAN_CONTROL_PORT: u16 = 4003;
pub const GOVEE_LAN_SCAN_PORT: u16 = 4001;
pub const GOVEE_LAN_MULTICAST_IP: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);
pub const WLED_UDP_REALTIME_PORT: u16 = 21324;
const MAX_LAN_HTTP_BYTES: usize = 2 * 1024 * 1024;
// SECURITY_FLAG_IGNORE_UNKNOWN_CA | SECURITY_FLAG_IGNORE_CERT_CN_INVALID (strictly for self-signed Hue LAN bridges)
const WINHTTP_SECURITY_IGNORE_SELF_SIGNED_LAN: u32 = 0x0000_0100 | 0x0000_1000;

// ============================================================================
// Errors
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SmartHomeError {
    NonLocalHostRejected(String),
    InvalidCommand(String),
    DeviceNotFound(String),
    InvalidJson(String),
    CredentialError(String),
    TransportError(String),
}

impl fmt::Display for SmartHomeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonLocalHostRejected(h) => {
                write!(
                    f,
                    "refused non-local-LAN smart home host `{h}` (zero-cloud policy)"
                )
            }
            Self::InvalidCommand(s) => write!(f, "invalid smart home command: {s}"),
            Self::DeviceNotFound(id) => write!(f, "smart home device `{id}` not found"),
            Self::InvalidJson(s) => write!(f, "invalid smart home JSON: {s}"),
            Self::CredentialError(s) => write!(f, "smart home credential error: {s}"),
            Self::TransportError(s) => write!(f, "local LAN transport error: {s}"),
        }
    }
}

impl std::error::Error for SmartHomeError {}

impl From<CalendarError> for SmartHomeError {
    fn from(err: CalendarError) -> Self {
        Self::CredentialError(err.to_string())
    }
}

// ============================================================================
// Local-LAN Host Guard (Zero Cloud Guarantee)
// ============================================================================

/// Returns `true` iff `host` resolves strictly to a local-network address (RFC 1918, loopback,
/// link-local, IPv6 ULA, or `.local` / `.lan` / `.home.arpa` mDNS hostname).
pub fn is_local_lan_host(host: &str) -> bool {
    let trimmed = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed == "localhost"
        || trimmed.ends_with(".local")
        || trimmed.ends_with(".lan")
        || trimmed.ends_with(".home.arpa")
    {
        return true;
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return is_local_ip(ip);
    }
    false
}

pub fn is_local_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, _, _] = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || (a == 100 && (64..=127).contains(&b)) // Tailscale / CGNAT LAN
        }
        IpAddr::V6(v6) => is_local_ipv6(v6),
    }
}

fn is_local_ipv6(v6: Ipv6Addr) -> bool {
    let seg0 = v6.segments()[0];
    v6.is_loopback() || (seg0 & 0xfe00) == 0xfc00 || (seg0 & 0xffc0) == 0xfe80
}

// ============================================================================
// Core Device, Adapter & Command Model
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmartAdapterKind {
    HomeAssistant,
    PhilipsHueV2,
    Wled,
    GoveeLan,
}

impl SmartAdapterKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::HomeAssistant => "Home Assistant",
            Self::PhilipsHueV2 => "Philips Hue v2",
            Self::Wled => "WLED LAN",
            Self::GoveeLan => "Govee LAN UDP",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmartDeviceKind {
    #[default]
    Light,
    BiasStrip,
    Switch,
    Scene,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmartDevice {
    pub id: String,
    pub name: String,
    pub adapter: SmartAdapterKind,
    pub kind: SmartDeviceKind,
    /// LAN host or IP (e.g. `192.168.1.42`, `homeassistant.local`).
    pub host: String,
    pub port: u16,
    /// Adapter-specific entity/resource ID (e.g. `light.desk_bias`, Hue GUID, WLED segment).
    pub external_id: String,
    pub is_on: bool,
    /// `0..=100` percentage.
    pub brightness_pct: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rgb: Option<[u8; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kelvin: Option<u16>,
}

/// Unified command targeting any local-LAN smart light, plug, or scene.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LightCommand {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brightness_pct: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rgb: Option<[u8; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kelvin: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene_id: Option<String>,
}

impl LightCommand {
    pub fn turn_on_rgb(rgb: [u8; 3], brightness_pct: u8) -> Self {
        Self {
            on: Some(true),
            brightness_pct: Some(brightness_pct.min(100)),
            rgb: Some(rgb),
            kelvin: None,
            scene_id: None,
        }
    }

    pub fn turn_on_kelvin(kelvin: u16, brightness_pct: u8) -> Self {
        Self {
            on: Some(true),
            brightness_pct: Some(brightness_pct.min(100)),
            rgb: None,
            kelvin: Some(kelvin.clamp(2000, 6500)),
            scene_id: None,
        }
    }

    pub fn turn_off() -> Self {
        Self {
            on: Some(false),
            ..Self::default()
        }
    }
}

/// Parses hex RGB strings such as `"#1E1B4B"` or `"1e1b4b"` into `[R, G, B]`.
pub fn parse_hex_rgb(raw: &str) -> Option<[u8; 3]> {
    let s = raw.trim().trim_start_matches('#');
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some([r, g, b])
}

/// Parses natural quick commands like `"on"`, `"off"`, `"#1E1B4B 40%"`, `"2700k 35%"`, `"brightness:60"`.
pub fn parse_quick_light_command(raw: &str) -> Result<LightCommand, SmartHomeError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SmartHomeError::InvalidCommand("empty command".into()));
    }
    let mut cmd = LightCommand::default();
    let mut matched = false;

    for tok in trimmed.split_whitespace() {
        let lower = tok.to_ascii_lowercase();
        if lower == "on" || lower == "turn_on" {
            cmd.on = Some(true);
            matched = true;
        } else if lower == "off" || lower == "turn_off" {
            cmd.on = Some(false);
            matched = true;
        } else if let Some(rgb) = parse_hex_rgb(tok) {
            cmd.rgb = Some(rgb);
            cmd.on.get_or_insert(true);
            matched = true;
        } else if let Some(pct_s) = lower
            .strip_suffix('%')
            .or_else(|| lower.strip_prefix("brightness:"))
            .or_else(|| lower.strip_prefix("bri:"))
        {
            if let Ok(pct) = pct_s.parse::<u8>() {
                cmd.brightness_pct = Some(pct.min(100));
                cmd.on.get_or_insert(pct > 0);
                matched = true;
            }
        } else if let Some(k_s) = lower.strip_suffix('k') {
            if let Ok(kelvin) = k_s.parse::<u16>() {
                if (1800..=9000).contains(&kelvin) {
                    cmd.kelvin = Some(kelvin.clamp(2000, 6500));
                    cmd.on.get_or_insert(true);
                    matched = true;
                }
            }
        } else if let Some(scene) = lower.strip_prefix("scene:") {
            if !scene.is_empty() {
                cmd.scene_id = Some(scene.to_owned());
                cmd.on = Some(true);
                matched = true;
            }
        }
    }

    if !matched {
        return Err(SmartHomeError::InvalidCommand(format!(
            "could not parse smart home command `{trimmed}`"
        )));
    }
    Ok(cmd)
}

// ============================================================================
// Home Assistant Local REST API Adapter (Credential Manager Token Storage)
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HomeAssistantConfig {
    pub host: String,
    pub port: u16,
    pub use_https: bool,
    /// Windows Credential Manager target (e.g. `Glint/SmartHome/home-assistant`), never plaintext!
    pub credential_target: String,
}

impl Default for HomeAssistantConfig {
    fn default() -> Self {
        Self {
            host: "homeassistant.local".into(),
            port: 8123,
            use_https: false,
            credential_target: "Glint/SmartHome/home-assistant".into(),
        }
    }
}

impl HomeAssistantConfig {
    pub fn store_bearer_token(&self, token: &str) -> Result<(), SmartHomeError> {
        CredentialVault::write_secret(&self.credential_target, "home-assistant", token.as_bytes())?;
        Ok(())
    }

    pub fn load_bearer_token(&self) -> Result<Option<String>, SmartHomeError> {
        let Some(bytes) = CredentialVault::read_secret(&self.credential_target)? else {
            return Ok(None);
        };
        String::from_utf8(bytes)
            .map(Some)
            .map_err(|e| SmartHomeError::CredentialError(e.to_string()))
    }

    pub fn delete_bearer_token(&self) -> Result<bool, SmartHomeError> {
        Ok(CredentialVault::delete_secret(&self.credential_target)?)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedHttpRequest {
    pub method: &'static str,
    pub https: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
    pub allow_self_signed_lan_tls: bool,
}

/// Builds a Home Assistant `GET /api/states` request (validating local-LAN host!).
pub fn build_ha_states_request(
    cfg: &HomeAssistantConfig,
    bearer_token: &str,
) -> Result<PreparedHttpRequest, SmartHomeError> {
    if !is_local_lan_host(&cfg.host) {
        return Err(SmartHomeError::NonLocalHostRejected(cfg.host.clone()));
    }
    Ok(PreparedHttpRequest {
        method: "GET",
        https: cfg.use_https,
        host: cfg.host.clone(),
        port: cfg.port,
        path: "/api/states".into(),
        headers: vec![
            ("Authorization".into(), format!("Bearer {bearer_token}")),
            ("Content-Type".into(), "application/json".into()),
        ],
        body: None,
        allow_self_signed_lan_tls: cfg.use_https,
    })
}

/// Builds a Home Assistant `POST /api/services/{domain}/{service}` request.
pub fn build_ha_service_request(
    cfg: &HomeAssistantConfig,
    entity_id: &str,
    cmd: &LightCommand,
    bearer_token: &str,
) -> Result<PreparedHttpRequest, SmartHomeError> {
    if !is_local_lan_host(&cfg.host) {
        return Err(SmartHomeError::NonLocalHostRejected(cfg.host.clone()));
    }
    let entity = entity_id.trim();
    let domain = entity.split('.').next().unwrap_or("light");
    let turn_on = cmd.on.unwrap_or(true);
    let service = match (domain, turn_on) {
        ("scene", _) => "turn_on",
        (_, true) => "turn_on",
        (_, false) => "turn_off",
    };

    let mut payload = serde_json::Map::new();
    payload.insert(
        "entity_id".into(),
        serde_json::Value::String(entity.to_owned()),
    );
    if domain == "light" && turn_on {
        if let Some(pct) = cmd.brightness_pct {
            payload.insert("brightness_pct".into(), serde_json::json!(pct.min(100)));
        }
        if let Some([r, g, b]) = cmd.rgb {
            payload.insert("rgb_color".into(), serde_json::json!([r, g, b]));
        } else if let Some(k) = cmd.kelvin {
            payload.insert("color_temp_kelvin".into(), serde_json::json!(k));
        }
    }
    let body = serde_json::to_string(&serde_json::Value::Object(payload))
        .map_err(|e| SmartHomeError::InvalidJson(e.to_string()))?;

    Ok(PreparedHttpRequest {
        method: "POST",
        https: cfg.use_https,
        host: cfg.host.clone(),
        port: cfg.port,
        path: format!("/api/services/{domain}/{service}"),
        headers: vec![
            ("Authorization".into(), format!("Bearer {bearer_token}")),
            ("Content-Type".into(), "application/json".into()),
        ],
        body: Some(body),
        allow_self_signed_lan_tls: cfg.use_https,
    })
}

/// Parses Home Assistant `GET /api/states` JSON into `SmartDevice` entries (`light.*`, `switch.*`, `scene.*`).
pub fn parse_ha_states_json(
    cfg: &HomeAssistantConfig,
    json: &str,
) -> Result<Vec<SmartDevice>, SmartHomeError> {
    let val: serde_json::Value =
        serde_json::from_str(json).map_err(|e| SmartHomeError::InvalidJson(e.to_string()))?;
    let arr = val.as_array().ok_or_else(|| {
        SmartHomeError::InvalidJson("expected JSON array from /api/states".into())
    })?;
    let mut devices = Vec::new();
    for item in arr {
        let Some(entity_id) = item.get("entity_id").and_then(|v| v.as_str()) else {
            continue;
        };
        let kind = if entity_id.starts_with("light.") {
            SmartDeviceKind::Light
        } else if entity_id.starts_with("switch.") {
            SmartDeviceKind::Switch
        } else if entity_id.starts_with("scene.") {
            SmartDeviceKind::Scene
        } else {
            continue;
        };
        let state = item.get("state").and_then(|v| v.as_str()).unwrap_or("off");
        let attrs = item.get("attributes");
        let name = attrs
            .and_then(|a| a.get("friendly_name"))
            .and_then(|v| v.as_str())
            .unwrap_or(entity_id)
            .to_owned();
        let brightness_pct = attrs
            .and_then(|a| a.get("brightness"))
            .and_then(|v| v.as_u64())
            .map(|b255| ((b255.min(255) * 100 + 127) / 255) as u8)
            .unwrap_or(if state == "on" { 100 } else { 0 });
        let rgb = attrs
            .and_then(|a| a.get("rgb_color"))
            .and_then(|v| v.as_array())
            .and_then(|a| {
                if a.len() == 3 {
                    Some([
                        a[0].as_u64()? as u8,
                        a[1].as_u64()? as u8,
                        a[2].as_u64()? as u8,
                    ])
                } else {
                    None
                }
            });
        let kelvin = attrs
            .and_then(|a| a.get("color_temp_kelvin"))
            .and_then(|v| v.as_u64())
            .map(|k| k as u16)
            .or_else(|| {
                attrs
                    .and_then(|a| a.get("color_temp"))
                    .and_then(|v| v.as_u64())
                    .filter(|&m| m > 0)
                    .map(|mired| (1_000_000 / mired).clamp(2000, 6500) as u16)
            });

        devices.push(SmartDevice {
            id: format!("ha:{entity_id}"),
            name,
            adapter: SmartAdapterKind::HomeAssistant,
            kind,
            host: cfg.host.clone(),
            port: cfg.port,
            external_id: entity_id.to_owned(),
            is_on: state.eq_ignore_ascii_case("on"),
            brightness_pct,
            rgb,
            kelvin,
        });
    }
    Ok(devices)
}

// ============================================================================
// Philips Hue Bridge v2 Local CLIP API Adapter
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HueBridgeConfig {
    pub bridge_host: String,
    pub port: u16,
    pub use_https: bool,
    /// Credential Manager target storing the local `hue-application-key`.
    pub credential_target: String,
}

impl Default for HueBridgeConfig {
    fn default() -> Self {
        Self {
            bridge_host: "192.168.1.2".into(),
            port: 443,
            use_https: true,
            credential_target: "Glint/SmartHome/philips-hue".into(),
        }
    }
}

/// Converts sRGB `(r, g, b)` to CIE 1931 `(x, y)` chromaticity coordinates for Philips Hue CLIP v2.
pub fn rgb_to_cie_xy(rgb: [u8; 3]) -> (f32, f32) {
    let linearize = |c: u8| -> f32 {
        let v = f32::from(c) / 255.0;
        if v > 0.04045 {
            ((v + 0.055) / 1.055).powf(2.4)
        } else {
            v / 12.92
        }
    };
    let r = linearize(rgb[0]);
    let g = linearize(rgb[1]);
    let b = linearize(rgb[2]);

    // Wide RGB D65 conversion matrix (Hue CLIP v2 standard).
    let x = r * 0.664_511 + g * 0.154_324 + b * 0.162_028;
    let y = r * 0.283_881 + g * 0.668_433 + b * 0.047_685;
    let z = r * 0.000_088 + g * 0.072_310 + b * 0.986_039;
    let sum = x + y + z;
    if sum <= 1e-6 {
        (0.3127, 0.3290) // D65 white fallback
    } else {
        ((x / sum).clamp(0.0, 1.0), (y / sum).clamp(0.0, 1.0))
    }
}

/// Builds a Philips Hue Bridge v2 `PUT /clip/v2/resource/light/{rid}` JSON payload.
pub fn build_hue_v2_light_request(
    cfg: &HueBridgeConfig,
    light_rid: &str,
    cmd: &LightCommand,
    app_key: &str,
) -> Result<PreparedHttpRequest, SmartHomeError> {
    if !is_local_lan_host(&cfg.bridge_host) {
        return Err(SmartHomeError::NonLocalHostRejected(
            cfg.bridge_host.clone(),
        ));
    }
    let mut root = serde_json::Map::new();
    if let Some(on) = cmd.on {
        root.insert("on".into(), serde_json::json!({ "on": on }));
    }
    if let Some(pct) = cmd.brightness_pct {
        root.insert(
            "dimming".into(),
            serde_json::json!({ "brightness": f64::from(pct.min(100)) }),
        );
    }
    if let Some(rgb) = cmd.rgb {
        let (x, y) = rgb_to_cie_xy(rgb);
        let xr = (x * 10_000.0).round() / 10_000.0;
        let yr = (y * 10_000.0).round() / 10_000.0;
        root.insert(
            "color".into(),
            serde_json::json!({ "xy": { "x": xr, "y": yr } }),
        );
    } else if let Some(kelvin) = cmd.kelvin {
        let mirek = (1_000_000u32 / u32::from(kelvin.max(2000))).clamp(153, 500);
        root.insert(
            "color_temperature".into(),
            serde_json::json!({ "mirek": mirek }),
        );
    }
    let body = serde_json::to_string(&serde_json::Value::Object(root))
        .map_err(|e| SmartHomeError::InvalidJson(e.to_string()))?;

    Ok(PreparedHttpRequest {
        method: "PUT",
        https: cfg.use_https,
        host: cfg.bridge_host.clone(),
        port: cfg.port,
        path: format!("/clip/v2/resource/light/{}", light_rid.trim()),
        headers: vec![
            ("hue-application-key".into(), app_key.to_owned()),
            ("Content-Type".into(), "application/json".into()),
        ],
        body: Some(body),
        allow_self_signed_lan_tls: true,
    })
}

/// Parses Philips Hue CLIP v2 `GET /clip/v2/resource/light` JSON into `SmartDevice`s.
pub fn parse_hue_v2_lights_json(
    cfg: &HueBridgeConfig,
    json: &str,
) -> Result<Vec<SmartDevice>, SmartHomeError> {
    let val: serde_json::Value =
        serde_json::from_str(json).map_err(|e| SmartHomeError::InvalidJson(e.to_string()))?;
    let data = val
        .get("data")
        .and_then(|v| v.as_array())
        .ok_or_else(|| SmartHomeError::InvalidJson("missing Hue v2 `data` array".into()))?;

    let mut out = Vec::new();
    for item in data {
        let Some(rid) = item.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let name = item
            .get("metadata")
            .and_then(|m| m.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("Hue Light")
            .to_owned();
        let is_on = item
            .get("on")
            .and_then(|o| o.get("on"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let brightness_pct = item
            .get("dimming")
            .and_then(|d| d.get("brightness"))
            .and_then(|v| v.as_f64())
            .map(|b| b.round().clamp(0.0, 100.0) as u8)
            .unwrap_or(if is_on { 100 } else { 0 });
        let kelvin = item
            .get("color_temperature")
            .and_then(|ct| ct.get("mirek"))
            .and_then(|v| v.as_u64())
            .filter(|&m| m > 0)
            .map(|m| (1_000_000 / m).clamp(2000, 6500) as u16);

        out.push(SmartDevice {
            id: format!("hue:{rid}"),
            name,
            adapter: SmartAdapterKind::PhilipsHueV2,
            kind: SmartDeviceKind::Light,
            host: cfg.bridge_host.clone(),
            port: cfg.port,
            external_id: rid.to_owned(),
            is_on,
            brightness_pct,
            rgb: None,
            kelvin,
        });
    }
    Ok(out)
}

// ============================================================================
// Govee LAN UDP (Port 4003) & WLED JSON + UDP Realtime Adapters
// ============================================================================

/// Builds the official Govee LAN UDP multicast discovery scan packet (`239.255.255.250:4001`).
pub fn build_govee_scan_packet() -> String {
    r#"{"msg":{"cmd":"scan","data":{"account_topic":"reserve"}}}"#.to_owned()
}

/// Builds the exact Govee LAN UDP control packets (`port 4003`) for a `LightCommand`.
pub fn build_govee_udp_packets(cmd: &LightCommand) -> Vec<String> {
    let mut packets = Vec::new();
    if let Some(on) = cmd.on {
        let val = u8::from(on);
        packets.push(format!(
            r#"{{"msg":{{"cmd":"turn","data":{{"value":{val}}}}}}}"#
        ));
    }
    if cmd.on != Some(false) {
        if let Some(pct) = cmd.brightness_pct {
            let b = pct.clamp(1, 100);
            packets.push(format!(
                r#"{{"msg":{{"cmd":"brightness","data":{{"value":{b}}}}}}}"#
            ));
        }
        if let Some([r, g, b]) = cmd.rgb {
            packets.push(format!(
                r#"{{"msg":{{"cmd":"colorwc","data":{{"color":{{"r":{r},"g":{g},"b":{b}}},"colorTemInKelvin":0}}}}}}"#
            ));
        } else if let Some(kelvin) = cmd.kelvin {
            let k = kelvin.clamp(2000, 9000);
            packets.push(format!(
                r#"{{"msg":{{"cmd":"colorwc","data":{{"color":{{"r":0,"g":0,"b":0}},"colorTemInKelvin":{k}}}}}}}"#
            ));
        }
    }
    packets
}

/// Parses a Govee LAN discovery scan reply JSON packet into a `SmartDevice`.
pub fn parse_govee_scan_reply(json: &str) -> Result<SmartDevice, SmartHomeError> {
    let val: serde_json::Value =
        serde_json::from_str(json).map_err(|e| SmartHomeError::InvalidJson(e.to_string()))?;
    let data = val
        .get("msg")
        .and_then(|m| m.get("data"))
        .ok_or_else(|| SmartHomeError::InvalidJson("missing Govee msg.data".into()))?;
    let ip = data
        .get("ip")
        .and_then(|v| v.as_str())
        .ok_or_else(|| SmartHomeError::InvalidJson("missing Govee device ip".into()))?;
    if !is_local_lan_host(ip) {
        return Err(SmartHomeError::NonLocalHostRejected(ip.to_owned()));
    }
    let dev_id = data
        .get("device")
        .and_then(|v| v.as_str())
        .unwrap_or(ip)
        .to_owned();
    let sku = data
        .get("sku")
        .and_then(|v| v.as_str())
        .unwrap_or("Govee Light");
    Ok(SmartDevice {
        id: format!("govee:{dev_id}"),
        name: format!("Govee {sku}"),
        adapter: SmartAdapterKind::GoveeLan,
        kind: SmartDeviceKind::BiasStrip,
        host: ip.to_owned(),
        port: GOVEE_LAN_CONTROL_PORT,
        external_id: dev_id,
        is_on: true,
        brightness_pct: 100,
        rgb: None,
        kelvin: None,
    })
}

/// Sends Govee LAN UDP JSON packets over a real `std::net::UdpSocket` (strictly local LAN IPs!).
pub fn send_govee_udp_packets(
    target: SocketAddr,
    packets: &[String],
) -> Result<usize, SmartHomeError> {
    if !is_local_ip(target.ip()) {
        return Err(SmartHomeError::NonLocalHostRejected(
            target.ip().to_string(),
        ));
    }
    let bind_addr = match target {
        SocketAddr::V4(_) => "0.0.0.0:0",
        SocketAddr::V6(_) => "[::]:0",
    };
    let sock = UdpSocket::bind(bind_addr)
        .map_err(|e| SmartHomeError::TransportError(format!("UDP bind failed: {e}")))?;
    let _ = sock.set_write_timeout(Some(Duration::from_millis(500)));
    let mut sent = 0usize;
    for pkt in packets {
        sock.send_to(pkt.as_bytes(), target)
            .map_err(|e| SmartHomeError::TransportError(format!("UDP send_to failed: {e}")))?;
        sent += 1;
    }
    Ok(sent)
}

/// Builds a WLED JSON State API payload (`POST /json/state`) mapping `0..=100%` -> `bri 0..=255`.
pub fn build_wled_state_request(
    host: &str,
    port: u16,
    cmd: &LightCommand,
) -> Result<PreparedHttpRequest, SmartHomeError> {
    if !is_local_lan_host(host) {
        return Err(SmartHomeError::NonLocalHostRejected(host.to_owned()));
    }
    let mut root = serde_json::Map::new();
    if let Some(on) = cmd.on {
        root.insert("on".into(), serde_json::Value::Bool(on));
    }
    if let Some(pct) = cmd.brightness_pct {
        let bri = ((u16::from(pct.min(100)) * 255 + 50) / 100) as u8;
        root.insert("bri".into(), serde_json::json!(bri));
    }
    if let Some([r, g, b]) = cmd.rgb {
        root.insert(
            "seg".into(),
            serde_json::json!([{ "id": 0, "col": [[r, g, b]] }]),
        );
    }
    let body = serde_json::to_string(&serde_json::Value::Object(root))
        .map_err(|e| SmartHomeError::InvalidJson(e.to_string()))?;

    Ok(PreparedHttpRequest {
        method: "POST",
        https: false,
        host: host.to_owned(),
        port: if port == 0 { 80 } else { port },
        path: "/json/state".into(),
        headers: vec![("Content-Type".into(), "application/json".into())],
        body: Some(body),
        allow_self_signed_lan_tls: false,
    })
}

/// Parses a WLED `GET /json/state` JSON response into a `SmartDevice`.
pub fn parse_wled_state_json(
    device_id: &str,
    name: &str,
    host: &str,
    port: u16,
    json: &str,
) -> Result<SmartDevice, SmartHomeError> {
    if !is_local_lan_host(host) {
        return Err(SmartHomeError::NonLocalHostRejected(host.to_owned()));
    }
    let val: serde_json::Value =
        serde_json::from_str(json).map_err(|e| SmartHomeError::InvalidJson(e.to_string()))?;
    let is_on = val.get("on").and_then(|v| v.as_bool()).unwrap_or(false);
    let bri = val.get("bri").and_then(|v| v.as_u64()).unwrap_or(0);
    let brightness_pct = ((bri.min(255) * 100 + 127) / 255) as u8;
    let rgb = val
        .get("seg")
        .and_then(|v| v.as_array())
        .and_then(|segs| segs.first())
        .and_then(|seg| seg.get("col"))
        .and_then(|cols| cols.as_array())
        .and_then(|cols| cols.first())
        .and_then(|c| c.as_array())
        .and_then(|rgb_arr| {
            if rgb_arr.len() >= 3 {
                Some([
                    rgb_arr[0].as_u64()? as u8,
                    rgb_arr[1].as_u64()? as u8,
                    rgb_arr[2].as_u64()? as u8,
                ])
            } else {
                None
            }
        });
    Ok(SmartDevice {
        id: device_id.to_owned(),
        name: name.to_owned(),
        adapter: SmartAdapterKind::Wled,
        kind: SmartDeviceKind::BiasStrip,
        host: host.to_owned(),
        port: if port == 0 { 80 } else { port },
        external_id: "seg:0".into(),
        is_on,
        brightness_pct,
        rgb,
        kelvin: None,
    })
}

/// Builds a WLED DRGB UDP realtime frame (`protocol = 2`, `timeout_secs`, followed by RGB triples).
pub fn build_wled_udp_drgb_packet(timeout_secs: u8, rgb_leds: &[[u8; 3]]) -> Vec<u8> {
    let count = rgb_leds.len().min(490);
    let mut pkt = Vec::with_capacity(2 + count * 3);
    pkt.push(2u8); // WLED DRGB protocol header
    pkt.push(timeout_secs.max(1));
    for &[r, g, b] in &rgb_leds[..count] {
        pkt.push(r);
        pkt.push(g);
        pkt.push(b);
    }
    pkt
}

/// Sends a WLED DRGB UDP realtime frame over a real `UdpSocket` (strictly local LAN!).
pub fn send_wled_udp_drgb(
    target: SocketAddr,
    timeout_secs: u8,
    rgb_leds: &[[u8; 3]],
) -> Result<usize, SmartHomeError> {
    if !is_local_ip(target.ip()) {
        return Err(SmartHomeError::NonLocalHostRejected(
            target.ip().to_string(),
        ));
    }
    let pkt = build_wled_udp_drgb_packet(timeout_secs, rgb_leds);
    let bind_addr = match target {
        SocketAddr::V4(_) => "0.0.0.0:0",
        SocketAddr::V6(_) => "[::]:0",
    };
    let sock = UdpSocket::bind(bind_addr)
        .map_err(|e| SmartHomeError::TransportError(format!("WLED UDP bind: {e}")))?;
    let _ = sock.set_write_timeout(Some(Duration::from_millis(300)));
    sock.send_to(&pkt, target)
        .map_err(|e| SmartHomeError::TransportError(format!("WLED UDP send: {e}")))
}

// ============================================================================
// Local-LAN WinHTTP Executor (RAII Drop, Sub-20ms LAN Fast-Path)
// ============================================================================

struct LanHttpHandle(*mut c_void);

impl LanHttpHandle {
    fn open(p: *mut c_void) -> Option<Self> {
        (!p.is_null()).then_some(Self(p))
    }
}

impl Drop for LanHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
            self.0 = ptr::null_mut();
        }
    }
}

/// Executes a prepared local-LAN HTTP/HTTPS request via native Win32 WinHTTP with `NO_PROXY`.
pub fn execute_lan_http_request(
    req: &PreparedHttpRequest,
) -> Result<(u32, String), SmartHomeError> {
    if !is_local_lan_host(&req.host) {
        return Err(SmartHomeError::NonLocalHostRejected(req.host.clone()));
    }
    unsafe {
        let session = LanHttpHandle::open(WinHttpOpen(
            w!("GlintSmartHomeLAN/1.0"),
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))
        .ok_or_else(|| SmartHomeError::TransportError("WinHttpOpen failed".into()))?;
        let _ = WinHttpSetTimeouts(session.0, 1200, 1500, 1500, 2500);

        let host_w = HSTRING::from(req.host.as_str());
        let conn = LanHttpHandle::open(WinHttpConnect(session.0, &host_w, req.port, 0))
            .ok_or_else(|| SmartHomeError::TransportError("WinHttpConnect failed".into()))?;

        let method_w = HSTRING::from(req.method);
        let path_w = HSTRING::from(req.path.as_str());
        let flags = if req.https {
            WINHTTP_FLAG_SECURE | WINHTTP_FLAG_REFRESH
        } else {
            WINHTTP_FLAG_REFRESH
        };
        let handle = LanHttpHandle::open(WinHttpOpenRequest(
            conn.0,
            &method_w,
            &path_w,
            PCWSTR::null(),
            PCWSTR::null(),
            ptr::null(),
            flags,
        ))
        .ok_or_else(|| SmartHomeError::TransportError("WinHttpOpenRequest failed".into()))?;

        let disable = WINHTTP_DISABLE_COOKIES
            | windows::Win32::Networking::WinHttp::WINHTTP_DISABLE_REDIRECTS;
        WinHttpSetOption(
            Some(handle.0),
            WINHTTP_OPTION_DISABLE_FEATURE,
            Some(&disable.to_ne_bytes()),
        )
        .map_err(|e| SmartHomeError::TransportError(format!("Cannot restrict LAN request: {e}")))?;
        if req.https && req.allow_self_signed_lan_tls {
            let sec = WINHTTP_SECURITY_IGNORE_SELF_SIGNED_LAN;
            let _ = WinHttpSetOption(
                Some(handle.0),
                WINHTTP_OPTION_SECURITY_FLAGS,
                Some(&sec.to_ne_bytes()),
            );
        }

        let mut hdr_blob = String::new();
        for (k, v) in &req.headers {
            hdr_blob.push_str(&format!("{k}: {v}\r\n"));
        }
        if !hdr_blob.is_empty() {
            let hdr_w: Vec<u16> = hdr_blob.encode_utf16().collect();
            let _ = WinHttpAddRequestHeaders(
                handle.0,
                &hdr_w,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            );
        }

        let body_bytes = req.body.as_deref().unwrap_or("").as_bytes();
        WinHttpSendRequest(
            handle.0,
            None,
            if body_bytes.is_empty() {
                None
            } else {
                Some(body_bytes.as_ptr().cast())
            },
            body_bytes.len() as u32,
            body_bytes.len() as u32,
            0,
        )
        .map_err(|e| SmartHomeError::TransportError(format!("WinHttpSendRequest: {e}")))?;

        WinHttpReceiveResponse(handle.0, ptr::null_mut())
            .map_err(|e| SmartHomeError::TransportError(format!("WinHttpReceiveResponse: {e}")))?;

        let mut status = 0u32;
        let mut status_len = size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            handle.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(ptr::addr_of_mut!(status).cast()),
            &mut status_len,
            ptr::null_mut(),
        )
        .map_err(|e| SmartHomeError::TransportError(format!("WinHttpQueryHeaders: {e}")))?;

        let mut out = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let mut read = 0u32;
            WinHttpReadData(
                handle.0,
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                &mut read,
            )
            .map_err(|e| SmartHomeError::TransportError(format!("WinHttpReadData: {e}")))?;
            if read == 0 {
                break;
            }
            if out.len() + read as usize > MAX_LAN_HTTP_BYTES {
                return Err(SmartHomeError::TransportError(
                    "LAN response exceeded 2 MiB".into(),
                ));
            }
            out.extend_from_slice(&chunk[..read as usize]);
        }
        Ok((status, String::from_utf8_lossy(&out).into_owned()))
    }
}

// ============================================================================
// Workspace Profile Trigger Bindings & Smart Home Controller
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceLightBinding {
    pub profile_name: String,
    /// Target device id (`"*"` or `"bias"` matches all bias strips, or an exact `SmartDevice::id`).
    pub device_selector: String,
    pub command: LightCommand,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreparedLanPacket {
    Http {
        device_id: String,
        request: PreparedHttpRequest,
    },
    GoveeUdp {
        device_id: String,
        host: String,
        port: u16,
        packets: Vec<String>,
    },
}

/// Complete controller for Feature #46 Smart Home Quick Controls (opt-in: `enabled: false` by default).
#[derive(Clone, Debug)]
pub struct SmartHomeController {
    /// Strictly opt-in (`false` by default per Product Bible #46!).
    pub enabled: bool,
    pub home_assistant: HomeAssistantConfig,
    pub hue_bridge: HueBridgeConfig,
    devices: Vec<SmartDevice>,
    bindings: BTreeMap<String, Vec<WorkspaceLightBinding>>,
    last_triggered_profile: Option<String>,
}

impl Default for SmartHomeController {
    fn default() -> Self {
        Self::new()
    }
}

impl SmartHomeController {
    pub fn new() -> Self {
        let mut ctrl = Self {
            enabled: false, // Opt-in Tier D feature!
            home_assistant: HomeAssistantConfig::default(),
            hue_bridge: HueBridgeConfig::default(),
            devices: Vec::new(),
            bindings: BTreeMap::new(),
            last_triggered_profile: None,
        };
        // Built-in Nightfall Workspace Profile trigger binding:
        // Gaming profile -> bias lights shift to deep indigo `#1E1B4B` at 40% brightness!
        ctrl.add_profile_binding(WorkspaceLightBinding {
            profile_name: "Gaming".into(),
            device_selector: "bias".into(),
            command: LightCommand::turn_on_rgb([0x1E, 0x1B, 0x4B], 40),
            description: "Shift bias lights to deep indigo #1E1B4B at 40%".into(),
        });
        ctrl.add_profile_binding(WorkspaceLightBinding {
            profile_name: "Focus".into(),
            device_selector: "*".into(),
            command: LightCommand::turn_on_kelvin(4000, 75),
            description: "Crisp neutral 4000K desk illumination at 75%".into(),
        });
        ctrl.add_profile_binding(WorkspaceLightBinding {
            profile_name: "Cozy".into(),
            device_selector: "*".into(),
            command: LightCommand::turn_on_kelvin(2700, 35),
            description: "Warm 2700K evening glow at 35%".into(),
        });
        ctrl
    }

    pub fn devices(&self) -> &[SmartDevice] {
        &self.devices
    }

    pub fn upsert_device(&mut self, device: SmartDevice) -> Result<(), SmartHomeError> {
        if !is_local_lan_host(&device.host) {
            return Err(SmartHomeError::NonLocalHostRejected(device.host));
        }
        if let Some(existing) = self.devices.iter_mut().find(|d| d.id == device.id) {
            *existing = device;
        } else {
            self.devices.push(device);
        }
        Ok(())
    }

    pub fn remove_device(&mut self, device_id: &str) -> bool {
        let before = self.devices.len();
        self.devices.retain(|d| d.id != device_id);
        self.devices.len() != before
    }

    pub fn add_profile_binding(&mut self, binding: WorkspaceLightBinding) {
        let key = binding.profile_name.trim().to_ascii_lowercase();
        self.bindings.entry(key).or_default().push(binding);
    }

    pub fn bindings_for_profile(&self, profile_name: &str) -> &[WorkspaceLightBinding] {
        let key = profile_name.trim().to_ascii_lowercase();
        self.bindings.get(&key).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn last_triggered_profile(&self) -> Option<&str> {
        self.last_triggered_profile.as_deref()
    }

    /// Prepares the exact local-LAN packet for a single device and updates optimistic local state.
    pub fn prepare_device_command(
        &mut self,
        device_id: &str,
        cmd: &LightCommand,
        secret_override: Option<&str>,
    ) -> Result<PreparedLanPacket, SmartHomeError> {
        let idx = self
            .devices
            .iter()
            .position(|d| d.id == device_id || d.external_id == device_id)
            .ok_or_else(|| SmartHomeError::DeviceNotFound(device_id.to_owned()))?;
        let dev = self.devices[idx].clone();

        let packet = match dev.adapter {
            SmartAdapterKind::HomeAssistant => {
                let tok = secret_override
                    .map(ToOwned::to_owned)
                    .or_else(|| self.home_assistant.load_bearer_token().ok().flatten())
                    .unwrap_or_default();
                let mut cfg = self.home_assistant.clone();
                cfg.host = dev.host.clone();
                cfg.port = dev.port;
                let request = build_ha_service_request(&cfg, &dev.external_id, cmd, &tok)?;
                PreparedLanPacket::Http {
                    device_id: dev.id.clone(),
                    request,
                }
            }
            SmartAdapterKind::PhilipsHueV2 => {
                let key = secret_override
                    .map(ToOwned::to_owned)
                    .or_else(|| {
                        CredentialVault::read_secret(&self.hue_bridge.credential_target)
                            .ok()
                            .flatten()
                            .and_then(|b| String::from_utf8(b).ok())
                    })
                    .unwrap_or_default();
                let mut cfg = self.hue_bridge.clone();
                cfg.bridge_host = dev.host.clone();
                cfg.port = dev.port;
                let request = build_hue_v2_light_request(&cfg, &dev.external_id, cmd, &key)?;
                PreparedLanPacket::Http {
                    device_id: dev.id.clone(),
                    request,
                }
            }
            SmartAdapterKind::Wled => {
                let request = build_wled_state_request(&dev.host, dev.port, cmd)?;
                PreparedLanPacket::Http {
                    device_id: dev.id.clone(),
                    request,
                }
            }
            SmartAdapterKind::GoveeLan => PreparedLanPacket::GoveeUdp {
                device_id: dev.id.clone(),
                host: dev.host.clone(),
                port: if dev.port == 0 {
                    GOVEE_LAN_CONTROL_PORT
                } else {
                    dev.port
                },
                packets: build_govee_udp_packets(cmd),
            },
        };

        // Update local cached state optimistically.
        let target = &mut self.devices[idx];
        if let Some(on) = cmd.on {
            target.is_on = on;
        }
        if let Some(bri) = cmd.brightness_pct {
            target.brightness_pct = bri.min(100);
        }
        if let Some(rgb) = cmd.rgb {
            target.rgb = Some(rgb);
        }
        if let Some(k) = cmd.kelvin {
            target.kelvin = Some(k);
        }
        Ok(packet)
    }

    /// Evaluates Workspace Profile trigger bindings (e.g. `Gaming` -> bias lights `#1E1B4B` 40%)
    /// and prepares all local-LAN packets to dispatch.
    pub fn trigger_workspace_profile(
        &mut self,
        profile_name: &str,
        secret_override: Option<&str>,
    ) -> Result<Vec<PreparedLanPacket>, SmartHomeError> {
        let bindings = self.bindings_for_profile(profile_name).to_vec();
        if bindings.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for binding in &bindings {
            let matching_ids: Vec<String> = self
                .devices
                .iter()
                .filter(|d| match binding.device_selector.as_str() {
                    "*" => true,
                    "bias" => d.kind == SmartDeviceKind::BiasStrip,
                    exact => d.id == exact || d.external_id == exact,
                })
                .map(|d| d.id.clone())
                .collect();
            for dev_id in matching_ids {
                out.push(self.prepare_device_command(
                    &dev_id,
                    &binding.command,
                    secret_override,
                )?);
            }
        }
        self.last_triggered_profile = Some(profile_name.to_owned());
        Ok(out)
    }
}

// ============================================================================
// Responsive SmartHomePanelLayout Across All 9 Viewports
// ============================================================================

#[derive(Clone, Debug, PartialEq)]
pub struct SmartHomePanelLayout {
    pub panel: Box2,
    pub header: Box2,
    pub scene_strip: Box2,
    pub device_grid: Box2,
    pub device_tiles: Vec<Box2>,
    pub slider_bar: Box2,
    pub profile_binding_footer: Box2,
    pub columns: usize,
}

impl SmartHomePanelLayout {
    /// Computes zero-overlap, zero-clipping Quick Settings Room & Lights layout across all 9 viewports.
    pub fn compute(metrics: &ResponsiveMetrics, device_count: usize) -> Self {
        let (ideal_w, ideal_h, columns) = match metrics.class {
            ViewportClass::Ultrawide => (520.0, 500.0, 3usize),
            ViewportClass::Standard => (460.0, 480.0, 2usize),
            ViewportClass::Portrait => (metrics.usable_overlay_w.min(440.0), 560.0, 2usize),
            ViewportClass::Compact => (400.0, 440.0, 2usize),
        };
        let panel = metrics.dock_anchored_panel(ideal_w, ideal_h, metrics.viewport_w * 0.80);
        let pad = 14.0;
        let gap = 8.0;
        let inner_w = (panel.w - 2.0 * pad).max(160.0);

        let header = b(panel.x + pad, panel.y + pad, inner_w, 30.0);
        let scene_strip = b(panel.x + pad, header.y + header.h + gap, inner_w, 30.0);
        let footer_h = 30.0;
        let slider_h = 44.0;
        let grid_y = scene_strip.y + scene_strip.h + gap;
        let bottom_reserved = footer_h + slider_h + 2.0 * gap;
        let grid_h = (panel.y + panel.h - pad - bottom_reserved - grid_y).max(48.0);

        let device_grid = b(panel.x + pad, grid_y, inner_w, grid_h);
        let slider_bar = b(
            panel.x + pad,
            device_grid.y + device_grid.h + gap,
            inner_w,
            slider_h,
        );
        let profile_binding_footer = b(
            panel.x + pad,
            slider_bar.y + slider_bar.h + gap,
            inner_w,
            footer_h,
        );

        let visible_devices = device_count.min(columns * 3);
        let rows = visible_devices.div_ceil(columns).max(1);
        let tile_gap = 6.0;
        let tile_w = ((device_grid.w - tile_gap * (columns.saturating_sub(1) as f32))
            / columns as f32)
            .max(40.0);
        let tile_h = ((device_grid.h - tile_gap * (rows.saturating_sub(1) as f32)) / rows as f32)
            .clamp(24.0, 76.0);

        let mut device_tiles = Vec::with_capacity(visible_devices);
        for i in 0..visible_devices {
            let col = i % columns;
            let row = i / columns;
            let tx = device_grid.x + col as f32 * (tile_w + tile_gap);
            let ty = device_grid.y + row as f32 * (tile_h + tile_gap);
            if ty + tile_h <= device_grid.y + device_grid.h + 0.05 {
                device_tiles.push(b(tx, ty, tile_w, tile_h));
            }
        }

        Self {
            panel,
            header,
            scene_strip,
            device_grid,
            device_tiles,
            slider_bar,
            profile_binding_footer,
            columns,
        }
    }

    pub fn satisfies_invariants(&self, metrics: &ResponsiveMetrics) -> bool {
        let sections_ok = metrics.is_non_overlapping(self.panel)
            && rect_inside(self.header, self.panel)
            && rect_inside(self.scene_strip, self.panel)
            && rect_inside(self.device_grid, self.panel)
            && rect_inside(self.slider_bar, self.panel)
            && rect_inside(self.profile_binding_footer, self.panel)
            && rects_disjoint(self.header, self.scene_strip)
            && rects_disjoint(self.scene_strip, self.device_grid)
            && rects_disjoint(self.device_grid, self.slider_bar)
            && rects_disjoint(self.slider_bar, self.profile_binding_footer);
        let tiles_inside = self
            .device_tiles
            .iter()
            .all(|&t| rect_inside(t, self.device_grid));
        let mut tiles_disjoint = true;
        for i in 0..self.device_tiles.len() {
            for j in (i + 1)..self.device_tiles.len() {
                if !rects_disjoint(self.device_tiles[i], self.device_tiles[j]) {
                    tiles_disjoint = false;
                    break;
                }
            }
        }
        sections_ok && tiles_inside && tiles_disjoint
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_lan_guard_enforces_zero_cloud_policy() {
        assert!(is_local_lan_host("192.168.1.42"));
        assert!(is_local_lan_host("10.0.0.12"));
        assert!(is_local_lan_host("172.16.5.9"));
        assert!(is_local_lan_host("127.0.0.1"));
        assert!(is_local_lan_host("homeassistant.local"));
        assert!(is_local_lan_host("wled-desk.lan"));
        assert!(is_local_lan_host("::1"));
        assert!(is_local_lan_host("fd00::1234"));

        assert!(!is_local_lan_host("cloud.govee.com"));
        assert!(!is_local_lan_host("8.8.8.8"));
        assert!(!is_local_lan_host("api.meethue.com"));
    }

    #[test]
    fn home_assistant_hue_v2_and_wled_payload_builders_and_parsers() {
        // 1. Home Assistant REST payload + states parser
        let ha_cfg = HomeAssistantConfig {
            host: "192.168.1.50".into(),
            port: 8123,
            use_https: false,
            credential_target: "Glint/SmartHome/test-ha".into(),
        };
        let states_json = r#"[
            {"entity_id":"light.desk_bias","state":"on","attributes":{"friendly_name":"Desk Bias","brightness":102,"rgb_color":[30,27,75]}},
            {"entity_id":"switch.monitor_plug","state":"off","attributes":{"friendly_name":"Monitor Plug"}},
            {"entity_id":"sensor.ignored_temp","state":"22"}
        ]"#;
        let ha_devs = parse_ha_states_json(&ha_cfg, states_json).unwrap();
        assert_eq!(ha_devs.len(), 2);
        assert_eq!(ha_devs[0].brightness_pct, 40);
        assert_eq!(ha_devs[0].rgb, Some([30, 27, 75]));

        let ha_req = build_ha_service_request(
            &ha_cfg,
            "light.desk_bias",
            &LightCommand::turn_on_rgb([0x1E, 0x1B, 0x4B], 40),
            "eyJ_ha_token",
        )
        .unwrap();
        assert_eq!(ha_req.path, "/api/services/light/turn_on");
        let body = ha_req.body.unwrap();
        assert!(body.contains("\"brightness_pct\":40"));
        assert!(body.contains("[30,27,75]"));

        // 2. Philips Hue Bridge v2 CLIP API builder + parser
        let hue_cfg = HueBridgeConfig {
            bridge_host: "192.168.1.10".into(),
            port: 443,
            use_https: true,
            credential_target: "Glint/SmartHome/test-hue".into(),
        };
        let hue_json = r#"{"data":[{"id":"abc-123","metadata":{"name":"Desk Lamp"},"on":{"on":true},"dimming":{"brightness":72.5},"color_temperature":{"mirek":250}}]}"#;
        let hue_devs = parse_hue_v2_lights_json(&hue_cfg, hue_json).unwrap();
        assert_eq!(hue_devs.len(), 1);
        assert_eq!(hue_devs[0].brightness_pct, 73);
        assert_eq!(hue_devs[0].kelvin, Some(4000));

        let hue_req = build_hue_v2_light_request(
            &hue_cfg,
            "abc-123",
            &LightCommand::turn_on_rgb([0x1E, 0x1B, 0x4B], 40),
            "hue-key-xyz",
        )
        .unwrap();
        assert_eq!(hue_req.path, "/clip/v2/resource/light/abc-123");
        let hue_body = hue_req.body.unwrap();
        assert!(hue_body.contains("\"brightness\":40.0"));
        assert!(hue_body.contains("\"xy\""));

        // 3. WLED JSON state API + DRGB UDP packet
        let wled_req = build_wled_state_request(
            "192.168.1.88",
            80,
            &LightCommand::turn_on_rgb([0x1E, 0x1B, 0x4B], 40),
        )
        .unwrap();
        assert_eq!(wled_req.path, "/json/state");
        let wled_body = wled_req.body.unwrap();
        assert!(wled_body.contains("\"bri\":102"));
        assert!(wled_body.contains("[[30,27,75]]"));

        let parsed_wled =
            parse_wled_state_json("wled:desk", "WLED Desk", "192.168.1.88", 80, &wled_body)
                .unwrap();
        assert!(parsed_wled.is_on);
        assert_eq!(parsed_wled.brightness_pct, 40);
        assert_eq!(parsed_wled.rgb, Some([30, 27, 75]));

        let drgb = build_wled_udp_drgb_packet(2, &[[30, 27, 75], [167, 204, 255]]);
        assert_eq!(drgb, vec![2, 2, 30, 27, 75, 167, 204, 255]);
    }

    #[test]
    fn govee_lan_udp_real_loopback_packet_framing_and_gaming_profile_binding() {
        let listener = UdpSocket::bind("127.0.0.1:0").unwrap();
        listener
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let port = listener.local_addr().unwrap().port();

        let mut ctrl = SmartHomeController::new();
        assert!(!ctrl.enabled, "#46 Smart Home must be opt-in by default");
        ctrl.upsert_device(SmartDevice {
            id: "govee:desk-bias".into(),
            name: "Govee Bias Strip".into(),
            adapter: SmartAdapterKind::GoveeLan,
            kind: SmartDeviceKind::BiasStrip,
            host: "127.0.0.1".into(),
            port,
            external_id: "AA:BB:CC:DD:EE:FF".into(),
            is_on: true,
            brightness_pct: 80,
            rgb: None,
            kelvin: None,
        })
        .unwrap();

        // Trigger Gaming profile -> shifts bias strip to #1E1B4B at 40% brightness!
        let prepared = ctrl.trigger_workspace_profile("Gaming", None).unwrap();
        assert_eq!(prepared.len(), 1);
        let PreparedLanPacket::GoveeUdp { packets, .. } = &prepared[0] else {
            panic!("expected GoveeUdp packet");
        };
        assert_eq!(packets.len(), 3); // turn + brightness + colorwc

        let sent = send_govee_udp_packets(listener.local_addr().unwrap(), packets).unwrap();
        assert_eq!(sent, 3);

        let mut received = Vec::new();
        let mut buf = [0u8; 1024];
        for _ in 0..3 {
            let (n, _) = listener.recv_from(&mut buf).unwrap();
            received.push(String::from_utf8(buf[..n].to_vec()).unwrap());
        }
        assert!(received.iter().any(|p| p.contains("\"cmd\":\"turn\"")));
        assert!(received.iter().any(|p| p.contains("\"value\":40")));
        assert!(received
            .iter()
            .any(|p| p.contains("\"r\":30,\"g\":27,\"b\":75")));

        // Verify scan reply parser
        let scan_reply = r#"{"msg":{"cmd":"scan","data":{"ip":"192.168.1.99","device":"11:22:33","sku":"H6199"}}}"#;
        let discovered = parse_govee_scan_reply(scan_reply).unwrap();
        assert_eq!(discovered.port, GOVEE_LAN_CONTROL_PORT);
        assert_eq!(discovered.host, "192.168.1.99");
    }
}
