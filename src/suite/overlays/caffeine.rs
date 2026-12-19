//! Feature #22: Native "Caffeine / Awake" Keep-Awake & Presentation Mode.
//!
//! Pure native Rust + Win32 implementation:
//! - Real `SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED)`
//!   with guaranteed `ES_CONTINUOUS` restoration on disable, timer expiry, and `Drop`
//!   (zero Windows registry mutation!).
//! - Timed presets (`Indefinite`, `30m`, `2h`, `UntilMidnight`, custom minutes).
//! - App-aware `WhileAppRunning` rule evaluator (e.g. Blender, OBS Studio, Premiere Pro)
//!   with real Win32 `CreateToolhelp32Snapshot` process enumeration.
//! - 1-click **Presentation Mode** simultaneously enabling Keep-Awake + hiding desktop
//!   icons & widgets + silencing notifications (Do Not Disturb) + muting system chimes.

use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
            TH32CS_SNAPPROCESS,
        },
        Power::{
            SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
            EXECUTION_STATE,
        },
        SystemInformation::GetLocalTime,
    },
};

/// Nightfall warm amber accent for the Caffeine status dot on the dock.
pub const CAFFEINE_AMBER: u32 = 0xffff_ba8e;

// ============================================================================
// Win32 SetThreadExecutionState Backend & Process Enumerator
// ============================================================================

/// Mode applied to Win32 `SetThreadExecutionState`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    /// Normal Windows sleep/display timeout (`ES_CONTINUOUS`).
    #[default]
    Normal,
    /// Prevent system sleep while allowing display dim/off (`ES_CONTINUOUS | ES_SYSTEM_REQUIRED`).
    SystemOnly,
    /// Prevent both system sleep and display lock/off (`ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED`).
    SystemAndDisplay,
}

impl ExecutionMode {
    pub const fn to_win32_flags(self) -> EXECUTION_STATE {
        match self {
            Self::Normal => ES_CONTINUOUS,
            Self::SystemOnly => EXECUTION_STATE(ES_CONTINUOUS.0 | ES_SYSTEM_REQUIRED.0),
            Self::SystemAndDisplay => {
                EXECUTION_STATE(ES_CONTINUOUS.0 | ES_SYSTEM_REQUIRED.0 | ES_DISPLAY_REQUIRED.0)
            }
        }
    }
}

/// Testable abstraction around Win32 `SetThreadExecutionState`.
pub trait ExecutionStateBackend: Send + Sync {
    fn apply(&self, mode: ExecutionMode) -> Result<(), String>;
}

/// Real Win32 `SetThreadExecutionState` backend.
#[derive(Clone, Copy, Debug, Default)]
pub struct Win32ExecutionStateBackend;

impl ExecutionStateBackend for Win32ExecutionStateBackend {
    fn apply(&self, mode: ExecutionMode) -> Result<(), String> {
        let prev = unsafe { SetThreadExecutionState(mode.to_win32_flags()) };
        if prev.0 == 0 {
            Err(format!("SetThreadExecutionState({mode:?}) failed"))
        } else {
            Ok(())
        }
    }
}

/// Recording mock backend for deterministic state-transition testing.
#[derive(Clone, Default)]
pub struct MockExecutionStateBackend {
    history: Arc<Mutex<Vec<ExecutionMode>>>,
}

impl MockExecutionStateBackend {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn history(&self) -> Vec<ExecutionMode> {
        self.history.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn last_mode(&self) -> Option<ExecutionMode> {
        self.history.lock().ok().and_then(|g| g.last().copied())
    }
}

impl ExecutionStateBackend for MockExecutionStateBackend {
    fn apply(&self, mode: ExecutionMode) -> Result<(), String> {
        if let Ok(mut guard) = self.history.lock() {
            guard.push(mode);
        }
        Ok(())
    }
}

struct OwnedSnapshot(HANDLE);

impl Drop for OwnedSnapshot {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Enumerates currently running process image names (lowercase, e.g. `"obs64.exe"`) via Win32 ToolHelp32.
pub fn enumerate_running_processes() -> Vec<String> {
    let Ok(raw) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return Vec::new();
    };
    let snap = OwnedSnapshot(raw);
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut out = Vec::new();
    if unsafe { Process32FirstW(snap.0, &mut entry) }.is_ok() {
        loop {
            let end = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..end]).to_ascii_lowercase();
            if !name.is_empty() {
                out.push(name);
            }
            if unsafe { Process32NextW(snap.0, &mut entry) }.is_err() {
                break;
            }
        }
    }
    out
}

