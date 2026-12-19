#![allow(dead_code)] // Wave 0 foundational API consumed across Wave 1–3 suite modules.
//! Feature #20: Global Gaming & Fullscreen Auto-Yield Mode + Low-Spec Adaptive Engine.
//!
//! Responsibilities:
//! - Hardware capability detection (`PerfTier`: `LowSpec` / `Balanced` / `HighRefresh`)
//!   combining logical CPU count, RAM size, monitor refresh rate, and Win32 battery/AC state
//!   via `GetSystemPowerStatus`.
//! - Real Win32 `SHQueryUserNotificationState` (`QUNS_RUNNING_D3D_FULL_SCREEN` / `QUNS_BUSY` /
//!   `QUNS_PRESENTATION_MODE`) + borderless fullscreen foreground detection.
//! - Per-game allowlist / blocklist / custom profiles, held-notification tracking, and
//!   clean yield-state queries (`should_yield_gpu()`, `should_suspend_polls()`,
//!   `should_block_edge_wake()`, `should_hold_notification()`).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use windows::{
    core::PWSTR,
    Win32::{
        Foundation::{CloseHandle, HWND, RECT},
        Graphics::Gdi::{
            EnumDisplaySettingsW, GetMonitorInfoW, MonitorFromWindow, DEVMODEW,
            ENUM_CURRENT_SETTINGS, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        },
        System::{
            Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
            SystemInformation::{GetSystemInfo, GlobalMemoryStatusEx, MEMORYSTATUSEX, SYSTEM_INFO},
            Threading::{
                OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION,
            },
        },
        UI::{
            Shell::{
                SHQueryUserNotificationState, QUERY_USER_NOTIFICATION_STATE,
                QUNS_ACCEPTS_NOTIFICATIONS, QUNS_APP, QUNS_BUSY, QUNS_NOT_PRESENT,
                QUNS_PRESENTATION_MODE, QUNS_QUIET_TIME, QUNS_RUNNING_D3D_FULL_SCREEN,
            },
            WindowsAndMessaging::{
                GetClassNameW, GetForegroundWindow, GetWindowLongW, GetWindowRect,
                GetWindowThreadProcessId, IsIconic, IsWindowVisible, IsZoomed, GWL_STYLE,
                WS_CAPTION, WS_THICKFRAME,
            },
        },
    },
};

/// Adaptive hardware performance tier driving blur budget, poll cadence, and animation polish.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PerfTier {
    /// <=4 logical cores, <=8 GiB RAM, or Battery Saver / critically low battery.
    LowSpec,
    /// Standard modern desktop/laptop (6+ cores, 16 GiB RAM, 60–100Hz).
    #[default]
    Balanced,
    /// 8+ logical cores, 16+ GiB RAM, AC power, and >=120Hz display.
    HighRefresh,
}

/// Snapshot of system AC/battery state from Win32 `GetSystemPowerStatus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerState {
    pub on_ac_power: bool,
    pub battery_percent: Option<u8>,
    pub battery_saver: bool,
}

impl Default for PowerState {
    fn default() -> Self {
        Self {
            on_ac_power: true,
            battery_percent: None,
            battery_saver: false,
        }
    }
}

impl PowerState {
    /// Queries real Win32 `GetSystemPowerStatus`.
    pub fn query() -> Self {
        let mut status = SYSTEM_POWER_STATUS::default();
        if unsafe { GetSystemPowerStatus(&mut status) }.is_err() {
            return Self::default();
        }
        // ACLineStatus: 0 = Offline (battery), 1 = Online (AC), 255 = Unknown (assume AC).
        let on_ac_power = status.ACLineStatus != 0;
        let battery_percent = if status.BatteryLifePercent <= 100 && status.BatteryFlag != 128 {
            Some(status.BatteryLifePercent)
        } else {
            None
        };
        // SystemStatusFlag bit 0 == 1 indicates Windows Battery Saver is active.
        let battery_saver = (status.SystemStatusFlag & 1) != 0;
        Self {
            on_ac_power,
            battery_percent,
            battery_saver,
        }
    }
}

/// Detected hardware capabilities for the Low-Spec Adaptive Engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareProfile {
    pub logical_cpus: u32,
    pub total_ram_mb: u64,
    pub max_refresh_hz: u32,
    pub power: PowerState,
    pub tier: PerfTier,
}

impl Default for HardwareProfile {
    fn default() -> Self {
        Self::from_metrics(8, 16_384, 60, PowerState::default())
    }
}

