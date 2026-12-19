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
    collections::BTreeMap,
    io,
    os::windows::io::AsRawHandle,
    sync::{
        atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering},
        mpsc, Arc, Mutex, RwLock,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows::{
    core::HSTRING,
    Win32::{
        Foundation::{
            CloseHandle, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, HWND, INVALID_HANDLE_VALUE,
            LPARAM, WPARAM,
        },
        Security::{
            AddAccessAllowedAce, GetTokenInformation, InitializeAcl, InitializeSecurityDescriptor,
            SetSecurityDescriptorDacl, TokenUser, ACL_REVISION, PSECURITY_DESCRIPTOR,
            SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, TOKEN_QUERY, TOKEN_USER,
        },
        Storage::FileSystem::{
            CreateFileW, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_FIRST_PIPE_INSTANCE,
            FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_NONE, OPEN_EXISTING,
            PIPE_ACCESS_DUPLEX, SECURITY_ANONYMOUS, SECURITY_SQOS_PRESENT,
        },
        System::{
            Pipes::{
                ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PeekNamedPipe,
                WaitNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
                PIPE_WAIT,
            },
            SystemServices::SECURITY_DESCRIPTOR_REVISION,
            Threading::{GetCurrentProcess, OpenProcessToken},
            IO::CancelSynchronousIo,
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
const MAX_EXTERNAL_ACTIVITIES: usize = 8;
const PIPE_CLIENT_TIMEOUT: Duration = Duration::from_secs(2);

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
    queued_activities: AtomicU64,
    target_hwnd: AtomicIsize,
    wake_msg: AtomicU64,
    tx: mpsc::Sender<QueuedEvent>,
    rx: Mutex<mpsc::Receiver<QueuedEvent>>,
}

struct QueuedEvent {
    event: SuiteEvent,
    // Only external frames have a hub lifetime. Native worker messages
    // remain valid without an IPC listener or an entry in its snapshot.
    pipe_hub: Option<SuiteHub>,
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
                queued_activities: AtomicU64::new(0),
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
        self.enqueue(event, None);
    }

    fn enqueue(&self, event: SuiteEvent, pipe_hub: Option<SuiteHub>) {
        if pipe_hub.is_some() {
            self.inner.queued_activities.fetch_add(1, Ordering::Relaxed);
        }
        let implied = event.implied_dirty();
        let _ = self.inner.tx.send(QueuedEvent { event, pipe_hub });
        if !implied.is_empty() {
            self.inner.dirty.fetch_or(implied.bits(), Ordering::SeqCst);
        }
        self.wake_ui();
    }

    /// Trusted, in-process actions only. The pipe protocol never publishes these.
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
        for _ in 0..MAX_DRAIN_BATCH {
            match rx.try_recv() {
                Ok(QueuedEvent { event, pipe_hub }) => {
                    if let Some(hub) = pipe_hub {
                        self.inner.queued_activities.fetch_sub(1, Ordering::Relaxed);
                        if matches!(&event, SuiteEvent::LiveActivity(frame) if !hub.is_current(frame))
                        {
                            continue;
                        }
                    }
                    out.push(event);
                }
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
#[serde(default)]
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
    state: Arc<RwLock<HubState>>,
}

#[derive(Default)]
struct HubState {
    snapshot: HubSnapshot,
    deadlines: BTreeMap<String, Instant>,
}

impl HubState {
    fn prune(&mut self) {
        let now = Instant::now();
        self.deadlines.retain(|_, deadline| *deadline > now);
        self.snapshot
            .activities
            .retain(|frame| self.deadlines.contains_key(&frame.id));
    }
}

impl SuiteHub {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn snapshot(&self) -> HubSnapshot {
        self.state
            .write()
            .map(|mut g| {
                g.prune();
                g.snapshot.clone()
            })
            .unwrap_or_default()
    }

    pub fn clear_activities(&self) {
        if let Ok(mut state) = self.state.write() {
            state.snapshot.activities.clear();
            state.deadlines.clear();
        }
    }

    fn is_current(&self, frame: &LiveActivityFrame) -> bool {
        self.state.read().is_ok_and(|state| {
            state
                .deadlines
                .get(&frame.id)
                .is_some_and(|end| *end > Instant::now())
                && state.snapshot.activities.contains(frame)
        })
    }

    pub fn upsert_activity(&self, frame: LiveActivityFrame) -> Option<LiveActivityFrame> {
        let clean = frame.sanitized();
        if clean.id.is_empty() || clean.title.is_empty() {
            return None;
        }
        {
            let mut state = self.state.write().ok()?;
            state.prune();
            if state.deadlines.len() >= MAX_EXTERNAL_ACTIVITIES
                && !state.deadlines.contains_key(&clean.id)
            {
                return None;
            }
            state.deadlines.insert(
                clean.id.clone(),
                Instant::now()
                    + Duration::from_secs(u64::from(clean.expires_in_secs.unwrap_or(300))),
            );
            let guard = &mut state.snapshot;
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
        if let Ok(mut state) = self.state.write() {
            state.deadlines.remove(id);
            let guard = &mut state.snapshot;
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
        if let Ok(mut state) = self.state.write() {
            let guard = &mut state.snapshot;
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
        if let Ok(mut state) = self.state.write() {
            let guard = &mut state.snapshot;
            guard.yielding_gpu = yielding_gpu;
            guard.suspend_polls = suspend_polls;
            guard.held_notifications = held_notifications;
            guard.updated_epoch_ms = now_epoch_ms();
        }
    }

    pub fn set_active_theme_and_profile(&self, theme_id: String, profile: String) {
        if let Ok(mut state) = self.state.write() {
            let guard = &mut state.snapshot;
            guard.active_theme_id = theme_id;
            guard.active_profile = profile;
            guard.updated_epoch_ms = now_epoch_ms();
        }
    }
}

/// JSON-line IPC messages accepted by `NamedPipeServer`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum PipeMessage {
    SetActivity {
        frame: LiveActivityFrame,
    },
    ClearActivity {
        id: String,
    },
    // Older clients may still serialize this variant. Never decode an action
    // (including custom commands or settings changes) from an external peer.
    #[serde(skip_deserializing)]
    TriggerAction {
        action: SuiteAction,
    },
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
        if let Some(handle) = self.join.take() {
            // Cover both a blocked accept and shutdown racing the next accept.
            // Connected clients also have a bounded read/ack deadline.
            let start = Instant::now();
            while !handle.is_finished() {
                let _ = unsafe { CancelSynchronousIo(HANDLE(handle.as_raw_handle())) };
                if start.elapsed() >= PIPE_CLIENT_TIMEOUT {
                    // Never hang the shell on an uncancellable OS request. The
                    // stopped worker owns its pipe and will close it on return.
                    return;
                }
                handle.thread().unpark();
                thread::sleep(Duration::from_millis(1));
            }
            let _ = handle.join();
        }
    }
}

impl Drop for PipeHandle {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

/// Local, current-user-only Win32 activity feed.
pub struct NamedPipeServer;

impl NamedPipeServer {
    pub fn start(pipe_name: &str, bus: SuiteBus, hub: SuiteHub) -> io::Result<PipeHandle> {
        validate_pipe_name(pipe_name)?;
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
        validate_pipe_name(pipe_name)?;
        let mut payload = serde_json::to_string(msg)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        payload.push('\n');
        if payload.len() > MAX_PIPE_FRAME_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "activity message is too large",
            ));
        }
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
                    FILE_ATTRIBUTE_NORMAL | SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS,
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
            }
            if written as usize != payload.len() {
                return Err(io::Error::new(io::ErrorKind::WriteZero, "short pipe write"));
            }
            read_line(handle, &AtomicBool::new(false))
        })();

        let _ = unsafe { CloseHandle(handle) };
        result
    }
}

