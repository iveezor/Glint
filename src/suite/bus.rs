#![allow(dead_code)] // Wave 0 foundational API consumed across Wave 1–3 suite modules.
//! Coalesced Lock-Free Event Bus + Shared State Hub + Native Win32 Named-Pipe IPC.
//!
//! Background native workers (MFT indexer, WASAPI audio meters, DDC/CI display controller,
//! Clipboard OCR worker, GATT battery poller, Gaming Auto-Yield monitor) push updates into
//! `SuiteBus` without ever blocking the STA UI thread. Invalidation flags coalesce atomically
//! into at most one pending `WM_APP` wake message per paint turn.

use crate::suite::{FeatureId, SuiteAction};
use serde::{Deserialize, Serialize};
use std::{
    io,
    sync::{
        atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering},
        mpsc, Arc, Mutex, RwLock,
    },
    thread::{self, JoinHandle},
    time::{SystemTime, UNIX_EPOCH},
};
use windows::{
    core::HSTRING,
    Win32::{
        Foundation::{
            CloseHandle, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, HWND, INVALID_HANDLE_VALUE,
            LPARAM, WPARAM,
        },
        Storage::FileSystem::{
            CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL,
            FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_NONE, OPEN_EXISTING,
            PIPE_ACCESS_DUPLEX,
        },
        System::Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, WaitNamedPipeW,
            PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
        },
        UI::WindowsAndMessaging::{PostMessageW, WM_APP},
    },
};

/// Dedicated `WM_APP` wake message for coalesced SuiteBus notifications (above `WM_APP + 1..=12`).
pub const SUITE_WAKE_MSG: u32 = WM_APP + 20;
/// Default Win32 named pipe for Feature #6 Live Activities CLI/webhook integration.
pub const DEFAULT_LIVE_ACTIVITY_PIPE: &str = r"\\.\pipe\GlintLiveActivity";
/// Default Win32 named pipe for unified Suite IPC & state queries.
pub const DEFAULT_SUITE_HUB_PIPE: &str = r"\\.\pipe\GlintSuiteHub";

const MAX_PIPE_FRAME_BYTES: usize = 16 * 1024;
const MAX_DRAIN_BATCH: usize = 256;

/// Lock-free bitmask of UI surfaces that require repainting/refreshing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct DirtyFlags(pub u64);

impl DirtyFlags {
    pub const NONE: Self = Self(0);
    pub const DOCK: Self = Self(1 << 0);
    pub const THEME: Self = Self(1 << 1);
    pub const CENTER_PILL: Self = Self(1 << 2);
    pub const NOTIFICATIONS: Self = Self(1 << 3);
    pub const COMMAND_PALETTE: Self = Self(1 << 4);
    pub const CLIPBOARD: Self = Self(1 << 5);
    pub const AUDIO: Self = Self(1 << 6);
    pub const DISPLAYS: Self = Self(1 << 7);
    pub const WIDGETS: Self = Self(1 << 8);
    pub const TRAY_BATTERIES: Self = Self(1 << 9);
    pub const EXPOSE: Self = Self(1 << 10);
    pub const ACTIVITY_PRO: Self = Self(1 << 11);
    pub const POCKET: Self = Self(1 << 12);
    pub const NETWORK_VPN: Self = Self(1 << 13);
    pub const GAMING_YIELD: Self = Self(1 << 14);
    pub const PRIVACY_GUARD: Self = Self(1 << 15);
    pub const SUITE_CONFIG: Self = Self(1 << 16);
    pub const ALL: Self = Self((1 << 17) - 1);