impl HardwareProfile {
    /// Pure deterministic hardware classifier (also used in tests).
    pub fn classify(
        logical_cpus: u32,
        total_ram_mb: u64,
        max_refresh_hz: u32,
        power: PowerState,
    ) -> PerfTier {
        let low_battery = !power.on_ac_power && power.battery_percent.is_some_and(|pct| pct <= 25);
        if power.battery_saver || low_battery || logical_cpus <= 4 || total_ram_mb <= 8_192 {
            PerfTier::LowSpec
        } else if power.on_ac_power
            && logical_cpus >= 8
            && total_ram_mb >= 15_360
            && max_refresh_hz >= 120
        {
            PerfTier::HighRefresh
        } else {
            PerfTier::Balanced
        }
    }

    pub fn from_metrics(
        logical_cpus: u32,
        total_ram_mb: u64,
        max_refresh_hz: u32,
        power: PowerState,
    ) -> Self {
        let logical_cpus = logical_cpus.max(1);
        let max_refresh_hz = max_refresh_hz.max(30);
        let tier = Self::classify(logical_cpus, total_ram_mb, max_refresh_hz, power);
        Self {
            logical_cpus,
            total_ram_mb,
            max_refresh_hz,
            power,
            tier,
        }
    }

    /// Queries real Win32 CPU, RAM, refresh rate, and power status.
    pub fn detect() -> Self {
        let logical_cpus = detect_logical_cpus();
        let total_ram_mb = detect_total_ram_mb();
        let max_refresh_hz = detect_max_refresh_hz();
        let power = PowerState::query();
        Self::from_metrics(logical_cpus, total_ram_mb, max_refresh_hz, power)
    }
}

/// Concrete runtime resource budget consumed by dock, backdrop, widgets, and background workers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AdaptiveBudget {
    pub tier: PerfTier,
    pub blur_enabled: bool,
    pub blur_sigma_scale: f32,
    pub poll_interval_ms: u64,
    pub target_fps: u32,
    pub edge_hover_enabled: bool,
    pub animations_enabled: bool,
    pub ambient_effects_enabled: bool,
}

/// Rust mirror of Win32 `QUERY_USER_NOTIFICATION_STATE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationState {
    NotPresent,
    Busy,
    RunningD3dFullScreen,
    PresentationMode,
    AcceptsNotifications,
    QuietTime,
    App,
    Unknown(i32),
}

impl From<QUERY_USER_NOTIFICATION_STATE> for NotificationState {
    fn from(raw: QUERY_USER_NOTIFICATION_STATE) -> Self {
        match raw {
            QUNS_NOT_PRESENT => Self::NotPresent,
            QUNS_BUSY => Self::Busy,
            QUNS_RUNNING_D3D_FULL_SCREEN => Self::RunningD3dFullScreen,
            QUNS_PRESENTATION_MODE => Self::PresentationMode,
            QUNS_ACCEPTS_NOTIFICATIONS => Self::AcceptsNotifications,
            QUNS_QUIET_TIME => Self::QuietTime,
            QUNS_APP => Self::App,
            other => Self::Unknown(other.0),
        }
    }
}

/// Queries live Win32 `SHQueryUserNotificationState`.
pub fn query_user_notification_state() -> NotificationState {
    match unsafe { SHQueryUserNotificationState() } {
        Ok(state) => NotificationState::from(state),
        Err(_) => NotificationState::AcceptsNotifications,
    }
}

/// Snapshot of the current foreground window used to detect borderless fullscreen games.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForegroundSnapshot {
    pub hwnd: isize,
    pub process_name: String,
    pub window_rect: (i32, i32, i32, i32),
    pub monitor_rect: (i32, i32, i32, i32),
    pub is_borderless_fullscreen: bool,
    pub is_glint_own_window: bool,
}

impl ForegroundSnapshot {
    /// Checks whether `window_rect` covers the entire `monitor_rect` within 2px tolerance.
    pub fn covers_monitor(win: (i32, i32, i32, i32), mon: (i32, i32, i32, i32)) -> bool {
        const TOL: i32 = 2;
        let mon_w = mon.2 - mon.0;
        let mon_h = mon.3 - mon.1;
        mon_w > 0
            && mon_h > 0
            && win.0 <= mon.0 + TOL
            && win.1 <= mon.1 + TOL
            && win.2 >= mon.2 - TOL
            && win.3 >= mon.3 - TOL
    }

