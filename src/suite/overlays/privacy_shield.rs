//! Feature #42: Streamer & Creator Privacy Shield (Auto-Blur & Screen-Share Guard).
//!
//! Pure native Rust + Win32 implementation:
//! - Real active broadcast & screen-share detector probing OBS Studio, Streamlabs,
//!   Twitch Studio, Discord screen-share/overlay, Zoom (`zoom.exe` / `cpthost.exe`),
//!   and Microsoft Teams via Win32 ToolHelp32 + `EnumWindows`.
//! - Real Win32 `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` helper to keep
//!   sensitive Glint overlays (Clipboard Vault, Phone SMS, Private Widgets, Sticky Notes)
//!   invisible to screen capture while remaining crisp to your eyes.
//! - Notification content redactor (`"Discord · New Message"`) hiding sender name and
//!   message body while shielded or panic-blurred.
//! - `Win+Shift+B` Panic Blur `Be Right Back` frosted veil state + responsive card layout.

use crate::{
    notifications::Notice,
    paint::{b, Box2},
    suite::overlays::caffeine::enumerate_running_processes,
    theme_studio::{ResponsiveMetrics, ThemeTokens},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use windows::{
    core::BOOL,
    Win32::{
        Foundation::{HWND, LPARAM},
        UI::WindowsAndMessaging::{
            EnumWindows, GetWindowDisplayAffinity, GetWindowTextW, IsWindowVisible,
            SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WINDOW_DISPLAY_AFFINITY,
        },
    },
};

/// Crisp Nightfall violet accent for the `Privacy Shield Active` Dynamic Pill indicator.
pub const SHIELD_VIOLET: u32 = 0xffa7_8bfa;

// ============================================================================
// Broadcast & Screen-Share Detector
// ============================================================================

/// Category of broadcast / screen-sharing app triggering Privacy Shield.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BroadcastKind {
    ObsStudio,
    Streamlabs,
    TwitchStudio,
    DiscordScreenShare,
    Zoom,
    MicrosoftTeams,
    Custom,
}

/// Detected active broadcast or screen-share source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedBroadcast {
    pub kind: BroadcastKind,
    pub process_name: String,
    pub label: String,
    pub matched_window_hint: Option<String>,
}

/// Window title hints that indicate an active screen-share/overlay for multi-purpose comms apps.
const DISCORD_SHARE_HINTS: &[&str] = &[
    "screen share",
    "go live",
    "discord overlay",
    "streaming",
    "voice connected",
];
const ZOOM_SHARE_HINTS: &[&str] = &["zoom meeting", "screen sharing", "zoom workplace"];
const TEAMS_SHARE_HINTS: &[&str] = &[
    "screen sharing",
    "sharing toolbar",
    "meeting | microsoft teams",
];

/// Enumerates visible top-level window titles via real Win32 `EnumWindows` (read-only).
pub fn enumerate_visible_window_titles() -> Vec<String> {
    unsafe extern "system" fn collect_title(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return BOOL(1);
        }
        let mut buf = [0u16; 256];
        let len = unsafe { GetWindowTextW(hwnd, &mut buf) } as usize;
        if len > 0 {
            let title = String::from_utf16_lossy(&buf[..len]);
            let list = unsafe { &mut *(lparam.0 as *mut Vec<String>) };
            list.push(title);
        }
        BOOL(1)
    }

    let mut titles: Vec<String> = Vec::new();
    let ptr = &mut titles as *mut Vec<String> as isize;
    unsafe {
        let _ = EnumWindows(Some(collect_title), LPARAM(ptr));
    }
    titles
}

