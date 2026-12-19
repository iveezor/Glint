//! Glint 1.0 Hardware, Audio, Display, Tray & Network IO Domain.
//!
//! Owns 7 full native Rust + Win32 hardware features:
//! - `#3`  `F03AudioStudio`        (`audio_studio.rs`) — Core Audio WASAPI VU meters, `IPolicyConfig` switching, per-app routing & `Ctrl+Shift+M` Mic Guard
//! - `#9`  `F09MonitorStudio`      (`ddcci.rs`)        — Win32 `Dxva2` DDC/CI (Luminance/Contrast/Input), `Link All` sync, 40ms debounced I²C & Circadian Night Shift
//! - `#13` `F13SystemTrayHub`      (`tray_hub.rs`)     — `IUIAutomation` System Tray enumerator/dispatcher, JSON pin/hide rules & multi-source Peripheral Battery Hub
//! - `#32` `F32NetworkVpnSwitcher` (`network_vpn.rs`)  — `GetAdaptersAddresses`, Windows RAS VPN, Tailscale JSON/exit nodes, TCP latency & Privacy DNS presets
//! - `#39` `F39AudioCodecGuard`    (`bt_codec.rs`)     — Per-device remembered volume/EQ profiles, auto-switch & Bluetooth Hi-Fi Stereo A2DP Lock
//! - `#45` `F45GlintAcoustics`     (`acoustics.rs`)    — Opt-in procedural PCM UI ticks & 3 spatialized mechanical switch profiles via low-latency WASAPI
//! - `#48` `F48MediaVisualizer`    (`visualizer.rs`)   — In-place 256-pt radix-2 Hann FFT, 16-band exponential smoother, WASAPI Loopback & album-art color extractor

pub mod acoustics;
pub mod audio_studio;
pub mod bt_codec;
pub mod ddcci;
pub mod network_vpn;
pub mod tray_hub;
pub mod visualizer;

use crate::suite::{
    bus::DirtyFlags, ActionOutcome, FeatureHealth, FeatureId, FeatureRuntime, SuiteAction,
};
use std::collections::BTreeMap;

/// Exact set of Glint 1.0 features owned by `HardwareDomain`.
pub const OWNED_FEATURES: [FeatureId; 7] = [
    FeatureId::F03AudioStudio,
    FeatureId::F09MonitorStudio,
    FeatureId::F13SystemTrayHub,
    FeatureId::F32NetworkVpnSwitcher,
    FeatureId::F39AudioCodecGuard,
    FeatureId::F45GlintAcoustics,
    FeatureId::F48MediaVisualizer,
];

/// Unified Wave 1 Hardware, Audio, Display, Tray & Network IO domain runtime.
pub struct HardwareDomain {
    pub audio: audio_studio::AudioStudioController,
    pub monitors: ddcci::MonitorStudioController,
    pub tray: tray_hub::TrayHubController,
    pub network: network_vpn::NetworkVpnController,
    pub codec_guard: bt_codec::AudioCodecGuardController,
    pub acoustics: acoustics::AcousticsController,
    pub visualizer: visualizer::VisualizerController,
    enabled_flags: BTreeMap<FeatureId, bool>,
    gaming_yield: bool,
    reduce_motion: bool,
    presentation_mode: bool,
    in_voice_call: bool,
    apply_hardware_side_effects: bool,
}

impl Default for HardwareDomain {
    fn default() -> Self {
        Self::new()
    }
}

impl HardwareDomain {
    /// Creates a production `HardwareDomain` with zero startup threads and zero idle CPU.
    pub fn new() -> Self {
        Self::build(true)
    }

    /// Creates a side-effect-free `HardwareDomain` suitable for deterministic unit tests that
    /// must not modify the host PC's live mic mute, display gamma, or DNS adapters.
    pub fn new_simulated() -> Self {
        Self::build(false)
    }

    fn build(apply_hardware_side_effects: bool) -> Self {
        let mut enabled_flags = BTreeMap::new();
        for f in OWNED_FEATURES {
            enabled_flags.insert(f, f.meta().enabled_default);
        }
        Self {
            audio: if apply_hardware_side_effects {
                audio_studio::AudioStudioController::new()
            } else {
                audio_studio::AudioStudioController::with_routing(Default::default())
            },
            monitors: ddcci::MonitorStudioController::new(),
            tray: tray_hub::TrayHubController::new(),
            network: network_vpn::NetworkVpnController::new(),
            codec_guard: if apply_hardware_side_effects {
                bt_codec::AudioCodecGuardController::new()
            } else {
                bt_codec::AudioCodecGuardController::with_store(Default::default())
            },
            acoustics: acoustics::AcousticsController::new(),
            visualizer: visualizer::VisualizerController::new(),
            enabled_flags,
            gaming_yield: false,
            reduce_motion: false,
            presentation_mode: false,
            in_voice_call: false,
            apply_hardware_side_effects,
        }
    }