    /// Returns `true` only for genuine borderless fullscreen surfaces — never standard
    /// maximized or framed desktop windows (`IsZoomed` or `WS_CAPTION | WS_THICKFRAME`),
    /// which naturally fill the full monitor rect when Glint hides the Windows taskbar.
    pub fn is_borderless_window_style(is_zoomed: bool, style: u32) -> bool {
        const FRAMED_MASK: u32 = WS_CAPTION.0 | WS_THICKFRAME.0;
        !is_zoomed && (style & FRAMED_MASK) == 0
    }
}

/// Probes the live Win32 foreground window for borderless fullscreen & process identification.
pub fn probe_foreground_window() -> Option<ForegroundSnapshot> {
    unsafe {
        let hwnd: HWND = GetForegroundWindow();
        if hwnd.0.is_null() || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return None;
        }
        // Exclude Windows desktop shell surfaces (Progman / WorkerW / Shell_TrayWnd).
        let mut class_buf = [0u16; 128];
        let class_len = GetClassNameW(hwnd, &mut class_buf) as usize;
        let class_name = String::from_utf16_lossy(&class_buf[..class_len]);
        if matches!(
            class_name.as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
        ) {
            return None;
        }

        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let is_glint_own_window = pid != 0 && pid == std::process::id();

        let mut wr = RECT::default();
        GetWindowRect(hwnd, &mut wr).ok()?;
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return None;
        }
        let mr = mi.rcMonitor;
        let window_rect = (wr.left, wr.top, wr.right, wr.bottom);
        let monitor_rect = (mr.left, mr.top, mr.right, mr.bottom);
        let process_name = process_exe_name(pid).unwrap_or_default();
        let is_zoomed = IsZoomed(hwnd).as_bool();
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let is_shell_or_self = is_glint_own_window
            || process_name.eq_ignore_ascii_case("explorer.exe")
            || process_name.eq_ignore_ascii_case("glint.exe");
        let is_borderless_fullscreen = !is_shell_or_self
            && ForegroundSnapshot::is_borderless_window_style(is_zoomed, style)
            && ForegroundSnapshot::covers_monitor(window_rect, monitor_rect);

        Some(ForegroundSnapshot {
            hwnd: hwnd.0 as isize,
            process_name,
            window_rect,
            monitor_rect,
            is_borderless_fullscreen,
            is_glint_own_window,
        })
    }
}

/// Optional per-game profile tuning applied while a specific executable is in the foreground.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameProfileRule {
    pub force_yield: bool,
    pub hold_notifications: bool,
    pub suspend_widgets: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_profile: Option<String>,
}

impl Default for GameProfileRule {
    fn default() -> Self {
        Self {
            force_yield: true,
            hold_notifications: true,
            suspend_widgets: true,
            audio_device_id: None,
            workspace_profile: None,
        }
    }
}

/// Persistent configuration for Feature #20 Gaming & Fullscreen Auto-Yield Mode.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GamingYieldConfig {
    pub enabled: bool,
    pub yield_on_borderless_fullscreen: bool,
    pub yield_on_presentation_mode: bool,
    pub hold_notifications_during_game: bool,
    pub disable_edge_wake_during_game: bool,
    pub show_exit_summary_pill: bool,
    /// Executables that must NEVER trigger auto-yield even when fullscreen (e.g. `explorer.exe`).
    pub allowlist: Vec<String>,
    /// Executables that ALWAYS trigger yield when foregrounded (even in windowed mode).
    pub blocklist: Vec<String>,
    /// Per-game profile overrides keyed by normalized exe name (e.g. `cyberpunk2077.exe`).
    #[serde(default)]
    pub per_game_profiles: BTreeMap<String, GameProfileRule>,
}

impl Default for GamingYieldConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            yield_on_borderless_fullscreen: true,
            yield_on_presentation_mode: true,
            hold_notifications_during_game: true,
            disable_edge_wake_during_game: true,
            show_exit_summary_pill: true,
            allowlist: vec!["explorer.exe".into(), "searchhost.exe".into()],
            blocklist: Vec::new(),
            per_game_profiles: BTreeMap::new(),
        }
    }
}

impl GamingYieldConfig {
    pub fn is_allowlisted(&self, process_name: &str) -> bool {
        let needle = normalize_exe(process_name);
        !needle.is_empty()
            && self
                .allowlist
                .iter()
                .any(|entry| normalize_exe(entry) == needle)
    }

    pub fn is_blocklisted(&self, process_name: &str) -> bool {
        let needle = normalize_exe(process_name);
        !needle.is_empty()
            && self
                .blocklist
                .iter()
                .any(|entry| normalize_exe(entry) == needle)
    }