/// Pure deterministic detector classifying active broadcast & screen-share applications.
pub fn detect_broadcast_sources(
    running_processes: &[String],
    visible_window_titles: &[String],
    custom_processes: &[String],
    always_shield_discord_process: bool,
) -> Vec<DetectedBroadcast> {
    let procs: Vec<String> = running_processes
        .iter()
        .map(|p| normalize_exe(p))
        .filter(|p| !p.is_empty())
        .collect();
    let lower_titles: Vec<String> = visible_window_titles
        .iter()
        .map(|t| t.to_ascii_lowercase())
        .collect();

    let find_hint = |hints: &[&str]| -> Option<String> {
        visible_window_titles
            .iter()
            .zip(lower_titles.iter())
            .find(|(_, low)| hints.iter().any(|h| low.contains(h)))
            .map(|(orig, _)| orig.clone())
    };

    let mut detected = Vec::new();
    let mut push_unique = |item: DetectedBroadcast| {
        if !detected
            .iter()
            .any(|d: &DetectedBroadcast| d.kind == item.kind && d.process_name == item.process_name)
        {
            detected.push(item);
        }
    };

    for proc_name in &procs {
        match proc_name.as_str() {
            "obs64.exe" | "obs32.exe" | "obs.exe" => push_unique(DetectedBroadcast {
                kind: BroadcastKind::ObsStudio,
                process_name: proc_name.clone(),
                label: "OBS Studio".into(),
                matched_window_hint: None,
            }),
            "streamlabs obs.exe" | "streamlabs desktop.exe" => push_unique(DetectedBroadcast {
                kind: BroadcastKind::Streamlabs,
                process_name: proc_name.clone(),
                label: "Streamlabs Desktop".into(),
                matched_window_hint: None,
            }),
            "twitchstudio.exe" | "twitch studio.exe" => push_unique(DetectedBroadcast {
                kind: BroadcastKind::TwitchStudio,
                process_name: proc_name.clone(),
                label: "Twitch Studio".into(),
                matched_window_hint: None,
            }),
            // `cpthost.exe` is Zoom's dedicated screen-sharing capture host process.
            "cpthost.exe" => push_unique(DetectedBroadcast {
                kind: BroadcastKind::Zoom,
                process_name: proc_name.clone(),
                label: "Zoom Screen Share".into(),
                matched_window_hint: None,
            }),
            "zoom.exe" => {
                let hint = find_hint(ZOOM_SHARE_HINTS);
                if hint.is_some() || visible_window_titles.is_empty() {
                    push_unique(DetectedBroadcast {
                        kind: BroadcastKind::Zoom,
                        process_name: proc_name.clone(),
                        label: "Zoom".into(),
                        matched_window_hint: hint,
                    });
                }
            }
            "ms-teams.exe" | "teams.exe" => {
                let hint = find_hint(TEAMS_SHARE_HINTS);
                if hint.is_some() || visible_window_titles.is_empty() {
                    push_unique(DetectedBroadcast {
                        kind: BroadcastKind::MicrosoftTeams,
                        process_name: proc_name.clone(),
                        label: "Microsoft Teams".into(),
                        matched_window_hint: hint,
                    });
                }
            }
            "discord.exe" | "discordptb.exe" | "discordcanary.exe" => {
                let hint = find_hint(DISCORD_SHARE_HINTS);
                if always_shield_discord_process || hint.is_some() {
                    push_unique(DetectedBroadcast {
                        kind: BroadcastKind::DiscordScreenShare,
                        process_name: proc_name.clone(),
                        label: "Discord Screen Share".into(),
                        matched_window_hint: hint,
                    });
                }
            }
            other => {
                if custom_processes.iter().any(|c| normalize_exe(c) == other) {
                    push_unique(DetectedBroadcast {
                        kind: BroadcastKind::Custom,
                        process_name: other.to_owned(),
                        label: other.trim_end_matches(".exe").to_owned(),
                        matched_window_hint: None,
                    });
                }
            }
        }
    }
    detected
}

