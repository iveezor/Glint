//! Feature #3: Glint Audio Studio & Per-App Routing Matrix.
//!
//! Native Rust + Win32 Core Audio (WASAPI) controller providing:
//! - Real `IMMDeviceEnumerator`, `IAudioEndpointVolume`, `IAudioSessionManager2`, and
//!   `IAudioMeterInformation` stereo/peak VU metering — polled **strictly** while the Audio Studio
//!   panel is open (`0% CPU` when closed).
//! - Inline default output/input device switching via the `IPolicyConfig` COM interface
//!   (`CLSID {870af99c-171d-4f9e-af0d-e63df40c2bc9}`, `IID {f8679f50-850a-41cf-9c72-430f290290c8}`)
//!   with automatic `IPolicyConfigVista` fallback and safe `ms-settings:apps-volume` fallback.
//! - Per-app session volume, mute, live VU peak metering, and per-app output routing matrix
//!   via Windows AudioPolicyConfig, with session identity and preference readback.
//! - Global `Ctrl+Shift+M` Hardware Mic Guard toggling `eCapture` mute + live mic peak meter.
//! - Responsive Nightfall Audio Studio panel layout guaranteed non-overlapping across all 9
//!   viewport / DPI profiles.

use crate::{
    paint::{b, Box2},
    shell,
    theme_studio::ResponsiveMetrics,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    ffi::c_void,
    fs, io,
    path::{Path, PathBuf},
    ptr::null,
};
use windows::{
    core::{IUnknown, Interface, BSTR, GUID, HRESULT, HSTRING, PCWSTR, PWSTR},
    Win32::{
        Devices::FunctionDiscovery::{PKEY_Device_DeviceDesc, PKEY_Device_FriendlyName},
        Foundation::{CloseHandle, E_FAIL, RPC_E_CHANGED_MODE, S_FALSE, S_OK},
        Media::Audio::{
            eCapture, eCommunications, eConsole, eMultimedia, eRender, AudioSessionStateActive,
            AudioSessionStateExpired, EDataFlow, ERole,
            Endpoints::{IAudioEndpointVolume, IAudioMeterInformation},
            IAudioSessionControl2, IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator,
            ISimpleAudioVolume, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
        },
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
                COINIT_MULTITHREADED, STGM_READ,
            },
            Threading::{
                OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION,
            },
        },
    },
};

const APP_ROUTES_FILENAME: &str = "audio-routes.json";
pub const WINDOWS_APP_VOLUME_URI: &str = "ms-settings:apps-volume";
pub const MIC_GUARD_HOTKEY: &str = "Ctrl+Shift+M";

// `CPolicyConfigClient`: {870af99c-171d-4f9e-af0d-e63df40c2bc9}
const CLSID_POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
// `IPolicyConfig` (Win7/10/11): {f8679f50-850a-41cf-9c72-430f290290c8}
const IID_IPOLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);

// `CPolicyConfigVistaClient`: {294935ce-f637-4e7c-a41b-ab255460b862}
const CLSID_POLICY_CONFIG_VISTA_CLIENT: GUID =
    GUID::from_u128(0x294935ce_f637_4e7c_a41b_ab255460b862);
// `IPolicyConfigVista`: {568b9108-44bf-40b4-9006-86afe5b5a620}
const IID_IPOLICY_CONFIG_VISTA: GUID = GUID::from_u128(0x568b9108_44bf_40b4_9006_86afe5b5a620);

/// Direction of an audio endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndpointFlow {
    Render,
    Capture,
}

impl EndpointFlow {
    fn to_win32(self) -> EDataFlow {
        match self {
            Self::Render => eRender,
            Self::Capture => eCapture,
        }
    }
}

/// Core Audio default endpoint role.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndpointRole {
    Console,
    Multimedia,
    Communications,
}

impl EndpointRole {
    fn to_win32(self) -> ERole {
        match self {
            Self::Console => eConsole,
            Self::Multimedia => eMultimedia,
            Self::Communications => eCommunications,
        }
    }
}

/// Live stereo/peak VU meter reading (`0.0..=1.0`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct VuReading {
    pub peak: f32,
    pub left: f32,
    pub right: f32,
    pub channels: u32,
}

impl VuReading {
    pub fn zero() -> Self {
        Self::default()
    }

    /// Smoothed visual display value in `0.0..=1.0` with subtle perceptual boost.
    pub fn visual_level(v: f32) -> f32 {
        if !v.is_finite() || v <= 0.0 {
            0.0
        } else {
            v.clamp(0.0, 1.0).powf(0.65)
        }
    }
}

/// Active Core Audio endpoint descriptor (speaker, headset, microphone, HDMI monitor).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AudioEndpointInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub flow: Option<EndpointFlow>,
    pub volume_pct: u8,
    pub muted: bool,
    pub is_default_multimedia: bool,
    pub is_default_communications: bool,
    pub vu: VuReading,
}

/// Active per-application WASAPI playback session with optional output route override.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AppAudioSession {
    pub session_id: String,
    pub pid: u32,
    pub app_name: String,
    pub process_name: String,
    pub volume_pct: u8,
    pub muted: bool,
    pub active: bool,
    pub vu: VuReading,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routed_device_id: Option<String>,
}

/// Result of toggling the `Ctrl+Shift+M` Hardware Mic Guard.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MicGuardState {
    pub muted: bool,
    pub endpoint_id: Option<String>,
    pub endpoint_name: String,
    pub applied_to_hardware: bool,
}

/// Result of attempting to switch a default endpoint or route an app via `IPolicyConfig`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicySwitchResult {
    pub applied_native: bool,
    pub used_fallback: bool,
    pub fallback_uri: Option<String>,
    pub detail: String,
}

/// Persisted per-app routing matrix keyed by normalized process/app identifier.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppRoutingMatrix {
    #[serde(default)]
    pub routes_by_process: BTreeMap<String, String>,
    #[serde(default)]
    pub routes_by_pid: BTreeMap<u32, String>,
}

impl AppRoutingMatrix {
    pub fn storage_path() -> PathBuf {
        shell::data_file(APP_ROUTES_FILENAME)
    }