    pub fn profile_for(&self, process_name: &str) -> Option<&GameProfileRule> {
        let needle = normalize_exe(process_name);
        if needle.is_empty() {
            return None;
        }
        self.per_game_profiles
            .iter()
            .find(|(k, _)| normalize_exe(k) == needle)
            .map(|(_, v)| v)
    }
}

/// Explains why Glint is currently yielding GPU & background telemetry.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum YieldReason {
    #[default]
    None,
    ManualOverride,
    ExclusiveD3dFullscreen,
    SystemBusy,
    PresentationMode,
    BorderlessFullscreen {
        process: String,
    },
    ForcedGameProfile {
        process: String,
    },
}

impl YieldReason {
    pub fn is_yielding(&self) -> bool {
        !matches!(self, Self::None)
    }

    pub fn label(&self) -> String {
        match self {
            Self::None => "Active".into(),
            Self::ManualOverride => "Manual Gaming Mode".into(),
            Self::ExclusiveD3dFullscreen => "Fullscreen D3D/Vulkan Game".into(),
            Self::SystemBusy => "Fullscreen App Busy".into(),
            Self::PresentationMode => "Presentation Mode".into(),
            Self::BorderlessFullscreen { process } => {
                if process.is_empty() {
                    "Borderless Fullscreen".into()
                } else {
                    format!("Borderless Fullscreen ({process})")
                }
            }
            Self::ForcedGameProfile { process } => format!("Game Profile ({process})"),
        }
    }
}

/// Returned when leaving a yield session so the Center Dynamic Pill can show a calm summary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameSessionSummary {
    pub process: Option<String>,
    pub duration_secs: u64,
    pub held_notifications: u32,
}

impl GameSessionSummary {
    pub fn format_pill_summary(&self) -> String {
        let mins = self.duration_secs / 60;
        let dur = if mins >= 60 {
            format!("{}h {}m", mins / 60, mins % 60)
        } else if mins > 0 {
            format!("{mins}m")
        } else {
            format!("{}s", self.duration_secs)
        };
        match self.held_notifications {
            0 => format!("Played {dur}"),
            1 => format!("Played {dur} · 1 notification held"),
            n => format!("Played {dur} · {n} notifications held"),
        }
    }
}

/// State transition emitted by `GamingYieldEngine::evaluate`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum YieldTransition {
    Unchanged,
    EnteredYield { reason: YieldReason },
    ExitedYield { summary: GameSessionSummary },
}

/// Stateful controller for Feature #20 Gaming Auto-Yield + Low-Spec Adaptive Engine.
pub struct GamingYieldEngine {
    pub config: GamingYieldConfig,
    hardware: HardwareProfile,
    perf_override: Option<PerfTier>,
    manual_yield: Option<bool>,
    active_reason: YieldReason,
    session_started_ms: Option<u64>,
    session_process: Option<String>,
    held_notifications: u32,
}

impl GamingYieldEngine {
    pub fn new(config: GamingYieldConfig) -> Self {
        Self::with_hardware(config, HardwareProfile::detect())
    }

    pub fn with_hardware(config: GamingYieldConfig, hardware: HardwareProfile) -> Self {
        Self {
            config,
            hardware,
            perf_override: None,
            manual_yield: None,
            active_reason: YieldReason::None,
            session_started_ms: None,
            session_process: None,
            held_notifications: 0,
        }
    }

    pub fn hardware(&self) -> HardwareProfile {
        self.hardware
    }

    pub fn refresh_hardware(&mut self) {
        self.hardware = HardwareProfile::detect();
    }

    pub fn set_perf_override(&mut self, tier: Option<PerfTier>) {
        self.perf_override = tier;
    }

    pub fn effective_perf_tier(&self) -> PerfTier {
        self.perf_override.unwrap_or(self.hardware.tier)
    }

    pub fn set_manual_override(
        &mut self,
        override_state: Option<bool>,
        now_ms: u64,
    ) -> YieldTransition {
        self.manual_yield = override_state;
        let next = match override_state {
            Some(true) => YieldReason::ManualOverride,
            Some(false) | None => YieldReason::None,
        };
        self.apply_reason(next, None, now_ms)
    }

    /// Evaluates live Win32 `SHQueryUserNotificationState` + foreground borderless detection.
    pub fn poll_live(&mut self, now_ms: u64) -> YieldTransition {
        let quns = query_user_notification_state();
        let fg = probe_foreground_window();
        self.evaluate(quns, fg.as_ref(), now_ms)
    }