/// Live read-only Win32 probe for active OBS/Streamlabs/Twitch/Discord/Zoom/Teams broadcast apps.
pub fn probe_broadcast_sessions(
    custom_processes: &[String],
    always_shield_discord_process: bool,
) -> Vec<DetectedBroadcast> {
    let procs = enumerate_running_processes();
    let titles = enumerate_visible_window_titles();
    detect_broadcast_sources(
        &procs,
        &titles,
        custom_processes,
        always_shield_discord_process,
    )
}

// ============================================================================
// Win32 SetWindowDisplayAffinity (WDA_EXCLUDEFROMCAPTURE)
// ============================================================================

/// Kind of sensitive Glint overlay protected with `WDA_EXCLUDEFROMCAPTURE`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensitiveSurfaceKind {
    ClipboardVault,
    PhoneSms,
    PrivateWidgets,
    StickyNotes,
    PasswordManager,
    Custom(String),
}

/// Abstraction over Win32 `SetWindowDisplayAffinity` / `GetWindowDisplayAffinity`.
pub trait DisplayAffinityBackend: Send + Sync {
    fn set_excluded_from_capture(&self, hwnd: isize, exclude: bool) -> Result<(), String>;
    fn is_excluded_from_capture(&self, hwnd: isize) -> Result<bool, String>;
}

/// Real Win32 `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` helper.
#[derive(Clone, Copy, Debug, Default)]
pub struct Win32DisplayAffinityBackend;

/// Direct Win32 helper applying `WDA_EXCLUDEFROMCAPTURE` (or `WDA_NONE`) to a Glint-owned HWND.
pub fn set_window_capture_excluded(hwnd: HWND, exclude: bool) -> Result<(), String> {
    if hwnd.0.is_null() {
        return Err("cannot set display affinity on null HWND".into());
    }
    let affinity: WINDOW_DISPLAY_AFFINITY = if exclude {
        WDA_EXCLUDEFROMCAPTURE
    } else {
        WDA_NONE
    };
    unsafe { SetWindowDisplayAffinity(hwnd, affinity) }
        .map_err(|e| format!("SetWindowDisplayAffinity({affinity:?}) failed: {e}"))
}

/// Queries whether `hwnd` currently has `WDA_EXCLUDEFROMCAPTURE` set.
pub fn query_window_capture_excluded(hwnd: HWND) -> Result<bool, String> {
    if hwnd.0.is_null() {
        return Err("cannot query display affinity on null HWND".into());
    }
    let mut raw = 0u32;
    unsafe { GetWindowDisplayAffinity(hwnd, &mut raw) }
        .map_err(|e| format!("GetWindowDisplayAffinity failed: {e}"))?;
    Ok(raw == WDA_EXCLUDEFROMCAPTURE.0)
}

impl DisplayAffinityBackend for Win32DisplayAffinityBackend {
    fn set_excluded_from_capture(&self, hwnd: isize, exclude: bool) -> Result<(), String> {
        set_window_capture_excluded(HWND(hwnd as *mut core::ffi::c_void), exclude)
    }

    fn is_excluded_from_capture(&self, hwnd: isize) -> Result<bool, String> {
        query_window_capture_excluded(HWND(hwnd as *mut core::ffi::c_void))
    }
}

/// In-memory mock display-affinity tracker for unit testing.
#[derive(Clone, Default)]
pub struct MockDisplayAffinityBackend {
    affinities: Arc<Mutex<BTreeMap<isize, bool>>>,
}

impl MockDisplayAffinityBackend {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn snapshot(&self) -> BTreeMap<isize, bool> {
        self.affinities
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

impl DisplayAffinityBackend for MockDisplayAffinityBackend {
    fn set_excluded_from_capture(&self, hwnd: isize, exclude: bool) -> Result<(), String> {
        if hwnd == 0 {
            return Err("null HWND".into());
        }
        if let Ok(mut guard) = self.affinities.lock() {
            guard.insert(hwnd, exclude);
        }
        Ok(())
    }