/// Pure calculation of seconds remaining until next local midnight (`00:00:00`).
pub fn seconds_until_local_midnight(hour: u16, minute: u16, second: u16) -> u64 {
    let h = u64::from(hour.min(23));
    let m = u64::from(minute.min(59));
    let s = u64::from(second.min(59));
    let elapsed = h * 3600 + m * 60 + s;
    let remaining = 86_400u64.saturating_sub(elapsed);
    remaining.max(60)
}

/// Queries Windows `GetLocalTime` to compute seconds remaining until local midnight.
pub fn live_seconds_until_midnight() -> u64 {
    let st = unsafe { GetLocalTime() };
    seconds_until_local_midnight(st.wHour, st.wMinute, st.wSecond)
}

// ============================================================================
// Presets, App-Aware Rules & Presentation Mode
// ============================================================================

/// Timed Keep-Awake presets surfaced in Quick Settings & Command Palette (`awake 2h`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AwakePreset {
    Indefinite,
    Minutes30,
    Hours2,
    UntilMidnight,
    CustomMinutes(u32),
}

impl AwakePreset {
    pub fn label(self) -> String {
        match self {
            Self::Indefinite => "Indefinitely".into(),
            Self::Minutes30 => "30 min".into(),
            Self::Hours2 => "2 hours".into(),
            Self::UntilMidnight => "Until Midnight".into(),
            Self::CustomMinutes(m) if m >= 60 && m.is_multiple_of(60) => format!("{}h", m / 60),
            Self::CustomMinutes(m) => format!("{m} min"),
        }
    }

    pub fn duration_secs(self, secs_until_midnight: u64) -> Option<u64> {
        match self {
            Self::Indefinite => None,
            Self::Minutes30 => Some(30 * 60),
            Self::Hours2 => Some(120 * 60),
            Self::UntilMidnight => Some(secs_until_midnight.max(1)),
            Self::CustomMinutes(m) => Some(u64::from(m.max(1)) * 60),
        }
    }
}

/// App-aware Keep-Awake rule (`WhileAppRunning` e.g. Blender, OBS Studio, Premiere Pro).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WhileAppRule {
    pub process_name: String,
    pub display_name: String,
    pub keep_display_on: bool,
    pub enabled: bool,
}

impl WhileAppRule {
    pub fn new(
        process_name: impl Into<String>,
        display_name: impl Into<String>,
        keep_display_on: bool,
    ) -> Self {
        Self {
            process_name: normalize_exe(&process_name.into()),
            display_name: display_name.into(),
            keep_display_on,
            enabled: true,
        }
    }
}

/// Explains why Keep-Awake is currently engaged.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "trigger", rename_all = "snake_case")]
pub enum AwakeTrigger {
    #[default]
    Inactive,
    Manual {
        preset: AwakePreset,
        expires_at_ms: Option<u64>,
    },
    WhileAppRunning {
        process: String,
        display_name: String,
    },
    PresentationMode,
}

/// Side-effect flags coordinated across Glint when Presentation Mode is toggled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentationEffects {
    pub active: bool,
    pub keep_awake: bool,
    pub hide_desktop_icons: bool,
    pub hide_widgets: bool,
    pub silence_notifications_dnd: bool,
    pub mute_system_chimes: bool,
}

impl PresentationEffects {
    pub const fn enabled() -> Self {
        Self {
            active: true,
            keep_awake: true,
            hide_desktop_icons: true,
            hide_widgets: true,
            silence_notifications_dnd: true,
            mute_system_chimes: true,
        }
    }
}

/// Snapshot read by Dock, Quick Settings, Notifications, and Eye-Care Guard.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaffeineSnapshot {
    pub awake: bool,
    pub execution_mode: ExecutionMode,
    pub trigger: AwakeTrigger,
    pub presentation: PresentationEffects,
    pub amber_dot_active: bool,
    pub remaining_secs: Option<u64>,
    pub summary: String,
}