    pub const fn bits(self) -> u64 {
        self.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl std::ops::BitOr for DirtyFlags {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for DirtyFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

/// Priority-ordered activity frame projected into the Center Dynamic Pill (#6, #23, #33).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LiveActivityFrame {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    /// Normalized progress `0.0..=1.0`, or `None` for indeterminate/status pill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent_argb: Option<u32>,
    #[serde(default = "default_priority")]
    pub priority: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in_secs: Option<u32>,
}

fn default_priority() -> u8 {
    50
}

impl LiveActivityFrame {
    pub fn sanitized(mut self) -> Self {
        self.id = self.id.trim().chars().take(64).collect();
        self.title = self.title.trim().chars().take(120).collect();
        self.subtitle = self
            .subtitle
            .map(|s| s.trim().chars().take(160).collect::<String>())
            .filter(|s| !s.is_empty());
        self.progress = self
            .progress
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 1.0));
        self
    }
}

/// Typed events routed from background native worker pools or IPC into the UI loop.
#[derive(Clone, Debug, PartialEq)]
pub enum SuiteEvent {
    Dirty(DirtyFlags),
    Action(SuiteAction),
    ThemeChanged {
        theme_id: String,
        revision: u64,
    },
    YieldStateChanged {
        yielding: bool,
        reason: String,
        held_notifications: u32,
    },
    LiveActivity(LiveActivityFrame),
    LiveActivityCleared(String),
    PrivacyStateChanged {
        mic_active: bool,
        cam_active: bool,
        app_name: Option<String>,
    },
    NotificationHeld {
        app: String,
        title: String,
    },
    ConfigChanged,
    WorkerStatus {
        feature: FeatureId,
        healthy: bool,
        detail: String,
    },
}

impl SuiteEvent {
    pub fn implied_dirty(&self) -> DirtyFlags {
        match self {
            Self::Dirty(flags) => *flags,
            Self::Action(_) => DirtyFlags::DOCK,
            Self::ThemeChanged { .. } => DirtyFlags::THEME | DirtyFlags::DOCK | DirtyFlags::WIDGETS,
            Self::YieldStateChanged { .. } => {
                DirtyFlags::GAMING_YIELD
                    | DirtyFlags::DOCK
                    | DirtyFlags::WIDGETS
                    | DirtyFlags::CENTER_PILL
            }
            Self::LiveActivity(_) | Self::LiveActivityCleared(_) => DirtyFlags::CENTER_PILL,
            Self::PrivacyStateChanged { .. } => DirtyFlags::PRIVACY_GUARD | DirtyFlags::CENTER_PILL,
            Self::NotificationHeld { .. } => DirtyFlags::NOTIFICATIONS | DirtyFlags::CENTER_PILL,
            Self::ConfigChanged => DirtyFlags::SUITE_CONFIG | DirtyFlags::DOCK,
            Self::WorkerStatus { .. } => DirtyFlags::NONE,
        }
    }
}

struct BusInner {
    dirty: AtomicU64,
    wake_pending: AtomicBool,
    target_hwnd: AtomicIsize,
    wake_msg: AtomicU64,
    tx: mpsc::Sender<SuiteEvent>,
    rx: Mutex<mpsc::Receiver<SuiteEvent>>,
}

/// Clonable, thread-safe coalesced event bus bridging all background workers to the UI thread.
#[derive(Clone)]
pub struct SuiteBus {
    inner: Arc<BusInner>,
}

impl Default for SuiteBus {
    fn default() -> Self {
        Self::new()
    }
}

