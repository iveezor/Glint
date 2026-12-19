//! Feature #6: Dynamic Pill Live Activities & Hardware Mic/Cam Privacy Guard.
//!
//! Pure native Rust + Win32 implementation:
//! - Event-driven hardware Microphone & Webcam privacy detector reading
//!   `HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\{microphone,webcam}`
//!   (`LastUsedTimeStart > 0 && LastUsedTimeStop == 0`, across both packaged UWP and `NonPackaged`
//!   Win32 desktop apps) backed by a real `RegNotifyChangeKeyValue` watcher thread (0% polling!).
//! - Priority-layered Dynamic Pill state machine strictly ordered:
//!   `PrivacyGuard` > `Recording` > `MeetingCountdown` > `ProgressRing` > `Media` > `Idle`.
//! - 1-click Hardware Mic Mute action wiring via Core Audio (`IAudioEndpointVolume` on default
//!   `eCapture` endpoint) through a testable `MicMuteBackend` trait.
//! - Expandable Nightfall Live HUD layout computed via `ResponsiveMetrics` (guaranteed non-overlapping
//!   and unclipped across all 9 resolution/DPI profiles).
//! - Live IPC integration with `crate::suite::bus::NamedPipeServer` (`\\.\pipe\GlintLiveActivity`)
//!   accepting external CLI, CI build, and download `LiveActivityFrame` JSON payloads.

use crate::{
    paint::{b, Box2},
    suite::bus::{
        LiveActivityFrame, NamedPipeServer, PipeHandle, PipeMessage, SuiteBus, SuiteEvent,
        SuiteHub, DEFAULT_LIVE_ACTIVITY_PIPE,
    },
    theme_studio::{ResponsiveMetrics, ThemeTokens},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    io,
    path::Path,
    ptr::null,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{SystemTime, UNIX_EPOCH},
};
use windows::{
    core::{HSTRING, PCWSTR, PWSTR},
    Win32::{
        Foundation::{
            CloseHandle, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HANDLE, RPC_E_CHANGED_MODE,
            WAIT_OBJECT_0,
        },
        Media::Audio::{
            eCapture, eMultimedia, Endpoints::IAudioEndpointVolume, IMMDeviceEnumerator,
            MMDeviceEnumerator,
        },
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
            },
            Registry::{
                RegCloseKey, RegEnumKeyExW, RegNotifyChangeKeyValue, RegOpenKeyExW,
                RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_NOTIFY, KEY_READ,
                REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME, REG_QWORD, REG_VALUE_TYPE,
            },
            Threading::{CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects, INFINITE},
        },
    },
};

/// Canonical HKCU CapabilityAccessManager paths for hardware privacy detection.
pub const CONSENT_MIC_SUBKEY: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";
pub const CONSENT_CAM_SUBKEY: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\webcam";

/// Nightfall semantic accent palette for Dynamic Pill indicators.
pub const ACCENT_CAMERA_GREEN: u32 = 0xff3c_e589;
pub const ACCENT_MIC_AMBER: u32 = 0xffff_ba8e;
pub const ACCENT_MUTE_CORAL: u32 = 0xffff_6b7a;
pub const ACCENT_RECORDING_RED: u32 = 0xffff_5263;
pub const ACCENT_GLACIER_BLUE: u32 = 0xffa7_ccff;
pub const ACCENT_SHIELD_VIOLET: u32 = 0xffa7_8bfa;

const MAX_THROUGHPUT_SAMPLES: usize = 24;

// ============================================================================
// Hardware Mic/Cam Privacy Detection (Registry + RegNotifyChangeKeyValue)
// ============================================================================

/// Kind of hardware capture sensor tracked by Privacy Guard.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensorKind {
    Microphone,
    Webcam,
}

/// Active application currently accessing a microphone or webcam.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveSensorApp {
    pub sensor: SensorKind,
    pub raw_key: String,
    pub display_name: String,
    pub started_filetime: u64,
    pub is_non_packaged: bool,
}

/// Point-in-time snapshot of active hardware Microphone and Webcam sessions.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwarePrivacySnapshot {
    pub mic_active: bool,
    pub cam_active: bool,
    pub mic_apps: Vec<ActiveSensorApp>,
    pub cam_apps: Vec<ActiveSensorApp>,
}

impl HardwarePrivacySnapshot {
    pub fn any_active(&self) -> bool {
        self.mic_active || self.cam_active
    }

    /// Primary human-friendly app name accessing camera/mic (preferring camera+mic apps first).
    pub fn primary_app_name(&self) -> Option<String> {
        for cam in &self.cam_apps {
            if self
                .mic_apps
                .iter()
                .any(|m| m.display_name.eq_ignore_ascii_case(&cam.display_name))
            {
                return Some(cam.display_name.clone());
            }
        }
        self.cam_apps
            .first()
            .or_else(|| self.mic_apps.first())
            .map(|a| a.display_name.clone())
    }

    /// Formats the concise Nightfall Privacy Guard pill headline (e.g. `Zoom · Camera & Mic Active`).
    pub fn format_headline(&self, mic_muted: bool) -> String {
        let app = self
            .primary_app_name()
            .unwrap_or_else(|| "System".to_owned());
        match (self.cam_active, self.mic_active, mic_muted) {
            (true, true, true) => format!("{app} · Camera Active · Mic Muted"),
            (true, true, false) => format!("{app} · Camera & Mic Active"),
            (true, false, _) => format!("{app} · Camera Active"),
            (false, true, true) => format!("{app} · Mic Muted"),
            (false, true, false) => format!("{app} · Mic Active"),
            (false, false, _) => "Privacy Guard Ready".to_owned(),
        }
    }
}

/// Pure classifier verifying Windows CapabilityAccessManager active sensor window.
///
/// Windows writes a non-zero FILETIME into `LastUsedTimeStart` when an app opens the
/// microphone or camera, and sets `LastUsedTimeStop` to `0` while the session remains live.
pub const fn is_active_consent_usage(start_ft: u64, stop_ft: u64) -> bool {
    start_ft > 0 && stop_ft == 0
}

/// Converts a CapabilityAccessManager subkey name (either UWP PFN or `#`-delimited Win32 path)
/// into a clean, user-readable application name.
pub fn parse_consent_app_name(subkey: &str, non_packaged: bool) -> String {
    let trimmed = subkey.trim();
    if trimmed.is_empty() {
        return "Unknown App".to_owned();
    }
    if non_packaged {
        // Windows encodes `C:\Users\...\Zoom.exe` as `C:#Users#...#Zoom.exe`.
        let normalized = trimmed.replace('#', "\\");
        let stem = Path::new(&normalized)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(trimmed);
        return prettify_app_stem(stem);
    }
    // Packaged app keys look like `Microsoft.WindowsCamera_8wekyb3d8bbwe`.
    let before_pub = trimmed.split('_').next().unwrap_or(trimmed);
    let tail = before_pub.rsplit('.').next().unwrap_or(before_pub);
    prettify_app_stem(tail)
}

