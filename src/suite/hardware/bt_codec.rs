//! Feature #39: Smart Audio Profiles & Bluetooth A2DP/HFP Codec Guard.
//!
//! Eliminates the infamous Windows 11 Bluetooth Hands-Free (`HFP 16kHz`) audio degradation bug:
//! - Remembers per-device volume, mute state, EQ preset, and fallback output in atomic JSON
//!   (`%LOCALAPPDATA%\Glint\audio-profiles.json`).
//! - Detects headset connect/disconnect transitions to automatically restore remembered volume
//!   and seamlessly fall back to desk speakers when headphones disconnect.
//! - **Bluetooth Hi-Fi Stereo A2DP Lock**: detects Bluetooth Hands-Free (`HFP` / `Hands-Free AG` /
//!   `SCO`) capture endpoints and automatically routes Windows Communications (and Console when
//!   needed) capture to your non-BT desk/USB/laptop microphone via `IPolicyConfig` so headphones
//!   remain locked to crisp stereo A2DP!

use crate::{
    shell,
    suite::hardware::audio_studio::{self, AudioEndpointInfo, EndpointRole},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const AUDIO_PROFILES_FILENAME: &str = "audio-profiles.json";

/// 5-band parametric EQ preset (60 Hz, 230 Hz, 910 Hz, 3.6 kHz, 14 kHz in dB).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EqPreset {
    #[default]
    Flat,
    BassBoost,
    VocalClarity,
    StudioMonitor,
    WarmNight,
    GamingFootsteps,
    Custom {
        bands_db: [f32; 5],
    },
}

impl EqPreset {
    pub fn band_gains_db(&self) -> [f32; 5] {
        match self {
            Self::Flat => [0.0, 0.0, 0.0, 0.0, 0.0],
            Self::BassBoost => [4.5, 2.5, 0.0, -0.5, 1.0],
            Self::VocalClarity => [-2.0, 0.5, 3.0, 3.5, 1.0],
            Self::StudioMonitor => [0.5, 0.0, 0.0, 0.5, 0.5],
            Self::WarmNight => [2.0, 1.5, 0.0, -2.0, -3.5],
            Self::GamingFootsteps => [-1.5, 0.0, 2.5, 4.5, 2.0],
            Self::Custom { bands_db } => bands_db.map(|v| {
                if v.is_finite() {
                    v.clamp(-12.0, 12.0)
                } else {
                    0.0
                }
            }),
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Flat => "Flat",
            Self::BassBoost => "Bass Boost",
            Self::VocalClarity => "Vocal Clarity",
            Self::StudioMonitor => "Studio Monitor",
            Self::WarmNight => "Warm Night",
            Self::GamingFootsteps => "Gaming Footsteps",
            Self::Custom { .. } => "Custom EQ",
        }
    }
}

/// Remembered per-endpoint audio profile persisted across disconnects and reboots.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceAudioProfile {
    pub device_id: String,
    pub device_name: String,
    pub remembered_volume: u8,
    #[serde(default)]
    pub remembered_muted: bool,
    #[serde(default)]
    pub eq_preset: EqPreset,
    #[serde(default = "default_true")]
    pub auto_switch_on_connect: bool,
    #[serde(default)]
    pub is_bluetooth: bool,
    #[serde(default)]
    pub is_headset: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_output_id: Option<String>,
    #[serde(default)]
    pub last_seen_epoch_ms: u64,
}

fn default_true() -> bool {
    true
}

/// Persistent JSON store for Feature #39 Smart Audio Profiles & A2DP Guard preferences.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioProfileStore {
    #[serde(default = "default_true")]
    pub a2dp_stereo_lock_enabled: bool,
    #[serde(default = "default_true")]
    pub auto_headset_switch_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_non_bt_mic_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_speaker_fallback_id: Option<String>,
    #[serde(default)]
    pub profiles: BTreeMap<String, DeviceAudioProfile>,
}