    pub fn load_from(path: &Path) -> io::Result<Self> {
        let raw = fs::read_to_string(path)?;
        serde_json::from_str(&raw).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let Some(parent) = path.parent() else {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid path"));
        };
        fs::create_dir_all(parent)?;
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).map_err(|_| io::Error::other("randomness unavailable"))?;
        let tmp = parent.join(format!(
            "{APP_ROUTES_FILENAME}.{}.{:016x}.tmp",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));
        fs::write(&tmp, json.as_bytes())?;
        if fs::rename(&tmp, path).is_ok() {
            return Ok(());
        }
        let res = fs::write(path, json.as_bytes());
        let _ = fs::remove_file(&tmp);
        res
    }

    pub fn set_route(&mut self, pid: u32, process_name: Option<&str>, device_id: String) {
        if pid != 0 {
            self.routes_by_pid.insert(pid, device_id.clone());
        }
        if let Some(proc_name) = process_name {
            let norm = normalize_process_key(proc_name);
            if !norm.is_empty() {
                self.routes_by_process.insert(norm, device_id);
            }
        }
    }

    pub fn route_for(&self, pid: u32, process_name: &str) -> Option<&str> {
        if let Some(dev) = self.routes_by_pid.get(&pid) {
            return Some(dev.as_str());
        }
        let norm = normalize_process_key(process_name);
        self.routes_by_process.get(&norm).map(String::as_str)
    }

    pub fn clear_route(&mut self, pid: u32, process_name: Option<&str>) {
        self.routes_by_pid.remove(&pid);
        if let Some(proc_name) = process_name {
            let norm = normalize_process_key(proc_name);
            self.routes_by_process.remove(&norm);
        }
    }
}

/// Complete live snapshot consumed by the Glint Audio Studio UI surface.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AudioStudioSnapshot {
    pub outputs: Vec<AudioEndpointInfo>,
    pub inputs: Vec<AudioEndpointInfo>,
    pub sessions: Vec<AppAudioSession>,
    pub default_output_id: Option<String>,
    pub default_input_id: Option<String>,
    pub mic_muted: bool,
    pub mic_peak: f32,
    pub noise_gate_enabled: bool,
    pub auto_gain_enabled: bool,
    pub panel_open: bool,
    pub vu_poll_active: bool,
    pub vu_poll_count: u64,
}

/// Stateful controller for Feature #3 Glint Audio Studio & Per-App Routing Matrix.
pub struct AudioStudioController {
    panel_open: bool,
    noise_gate_enabled: bool,
    auto_gain_enabled: bool,
    mic_muted: bool,
    mic_peak: f32,
    default_output_id: Option<String>,
    default_input_id: Option<String>,
    outputs: Vec<AudioEndpointInfo>,
    inputs: Vec<AudioEndpointInfo>,
    sessions: Vec<AppAudioSession>,
    routing: AppRoutingMatrix,
    vu_poll_count: u64,
    last_error: Option<String>,
}

impl Default for AudioStudioController {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioStudioController {
    pub fn new() -> Self {
        let routing =
            AppRoutingMatrix::load_from(&AppRoutingMatrix::storage_path()).unwrap_or_default();
        Self::with_routing(routing)
    }

    pub(super) fn with_routing(routing: AppRoutingMatrix) -> Self {
        Self {
            panel_open: false,
            noise_gate_enabled: false,
            auto_gain_enabled: false,
            mic_muted: false,
            mic_peak: 0.0,
            default_output_id: None,
            default_input_id: None,
            outputs: Vec::new(),
            inputs: Vec::new(),
            sessions: Vec::new(),
            routing,
            vu_poll_count: 0,
            last_error: None,
        }
    }

    pub fn is_panel_open(&self) -> bool {
        self.panel_open
    }

    pub fn set_panel_open(&mut self, open: bool) {
        self.panel_open = open;
        if !open {
            // Immediately zero cached meters when closed so UI shows calm idle state and 0% CPU.
            self.mic_peak = 0.0;
            for ep in &mut self.outputs {
                ep.vu = VuReading::zero();
            }
            for ep in &mut self.inputs {
                ep.vu = VuReading::zero();
            }
            for s in &mut self.sessions {
                s.vu = VuReading::zero();
            }
        }
    }

    pub fn vu_poll_count(&self) -> u64 {
        self.vu_poll_count
    }

    pub fn mic_muted(&self) -> bool {
        self.mic_muted
    }

    pub fn set_noise_gate(&mut self, enabled: bool) {
        self.noise_gate_enabled = enabled;
    }

    pub fn set_auto_gain(&mut self, enabled: bool) {
        self.auto_gain_enabled = enabled;
    }

    pub fn routing_matrix(&self) -> &AppRoutingMatrix {
        &self.routing
    }

    pub fn routing_matrix_mut(&mut self) -> &mut AppRoutingMatrix {
        &mut self.routing
    }

    /// Performs a full endpoint + session refresh from live Core Audio WASAPI.
    /// VU meters are read ONLY when `self.panel_open` is `true` (`0% CPU` when closed!).
    pub fn refresh_live(&mut self) -> Result<AudioStudioSnapshot, String> {
        let include_meters = self.panel_open;
        let _com = ComGuard::enter();
        let enumerator = create_enumerator().map_err(|e| {
            let msg = format!("IMMDeviceEnumerator unavailable: {e}");
            self.last_error = Some(msg.clone());
            msg
        })?;

        let outputs = enumerate_endpoints_with(&enumerator, EndpointFlow::Render, include_meters);
        let inputs = enumerate_endpoints_with(&enumerator, EndpointFlow::Capture, include_meters);
        let sessions = enumerate_sessions_with(&enumerator, include_meters);

        self.default_output_id = outputs
            .iter()
            .find(|e| e.is_default_multimedia)
            .map(|e| e.id.clone());
        self.default_input_id = inputs
            .iter()
            .find(|e| e.is_default_multimedia)
            .or_else(|| inputs.iter().find(|e| e.is_default_communications))
            .map(|e| e.id.clone());

        if let Some(mic) = inputs
            .iter()
            .find(|e| Some(e.id.as_str()) == self.default_input_id.as_deref())
        {
            self.mic_muted = mic.muted;
            self.mic_peak = if include_meters { mic.vu.peak } else { 0.0 };
        }

        self.outputs = outputs;
        self.inputs = inputs;
        self.sessions = sessions;
        if include_meters {
            self.vu_poll_count = self.vu_poll_count.saturating_add(1);
        }
        self.last_error = None;
        Ok(self.snapshot())
    }

