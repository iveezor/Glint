//! A bounded, in-memory queue of new Windows toasts. No history file, no scraping
//! other windows, and no removal or modification of Notification Center items.
use crate::{
    paint::Picture,
    shell::{self, Update},
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        atomic::Ordering,
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    time::{Duration, Instant},
};
use windows::{
    core::*,
    Foundation::{Size, TypedEventHandler},
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::{SystemInformation::GetSystemTimeAsFileTime, WinRT::*},
        UI::{
            Shell::{SHQueryUserNotificationState, QUNS_ACCEPTS_NOTIFICATIONS},
            WindowsAndMessaging::PostMessageW,
        },
    },
    UI::Notifications::{
        KnownNotificationBindings,
        Management::{
            UserNotificationListener as Listener,
            UserNotificationListenerAccessStatus as Permission,
        },
        NotificationKinds, ToastNotificationManager, ToastNotificationMode, UserNotification,
    },
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    Checking,
    Ready,
    Ask,
    Blocked,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Stamp(pub u32, pub i64);
pub const CAPACITY: usize = 32;
pub struct Notice {
    pub id: Option<Stamp>,
    pub app: String,
    pub title: String,
    pub body: String,
    pub logo: Picture,
}
impl Notice {
    pub fn timer(focus: bool) -> Self {
        Self {
            id: None,
            app: if focus { "Focus" } else { "Timer" }.into(),
            title: if focus {
                "Session complete"
            } else {
                "Time’s up"
            }
            .into(),
            body: if focus {
                "25 minutes elapsed"
            } else {
                "5 minutes elapsed"
            }
            .into(),
            logo: Picture::default(),
        }
    }
    fn from_toast(n: &UserNotification, id: Stamp) -> Result<Self> {
        let info = n.AppInfo()?;
        let display = info.DisplayInfo()?;
        let app = clean(&display.DisplayName()?.to_string_lossy(), 64);
        let visual = n.Notification()?.Visual()?;
        let binding = visual
            .GetBinding(&KnownNotificationBindings::ToastGeneric()?)
            .or_else(|_| visual.Bindings()?.GetAt(0))?;
        let mut lines = binding
            .GetTextElements()?
            .into_iter()
            .filter_map(|line| line.Text().ok())
            .map(|h| clean(&h.to_string_lossy(), 200))
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case(&app));
        let title = lines.next().unwrap_or_else(|| "New notification".into());
        let body = lines.next().unwrap_or_default();
        let mut logo = display
            .GetLogo(Size {
                Width: 64.,
                Height: 64.,
            })
            .and_then(|logo| unsafe { shell::read_art(&logo.cast()?) })
            .map(|pic| pic.icon_ready(64))
            .unwrap_or_default();
        if logo.w == 0 {
            if let Ok(aumid) = info.AppUserModelId() {
                let key = aumid.to_string_lossy();
                if !key.is_empty()
                    && !key.contains("..")
                    && !key.contains('/')
                    && !key.contains('\\')
                    && !key.contains("://")
                {
                    // Only ask the local AppsFolder namespace for the registered
                    // identity. Never use paths or URLs from notification text.
                    logo = shell::path_icon(&format!(r"shell:AppsFolder\{key}"));
                }
            }
        }
        Ok(Self {
            id: Some(id),
            app: if app.is_empty() {
                "Notifications".into()
            } else {
                app
            },
            title,
            body,
            logo,
        })
    }
}
fn clean(text: &str, limit: usize) -> String {
    if limit == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(text.len().min(limit));
    let mut count = 0;
    let mut pending_space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            if count > 0 {
                pending_space = true;
            }
            continue;
        }
        if c.is_control()
            || matches!(
                c,
                '\u{202a}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{200e}'
                    | '\u{200f}'
                    | '\u{061c}'
                    | '\u{200b}'
                    | '\u{feff}'
            )
        {
            continue;
        }
        if pending_space {
            if count + 1 >= limit {
                break;
            }
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        if count >= limit {
            break;
        }
        out.push(c);
        count += 1;
    }
    out
}
fn now_ticks() -> i64 {
    let t = unsafe { GetSystemTimeAsFileTime() };
    ((t.dwHighDateTime as i64) << 32) | t.dwLowDateTime as i64
}
pub fn accepting() -> bool {
    !shell::HIDDEN.load(Ordering::Relaxed)
        && unsafe {
            SHQueryUserNotificationState().is_ok_and(|state| state == QUNS_ACCEPTS_NOTIFICATIONS)
        }
        // Shell availability alone misses Do not disturb on recent Windows.
        // Fall back to Shell on versions without the newer mode property.
        && ToastNotificationManager::GetDefault()
            .and_then(|manager| manager.NotificationMode())
            .unwrap_or(ToastNotificationMode::Unrestricted) == ToastNotificationMode::Unrestricted
}
// The first snapshot is a baseline, not a backlog. Track stamps rather than text:
// Windows can reuse an ID when an app replaces its own toast.
#[derive(Default)]
struct Feed {
    seen: Option<HashSet<Stamp>>,
    issued: HashMap<Stamp, Instant>,
    // Retain only stamps, never message content, across shell regrouping.
    recent: VecDeque<Stamp>,
}
#[derive(Debug, PartialEq)]
enum Delta {
    Show(Stamp),
    Withdraw(Stamp),
}
impl Feed {
    fn compare(&mut self, snapshot: HashSet<Stamp>, now: i64, allow: bool) -> Vec<Delta> {
        let prev = self.seen.replace(snapshot);
        // Remember recent baseline stamps as well. Windows can regroup a
        // toast a moment after Focus ends or the listener reconnects.
        let allow = allow && prev.is_some();
        let last = prev.unwrap_or_default();
        let fresh = self.seen.as_ref().unwrap();
        let mut changes = Vec::new();
        let cutoff = Duration::from_secs(90);
        self.issued.retain(|_, at| at.elapsed() < cutoff);
        let mut arrivals: Vec<_> = fresh
            .difference(&last)
            .filter(|key| (-600_000_000..=1_200_000_000).contains(&now.saturating_sub(key.1)))
            .filter(|key| !self.recent.contains(key))
            .copied()
            .collect();
        arrivals.sort_unstable_by_key(|id| (id.1, id.0));
        for id in arrivals {
            if self.recent.len() == 2 * CAPACITY {
                self.recent.pop_front();
            }
            self.recent.push_back(id);
            if allow && changes.len() < CAPACITY {
                self.issued.insert(id, Instant::now());
                while self.issued.len() > CAPACITY {
                    let Some(oldest) = self
                        .issued
                        .iter()
                        .min_by_key(|(_, at)| **at)
                        .map(|(k, _)| *k)
                    else {
                        break;
                    };
                    self.issued.remove(&oldest);
                }
                changes.push(Delta::Show(id));
            }
        }
        // This signal only prompts a privacy check in the UI. A shell
        // withdrawal never acknowledges Glint's copy of an unread message.
        self.issued.retain(|id, _| {
            let keep = allow && fresh.contains(id);
            if !keep {
                changes.push(Delta::Withdraw(*id));
            }
            keep
        });
        changes
    }
    fn scan(&mut self, l: &Listener) -> Result<Vec<Update>> {
        let list = l.GetNotificationsAsync(NotificationKinds::Toast)?.join()?;
        // Use the actual snapshot, since the OS may already have removed or
        // replaced a notification by the time a second lookup would run.
        let mut items = HashMap::with_capacity(list.Size()? as usize);
        for n in list {
            if let (Ok(id), Ok(t)) = (n.Id(), n.CreationTime()) {
                items.insert(Stamp(id, t.UniversalTime), n);
            }
        }
        let keys = items.keys().copied().collect();
        Ok(self
            .compare(keys, now_ticks(), accepting())
            .into_iter()
            .filter_map(|change| match change {
                Delta::Show(id) => items
                    .remove(&id)
                    .and_then(|n| Notice::from_toast(&n, id).ok())
                    .map(Update::Toast),
                Delta::Withdraw(id) => Some(Update::Withdraw(id)),
            })
            .collect())
    }
}
#[derive(Clone, Copy)]
enum Command {
    Enabled(bool),
    Focused(bool),
    Refresh,
    Lost,
    Stop,
}
// Certain unpackaged programs can read permitted toasts but cannot register
// NotificationChanged. Listen only for *future* toast-delivery and withdrawal
// signals from Windows on those machines. Never render an event or inspect its
// payload. UserNotificationListener remains the sole source of notifications.
use windows::Win32::System::EventLog::*;
static HINT: std::sync::Mutex<Option<Sender<Command>>> = std::sync::Mutex::new(None);
struct Hint(EVT_HANDLE);
unsafe extern "system" fn hint(
    action: EVT_SUBSCRIBE_NOTIFY_ACTION,
    _: *const core::ffi::c_void,
    _: EVT_HANDLE,
) -> u32 {
    if let Ok(slot) = HINT.lock() {
        if let Some(sender) = slot.as_ref() {
            let _ = sender.send(if action == EvtSubscribeActionDeliver {
                Command::Refresh
            } else {
                Command::Lost
            });
        }
    }
    0
}
impl Hint {
    fn connect(sender: &Sender<Command>) -> Option<Self> {
        let channel = w!("Microsoft-Windows-PushNotification-Platform/Operational");
        let filter=w!("*[System[(EventID=3012 or EventID=3050 or EventID=3051 or EventID=3052 or EventID=3054 or EventID=3055 or EventID=3153)]]");
        {
            let mut slot = HINT.lock().ok()?;
            if slot.is_some() {
                return None;
            }
            *slot = Some(sender.clone());
        }
        let handle = unsafe {
            EvtSubscribe(
                None,
                None,
                channel,
                filter,
                None,
                None,
                Some(hint),
                EvtSubscribeToFutureEvents.0,
            )
        };
        match handle {
            Ok(handle) => Some(Self(handle)),
            Err(_) => {
                if let Ok(mut slot) = HINT.lock() {
                    *slot = None;
                }
                None
            }
        }
    }
}
impl Drop for Hint {
    fn drop(&mut self) {
        // Release HINT before EvtClose waits for any in-flight callback.
        if let Ok(mut slot) = HINT.lock() {
            *slot = None;
        }
        unsafe {
            let _ = EvtClose(self.0);
        }
    }
}
pub fn access() -> Access {
    match Listener::Current().and_then(|l| l.GetAccessStatus()) {
        Ok(Permission::Allowed) => Access::Ready,
        Ok(Permission::Unspecified) => Access::Ask,
        _ => Access::Blocked,
    }
}