impl Default for AudioProfileStore {
    fn default() -> Self {
        Self {
            a2dp_stereo_lock_enabled: true,
            auto_headset_switch_enabled: true,
            preferred_non_bt_mic_id: None,
            preferred_speaker_fallback_id: None,
            profiles: BTreeMap::new(),
        }
    }
}

impl AudioProfileStore {
    pub fn storage_path() -> PathBuf {
        shell::data_file(AUDIO_PROFILES_FILENAME)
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
            "{AUDIO_PROFILES_FILENAME}.{}.{:016x}.tmp",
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

    pub fn remember_endpoint(
        &mut self,
        endpoint: &AudioEndpointInfo,
        eq_preset: Option<EqPreset>,
    ) -> &DeviceAudioProfile {
        let is_bt = is_bluetooth_endpoint(&endpoint.name, &endpoint.description);
        let is_hs = is_headset_or_headphones(&endpoint.name, &endpoint.description);
        let now = now_epoch_ms();
        let entry =
            self.profiles
                .entry(endpoint.id.clone())
                .or_insert_with(|| DeviceAudioProfile {
                    device_id: endpoint.id.clone(),
                    device_name: endpoint.name.clone(),
                    remembered_volume: endpoint.volume_pct.min(100),
                    remembered_muted: endpoint.muted,
                    eq_preset: EqPreset::Flat,
                    auto_switch_on_connect: is_hs,
                    is_bluetooth: is_bt,
                    is_headset: is_hs,
                    fallback_output_id: self.preferred_speaker_fallback_id.clone(),
                    last_seen_epoch_ms: now,
                });
        entry.device_name = endpoint.name.clone();
        entry.remembered_volume = endpoint.volume_pct.min(100);
        entry.remembered_muted = endpoint.muted;
        entry.is_bluetooth = is_bt;
        entry.is_headset = is_hs;
        entry.last_seen_epoch_ms = now;
        if let Some(eq) = eq_preset {
            entry.eq_preset = eq;
        }
        entry
    }

    pub fn profile_for(&self, device_id: &str) -> Option<&DeviceAudioProfile> {
        self.profiles.get(device_id)
    }

    pub fn set_eq_preset(&mut self, device_id: &str, preset: EqPreset) -> bool {
        if let Some(p) = self.profiles.get_mut(device_id) {
            p.eq_preset = preset;
            true
        } else {
            false
        }
    }
}

/// Deterministic decision produced by the Bluetooth Hi-Fi Stereo A2DP Codec Guard.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CodecGuardDecision {
    Disabled,
    Idle,
    AlreadyProtected {
        bt_output_name: String,
        active_mic_name: String,
    },
    RerouteCommsMic {
        bt_output_name: String,
        hfp_mic_id: String,
        hfp_mic_name: String,
        target_mic_id: String,
        target_mic_name: String,
        also_switch_console: bool,
    },
    NoAlternativeMic {
        bt_output_name: String,
        hfp_mic_name: String,
    },
}

/// Action emitted when reconciling connected/disconnected headsets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ProfileSwitchAction {
    SwitchOutput {
        device_id: String,
        device_name: String,
        restore_volume: Option<u8>,
        reason: String,
    },
    RerouteCommsMic {
        target_mic_id: String,
        target_mic_name: String,
        also_switch_console: bool,
        reason: String,
    },
}

/// Classifies whether an audio endpoint is a muffled Bluetooth Hands-Free (`HFP`/`AG`/`SCO`) device.
pub fn is_bluetooth_hfp_endpoint(name: &str, description: &str) -> bool {
    let combined = format!(
        "{} {}",
        name.to_ascii_lowercase(),
        description.to_ascii_lowercase()
    );
    let has_hfp_marker = combined.contains("hands-free")
        || combined.contains("handsfree")
        || combined.contains("ag audio")
        || combined.contains("bthhfenum")
        || combined.contains("bluetooth sco")
        || combined.contains(" hfp")
        || combined.contains("(hfp")
        || combined.ends_with("hfp");
    if has_hfp_marker {
        return true;
    }
    // Windows sometimes labels Bluetooth HFP capture as "Headset (AirPods Pro)" while the
    // A2DP render endpoint is "Headphones (AirPods Pro Stereo)".
    let looks_bt = is_bluetooth_brand_or_transport(&combined);
    looks_bt
        && combined.contains("headset")
        && !combined.contains("stereo")
        && !combined.contains("a2dp")
}