fn validate_pipe_name(name: &str) -> io::Result<()> {
    if name
        .strip_prefix(r"\\.\pipe\")
        .is_none_or(|s| s.is_empty() || s.contains(['\\', '/', '\0']))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a local pipe name",
        ));
    }
    Ok(())
}

// The default named pipe ACL can grant other users read access. Use the process
// token's user SID as the sole grantee and refuse pre-existing server instances.
fn create_activity_pipe(name: &HSTRING) -> io::Result<HANDLE> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).map_err(io::Error::other)?;
        // TOKEN_USER plus a maximum Win32 SID, aligned for TOKEN_USER.
        let mut info = [0usize; 32];
        let mut used = 0;
        let result = GetTokenInformation(
            token,
            TokenUser,
            Some(info.as_mut_ptr().cast()),
            size_of_val(&info) as u32,
            &mut used,
        );
        let _ = CloseHandle(token);
        result.map_err(io::Error::other)?;
        let user = &*info.as_ptr().cast::<TOKEN_USER>();
        let mut storage = [0u32; 32];
        let acl = storage.as_mut_ptr().cast();
        InitializeAcl(acl, size_of_val(&storage) as u32, ACL_REVISION).map_err(io::Error::other)?;
        AddAccessAllowedAce(
            acl,
            ACL_REVISION,
            FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0,
            user.User.Sid,
        )
        .map_err(io::Error::other)?;
        let mut descriptor = SECURITY_DESCRIPTOR::default();
        let sd = PSECURITY_DESCRIPTOR((&raw mut descriptor).cast());
        InitializeSecurityDescriptor(sd, SECURITY_DESCRIPTOR_REVISION).map_err(io::Error::other)?;
        SetSecurityDescriptorDacl(sd, true, Some(acl), false).map_err(io::Error::other)?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            ..Default::default()
        };
        let pipe = CreateNamedPipeW(
            name,
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            MAX_PIPE_FRAME_BYTES as u32,
            MAX_PIPE_FRAME_BYTES as u32,
            0,
            Some(&attributes),
        );
        if pipe == INVALID_HANDLE_VALUE || pipe.is_invalid() {
            return Err(io::Error::last_os_error());
        }
        Ok(pipe)
    }
}