    pub fn owns(feature: FeatureId) -> bool {
        OWNED_FEATURES.contains(&feature)
    }

    pub fn is_feature_enabled(&self, feature: FeatureId) -> bool {
        self.enabled_flags
            .get(&feature)
            .copied()
            .unwrap_or_else(|| feature.meta().enabled_default)
    }

    pub fn set_feature_enabled(&mut self, feature: FeatureId, enabled: bool) {
        if !Self::owns(feature) {
            return;
        }
        self.enabled_flags.insert(feature, enabled);
        match feature {
            FeatureId::F03AudioStudio if !enabled => self.audio.set_panel_open(false),
            FeatureId::F09MonitorStudio if !enabled => {
                self.monitors.cancel_writes();
                self.monitors
                    .restore_night_shift(self.apply_hardware_side_effects);
            }
            FeatureId::F13SystemTrayHub if !enabled => self.tray.set_open(false),
            FeatureId::F39AudioCodecGuard if !enabled => self.codec_guard.arm(None),
            FeatureId::F45GlintAcoustics => self.acoustics.set_enabled(enabled),
            FeatureId::F48MediaVisualizer => self.visualizer.set_enabled(enabled),
            _ => {}
        }
    }

    /// Synchronizes global environment gates (Gaming Auto-Yield #20, Reduce Motion, Presentation,
    /// active voice call) across all hardware subsystems.
    pub fn sync_environment_gates(
        &mut self,
        gaming_yield: bool,
        reduce_motion: bool,
        presentation_mode: bool,
        in_voice_call: bool,
    ) {
        self.gaming_yield = gaming_yield;
        self.reduce_motion = reduce_motion;
        self.presentation_mode = presentation_mode;
        self.in_voice_call = in_voice_call;
        self.acoustics
            .set_suppression_context(in_voice_call, gaming_yield, presentation_mode);
        self.visualizer.update_gates(reduce_motion, gaming_yield);
    }