fn prettify_app_stem(stem: &str) -> String {
    let clean = stem.trim();
    if clean.is_empty() {
        return "App".to_owned();
    }
    match clean.to_ascii_lowercase().as_str() {
        "zoom" | "cpthost" => "Zoom".to_owned(),
        "discord" | "discordptb" | "discordcanary" => "Discord".to_owned(),
        "obs64" | "obs32" | "obs" => "OBS Studio".to_owned(),
        "ms-teams" | "teams" => "Microsoft Teams".to_owned(),
        "chrome" => "Chrome".to_owned(),
        "msedge" => "Edge".to_owned(),
        "firefox" => "Firefox".to_owned(),
        "slack" => "Slack".to_owned(),
        "windowscamera" => "Camera".to_owned(),
        "voicerecorder" | "soundrecorder" => "Sound Recorder".to_owned(),
        _ => {
            let mut chars = clean.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => "App".to_owned(),
            }
        }
    }
}

/// Safe RAII wrapper around a Win32 `HKEY`.
struct OwnedHKey(HKEY);

impl OwnedHKey {
    fn open(
        root: HKEY,
        subkey: &str,
        access: windows::Win32::System::Registry::REG_SAM_FLAGS,
    ) -> Option<Self> {
        let wide = HSTRING::from(subkey);
        let mut hkey = HKEY::default();
        let err = unsafe { RegOpenKeyExW(root, &wide, Some(0), access, &mut hkey) };
        if err == ERROR_SUCCESS {
            Some(Self(hkey))
        } else {
            None
        }
    }

    fn raw(&self) -> HKEY {
        self.0
    }
}