/// Classifies whether an output endpoint is a Bluetooth Hi-Fi Stereo (`A2DP`) headphone/speaker.
pub fn is_bluetooth_a2dp_endpoint(name: &str, description: &str) -> bool {
    if is_bluetooth_hfp_endpoint(name, description) {
        return false;
    }
    let combined = format!(
        "{} {}",
        name.to_ascii_lowercase(),
        description.to_ascii_lowercase()
    );
    combined.contains("a2dp")
        || (combined.contains("stereo") && is_bluetooth_brand_or_transport(&combined))
        || (is_bluetooth_brand_or_transport(&combined) && !combined.contains("usb"))
}

/// Broad check for any Bluetooth audio endpoint (A2DP or HFP).
pub fn is_bluetooth_endpoint(name: &str, description: &str) -> bool {
    let combined = format!(
        "{} {}",
        name.to_ascii_lowercase(),
        description.to_ascii_lowercase()
    );
    is_bluetooth_hfp_endpoint(name, description) || is_bluetooth_brand_or_transport(&combined)
}

/// Detects personal headphones / headsets / earbuds eligible for automatic connect/disconnect switching.
pub fn is_headset_or_headphones(name: &str, description: &str) -> bool {
    let combined = format!(
        "{} {}",
        name.to_ascii_lowercase(),
        description.to_ascii_lowercase()
    );
    combined.contains("headphone")
        || combined.contains("headset")
        || combined.contains("earbud")
        || combined.contains("airpods")
        || combined.contains("wh-1000")
        || combined.contains("wf-1000")
        || combined.contains("buds")
        || combined.contains("quietcomfort")
        || combined.contains("arctis")
        || combined.contains("cloud ")
}

fn is_bluetooth_brand_or_transport(lower: &str) -> bool {
    lower.contains("bluetooth")
        || lower.contains("bth")
        || lower.contains("a2dp")
        || lower.contains("airpods")
        || lower.contains("wh-1000")
        || lower.contains("wf-1000")
        || lower.contains("galaxy buds")
        || lower.contains("pixel buds")
        || lower.contains("bose qc")
        || lower.contains("quietcomfort")
        || lower.contains("beats studio")
        || lower.contains("sony xm")
}

/// Scores candidate non-BT microphones so dedicated USB/desk mics outrank built-in arrays.
fn mic_preference_score(ep: &AudioEndpointInfo, preferred_mic_id: Option<&str>) -> u32 {
    if preferred_mic_id.is_some_and(|p| p == ep.id) {
        return 10_000;
    }
    let lower = format!(
        "{} {}",
        ep.name.to_ascii_lowercase(),
        ep.description.to_ascii_lowercase()
    );
    let mut score = 100u32;
    if lower.contains("usb")
        || lower.contains("shure")
        || lower.contains("yeti")
        || lower.contains("elgato")
        || lower.contains("wave")
        || lower.contains("rode")
        || lower.contains("at2020")
        || lower.contains("quadcast")
        || lower.contains("fifine")
        || lower.contains("condenser")
        || lower.contains("broadcast")
    {
        score += 500;
    } else if lower.contains("array")
        || lower.contains("realtek")
        || lower.contains("intel")
        || lower.contains("amd")
        || lower.contains("internal")
        || lower.contains("built-in")
    {
        score += 250;
    }
    if lower.contains("stereo mix") || lower.contains("virtual") || lower.contains("cable") {
        score = score.saturating_sub(80);
    }
    score
}