    /// Lightweight 30Hz VU-meter poll. Strictly a no-op (`false`, 0 COM calls, 0% CPU) when closed!
    pub fn poll_vu_meters_if_open(&mut self) -> bool {
        if !self.panel_open {
            return false;
        }
        let _com = ComGuard::enter();
        let Ok(enumerator) = create_enumerator() else {
            return false;
        };

        // Update default render output stereo VU meter.
        if let Some(def_out) = self.default_output_id.as_deref() {
            if let Some(vu) = read_endpoint_vu_by_id(&enumerator, def_out) {
                if let Some(ep) = self.outputs.iter_mut().find(|e| e.id == def_out) {
                    ep.vu = vu;
                }
            }
        }
        // Update default capture mic VU meter.
        if let Some(def_in) = self.default_input_id.as_deref() {
            if let Some(vu) = read_endpoint_vu_by_id(&enumerator, def_in) {
                self.mic_peak = vu.peak;
                if let Some(ep) = self.inputs.iter_mut().find(|e| e.id == def_in) {
                    ep.vu = vu;
                }
            }
        }
        // Update active per-app session peaks.
        let session_peaks = read_session_peaks(&enumerator);
        for sess in &mut self.sessions {
            if let Some(vu) = session_peaks.get(&sess.session_id) {
                sess.vu = *vu;
            }
        }
        self.vu_poll_count = self.vu_poll_count.saturating_add(1);
        true
    }

    /// Switches the Windows default output/input device inline via `IPolicyConfig` COM.
    pub fn switch_default_device(&mut self, device_id: &str) -> PolicySwitchResult {
        if device_id.trim().is_empty() {
            return PolicySwitchResult {
                applied_native: false,
                used_fallback: false,
                fallback_uri: None,
                detail: "empty audio device id".into(),
            };
        }
        let res = set_default_endpoint_all_roles(device_id).and_then(|_| {
            let snapshot = self.refresh_live()?;
            if snapshot.outputs.iter().chain(&snapshot.inputs).any(|e| {
                e.id == device_id && e.is_default_multimedia && e.is_default_communications
            }) {
                Ok(())
            } else {
                Err("Windows did not confirm the default endpoint".into())
            }
        });
        match res {
            Ok(()) => PolicySwitchResult {
                applied_native: true,
                used_fallback: false,
                fallback_uri: None,
                detail: format!("Switched default audio device to {device_id}"),
            },
            Err(err) => {
                self.last_error = Some(err.clone());
                PolicySwitchResult {
                    applied_native: false,
                    used_fallback: false,
                    fallback_uri: Some(WINDOWS_APP_VOLUME_URI.into()),
                    detail: format!(
                        "IPolicyConfig fallback ({err}); open {WINDOWS_APP_VOLUME_URI}"
                    ),
                }
            }
        }
    }

    /// Sets volume (`0..=100`) on a specific endpoint ID via `IAudioEndpointVolume`.
    pub fn set_endpoint_volume(&mut self, device_id: &str, percent: u8) -> Result<(), String> {
        let clamped = percent.min(100);
        let _com = ComGuard::enter();
        let enumerator = create_enumerator().map_err(|e| e.to_string())?;
        set_endpoint_volume_with(&enumerator, device_id, clamped)?;
        if let Some(ep) = self
            .outputs
            .iter_mut()
            .chain(self.inputs.iter_mut())
            .find(|e| e.id == device_id)
        {
            ep.volume_pct = clamped;
        }
        Ok(())
    }

    /// Sets volume (`0..=100`) or mute on an active application session via `ISimpleAudioVolume`.
    pub fn set_app_session_volume(&mut self, session_id: &str, percent: u8) -> Result<(), String> {
        let clamped = percent.min(100);
        let _com = ComGuard::enter();
        let enumerator = create_enumerator().map_err(|e| e.to_string())?;
        apply_session_edit(&enumerator, session_id, Some(clamped), None)?;
        if let Some(s) = self
            .sessions
            .iter_mut()
            .find(|s| s.session_id == session_id)
        {
            s.volume_pct = clamped;
        }
        Ok(())
    }

    pub fn set_app_session_mute(&mut self, session_id: &str, muted: bool) -> Result<(), String> {
        let _com = ComGuard::enter();
        let enumerator = create_enumerator().map_err(|e| e.to_string())?;
        apply_session_edit(&enumerator, session_id, None, Some(muted))?;
        if let Some(s) = self
            .sessions
            .iter_mut()
            .find(|s| s.session_id == session_id)
        {
            s.muted = muted;
        }
        Ok(())
    }

    /// Windows owns the persisted preference. A stale local PID mapping is never
    /// evidence of the current route and must not be replayed on a different app.
    pub fn route_app_audio(&mut self, pid: u32, device_id: &str) -> PolicySwitchResult {
        let session = self.sessions.iter().find(|s| s.pid == pid).cloned();
        let result = session
            .ok_or_else(|| "Refresh audio sessions first".to_owned())
            .and_then(|session| set_app_output(&session, Some(device_id)));
        match result {
            Ok(detail) => PolicySwitchResult {
                applied_native: true,
                used_fallback: false,
                fallback_uri: None,
                detail,
            },
            Err(detail) => PolicySwitchResult {
                applied_native: false,
                used_fallback: false,
                fallback_uri: Some(WINDOWS_APP_VOLUME_URI.into()),
                detail,
            },
        }
    }

    /// Global `Ctrl+Shift+M` Hardware Mic Guard: toggles hardware mute on default `eCapture`.
    pub fn toggle_mic_guard(&mut self) -> MicGuardState {
        let _com = ComGuard::enter();
        if let Ok(enumerator) = create_enumerator() {
            if let Ok(state) = toggle_capture_mute_with(&enumerator) {
                self.mic_muted = state.muted;
                if state.muted {
                    self.mic_peak = 0.0;
                }
                if let Some(id) = &state.endpoint_id {
                    self.default_input_id = Some(id.clone());
                    for inp in &mut self.inputs {
                        if inp.id == *id {
                            inp.muted = state.muted;
                        }
                    }
                }
                return state;
            }
        }
        // Keep the last confirmed state on errors or disconnects.
        MicGuardState {
            muted: self.mic_muted,
            endpoint_id: self.default_input_id.clone(),
            endpoint_name: "Microphone".into(),
            applied_to_hardware: false,
        }
    }