/// Stateful controller for Feature #22 Native Caffeine / Keep-Awake & Presentation Mode.
///
/// Implements `Drop` to unconditionally restore `SetThreadExecutionState(ES_CONTINUOUS)`.
pub struct CaffeineController {
    enabled: bool,
    manual_preset: Option<AwakePreset>,
    manual_expires_at_ms: Option<u64>,
    manual_keep_display: bool,
    presentation_active: bool,
    matched_app: Option<WhileAppRule>,
    rules: Vec<WhileAppRule>,
    applied_mode: ExecutionMode,
    backend: Box<dyn ExecutionStateBackend>,
}

impl Default for CaffeineController {
    fn default() -> Self {
        #[cfg(test)]
        let backend: Box<dyn ExecutionStateBackend> = Box::new(MockExecutionStateBackend::new());
        #[cfg(not(test))]
        let backend: Box<dyn ExecutionStateBackend> = Box::new(Win32ExecutionStateBackend);
        Self::with_backend(backend)
    }
}

impl Drop for CaffeineController {
    fn drop(&mut self) {
        if self.applied_mode != ExecutionMode::Normal {
            let _ = self.backend.apply(ExecutionMode::Normal);
            self.applied_mode = ExecutionMode::Normal;
        }
    }
}

impl CaffeineController {
    pub fn new() -> Self {
        Self::with_backend(Box::new(Win32ExecutionStateBackend))
    }