/// Selects the highest-priority non-Bluetooth capture endpoint for A2DP Stereo Lock.
pub fn select_non_bt_communication_mic<'a>(
    inputs: &'a [AudioEndpointInfo],
    preferred_mic_id: Option<&str>,
) -> Option<&'a AudioEndpointInfo> {
    inputs
        .iter()
        .filter(|ep| {
            !is_bluetooth_hfp_endpoint(&ep.name, &ep.description)
                && !is_bluetooth_endpoint(&ep.name, &ep.description)
        })
        .max_by_key(|ep| mic_preference_score(ep, preferred_mic_id))
}

/// Pure deterministic evaluator for Bluetooth Hi-Fi Stereo A2DP Lock (#39).
pub fn evaluate_codec_guard(
    outputs: &[AudioEndpointInfo],
    inputs: &[AudioEndpointInfo],
    preferred_mic_id: Option<&str>,
    lock_enabled: bool,
) -> CodecGuardDecision {
    if !lock_enabled {
        return CodecGuardDecision::Disabled;
    }

    let active_bt_output = outputs.iter().find(|ep| {
        (ep.is_default_multimedia || ep.is_default_communications)
            && is_bluetooth_a2dp_endpoint(&ep.name, &ep.description)
    });
    let Some(bt_out) = active_bt_output else {
        return CodecGuardDecision::Idle;
    };

    // Check whether default communications or default multimedia capture is a BT HFP endpoint.
    let active_comms_mic = inputs
        .iter()
        .find(|ep| ep.is_default_communications)
        .or_else(|| inputs.iter().find(|ep| ep.is_default_multimedia));
    let active_console_mic = inputs.iter().find(|ep| ep.is_default_multimedia);

    let hfp_comms =
        active_comms_mic.filter(|ep| is_bluetooth_hfp_endpoint(&ep.name, &ep.description));
    let hfp_console =
        active_console_mic.filter(|ep| is_bluetooth_hfp_endpoint(&ep.name, &ep.description));

    // Also protect proactively if ANY BT HFP capture endpoint exists while no non-BT comms mic is set.
    let threatening_hfp = hfp_comms.or(hfp_console);
    let Some(hfp_mic) = threatening_hfp else {
        if let Some(current_mic) = active_comms_mic {
            return CodecGuardDecision::AlreadyProtected {
                bt_output_name: bt_out.name.clone(),
                active_mic_name: current_mic.name.clone(),
            };
        }
        return CodecGuardDecision::Idle;
    };

    if let Some(target) = select_non_bt_communication_mic(inputs, preferred_mic_id) {
        CodecGuardDecision::RerouteCommsMic {
            bt_output_name: bt_out.name.clone(),
            hfp_mic_id: hfp_mic.id.clone(),
            hfp_mic_name: hfp_mic.name.clone(),
            target_mic_id: target.id.clone(),
            target_mic_name: target.name.clone(),
            also_switch_console: hfp_console.is_some(),
        }
    } else {
        CodecGuardDecision::NoAlternativeMic {
            bt_output_name: bt_out.name.clone(),
            hfp_mic_name: hfp_mic.name.clone(),
        }
    }
}

/// Stateful controller for Feature #39 Smart Audio Profiles & Bluetooth A2DP/HFP Codec Guard.
pub struct AudioCodecGuardController {
    store: AudioProfileStore,
    profile_path: Option<PathBuf>,
    known_output_ids: HashSet<String>,
    active_headset_id: Option<String>,
    last_decision: CodecGuardDecision,
    mitigations_applied: u64,
    // Automatic changes require a session-local, explicit choice of microphone.
    approved_mic: Option<String>,
    previous_mic: Option<(String, String)>,
    pub(crate) status: String,
}

impl Default for AudioCodecGuardController {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioCodecGuardController {
    pub fn new() -> Self {
        let path = AudioProfileStore::storage_path();
        let store = AudioProfileStore::load_from(&path).unwrap_or_default();
        Self {
            profile_path: Some(path),
            ..Self::with_store(store)
        }
    }