    pub fn snapshot(&self) -> AudioStudioSnapshot {
        AudioStudioSnapshot {
            outputs: self.outputs.clone(),
            inputs: self.inputs.clone(),
            sessions: self.sessions.clone(),
            default_output_id: self.default_output_id.clone(),
            default_input_id: self.default_input_id.clone(),
            mic_muted: self.mic_muted,
            mic_peak: self.mic_peak,
            noise_gate_enabled: self.noise_gate_enabled,
            auto_gain_enabled: self.auto_gain_enabled,
            panel_open: self.panel_open,
            vu_poll_active: self.panel_open,
            vu_poll_count: self.vu_poll_count,
        }
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }
}

/// Responsive layout geometry for the Nightfall Audio Studio panel (#3).
#[derive(Clone, Debug, PartialEq)]
pub struct AudioStudioLayout {
    pub panel: Box2,
    pub master_section: Box2,
    pub stereo_vu_left: Box2,
    pub stereo_vu_right: Box2,
    pub apps_viewport: Box2,
    pub mic_guard_strip: Box2,
    pub visible_app_rows: usize,
}

impl AudioStudioLayout {
    /// Computes strictly clamped, zero-overlap Audio Studio geometry for any monitor/DPI.
    pub fn compute(metrics: &ResponsiveMetrics, anchor_x: f32, app_count: usize) -> Self {
        let pad = 16.0_f32;
        let master_h = 112.0_f32;
        let mic_h = 68.0_f32;
        let row_h = 54.0_f32;
        let desired_apps_h = (app_count.clamp(1, 6) as f32) * row_h + 12.0;
        let ideal_h = (pad * 2.0 + master_h + 10.0 + desired_apps_h + 10.0 + mic_h)
            .min(metrics.audio_panel_max_h);
        let panel = metrics.dock_anchored_panel(metrics.audio_panel_w, ideal_h, anchor_x);

        let inner_w = (panel.w - 2.0 * pad).max(160.0);
        let master_section = b(
            panel.x + pad,
            panel.y + pad,
            inner_w,
            master_h.min(panel.h * 0.42),
        );

        let vu_y = master_section.y + master_section.h - 20.0;
        let stereo_vu_left = b(
            master_section.x + 8.0,
            vu_y,
            (inner_w - 16.0).max(80.0),
            5.0,
        );
        let stereo_vu_right = b(
            master_section.x + 8.0,
            vu_y + 8.0,
            (inner_w - 16.0).max(80.0),
            5.0,
        );

        let mic_h_clamped = mic_h.min((panel.h - master_section.h - pad * 2.0).max(40.0));
        let mic_guard_strip = b(
            panel.x + pad,
            panel.y + panel.h - pad - mic_h_clamped,
            inner_w,
            mic_h_clamped,
        );

        let apps_y = master_section.y + master_section.h + 8.0;
        let apps_h = (mic_guard_strip.y - apps_y - 8.0).max(32.0);
        let apps_viewport = b(panel.x + pad, apps_y, inner_w, apps_h);
        let visible_app_rows = ((apps_h / row_h).floor() as usize).max(1);

        Self {
            panel,
            master_section,
            stereo_vu_left,
            stereo_vu_right,
            apps_viewport,
            mic_guard_strip,
            visible_app_rows,
        }
    }
}

// ============================================================================
// Raw COM `IPolicyConfig` / `IPolicyConfigVista` Implementation
// ============================================================================

#[repr(C)]
struct IPolicyConfigVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_mix_format: *const c_void,
    get_device_format: *const c_void,
    reset_device_format: *const c_void,
    set_device_format: *const c_void,
    get_processing_period: *const c_void,
    set_processing_period: *const c_void,
    get_share_mode: *const c_void,
    set_share_mode: *const c_void,
    get_property_value: *const c_void,
    set_property_value: *const c_void,
    set_default_endpoint: unsafe extern "system" fn(*mut c_void, PCWSTR, ERole) -> HRESULT,
    set_endpoint_visibility: unsafe extern "system" fn(*mut c_void, PCWSTR, i32) -> HRESULT,
}

#[repr(C)]
struct IPolicyConfigVistaVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_mix_format: *const c_void,
    get_device_format: *const c_void,
    set_device_format: *const c_void,
    get_processing_period: *const c_void,
    set_processing_period: *const c_void,
    get_share_mode: *const c_void,
    set_share_mode: *const c_void,
    get_property_value: *const c_void,
    set_property_value: *const c_void,
    set_default_endpoint: unsafe extern "system" fn(*mut c_void, PCWSTR, ERole) -> HRESULT,
    set_endpoint_visibility: unsafe extern "system" fn(*mut c_void, PCWSTR, i32) -> HRESULT,
}

struct RawComPtr(*mut c_void);