    fn is_excluded_from_capture(&self, hwnd: isize) -> Result<bool, String> {
        if hwnd == 0 {
            return Err("null HWND".into());
        }
        Ok(self
            .affinities
            .lock()
            .ok()
            .and_then(|g| g.get(&hwnd).copied())
            .unwrap_or(false))
    }
}

// ============================================================================
// Notification Content Redactor & Panic Blur Veil (`Win+Shift+B`)
// ============================================================================

/// Result of passing a notification through the Streamer Privacy Shield redactor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactedNotification {
    pub app: String,
    pub title: String,
    pub body: String,
    /// Compact pill display string (e.g., `"Discord · New Message"` when redacted).
    pub pill_summary: String,
    pub redacted: bool,
}

/// State of the `Win+Shift+B` Panic Blur `Be Right Back` full-screen privacy veil.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PanicBlurState {
    pub active: bool,
    pub headline: String,
    pub subtitle: String,
    pub blur_sigma: f32,
    pub dim_opacity: f32,
    pub activated_at_ms: Option<u64>,
}

impl Default for PanicBlurState {
    fn default() -> Self {
        Self {
            active: false,
            headline: "Be Right Back".into(),
            subtitle: "Privacy Veil Active · Press Win+Shift+B or Esc to resume".into(),
            blur_sigma: 36.0,
            dim_opacity: 0.86,
            activated_at_ms: None,
        }
    }
}

/// Responsive layout for the `Be Right Back` Panic Blur card over the full-screen veil.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanicVeilLayout {
    pub veil_rect: Box2,
    pub card_rect: Box2,
    pub card_radius: f32,
    pub effective_blur_sigma: f32,
}

impl PanicBlurState {
    pub fn layout(
        &self,
        metrics: &ResponsiveMetrics,
        tokens: &ThemeTokens,
        yield_gpu: bool,
        reduce_motion: bool,
    ) -> PanicVeilLayout {
        let card_rect = metrics.centered_overlay(460.0, 172.0);
        let sigma = if yield_gpu {
            0.0
        } else if reduce_motion {
            (self.blur_sigma * 0.5).clamp(0.0, 48.0)
        } else {
            (self.blur_sigma * metrics.dpi_scale).clamp(0.0, 48.0)
        };
        PanicVeilLayout {
            veil_rect: b(0.0, 0.0, metrics.viewport_w, metrics.viewport_h),
            card_rect,
            card_radius: tokens.scaled_radius(28.0),
            effective_blur_sigma: sigma,
        }
    }
}

/// Registered sensitive Glint window entry.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ProtectedSurface {
    kind: SensitiveSurfaceKind,
    currently_excluded: bool,
}

/// Stateful controller for Feature #42 Streamer & Creator Privacy Shield.
pub struct PrivacyShieldController {
    enabled: bool,
    auto_detect: bool,
    manual_shield: bool,
    always_shield_discord_process: bool,
    custom_broadcast_processes: Vec<String>,
    redaction_allowlist_apps: Vec<String>,
    detected_broadcasts: Vec<DetectedBroadcast>,
    panic_blur: PanicBlurState,
    protected_surfaces: BTreeMap<isize, ProtectedSurface>,
    affinity_backend: Box<dyn DisplayAffinityBackend>,
}

impl Default for PrivacyShieldController {
    fn default() -> Self {
        #[cfg(test)]
        let backend: Box<dyn DisplayAffinityBackend> = Box::new(MockDisplayAffinityBackend::new());
        #[cfg(not(test))]
        let backend: Box<dyn DisplayAffinityBackend> = Box::new(Win32DisplayAffinityBackend);
        Self::with_affinity_backend(backend)
    }
}

impl Drop for PrivacyShieldController {
    fn drop(&mut self) {
        for (&hwnd, surface) in &mut self.protected_surfaces {
            if surface.currently_excluded {
                let _ = self.affinity_backend.set_excluded_from_capture(hwnd, false);
                surface.currently_excluded = false;
            }
        }
    }
}