    /// An injected store is in-memory only, including demo and test sessions.
    pub fn with_store(store: AudioProfileStore) -> Self {
        Self {
            store,
            profile_path: None,
            known_output_ids: HashSet::new(),
            active_headset_id: None,
            last_decision: CodecGuardDecision::Idle,
            mitigations_applied: 0,
            approved_mic: None,
            previous_mic: None,
            status: String::new(),
        }
    }

    pub fn store(&self) -> &AudioProfileStore {
        &self.store
    }

    pub fn store_mut(&mut self) -> &mut AudioProfileStore {
        &mut self.store
    }

    pub fn set_a2dp_stereo_lock(&mut self, enabled: bool) {
        self.store.a2dp_stereo_lock_enabled = enabled;
        if !enabled {
            self.last_decision = CodecGuardDecision::Disabled;
            self.approved_mic = None;
            self.status.clear();
        }
        if let Some(path) = &self.profile_path {
            let _ = self.store.save_to(path);
        }
    }

    pub fn is_a2dp_stereo_lock_enabled(&self) -> bool {
        self.store.a2dp_stereo_lock_enabled
    }

    pub fn last_decision(&self) -> &CodecGuardDecision {
        &self.last_decision
    }

    pub fn mitigations_applied(&self) -> u64 {
        self.mitigations_applied
    }

    /// Reconciles live endpoint topology against previously known devices, emitting switch &
    /// A2DP stereo-lock actions cleanly (purely testable without touching hardware).
    pub fn reconcile_topology(
        &mut self,
        outputs: &[AudioEndpointInfo],
        inputs: &[AudioEndpointInfo],
    ) -> Vec<ProfileSwitchAction> {
        let mut actions = Vec::new();
        let current_ids: HashSet<String> = outputs.iter().map(|e| e.id.clone()).collect();
        let had_baseline = !self.known_output_ids.is_empty();

        // Update remembered speaker fallback if a non-headset default output is active.
        if let Some(def_out) = outputs.iter().find(|e| e.is_default_multimedia) {
            if !is_headset_or_headphones(&def_out.name, &def_out.description) {
                self.store.preferred_speaker_fallback_id = Some(def_out.id.clone());
            } else {
                self.active_headset_id = Some(def_out.id.clone());
            }
            // Persist current volume only if not newly arriving (so we restore instead of overwriting).
            if self.known_output_ids.contains(&def_out.id) {
                self.store.remember_endpoint(def_out, None);
            }
        }

        if had_baseline && self.store.auto_headset_switch_enabled {
            // 1. Detect newly connected headset/headphones -> switch output + restore volume.
            for ep in outputs {
                if !self.known_output_ids.contains(&ep.id)
                    && is_headset_or_headphones(&ep.name, &ep.description)
                {
                    let remembered = self
                        .store
                        .profile_for(&ep.id)
                        .filter(|p| p.auto_switch_on_connect)
                        .map(|p| p.remembered_volume);
                    let allow_switch = self
                        .store
                        .profile_for(&ep.id)
                        .is_none_or(|p| p.auto_switch_on_connect);
                    if allow_switch {
                        self.active_headset_id = Some(ep.id.clone());
                        actions.push(ProfileSwitchAction::SwitchOutput {
                            device_id: ep.id.clone(),
                            device_name: ep.name.clone(),
                            restore_volume: remembered,
                            reason: format!("Headset connected: {}", ep.name),
                        });
                    }
                }
            }

            // 2. Detect previously active headset disconnecting -> restore fallback speakers.
            if let Some(prev_hs) = self.active_headset_id.clone() {
                if !current_ids.contains(&prev_hs) {
                    self.active_headset_id = None;
                    let fallback_id = self
                        .store
                        .profile_for(&prev_hs)
                        .and_then(|p| p.fallback_output_id.clone())
                        .or_else(|| self.store.preferred_speaker_fallback_id.clone());

                    let fallback_ep = fallback_id
                        .as_deref()
                        .and_then(|fid| outputs.iter().find(|e| e.id == fid))
                        .or_else(|| {
                            outputs
                                .iter()
                                .find(|e| !is_headset_or_headphones(&e.name, &e.description))
                        });
                    if let Some(fb) = fallback_ep {
                        let vol = self.store.profile_for(&fb.id).map(|p| p.remembered_volume);
                        actions.push(ProfileSwitchAction::SwitchOutput {
                            device_id: fb.id.clone(),
                            device_name: fb.name.clone(),
                            restore_volume: vol,
                            reason: format!("Headset disconnected; restored {}", fb.name),
                        });
                    }
                }
            }
        }

        // 3. Evaluate Bluetooth Hi-Fi Stereo A2DP Lock.
        let decision = evaluate_codec_guard(
            outputs,
            inputs,
            self.store.preferred_non_bt_mic_id.as_deref(),
            self.store.a2dp_stereo_lock_enabled,
        );
        if let CodecGuardDecision::RerouteCommsMic {
            ref target_mic_id,
            ref target_mic_name,
            ref hfp_mic_name,
            also_switch_console,
            ..
        } = decision
        {
            actions.push(ProfileSwitchAction::RerouteCommsMic {
                target_mic_id: target_mic_id.clone(),
                target_mic_name: target_mic_name.clone(),
                also_switch_console,
                reason: format!(
                    "Blocked BT HFP ({hfp_mic_name}); locked stereo A2DP using {target_mic_name}"
                ),
            });
        }

        self.last_decision = decision;
        self.known_output_ids = current_ids;
        actions
    }