impl Drop for OwnedHKey {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

/// Safe RAII wrapper around a Win32 event `HANDLE`.
struct OwnedHandle(HANDLE);

// Win32 kernel event handles are process-global objects safe to transfer across threads.
unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

impl OwnedHandle {
    fn create_event(manual_reset: bool) -> io::Result<Self> {
        let handle = unsafe { CreateEventW(None, manual_reset, false, PCWSTR::null()) }
            .map_err(|e| io::Error::other(e.to_string()))?;
        Ok(Self(handle))
    }

    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Reads a `REG_QWORD` (`u64`) value from an open registry key.
fn read_reg_u64(hkey: HKEY, value_name: &str) -> Option<u64> {
    let wide = HSTRING::from(value_name);
    let mut ty = REG_VALUE_TYPE::default();
    let mut buf = [0u8; 8];
    let mut len = buf.len() as u32;
    let err = unsafe {
        RegQueryValueExW(
            hkey,
            &wide,
            None,
            Some(&mut ty),
            Some(buf.as_mut_ptr()),
            Some(&mut len),
        )
    };
    if err == ERROR_SUCCESS && ty == REG_QWORD && len == 8 {
        Some(u64::from_le_bytes(buf))
    } else {
        None
    }
}

/// Enumerates immediate subkey names of an open registry key.
fn enum_subkeys(hkey: HKEY) -> Vec<String> {
    let mut names = Vec::new();
    let mut index = 0u32;
    let mut buf = [0u16; 512];
    loop {
        let mut len = buf.len() as u32;
        let err = unsafe {
            RegEnumKeyExW(
                hkey,
                index,
                Some(PWSTR(buf.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
        };
        if err == ERROR_NO_MORE_ITEMS {
            break;
        }
        if err == ERROR_SUCCESS {
            names.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
        index = index.saturating_add(1);
        if index > 4096 {
            break;
        }
    }
    names
}

/// Reads active applications for a single ConsentStore sensor hive (`microphone` or `webcam`).
fn scan_consent_store_sensor(subkey: &str, sensor: SensorKind) -> Vec<ActiveSensorApp> {
    let Some(root) = OwnedHKey::open(HKEY_CURRENT_USER, subkey, KEY_READ) else {
        return Vec::new();
    };
    let mut active = Vec::new();
    for entry in enum_subkeys(root.raw()) {
        if entry.eq_ignore_ascii_case("NonPackaged") {
            let np_path = format!(r"{subkey}\NonPackaged");
            if let Some(np_key) = OwnedHKey::open(HKEY_CURRENT_USER, &np_path, KEY_READ) {
                for app_key_name in enum_subkeys(np_key.raw()) {
                    if let Some(app_key) = OwnedHKey::open(np_key.raw(), &app_key_name, KEY_READ) {
                        let start = read_reg_u64(app_key.raw(), "LastUsedTimeStart").unwrap_or(0);
                        let stop = read_reg_u64(app_key.raw(), "LastUsedTimeStop").unwrap_or(1);
                        if is_active_consent_usage(start, stop) {
                            active.push(ActiveSensorApp {
                                sensor,
                                display_name: parse_consent_app_name(&app_key_name, true),
                                raw_key: app_key_name,
                                started_filetime: start,
                                is_non_packaged: true,
                            });
                        }
                    }
                }
            }
            continue;
        }
        if let Some(app_key) = OwnedHKey::open(root.raw(), &entry, KEY_READ) {
            let start = read_reg_u64(app_key.raw(), "LastUsedTimeStart").unwrap_or(0);
            let stop = read_reg_u64(app_key.raw(), "LastUsedTimeStop").unwrap_or(1);
            if is_active_consent_usage(start, stop) {
                active.push(ActiveSensorApp {
                    sensor,
                    display_name: parse_consent_app_name(&entry, false),
                    raw_key: entry,
                    started_filetime: start,
                    is_non_packaged: false,
                });
            }
        }
    }
    active.sort_by(|a, b| {
        b.started_filetime
            .cmp(&a.started_filetime)
            .then_with(|| a.display_name.cmp(&b.display_name))
    });
    active
}

/// Synchronously reads live Windows CapabilityAccessManager ConsentStore keys (read-only, safe).
pub fn probe_hardware_privacy() -> HardwarePrivacySnapshot {
    let mic_apps = scan_consent_store_sensor(CONSENT_MIC_SUBKEY, SensorKind::Microphone);
    let cam_apps = scan_consent_store_sensor(CONSENT_CAM_SUBKEY, SensorKind::Webcam);
    HardwarePrivacySnapshot {
        mic_active: !mic_apps.is_empty(),
        cam_active: !cam_apps.is_empty(),
        mic_apps,
        cam_apps,
    }
}

/// Zero-polling event-driven Win32 `RegNotifyChangeKeyValue` watcher thread for Mic & Webcam.
///
/// Sleeps inside `WaitForMultipleObjects(..., INFINITE)` consuming 0.0% CPU until Windows
/// updates `ConsentStore\microphone` or `ConsentStore\webcam`, then immediately publishes
/// `SuiteEvent::PrivacyStateChanged` onto `SuiteBus` and updates `SuiteHub`.
pub struct PrivacyRegistryWatcher {
    stop_flag: Arc<AtomicBool>,
    monitoring_both: Arc<AtomicBool>,
    // Owned by the watcher struct and dropped ONLY after `join` completes, guaranteeing
    // the event handle remains valid for both the watcher thread and `SetEvent`.
    stop_event: OwnedHandle,
    latest: Arc<Mutex<HardwarePrivacySnapshot>>,
    join: Option<JoinHandle<()>>,
}

impl PrivacyRegistryWatcher {
    pub fn start(bus: SuiteBus, hub: SuiteHub) -> io::Result<Self> {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_event = OwnedHandle::create_event(true)?;
        let stop_event_raw = stop_event.raw().0 as usize;
        let initial = probe_hardware_privacy();
        hub.set_privacy_state(
            initial.mic_active,
            initial.cam_active,
            initial.primary_app_name(),
        );
        let latest = Arc::new(Mutex::new(initial));

        let thread_stop = Arc::clone(&stop_flag);
        let thread_latest = Arc::clone(&latest);
        let monitoring_both = Arc::new(AtomicBool::new(false));
        let armed = Arc::clone(&monitoring_both);
        let join = thread::Builder::new()
            .name("glint-privacy-guard".into())
            .spawn(move || {
                let stop_handle = HANDLE(stop_event_raw as *mut core::ffi::c_void);
                watch_privacy_registry_loop(
                    stop_handle,
                    &thread_stop,
                    &thread_latest,
                    &bus,
                    &hub,
                    &armed,
                );
                armed.store(false, Ordering::Release);
            })?;

        Ok(Self {
            stop_flag,
            monitoring_both,
            stop_event,
            latest,
            join: Some(join),
        })
    }

    pub fn is_monitoring_both(&self) -> bool {
        self.monitoring_both.load(Ordering::Acquire)
    }

    pub fn latest_snapshot(&self) -> HardwarePrivacySnapshot {
        self.latest.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        if self.stop_flag.swap(true, Ordering::SeqCst) {
            return;
        }
        unsafe {
            let _ = SetEvent(self.stop_event.raw());
        }
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for PrivacyRegistryWatcher {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

fn arm_registry_watch(hkey: HKEY, event: HANDLE) -> bool {
    let filter = REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET;
    unsafe {
        let _ = ResetEvent(event);
        RegNotifyChangeKeyValue(hkey, true, filter, Some(event), true) == ERROR_SUCCESS
    }
}

fn watch_privacy_registry_loop(
    stop_event: HANDLE,
    stop: &AtomicBool,
    latest: &Mutex<HardwarePrivacySnapshot>,
    bus: &SuiteBus,
    hub: &SuiteHub,
    armed: &AtomicBool,
) {
    let mic_key = OwnedHKey::open(HKEY_CURRENT_USER, CONSENT_MIC_SUBKEY, KEY_READ | KEY_NOTIFY);
    let cam_key = OwnedHKey::open(HKEY_CURRENT_USER, CONSENT_CAM_SUBKEY, KEY_READ | KEY_NOTIFY);
    let Ok(mic_event) = OwnedHandle::create_event(true) else {
        return;
    };
    let Ok(cam_event) = OwnedHandle::create_event(true) else {
        return;
    };

    let mut handles = vec![stop_event];
    let mic_idx = mic_key.as_ref().and_then(|k| {
        if arm_registry_watch(k.raw(), mic_event.raw()) {
            let idx = handles.len();
            handles.push(mic_event.raw());
            Some(idx)
        } else {
            None
        }
    });
    let cam_idx = cam_key.as_ref().and_then(|k| {
        if arm_registry_watch(k.raw(), cam_event.raw()) {
            let idx = handles.len();
            handles.push(cam_event.raw());
            Some(idx)
        } else {
            None
        }
    });

    if handles.len() != 3 {
        // Missing consent keys or denied registration. The runtime can still
        // refresh both sensors at its ordinary background poll cadence.
        return;
    }
    armed.store(true, Ordering::Release);
    while !stop.load(Ordering::Acquire) {
        // Scan after arming, including on startup, so transitions between the
        // initial snapshot and RegNotifyChangeKeyValue are not lost.
        let snap = probe_hardware_privacy();
        let changed = match latest.lock() {
            Ok(mut guard) if *guard != snap => {
                *guard = snap.clone();
                true
            }
            _ => false,
        };
        if changed {
            let app_name = snap.primary_app_name();
            hub.set_privacy_state(snap.mic_active, snap.cam_active, app_name.clone());
            bus.publish(SuiteEvent::PrivacyStateChanged {
                mic_active: snap.mic_active,
                cam_active: snap.cam_active,
                app_name,
            });
        }
        let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
        if stop.load(Ordering::Acquire) || wait == WAIT_OBJECT_0 {
            break;
        }
        let fired = wait.0.wrapping_sub(WAIT_OBJECT_0.0) as usize;
        let rearmed = if Some(fired) == mic_idx {
            mic_key
                .as_ref()
                .is_some_and(|k| arm_registry_watch(k.raw(), mic_event.raw()))
        } else if Some(fired) == cam_idx {
            cam_key
                .as_ref()
                .is_some_and(|k| arm_registry_watch(k.raw(), cam_event.raw()))
        } else {
            false
        };
        if !rearmed {
            break;
        }
    }
}

// ============================================================================
// 1-Click Hardware Mic Mute Backend (Core Audio WASAPI)
// ============================================================================

/// Abstraction for querying and toggling the default capture microphone mute state.
pub trait MicMuteBackend: Send + Sync {
    fn is_muted(&self) -> Result<bool, String>;
    fn set_muted(&self, muted: bool) -> Result<bool, String>;

    fn toggle_mute(&self) -> Result<bool, String> {
        let current = self.is_muted()?;
        self.set_muted(!current)
    }
}

/// Real Win32 Core Audio default `eCapture` mute controller (`IAudioEndpointVolume`).
#[derive(Clone, Copy, Debug, Default)]
pub struct CoreAudioMicBackend;

struct ComScope(bool);

impl ComScope {
    fn init() -> Result<Self, String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self(true))
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self(false))
        } else {
            Err(format!("COM initialization failed: {hr:?}"))
        }
    }
}

impl Drop for ComScope {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

impl CoreAudioMicBackend {
    fn with_mic_volume<R>(
        f: impl FnOnce(&IAudioEndpointVolume) -> Result<R, String>,
    ) -> Result<R, String> {
        let _com = ComScope::init()?;
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
                .map_err(|e| format!("IMMDeviceEnumerator unavailable: {e}"))?;
        let device = unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eMultimedia) }
            .map_err(|e| format!("no default capture microphone: {e}"))?;
        let volume: IAudioEndpointVolume = unsafe { device.Activate(CLSCTX_ALL, None) }
            .map_err(|e| format!("IAudioEndpointVolume activation failed: {e}"))?;
        f(&volume)
    }
}

impl MicMuteBackend for CoreAudioMicBackend {
    fn is_muted(&self) -> Result<bool, String> {
        Self::with_mic_volume(|vol| {
            unsafe { vol.GetMute() }
                .map(|b| b.as_bool())
                .map_err(|e| format!("GetMute failed: {e}"))
        })
    }

    fn set_muted(&self, muted: bool) -> Result<bool, String> {
        Self::with_mic_volume(|vol| {
            unsafe { vol.SetMute(muted, null()) }.map_err(|e| format!("SetMute failed: {e}"))?;
            Ok(muted)
        })
    }
}

/// Deterministic in-memory microphone mute backend for unit tests (never touches host mic).
#[derive(Default)]
pub struct MockMicBackend {
    muted: AtomicBool,
    toggle_calls: std::sync::atomic::AtomicUsize,
}

impl MockMicBackend {
    pub fn new(initial_muted: bool) -> Self {
        Self {
            muted: AtomicBool::new(initial_muted),
            toggle_calls: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    pub fn call_count(&self) -> usize {
        self.toggle_calls.load(Ordering::Acquire)
    }
}

impl MicMuteBackend for MockMicBackend {
    fn is_muted(&self) -> Result<bool, String> {
        Ok(self.muted.load(Ordering::Acquire))
    }

    fn set_muted(&self, muted: bool) -> Result<bool, String> {
        self.toggle_calls.fetch_add(1, Ordering::AcqRel);
        self.muted.store(muted, Ordering::Release);
        Ok(muted)
    }
}

// ============================================================================
// Priority-Layered Dynamic Pill State Machine
// ============================================================================

/// Strictly ordered Dynamic Pill priority layers:
/// `PrivacyGuard` > `Recording` > `MeetingCountdown` > `ProgressRing` > `Media` > `Idle`.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum PillLayer {
    #[default]
    Idle = 0,
    Media = 1,
    ProgressRing = 2,
    MeetingCountdown = 3,
    Recording = 4,
    PrivacyGuard = 5,
}

/// Active screen/clip recording session displayed at layer `Recording`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingActivity {
    pub label: String,
    pub elapsed_secs: u64,
    pub fps: u32,
}

/// Imminent calendar meeting displayed at layer `MeetingCountdown` (typically T-5m).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeetingCountdown {
    pub id: String,
    pub title: String,
    pub starts_in_secs: u32,
    pub join_url: String,
}

/// Now-playing media state displayed at layer `Media`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MediaActivity {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub progress: f32,
}

/// Actionable button surfaced on the compact pill or expanded Nightfall HUD.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum PillButtonAction {
    ToggleMicMute,
    StopRecording,
    JoinMeeting { url: String },
    CancelActivity { id: String },
    TogglePlayPause,
    ExpandHud,
}

/// Concrete button descriptor for rendering & hit-testing on the pill / HUD.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PillActionChip {
    pub label: String,
    pub accent_argb: u32,
    pub action: PillButtonAction,
}