impl PrivacyShieldController {
    pub fn new() -> Self {
        Self::with_affinity_backend(Box::new(Win32DisplayAffinityBackend))
    }

    pub fn with_affinity_backend(affinity_backend: Box<dyn DisplayAffinityBackend>) -> Self {
        Self {
            enabled: true,
            auto_detect: true,
            manual_shield: false,
            always_shield_discord_process: false,
            custom_broadcast_processes: Vec::new(),
            redaction_allowlist_apps: Vec::new(),
            detected_broadcasts: Vec::new(),
            panic_blur: PanicBlurState::default(),
            protected_surfaces: BTreeMap::new(),
            affinity_backend,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.manual_shield = false;
            self.panic_blur.active = false;
            self.panic_blur.activated_at_ms = None;
        }
        let _ = self.sync_capture_exclusions();
    }

    pub fn set_auto_detect(&mut self, auto_detect: bool) {
        self.auto_detect = auto_detect;
        if !auto_detect {
            self.detected_broadcasts.clear();
        }
        let _ = self.sync_capture_exclusions();
    }

    pub fn add_custom_broadcast_process(&mut self, process: impl Into<String>) {
        let norm = normalize_exe(&process.into());
        if !norm.is_empty() && !self.custom_broadcast_processes.contains(&norm) {
            self.custom_broadcast_processes.push(norm);
        }
    }

    pub fn allow_unredacted_app(&mut self, app_name: impl Into<String>) {
        let clean = app_name.into().trim().to_ascii_lowercase();
        if !clean.is_empty() && !self.redaction_allowlist_apps.contains(&clean) {
            self.redaction_allowlist_apps.push(clean);
        }
    }

    /// True whenever Privacy Shield is actively protecting notifications & sensitive overlays.
    pub fn is_shield_active(&self) -> bool {
        self.enabled
            && (self.manual_shield
                || self.panic_blur.active
                || (self.auto_detect && !self.detected_broadcasts.is_empty()))
    }

    pub fn detected_broadcasts(&self) -> &[DetectedBroadcast] {
        &self.detected_broadcasts
    }

    pub fn toggle_manual_shield(&mut self) -> bool {
        if !self.enabled {
            self.enabled = true;
        }
        self.manual_shield = !self.manual_shield;
        let _ = self.sync_capture_exclusions();
        self.is_shield_active()
    }

    pub fn set_manual_shield(&mut self, active: bool) -> bool {
        if active {
            self.enabled = true;
        }
        self.manual_shield = active;
        let _ = self.sync_capture_exclusions();
        self.is_shield_active()
    }

    /// Toggles the `Win+Shift+B` Panic Blur `Be Right Back` veil.
    pub fn toggle_panic_blur(&mut self, now_ms: u64) -> bool {
        if !self.enabled {
            self.enabled = true;
        }
        self.set_panic_blur(!self.panic_blur.active, now_ms)
    }

    pub fn set_panic_blur(&mut self, active: bool, now_ms: u64) -> bool {
        self.panic_blur.active = self.enabled && active;
        self.panic_blur.activated_at_ms = self.panic_blur.active.then_some(now_ms);
        let _ = self.sync_capture_exclusions();
        self.panic_blur.active
    }

    pub fn set_panic_banner(&mut self, headline: impl Into<String>, subtitle: impl Into<String>) {
        let h = headline.into().trim().chars().take(80).collect::<String>();
        let s = subtitle.into().trim().chars().take(160).collect::<String>();
        if !h.is_empty() {
            self.panic_blur.headline = h;
        }
        if !s.is_empty() {
            self.panic_blur.subtitle = s;
        }
    }

    pub fn panic_blur_state(&self) -> &PanicBlurState {
        &self.panic_blur
    }