    pub(crate) fn approved_mic(&self) -> Option<&str> {
        self.approved_mic.as_deref()
    }

    pub(crate) fn arm(&mut self, id: Option<String>) {
        self.approved_mic = id;
        self.status.clear();
    }

    pub(crate) fn can_restore(&self) -> bool {
        self.previous_mic.is_some()
    }

    pub(crate) fn restore(&mut self) -> Result<String, String> {
        self.arm(None);
        let (previous, assigned) = self
            .previous_mic
            .as_ref()
            .ok_or("No previous communications microphone")?;
        Self::switch_checked(assigned, previous)?;
        self.previous_mic = None;
        Ok("Previous Windows communications mic confirmed".into())
    }

    fn switch_checked(current: &str, target: &str) -> Result<(), String> {
        let (_, inputs) = audio_studio::probe_live_endpoints(false);
        if !inputs
            .iter()
            .any(|ep| ep.is_default_communications && ep.id == current)
            || !inputs.iter().any(|ep| ep.id == target)
        {
            return Err("Microphones changed or disconnected".into());
        }
        if !audio_studio::mic_available(current) || !audio_studio::mic_available(target) {
            return Err("Mic muted or unavailable. No change.".into());
        }
        audio_studio::set_default_endpoint(target, EndpointRole::Communications)?;
        let (_, after) = audio_studio::probe_live_endpoints(false);
        if !after
            .iter()
            .any(|ep| ep.is_default_communications && ep.id == target)
        {
            return Err("Windows did not confirm the communications mic".into());
        }
        Ok(())
    }