/// Secondary peripheral status dots shown unobtrusively on the pill edge.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PillPeripheralDots {
    pub camera_green: bool,
    pub mic_amber: bool,
    pub mic_muted_coral: bool,
    pub streamer_shield_violet: bool,
    pub caffeine_amber: bool,
}

/// Resolved presentation snapshot rendered by the Center Dynamic Pill & expandable HUD.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DynamicPillView {
    pub layer: PillLayer,
    pub title: String,
    pub subtitle: Option<String>,
    /// Circular Glacier progress ring value `0.0..=1.0`, if applicable.
    pub progress: Option<f32>,
    pub accent_argb: u32,
    pub primary_action: Option<PillActionChip>,
    pub secondary_action: Option<PillActionChip>,
    pub dots: PillPeripheralDots,
    pub queued_activity_count: usize,
    pub expanded: bool,
    pub throughput_sparkline: Vec<f32>,
}

/// Stored Live Activity entry with timestamp & optional TTL expiry.
#[derive(Clone, Debug)]
struct TrackedActivity {
    frame: LiveActivityFrame,
    updated_ms: u64,
    expires_at_ms: Option<u64>,
    throughput_samples: VecDeque<f32>,
}

/// Live IPC bridge wrapping `NamedPipeServer` (`\\.\pipe\GlintLiveActivity`) and optional
/// `PrivacyRegistryWatcher`.
pub struct LiveActivityService {
    pub bus: SuiteBus,
    pub hub: SuiteHub,
    pipe: Option<PipeHandle>,
    watcher: Option<PrivacyRegistryWatcher>,
}

impl LiveActivityService {
    /// Starts the real Win32 Named Pipe server (`\\.\pipe\GlintLiveActivity` by default)
    /// and the zero-polling `RegNotifyChangeKeyValue` hardware Mic/Cam privacy watcher.
    pub fn start(
        pipe_name: Option<&str>,
        bus: SuiteBus,
        hub: SuiteHub,
        watch_registry: bool,
    ) -> io::Result<Self> {
        let name = pipe_name.unwrap_or(DEFAULT_LIVE_ACTIVITY_PIPE);
        let pipe = NamedPipeServer::start(name, bus.clone(), hub.clone())?;
        let watcher = if watch_registry {
            PrivacyRegistryWatcher::start(bus.clone(), hub.clone()).ok()
        } else {
            None
        };
        Ok(Self {
            bus,
            hub,
            pipe: Some(pipe),
            watcher,
        })
    }

    pub fn pipe_name(&self) -> Option<&str> {
        self.pipe.as_ref().map(PipeHandle::pipe_name)
    }

    pub fn has_registry_watcher(&self) -> bool {
        self.watcher.is_some()
    }

    /// Client helper allowing CLI/webhooks to push a `LiveActivityFrame` over the named pipe.
    pub fn send_cli_frame(pipe_name: &str, frame: LiveActivityFrame) -> io::Result<String> {
        NamedPipeServer::send_request(pipe_name, &PipeMessage::SetActivity { frame })
    }

    /// Client helper allowing CLI/webhooks to clear a `LiveActivityFrame` by id.
    pub fn clear_cli_frame(pipe_name: &str, id: impl Into<String>) -> io::Result<String> {
        NamedPipeServer::send_request(pipe_name, &PipeMessage::ClearActivity { id: id.into() })
    }

    pub fn stop(mut self) {
        if let Some(w) = self.watcher.take() {
            w.stop();
        }
        if let Some(p) = self.pipe.take() {
            p.stop();
        }
    }
}

/// Stateful controller for Feature #6 Dynamic Pill Live Activities & Hardware Privacy Guard.
pub struct LiveActivityEngine {
    enabled: bool,
    expanded: bool,
    privacy: HardwarePrivacySnapshot,
    mic_muted: bool,
    recording: Option<RecordingActivity>,
    meeting: Option<MeetingCountdown>,
    activities: BTreeMap<String, TrackedActivity>,
    media: Option<MediaActivity>,
    streamer_shield_active: bool,
    caffeine_active: bool,
    mic_backend: Box<dyn MicMuteBackend>,
    last_joined_meeting_url: Option<String>,
}

impl Default for LiveActivityEngine {
    fn default() -> Self {
        #[cfg(test)]
        let backend: Box<dyn MicMuteBackend> = Box::new(MockMicBackend::new(false));
        #[cfg(not(test))]
        let backend: Box<dyn MicMuteBackend> = Box::new(CoreAudioMicBackend);
        Self::with_mic_backend(backend)
    }
}

impl LiveActivityEngine {
    pub fn new() -> Self {
        Self::with_mic_backend(Box::new(CoreAudioMicBackend))
    }