pub struct Client(Sender<Command>);
impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.0.send(Command::Stop);
    }
}
impl Client {
    pub fn switch(&self, enabled: bool) {
        let _ = self.0.send(Command::Enabled(enabled));
    }
    pub fn focused(&self, focused: bool) {
        let _ = self.0.send(Command::Focused(focused));
    }
    /// Called on Glint's STA only in response to the user's menu choice.
    pub fn request(&self) -> Result<()> {
        let tx = self.0.clone();
        Listener::Current()?.RequestAccessAsync()?.when(move |_| {
            let _ = tx.send(Command::Refresh);
        })
    }
}
pub fn listen(h: usize, tx: Sender<Update>, enabled: bool) -> Client {
    let (cmd, rx) = mpsc::channel();
    let wake = cmd.clone();
    std::thread::spawn(move || unsafe {
        if RoInitialize(RO_INIT_MULTITHREADED).is_err() {
            return;
        }
        watch(rx, wake, enabled, |update| {
            if tx.send(update).is_err() {
                return false;
            }
            let _ = PostMessageW(Some(HWND(h as _)), shell::READY, WPARAM(0), LPARAM(0));
            true
        });
        RoUninitialize();
    });
    Client(cmd)
}
fn watch(
    rx: Receiver<Command>,
    wake: Sender<Command>,
    mut enabled: bool,
    post: impl Fn(Update) -> bool,
) {
    let mut status = Access::Checking;
    let mut focused = false;
    let mut feed = Feed::default();
    let mut listener = None;
    let mut subscription = None;
    let mut hint = None;
    let mut hint_retry_after: Option<Instant> = None;
    let seconds = Duration::from_secs;
    'watch: loop {
        let mut timeout = seconds(45);
        let mut next = Access::Checking;
        if enabled {
            if listener.is_none() {
                listener = Listener::Current().ok();
            }
            next = match listener.as_ref().and_then(|l| l.GetAccessStatus().ok()) {
                Some(Permission::Allowed) => Access::Ready,
                Some(Permission::Unspecified) => Access::Ask,
                _ => Access::Blocked,
            };
        }
        if status != next {
            hint = None;
            hint_retry_after = None;
            if let (Some(l), Some(token)) = (listener.as_ref(), subscription.take()) {
                let _ = l.RemoveNotificationChanged(token);
            }
            status = next;
            feed = Feed::default();
            if !post(Update::Access(status)) {
                break;
            }
            if status == Access::Ready {
                let notify = wake.clone();
                subscription = listener.as_ref().and_then(|l| {
                    l.NotificationChanged(&TypedEventHandler::new(move |_, _| {
                        let _ = notify.send(Command::Refresh);
                        Ok(())
                    }))
                    .ok()
                });
                if subscription.is_none() {
                    hint = Hint::connect(&wake);
                    if hint.is_none() {
                        hint_retry_after = Some(Instant::now() + seconds(30));
                    }
                }
            }
        }
        if enabled && status == Access::Ready {
            if focused || shell::HIDDEN.load(Ordering::Relaxed) {
                feed = Feed::default();
                timeout = seconds(if focused { 45 } else { 3 });
            } else if let Some(l) = &listener {
                if subscription.is_none()
                    && hint.is_none()
                    && hint_retry_after.is_some_and(|at| Instant::now() >= at)
                {
                    hint = Hint::connect(&wake);
                    hint_retry_after = if hint.is_some() {
                        None
                    } else {
                        Some(Instant::now() + seconds(30))
                    };
                }
                // Keep a slow recovery check for missed signals. Falling back
                // to regular polling is necessary only if both listeners fail.
                timeout = if subscription.is_some() {
                    seconds(45)
                } else if hint.is_some() {
                    seconds(8)
                } else {
                    Duration::from_millis(1650)
                };
                match feed.scan(l) {
                    Ok(events) => {
                        for event in events {
                            if !post(event) {
                                break 'watch;
                            }
                        }
                    }
                    Err(_) => {
                        if let Some(key) = subscription.take() {
                            let _ = l.RemoveNotificationChanged(key);
                        }
                        hint = None;
                        hint_retry_after = None;
                        listener = None;
                        status = Access::Checking;
                        timeout = seconds(8);
                        if !post(Update::Access(Access::Blocked)) {
                            break;
                        }
                    }
                }
            }
        }
        let first = if enabled {
            rx.recv_timeout(timeout)
        } else {
            rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        match first {
            Ok(c) => {
                // Give Windows time to commit the toast before fetching it.
                // Collapse delivery, replacement and grouping events to one read.
                if matches!(c, Command::Refresh) {
                    std::thread::sleep(Duration::from_millis(80));
                }
                for c in std::iter::once(c).chain(rx.try_iter()) {
                    match c {
                        Command::Enabled(on) => {
                            enabled = on;
                            feed = Feed::default();
                        }
                        Command::Focused(on) => {
                            // No notification payload reads during Focus. The
                            // first snapshot after it ends is a fresh baseline.
                            if focused != on {
                                focused = on;
                                feed = Feed::default();
                            }
                        }
                        Command::Refresh => {}
                        Command::Lost => {
                            hint = None;
                            hint_retry_after = Some(Instant::now() + seconds(30));
                        }
                        Command::Stop => break 'watch,
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => (),
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    if let (Some(l), Some(token)) = (listener, subscription) {
        let _ = l.RemoveNotificationChanged(token);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_content_is_never_replayed_even_after_quiet_time() {
        let mut f = Feed::default();
        let now = 600_000_000;
        let a = Stamp(1, now - 400);
        let b = Stamp(2, now - 220);
        let c = Stamp(3, now - 100);
        assert!(f.compare([a].into(), now, true).is_empty());
        assert_eq!(
            f.compare([a, b, c].into(), now, true),
            [Delta::Show(b), Delta::Show(c)]
        );
        assert!(f.compare([b, c].into(), now, true).is_empty());
        assert_eq!(f.compare([b].into(), now, true), [Delta::Withdraw(c)]);
        assert_eq!(f.compare([b, a].into(), now, false), [Delta::Withdraw(b)]);
        assert!(f.compare([a, b].into(), now, true).is_empty());
        assert!(f
            .compare([a, b, c].into(), now + 1_300_000_000, true)
            .is_empty());
    }
    #[test]
    fn bursts_are_fifo_and_regrouped_or_suppressed_messages_do_not_replay() {
        let mut f = Feed::default();
        let a = Stamp(8, 31);
        let b = Stamp(1, 35);
        let c = Stamp(2, 35);
        let quiet = Stamp(4, 40);
        assert!(f.compare([].into(), 25, true).is_empty());
        assert_eq!(
            f.compare([c, a, b].into(), 36, true),
            [Delta::Show(a), Delta::Show(b), Delta::Show(c)]
        );
        f.compare([].into(), 38, true);
        assert!(f.compare([quiet].into(), 41, false).is_empty());
        f.compare([].into(), 42, true);
        assert!(f.compare([quiet, a, b, c].into(), 43, true).is_empty());
    }
    #[test]
    fn first_snapshot_and_large_bursts_never_flood_the_ui() {
        let mut f = Feed::default();
        let baseline = Stamp(1, 50);
        assert!(f.compare([baseline].into(), 51, true).is_empty());
        assert!(f.compare([].into(), 52, true).is_empty());
        assert!(f.compare([baseline].into(), 53, true).is_empty());
        let many = (0..100).map(|n| Stamp(n, 60)).collect();
        let delta = f.compare(many, 61, true);
        assert_eq!(delta.len(), CAPACITY);
        assert_eq!(delta[0], Delta::Show(Stamp(0, 60)));
        assert_eq!(f.recent.len(), 2 * CAPACITY);
    }

    #[test]
    fn held_and_waiting_alerts_can_be_withdrawn_independently() {
        let mut f = Feed::default();
        let a = Stamp(1, 100);
        let b = Stamp(2, 200);
        assert!(f.compare([].into(), 100, true).is_empty());
        assert_eq!(f.compare([a].into(), 110, true), [Delta::Show(a)]);
        assert_eq!(f.compare([a, b].into(), 210, true), [Delta::Show(b)]);
        assert_eq!(f.compare([b].into(), 220, true), [Delta::Withdraw(a)]);
        assert_eq!(f.compare([].into(), 230, true), [Delta::Withdraw(b)]);
        assert!(f.issued.is_empty());
    }
    #[test]
    fn same_id_can_replace_an_alert_and_content_stays_single_line() {
        let mut f = Feed::default();
        let one = Stamp(2, 530);
        let two = Stamp(2, 590);
        assert!(f.compare([one].into(), 590, true).is_empty());
        assert_eq!(f.compare([two].into(), 590, true), [Delta::Show(two)]);
        assert_eq!(f.compare([two].into(), 592, false), [Delta::Withdraw(two)]);
        assert_eq!(clean("  Hello \r\n   world\u{202e}  ", 24), "Hello world");
        assert_eq!(
            clean("\u{feff}\u{200e} Hello \u{200f} \u{061c}world\u{200b} ", 24),
            "Hello world"
        );
    }
}