    fn handle_custom(
        &mut self,
        feature: FeatureId,
        command: &str,
        payload: Option<&str>,
    ) -> ActionOutcome {
        let cmd = command.trim().to_ascii_lowercase();
        match feature {
            FeatureId::F03AudioStudio => match cmd.as_str() {
                "open" => {
                    self.audio.set_panel_open(true);
                    let _ = self.audio.refresh_live();
                    ActionOutcome::handled(feature, "Audio Studio opened", DirtyFlags::AUDIO)
                }
                "close" => {
                    self.audio.set_panel_open(false);
                    ActionOutcome::handled(
                        feature,
                        "Audio Studio closed (0% VU CPU)",
                        DirtyFlags::AUDIO,
                    )
                }
                "poll_vu" => {
                    let polled = self.audio.poll_vu_meters_if_open();
                    ActionOutcome::handled(
                        feature,
                        if polled {
                            "VU meters updated"
                        } else {
                            "Audio Studio closed; skipped VU poll"
                        },
                        if polled {
                            DirtyFlags::AUDIO
                        } else {
                            DirtyFlags::NONE
                        },
                    )
                }
                "noise_gate_on" => {
                    self.audio.set_noise_gate(true);
                    ActionOutcome::handled(feature, "Mic noise gate enabled", DirtyFlags::AUDIO)
                }
                "noise_gate_off" => {
                    self.audio.set_noise_gate(false);
                    ActionOutcome::handled(feature, "Mic noise gate disabled", DirtyFlags::AUDIO)
                }
                "auto_gain_on" => {
                    self.audio.set_auto_gain(true);
                    ActionOutcome::handled(feature, "Mic auto-gain enabled", DirtyFlags::AUDIO)
                }
                "auto_gain_off" => {
                    self.audio.set_auto_gain(false);
                    ActionOutcome::handled(feature, "Mic auto-gain disabled", DirtyFlags::AUDIO)
                }
                _ => ActionOutcome::rejected(
                    feature,
                    format!("unknown Audio Studio command `{cmd}`"),
                ),
            },
            FeatureId::F09MonitorStudio => match cmd.as_str() {
                "refresh" => {
                    let count = self.monitors.refresh_monitors().len();
                    ActionOutcome::handled(
                        feature,
                        format!("Discovered {count} physical monitor(s)"),
                        DirtyFlags::DISPLAYS,
                    )
                }
                "link_all_on" => {
                    self.monitors.set_link_all(true);
                    ActionOutcome::handled(
                        feature,
                        "Link All proportional brightness enabled",
                        DirtyFlags::DISPLAYS,
                    )
                }
                "link_all_off" => {
                    self.monitors.set_link_all(false);
                    ActionOutcome::handled(
                        feature,
                        "Link All brightness disabled",
                        DirtyFlags::DISPLAYS,
                    )
                }
                "restore_gamma" => {
                    self.monitors
                        .restore_night_shift(self.apply_hardware_side_effects);
                    if let Some(error) = self.monitors.gamma_error.clone() {
                        return ActionOutcome::rejected(feature, error);
                    }
                    ActionOutcome::handled(
                        feature,
                        "No pending display gamma changes",
                        DirtyFlags::DISPLAYS,
                    )
                }
                "set_contrast" => {
                    let Some(raw) = payload else {
                        return ActionOutcome::rejected(
                            feature,
                            "missing contrast payload `id:pct`",
                        );
                    };
                    let Some((mon_id, pct_s)) = raw.rsplit_once(':') else {
                        return ActionOutcome::rejected(feature, "expected `monitor_id:percent`");
                    };
                    let Ok(pct) = pct_s.trim().parse::<u8>() else {
                        return ActionOutcome::rejected(feature, "invalid contrast percentage");
                    };
                    if self.apply_hardware_side_effects {
                        if let Err(err) = self.monitors.set_contrast(mon_id.trim(), pct.min(100)) {
                            return ActionOutcome::rejected(feature, err);
                        }
                    }
                    ActionOutcome::handled(
                        feature,
                        format!("Contrast request · {}% on {}", pct.min(100), mon_id.trim()),
                        DirtyFlags::DISPLAYS,
                    )
                }
                _ => ActionOutcome::rejected(
                    feature,
                    format!("unknown Monitor Studio command `{cmd}`"),
                ),
            },
            FeatureId::F13SystemTrayHub => match cmd.as_str() {
                "refresh" => {
                    let alerts = self.tray.refresh_live(false);
                    ActionOutcome::handled(
                        feature,
                        format!(
                            "Tray refreshed ({} icons, {} batteries, {} low alerts)",
                            self.tray.icons().len(),
                            self.tray.batteries().len(),
                            alerts.len()
                        ),
                        DirtyFlags::TRAY_BATTERIES,
                    )
                }
                "pin" | "overflow" | "hide" => {
                    let Some(key) = payload.map(str::trim).filter(|s| !s.is_empty()) else {
                        return ActionOutcome::rejected(feature, "missing tray icon key");
                    };
                    let vis = match cmd.as_str() {
                        "pin" => tray_hub::TrayVisibility::Pinned,
                        "hide" => tray_hub::TrayVisibility::Hidden,
                        _ => tray_hub::TrayVisibility::Overflow,
                    };
                    self.tray.set_icon_rule(key, vis);
                    ActionOutcome::handled(
                        feature,
                        format!("Tray icon `{key}` set to {vis:?}"),
                        DirtyFlags::TRAY_BATTERIES,
                    )
                }
                _ => ActionOutcome::rejected(feature, format!("unknown Tray Hub command `{cmd}`")),
            },
            FeatureId::F32NetworkVpnSwitcher => match cmd.as_str() {
                "refresh" => {
                    self.network.refresh_live(false, false);
                    ActionOutcome::handled(
                        feature,
                        format!(
                            "Network refreshed ({} adapters, {} VPNs)",
                            self.network.adapters().len(),
                            self.network.vpns().len()
                        ),
                        DirtyFlags::NETWORK_VPN,
                    )
                }
                "exit_node" => {
                    if !self.apply_hardware_side_effects {
                        return ActionOutcome::handled(
                            feature,
                            format!("Simulated Tailscale exit node {:?}", payload),
                            DirtyFlags::NETWORK_VPN,
                        );
                    }
                    match network_vpn::set_tailscale_exit_node(payload) {
                        Ok(msg) => ActionOutcome::handled(feature, msg, DirtyFlags::NETWORK_VPN),
                        Err(err) => ActionOutcome::rejected(feature, err),
                    }
                }
                _ => ActionOutcome::rejected(feature, format!("unknown Network command `{cmd}`")),
            },
            FeatureId::F39AudioCodecGuard => match cmd.as_str() {
                "lock_on" => {
                    self.codec_guard.set_a2dp_stereo_lock(true);
                    ActionOutcome::handled(
                        feature,
                        "Stereo preferred · choose a call mic in Codec Guard",
                        DirtyFlags::AUDIO,
                    )
                }
                "lock_off" => {
                    self.codec_guard.set_a2dp_stereo_lock(false);
                    ActionOutcome::handled(
                        feature,
                        "Stereo preference off · automatic switching stopped",
                        DirtyFlags::AUDIO,
                    )
                }
                "enforce" => {
                    if !self.apply_hardware_side_effects {
                        return ActionOutcome::handled(
                            feature,
                            "Simulated guard check",
                            DirtyFlags::NONE,
                        );
                    }
                    match self.codec_guard.enforce_live(
                        self.in_voice_call || audio_studio::capture_in_use().unwrap_or(true),
                    ) {
                        Ok(msg) => ActionOutcome::handled(feature, msg, DirtyFlags::AUDIO),
                        Err(err) => ActionOutcome::rejected(feature, err),
                    }
                }
                _ => {
                    ActionOutcome::rejected(feature, format!("unknown Codec Guard command `{cmd}`"))
                }
            },
            FeatureId::F45GlintAcoustics => match cmd.as_str() {
                "ui_cue" => {
                    let cue = match payload
                        .unwrap_or("snap")
                        .trim()
                        .to_ascii_lowercase()
                        .as_str()
                    {
                        "pin" => acoustics::UiSoundCue::Pin,
                        "error" => acoustics::UiSoundCue::Error,
                        "close" | "capture" => acoustics::UiSoundCue::Capture,
                        "complete" => acoustics::UiSoundCue::Complete,
                        _ => acoustics::UiSoundCue::Snap,
                    };
                    let played = self
                        .acoustics
                        .play_ui_cue(cue, 0.0, self.apply_hardware_side_effects)
                        .is_some();
                    ActionOutcome::handled(
                        feature,
                        if played {
                            format!("Queued Glint Glass cue {cue:?}")
                        } else {
                            "Acoustics muted or disabled".into()
                        },
                        DirtyFlags::NONE,
                    )
                }
                "profile" => {
                    let prof = match payload
                        .unwrap_or("thocky")
                        .trim()
                        .to_ascii_lowercase()
                        .as_str()
                    {
                        "panda" | "holypanda" | "holy_panda_tactile" => {
                            acoustics::KeySwitchProfile::HolyPandaTactile
                        }
                        "topre" | "quiet" | "quiet_topre" => {
                            acoustics::KeySwitchProfile::QuietTopre
                        }
                        _ => acoustics::KeySwitchProfile::ThockyLinear,
                    };
                    self.acoustics.set_key_profile(prof);
                    ActionOutcome::handled(
                        feature,
                        format!("Mechanical switch profile: {}", prof.label()),
                        DirtyFlags::NONE,
                    )
                }
                "mech_keys_on" => {
                    self.acoustics.set_mechanical_keys_enabled(true);
                    ActionOutcome::handled(
                        feature,
                        "Mechanical key feedback enabled",
                        DirtyFlags::NONE,
                    )
                }
                "mech_keys_off" => {
                    self.acoustics.set_mechanical_keys_enabled(false);
                    ActionOutcome::handled(
                        feature,
                        "Mechanical key feedback disabled",
                        DirtyFlags::NONE,
                    )
                }
                _ => ActionOutcome::rejected(feature, format!("unknown Acoustics command `{cmd}`")),
            },
            FeatureId::F48MediaVisualizer => match cmd.as_str() {
                "media_playing" => {
                    if !self.apply_hardware_side_effects {
                        return ActionOutcome::handled(
                            feature,
                            "Simulated media playback",
                            DirtyFlags::CENTER_PILL,
                        );
                    }
                    self.visualizer.set_playback_and_gates(
                        true,
                        self.reduce_motion,
                        self.gaming_yield,
                    );
                    ActionOutcome::handled(
                        feature,
                        "Visualizer playback active",
                        DirtyFlags::CENTER_PILL | DirtyFlags::DOCK,
                    )
                }
                "media_paused" => {
                    self.visualizer.set_playback_and_gates(
                        false,
                        self.reduce_motion,
                        self.gaming_yield,
                    );
                    ActionOutcome::handled(
                        feature,
                        "Visualizer paused (0% CPU)",
                        DirtyFlags::CENTER_PILL | DirtyFlags::DOCK,
                    )
                }
                _ => {
                    ActionOutcome::rejected(feature, format!("unknown Visualizer command `{cmd}`"))
                }
            },
            _ => ActionOutcome::Unhandled,
        }
    }
}