    pub fn with_mic_backend(mic_backend: Box<dyn MicMuteBackend>) -> Self {
        let mic_muted = mic_backend.is_muted().unwrap_or(false);
        Self {
            enabled: true,
            expanded: false,
            privacy: HardwarePrivacySnapshot::default(),
            mic_muted,
            recording: None,
            meeting: None,
            activities: BTreeMap::new(),
            media: None,
            streamer_shield_active: false,
            caffeine_active: false,
            mic_backend,
            last_joined_meeting_url: None,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.expanded = false;
            self.activities.clear();
            self.privacy = HardwarePrivacySnapshot::default();
            self.recording = None;
            self.meeting = None;
            self.media = None;
            self.last_joined_meeting_url = None;
            self.set_peripheral_flags(false, false);
        }
    }

    pub fn is_expanded(&self) -> bool {
        self.expanded
    }

    pub fn set_expanded(&mut self, expanded: bool) {
        self.expanded = self.enabled && expanded;
    }

    pub fn toggle_expanded(&mut self) -> bool {
        self.expanded = self.enabled && !self.expanded;
        self.expanded
    }

    pub fn set_privacy_snapshot(&mut self, snapshot: HardwarePrivacySnapshot) {
        self.privacy = snapshot;
    }

    pub fn privacy_snapshot(&self) -> &HardwarePrivacySnapshot {
        &self.privacy
    }

    /// Synchronously probes live Windows ConsentStore registry and updates state.
    pub fn refresh_privacy_live(&mut self) -> &HardwarePrivacySnapshot {
        self.privacy = probe_hardware_privacy();
        &self.privacy
    }

    pub fn is_mic_muted(&self) -> bool {
        self.mic_muted
    }

    /// Observe external mute changes without writing to the audio endpoint.
    pub fn refresh_mute(&mut self) -> Result<bool, String> {
        let muted = self.mic_backend.is_muted()?;
        let changed = self.mic_muted != muted;
        self.mic_muted = muted;
        Ok(changed)
    }

    /// Executes 1-click Hardware Mic Mute toggle through the wired `MicMuteBackend`.
    pub fn toggle_mic_mute(&mut self) -> Result<bool, String> {
        let next = self.mic_backend.toggle_mute()?;
        self.mic_muted = next;
        Ok(next)
    }

    pub fn set_mic_muted(&mut self, muted: bool) -> Result<bool, String> {
        let next = self.mic_backend.set_muted(muted)?;
        self.mic_muted = next;
        Ok(next)
    }

    pub fn set_recording(&mut self, recording: Option<RecordingActivity>) {
        self.recording = recording;
    }

    pub fn set_meeting_countdown(&mut self, meeting: Option<MeetingCountdown>) {
        self.meeting = meeting;
    }

    pub fn set_media(&mut self, media: Option<MediaActivity>) {
        self.media = media;
    }

    pub fn set_peripheral_flags(&mut self, streamer_shield: bool, caffeine: bool) {
        self.streamer_shield_active = streamer_shield;
        self.caffeine_active = caffeine;
    }

    pub fn last_joined_meeting_url(&self) -> Option<&str> {
        self.last_joined_meeting_url.as_deref()
    }

    /// Validates and records a 1-click `Join Call` meeting link launch request.
    pub fn join_meeting_url(&mut self, url: &str) -> Result<String, String> {
        let trimmed = url.trim();
        let allowed = trimmed.starts_with("https://")
            || trimmed.starts_with("http://")
            || trimmed.starts_with("zoommtg://")
            || trimmed.starts_with("msteams://");
        if !allowed || trimmed.len() > 2048 || trimmed.chars().any(char::is_control) {
            return Err("invalid meeting URL scheme or characters".into());
        }
        self.last_joined_meeting_url = Some(trimmed.to_owned());
        if self.meeting.as_ref().is_some_and(|m| m.join_url == trimmed) {
            self.meeting = None;
        }
        Ok(trimmed.to_owned())
    }

    /// Upserts a `LiveActivityFrame` (from `NamedPipeServer`, CLI, download tracker, or `SuiteAction`).
    pub fn push_activity(
        &mut self,
        frame: LiveActivityFrame,
        now_ms: u64,
    ) -> Option<LiveActivityFrame> {
        if !self.enabled {
            return None;
        }
        let clean = frame.sanitized();
        if clean.id.is_empty() || clean.title.is_empty() {
            return None;
        }
        let expires_at_ms = clean
            .expires_in_secs
            .map(|secs| now_ms.saturating_add(u64::from(secs).saturating_mul(1_000)));
        let sample = clean.progress.unwrap_or(0.5);

        if let Some(existing) = self.activities.get_mut(&clean.id) {
            let delta_sample = match (existing.frame.progress, clean.progress) {
                (Some(prev), Some(curr)) => ((curr - prev).max(0.0) * 10.0).clamp(0.05, 1.0),
                _ => sample,
            };
            existing.frame = clean.clone();
            existing.updated_ms = now_ms;
            existing.expires_at_ms = expires_at_ms;
            if existing.throughput_samples.len() >= MAX_THROUGHPUT_SAMPLES {
                existing.throughput_samples.pop_front();
            }
            existing.throughput_samples.push_back(delta_sample);
        } else {
            let mut spark = VecDeque::with_capacity(MAX_THROUGHPUT_SAMPLES);
            spark.push_back(sample.clamp(0.05, 1.0));
            self.activities.insert(
                clean.id.clone(),
                TrackedActivity {
                    frame: clean.clone(),
                    updated_ms: now_ms,
                    expires_at_ms,
                    throughput_samples: spark,
                },
            );
        }
        Some(clean)
    }

    /// Appends a live normalized throughput point (`0.0..=1.0`) for an active transfer sparkline.
    pub fn push_throughput_sample(&mut self, id: &str, normalized_rate: f32) -> bool {
        let Some(entry) = self.activities.get_mut(id) else {
            return false;
        };
        if !normalized_rate.is_finite() {
            return false;
        }
        if entry.throughput_samples.len() >= MAX_THROUGHPUT_SAMPLES {
            entry.throughput_samples.pop_front();
        }
        entry
            .throughput_samples
            .push_back(normalized_rate.clamp(0.0, 1.0));
        true
    }

    pub fn clear_activity(&mut self, id: &str) -> bool {
        self.activities.remove(id).is_some()
    }

    pub(crate) fn clear_external(&mut self) {
        self.activities.retain(|id, _| !id.starts_with("ipc:"));
    }

    pub fn activity_count(&self) -> usize {
        self.activities.len()
    }

    /// Removes expired Live Activities based on `expires_in_secs`. Returns removed IDs.
    pub fn prune_expired(&mut self, now_ms: u64) -> Vec<String> {
        let expired: Vec<String> = self
            .activities
            .iter()
            .filter_map(|(id, item)| {
                item.expires_at_ms
                    .filter(|&exp| now_ms >= exp)
                    .map(|_| id.clone())
            })
            .collect();
        for id in &expired {
            self.activities.remove(id);
        }
        expired
    }