    /// Only the Windows communications default may change. Never enable, unmute,
    /// or disable a device, or change the multimedia input or output.
    pub(crate) fn enforce_live(&mut self, mic_in_use: bool) -> Result<String, String> {
        let approved = self
            .approved_mic
            .as_deref()
            .ok_or("Select a microphone in Codec Guard first")?;
        let (outputs, inputs) = audio_studio::probe_live_endpoints(false);
        self.last_decision = evaluate_codec_guard(
            &outputs,
            &inputs,
            Some(approved),
            self.is_a2dp_stereo_lock_enabled(),
        );
        if mic_in_use {
            return Ok("On hold while microphone is in use".into());
        }
        match &self.last_decision {
            CodecGuardDecision::Disabled => Err("Stereo preference disabled".into()),
            CodecGuardDecision::Idle => Ok("Waiting for a Bluetooth stereo output".into()),
            CodecGuardDecision::AlreadyProtected {
                active_mic_name, ..
            } => Ok(format!("Communications mic · {active_mic_name}")),
            CodecGuardDecision::NoAlternativeMic { .. } => {
                Err("No alternative microphone available".into())
            }
            CodecGuardDecision::RerouteCommsMic {
                hfp_mic_id,
                target_mic_id,
                target_mic_name,
                ..
            } => {
                if approved != target_mic_id {
                    return Err("Selected mic unavailable. Other inputs unchanged.".into());
                }
                if !inputs
                    .iter()
                    .any(|ep| ep.id == *hfp_mic_id && ep.is_default_communications)
                {
                    return Ok("Hands-free input is not the communications default".into());
                }
                Self::switch_checked(hfp_mic_id, target_mic_id)?;
                self.previous_mic = Some((hfp_mic_id.clone(), target_mic_id.clone()));
                self.mitigations_applied = self.mitigations_applied.saturating_add(1);
                Ok(format!("Confirmed communications mic · {target_mic_name}"))
            }
        }
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suite::hardware::audio_studio::{EndpointFlow, VuReading};

    fn mk_ep(
        id: &str,
        name: &str,
        desc: &str,
        flow: EndpointFlow,
        vol: u8,
        def_media: bool,
        def_comms: bool,
    ) -> AudioEndpointInfo {
        AudioEndpointInfo {
            id: id.into(),
            name: name.into(),
            description: desc.into(),
            flow: Some(flow),
            volume_pct: vol,
            muted: false,
            is_default_multimedia: def_media,
            is_default_communications: def_comms,
            vu: VuReading::zero(),
        }
    }

    #[test]
    fn saved_preference_cannot_authorize_live_mic_changes() {
        let mut guard = AudioCodecGuardController::with_store(Default::default());
        assert!(guard.approved_mic().is_none());
        assert!(guard.enforce_live(false).is_err());
        guard.arm(Some("manual".into()));
        guard.set_a2dp_stereo_lock(false);
        guard.set_a2dp_stereo_lock(true);
        assert!(guard.approved_mic().is_none());
    }

    #[test]
    fn hfp_and_a2dp_classifier_distinguishes_stereo_from_handsfree() {
        assert!(is_bluetooth_hfp_endpoint(
            "Headset (WH-1000XM5 Hands-Free AG Audio)",
            "Bluetooth Hands-Free Audio"
        ));
        assert!(is_bluetooth_hfp_endpoint(
            "Headset (AirPods Pro)",
            "Bluetooth Audio"
        ));
        assert!(!is_bluetooth_hfp_endpoint(
            "Headphones (WH-1000XM5 Stereo)",
            "Bluetooth A2DP Stereo"
        ));
        assert!(!is_bluetooth_hfp_endpoint(
            "Microphone (Shure MV7 USB)",
            "USB Audio Device"
        ));
        assert!(is_bluetooth_a2dp_endpoint(
            "Headphones (WH-1000XM5 Stereo)",
            "Bluetooth Stereo"
        ));
        assert!(is_bluetooth_a2dp_endpoint(
            "Headphones (AirPods Pro Stereo)",
            "Bluetooth A2DP"
        ));
        assert!(!is_bluetooth_a2dp_endpoint(
            "Speakers (Realtek Audio)",
            "High Definition Audio"
        ));
    }

    #[test]
    fn a2dp_stereo_lock_reroutes_hfp_comms_mic_to_usb_desk_mic() {
        let outputs = vec![
            mk_ep(
                "bt-a2dp",
                "Headphones (AirPods Pro Stereo)",
                "Bluetooth A2DP",
                EndpointFlow::Render,
                55,
                true,
                true,
            ),
            mk_ep(
                "spk-1",
                "Speakers (Realtek Audio)",
                "High Definition Audio",
                EndpointFlow::Render,
                30,
                false,
                false,
            ),
        ];
        let inputs = vec![
            mk_ep(
                "bt-hfp-mic",
                "Headset (AirPods Pro Hands-Free AG Audio)",
                "Bluetooth Hands-Free",
                EndpointFlow::Capture,
                80,
                true,
                true,
            ),
            mk_ep(
                "laptop-mic",
                "Microphone Array (Intel Smart Sound)",
                "Internal Array",
                EndpointFlow::Capture,
                75,
                false,
                false,
            ),
            mk_ep(
                "usb-mic",
                "Microphone (Elgato Wave:3 USB)",
                "USB Audio",
                EndpointFlow::Capture,
                70,
                false,
                false,
            ),
        ];

        let decision = evaluate_codec_guard(&outputs, &inputs, None, true);
        assert_eq!(
            decision,
            CodecGuardDecision::RerouteCommsMic {
                bt_output_name: "Headphones (AirPods Pro Stereo)".into(),
                hfp_mic_id: "bt-hfp-mic".into(),
                hfp_mic_name: "Headset (AirPods Pro Hands-Free AG Audio)".into(),
                target_mic_id: "usb-mic".into(),
                target_mic_name: "Microphone (Elgato Wave:3 USB)".into(),
                also_switch_console: true,
            }
        );

        // With user preference set to laptop array, user preference wins.
        let decision_pref = evaluate_codec_guard(&outputs, &inputs, Some("laptop-mic"), true);
        assert!(matches!(
            decision_pref,
            CodecGuardDecision::RerouteCommsMic { ref target_mic_id, .. } if target_mic_id == "laptop-mic"
        ));

        // When only HFP mic exists, report NoAlternativeMic cleanly.
        let hfp_only = vec![inputs[0].clone()];
        assert!(matches!(
            evaluate_codec_guard(&outputs, &hfp_only, None, true),
            CodecGuardDecision::NoAlternativeMic { .. }
        ));

        // When lock disabled, never reroute.
        assert_eq!(
            evaluate_codec_guard(&outputs, &inputs, None, false),
            CodecGuardDecision::Disabled
        );
    }

    #[test]
    fn headset_connect_disconnect_restores_remembered_volume_and_fallback_speakers() {
        let speakers = mk_ep(
            "spk-1",
            "Speakers (Realtek Audio)",
            "Realtek",
            EndpointFlow::Render,
            28,
            true,
            true,
        );
        let xm5 = mk_ep(
            "bt-xm5",
            "Headphones (Sony WH-1000XM5 Stereo)",
            "Bluetooth A2DP",
            EndpointFlow::Render,
            90,
            false,
            false,
        );

        let mut store = AudioProfileStore::default();
        store.remember_endpoint(&speakers, Some(EqPreset::WarmNight));
        let mut xm5_mem = xm5.clone();
        xm5_mem.volume_pct = 52;
        store.remember_endpoint(&xm5_mem, Some(EqPreset::StudioMonitor));

        // Verify JSON persistence round-trip.
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let path = std::env::temp_dir().join(format!(
            "glint-audio-profiles-{}-{:016x}.json",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));
        store.save_to(&path).unwrap();
        let loaded = AudioProfileStore::load_from(&path).unwrap();
        assert_eq!(loaded, store);
        let _ = fs::remove_file(&path);

        let mut guard = AudioCodecGuardController::with_store(loaded);

        // Baseline: only speakers connected.
        let init_actions = guard.reconcile_topology(std::slice::from_ref(&speakers), &[]);
        assert!(init_actions.is_empty());

        // Event 1: Sony XM5 headphones connect -> switches to XM5 and restores 52% volume!
        let connect_actions = guard.reconcile_topology(&[speakers.clone(), xm5.clone()], &[]);
        assert!(connect_actions.iter().any(|a| matches!(
            a,
            ProfileSwitchAction::SwitchOutput {
                device_id,
                restore_volume: Some(52),
                ..
            } if device_id == "bt-xm5"
        )));

        // Event 2: Sony XM5 disconnects -> switches back to Speakers and restores 28% volume!
        let disconnect_actions = guard.reconcile_topology(&[speakers], &[]);
        assert!(disconnect_actions.iter().any(|a| matches!(
            a,
            ProfileSwitchAction::SwitchOutput {
                device_id,
                restore_volume: Some(28),
                ..
            } if device_id == "spk-1"
        )));
    }
}