impl Drop for RawComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let vtbl = *(self.0 as *const *const IPolicyConfigVtbl);
                ((*vtbl).release)(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

/// Switches the Windows default endpoint for a specific `EndpointRole` via `IPolicyConfig` COM.
pub fn set_default_endpoint(device_id: &str, role: EndpointRole) -> Result<(), String> {
    if device_id.trim().is_empty() {
        return Err("empty device id".into());
    }
    let _com = ComGuard::enter();
    let wide = HSTRING::from(device_id);
    let win_role = role.to_win32();

    unsafe {
        // Primary: `CPolicyConfigClient` + `IPolicyConfig` (Win7 / Win10 / Win11).
        if let Ok(unk) =
            CoCreateInstance::<_, IUnknown>(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL)
        {
            let mut raw: *mut c_void = std::ptr::null_mut();
            let qi_hr = unk.query(&IID_IPOLICY_CONFIG, &mut raw);
            if qi_hr.is_ok() && !raw.is_null() {
                let guard = RawComPtr(raw);
                let vtbl = *(guard.0 as *const *const IPolicyConfigVtbl);
                let hr = ((*vtbl).set_default_endpoint)(guard.0, PCWSTR(wide.as_ptr()), win_role);
                if hr.is_ok() {
                    return Ok(());
                }
                return Err(format!(
                    "IPolicyConfig::SetDefaultEndpoint failed: 0x{:08x}",
                    hr.0
                ));
            }
        }

        // Secondary fallback: `CPolicyConfigVistaClient` + `IPolicyConfigVista`.
        if let Ok(unk) =
            CoCreateInstance::<_, IUnknown>(&CLSID_POLICY_CONFIG_VISTA_CLIENT, None, CLSCTX_ALL)
        {
            let mut raw: *mut c_void = std::ptr::null_mut();
            let qi_hr = unk.query(&IID_IPOLICY_CONFIG_VISTA, &mut raw);
            if qi_hr.is_ok() && !raw.is_null() {
                let guard = RawComPtr(raw);
                let vtbl = *(guard.0 as *const *const IPolicyConfigVistaVtbl);
                let hr = ((*vtbl).set_default_endpoint)(guard.0, PCWSTR(wide.as_ptr()), win_role);
                if hr.is_ok() {
                    return Ok(());
                }
                return Err(format!(
                    "IPolicyConfigVista::SetDefaultEndpoint failed: 0x{:08x}",
                    hr.0
                ));
            }
        }
    }

    Err("IPolicyConfig COM class unavailable on this Windows build".into())
}

/// Switches the Windows default endpoint across all 3 Core Audio roles (Console, Multimedia, Comms).
pub fn set_default_endpoint_all_roles(device_id: &str) -> Result<(), String> {
    set_default_endpoint(device_id, EndpointRole::Console)?;
    set_default_endpoint(device_id, EndpointRole::Multimedia)?;
    set_default_endpoint(device_id, EndpointRole::Communications)?;
    Ok(())
}

/// Probes whether the `IPolicyConfig` COM interface can be instantiated cleanly (read-only).
pub fn probe_policy_config_available() -> bool {
    let _com = ComGuard::enter();
    unsafe {
        if let Ok(unk) =
            CoCreateInstance::<_, IUnknown>(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL)
        {
            let mut raw: *mut c_void = std::ptr::null_mut();
            if unk.query(&IID_IPOLICY_CONFIG, &mut raw).is_ok() && !raw.is_null() {
                let _guard = RawComPtr(raw);
                return true;
            }
        }
        if let Ok(unk) =
            CoCreateInstance::<_, IUnknown>(&CLSID_POLICY_CONFIG_VISTA_CLIENT, None, CLSCTX_ALL)
        {
            let mut raw: *mut c_void = std::ptr::null_mut();
            if unk.query(&IID_IPOLICY_CONFIG_VISTA, &mut raw).is_ok() && !raw.is_null() {
                let _guard = RawComPtr(raw);
                return true;
            }
        }
    }
    false
}

/// Read-only live probe of all active Core Audio render & capture endpoints.
pub fn probe_live_endpoints(
    include_meters: bool,
) -> (Vec<AudioEndpointInfo>, Vec<AudioEndpointInfo>) {
    let _com = ComGuard::enter();
    let Ok(enumerator) = create_enumerator() else {
        return (Vec::new(), Vec::new());
    };
    let outputs = enumerate_endpoints_with(&enumerator, EndpointFlow::Render, include_meters);
    let inputs = enumerate_endpoints_with(&enumerator, EndpointFlow::Capture, include_meters);
    (outputs, inputs)
}

// ============================================================================
// Core Audio WASAPI Helpers
// ============================================================================

pub(crate) struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    pub(crate) fn enter() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let should_uninit = hr == S_OK || hr == S_FALSE;
        // RPC_E_CHANGED_MODE means thread is already initialized (e.g. STA); never uninit.
        let _ = RPC_E_CHANGED_MODE;
        Self { should_uninit }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn create_enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

unsafe fn take_pwstr(p: PWSTR) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let text = p.to_string().ok();
    CoTaskMemFree(Some(p.0.cast()));
    text
}

fn scalar_to_pct(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 100.0).round() as u8
}

fn normalize_process_key(raw: &str) -> String {
    raw.trim()
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(raw.trim())
        .to_ascii_lowercase()
}

fn default_endpoint_id(
    enumerator: &IMMDeviceEnumerator,
    flow: EDataFlow,
    role: ERole,
) -> Option<String> {
    unsafe {
        let dev = enumerator.GetDefaultAudioEndpoint(flow, role).ok()?;
        take_pwstr(dev.GetId().ok()?)
    }
}