    /// Ingests queued `SuiteEvent` messages drained from `SuiteBus` (including `NamedPipeServer` frames).
    pub fn ingest_events(&mut self, events: &[SuiteEvent], now_ms: u64) -> usize {
        if !self.enabled {
            return 0;
        }
        let mut applied = 0usize;
        for ev in events {
            match ev {
                SuiteEvent::LiveActivity(frame) => {
                    // The pipe owns a separate namespace. A client cannot
                    // replace or dismiss an internal power/eye-care reminder.
                    let mut external = frame.clone();
                    external.id = format!("ipc:{}", frame.id);
                    if self.push_activity(external, now_ms).is_some() {
                        applied += 1;
                    }
                }
                SuiteEvent::LiveActivityCleared(id) => {
                    if self.clear_activity(&format!("ipc:{id}")) {
                        applied += 1;
                    }
                }
                SuiteEvent::PrivacyStateChanged {
                    mic_active,
                    cam_active,
                    app_name,
                } => {
                    let app = app_name.clone().unwrap_or_else(|| "App".to_owned());
                    self.privacy.mic_active = *mic_active;
                    self.privacy.cam_active = *cam_active;
                    if *mic_active {
                        self.privacy.mic_apps = vec![ActiveSensorApp {
                            sensor: SensorKind::Microphone,
                            raw_key: app.clone(),
                            display_name: app.clone(),
                            started_filetime: now_ms.max(1),
                            is_non_packaged: true,
                        }];
                    } else {
                        self.privacy.mic_apps.clear();
                    }
                    if *cam_active {
                        self.privacy.cam_apps = vec![ActiveSensorApp {
                            sensor: SensorKind::Webcam,
                            raw_key: app.clone(),
                            display_name: app,
                            started_filetime: now_ms.max(1),
                            is_non_packaged: true,
                        }];
                    } else {
                        self.privacy.cam_apps.clear();
                    }
                    applied += 1;
                }
                _ => {}
            }
        }
        applied
    }

    /// Highest-priority external/CLI LiveActivity currently tracked.
    fn top_activity(&self) -> Option<&TrackedActivity> {
        self.activities.values().max_by(|a, b| {
            a.frame
                .priority
                .cmp(&b.frame.priority)
                .then_with(|| a.updated_ms.cmp(&b.updated_ms))
                .then_with(|| b.frame.id.cmp(&a.frame.id))
        })
    }

    /// Computes the active priority-layered presentation for the Center Dynamic Pill.
    ///
    /// Strict precedence:
    /// `PrivacyGuard` > `Recording` > `MeetingCountdown` > `ProgressRing` > `Media` > `Idle`.
    pub fn current_view(&self) -> DynamicPillView {
        let dots = PillPeripheralDots {
            camera_green: self.privacy.cam_active,
            mic_amber: self.privacy.mic_active && !self.mic_muted,
            mic_muted_coral: self.privacy.mic_active && self.mic_muted,
            streamer_shield_violet: self.streamer_shield_active,
            caffeine_amber: self.caffeine_active,
        };

        if !self.enabled {
            return DynamicPillView {
                layer: PillLayer::Idle,
                title: String::new(),
                subtitle: None,
                progress: None,
                accent_argb: ACCENT_GLACIER_BLUE,
                primary_action: None,
                secondary_action: None,
                dots: PillPeripheralDots::default(),
                queued_activity_count: 0,
                expanded: false,
                throughput_sparkline: Vec::new(),
            };
        }

        // Layer 5: Hardware Mic/Cam Privacy Guard
        if self.privacy.any_active() {
            let accent = if self.privacy.mic_active && self.mic_muted {
                ACCENT_MUTE_CORAL
            } else if self.privacy.cam_active {
                ACCENT_CAMERA_GREEN
            } else {
                ACCENT_MIC_AMBER
            };
            let mute_chip = if self.privacy.mic_active {
                Some(PillActionChip {
                    label: if self.mic_muted {
                        "Unmute Mic".into()
                    } else {
                        "Mute Mic".into()
                    },
                    accent_argb: ACCENT_MUTE_CORAL,
                    action: PillButtonAction::ToggleMicMute,
                })
            } else {
                None
            };
            let subtitle = Some(format!(
                "Camera: {} · Mic: {}",
                if self.privacy.cam_active {
                    "Live"
                } else {
                    "Off"
                },
                if !self.privacy.mic_active {
                    "Off"
                } else if self.mic_muted {
                    "Muted"
                } else {
                    "Live"
                }
            ));
            return DynamicPillView {
                layer: PillLayer::PrivacyGuard,
                title: self.privacy.format_headline(self.mic_muted),
                subtitle,
                progress: None,
                accent_argb: accent,
                primary_action: mute_chip,
                secondary_action: None,
                dots,
                queued_activity_count: self.activities.len(),
                expanded: self.expanded,
                throughput_sparkline: Vec::new(),
            };
        }

        // Layer 4: Active Screen/Clip Recording
        if let Some(rec) = &self.recording {
            let mins = rec.elapsed_secs / 60;
            let secs = rec.elapsed_secs % 60;
            return DynamicPillView {
                layer: PillLayer::Recording,
                title: format!("{} · {:02}:{:02}", rec.label, mins, secs),
                subtitle: Some(format!("{} fps capture active", rec.fps.max(1))),
                progress: None,
                accent_argb: ACCENT_RECORDING_RED,
                primary_action: Some(PillActionChip {
                    label: "Stop".into(),
                    accent_argb: ACCENT_RECORDING_RED,
                    action: PillButtonAction::StopRecording,
                }),
                secondary_action: None,
                dots,
                queued_activity_count: self.activities.len(),
                expanded: self.expanded,
                throughput_sparkline: Vec::new(),
            };
        }

        // Layer 3: Imminent Meeting Countdown
        if let Some(meeting) = &self.meeting {
            let mins = meeting.starts_in_secs.div_ceil(60).max(1);
            return DynamicPillView {
                layer: PillLayer::MeetingCountdown,
                title: format!("{} in {}m", meeting.title, mins),
                subtitle: Some("Upcoming calendar meeting".into()),
                progress: Some((1.0 - (meeting.starts_in_secs as f32 / 300.0)).clamp(0.0, 1.0)),
                accent_argb: ACCENT_GLACIER_BLUE,
                primary_action: Some(PillActionChip {
                    label: "Join Call".into(),
                    accent_argb: ACCENT_GLACIER_BLUE,
                    action: PillButtonAction::JoinMeeting {
                        url: meeting.join_url.clone(),
                    },
                }),
                secondary_action: None,
                dots,
                queued_activity_count: self.activities.len(),
                expanded: self.expanded,
                throughput_sparkline: Vec::new(),
            };
        }

        // Layer 2: Progress Ring Activities (CI builds, Downloads, File Transfers, CLI IPC)
        if let Some(top) = self.top_activity() {
            let f = &top.frame;
            let title = match f.progress {
                Some(p) => format!("{} · {}%", f.title, (p * 100.0).round() as u32),
                None => f.title.clone(),
            };
            return DynamicPillView {
                layer: PillLayer::ProgressRing,
                title,
                subtitle: f.subtitle.clone(),
                progress: f.progress,
                accent_argb: f.accent_argb.unwrap_or(ACCENT_GLACIER_BLUE),
                primary_action: Some(PillActionChip {
                    label: "Dismiss".into(),
                    accent_argb: ACCENT_GLACIER_BLUE,
                    action: PillButtonAction::CancelActivity { id: f.id.clone() },
                }),
                secondary_action: None,
                dots,
                queued_activity_count: self.activities.len(),
                expanded: self.expanded,
                throughput_sparkline: top.throughput_samples.iter().copied().collect(),
            };
        }

        // Layer 1: Media Now Playing
        if let Some(media) = &self.media {
            return DynamicPillView {
                layer: PillLayer::Media,
                title: media.title.clone(),
                subtitle: (!media.artist.is_empty()).then(|| media.artist.clone()),
                progress: Some(media.progress.clamp(0.0, 1.0)),
                accent_argb: ACCENT_GLACIER_BLUE,
                primary_action: Some(PillActionChip {
                    label: if media.playing { "Pause" } else { "Play" }.into(),
                    accent_argb: ACCENT_GLACIER_BLUE,
                    action: PillButtonAction::TogglePlayPause,
                }),
                secondary_action: None,
                dots,
                queued_activity_count: 0,
                expanded: self.expanded,
                throughput_sparkline: Vec::new(),
            };
        }

        // Layer 0: Idle
        DynamicPillView {
            layer: PillLayer::Idle,
            title: "Glint".into(),
            subtitle: None,
            progress: None,
            accent_argb: ACCENT_GLACIER_BLUE,
            primary_action: None,
            secondary_action: None,
            dots,
            queued_activity_count: 0,
            expanded: false,
            throughput_sparkline: Vec::new(),
        }
    }
}