    /// Probes live Windows processes and window titles to detect active OBS/Zoom/Teams/Discord shares.
    pub fn poll_broadcasts_live(&mut self) -> bool {
        if !self.enabled || !self.auto_detect {
            self.detected_broadcasts.clear();
            let _ = self.sync_capture_exclusions();
            return self.is_shield_active();
        }
        self.detected_broadcasts = probe_broadcast_sessions(
            &self.custom_broadcast_processes,
            self.always_shield_discord_process,
        );
        let _ = self.sync_capture_exclusions();
        self.is_shield_active()
    }

    /// Deterministic broadcast evaluation for unit tests & background worker snapshots.
    pub fn evaluate_broadcast_snapshot(
        &mut self,
        running_processes: &[String],
        visible_window_titles: &[String],
    ) -> bool {
        if !self.enabled || !self.auto_detect {
            self.detected_broadcasts.clear();
        } else {
            self.detected_broadcasts = detect_broadcast_sources(
                running_processes,
                visible_window_titles,
                &self.custom_broadcast_processes,
                self.always_shield_discord_process,
            );
        }
        let _ = self.sync_capture_exclusions();
        self.is_shield_active()
    }

    /// Registers a sensitive Glint overlay HWND (Clipboard Vault, Phone SMS, Private Widgets, etc.)
    /// and immediately applies `WDA_EXCLUDEFROMCAPTURE` if Privacy Shield is currently active.
    pub fn register_sensitive_window(
        &mut self,
        hwnd: isize,
        kind: SensitiveSurfaceKind,
    ) -> Result<bool, String> {
        if hwnd == 0 {
            return Err("cannot register null HWND".into());
        }
        let should_exclude = self.is_shield_active();
        if should_exclude {
            self.affinity_backend
                .set_excluded_from_capture(hwnd, true)?;
        }
        self.protected_surfaces.insert(
            hwnd,
            ProtectedSurface {
                kind,
                currently_excluded: should_exclude,
            },
        );
        Ok(should_exclude)
    }

    /// Unregisters a closed overlay HWND and clears its display affinity if still set.
    pub fn unregister_sensitive_window(&mut self, hwnd: isize) -> bool {
        if let Some(surface) = self.protected_surfaces.remove(&hwnd) {
            if surface.currently_excluded {
                let _ = self.affinity_backend.set_excluded_from_capture(hwnd, false);
            }
            return true;
        }
        false
    }

    pub fn protected_surface_count(&self) -> usize {
        self.protected_surfaces.len()
    }

    pub fn protected_surface_kinds(&self) -> Vec<(isize, SensitiveSurfaceKind, bool)> {
        self.protected_surfaces
            .iter()
            .map(|(&hwnd, s)| (hwnd, s.kind.clone(), s.currently_excluded))
            .collect()
    }

    /// Applies `WDA_EXCLUDEFROMCAPTURE` / `WDA_NONE` across all registered sensitive HWNDs.
    pub fn sync_capture_exclusions(&mut self) -> usize {
        let should_exclude = self.is_shield_active();
        let mut updated = 0usize;
        for (&hwnd, surface) in &mut self.protected_surfaces {
            if surface.currently_excluded != should_exclude
                && self
                    .affinity_backend
                    .set_excluded_from_capture(hwnd, should_exclude)
                    .is_ok()
            {
                surface.currently_excluded = should_exclude;
                updated += 1;
            }
        }
        updated
    }

    /// Redacts notification sender & body while Privacy Shield or Panic Blur is active.
    ///
    /// Example while shielded:
    /// `app = "Discord", title = "Alice", body = "API_KEY=sk-..."`
    /// -> `pill_summary = "Discord · New Message"`, `title = "New Message"`, `body = ""`.
    pub fn redact_notification(&self, app: &str, title: &str, body: &str) -> RedactedNotification {
        let clean_app = if app.trim().is_empty() {
            "Notification"
        } else {
            app.trim()
        };
        let allowlisted = self
            .redaction_allowlist_apps
            .iter()
            .any(|a| a.eq_ignore_ascii_case(clean_app));

        if self.is_shield_active() && !allowlisted {
            RedactedNotification {
                app: clean_app.to_owned(),
                title: "New Message".into(),
                body: String::new(),
                pill_summary: format!("{clean_app} · New Message"),
                redacted: true,
            }
        } else {
            let clean_title = title.trim();
            let pill_summary = if clean_title.is_empty() {
                clean_app.to_owned()
            } else {
                format!("{clean_app} · {clean_title}")
            };
            RedactedNotification {
                app: clean_app.to_owned(),
                title: clean_title.to_owned(),
                body: body.trim().to_owned(),
                pill_summary,
                redacted: false,
            }
        }
    }