/// Query session states only. Does not open a recording stream, retrieve app
/// names or depend on optional privacy activity tracking being enabled.
pub(crate) fn capture_in_use() -> windows::core::Result<bool> {
    let _com = ComGuard::enter();
    let enumerator = create_enumerator()?;
    unsafe {
        let inputs = enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        for i in 0..inputs.GetCount()? {
            let manager = inputs
                .Item(i)?
                .Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)?;
            let sessions = manager.GetSessionEnumerator()?;
            for index in 0..sessions.GetCount()? {
                if sessions.GetSession(index)?.GetState()? == AudioSessionStateActive {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

pub(super) fn mic_available(id: &str) -> bool {
    let _com = ComGuard::enter();
    let Ok(enumerator) = create_enumerator() else {
        return false;
    };
    let id = HSTRING::from(id);
    unsafe {
        enumerator
            .GetDevice(PCWSTR(id.as_ptr()))
            .and_then(|dev| dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None))
            .and_then(|vol| vol.GetMute())
            .is_ok_and(|m| !m.as_bool())
    }
}

fn read_device_vu(dev: &IMMDevice) -> VuReading {
    unsafe {
        let Ok(meter) = dev.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None) else {
            return VuReading::zero();
        };
        read_meter_interface(&meter)
    }
}

unsafe fn read_meter_interface(meter: &IAudioMeterInformation) -> VuReading {
    let peak = meter.GetPeakValue().unwrap_or(0.0).clamp(0.0, 1.0);
    let channels = meter.GetMeteringChannelCount().unwrap_or(0);
    if channels >= 2 {
        let count = (channels as usize).min(16);
        let mut vals = vec![0.0f32; count];
        if meter.GetChannelsPeakValues(&mut vals).is_ok() {
            return VuReading {
                peak,
                left: vals[0].clamp(0.0, 1.0),
                right: vals[1].clamp(0.0, 1.0),
                channels,
            };
        }
    }
    VuReading {
        peak,
        left: peak,
        right: peak,
        channels: channels.max(1),
    }
}

fn read_endpoint_vu_by_id(enumerator: &IMMDeviceEnumerator, device_id: &str) -> Option<VuReading> {
    let wide = HSTRING::from(device_id);
    unsafe {
        let dev = enumerator.GetDevice(PCWSTR(wide.as_ptr())).ok()?;
        Some(read_device_vu(&dev))
    }
}

fn enumerate_endpoints_with(
    enumerator: &IMMDeviceEnumerator,
    flow: EndpointFlow,
    include_meters: bool,
) -> Vec<AudioEndpointInfo> {
    let win_flow = flow.to_win32();
    let def_media = default_endpoint_id(enumerator, win_flow, eMultimedia);
    let def_comms = default_endpoint_id(enumerator, win_flow, eCommunications);

    let mut out = Vec::new();
    unsafe {
        let Ok(collection) = enumerator.EnumAudioEndpoints(win_flow, DEVICE_STATE_ACTIVE) else {
            return out;
        };
        let count = collection.GetCount().unwrap_or(0);
        for i in 0..count {
            let Ok(dev) = collection.Item(i) else {
                continue;
            };
            let Some(id) = dev.GetId().ok().and_then(|p| take_pwstr(p)) else {
                continue;
            };
            let props = dev.OpenPropertyStore(STGM_READ).ok();
            let name = props
                .as_ref()
                .and_then(|p| p.GetValue(&PKEY_Device_FriendlyName).ok())
                .and_then(|v| BSTR::try_from(&v).ok())
                .map(|s| s.to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| match flow {
                    EndpointFlow::Render => "Speakers".into(),
                    EndpointFlow::Capture => "Microphone".into(),
                });
            let description = props
                .as_ref()
                .and_then(|p| p.GetValue(&PKEY_Device_DeviceDesc).ok())
                .and_then(|v| BSTR::try_from(&v).ok())
                .map(|s| s.to_string())
                .unwrap_or_default();

            let (volume_pct, muted) = dev
                .Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
                .map(|vol| {
                    let lvl = vol
                        .GetMasterVolumeLevelScalar()
                        .map(scalar_to_pct)
                        .unwrap_or(100);
                    let m = vol.GetMute().map(|b| b.as_bool()).unwrap_or(false);
                    (lvl, m)
                })
                .unwrap_or((100, false));

            let vu = if include_meters {
                read_device_vu(&dev)
            } else {
                VuReading::zero()
            };

            out.push(AudioEndpointInfo {
                is_default_multimedia: def_media.as_deref() == Some(id.as_str()),
                is_default_communications: def_comms.as_deref() == Some(id.as_str()),
                id,
                name,
                description,
                flow: Some(flow),
                volume_pct,
                muted,
                vu,
            });
        }
    }
    out.sort_by(|a, b| {
        b.is_default_multimedia
            .cmp(&a.is_default_multimedia)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
}

fn enumerate_sessions_with(
    enumerator: &IMMDeviceEnumerator,
    include_meters: bool,
) -> Vec<AppAudioSession> {
    unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) }
        .map(|dev| sessions_on(&dev, include_meters))
        .unwrap_or_default()
}

fn sessions_on(dev: &IMMDevice, include_meters: bool) -> Vec<AppAudioSession> {
    let mut out = Vec::new();
    unsafe {
        let Ok(manager) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
            return out;
        };
        let Ok(list) = manager.GetSessionEnumerator() else {
            return out;
        };
        let count = list.GetCount().unwrap_or(0);
        for i in 0..count {
            let Ok(sess) = list.GetSession(i) else {
                continue;
            };
            let state = sess.GetState().ok();
            if state == Some(AudioSessionStateExpired) {
                continue;
            }
            let Ok(ctrl2) = sess.cast::<IAudioSessionControl2>() else {
                continue;
            };
            let Ok(vol) = sess.cast::<ISimpleAudioVolume>() else {
                continue;
            };
            let Some(session_id) = ctrl2
                .GetSessionInstanceIdentifier()
                .ok()
                .and_then(|p| take_pwstr(p))
            else {
                continue;
            };
            let pid = ctrl2.GetProcessId().unwrap_or(0);
            let is_sys = ctrl2.IsSystemSoundsSession() == S_OK;
            let process_name = if is_sys {
                "system".into()
            } else {
                query_process_image_name(pid).unwrap_or_else(|| format!("pid-{pid}"))
            };
            let app_name = resolve_session_display_name(&ctrl2, &process_name, pid, is_sys);
            let volume_pct = vol.GetMasterVolume().map(scalar_to_pct).unwrap_or(100);
            let muted = vol.GetMute().map(|b| b.as_bool()).unwrap_or(false);
            let vu = if include_meters {
                sess.cast::<IAudioMeterInformation>()
                    .map(|m| read_meter_interface(&m))
                    .unwrap_or_default()
            } else {
                VuReading::zero()
            };

            out.push(AppAudioSession {
                session_id,
                pid,
                app_name,
                process_name,
                volume_pct,
                muted,
                active: state == Some(AudioSessionStateActive),
                vu,
                routed_device_id: None,
            });
        }
    }
    out.sort_by(|a, b| {
        b.active
            .cmp(&a.active)
            .then_with(|| a.app_name.to_lowercase().cmp(&b.app_name.to_lowercase()))
    });
    out
}

/// Enumerate all render endpoints so apps remain selectable after a move.
pub(crate) fn routing_sessions() -> Result<(Vec<AudioEndpointInfo>, Vec<AppAudioSession>), String> {
    let _com = ComGuard::enter();
    let enumerator = create_enumerator().map_err(|e| e.to_string())?;
    let outputs = enumerate_endpoints_with(&enumerator, EndpointFlow::Render, false);
    let mut sessions = Vec::new();
    for output in &outputs {
        let id = HSTRING::from(output.id.as_str());
        if let Ok(dev) = unsafe { enumerator.GetDevice(PCWSTR(id.as_ptr())) } {
            for mut session in sessions_on(&dev, false) {
                if session.pid != 0 && !session.process_name.is_empty() {
                    session.routed_device_id = Some(output.id.clone());
                    sessions.push(session);
                }
            }
        }
    }
    sessions.sort_by_key(|s| (!s.active, s.app_name.to_lowercase()));
    Ok((outputs, sessions))
}

// Windows 11, 21H2+ only. The IID identifies this exact IInspectable vtable.
// Layout reference: EarTrumpet/Interop/MMDeviceAPI/IAudioPolicyConfigFactoryVariantFor21H2.cs.
// Fail closed on other builds. Never substitute the system default-device API.
windows_core::imp::define_interface!(
    IAudioPolicy,
    AudioPolicyVtbl,
    0xab3d4648_e242_459f_b02f_541c70306324
);
#[repr(C)]
pub struct AudioPolicyVtbl {
    base: windows_core::IInspectable_Vtbl,
    volume_and_chat: [usize; 19],
    set: unsafe extern "system" fn(*mut c_void, u32, EDataFlow, ERole, *mut c_void) -> HRESULT,
    get: unsafe extern "system" fn(*mut c_void, u32, EDataFlow, ERole, *mut HSTRING) -> HRESULT,
}

fn policy_id(id: Option<&str>) -> String {
    id.map(|id| format!(r"\\?\SWD#MMDEVAPI#{id}#{{e6327cad-dcec-4949-ae8a-991e976a79d2}}"))
        .unwrap_or_default()
}

fn apply_roles(
    desired: &str,
    mut read: impl FnMut(ERole) -> Result<String, String>,
    mut write: impl FnMut(ERole, &str) -> Result<(), String>,
) -> Result<(), String> {
    let old = [
        (eMultimedia, read(eMultimedia)?),
        (eConsole, read(eConsole)?),
    ];
    let mut changed = Vec::new();
    let result = (|| {
        for (role, previous) in &old {
            if !previous.eq_ignore_ascii_case(desired) {
                write(*role, desired)?;
                changed.push((*role, previous));
            }
        }
        for (role, _) in &old {
            if !read(*role)?.eq_ignore_ascii_case(desired) {
                return Err("Windows did not confirm the app output".to_string());
            }
        }
        Ok(())
    })();
    if let Err(err) = result {
        let mut restored = true;
        for (role, previous) in changed.into_iter().rev() {
            restored &= write(role, previous).is_ok()
                && read(role).is_ok_and(|v| v.eq_ignore_ascii_case(previous));
        }
        return Err(if restored {
            err
        } else {
            format!("Check Volume mixer, rollback unconfirmed. {err}")
        });
    }
    Ok(())
}

pub(crate) fn set_app_output(
    selected: &AppAudioSession,
    device: Option<&str>,
) -> Result<String, String> {
    use windows::Win32::System::WinRT::RoGetActivationFactory;
    let _com = ComGuard::enter();
    let pid = selected.pid;
    let (outputs, sessions) = routing_sessions()?;
    if pid == 0
        || !sessions.iter().any(|s| {
            s.pid == pid
                && s.session_id == selected.session_id
                && s.process_name == selected.process_name
        })
        || query_process_image_name(pid).as_deref() != Some(&selected.process_name)
    {
        return Err("App session changed. Refresh the list first.".into());
    }
    if device.is_some_and(|d| d.is_empty() || !outputs.iter().any(|o| o.id == d)) {
        return Err("Output disconnected. Choose an active output.".into());
    }
    let policy: IAudioPolicy = unsafe {
        RoGetActivationFactory(&HSTRING::from("Windows.Media.Internal.AudioPolicyConfig"))
    }
    .map_err(|_| "Per-app policy unavailable. Use Windows Volume mixer.")?;
    apply_roles(
        &policy_id(device),
        |role| {
            let mut id = HSTRING::new();
            let hr = unsafe { (policy.vtable().get)(policy.as_raw(), pid, eRender, role, &mut id) };
            // ERROR_NOT_FOUND means there is no persisted override.
            if hr == HRESULT::from_win32(1168) {
                return Ok(String::new());
            }
            hr.ok()
                .map_err(|e| format!("Cannot read app policy. {e}"))?;
            Ok(id.to_string())
        },
        |role, id| {
            let arg = HSTRING::from(id);
            // The empty HSTRING is a null handle and clears only this role.
            unsafe {
                (policy.vtable().set)(
                    policy.as_raw(),
                    pid,
                    eRender,
                    role,
                    std::mem::transmute_copy(&arg),
                )
            }
            .ok()
            .map_err(|e| format!("Windows rejected app policy. {e}"))
        },
    )?;
    Ok("Windows confirmed the output preference. Restart playback if needed.".into())
}

fn read_session_peaks(enumerator: &IMMDeviceEnumerator) -> BTreeMap<String, VuReading> {
    let mut map = BTreeMap::new();
    unsafe {
        let Ok(dev) = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) else {
            return map;
        };
        let Ok(manager) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
            return map;
        };
        let Ok(list) = manager.GetSessionEnumerator() else {
            return map;
        };
        let count = list.GetCount().unwrap_or(0);
        for i in 0..count {
            let Ok(sess) = list.GetSession(i) else {
                continue;
            };
            if sess.GetState().ok() == Some(AudioSessionStateExpired) {
                continue;
            }
            let Ok(ctrl2) = sess.cast::<IAudioSessionControl2>() else {
                continue;
            };
            let Some(id) = ctrl2
                .GetSessionInstanceIdentifier()
                .ok()
                .and_then(|p| take_pwstr(p))
            else {
                continue;
            };
            if let Ok(meter) = sess.cast::<IAudioMeterInformation>() {
                map.insert(id, read_meter_interface(&meter));
            }
        }
    }
    map
}