fn available(pipe: HANDLE) -> io::Result<usize> {
    let mut count = 0;
    unsafe { PeekNamedPipe(pipe, None, 0, None, Some(&mut count), None) }
        .map_err(io::Error::other)?;
    Ok(count as usize)
}

// Never block on a client that connects and then stops sending bytes. A single
// request may arrive fragmented, and must end in a newline within the byte cap.
fn read_line(pipe: HANDLE, stop: &AtomicBool) -> io::Result<String> {
    let start = Instant::now();
    let mut bytes = [0u8; MAX_PIPE_FRAME_BYTES];
    let mut len = 0;
    while !stop.load(Ordering::Acquire) && start.elapsed() < PIPE_CLIENT_TIMEOUT {
        let count = available(pipe)?;
        if count == 0 {
            thread::park_timeout(Duration::from_millis(2));
            continue;
        }
        if count > bytes.len() - len {
            break;
        }
        let mut read = 0;
        unsafe {
            ReadFile(
                pipe,
                Some(&mut bytes[len..len + count]),
                Some(&mut read),
                None,
            )
        }
        .map_err(io::Error::other)?;
        len += read as usize;
        if bytes[..len].ends_with(b"\n") {
            return std::str::from_utf8(&bytes[..len])
                .map(|s| s.trim().to_owned())
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e));
        }
        if len == bytes.len() || read == 0 {
            break;
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "incomplete or oversized pipe frame",
    ))
}

fn serve_pipe_loop(
    pipe_name: &str,
    stop: &AtomicBool,
    bus: &SuiteBus,
    hub: &SuiteHub,
    ready_tx: mpsc::SyncSender<io::Result<()>>,
) {
    let wide = HSTRING::from(pipe_name);
    let pipe = match create_activity_pipe(&wide) {
        Ok(pipe) => pipe,
        Err(error) => {
            let _ = ready_tx.send(Err(error));
            return;
        }
    };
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
            handle_pipe_client(pipe, bus, hub, stop);
        }
        let _ = unsafe { DisconnectNamedPipe(pipe) };
    }
    let _ = unsafe { CloseHandle(pipe) };
}

