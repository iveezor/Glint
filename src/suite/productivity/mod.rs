#![allow(dead_code)] // Wave 3 Productivity, Sync & Smart Home domain APIs consumed by Wave 4 shell integration.
//! Glint 1.0 Productivity, Sync & Smart Home Domain (`#23`, `#25`, `#27`, `#29`, `#46`).
//!
//! Submodules:
//! - [`calendar_sync`]: Feature `#23` Calendar Sync 2.0 — RFC 5545 `.ics` parser, Google/Outlook
//!   OAuth2 loopback PKCE + Credential Manager vault, offline cache & 5-minute Next-Meeting pill.
//! - [`focus_v2`]: Feature `#25` Focus Studio 2.0 — Custom Pomodoro presets, 6-layer pure-Rust
//!   procedural WASAPI soundscape synth, Focus Shield distraction guard & weekly streak analytics.
//! - [`tasks_v2`]: Feature `#27` Today Tasks 2.0 — Natural-language task parser, expandable
//!   subtasks with completion arc, drag-reorder, due reminders & 2-way Obsidian/Markdown sync.
//! - [`profile_sync`]: Feature `#29` Portable `.glintprofile` backup with `%USERPROFILE%`/`C:`<->`D:`
//!   path normalization, PBKDF2 + ChaCha20-Poly1305 E2EE multi-PC sync & WIC PNG Setup Showcase cards.
//! - [`smart_home`]: Feature `#46` Opt-in local-LAN Smart Home Quick Controls (Home Assistant REST,
//!   Philips Hue Bridge v2 CLIP, WLED JSON/DRGB & Govee LAN UDP + Workspace Profile triggers).

pub mod calendar_sync;
pub mod focus_v2;
pub mod profile_sync;
pub mod smart_home;
pub mod tasks_v2;

use crate::suite::{
    bus::{DirtyFlags, LiveActivityFrame},
    ActionOutcome, DomainStatus, FeatureHealth, FeatureId, FeatureRuntime, SuiteAction,
};
use calendar_sync::{now_epoch_secs, CalendarSyncManager};
use focus_v2::{
    FocusPhase, FocusPreset, FocusStudioController, FocusTag, ShieldAction, SoundLayer,
};
use profile_sync::{
    generate_setup_showcase_png, GlintProfileSnapshot, PathEnvironment, ProfileSyncManager,
    SHOWCASE_DEFAULT_HEIGHT, SHOWCASE_DEFAULT_WIDTH,
};
use smart_home::{
    execute_lan_http_request, parse_quick_light_command, send_govee_udp_packets, PreparedLanPacket,
    SmartHomeController,
};
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
};
use tasks_v2::TodayTasksManager;

/// Exact set of 5 Glint 1.0 features owned by [`ProductivityDomain`].
pub const OWNED_FEATURES: [FeatureId; 5] = [
    FeatureId::F23CalendarSync,
    FeatureId::F25FocusStudio,
    FeatureId::F27TodayTasksPro,
    FeatureId::F29ProfileSync,
    FeatureId::F46SmartHomeControls,
];

/// Unified Wave 3 runtime controller for Calendar Sync 2.0 (`#23`), Focus Studio 2.0 (`#25`),
/// Today Tasks 2.0 (`#27`), Portable Profile Backup / E2EE Sync (`#29`), and Smart Home LAN (`#46`).
pub struct ProductivityDomain {
    pub calendar: CalendarSyncManager,
    pub focus: FocusStudioController,
    pub tasks: TodayTasksManager,
    pub profile_sync: ProfileSyncManager,
    pub smart_home: SmartHomeController,
    pub light_results: std::collections::BTreeMap<String, String>,
    pub light_error: Option<String>,
    light_rx: Option<std::sync::mpsc::Receiver<(String, String)>>,
    execute_side_effects: bool,
}

impl Default for ProductivityDomain {
    fn default() -> Self {
        Self::new()
    }
}

impl ProductivityDomain {
    /// Creates a production `ProductivityDomain` with zero startup threads and zero idle CPU.
    pub fn new() -> Self {
        Self::build(true)
    }

    /// Creates a side-effect-free `ProductivityDomain` for deterministic unit tests
    /// (skips `ShellExecuteW`, live WASAPI threads, and live LAN socket sends unless called directly).
    pub fn new_simulated() -> Self {
        Self::build(false)
    }

    fn build(execute_side_effects: bool) -> Self {
        Self {
            calendar: CalendarSyncManager::new(),
            focus: FocusStudioController::new(),
            tasks: TodayTasksManager::new(),
            profile_sync: ProfileSyncManager::new(),
            smart_home: SmartHomeController::new(),
            light_rx: None,
            light_results: Default::default(),
            light_error: None,
            execute_side_effects,
        }
    }