fn set_endpoint_volume_with(
    enumerator: &IMMDeviceEnumerator,
    device_id: &str,
    percent: u8,
) -> Result<(), String> {
    let wide = HSTRING::from(device_id);
    unsafe {
        let dev = enumerator
            .GetDevice(PCWSTR(wide.as_ptr()))
            .map_err(|e| format!("endpoint not found: {e}"))?;
        let vol: IAudioEndpointVolume = dev
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| format!("IAudioEndpointVolume unavailable: {e}"))?;
        vol.SetMasterVolumeLevelScalar(f32::from(percent.min(100)) / 100.0, null())
            .map_err(|e| format!("SetMasterVolumeLevelScalar failed: {e}"))
    }
}

fn apply_session_edit(
    enumerator: &IMMDeviceEnumerator,
    session_id: &str,
    volume_pct: Option<u8>,
    muted: Option<bool>,
) -> Result<(), String> {
    unsafe {
        let dev = enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .map_err(|e| e.to_string())?;
        let manager: IAudioSessionManager2 =
            dev.Activate(CLSCTX_ALL, None).map_err(|e| e.to_string())?;
        let list = manager.GetSessionEnumerator().map_err(|e| e.to_string())?;
        let count = list.GetCount().map_err(|e| e.to_string())?;
        for i in 0..count {
            let Ok(sess) = list.GetSession(i) else {
                continue;
            };
            let Ok(ctrl2) = sess.cast::<IAudioSessionControl2>() else {
                continue;
            };
            let Some(id) = ctrl2
                .GetSessionInstanceIdentifier()
                .ok()
                .and_then(|p| take_pwstr(p))
            else {
                continue;
            };
            if id == session_id {
                let vol: ISimpleAudioVolume = sess.cast().map_err(|e| e.to_string())?;
                if let Some(pct) = volume_pct {
                    vol.SetMasterVolume(f32::from(pct.min(100)) / 100.0, null())
                        .map_err(|e| e.to_string())?;
                }
                if let Some(m) = muted {
                    vol.SetMute(m, null()).map_err(|e| e.to_string())?;
                }
                return Ok(());
            }
        }
    }
    Err(format!(
        "audio session `{session_id}` not found ({})",
        E_FAIL
    ))
}