    /// Convenience helper redacting a live `crate::notifications::Notice`.
    pub fn redact_notice(&self, notice: &Notice) -> RedactedNotification {
        self.redact_notification(&notice.app, &notice.title, &notice.body)
    }

    /// Concise status summary for `FeatureHealth` and the Dynamic Pill tooltip.
    pub fn status_summary(&self) -> String {
        if !self.enabled {
            return "Privacy Shield disabled".into();
        }
        if self.panic_blur.active {
            return format!("Panic Blur Active ({})", self.panic_blur.headline);
        }
        if let Some(first) = self.detected_broadcasts.first() {
            return format!("Shield Active · {} detected", first.label);
        }
        if self.manual_shield {
            return "Privacy Shield Active (Manual)".into();
        }
        "Privacy Shield armed (0 broadcasts detected)".into()
    }
}

fn normalize_exe(raw: &str) -> String {
    let trimmed = raw.trim();
    let base = trimmed
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    if base.is_empty() || base.ends_with(".exe") {
        base
    } else {
        format!("{base}.exe")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{paint::Picture, theme_studio::MaterialFamily};

    #[test]
    fn broadcast_detector_identifies_obs_streamlabs_twitch_discord_zoom_teams() {
        let detected = detect_broadcast_sources(
            &[
                "obs64.exe".into(),
                "Streamlabs Desktop.exe".into(),
                "TwitchStudio.exe".into(),
                "Discord.exe".into(),
                "CptHost.exe".into(),
                "ms-teams.exe".into(),
            ],
            &[
                "Discord - Screen Share".into(),
                "Standup Meeting | Microsoft Teams".into(),
            ],
            &[],
            false,
        );
        let kinds: Vec<BroadcastKind> = detected.iter().map(|d| d.kind).collect();
        assert!(kinds.contains(&BroadcastKind::ObsStudio));
        assert!(kinds.contains(&BroadcastKind::Streamlabs));
        assert!(kinds.contains(&BroadcastKind::TwitchStudio));
        assert!(kinds.contains(&BroadcastKind::DiscordScreenShare));
        assert!(kinds.contains(&BroadcastKind::Zoom));
        assert!(kinds.contains(&BroadcastKind::MicrosoftTeams));

        // Discord running WITHOUT screen-share window hint should not false-trigger by default.
        let idle_discord = detect_broadcast_sources(
            &["discord.exe".into()],
            &["#general - Discord".into()],
            &[],
            false,
        );
        assert!(idle_discord.is_empty());

        // Live read-only process + window probe must complete cleanly without panicking.
        let _ = probe_broadcast_sessions(&[], false);
    }

    #[test]
    fn privacy_shield_redacts_notifications_and_excludes_sensitive_hwnds() {
        let affinity = MockDisplayAffinityBackend::new();
        let watcher = affinity.clone();
        let mut shield = PrivacyShieldController::with_affinity_backend(Box::new(affinity));

        // Register Clipboard Vault & Phone SMS HWNDs while unshielded.
        assert!(!shield
            .register_sensitive_window(0x1001, SensitiveSurfaceKind::ClipboardVault)
            .unwrap());
        assert!(!shield
            .register_sensitive_window(0x1002, SensitiveSurfaceKind::PhoneSms)
            .unwrap());

        let dm = Notice {
            id: None,
            app: "Discord".into(),
            title: "Alex Rivera".into(),
            body: "Here is the prod key: sk_live_12345".into(),
            logo: Picture::default(),
        };

        // Unshielded: full notification preserved.
        let open = shield.redact_notice(&dm);
        assert!(!open.redacted);
        assert_eq!(open.title, "Alex Rivera");
        assert!(open.body.contains("sk_live_12345"));

        // OBS Studio starts -> auto-shield engages, redacts DM, and sets WDA_EXCLUDEFROMCAPTURE.
        assert!(shield.evaluate_broadcast_snapshot(&["obs64.exe".into()], &[]));
        let hidden = shield.redact_notice(&dm);
        assert!(hidden.redacted);
        assert_eq!(hidden.app, "Discord");
        assert_eq!(hidden.title, "New Message");
        assert!(hidden.body.is_empty());
        assert_eq!(hidden.pill_summary, "Discord · New Message");
        assert_eq!(watcher.snapshot().get(&0x1001), Some(&true));
        assert_eq!(watcher.snapshot().get(&0x1002), Some(&true));

        // OBS closes -> shield disengages & restores WDA_NONE on both HWNDs.
        assert!(!shield.evaluate_broadcast_snapshot(&["explorer.exe".into()], &[]));
        assert_eq!(watcher.snapshot().get(&0x1001), Some(&false));
        assert_eq!(watcher.snapshot().get(&0x1002), Some(&false));

        // Re-engage shield and drop controller -> Drop must restore WDA_NONE on all excluded HWNDs.
        assert!(shield.evaluate_broadcast_snapshot(&["obs64.exe".into()], &[]));
        assert_eq!(watcher.snapshot().get(&0x1001), Some(&true));
        assert_eq!(watcher.snapshot().get(&0x1002), Some(&true));
        drop(shield);
        assert_eq!(watcher.snapshot().get(&0x1001), Some(&false));
        assert_eq!(watcher.snapshot().get(&0x1002), Some(&false));

        // Real Win32 helper cleanly rejects null HWND without panicking.
        assert!(set_window_capture_excluded(HWND(std::ptr::null_mut()), true).is_err());
    }

    #[test]
    fn panic_blur_veil_activates_redaction_and_fits_all_nine_resolutions() {
        let mut shield = PrivacyShieldController::with_affinity_backend(Box::new(
            MockDisplayAffinityBackend::new(),
        ));
        assert!(shield.toggle_panic_blur(50_000));
        assert!(shield.is_shield_active());
        assert_eq!(shield.panic_blur_state().headline, "Be Right Back");

        let redacted = shield.redact_notification("Slack", "CEO", "Confidential M&A");
        assert!(redacted.redacted);
        assert_eq!(redacted.pill_summary, "Slack · New Message");

        let tokens = MaterialFamily::NightfallObsidian.default_tokens();
        for (w, h, dpi) in [
            (1280, 720, 96),
            (1366, 768, 96),
            (1920, 1080, 96),
            (1920, 1080, 120),
            (2560, 1440, 144),
            (3440, 1440, 96),
            (3840, 2160, 192),
            (1080, 1920, 96),
            (1080, 1920, 144),
        ] {
            let m = ResponsiveMetrics::for_viewport(w, h, dpi);
            let layout = shield.panic_blur_state().layout(&m, &tokens, false, false);
            assert!(m.is_non_overlapping(layout.card_rect), "{w}x{h}@{dpi}");
            assert!(layout.effective_blur_sigma > 0.0);
        }

        // Yielding GPU zeros out blur sigma cleanly.
        let m = ResponsiveMetrics::for_viewport(1920, 1080, 96);
        let yielded = shield.panic_blur_state().layout(&m, &tokens, true, false);
        assert_eq!(yielded.effective_blur_sigma, 0.0);

        assert!(!shield.toggle_panic_blur(55_000));
        assert!(!shield.is_shield_active());
    }
}