    pub fn owns(feature: FeatureId) -> bool {
        OWNED_FEATURES.contains(&feature)
    }

    /// Collects all active Dynamic Center Pill frames emitted by `#23`, `#25`, and `#27`.
    pub fn collect_live_activity_frames(&mut self, now_s: i64) -> Vec<LiveActivityFrame> {
        let mut frames = Vec::new();
        if let Some(meeting) = self.calendar.project_next_meeting_pill(now_s) {
            frames.push(meeting.frame);
        }
        if let Some(focus_pill) = self.focus.project_focus_pill(now_s) {
            frames.push(focus_pill);
        }
        frames.extend(self.tasks.collect_due_reminders(now_s));
        frames.sort_by(|a, b| b.priority.cmp(&a.priority).then_with(|| a.id.cmp(&b.id)));
        frames
    }

    /// Reacts to a Workspace Profile change (`#4` -> `#46`), preparing/dispatching bound LAN lights.
    pub fn on_workspace_profile_activated(&mut self, profile_name: &str) -> Vec<PreparedLanPacket> {
        if !self.smart_home.enabled {
            return Vec::new();
        }
        self.light_error = None;
        let mut prepared = self.smart_home.clone();
        let packets = match prepared.trigger_workspace_profile(profile_name, None) {
            Ok(packets) => packets,
            Err(e) => {
                self.light_error = Some(e.to_string());
                return Vec::new();
            }
        };
        if self.execute_side_effects && !packets.is_empty() {
            if let Err(e) = self.queue_lights(packets.clone()) {
                self.light_error = Some(e);
                return Vec::new();
            }
        } else if !self.execute_side_effects {
            self.smart_home = prepared;
        }
        packets
    }