fn toggle_capture_mute_with(enumerator: &IMMDeviceEnumerator) -> Result<MicGuardState, String> {
    unsafe {
        let dev = enumerator
            .GetDefaultAudioEndpoint(eCapture, eCommunications)
            .or_else(|_| enumerator.GetDefaultAudioEndpoint(eCapture, eMultimedia))
            .map_err(|e| format!("default microphone unavailable: {e}"))?;
        let endpoint_id = dev.GetId().ok().and_then(|p| take_pwstr(p));
        let endpoint_name = dev
            .OpenPropertyStore(STGM_READ)
            .ok()
            .and_then(|p| p.GetValue(&PKEY_Device_FriendlyName).ok())
            .and_then(|v| BSTR::try_from(&v).ok())
            .map(|s| s.to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Microphone".into());
        let vol: IAudioEndpointVolume = dev
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| format!("mic endpoint volume unavailable: {e}"))?;
        let currently_muted = vol.GetMute().map_err(|e| e.to_string())?.as_bool();
        let next_muted = !currently_muted;
        vol.SetMute(next_muted, null())
            .map_err(|e| format!("SetMute failed: {e}"))?;

        if vol.GetMute().map_err(|e| e.to_string())?.as_bool() != next_muted {
            return Err("Windows did not confirm mic state".into());
        }

        // If multimedia default capture differs from communications capture, keep both in sync.
        if let Ok(media_dev) = enumerator.GetDefaultAudioEndpoint(eCapture, eMultimedia) {
            let media_id = media_dev.GetId().ok().and_then(|p| take_pwstr(p));
            if media_id != endpoint_id {
                if let Ok(mvol) = media_dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
                    mvol.SetMute(next_muted, null())
                        .map_err(|e| e.to_string())?;
                    if mvol.GetMute().map_err(|e| e.to_string())?.as_bool() != next_muted {
                        return Err("Check the multimedia mic state".into());
                    }
                }
            }
        }

        Ok(MicGuardState {
            muted: next_muted,
            endpoint_id,
            endpoint_name,
            applied_to_hardware: true,
        })
    }
}

unsafe fn resolve_session_display_name(
    ctrl: &IAudioSessionControl2,
    process_name: &str,
    pid: u32,
    is_sys: bool,
) -> String {
    if is_sys {
        return "System Sounds".into();
    }
    if let Some(name) = ctrl.GetDisplayName().ok().and_then(|p| take_pwstr(p)) {
        if !name.is_empty() && !name.starts_with('@') {
            return name;
        }
    }
    let stem = Path::new(process_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(process_name);
    let mut chars = stem.chars();
    if let Some(first) = chars.next() {
        format!("{}{}", first.to_uppercase(), chars.as_str())
    } else {
        format!("Application {pid}")
    }
}

fn query_process_image_name(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        Path::new(&full)
            .file_name()
            .and_then(|s| s.to_str())
            .map(str::to_owned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_output_rolls_back_partial_writes_and_checks_readback() {
        use std::cell::RefCell;
        let roles = RefCell::new(["a".to_owned(), "b".to_owned()]);
        let read = |role: ERole| Ok(roles.borrow()[role.0 as usize].clone());
        assert!(apply_roles("c", read, |role, id| {
            if role == eConsole {
                return Err("denied".into());
            }
            roles.borrow_mut()[role.0 as usize] = id.to_owned();
            Ok(())
        })
        .is_err());
        assert_eq!(*roles.borrow(), ["a", "b"]);
        assert!(apply_roles("c", read, |_, _| Ok(())).is_err());
        assert!(apply_roles("", read, |role, id| {
            roles.borrow_mut()[role.0 as usize] = id.into();
            Ok(())
        })
        .is_ok());
        assert_eq!(*roles.borrow(), ["", ""]);
        assert!(policy_id(None).is_empty());
    }

    #[test]
    fn vu_polling_is_strictly_zero_cpu_when_panel_closed() {
        let mut ctrl = AudioStudioController::new();
        assert!(!ctrl.is_panel_open());
        assert_eq!(ctrl.vu_poll_count(), 0);
        // Must not poll COM or bump counter while closed.
        assert!(!ctrl.poll_vu_meters_if_open());
        assert_eq!(ctrl.vu_poll_count(), 0);

        ctrl.set_panel_open(true);
        assert!(ctrl.is_panel_open());
        let _ = ctrl.refresh_live();
        let before = ctrl.vu_poll_count();
        assert!(ctrl.poll_vu_meters_if_open());
        assert!(ctrl.vu_poll_count() > before);

        ctrl.set_panel_open(false);
        assert_eq!(ctrl.snapshot().mic_peak, 0.0);
        assert!(!ctrl.poll_vu_meters_if_open());
    }

    #[test]
    fn live_core_audio_and_policy_config_safe_probe() {
        // Read-only probe: never mutates user audio state during unit test!
        let (outputs, inputs) = probe_live_endpoints(false);
        for ep in outputs.iter().chain(inputs.iter()) {
            assert!(!ep.id.is_empty());
            assert!(!ep.name.is_empty());
            assert!(ep.volume_pct <= 100);
            assert_eq!(ep.vu.peak, 0.0);
        }
        // Safe read-only check that IPolicyConfig COM factory query doesn't crash or leak.
        let _available = probe_policy_config_available();
    }

    #[test]
    fn app_routing_matrix_persists_and_matches_by_pid_and_process() {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let path = std::env::temp_dir().join(format!(
            "glint-audio-routes-{}-{:016x}.json",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));

        let mut matrix = AppRoutingMatrix::default();
        matrix.set_route(4242, Some(r"C:\Apps\Discord.exe"), "dev-xm5".into());
        matrix.set_route(9001, Some("Spotify.exe"), "dev-speakers".into());
        assert_eq!(matrix.route_for(4242, "discord.exe"), Some("dev-xm5"));
        // Even after restart with a new PID, process-name route resolves cleanly.
        assert_eq!(matrix.route_for(7777, "DISCORD.EXE"), Some("dev-xm5"));

        matrix.save_to(&path).unwrap();
        let loaded = AppRoutingMatrix::load_from(&path).unwrap();
        assert_eq!(loaded, matrix);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn audio_studio_layout_fits_all_9_viewports_without_overlap() {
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
            let layout = AudioStudioLayout::compute(&m, m.viewport_w * 0.25, 8);
            assert!(m.is_non_overlapping(layout.panel), "{w}x{h}@{dpi}");
            assert!(
                layout.master_section.y + layout.master_section.h <= layout.apps_viewport.y + 0.01
            );
            assert!(
                layout.apps_viewport.y + layout.apps_viewport.h <= layout.mic_guard_strip.y + 0.01
            );
            assert!(layout.visible_app_rows >= 1);
        }
    }
}