impl FeatureRuntime for HardwareDomain {
    fn domain_name(&self) -> &'static str {
        "hardware"
    }

    fn owned_features(&self) -> &'static [FeatureId] {
        &OWNED_FEATURES
    }

    fn handle_action(&mut self, action: &SuiteAction) -> ActionOutcome {
        match action {
            SuiteAction::ToggleMicMute => {
                if !self.is_feature_enabled(FeatureId::F03AudioStudio) {
                    return ActionOutcome::rejected(
                        FeatureId::F03AudioStudio,
                        "Audio Studio disabled",
                    );
                }
                let muted = if self.apply_hardware_side_effects {
                    let state = self.audio.toggle_mic_guard();
                    if !state.applied_to_hardware {
                        return ActionOutcome::rejected(
                            FeatureId::F03AudioStudio,
                            "Mic update unconfirmed. Check Windows Sound.",
                        );
                    }
                    state.muted
                } else {
                    !self.audio.mic_muted()
                };
                ActionOutcome::handled(
                    FeatureId::F03AudioStudio,
                    if muted {
                        "Hardware Mic Guard: Muted"
                    } else {
                        "Hardware Mic Guard: Live"
                    },
                    DirtyFlags::AUDIO | DirtyFlags::PRIVACY_GUARD | DirtyFlags::CENTER_PILL,
                )
            }
            SuiteAction::RouteAppAudio { pid, device_id } => {
                if device_id.trim().is_empty() {
                    return ActionOutcome::rejected(
                        FeatureId::F03AudioStudio,
                        "empty target device_id",
                    );
                }
                let detail = if self.apply_hardware_side_effects {
                    let result = self.audio.route_app_audio(*pid, device_id);
                    if !result.applied_native {
                        return ActionOutcome::rejected(FeatureId::F03AudioStudio, result.detail);
                    }
                    result.detail
                } else {
                    self.audio
                        .routing_matrix_mut()
                        .set_route(*pid, None, device_id.clone());
                    format!("Simulated routing of PID {pid} to {device_id}")
                };
                ActionOutcome::handled(FeatureId::F03AudioStudio, detail, DirtyFlags::AUDIO)
            }
            SuiteAction::SetMasterAudioDevice { device_id } => {
                if device_id.trim().is_empty() {
                    return ActionOutcome::rejected(
                        FeatureId::F03AudioStudio,
                        "empty master audio device_id",
                    );
                }
                let msg = if self.apply_hardware_side_effects {
                    let result = self.audio.switch_default_device(device_id);
                    if !result.applied_native {
                        return ActionOutcome::rejected(FeatureId::F03AudioStudio, result.detail);
                    }
                    result.detail
                } else {
                    format!("Simulated default audio device switch to {device_id}")
                };
                ActionOutcome::handled(FeatureId::F03AudioStudio, msg, DirtyFlags::AUDIO)
            }
            SuiteAction::SetMonitorBrightness {
                monitor_id,
                percent,
            } => {
                let pct = (*percent).min(100);
                let count = if self.apply_hardware_side_effects {
                    match self.monitors.set_brightness(monitor_id, pct) {
                        Ok(count) => count,
                        Err(err) => {
                            return ActionOutcome::rejected(FeatureId::F09MonitorStudio, err)
                        }
                    }
                } else {
                    1
                };
                ActionOutcome::handled(
                    FeatureId::F09MonitorStudio,
                    format!(
                        "Queued {pct}% brightness for {count} display(s) · check Monitor Studio"
                    ),
                    DirtyFlags::DISPLAYS,
                )
            }
            SuiteAction::SetMonitorInput {
                monitor_id,
                vcp_code,
            } => {
                let src = ddcci::MonitorInputSource::from_vcp_code(*vcp_code);
                if self.apply_hardware_side_effects {
                    if let Err(err) = self.monitors.set_input_source(monitor_id, *vcp_code) {
                        return ActionOutcome::rejected(FeatureId::F09MonitorStudio, err);
                    }
                }
                ActionOutcome::handled(
                    FeatureId::F09MonitorStudio,
                    format!("Queued {monitor_id} input switch to {}", src.label()),
                    DirtyFlags::DISPLAYS,
                )
            }
            SuiteAction::SetNightShiftKelvin { kelvin } => {
                let clamped =
                    (*kelvin).clamp(ddcci::MIN_NIGHT_SHIFT_KELVIN, ddcci::MAX_NIGHT_SHIFT_KELVIN);
                if let Err(err) = self
                    .monitors
                    .set_night_shift_kelvin(clamped, self.apply_hardware_side_effects)
                {
                    return ActionOutcome::rejected(FeatureId::F09MonitorStudio, err);
                }
                ActionOutcome::handled(
                    FeatureId::F09MonitorStudio,
                    format!("Circadian Night Shift set to {clamped}K"),
                    DirtyFlags::DISPLAYS,
                )
            }
            SuiteAction::OpenSystemTrayHub => {
                let next_open = !self.tray.is_open();
                self.tray.set_open(next_open);
                if next_open && self.apply_hardware_side_effects {
                    let _ = self.tray.refresh_live(false);
                }
                ActionOutcome::handled(
                    FeatureId::F13SystemTrayHub,
                    if next_open {
                        "Opened System Tray & Battery Hub"
                    } else {
                        "Closed System Tray & Battery Hub"
                    },
                    DirtyFlags::TRAY_BATTERIES,
                )
            }
            SuiteAction::ToggleVpn { name } => {
                if name.trim().is_empty() {
                    return ActionOutcome::rejected(
                        FeatureId::F32NetworkVpnSwitcher,
                        "empty VPN profile name",
                    );
                }
                if !self.apply_hardware_side_effects {
                    return ActionOutcome::handled(
                        FeatureId::F32NetworkVpnSwitcher,
                        format!("Simulated toggle VPN `{name}`"),
                        DirtyFlags::NETWORK_VPN,
                    );
                }
                match self.network.toggle_vpn(name) {
                    Ok(msg) => ActionOutcome::handled(
                        FeatureId::F32NetworkVpnSwitcher,
                        msg,
                        DirtyFlags::NETWORK_VPN,
                    ),
                    Err(err) => ActionOutcome::rejected(FeatureId::F32NetworkVpnSwitcher, err),
                }
            }
            SuiteAction::SetDnsPreset { preset } => {
                let Some(parsed) = network_vpn::DnsPreset::from_name(preset) else {
                    return ActionOutcome::rejected(
                        FeatureId::F32NetworkVpnSwitcher,
                        format!("unknown DNS preset `{preset}`"),
                    );
                };
                match self
                    .network
                    .set_dns_preset(parsed, self.apply_hardware_side_effects)
                {
                    Ok(msg) => ActionOutcome::handled(
                        FeatureId::F32NetworkVpnSwitcher,
                        msg,
                        DirtyFlags::NETWORK_VPN,
                    ),
                    Err(err) => ActionOutcome::rejected(FeatureId::F32NetworkVpnSwitcher, err),
                }
            }
            SuiteAction::OpenFeature { feature } if Self::owns(*feature) => match feature {
                FeatureId::F03AudioStudio => {
                    self.audio.set_panel_open(true);
                    ActionOutcome::handled(*feature, "Opened Audio Studio", DirtyFlags::AUDIO)
                }
                FeatureId::F09MonitorStudio => ActionOutcome::handled(
                    *feature,
                    "Opened Display & Night Shift Studio",
                    DirtyFlags::DISPLAYS,
                ),
                FeatureId::F13SystemTrayHub => {
                    self.tray.set_open(true);
                    ActionOutcome::handled(
                        *feature,
                        "Opened System Tray Hub",
                        DirtyFlags::TRAY_BATTERIES,
                    )
                }
                FeatureId::F32NetworkVpnSwitcher => ActionOutcome::handled(
                    *feature,
                    "Opened Network & VPN Switcher",
                    DirtyFlags::NETWORK_VPN,
                ),
                FeatureId::F39AudioCodecGuard => ActionOutcome::handled(
                    *feature,
                    "Opened Bluetooth A2DP Codec Guard",
                    DirtyFlags::AUDIO,
                ),
                FeatureId::F45GlintAcoustics => ActionOutcome::handled(
                    *feature,
                    "Opened Glint Acoustics settings",
                    DirtyFlags::NONE,
                ),
                FeatureId::F48MediaVisualizer => ActionOutcome::handled(
                    *feature,
                    "Opened Media Visualizer settings",
                    DirtyFlags::CENTER_PILL,
                ),
                _ => ActionOutcome::Unhandled,
            },
            SuiteAction::ToggleFeature { feature } if Self::owns(*feature) => {
                let next = !self.is_feature_enabled(*feature);
                self.set_feature_enabled(*feature, next);
                ActionOutcome::handled(
                    *feature,
                    format!(
                        "{} {}",
                        feature.slug(),
                        if next { "enabled" } else { "disabled" }
                    ),
                    DirtyFlags::SUITE_CONFIG,
                )
            }
            SuiteAction::SetFeatureEnabled { feature, enabled } if Self::owns(*feature) => {
                self.set_feature_enabled(*feature, *enabled);
                ActionOutcome::handled(
                    *feature,
                    format!(
                        "{} {}",
                        feature.slug(),
                        if *enabled { "enabled" } else { "disabled" }
                    ),
                    DirtyFlags::SUITE_CONFIG,
                )
            }
            SuiteAction::Custom {
                feature,
                command,
                payload,
            } if Self::owns(*feature) => self.handle_custom(*feature, command, payload.as_deref()),
            _ => ActionOutcome::Unhandled,
        }
    }

    fn health_report(&self) -> Vec<FeatureHealth> {
        let f03 = if !self.is_feature_enabled(FeatureId::F03AudioStudio) {
            FeatureHealth::disabled(FeatureId::F03AudioStudio, "Audio Studio disabled")
        } else if self.audio.is_panel_open() {
            FeatureHealth::active(
                FeatureId::F03AudioStudio,
                format!(
                    "Panel open (VU live, mic={})",
                    if self.audio.mic_muted() {
                        "muted"
                    } else {
                        "live"
                    }
                ),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F03AudioStudio,
                format!(
                    "Idle 0% VU CPU (mic={})",
                    if self.audio.mic_muted() {
                        "muted"
                    } else {
                        "live"
                    }
                ),
            )
        };

        let f09 = if !self.is_feature_enabled(FeatureId::F09MonitorStudio) {
            FeatureHealth::disabled(FeatureId::F09MonitorStudio, "Monitor Studio disabled")
        } else if let Some(error) = &self.monitors.gamma_error {
            FeatureHealth::ready(FeatureId::F09MonitorStudio, error.clone())
        } else if self.monitors.night_shift().enabled {
            FeatureHealth::active(
                FeatureId::F09MonitorStudio,
                format!(
                    "Night Shift {}K ({} monitors)",
                    self.monitors.night_shift().current_kelvin,
                    self.monitors.monitors().len()
                ),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F09MonitorStudio,
                format!("DDC/CI ready ({} monitors)", self.monitors.monitors().len()),
            )
        };

        let f13 = if !self.is_feature_enabled(FeatureId::F13SystemTrayHub) {
            FeatureHealth::disabled(FeatureId::F13SystemTrayHub, "System Tray Hub disabled")
        } else if self.tray.is_open() {
            FeatureHealth::active(
                FeatureId::F13SystemTrayHub,
                format!(
                    "Open ({} tray icons, {} peripherals)",
                    self.tray.icons().len(),
                    self.tray.batteries().len()
                ),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F13SystemTrayHub,
                format!("{} peripherals tracked", self.tray.batteries().len()),
            )
        };

        let f32 = if !self.is_feature_enabled(FeatureId::F32NetworkVpnSwitcher) {
            FeatureHealth::disabled(
                FeatureId::F32NetworkVpnSwitcher,
                "Network switcher disabled",
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F32NetworkVpnSwitcher,
                format!(
                    "{} adapters · {} VPNs",
                    self.network.adapters().len(),
                    self.network.vpns().len()
                ),
            )
        };

        let f39 = if !self.is_feature_enabled(FeatureId::F39AudioCodecGuard) {
            FeatureHealth::disabled(FeatureId::F39AudioCodecGuard, "BT A2DP Guard disabled")
        } else if self.codec_guard.approved_mic().is_some() {
            FeatureHealth::active(
                FeatureId::F39AudioCodecGuard,
                format!(
                    "Communications mic guard armed ({} changes)",
                    self.codec_guard.mitigations_applied()
                ),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F39AudioCodecGuard,
                "Choose an alternative mic to arm Codec Guard",
            )
        };

        let f45 = if !self.acoustics.config().enabled {
            FeatureHealth::disabled(
                FeatureId::F45GlintAcoustics,
                "Opt-in acoustics off (0% CPU)",
            )
        } else if self.acoustics.is_suppressed() {
            FeatureHealth::yielded(
                FeatureId::F45GlintAcoustics,
                "Auto-muted (call / gaming / presentation)",
            )
        } else {
            FeatureHealth::active(
                FeatureId::F45GlintAcoustics,
                format!("Active ({})", self.acoustics.config().key_profile.label()),
            )
        };

        let f48 = if !self.visualizer.is_enabled() {
            FeatureHealth::disabled(
                FeatureId::F48MediaVisualizer,
                "Opt-in visualizer off (0% CPU)",
            )
        } else if self.gaming_yield || self.reduce_motion {
            FeatureHealth::yielded(
                FeatureId::F48MediaVisualizer,
                "Yielded (Gaming / Reduce Motion, 0% CPU)",
            )
        } else if self.visualizer.is_running() && self.visualizer.current_frame().active {
            FeatureHealth::active(FeatureId::F48MediaVisualizer, self.visualizer.status())
        } else {
            FeatureHealth::ready(FeatureId::F48MediaVisualizer, self.visualizer.status())
        };

        vec![f03, f09, f13, f32, f39, f45, f48]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        suite::DomainStatus,
        theme_studio::{DockCompaction, ResponsiveMetrics, ViewportClass},
    };

    #[test]
    fn hardware_domain_implements_feature_runtime_for_all_7_features() {
        let mut domain = HardwareDomain::new_simulated();
        assert_eq!(domain.domain_name(), "hardware");
        assert_eq!(domain.owned_features().len(), 7);
        assert_eq!(domain.health_report().len(), 7);

        // Opt-in #45 and #48 default strictly Disabled (0% CPU).
        let report = domain.health_report();
        assert!(report.iter().any(
            |h| h.feature == FeatureId::F45GlintAcoustics && h.status == DomainStatus::Disabled
        ));
        assert!(report
            .iter()
            .any(|h| h.feature == FeatureId::F48MediaVisualizer
                && h.status == DomainStatus::Disabled));

        // Exercise core SuiteAction dispatches safely in simulated mode.
        assert!(domain
            .handle_action(&SuiteAction::ToggleMicMute)
            .is_handled());
        assert!(domain
            .handle_action(&SuiteAction::RouteAppAudio {
                pid: 1234,
                device_id: "dev-headphones".into(),
            })
            .is_handled());
        assert_eq!(
            domain.audio.routing_matrix().route_for(1234, ""),
            Some("dev-headphones")
        );
        let fresh = HardwareDomain::new_simulated();
        assert_eq!(fresh.audio.routing_matrix().route_for(1234, ""), None);
        assert!(domain
            .handle_action(&SuiteAction::SetMasterAudioDevice {
                device_id: "dev-speakers".into(),
            })
            .is_handled());
        assert!(domain
            .handle_action(&SuiteAction::SetMonitorBrightness {
                monitor_id: "mon-1".into(),
                percent: 75,
            })
            .is_handled());
        assert!(domain
            .handle_action(&SuiteAction::SetMonitorInput {
                monitor_id: "mon-1".into(),
                vcp_code: ddcci::MonitorInputSource::DisplayPort1.vcp_code(),
            })
            .is_handled());
        assert!(domain
            .handle_action(&SuiteAction::SetNightShiftKelvin { kelvin: 3200 })
            .is_handled());
        assert_eq!(domain.monitors.night_shift().current_kelvin, 3200);
        assert!(domain
            .handle_action(&SuiteAction::OpenSystemTrayHub)
            .is_handled());
        assert!(domain
            .handle_action(&SuiteAction::ToggleVpn {
                name: "Work VPN".into(),
            })
            .is_handled());
        assert!(domain
            .handle_action(&SuiteAction::SetDnsPreset {
                preset: "cloudflare".into(),
            })
            .is_handled());
        assert_eq!(
            domain.network.active_dns_preset(),
            network_vpn::DnsPreset::Cloudflare
        );

        // Enable #45 and #48, then engage Gaming Auto-Yield -> both must report Yielded & 0 threads.
        assert!(domain
            .handle_action(&SuiteAction::SetFeatureEnabled {
                feature: FeatureId::F45GlintAcoustics,
                enabled: true,
            })
            .is_handled());
        assert!(domain
            .handle_action(&SuiteAction::SetFeatureEnabled {
                feature: FeatureId::F48MediaVisualizer,
                enabled: true,
            })
            .is_handled());
        domain.sync_environment_gates(true, false, false, false);
        let yielded_report = domain.health_report();
        assert!(yielded_report.iter().any(
            |h| h.feature == FeatureId::F45GlintAcoustics && h.status == DomainStatus::Yielded
        ));
        assert!(yielded_report.iter().any(
            |h| h.feature == FeatureId::F48MediaVisualizer && h.status == DomainStatus::Yielded
        ));
        assert!(!domain.visualizer.is_running());

        // Unrelated action returns Unhandled.
        assert_eq!(
            domain.handle_action(&SuiteAction::StartColorPicker),
            ActionOutcome::Unhandled
        );
    }

    #[test]
    fn all_hardware_panels_pass_zero_overlap_across_all_9_viewport_configs() {
        let configs = [
            (
                "1280x720@100%",
                1280u32,
                720u32,
                96u32,
                ViewportClass::Compact,
                DockCompaction::Compact,
            ),
            (
                "1366x768@100%",
                1366,
                768,
                96,
                ViewportClass::Compact,
                DockCompaction::Compact,
            ),
            (
                "1920x1080@100%",
                1920,
                1080,
                96,
                ViewportClass::Standard,
                DockCompaction::Full,
            ),
            (
                "1920x1080@125%",
                1920,
                1080,
                120,
                ViewportClass::Standard,
                DockCompaction::Full,
            ),
            (
                "2560x1440@150%",
                2560,
                1440,
                144,
                ViewportClass::Standard,
                DockCompaction::Full,
            ),
            (
                "3440x1440 Ultrawide",
                3440,
                1440,
                96,
                ViewportClass::Ultrawide,
                DockCompaction::Full,
            ),
            (
                "3840x2160@200%",
                3840,
                2160,
                192,
                ViewportClass::Standard,
                DockCompaction::Full,
            ),
            (
                "1080x1920 Portrait@100%",
                1080,
                1920,
                96,
                ViewportClass::Portrait,
                DockCompaction::SplitStacked,
            ),
            (
                "1080x1920 Portrait@150%",
                1080,
                1920,
                144,
                ViewportClass::Portrait,
                DockCompaction::SplitStacked,
            ),
        ];

        let bars = [0.5f32; visualizer::SPECTRUM_BANDS];
        for (label, w, h, dpi, exp_class, exp_comp) in configs {
            let m = ResponsiveMetrics::for_viewport(w, h, dpi);
            assert_eq!(m.class, exp_class, "{label}");
            assert_eq!(m.compaction, exp_comp, "{label}");

            let audio = audio_studio::AudioStudioLayout::compute(&m, m.viewport_w * 0.25, 6);
            let mon = ddcci::MonitorStudioLayout::compute(&m, m.viewport_w * 0.70, 2);
            let tray = tray_hub::TrayHubLayout::compute(&m, m.viewport_w * 0.85, 4);
            let net = network_vpn::NetworkPanelLayout::compute(&m, m.viewport_w * 0.15);
            let vis = visualizer::VisualizerLayout::compute(&m, &bars);

            for (name, rect) in [
                ("audio", audio.panel),
                ("monitor", mon.panel),
                ("tray", tray.card),
                ("network", net.card),
                ("visualizer", vis.container),
            ] {
                assert!(
                    m.is_non_overlapping(rect),
                    "{label}: {name} panel overlapped dock or clipped viewport ({rect:?})"
                );
            }
        }
    }
}