    /// Pure deterministic transition evaluator for both live polling and unit testing.
    pub fn evaluate(
        &mut self,
        quns: NotificationState,
        fg: Option<&ForegroundSnapshot>,
        now_ms: u64,
    ) -> YieldTransition {
        let proc_name = fg
            .map(|f| normalize_exe(&f.process_name))
            .unwrap_or_default();

        // 1. Explicit manual override always wins.
        if let Some(force) = self.manual_yield {
            let reason = if force {
                YieldReason::ManualOverride
            } else {
                YieldReason::None
            };
            return self.apply_reason(reason, fg.map(|f| f.process_name.clone()), now_ms);
        }

        if !self.config.enabled {
            return self.apply_reason(YieldReason::None, None, now_ms);
        }

        // 2. Allowlisted apps or Glint's own surfaces never trigger auto-yield.
        if let Some(f) = fg {
            if f.is_glint_own_window || self.config.is_allowlisted(&f.process_name) {
                return self.apply_reason(YieldReason::None, None, now_ms);
            }
        }

        // 3. Explicit per-game profile or user blocklist forces yield immediately.
        if let Some(profile) = self.config.profile_for(&proc_name) {
            if profile.force_yield {
                return self.apply_reason(
                    YieldReason::ForcedGameProfile {
                        process: proc_name.clone(),
                    },
                    Some(proc_name),
                    now_ms,
                );
            }
        }
        if self.config.is_blocklisted(&proc_name) {
            return self.apply_reason(
                YieldReason::ForcedGameProfile {
                    process: proc_name.clone(),
                },
                Some(proc_name),
                now_ms,
            );
        }

        // 4. Native Win32 SHQueryUserNotificationState check.
        let quns_reason = match quns {
            NotificationState::RunningD3dFullScreen => Some(YieldReason::ExclusiveD3dFullscreen),
            NotificationState::Busy => Some(YieldReason::SystemBusy),
            NotificationState::PresentationMode if self.config.yield_on_presentation_mode => {
                Some(YieldReason::PresentationMode)
            }
            _ => None,
        };
        if let Some(reason) = quns_reason {
            let p = if proc_name.is_empty() {
                None
            } else {
                Some(proc_name)
            };
            return self.apply_reason(reason, p, now_ms);
        }

        // 5. Borderless fullscreen foreground window check.
        if self.config.yield_on_borderless_fullscreen {
            if let Some(f) = fg {
                if f.is_borderless_fullscreen {
                    return self.apply_reason(
                        YieldReason::BorderlessFullscreen {
                            process: proc_name.clone(),
                        },
                        if proc_name.is_empty() {
                            None
                        } else {
                            Some(proc_name)
                        },
                        now_ms,
                    );
                }
            }
        }

        self.apply_reason(YieldReason::None, None, now_ms)
    }

    /// True when Glint should disable backdrop blur, animations, and compositor effects (`0% GPU`).
    pub fn should_yield_gpu(&self) -> bool {
        self.active_reason.is_yielding()
    }

    /// True when Glint should suspend background widget telemetry, cloud sync, and heavy polls (`0% CPU`).
    pub fn should_suspend_polls(&self) -> bool {
        self.active_reason.is_yielding()
    }

    /// True when dock edge-hover wake triggers should be suppressed so FPS mouse flicks never wake the dock.
    pub fn should_block_edge_wake(&self) -> bool {
        self.active_reason.is_yielding() && self.config.disable_edge_wake_during_game
    }

    /// True when incoming non-critical notifications should be held until gameplay ends.
    pub fn should_hold_notification(&self) -> bool {
        if !self.active_reason.is_yielding() {
            return false;
        }
        if let Some(proc_name) = &self.session_process {
            if let Some(profile) = self.config.profile_for(proc_name) {
                return profile.hold_notifications;
            }
        }
        self.config.hold_notifications_during_game
    }

    /// Increments the held-notification counter while in a yield session.
    pub fn record_held_notification(&mut self) -> u32 {
        if self.should_hold_notification() {
            self.held_notifications = self.held_notifications.saturating_add(1);
        }
        self.held_notifications
    }

    pub fn held_notification_count(&self) -> u32 {
        self.held_notifications
    }

    pub fn active_reason(&self) -> &YieldReason {
        &self.active_reason
    }