fn process_activity_request(line: &str, bus: &SuiteBus, hub: &SuiteHub) -> String {
    let invalid = || r#"{"ok":false,"error":"invalid activity request"}"#.to_owned();
    let valid_id = |id: &str| {
        !id.is_empty()
            && id.len() <= 48
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    if bus.inner.queued_activities.load(Ordering::Relaxed) >= MAX_DRAIN_BATCH as u64 {
        return r#"{"ok":false,"error":"busy"}"#.into();
    }
    match parse_pipe_message(line) {
        Ok(PipeMessage::SetActivity { mut frame }) if valid_id(&frame.id) => {
            // External frames rank below reminders and cannot persist forever.
            frame.priority = frame.priority.min(60);
            frame.expires_in_secs = Some(frame.expires_in_secs.unwrap_or(300).clamp(1, 3600));
            let unsafe_text = |s: &str| {
                s.chars().any(|c| {
                    c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                })
            };
            if unsafe_text(&frame.title) || frame.subtitle.as_deref().is_some_and(unsafe_text) {
                return invalid();
            }
            if let Some(clean) = hub.upsert_activity(frame) {
                bus.enqueue(SuiteEvent::LiveActivity(clean), Some(hub.clone()));
                r#"{"ok":true}"#.to_owned()
            } else {
                invalid()
            }
        }
        Ok(PipeMessage::ClearActivity { id }) if valid_id(&id) => {
            let removed = hub.remove_activity(&id);
            if removed {
                bus.enqueue(SuiteEvent::LiveActivityCleared(id), Some(hub.clone()));
            }
            format!(r#"{{"ok":true,"removed":{removed}}}"#)
        }
        Ok(PipeMessage::QuerySnapshot) => {
            // Never return local privacy, foreground app, profile or yield data.
            serde_json::json!({"activities":hub.snapshot().activities}).to_string()
        }
        _ => invalid(),
    }
}

fn handle_pipe_client(pipe: HANDLE, bus: &SuiteBus, hub: &SuiteHub, stop: &AtomicBool) {
    let Ok(line) = read_line(pipe, stop) else {
        return;
    };
    if stop.load(Ordering::Acquire) {
        return;
    }
    let mut response = process_activity_request(&line, bus, hub);
    response.push('\n');
    if response.len() > MAX_PIPE_FRAME_BYTES {
        return;
    }
    let mut written = 0u32;
    if unsafe { WriteFile(pipe, Some(response.as_bytes()), Some(&mut written), None) }.is_err() {
        return;
    }
    // DisconnectNamedPipe discards unread bytes. Give the peer time to consume
    // its reply and close, without an unbounded FlushFileBuffers on the server.
    let start = Instant::now();
    while !stop.load(Ordering::Acquire)
        && start.elapsed() < PIPE_CLIENT_TIMEOUT
        && available(pipe).is_ok()
    {
        thread::park_timeout(Duration::from_millis(2));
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
    fn pipe_rejects_all_actions_and_hides_private_state() {
        let bus = SuiteBus::new();
        let hub = SuiteHub::new();
        hub.set_privacy_state(true, true, Some("private-call".into()));
        for action in [
            SuiteAction::ToggleMicMute,
            SuiteAction::TriggerPowerAction {
                action: crate::suite::PowerAction::Shutdown,
            },
            SuiteAction::SetFeatureEnabled {
                feature: FeatureId::F02ClipboardVault,
                enabled: true,
            },
        ] {
            let line = serde_json::to_string(&PipeMessage::TriggerAction { action }).unwrap();
            assert!(parse_pipe_message(&line).is_err());
            assert!(process_activity_request(&line, &bus, &hub).contains("\"ok\":false"));
        }
        assert!(bus.drain_events().is_empty());
        assert_eq!(
            process_activity_request(r#"{"op":"query_snapshot"}"#, &bus, &hub),
            r#"{"activities":[]}"#
        );
        assert!(validate_pipe_name(r"\\server\pipe\Glint").is_err());
    }

    #[test]
    fn external_frames_have_bounded_priority_lifetime_and_capacity() {
        let bus = SuiteBus::new();
        let hub = SuiteHub::new();
        for i in 0..=MAX_EXTERNAL_ACTIVITIES {
            let line = serde_json::json!({"op":"set_activity","frame":{
                "id":format!("build-{i}"), "title":"Building", "priority":255, "expires_in_secs":99999
            }}).to_string();
            let ok = process_activity_request(&line, &bus, &hub).contains("\"ok\":true");
            assert_eq!(ok, i < MAX_EXTERNAL_ACTIVITIES);
        }
        let snapshot = hub.snapshot();
        assert_eq!(snapshot.activities.len(), MAX_EXTERNAL_ACTIVITIES);
        assert!(snapshot
            .activities
            .iter()
            .all(|f| f.priority == 60 && f.expires_in_secs == Some(3600)));
        let bad = r#"{"op":"set_activity","frame":{"id":"ipc:local","title":"Invalid"}}"#;
        assert!(process_activity_request(bad, &bus, &hub).contains("\"ok\":false"));
        // Stale pipe entries disappear on stop. A native worker can still
        // publish the same payload after the pipe has stopped.
        let local = SuiteEvent::LiveActivity(snapshot.activities[0].clone());
        bus.publish(local.clone());
        hub.clear_activities();
        assert_eq!(bus.drain_events(), vec![local]);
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