impl SuiteBus {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            inner: Arc::new(BusInner {
                dirty: AtomicU64::new(0),
                wake_pending: AtomicBool::new(false),
                target_hwnd: AtomicIsize::new(0),
                wake_msg: AtomicU64::new(u64::from(SUITE_WAKE_MSG)),
                tx,
                rx: Mutex::new(rx),
            }),
        }
    }

    /// Binds a Win32 UI `HWND` so coalesced wakes post `msg` (typically `SUITE_WAKE_MSG`).
    pub fn bind_hwnd(&self, hwnd: HWND, msg: u32) {
        self.inner.wake_msg.store(u64::from(msg), Ordering::Release);
        self.inner
            .target_hwnd
            .store(hwnd.0 as isize, Ordering::Release);
    }

    pub fn unbind_hwnd(&self) {
        self.inner.target_hwnd.store(0, Ordering::Release);
    }

    /// Lock-free invalidation signal; coalesces concurrent bursts into a single UI wake.
    pub fn mark_dirty(&self, flags: DirtyFlags) {
        if flags.is_empty() {
            return;
        }
        self.inner.dirty.fetch_or(flags.bits(), Ordering::SeqCst);
        self.wake_ui();
    }

    /// Atomically claims all pending dirty flags and rearms the coalesced UI wake gate.
    pub fn take_dirty(&self) -> DirtyFlags {
        // Rearm wake gate before swapping dirty bits so no concurrent worker wake is lost.
        self.inner.wake_pending.store(false, Ordering::SeqCst);
        DirtyFlags(self.inner.dirty.swap(0, Ordering::SeqCst))
    }

    pub fn peek_dirty(&self) -> DirtyFlags {
        DirtyFlags(self.inner.dirty.load(Ordering::Acquire))
    }

    pub fn is_wake_pending(&self) -> bool {
        self.inner.wake_pending.load(Ordering::Acquire)
    }

    /// Publishes a typed event, marks implied surfaces dirty, and posts a coalesced wake.
    pub fn publish(&self, event: SuiteEvent) {
        let implied = event.implied_dirty();
        let _ = self.inner.tx.send(event);
        if !implied.is_empty() {
            self.inner.dirty.fetch_or(implied.bits(), Ordering::SeqCst);
        }
        self.wake_ui();
    }

    /// Convenience helper for any UI surface or IPC client to dispatch a unified `SuiteAction`.
    pub fn dispatch(&self, action: SuiteAction) {
        self.publish(SuiteEvent::Action(action));
    }

    /// Non-blocking drain called on the UI thread (bounded to avoid starving frame paint).
    pub fn drain_events(&self) -> Vec<SuiteEvent> {
        self.inner.wake_pending.store(false, Ordering::SeqCst);
        let Ok(rx) = self.inner.rx.lock() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        while out.len() < MAX_DRAIN_BATCH {
            match rx.try_recv() {
                Ok(ev) => out.push(ev),
                Err(_) => break,
            }
        }
        out
    }

    fn wake_ui(&self) {
        if self.inner.wake_pending.swap(true, Ordering::SeqCst) {
            return;
        }
        let raw = self.inner.target_hwnd.load(Ordering::Acquire);
        if raw != 0 {
            let hwnd = HWND(raw as *mut core::ffi::c_void);
            let msg = self.inner.wake_msg.load(Ordering::Acquire) as u32;
            unsafe {
                let _ = PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// Read-mostly shared state snapshot exposed across Glint surfaces and IPC clients.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HubSnapshot {
    pub activities: Vec<LiveActivityFrame>,
    pub mic_active: bool,
    pub cam_active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub privacy_app: Option<String>,
    pub yielding_gpu: bool,
    pub suspend_polls: bool,
    pub held_notifications: u32,
    pub active_theme_id: String,
    pub active_profile: String,
    pub updated_epoch_ms: u64,
}

/// Thread-safe shared state hub paired with `SuiteBus`.
#[derive(Clone, Default)]
pub struct SuiteHub {
    state: Arc<RwLock<HubSnapshot>>,
}

impl SuiteHub {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn snapshot(&self) -> HubSnapshot {
        self.state.read().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn upsert_activity(&self, frame: LiveActivityFrame) -> Option<LiveActivityFrame> {
        let clean = frame.sanitized();
        if clean.id.is_empty() || clean.title.is_empty() {
            return None;
        }
        if let Ok(mut guard) = self.state.write() {
            if let Some(existing) = guard.activities.iter_mut().find(|a| a.id == clean.id) {
                *existing = clean.clone();
            } else {
                guard.activities.push(clean.clone());
            }
            guard
                .activities
                .sort_by(|a, b| b.priority.cmp(&a.priority).then_with(|| a.id.cmp(&b.id)));
            guard.updated_epoch_ms = now_epoch_ms();
        }
        Some(clean)
    }

    pub fn remove_activity(&self, id: &str) -> bool {
        if let Ok(mut guard) = self.state.write() {
            let before = guard.activities.len();
            guard.activities.retain(|a| a.id != id);
            let removed = guard.activities.len() != before;
            if removed {
                guard.updated_epoch_ms = now_epoch_ms();
            }
            return removed;
        }
        false
    }

    pub fn set_privacy_state(&self, mic_active: bool, cam_active: bool, app_name: Option<String>) {
        if let Ok(mut guard) = self.state.write() {
            guard.mic_active = mic_active;
            guard.cam_active = cam_active;
            guard.privacy_app = app_name;
            guard.updated_epoch_ms = now_epoch_ms();
        }
    }

    pub fn set_yield_state(
        &self,
        yielding_gpu: bool,
        suspend_polls: bool,
        held_notifications: u32,
    ) {
        if let Ok(mut guard) = self.state.write() {
            guard.yielding_gpu = yielding_gpu;
            guard.suspend_polls = suspend_polls;
            guard.held_notifications = held_notifications;
            guard.updated_epoch_ms = now_epoch_ms();
        }
    }

    pub fn set_active_theme_and_profile(&self, theme_id: String, profile: String) {
        if let Ok(mut guard) = self.state.write() {
            guard.active_theme_id = theme_id;
            guard.active_profile = profile;
            guard.updated_epoch_ms = now_epoch_ms();
        }
    }
}

/// JSON-line IPC messages accepted by `NamedPipeServer`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum PipeMessage {
    SetActivity { frame: LiveActivityFrame },
    ClearActivity { id: String },
    TriggerAction { action: SuiteAction },
    QuerySnapshot,
}

pub fn parse_pipe_message(line: &str) -> Result<PipeMessage, String> {
    if line.len() > MAX_PIPE_FRAME_BYTES {
        return Err("pipe message exceeds maximum frame size".into());
    }
    serde_json::from_str::<PipeMessage>(line.trim()).map_err(|e| e.to_string())
}

/// Handle to a running background Win32 named-pipe server; cleanly stops on `stop()` or `Drop`.
pub struct PipeHandle {
    pipe_name: String,
    stop_flag: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl PipeHandle {
    pub fn pipe_name(&self) -> &str {
        &self.pipe_name
    }

    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        if self.stop_flag.swap(true, Ordering::SeqCst) {
            return;
        }
        // Wake a blocked ConnectNamedPipe call with a brief self-connect.
        let wide = HSTRING::from(self.pipe_name.as_str());
        if let Ok(h) = unsafe {
            CreateFileW(
                &wide,
                FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        } {
            let _ = unsafe { CloseHandle(h) };
        }
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for PipeHandle {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

/// Native Win32 named-pipe server feeding Live Activities & CLI actions into `SuiteBus` + `SuiteHub`.
pub struct NamedPipeServer;

impl NamedPipeServer {
    pub fn start(pipe_name: &str, bus: SuiteBus, hub: SuiteHub) -> io::Result<PipeHandle> {
        let name = pipe_name.to_owned();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop_flag);
        let thread_name = name.clone();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<io::Result<()>>(1);
        let join = thread::Builder::new()
            .name("glint-pipe-hub".into())
            .spawn(move || serve_pipe_loop(&thread_name, &thread_stop, &bus, &hub, ready_tx))?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(PipeHandle {
                pipe_name: name,
                stop_flag,
                join: Some(join),
            }),
            Ok(Err(e)) => {
                let _ = join.join();
                Err(e)
            }
            Err(_) => {
                let _ = join.join();
                Err(io::Error::other("pipe server exited before becoming ready"))
            }
        }
    }

    /// Client helper that sends one `PipeMessage` JSON frame and returns the response line.
    pub fn send_request(pipe_name: &str, msg: &PipeMessage) -> io::Result<String> {
        let mut payload = serde_json::to_string(msg)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        payload.push('\n');
        let wide = HSTRING::from(pipe_name);
        let mut last_err = None;
        let mut handle_opt = None;
        for _ in 0..8 {
            match unsafe {
                CreateFileW(
                    &wide,
                    FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            } {
                Ok(h) => {
                    handle_opt = Some(h);
                    break;
                }
                Err(e) if e.code() == ERROR_PIPE_BUSY.to_hresult() => {
                    let _ = unsafe { WaitNamedPipeW(&wide, 250) };
                    last_err = Some(e);
                }
                Err(e) => {
                    last_err = Some(e);
                    break;
                }
            }
        }
        let handle = handle_opt.ok_or_else(|| {
            io::Error::other(
                last_err
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "pipe connect failed".into()),
            )
        })?;

        let result = (|| -> io::Result<String> {
            let mut written = 0u32;
            unsafe {
                WriteFile(handle, Some(payload.as_bytes()), Some(&mut written), None)
                    .map_err(|e| io::Error::other(e.to_string()))?;
                let _ = FlushFileBuffers(handle);
            }
            let mut buf = vec![0u8; MAX_PIPE_FRAME_BYTES];
            let mut read = 0u32;
            let _ = unsafe { ReadFile(handle, Some(&mut buf), Some(&mut read), None) };
            Ok(String::from_utf8_lossy(&buf[..read as usize])
                .trim()
                .to_owned())
        })();

        let _ = unsafe { CloseHandle(handle) };
        result
    }
}

fn serve_pipe_loop(
    pipe_name: &str,
    stop: &AtomicBool,
    bus: &SuiteBus,
    hub: &SuiteHub,
    ready_tx: mpsc::SyncSender<io::Result<()>>,
) {
    let wide = HSTRING::from(pipe_name);
    let pipe: HANDLE = unsafe {
        CreateNamedPipeW(
            &wide,
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            PIPE_UNLIMITED_INSTANCES,
            MAX_PIPE_FRAME_BYTES as u32,
            MAX_PIPE_FRAME_BYTES as u32,
            0,
            None,
        )
    };
    if pipe == INVALID_HANDLE_VALUE || pipe.is_invalid() {
        let _ = ready_tx.send(Err(io::Error::last_os_error()));
        return;
    }
    let _ = ready_tx.send(Ok(()));

    // Reuse the same kernel pipe instance across sequential requests so the pipe name
    // never disappears between clients (avoiding ERROR_FILE_NOT_FOUND races).
    while !stop.load(Ordering::Acquire) {
        let res = unsafe { ConnectNamedPipe(pipe, None) };
        let connected = res.is_ok()
            || res
                .err()
                .is_some_and(|e| e.code() == ERROR_PIPE_CONNECTED.to_hresult());
        if stop.load(Ordering::Acquire) {
            let _ = unsafe { DisconnectNamedPipe(pipe) };
            break;
        }
        if connected {
            handle_pipe_client(pipe, bus, hub);
        }
        let _ = unsafe { DisconnectNamedPipe(pipe) };
    }
    let _ = unsafe { CloseHandle(pipe) };
}

fn handle_pipe_client(pipe: HANDLE, bus: &SuiteBus, hub: &SuiteHub) {
    let mut buf = vec![0u8; MAX_PIPE_FRAME_BYTES];
    let mut read = 0u32;
    if unsafe { ReadFile(pipe, Some(&mut buf), Some(&mut read), None) }.is_err() || read == 0 {
        return;
    }
    let text = String::from_utf8_lossy(&buf[..read as usize]);
    let line = text.lines().next().unwrap_or("");
    let response = match parse_pipe_message(line) {
        Ok(PipeMessage::SetActivity { frame }) => {
            if let Some(clean) = hub.upsert_activity(frame) {
                bus.publish(SuiteEvent::LiveActivity(clean));
                r#"{"ok":true}"#.to_owned()
            } else {
                r#"{"ok":false,"error":"empty activity id or title"}"#.to_owned()
            }
        }
        Ok(PipeMessage::ClearActivity { id }) => {
            let removed = hub.remove_activity(&id);
            if removed {
                bus.publish(SuiteEvent::LiveActivityCleared(id));
            }
            format!(r#"{{"ok":true,"removed":{removed}}}"#)
        }
        Ok(PipeMessage::TriggerAction { action }) => {
            bus.dispatch(action);
            r#"{"ok":true}"#.to_owned()
        }
        Ok(PipeMessage::QuerySnapshot) => {
            serde_json::to_string(&hub.snapshot()).unwrap_or_else(|_| "{}".into())
        }
        Err(err) => serde_json::json!({ "ok": false, "error": err }).to_string(),
    };
    let mut out = response.into_bytes();
    out.push(b'\n');
    let mut written = 0u32;
    let _ = unsafe { WriteFile(pipe, Some(&out), Some(&mut written), None) };
    let _ = unsafe { FlushFileBuffers(pipe) };
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesced_dirty_flags_and_event_drain() {
        let bus = SuiteBus::new();
        assert!(bus.peek_dirty().is_empty());

        bus.mark_dirty(DirtyFlags::AUDIO);
        bus.mark_dirty(DirtyFlags::DISPLAYS);
        bus.mark_dirty(DirtyFlags::AUDIO);
        assert!(bus.is_wake_pending());

        let claimed = bus.take_dirty();
        assert!(claimed.contains(DirtyFlags::AUDIO));
        assert!(claimed.contains(DirtyFlags::DISPLAYS));
        assert!(!claimed.contains(DirtyFlags::CLIPBOARD));
        assert!(!bus.is_wake_pending());
        assert!(bus.take_dirty().is_empty());

        bus.dispatch(SuiteAction::ToggleMicMute);
        bus.publish(SuiteEvent::PrivacyStateChanged {
            mic_active: true,
            cam_active: false,
            app_name: Some("zoom.exe".into()),
        });
        let events = bus.drain_events();
        assert_eq!(events.len(), 2);
        let dirty = bus.take_dirty();
        assert!(dirty.contains(DirtyFlags::PRIVACY_GUARD));
        assert!(dirty.contains(DirtyFlags::CENTER_PILL));
    }

    #[test]
    fn named_pipe_hub_round_trip_live_activity_and_snapshot() {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let pipe_name = format!(
            r"\\.\pipe\GlintTestHub_{}_{:016x}",
            std::process::id(),
            u64::from_le_bytes(nonce)
        );
        let bus = SuiteBus::new();
        let hub = SuiteHub::new();
        let handle = NamedPipeServer::start(&pipe_name, bus.clone(), hub.clone()).unwrap();

        // Give the listener thread a brief moment to create the pipe instance.
        let frame = LiveActivityFrame {
            id: "ci-build-42".into(),
            title: "Cargo Release Build".into(),
            subtitle: Some("Compiling glint v1.0".into()),
            progress: Some(0.84),
            accent_argb: Some(0xffa7ccff),
            priority: 80,
            expires_in_secs: Some(300),
        };
        let mut reply = Err(io::Error::other("not attempted"));
        for _ in 0..20 {
            reply = NamedPipeServer::send_request(
                &pipe_name,
                &PipeMessage::SetActivity {
                    frame: frame.clone(),
                },
            );
            if reply.is_ok() {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(15));
        }
        assert!(reply.unwrap().contains("\"ok\":true"));

        let snap_raw =
            NamedPipeServer::send_request(&pipe_name, &PipeMessage::QuerySnapshot).unwrap();
        let snap: HubSnapshot = serde_json::from_str(&snap_raw).unwrap();
        assert_eq!(snap.activities.len(), 1);
        assert_eq!(snap.activities[0].id, "ci-build-42");

        let events = bus.drain_events();
        assert!(events.iter().any(|e| matches!(
            e,
            SuiteEvent::LiveActivity(f) if f.id == "ci-build-42"
        )));

        let clear = NamedPipeServer::send_request(
            &pipe_name,
            &PipeMessage::ClearActivity {
                id: "ci-build-42".into(),
            },
        )
        .unwrap();
        assert!(clear.contains("\"removed\":true"));
        assert!(hub.snapshot().activities.is_empty());

        handle.stop();
    }
}