    /// Computes the combined Low-Spec Adaptive + Gaming Auto-Yield runtime resource budget.
    pub fn adaptive_budget(&self) -> AdaptiveBudget {
        let tier = self.effective_perf_tier();
        if self.should_yield_gpu() {
            return AdaptiveBudget {
                tier,
                blur_enabled: false,
                blur_sigma_scale: 0.0,
                poll_interval_ms: u64::MAX,
                target_fps: 0,
                edge_hover_enabled: !self.should_block_edge_wake(),
                animations_enabled: false,
                ambient_effects_enabled: false,
            };
        }
        match tier {
            PerfTier::LowSpec => AdaptiveBudget {
                tier,
                blur_enabled: true,
                blur_sigma_scale: 0.5,
                poll_interval_ms: 5_000,
                target_fps: 30,
                edge_hover_enabled: true,
                animations_enabled: false,
                ambient_effects_enabled: false,
            },
            PerfTier::Balanced => AdaptiveBudget {
                tier,
                blur_enabled: true,
                blur_sigma_scale: 1.0,
                poll_interval_ms: 2_000,
                target_fps: 60,
                edge_hover_enabled: true,
                animations_enabled: true,
                ambient_effects_enabled: true,
            },
            PerfTier::HighRefresh => AdaptiveBudget {
                tier,
                blur_enabled: true,
                blur_sigma_scale: 1.0,
                poll_interval_ms: 1_500,
                target_fps: self.hardware.max_refresh_hz.clamp(120, 240),
                edge_hover_enabled: true,
                animations_enabled: true,
                ambient_effects_enabled: true,
            },
        }
    }

    fn apply_reason(
        &mut self,
        next: YieldReason,
        process: Option<String>,
        now_ms: u64,
    ) -> YieldTransition {
        let was_yielding = self.active_reason.is_yielding();
        let now_yielding = next.is_yielding();

        match (was_yielding, now_yielding) {
            (false, false) => YieldTransition::Unchanged,
            (false, true) => {
                self.active_reason = next.clone();
                self.session_started_ms = Some(now_ms);
                self.session_process = process;
                self.held_notifications = 0;
                YieldTransition::EnteredYield { reason: next }
            }
            (true, true) => {
                self.active_reason = next;
                if self.session_process.is_none() && process.is_some() {
                    self.session_process = process;
                }
                YieldTransition::Unchanged
            }
            (true, false) => {
                let elapsed_ms = self
                    .session_started_ms
                    .map_or(0, |start| now_ms.saturating_sub(start));
                let summary = GameSessionSummary {
                    process: self.session_process.take(),
                    duration_secs: elapsed_ms / 1_000,
                    held_notifications: self.held_notifications,
                };
                self.active_reason = YieldReason::None;
                self.session_started_ms = None;
                self.held_notifications = 0;
                YieldTransition::ExitedYield { summary }
            }
        }
    }
}

// ============================================================================
// Win32 Helpers
// ============================================================================

fn normalize_exe(raw: &str) -> String {
    let trimmed = raw.trim();
    let basename = trimmed
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    if basename.is_empty() || basename.ends_with(".exe") {
        basename
    } else {
        format!("{basename}.exe")
    }
}

fn detect_logical_cpus() -> u32 {
    let mut info = SYSTEM_INFO::default();
    unsafe { GetSystemInfo(&mut info) };
    if info.dwNumberOfProcessors > 0 {
        info.dwNumberOfProcessors
    } else {
        std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(4)
    }
}

fn detect_total_ram_mb() -> u64 {
    let mut mem = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut mem) }.is_ok() && mem.ullTotalPhys > 0 {
        mem.ullTotalPhys / (1024 * 1024)
    } else {
        16_384
    }
}

fn detect_max_refresh_hz() -> u32 {
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    let primary_hz = if unsafe { EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &mut mode) }
        .as_bool()
        && mode.dmDisplayFrequency > 1
    {
        mode.dmDisplayFrequency
    } else {
        60
    };
    let discovered_max = crate::screens::discover()
        .into_iter()
        .map(|m| m.hz)
        .max()
        .unwrap_or(0);
    primary_hz.max(discovered_max).max(60)
}