// ============================================================================
// Expandable Nightfall Live HUD Responsive Layout
// ============================================================================

/// Computed geometry for both the compact Center Dynamic Pill and its expandable Nightfall HUD.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DynamicPillHudLayout {
    pub compact_pill: Box2,
    pub expanded_panel: Box2,
    pub header_rect: Box2,
    pub indicator_rect: Box2,
    pub sparkline_rect: Box2,
    pub action_bar_rect: Box2,
    pub panel_radius: f32,
}

impl DynamicPillHudLayout {
    /// Computes zero-overlap Nightfall layout metrics anchored cleanly above the dock center.
    pub fn compute(
        metrics: &ResponsiveMetrics,
        tokens: &ThemeTokens,
        view: &DynamicPillView,
    ) -> Self {
        let dock = metrics.dock_band();
        let pill_w = metrics.dock_center_pill_w.min(dock.w);
        let pill_h = metrics.dock_pill_height.min(dock.h);
        let pill_x = ((metrics.viewport_w - pill_w) * 0.5).clamp(
            metrics.safe_margin_x,
            metrics.viewport_w - metrics.safe_margin_x - pill_w,
        );
        let pill_y = dock.y + (dock.h - pill_h) * 0.5;
        let compact_pill = b(pill_x.round(), pill_y.round(), pill_w, pill_h);

        let ideal_w = match view.layer {
            PillLayer::PrivacyGuard | PillLayer::ProgressRing => 392.0,
            PillLayer::MeetingCountdown | PillLayer::Recording => 376.0,
            PillLayer::Media | PillLayer::Idle => 352.0,
        };
        let ideal_h =
            if !view.throughput_sparkline.is_empty() || view.layer == PillLayer::ProgressRing {
                176.0
            } else {
                142.0
            };

        let expanded_panel =
            metrics.dock_anchored_panel(ideal_w, ideal_h, compact_pill.x + compact_pill.w * 0.5);
        let pad = 14.0_f32.min(expanded_panel.w * 0.06);
        let inner_w = (expanded_panel.w - 2.0 * pad).max(40.0);
        let inner_h = (expanded_panel.h - 2.0 * pad).max(40.0);

        let indicator_sz = 36.0_f32.min(inner_h * 0.35);
        let header_h = indicator_sz.max(32.0);
        let action_h = 34.0_f32.min(inner_h * 0.30);
        let gap = 8.0_f32.min((inner_h - header_h - action_h).max(0.0) * 0.25);

        let indicator_rect = b(
            expanded_panel.x + pad,
            expanded_panel.y + pad,
            indicator_sz,
            indicator_sz,
        );
        let header_x = indicator_rect.x + indicator_rect.w + 10.0;
        let header_rect = b(
            header_x,
            expanded_panel.y + pad,
            (expanded_panel.x + expanded_panel.w - pad - header_x).max(24.0),
            header_h,
        );
        let action_y = expanded_panel.y + expanded_panel.h - pad - action_h;
        let action_bar_rect = b(expanded_panel.x + pad, action_y, inner_w, action_h);

        let spark_y = expanded_panel.y + pad + header_h + gap;
        let spark_h = (action_y - gap - spark_y).max(0.0);
        let sparkline_rect = b(expanded_panel.x + pad, spark_y, inner_w, spark_h);

        Self {
            compact_pill,
            expanded_panel,
            header_rect,
            indicator_rect,
            sparkline_rect,
            action_bar_rect,
            panel_radius: tokens.scaled_radius(24.0),
        }
    }
}