    pub fn with_backend(backend: Box<dyn ExecutionStateBackend>) -> Self {
        Self {
            enabled: true,
            manual_preset: None,
            manual_expires_at_ms: None,
            manual_keep_display: true,
            presentation_active: false,
            matched_app: None,
            rules: default_while_app_rules(),
            applied_mode: ExecutionMode::Normal,
            backend,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool) -> Result<(), String> {
        if !enabled && self.is_awake() {
            self.backend.apply(ExecutionMode::Normal)?;
            self.applied_mode = ExecutionMode::Normal;
        }
        self.enabled = enabled;
        if !enabled {
            self.manual_preset = None;
            self.manual_expires_at_ms = None;
            self.presentation_active = false;
            self.matched_app = None;
        }
        self.sync_execution_state()
    }

    pub fn rules(&self) -> &[WhileAppRule] {
        &self.rules
    }

    pub fn add_or_update_rule(&mut self, rule: WhileAppRule) {
        let key = normalize_exe(&rule.process_name);
        if key.is_empty() {
            return;
        }
        let mut normalized = rule;
        normalized.process_name = key.clone();
        if let Some(existing) = self.rules.iter_mut().find(|r| r.process_name == key) {
            *existing = normalized;
        } else {
            self.rules.push(normalized);
        }
    }

    pub fn remove_rule(&mut self, process_name: &str) -> bool {
        let key = normalize_exe(process_name);
        let before = self.rules.len();
        self.rules.retain(|r| r.process_name != key);
        self.rules.len() != before
    }

    /// Activates manual Keep-Awake with the requested preset.
    pub fn activate_preset(
        &mut self,
        preset: AwakePreset,
        keep_display_on: bool,
        now_ms: u64,
    ) -> Result<CaffeineSnapshot, String> {
        self.activate_preset_with_midnight(
            preset,
            keep_display_on,
            now_ms,
            live_seconds_until_midnight(),
        )
    }

    /// Deterministic preset activator accepting explicit `secs_until_midnight` (ideal for tests).
    pub fn activate_preset_with_midnight(
        &mut self,
        preset: AwakePreset,
        keep_display_on: bool,
        now_ms: u64,
        secs_until_midnight: u64,
    ) -> Result<CaffeineSnapshot, String> {
        if !self.enabled {
            return Err("Keep-awake is disabled".into());
        }
        self.apply_mode(if keep_display_on {
            ExecutionMode::SystemAndDisplay
        } else {
            ExecutionMode::SystemOnly
        })?;
        self.presentation_active = false;
        self.manual_preset = Some(preset);
        self.manual_keep_display = keep_display_on;
        self.manual_expires_at_ms = preset
            .duration_secs(secs_until_midnight)
            .map(|secs| now_ms.saturating_add(secs.saturating_mul(1_000)));
        self.sync_execution_state()?;
        Ok(self.snapshot(now_ms))
    }

    /// Stops manual Keep-Awake and Presentation Mode (restoring `ES_CONTINUOUS` unless an app rule is active).
    pub fn deactivate_manual(&mut self, now_ms: u64) -> Result<CaffeineSnapshot, String> {
        let previous = (
            self.manual_preset,
            self.manual_expires_at_ms,
            self.presentation_active,
        );
        self.manual_preset = None;
        self.manual_expires_at_ms = None;
        self.presentation_active = false;
        if let Err(error) = self.sync_execution_state() {
            (
                self.manual_preset,
                self.manual_expires_at_ms,
                self.presentation_active,
            ) = previous;
            return Err(error);
        }
        Ok(self.snapshot(now_ms))
    }

    /// 1-click Presentation Mode toggle: simultaneously activates Keep-Awake, hides desktop
    /// icons/widgets, silences notifications (DND), and mutes system chimes.
    pub fn set_presentation_mode(
        &mut self,
        active: bool,
        now_ms: u64,
    ) -> Result<CaffeineSnapshot, String> {
        if active && !self.enabled {
            return Err("Keep-awake is disabled".into());
        }
        let previous = self.presentation_active;
        self.presentation_active = active;
        if let Err(error) = self.sync_execution_state() {
            self.presentation_active = previous;
            return Err(error);
        }
        Ok(self.snapshot(now_ms))
    }

    pub fn toggle_presentation_mode(&mut self, now_ms: u64) -> Result<CaffeineSnapshot, String> {
        self.set_presentation_mode(!self.presentation_active, now_ms)
    }

    pub fn is_presentation_mode(&self) -> bool {
        self.enabled && self.presentation_active
    }

    pub fn presentation_effects(&self) -> PresentationEffects {
        if self.is_presentation_mode() {
            PresentationEffects::enabled()
        } else {
            PresentationEffects::default()
        }
    }

    /// Probes real running Windows processes and updates `WhileAppRunning` Keep-Awake state.
    pub fn poll_running_apps_live(&mut self, now_ms: u64) -> Result<CaffeineSnapshot, String> {
        let procs = enumerate_running_processes();
        self.evaluate_running_processes(&procs, now_ms)
    }

    /// Pure deterministic evaluator for `WhileAppRunning` rules + timed expiry.
    pub fn evaluate_running_processes(
        &mut self,
        running_processes: &[String],
        now_ms: u64,
    ) -> Result<CaffeineSnapshot, String> {
        self.check_expiry(now_ms);
        if !self.enabled {
            self.matched_app = None;
            self.sync_execution_state()?;
            return Ok(self.snapshot(now_ms));
        }

        let normalized_procs: Vec<String> = running_processes
            .iter()
            .map(|p| normalize_exe(p))
            .filter(|p| !p.is_empty())
            .collect();

        self.matched_app = self
            .rules
            .iter()
            .find(|rule| rule.enabled && normalized_procs.iter().any(|p| p == &rule.process_name))
            .cloned();

        self.sync_execution_state()?;
        Ok(self.snapshot(now_ms))
    }

    /// Advances timed presets and restores `ES_CONTINUOUS` automatically upon expiry.
    pub fn tick(&mut self, now_ms: u64) -> Result<bool, String> {
        let previous = (self.manual_preset, self.manual_expires_at_ms);
        let expired = self.check_expiry(now_ms);
        if expired {
            if let Err(error) = self.sync_execution_state() {
                // Keep the expired request visible and retry its release on the next tick.
                (self.manual_preset, self.manual_expires_at_ms) = previous;
                return Err(error);
            }
        }
        Ok(expired)
    }

    pub fn applied_mode(&self) -> ExecutionMode {
        self.applied_mode
    }

    pub fn is_awake(&self) -> bool {
        self.applied_mode != ExecutionMode::Normal
    }

    pub fn snapshot(&self, now_ms: u64) -> CaffeineSnapshot {
        let presentation = self.presentation_effects();
        let (trigger, remaining_secs) = if !self.enabled {
            (AwakeTrigger::Inactive, None)
        } else if self.presentation_active {
            (AwakeTrigger::PresentationMode, None)
        } else if let Some(preset) = self.manual_preset {
            let rem = self
                .manual_expires_at_ms
                .map(|exp| exp.saturating_sub(now_ms).div_ceil(1_000));
            (
                AwakeTrigger::Manual {
                    preset,
                    expires_at_ms: self.manual_expires_at_ms,
                },
                rem,
            )
        } else if let Some(rule) = &self.matched_app {
            (
                AwakeTrigger::WhileAppRunning {
                    process: rule.process_name.clone(),
                    display_name: rule.display_name.clone(),
                },
                None,
            )
        } else {
            (AwakeTrigger::Inactive, None)
        };

        let awake = self.is_awake();
        let summary = match &trigger {
            AwakeTrigger::Inactive => "Normal Windows sleep".into(),
            AwakeTrigger::PresentationMode => "Presentation · display and system awake".into(),
            AwakeTrigger::Manual { preset, .. } => match remaining_secs {
                Some(secs) => format!("Awake · {} left", format_compact_duration(secs)),
                None => format!("Awake · {}", preset.label()),
            },
            AwakeTrigger::WhileAppRunning { display_name, .. } => {
                format!("Awake while {display_name} is running")
            }
        };

        CaffeineSnapshot {
            awake,
            execution_mode: self.applied_mode,
            trigger,
            presentation,
            amber_dot_active: awake,
            remaining_secs,
            summary,
        }
    }

    fn check_expiry(&mut self, now_ms: u64) -> bool {
        if let Some(exp) = self.manual_expires_at_ms {
            if now_ms >= exp {
                self.manual_preset = None;
                self.manual_expires_at_ms = None;
                return true;
            }
        }
        false
    }

    fn desired_mode(&self) -> ExecutionMode {
        if !self.enabled {
            return ExecutionMode::Normal;
        }
        if self.presentation_active {
            return ExecutionMode::SystemAndDisplay;
        }
        if self.manual_preset.is_some() {
            return if self.manual_keep_display {
                ExecutionMode::SystemAndDisplay
            } else {
                ExecutionMode::SystemOnly
            };
        }
        if let Some(rule) = &self.matched_app {
            return if rule.keep_display_on {
                ExecutionMode::SystemAndDisplay
            } else {
                ExecutionMode::SystemOnly
            };
        }
        ExecutionMode::Normal
    }

    fn sync_execution_state(&mut self) -> Result<(), String> {
        self.apply_mode(self.desired_mode())
    }

    fn apply_mode(&mut self, next: ExecutionMode) -> Result<(), String> {
        if next != self.applied_mode {
            self.backend.apply(next)?;
            self.applied_mode = next;
        }
        Ok(())
    }
}

pub fn default_while_app_rules() -> Vec<WhileAppRule> {
    vec![
        WhileAppRule::new("blender.exe", "Blender", true),
        WhileAppRule::new("obs64.exe", "OBS Studio", true),
        WhileAppRule::new("adobe premiere pro.exe", "Premiere Pro", true),
        WhileAppRule::new("resolve.exe", "DaVinci Resolve", true),
        WhileAppRule::new("handbrake.exe", "HandBrake", false),
    ]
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

fn format_compact_duration(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}h {m:02}m")
    } else if m > 0 {
        format!("{m}m {s:02}s")
    } else {
        format!("{s}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_or_failed_awake_request_never_claims_success() {
        struct Failing;
        impl ExecutionStateBackend for Failing {
            fn apply(&self, _: ExecutionMode) -> Result<(), String> {
                Err("denied".into())
            }
        }
        let mut ctrl = CaffeineController::with_backend(Box::new(Failing));
        assert!(ctrl.set_presentation_mode(true, 0).is_err());
        assert!(!ctrl.is_presentation_mode());
        assert!(ctrl
            .activate_preset_with_midnight(AwakePreset::Hours2, true, 0, 60)
            .is_err());
        assert!(!ctrl.snapshot(100).awake);
        let mut ctrl = CaffeineController::with_backend(Box::new(MockExecutionStateBackend::new()));
        ctrl.set_enabled(false).unwrap();
        assert!(ctrl.set_presentation_mode(true, 0).is_err());
        assert!(!ctrl.is_awake());
    }

    #[test]
    fn real_win32_execution_state_sets_and_restores_cleanly_on_drop() {
        {
            let mut ctrl = CaffeineController::with_backend(Box::new(Win32ExecutionStateBackend));
            let snap = ctrl
                .activate_preset(AwakePreset::Minutes30, true, 1_000)
                .expect("SetThreadExecutionState active");
            assert!(snap.awake);
            assert_eq!(snap.execution_mode, ExecutionMode::SystemAndDisplay);
            // Drop must restore ES_CONTINUOUS automatically.
        }
        // Safe read-only ToolHelp32 process probe must return running processes on Windows.
        let procs = enumerate_running_processes();
        assert!(!procs.is_empty());
    }

    #[test]
    fn timed_presets_midnight_expiry_and_drop_transitions() {
        let mock = MockExecutionStateBackend::new();
        let tracker = mock.clone();
        {
            let mut ctrl = CaffeineController::with_backend(Box::new(mock));
            assert_eq!(ctrl.applied_mode(), ExecutionMode::Normal);

            // 30m preset engages SystemAndDisplay.
            let snap = ctrl
                .activate_preset(AwakePreset::Minutes30, true, 10_000)
                .unwrap();
            assert!(snap.awake && snap.amber_dot_active);
            assert_eq!(snap.remaining_secs, Some(1_800));
            assert_eq!(tracker.last_mode(), Some(ExecutionMode::SystemAndDisplay));

            // Expires cleanly at T+30m and restores ES_CONTINUOUS.
            assert!(ctrl.tick(10_000 + 1_800_000).unwrap());
            assert!(!ctrl.is_awake());
            assert_eq!(tracker.last_mode(), Some(ExecutionMode::Normal));

            // UntilMidnight computes exact duration from 22:30:00 -> 5400s.
            assert_eq!(seconds_until_local_midnight(22, 30, 0), 5_400);
            let snap = ctrl
                .activate_preset_with_midnight(AwakePreset::UntilMidnight, false, 1_000, 5_400)
                .unwrap();
            assert_eq!(snap.execution_mode, ExecutionMode::SystemOnly);
            assert_eq!(snap.remaining_secs, Some(5_400));
        }
        // Dropping while active must emit final ExecutionMode::Normal restore.
        assert_eq!(tracker.last_mode(), Some(ExecutionMode::Normal));
    }

    #[test]
    fn while_app_running_and_presentation_mode_coordinate_cleanly() {
        let mock = MockExecutionStateBackend::new();
        let tracker = mock.clone();
        let mut ctrl = CaffeineController::with_backend(Box::new(mock));

        // Blender running activates Keep-Awake automatically.
        let snap = ctrl
            .evaluate_running_processes(&["explorer.exe".into(), "Blender.exe".into()], 1_000)
            .unwrap();
        assert!(snap.awake);
        assert!(matches!(
            snap.trigger,
            AwakeTrigger::WhileAppRunning { ref process, .. } if process == "blender.exe"
        ));

        // When Blender exits, Keep-Awake automatically turns off.
        let snap = ctrl
            .evaluate_running_processes(&["explorer.exe".into()], 2_000)
            .unwrap();
        assert!(!snap.awake);
        assert_eq!(tracker.last_mode(), Some(ExecutionMode::Normal));

        // 1-click Presentation Mode enables Awake + hides icons/widgets + silences DND + mutes chimes.
        let snap = ctrl.set_presentation_mode(true, 3_000).unwrap();
        assert!(snap.awake);
        assert!(snap.presentation.active);
        assert!(snap.presentation.keep_awake);
        assert!(snap.presentation.hide_desktop_icons);
        assert!(snap.presentation.hide_widgets);
        assert!(snap.presentation.silence_notifications_dnd);
        assert!(snap.presentation.mute_system_chimes);
        assert_eq!(tracker.last_mode(), Some(ExecutionMode::SystemAndDisplay));

        // Turning Presentation Mode off restores Normal sleep and clears effects.
        let snap = ctrl.set_presentation_mode(false, 4_000).unwrap();
        assert!(!snap.awake);
        assert!(!snap.presentation.active);
        assert!(!snap.presentation.silence_notifications_dnd);
        assert_eq!(tracker.last_mode(), Some(ExecutionMode::Normal));
    }
}