unsafe fn process_exe_name(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
    let mut buf = [0u16; 512];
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
    Some(normalize_exe(&full))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(proc_name: &str, borderless: bool) -> ForegroundSnapshot {
        let mon = (0, 0, 1920, 1080);
        let win = if borderless {
            mon
        } else {
            (100, 100, 1280, 720)
        };
        ForegroundSnapshot {
            hwnd: 0x1234,
            process_name: proc_name.into(),
            window_rect: win,
            monitor_rect: mon,
            is_borderless_fullscreen: borderless,
            is_glint_own_window: false,
        }
    }

    #[test]
    fn hardware_tier_classification_and_live_probe() {
        let ac = PowerState {
            on_ac_power: true,
            battery_percent: None,
            battery_saver: false,
        };
        let saver = PowerState {
            on_ac_power: false,
            battery_percent: Some(60),
            battery_saver: true,
        };
        let low_batt = PowerState {
            on_ac_power: false,
            battery_percent: Some(18),
            battery_saver: false,
        };

        assert_eq!(
            HardwareProfile::classify(4, 16_384, 144, ac),
            PerfTier::LowSpec
        );
        assert_eq!(
            HardwareProfile::classify(8, 8_192, 144, ac),
            PerfTier::LowSpec
        );
        assert_eq!(
            HardwareProfile::classify(16, 32_768, 240, saver),
            PerfTier::LowSpec
        );
        assert_eq!(
            HardwareProfile::classify(16, 32_768, 240, low_batt),
            PerfTier::LowSpec
        );
        assert_eq!(
            HardwareProfile::classify(8, 16_384, 60, ac),
            PerfTier::Balanced
        );
        assert_eq!(
            HardwareProfile::classify(12, 32_768, 144, ac),
            PerfTier::HighRefresh
        );

        // Live Win32 hardware probe must return sane non-zero metrics.
        let live = HardwareProfile::detect();
        assert!(live.logical_cpus >= 1);
        assert!(live.total_ram_mb >= 512);
        assert!(live.max_refresh_hz >= 30);
        let _ = query_user_notification_state();
    }

    #[test]
    fn gaming_auto_yield_state_transitions_and_held_notifications() {
        let hw = HardwareProfile::from_metrics(16, 32_768, 165, PowerState::default());
        let mut cfg = GamingYieldConfig::default();
        cfg.allowlist.push("code.exe".into());
        cfg.blocklist.push("eldenring".into());
        let mut engine = GamingYieldEngine::with_hardware(cfg, hw);

        // Baseline: normal desktop.
        assert!(!engine.should_yield_gpu());
        assert!(!engine.should_suspend_polls());
        assert_eq!(engine.adaptive_budget().target_fps, 165);

        // 1. Exclusive D3D fullscreen via SHQueryUserNotificationState.
        let t1 = engine.evaluate(
            NotificationState::RunningD3dFullScreen,
            Some(&snap("cyberpunk2077.exe", true)),
            10_000,
        );
        assert_eq!(
            t1,
            YieldTransition::EnteredYield {
                reason: YieldReason::ExclusiveD3dFullscreen
            }
        );
        assert!(engine.should_yield_gpu());
        assert!(engine.should_suspend_polls());
        assert!(engine.should_block_edge_wake());
        assert!(engine.should_hold_notification());
        assert_eq!(engine.adaptive_budget().blur_sigma_scale, 0.0);
        assert_eq!(engine.adaptive_budget().poll_interval_ms, u64::MAX);

        // Hold 4 notifications during gameplay.
        for expected in 1..=4 {
            assert_eq!(engine.record_held_notification(), expected);
        }

        // Stay yielding without duplicate transitions.
        assert_eq!(
            engine.evaluate(
                NotificationState::RunningD3dFullScreen,
                Some(&snap("cyberpunk2077.exe", true)),
                6_130_000,
            ),
            YieldTransition::Unchanged
        );

        // Exit game -> receive session summary with duration and held count.
        let exit = engine.evaluate(
            NotificationState::AcceptsNotifications,
            Some(&snap("chrome.exe", false)),
            6_130_000,
        );
        match exit {
            YieldTransition::ExitedYield { summary } => {
                assert_eq!(summary.duration_secs, 6_120);
                assert_eq!(summary.held_notifications, 4);
                assert_eq!(
                    summary.format_pill_summary(),
                    "Played 1h 42m · 4 notifications held"
                );
            }
            other => panic!("expected ExitedYield, got {other:?}"),
        }
        assert!(!engine.should_yield_gpu());
        assert_eq!(engine.held_notification_count(), 0);

        // 2. Allowlisted fullscreen app (e.g. VS Code in F11 fullscreen) must NOT yield.
        assert_eq!(
            engine.evaluate(
                NotificationState::AcceptsNotifications,
                Some(&snap("code.exe", true)),
                7_000_000,
            ),
            YieldTransition::Unchanged
        );
        assert!(!engine.should_yield_gpu());

        // 3. Borderless fullscreen non-allowlisted game triggers yield.
        assert!(matches!(
            engine.evaluate(
                NotificationState::AcceptsNotifications,
                Some(&snap("valorant-win64-shipping.exe", true)),
                7_100_000,
            ),
            YieldTransition::EnteredYield {
                reason: YieldReason::BorderlessFullscreen { .. }
            }
        ));
        assert!(engine.should_yield_gpu());

        // 4. Exit back to desktop, then verify blocklisted windowed game still forces yield.
        assert!(matches!(
            engine.evaluate(NotificationState::AcceptsNotifications, None, 7_160_000),
            YieldTransition::ExitedYield { .. }
        ));
        assert!(matches!(
            engine.evaluate(
                NotificationState::AcceptsNotifications,
                Some(&snap("eldenring.exe", false)),
                7_200_000,
            ),
            YieldTransition::EnteredYield {
                reason: YieldReason::ForcedGameProfile { .. }
            }
        ));

        // 5. QUNS_BUSY also yields cleanly.
        assert!(matches!(
            engine.evaluate(NotificationState::AcceptsNotifications, None, 7_210_000),
            YieldTransition::ExitedYield { .. }
        ));
        assert_eq!(
            engine.evaluate(NotificationState::Busy, None, 7_220_000),
            YieldTransition::EnteredYield {
                reason: YieldReason::SystemBusy
            }
        );

        // 6. Manual override false suppresses auto-yield even if QUNS_BUSY.
        assert!(matches!(
            engine.set_manual_override(Some(false), 7_230_000),
            YieldTransition::ExitedYield { .. }
        ));
        assert_eq!(
            engine.evaluate(NotificationState::RunningD3dFullScreen, None, 7_240_000),
            YieldTransition::Unchanged
        );
        assert!(!engine.should_yield_gpu());
    }

    #[test]
    fn maximized_framed_windows_never_trigger_borderless_fullscreen_yield() {
        let full_mon = (0, 0, 2880, 1800);
        let maximized_rect = (-13, -13, 2893, 1813);
        assert!(ForegroundSnapshot::covers_monitor(maximized_rect, full_mon));

        // Normal maximized Firefox / VS Code with WS_CAPTION | WS_THICKFRAME must NEVER yield.
        let framed = WS_CAPTION.0 | WS_THICKFRAME.0;
        assert!(!ForegroundSnapshot::is_borderless_window_style(
            true, framed
        ));
        assert!(!ForegroundSnapshot::is_borderless_window_style(
            false,
            WS_CAPTION.0
        ));
        assert!(!ForegroundSnapshot::is_borderless_window_style(
            false,
            WS_THICKFRAME.0
        ));
        assert!(!ForegroundSnapshot::is_borderless_window_style(true, 0));

        // Genuine borderless fullscreen game (!IsZoomed, no caption/thickframe) DOES yield.
        let borderless_popup = 0x9600_0000u32; // WS_POPUP | WS_VISIBLE | WS_CLIPSIBLINGS | WS_CLIPCHILDREN
        assert!(ForegroundSnapshot::is_borderless_window_style(
            false,
            borderless_popup
        ));

        let mut engine = GamingYieldEngine::with_hardware(
            GamingYieldConfig::default(),
            HardwareProfile::from_metrics(16, 32_768, 120, PowerState::default()),
        );
        let firefox = ForegroundSnapshot {
            hwnd: 0x2001,
            process_name: "firefox.exe".into(),
            window_rect: maximized_rect,
            monitor_rect: full_mon,
            is_borderless_fullscreen: ForegroundSnapshot::is_borderless_window_style(true, framed)
                && ForegroundSnapshot::covers_monitor(maximized_rect, full_mon),
            is_glint_own_window: false,
        };
        assert_eq!(
            engine.evaluate(
                NotificationState::AcceptsNotifications,
                Some(&firefox),
                10_000
            ),
            YieldTransition::Unchanged
        );
        assert!(!engine.should_yield_gpu());
        assert!(!engine.should_block_edge_wake());

        let game = ForegroundSnapshot {
            hwnd: 0x2002,
            process_name: "cyberpunk2077.exe".into(),
            window_rect: full_mon,
            monitor_rect: full_mon,
            is_borderless_fullscreen: ForegroundSnapshot::is_borderless_window_style(
                false,
                borderless_popup,
            ) && ForegroundSnapshot::covers_monitor(full_mon, full_mon),
            is_glint_own_window: false,
        };
        assert!(matches!(
            engine.evaluate(NotificationState::AcceptsNotifications, Some(&game), 20_000),
            YieldTransition::EnteredYield {
                reason: YieldReason::BorderlessFullscreen { .. }
            }
        ));
        assert!(engine.should_yield_gpu());
    }
}