pub(crate) fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme_studio::MaterialFamily;

    #[test]
    fn live_registry_privacy_probe_and_consent_app_parser_succeed() {
        // Real read-only probe against HKCU CapabilityAccessManager (must never panic).
        let snap = probe_hardware_privacy();
        assert_eq!(snap.mic_active, !snap.mic_apps.is_empty());
        assert_eq!(snap.cam_active, !snap.cam_apps.is_empty());

        // Active usage semantics: start > 0 && stop == 0.
        assert!(is_active_consent_usage(133_500_000_000_000_000, 0));
        assert!(!is_active_consent_usage(0, 0));
        assert!(!is_active_consent_usage(
            133_500_000_000_000_000,
            133_500_000_000_000_100
        ));

        assert_eq!(
            parse_consent_app_name(r"C:#Users#dev#AppData#Roaming#Zoom#bin#Zoom.exe", true),
            "Zoom"
        );
        assert_eq!(
            parse_consent_app_name(r"C:#Program Files#obs-studio#bin#64bit#obs64.exe", true),
            "OBS Studio"
        );
        assert_eq!(
            parse_consent_app_name("Microsoft.WindowsCamera_8wekyb3d8bbwe", false),
            "Camera"
        );
    }

    #[test]
    fn priority_layered_pill_strictly_orders_all_six_layers() {
        let mut engine = LiveActivityEngine::with_mic_backend(Box::new(MockMicBackend::new(false)));

        // Layer 0: Idle
        assert_eq!(engine.current_view().layer, PillLayer::Idle);

        // Layer 1: Media
        engine.set_media(Some(MediaActivity {
            title: "Nightfall Drift".into(),
            artist: "Glint Synth".into(),
            playing: true,
            progress: 0.42,
        }));
        assert_eq!(engine.current_view().layer, PillLayer::Media);

        // Layer 2: ProgressRing overrides Media
        engine.push_activity(
            LiveActivityFrame {
                id: "ci-42".into(),
                title: "Build #42".into(),
                subtitle: Some("cargo release".into()),
                progress: Some(0.84),
                accent_argb: None,
                priority: 80,
                expires_in_secs: Some(120),
            },
            1_000,
        );
        let v = engine.current_view();
        assert_eq!(v.layer, PillLayer::ProgressRing);
        assert!(v.title.contains("84%"));

        // Layer 3: MeetingCountdown overrides ProgressRing
        engine.set_meeting_countdown(Some(MeetingCountdown {
            id: "mtg-1".into(),
            title: "Design Review".into(),
            starts_in_secs: 180,
            join_url: "https://meet.google.com/abc-defg-hij".into(),
        }));
        let v = engine.current_view();
        assert_eq!(v.layer, PillLayer::MeetingCountdown);
        assert!(v.title.contains("Design Review in 3m"));

        // Layer 4: Recording overrides MeetingCountdown
        engine.set_recording(Some(RecordingActivity {
            label: "Region Clip".into(),
            elapsed_secs: 75,
            fps: 60,
        }));
        assert_eq!(engine.current_view().layer, PillLayer::Recording);

        // Layer 5: PrivacyGuard overrides Recording (highest priority)
        engine.set_privacy_snapshot(HardwarePrivacySnapshot {
            mic_active: true,
            cam_active: true,
            mic_apps: vec![ActiveSensorApp {
                sensor: SensorKind::Microphone,
                raw_key: "zoom".into(),
                display_name: "Zoom".into(),
                started_filetime: 100,
                is_non_packaged: true,
            }],
            cam_apps: vec![ActiveSensorApp {
                sensor: SensorKind::Webcam,
                raw_key: "zoom".into(),
                display_name: "Zoom".into(),
                started_filetime: 100,
                is_non_packaged: true,
            }],
        });
        let v = engine.current_view();
        assert_eq!(v.layer, PillLayer::PrivacyGuard);
        assert_eq!(v.title, "Zoom · Camera & Mic Active");
        assert!(v.dots.camera_green && v.dots.mic_amber && !v.dots.mic_muted_coral);

        // 1-click Mic Mute toggle updates state and chip label cleanly.
        assert_eq!(engine.toggle_mic_mute(), Ok(true));
        let v = engine.current_view();
        assert!(v.title.contains("Mic Muted"));
        assert!(v.dots.mic_muted_coral);
        assert_eq!(v.primary_action.unwrap().label, "Unmute Mic");

        // Unwind layers back down to verify clean fallback at every step.
        engine.set_privacy_snapshot(HardwarePrivacySnapshot::default());
        assert_eq!(engine.current_view().layer, PillLayer::Recording);

        engine.set_recording(None);
        assert_eq!(engine.current_view().layer, PillLayer::MeetingCountdown);

        assert!(engine
            .join_meeting_url("https://meet.google.com/abc-defg-hij")
            .is_ok());
        assert_eq!(engine.current_view().layer, PillLayer::ProgressRing);

        // Expiry removes activity and falls back to Media.
        let pruned = engine.prune_expired(125_000);
        assert_eq!(pruned, vec!["ci-42".to_owned()]);
        assert_eq!(engine.current_view().layer, PillLayer::Media);
    }

    #[test]
    fn external_clear_cannot_dismiss_local_reminders_and_disable_clears_state() {
        let mut engine = LiveActivityEngine::default();
        engine.push_activity(
            LiveActivityFrame {
                id: "power-schedule".into(),
                title: "Sleep timer".into(),
                subtitle: None,
                progress: None,
                priority: 65,
                accent_argb: None,
                expires_in_secs: Some(60),
            },
            100,
        );
        engine.ingest_events(
            &[SuiteEvent::LiveActivityCleared("power-schedule".into())],
            200,
        );
        assert_eq!(engine.current_view().title, "Sleep timer");
        engine.ingest_events(
            &[SuiteEvent::PrivacyStateChanged {
                mic_active: true,
                cam_active: false,
                app_name: None,
            }],
            300,
        );
        assert_eq!(engine.current_view().layer, PillLayer::PrivacyGuard);
        engine.set_enabled(false);
        assert_eq!(engine.current_view().dots, PillPeripheralDots::default());
        engine.set_enabled(true);
        assert_eq!(engine.current_view().layer, PillLayer::Idle);
    }

    #[test]
    fn named_pipe_ipc_feeds_live_activity_engine_and_watcher_stops_cleanly() {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let pipe_name = format!(
            r"\\.\pipe\GlintLiveActivityTest_{}_{:016x}",
            std::process::id(),
            u64::from_le_bytes(nonce)
        );
        let bus = SuiteBus::new();
        let hub = SuiteHub::new();
        let service = LiveActivityService::start(Some(&pipe_name), bus.clone(), hub.clone(), true)
            .expect("start LiveActivityService");
        assert!(service.has_registry_watcher());

        let frame = LiveActivityFrame {
            id: "dl-iso".into(),
            title: "Ubuntu 24.04 ISO".into(),
            subtitle: Some("84 MB/s · 14s left".into()),
            progress: Some(0.62),
            accent_argb: Some(ACCENT_GLACIER_BLUE),
            priority: 75,
            expires_in_secs: Some(60),
        };
        let reply = LiveActivityService::send_cli_frame(&pipe_name, frame).unwrap();
        assert!(reply.contains("\"ok\":true"));

        let mut engine = LiveActivityEngine::with_mic_backend(Box::new(MockMicBackend::new(false)));
        let events = bus.drain_events();
        assert!(engine.ingest_events(&events, 5_000) >= 1);
        let view = engine.current_view();
        assert_eq!(view.layer, PillLayer::ProgressRing);
        assert!(view.title.contains("62%"));

        let cleared = LiveActivityService::clear_cli_frame(&pipe_name, "dl-iso").unwrap();
        assert!(cleared.contains("\"removed\":true"));
        engine.ingest_events(&bus.drain_events(), 6_000);
        assert_eq!(engine.current_view().layer, PillLayer::Idle);

        service.stop();
    }

    #[test]
    fn expandable_nightfall_hud_layout_fits_all_nine_resolutions() {
        let tokens = MaterialFamily::NightfallObsidian.default_tokens();
        let mut engine = LiveActivityEngine::with_mic_backend(Box::new(MockMicBackend::new(false)));
        engine.push_activity(
            LiveActivityFrame {
                id: "build".into(),
                title: "Glint Release".into(),
                subtitle: Some("Linking binary".into()),
                progress: Some(0.84),
                accent_argb: None,
                priority: 90,
                expires_in_secs: None,
            },
            1_000,
        );
        engine.push_throughput_sample("build", 0.72);
        engine.set_expanded(true);
        let view = engine.current_view();

        let profiles = [
            (1280, 720, 96),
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
            let layout = DynamicPillHudLayout::compute(&m, &tokens, &view);
            assert!(
                m.is_non_overlapping(layout.expanded_panel),
                "HUD overlapped dock or clipped at {w}x{h}@{dpi}: {:?}",
                layout.expanded_panel
            );
            assert!(layout.header_rect.w > 0.0 && layout.action_bar_rect.w > 0.0);
        }
    }
}