    pub fn lights_busy(&self) -> bool {
        self.light_rx.is_some()
    }
    pub fn poll_lights(&mut self) -> bool {
        let Some(rx) = &self.light_rx else {
            return false;
        };
        let mut changed = false;
        loop {
            match rx.try_recv() {
                Ok((id, outcome)) => {
                    self.light_results.insert(id, outcome);
                    changed = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return changed,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.light_rx = None;
                    return true;
                }
            }
        }
    }
    fn queue_lights(&mut self, packets: Vec<PreparedLanPacket>) -> Result<(), String> {
        self.poll_lights();
        if self.lights_busy() {
            return Err("A lighting change is still running".into());
        }
        if packets.is_empty() {
            return Err("No matching lights".into());
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("glint-lights".into())
            .spawn(move || {
                for packet in packets {
                    let (id, success) = match &packet {
                        PreparedLanPacket::Http { device_id, .. } => (device_id, "HTTP accepted"),
                        PreparedLanPacket::GoveeUdp { device_id, .. } => {
                            (device_id, "UDP sent · unconfirmed")
                        }
                    };
                    if tx.send((id.clone(), "Sending…".into())).is_err() {
                        break;
                    }
                    let result = dispatch_prepared_lan_packet(&packet)
                        .map_or_else(|e| format!("Failed · {e}"), |()| success.to_owned());
                    if tx.send((id.clone(), result)).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        self.light_error = None;
        self.light_results.clear();
        self.light_rx = Some(rx);
        Ok(())
    }

    fn is_feature_enabled(&self, feature: FeatureId) -> bool {
        match feature {
            FeatureId::F23CalendarSync => self.calendar.enabled,
            FeatureId::F25FocusStudio => self.focus.enabled,
            FeatureId::F27TodayTasksPro => self.tasks.enabled,
            FeatureId::F29ProfileSync => self.profile_sync.enabled,
            FeatureId::F46SmartHomeControls => self.smart_home.enabled,
            _ => false,
        }
    }

    fn set_feature_enabled(&mut self, feature: FeatureId, enabled: bool) {
        match feature {
            FeatureId::F23CalendarSync => self.calendar.enabled = enabled,
            FeatureId::F25FocusStudio => {
                self.focus.enabled = enabled;
                if !enabled {
                    self.focus.stop_soundscape();
                }
            }
            FeatureId::F27TodayTasksPro => self.tasks.enabled = enabled,
            FeatureId::F29ProfileSync => self.profile_sync.enabled = enabled,
            FeatureId::F46SmartHomeControls => {
                self.smart_home.enabled = enabled;
                if !enabled {
                    self.light_rx = None
                }
            }
            _ => {}
        }
    }

    fn handle_custom(
        &mut self,
        feature: FeatureId,
        command: &str,
        payload: Option<&str>,
    ) -> ActionOutcome {
        let cmd = command.trim().to_ascii_lowercase();
        let arg = payload.unwrap_or("").trim();
        let now_s = now_epoch_secs();

        match feature {
            FeatureId::F23CalendarSync => match cmd.as_str() {
                "import_ics" => {
                    let Some((cal_id, ics_body)) = arg.split_once('|') else {
                        return ActionOutcome::rejected(
                            feature,
                            "expected payload `<calendar_id>|<ics_text>`",
                        );
                    };
                    match self.calendar.import_ics(cal_id.trim(), ics_body, now_s) {
                        Ok(count) => ActionOutcome::handled(
                            feature,
                            format!("Imported {count} calendar event(s)"),
                            DirtyFlags::CENTER_PILL | DirtyFlags::WIDGETS | DirtyFlags::DOCK,
                        ),
                        Err(e) => ActionOutcome::rejected(feature, e.to_string()),
                    }
                }
                "project_pill" => {
                    let summary = self
                        .calendar
                        .project_next_meeting_pill(now_s)
                        .map(|p| p.frame.title)
                        .unwrap_or_else(|| "No imminent meetings".into());
                    ActionOutcome::handled(feature, summary, DirtyFlags::CENTER_PILL)
                }
                _ => ActionOutcome::rejected(feature, format!("unknown calendar command `{cmd}`")),
            },
            FeatureId::F25FocusStudio => match cmd.as_str() {
                "pause" => {
                    self.focus.pause(now_s);
                    ActionOutcome::handled(
                        feature,
                        "Focus session paused",
                        DirtyFlags::CENTER_PILL | DirtyFlags::DOCK,
                    )
                }
                "resume" => {
                    self.focus.resume(now_s, self.execute_side_effects);
                    ActionOutcome::handled(
                        feature,
                        "Focus session resumed",
                        DirtyFlags::CENTER_PILL | DirtyFlags::DOCK,
                    )
                }
                "stop" => {
                    let rec = self.focus.stop_and_record(now_s);
                    let msg = match rec {
                        Some(r) => format!("Focus stopped ({}s logged)", r.duration_secs),
                        None => "Focus idle".into(),
                    };
                    ActionOutcome::handled(
                        feature,
                        msg,
                        DirtyFlags::CENTER_PILL | DirtyFlags::WIDGETS | DirtyFlags::DOCK,
                    )
                }
                "set_layer" => {
                    // Format: `<rain|thunder|fireplace|brown|ocean|library>=<0.0..1.0>`
                    let Some((layer_s, val_s)) = arg.split_once('=') else {
                        return ActionOutcome::rejected(feature, "expected `<layer>=<0.0..1.0>`");
                    };
                    let layer = match layer_s.trim().to_ascii_lowercase().as_str() {
                        "rain" => SoundLayer::Rain,
                        "thunder" | "distant_thunder" => SoundLayer::DistantThunder,
                        "fireplace" | "fire" => SoundLayer::Fireplace,
                        "brown" | "brown_noise" => SoundLayer::BrownNoise,
                        "ocean" | "ocean_surf" => SoundLayer::OceanSurf,
                        "library" | "library_ambience" => SoundLayer::LibraryAmbience,
                        _ => {
                            return ActionOutcome::rejected(
                                feature,
                                format!("unknown sound layer `{layer_s}`"),
                            )
                        }
                    };
                    let Ok(level) = val_s.trim().parse::<f32>() else {
                        return ActionOutcome::rejected(feature, "invalid sound slider float");
                    };
                    self.focus.set_sound_layer(layer, level);
                    ActionOutcome::handled(
                        feature,
                        format!(
                            "{} level set to {:.0}%",
                            layer.label(),
                            level.clamp(0.0, 1.0) * 100.0
                        ),
                        DirtyFlags::DOCK,
                    )
                }
                "shield_stay" => {
                    let _ = self
                        .focus
                        .respond_to_shield(ShieldAction::StayFocused, now_s);
                    ActionOutcome::handled(
                        feature,
                        "Focus Shield: Staying focused",
                        DirtyFlags::CENTER_PILL,
                    )
                }
                "shield_pause5m" => {
                    let _ = self.focus.respond_to_shield(ShieldAction::Pause5m, now_s);
                    ActionOutcome::handled(
                        feature,
                        "Focus Shield paused for 5 minutes",
                        DirtyFlags::CENTER_PILL,
                    )
                }
                _ => ActionOutcome::rejected(feature, format!("unknown focus command `{cmd}`")),
            },
            FeatureId::F27TodayTasksPro => match cmd.as_str() {
                "quick_add" => match self.tasks.quick_add(arg, now_s) {
                    Ok((item, _)) => ActionOutcome::handled(
                        feature,
                        format!("Added task `{}`", item.title),
                        DirtyFlags::WIDGETS | DirtyFlags::DOCK,
                    ),
                    Err(e) => ActionOutcome::rejected(feature, e.to_string()),
                },
                "toggle" => match self.tasks.toggle_completed(arg, now_s) {
                    Ok(done) => ActionOutcome::handled(
                        feature,
                        format!("Task `{arg}` completed={done}"),
                        DirtyFlags::WIDGETS | DirtyFlags::DOCK,
                    ),
                    Err(e) => ActionOutcome::rejected(feature, e.to_string()),
                },
                "sync_markdown" => {
                    if arg.is_empty() {
                        return ActionOutcome::rejected(feature, "missing markdown file path");
                    }
                    match self.tasks.sync_with_markdown_file(Path::new(arg), now_s) {
                        Ok(rep) => ActionOutcome::handled(
                            feature,
                            format!(
                                "Markdown synced (+{} in, +{} out)",
                                rep.imported_from_disk, rep.appended_to_disk
                            ),
                            DirtyFlags::WIDGETS | DirtyFlags::DOCK,
                        ),
                        Err(e) => ActionOutcome::rejected(feature, e.to_string()),
                    }
                }
                _ => ActionOutcome::rejected(feature, format!("unknown tasks command `{cmd}`")),
            },
            FeatureId::F29ProfileSync => match cmd.as_str() {
                "render_showcase" => {
                    if arg.is_empty() {
                        return ActionOutcome::rejected(feature, "missing PNG output path");
                    }
                    match generate_setup_showcase_png(
                        &self.profile_sync.active_snapshot,
                        Path::new(arg),
                        SHOWCASE_DEFAULT_WIDTH,
                        SHOWCASE_DEFAULT_HEIGHT,
                    ) {
                        Ok(_) => ActionOutcome::handled(
                            feature,
                            format!("Generated Setup Showcase PNG at {arg}"),
                            DirtyFlags::SUITE_CONFIG,
                        ),
                        Err(e) => ActionOutcome::rejected(feature, e.to_string()),
                    }
                }
                "e2ee_push" => {
                    let Some((folder, pass)) = arg.split_once('|') else {
                        return ActionOutcome::rejected(
                            feature,
                            "expected payload `<sync_folder>|<passphrase>`",
                        );
                    };
                    match self.profile_sync.push_encrypted_to_folder(
                        Path::new(folder.trim()),
                        pass,
                        now_s,
                    ) {
                        Ok(path) => ActionOutcome::handled(
                            feature,
                            format!("Encrypted profile synced to {}", path.display()),
                            DirtyFlags::SUITE_CONFIG,
                        ),
                        Err(e) => ActionOutcome::rejected(feature, e.to_string()),
                    }
                }
                "e2ee_pull" => {
                    let Some((folder, pass)) = arg.split_once('|') else {
                        return ActionOutcome::rejected(
                            feature,
                            "expected payload `<sync_folder>|<passphrase>`",
                        );
                    };
                    match self
                        .profile_sync
                        .pull_encrypted_from_folder(Path::new(folder.trim()), pass)
                    {
                        Ok(snap) => ActionOutcome::handled(
                            feature,
                            format!("Restored E2EE profile `{}`", snap.profile_name),
                            DirtyFlags::SUITE_CONFIG | DirtyFlags::THEME | DirtyFlags::DOCK,
                        ),
                        Err(e) => ActionOutcome::rejected(feature, e.to_string()),
                    }
                }
                _ => ActionOutcome::rejected(
                    feature,
                    format!("unknown profile sync command `{cmd}`"),
                ),
            },
            FeatureId::F46SmartHomeControls => match cmd.as_str() {
                "apply_profile" => {
                    if !self.smart_home.enabled {
                        return ActionOutcome::rejected(
                            feature,
                            "Smart Home Quick Controls are opt-in and currently disabled",
                        );
                    }
                    let pkts = self.on_workspace_profile_activated(arg);
                    if let Some(e) = &self.light_error {
                        return ActionOutcome::rejected(feature, e.clone());
                    }
                    ActionOutcome::handled(
                        feature,
                        format!(
                            "Prepared Smart Home profile `{arg}` ({} LAN command(s))",
                            pkts.len()
                        ),
                        DirtyFlags::DOCK,
                    )
                }
                _ => {
                    ActionOutcome::rejected(feature, format!("unknown smart home command `{cmd}`"))
                }
            },
            _ => ActionOutcome::Unhandled,
        }
    }
}

fn dispatch_prepared_lan_packet(pkt: &PreparedLanPacket) -> Result<(), String> {
    match pkt {
        PreparedLanPacket::Http { request, .. } => {
            let (code, _) = execute_lan_http_request(request).map_err(|e| e.to_string())?;
            if (200..300).contains(&code) {
                Ok(())
            } else {
                Err(format!("HTTP {code}"))
            }
        }
        PreparedLanPacket::GoveeUdp {
            host,
            port,
            packets,
            ..
        } => {
            let addr: SocketAddr = format!("{host}:{port}")
                .parse()
                .map_err(|e| format!("invalid Govee LAN SocketAddr: {e}"))?;
            send_govee_udp_packets(addr, packets)
                .map(|_| ())
                .map_err(|e| e.to_string())
        }
    }
}

impl FeatureRuntime for ProductivityDomain {
    fn domain_name(&self) -> &'static str {
        "productivity"
    }

    fn owned_features(&self) -> &'static [FeatureId] {
        &OWNED_FEATURES
    }

    fn handle_action(&mut self, action: &SuiteAction) -> ActionOutcome {
        match action {
            SuiteAction::JoinMeetingUrl { url } => {
                if !self.calendar.enabled {
                    return ActionOutcome::rejected(
                        FeatureId::F23CalendarSync,
                        "Calendar Sync is disabled",
                    );
                }
                match self.calendar.join_meeting(url, self.execute_side_effects) {
                    Ok(msg) => ActionOutcome::handled(
                        FeatureId::F23CalendarSync,
                        msg,
                        DirtyFlags::CENTER_PILL,
                    ),
                    Err(e) => ActionOutcome::rejected(FeatureId::F23CalendarSync, e.to_string()),
                }
            }
            SuiteAction::StartFocusSession { minutes, label } => {
                if !self.focus.enabled {
                    return ActionOutcome::rejected(
                        FeatureId::F25FocusStudio,
                        "Focus Studio is disabled",
                    );
                }
                let mins = (*minutes).clamp(1, 240) as u16;
                let preset = match mins {
                    25 => FocusPreset::Pomodoro25_5,
                    50 => FocusPreset::Deep50_10,
                    90 => FocusPreset::DeepWork90,
                    custom => FocusPreset::custom(
                        custom,
                        (custom / 5).clamp(3, 15),
                        format!("{custom}m Focus"),
                    ),
                };
                let tag = label
                    .as_deref()
                    .map(FocusTag::from_label)
                    .unwrap_or(FocusTag::Coding);
                let now_s = now_epoch_secs();
                self.focus.start_session(
                    preset.clone(),
                    tag.clone(),
                    now_s,
                    self.execute_side_effects,
                );
                ActionOutcome::handled(
                    FeatureId::F25FocusStudio,
                    format!("Started {} ({})", preset.label(), tag.label()),
                    DirtyFlags::CENTER_PILL | DirtyFlags::DOCK | DirtyFlags::WIDGETS,
                )
            }
            SuiteAction::ExportProfile { path } => {
                if path.trim().is_empty() {
                    return ActionOutcome::rejected(
                        FeatureId::F29ProfileSync,
                        "export profile path must not be empty",
                    );
                }
                let mut snap = self.profile_sync.active_snapshot.clone();
                snap.exported_epoch_s = now_epoch_secs();
                snap.normalize_paths(&PathEnvironment::from_system());
                match snap.export_to_file(&PathBuf::from(path.trim())) {
                    Ok(()) => {
                        self.profile_sync.active_snapshot = snap;
                        ActionOutcome::handled(
                            FeatureId::F29ProfileSync,
                            format!("Exported .glintprofile to {}", path.trim()),
                            DirtyFlags::SUITE_CONFIG,
                        )
                    }
                    Err(e) => ActionOutcome::rejected(FeatureId::F29ProfileSync, e.to_string()),
                }
            }
            SuiteAction::ImportProfile { path } => {
                if path.trim().is_empty() {
                    return ActionOutcome::rejected(
                        FeatureId::F29ProfileSync,
                        "import profile path must not be empty",
                    );
                }
                match GlintProfileSnapshot::import_from_file(&PathBuf::from(path.trim())) {
                    Ok(mut snap) => {
                        let env_ctx = PathEnvironment::from_system();
                        let _ = snap.resolve_paths(&env_ctx, |p| Path::new(p).exists());
                        let name = snap.profile_name.clone();
                        self.profile_sync.active_snapshot = snap;
                        ActionOutcome::handled(
                            FeatureId::F29ProfileSync,
                            format!("Imported .glintprofile `{name}`"),
                            DirtyFlags::SUITE_CONFIG
                                | DirtyFlags::THEME
                                | DirtyFlags::DOCK
                                | DirtyFlags::WIDGETS,
                        )
                    }
                    Err(e) => ActionOutcome::rejected(FeatureId::F29ProfileSync, e.to_string()),
                }
            }
            SuiteAction::SmartHomeCommand { entity, command } => {
                if !self.smart_home.enabled {
                    return ActionOutcome::rejected(
                        FeatureId::F46SmartHomeControls,
                        "Smart Home Quick Controls are opt-in and currently disabled",
                    );
                }
                if entity.eq_ignore_ascii_case("profile") {
                    let pkts = self.on_workspace_profile_activated(command);
                    if let Some(e) = &self.light_error {
                        return ActionOutcome::rejected(FeatureId::F46SmartHomeControls, e.clone());
                    }
                    return ActionOutcome::handled(
                        FeatureId::F46SmartHomeControls,
                        format!(
                            "Prepared Smart Home workspace profile `{command}` ({} LAN command(s))",
                            pkts.len()
                        ),
                        DirtyFlags::DOCK,
                    );
                }
                let parsed_cmd = match parse_quick_light_command(command) {
                    Ok(c) => c,
                    Err(e) => {
                        return ActionOutcome::rejected(
                            FeatureId::F46SmartHomeControls,
                            e.to_string(),
                        )
                    }
                };
                let mut prepared = self.smart_home.clone();
                match prepared.prepare_device_command(entity, &parsed_cmd, None) {
                    Ok(pkt) => {
                        if self.execute_side_effects {
                            if let Err(e) = self.queue_lights(vec![pkt]) {
                                return ActionOutcome::rejected(FeatureId::F46SmartHomeControls, e);
                            }
                        } else {
                            self.smart_home = prepared;
                        }
                        ActionOutcome::handled(
                            FeatureId::F46SmartHomeControls,
                            format!("Queued local LAN command `{command}` for `{entity}`"),
                            DirtyFlags::DOCK,
                        )
                    }
                    Err(e) => {
                        ActionOutcome::rejected(FeatureId::F46SmartHomeControls, e.to_string())
                    }
                }
            }
            SuiteAction::OpenFeature { feature } if Self::owns(*feature) => match feature {
                FeatureId::F23CalendarSync => ActionOutcome::handled(
                    *feature,
                    format!(
                        "Calendar Sync 2.0 ready ({} sources, {} cached events)",
                        self.calendar.sources().len(),
                        self.calendar.events().len()
                    ),
                    DirtyFlags::DOCK | DirtyFlags::CENTER_PILL,
                ),
                FeatureId::F25FocusStudio => ActionOutcome::handled(
                    *feature,
                    format!(
                        "Focus Studio 2.0 ready (phase={:?}, preset={})",
                        self.focus.phase,
                        self.focus.preset.label()
                    ),
                    DirtyFlags::DOCK | DirtyFlags::CENTER_PILL,
                ),
                FeatureId::F27TodayTasksPro => ActionOutcome::handled(
                    *feature,
                    format!("Today Tasks 2.0 ready ({} tasks)", self.tasks.tasks().len()),
                    DirtyFlags::DOCK | DirtyFlags::WIDGETS,
                ),
                FeatureId::F29ProfileSync => ActionOutcome::handled(
                    *feature,
                    format!(
                        "Profile Sync ready (`{}`)",
                        self.profile_sync.active_snapshot.profile_name
                    ),
                    DirtyFlags::SUITE_CONFIG,
                ),
                FeatureId::F46SmartHomeControls => ActionOutcome::handled(
                    *feature,
                    format!(
                        "Smart Home Quick Controls (enabled={}, {} LAN devices)",
                        self.smart_home.enabled,
                        self.smart_home.devices().len()
                    ),
                    DirtyFlags::DOCK,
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
                    DirtyFlags::SUITE_CONFIG | DirtyFlags::DOCK,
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
                    DirtyFlags::SUITE_CONFIG | DirtyFlags::DOCK,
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
        let f23 = if !self.calendar.enabled {
            FeatureHealth::disabled(FeatureId::F23CalendarSync, "Calendar Sync disabled")
        } else if !self.calendar.events().is_empty() {
            FeatureHealth::active(
                FeatureId::F23CalendarSync,
                format!(
                    "{} source(s), {} cached events (<5ms offline)",
                    self.calendar.sources().len(),
                    self.calendar.events().len()
                ),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F23CalendarSync,
                "RFC 5545 ICS + OAuth2 loopback PKCE ready",
            )
        };

        let f25 = if !self.focus.enabled {
            FeatureHealth::disabled(FeatureId::F25FocusStudio, "Focus Studio disabled")
        } else if matches!(self.focus.phase, FocusPhase::Working | FocusPhase::Break) {
            FeatureHealth::active(
                FeatureId::F25FocusStudio,
                format!(
                    "{:?} ({}, {}, audio={})",
                    self.focus.phase,
                    self.focus.preset.label(),
                    self.focus.tag.label(),
                    self.focus.is_soundscape_playing()
                ),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F25FocusStudio,
                format!(
                    "6-layer procedural soundscape & Focus Shield ready ({} sessions logged)",
                    self.focus.analytics.records.len()
                ),
            )
        };

        let f27 = if !self.tasks.enabled {
            FeatureHealth::disabled(FeatureId::F27TodayTasksPro, "Today Tasks Pro disabled")
        } else if !self.tasks.tasks().is_empty() {
            let done = self.tasks.tasks().iter().filter(|t| t.completed).count();
            FeatureHealth::active(
                FeatureId::F27TodayTasksPro,
                format!("{done}/{} tasks complete", self.tasks.tasks().len()),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F27TodayTasksPro,
                "NL task parser & 2-way Obsidian Markdown sync ready",
            )
        };

        let f29 = if !self.profile_sync.enabled {
            FeatureHealth::disabled(FeatureId::F29ProfileSync, "Profile Sync disabled")
        } else if self.profile_sync.sync_folder.is_some() {
            FeatureHealth::active(
                FeatureId::F29ProfileSync,
                format!(
                    "E2EE sync configured (`{}`)",
                    self.profile_sync.active_snapshot.profile_name
                ),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F29ProfileSync,
                "Portable .glintprofile, E2EE & WIC Setup Cards ready",
            )
        };

        let f46 = if !self.smart_home.enabled {
            FeatureHealth::disabled(
                FeatureId::F46SmartHomeControls,
                "Opt-in Local-LAN Smart Home disabled",
            )
        } else {
            FeatureHealth {
                feature: FeatureId::F46SmartHomeControls,
                status: if self.smart_home.devices().is_empty() {
                    DomainStatus::Ready
                } else {
                    DomainStatus::Active
                },
                summary: format!(
                    "{} local-LAN device(s) (HA/Hue/WLED/Govee)",
                    self.smart_home.devices().len()
                ),
            }
        };

        vec![f23, f25, f27, f29, f46]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme_studio::{MaterialFamily, ResponsiveMetrics};
    use calendar_sync::CalendarPanelLayout;
    use focus_v2::FocusStudioLayout;
    use profile_sync::ProfileSyncLayout;
    use smart_home::{SmartAdapterKind, SmartDevice, SmartDeviceKind, SmartHomePanelLayout};
    use std::fs;
    use tasks_v2::TodayTasksLayout;

    const ALL_NINE_VIEWPORTS: [(&str, u32, u32, u32); 9] = [
        ("1280x720@100%", 1280, 720, 96),
        ("1366x768@100%", 1366, 768, 96),
        ("1920x1080@100%", 1920, 1080, 96),
        ("1920x1080@125%", 1920, 1080, 120),
        ("2560x1440@150%", 2560, 1440, 144),
        ("3440x1440@100% Ultrawide", 3440, 1440, 96),
        ("3840x2160@200%", 3840, 2160, 192),
        ("1080x1920@100% Portrait", 1080, 1920, 96),
        ("1080x1920@150% Portrait", 1080, 1920, 144),
    ];

    #[test]
    fn all_five_feature_layouts_satisfy_zero_overlap_across_all_9_viewports() {
        for (label, w, h, dpi) in ALL_NINE_VIEWPORTS {
            let base = ResponsiveMetrics::for_viewport(w, h, dpi);
            let mut max_tokens = MaterialFamily::LiquidGlass.default_tokens();
            max_tokens.optics.dock_scale = 1.35;
            max_tokens.optics.dock_spacing = 18.0;
            let scaled = base.with_tokens(&max_tokens);

            for (variant, m) in [("default", &base), ("scaled_max_dock", &scaled)] {
                let cal = CalendarPanelLayout::compute(m);
                assert!(
                    cal.satisfies_invariants(m),
                    "CalendarPanelLayout failed on {label} ({variant}): {cal:?}"
                );

                let foc = FocusStudioLayout::compute(m);
                assert!(
                    foc.satisfies_invariants(m),
                    "FocusStudioLayout failed on {label} ({variant}): {foc:?}"
                );

                let tasks = TodayTasksLayout::compute(m);
                assert!(
                    tasks.satisfies_invariants(m),
                    "TodayTasksLayout failed on {label} ({variant}): {tasks:?}"
                );

                let prof = ProfileSyncLayout::compute(m);
                assert!(
                    prof.satisfies_invariants(m),
                    "ProfileSyncLayout failed on {label} ({variant}): {prof:?}"
                );

                for dev_count in [0usize, 1, 4, 6, 12] {
                    let sh = SmartHomePanelLayout::compute(m, dev_count);
                    assert!(
                        sh.satisfies_invariants(m),
                        "SmartHomePanelLayout failed on {label} ({variant}, devices={dev_count}): {sh:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn productivity_domain_implements_feature_runtime_and_handles_all_five_features() {
        let mut domain = ProductivityDomain::new_simulated();
        assert_eq!(domain.domain_name(), "productivity");
        assert_eq!(domain.owned_features(), &OWNED_FEATURES);
        assert_eq!(domain.health_report().len(), 5);

        // #23 JoinMeetingUrl
        let res_meet = domain.handle_action(&SuiteAction::JoinMeetingUrl {
            url: "https://meet.google.com/abc-defg-hij".into(),
        });
        assert!(res_meet.is_handled());
        assert_eq!(
            domain.calendar.last_joined_url(),
            Some("https://meet.google.com/abc-defg-hij")
        );

        // #25 StartFocusSession
        let res_focus = domain.handle_action(&SuiteAction::StartFocusSession {
            minutes: 50,
            label: Some("Coding".into()),
        });
        assert!(res_focus.is_handled());
        assert_eq!(domain.focus.phase, FocusPhase::Working);

        // #27 Quick-add task via Custom action
        let res_task = domain.handle_action(&SuiteAction::Custom {
            feature: FeatureId::F27TodayTasksPro,
            command: "quick_add".into(),
            payload: Some("Ship v1.0 tomorrow 5pm #glint !high".into()),
        });
        assert!(res_task.is_handled());
        assert_eq!(domain.tasks.tasks().len(), 1);

        // #29 Export & Import .glintprofile
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let prof_path = std::env::temp_dir().join(format!(
            "glint-domain-prof-{}-{:016x}.glintprofile",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));
        domain.profile_sync.active_snapshot.profile_name = "Wave 3 Pro".into();
        let res_exp = domain.handle_action(&SuiteAction::ExportProfile {
            path: prof_path.to_string_lossy().into_owned(),
        });
        assert!(res_exp.is_handled());
        domain.profile_sync.active_snapshot.profile_name = "Temp".into();
        let res_imp = domain.handle_action(&SuiteAction::ImportProfile {
            path: prof_path.to_string_lossy().into_owned(),
        });
        assert!(res_imp.is_handled());
        assert_eq!(
            domain.profile_sync.active_snapshot.profile_name,
            "Wave 3 Pro"
        );
        let _ = fs::remove_file(&prof_path);

        // #46 Opt-in Smart Home: rejected while disabled, succeeds once enabled!
        let rejected = domain.handle_action(&SuiteAction::SmartHomeCommand {
            entity: "wled:bias".into(),
            command: "#1E1B4B 40%".into(),
        });
        assert!(matches!(rejected, ActionOutcome::Rejected { .. }));

        let enable_sh = domain.handle_action(&SuiteAction::SetFeatureEnabled {
            feature: FeatureId::F46SmartHomeControls,
            enabled: true,
        });
        assert!(enable_sh.is_handled());
        domain
            .smart_home
            .upsert_device(SmartDevice {
                id: "wled:bias".into(),
                name: "Monitor Bias".into(),
                adapter: SmartAdapterKind::Wled,
                kind: SmartDeviceKind::BiasStrip,
                host: "192.168.1.88".into(),
                port: 80,
                external_id: "seg:0".into(),
                is_on: false,
                brightness_pct: 0,
                rgb: None,
                kelvin: None,
            })
            .unwrap();
        let ok_sh = domain.handle_action(&SuiteAction::SmartHomeCommand {
            entity: "wled:bias".into(),
            command: "#1E1B4B 40%".into(),
        });
        assert!(ok_sh.is_handled());
        assert!(domain.smart_home.devices()[0].is_on);
        assert_eq!(domain.smart_home.devices()[0].brightness_pct, 40);
        assert_eq!(domain.smart_home.devices()[0].rgb, Some([0x1E, 0x1B, 0x4B]));

        // Live activity frames aggregate cleanly
        let frames = domain.collect_live_activity_frames(now_epoch_secs());
        assert!(!frames.is_empty());
    }
}
