//! Windows can nominate a stopped tab as its current media session. Keep the
//! transport and its event handlers on this worker, keyed to the visible track.
use super::{read_art_at, Picture, Update, HIDDEN, READY};
#[path = "cover.rs"]
mod cover;
use std::{
    sync::{atomic::Ordering, mpsc, Arc},
    time::Duration,
};
use windows::{
    Foundation::TypedEventHandler,
    Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    },
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        UI::{
            Input::KeyboardAndMouse::{
                SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
                KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE,
                VK_MEDIA_PREV_TRACK,
            },
            WindowsAndMessaging::PostMessageW,
        },
    },
};

#[derive(Clone, PartialEq, Default)]
pub struct Music {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub art: Arc<Picture>,
    pub backdrop: Arc<Picture>,
    pub pos: i64,
    pub len: i64,
    pub(crate) remote: Option<Remote>,
}

impl Music {
    pub fn demo() -> Self {
        let art = cover::sample();
        Self {
            title: "Without Me".into(),
            artist: "Eminem".into(),
            pos: 48,
            len: 290,
            playing: true,
            backdrop: Arc::new(cover::blur(&art)),
            art: Arc::new(art),
            ..Default::default()
        }
    }
}

#[derive(Clone)]
pub(crate) struct Remote {
    generation: u64,
    tx: mpsc::SyncSender<Event>,
}
impl PartialEq for Remote {
    fn eq(&self, other: &Self) -> bool {
        self.generation == other.generation
    }
}
enum Event {
    Refresh,
    Control(u64, i8),
}

fn media_key(action: i8) -> VIRTUAL_KEY {
    match action {
        -1 => VK_MEDIA_PREV_TRACK,
        1 => VK_MEDIA_NEXT_TRACK,
        _ => VK_MEDIA_PLAY_PAUSE,
    }
}

fn send_media_key(action: i8) {
    let vk = media_key(action);
    let key = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    let batch = [
        key(KEYEVENTF_EXTENDEDKEY),
        key(KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP),
    ];
    unsafe {
        let sent = SendInput(&batch, size_of::<INPUT>() as i32);
        if sent == 1 {
            let _ = SendInput(&batch[1..], size_of::<INPUT>() as i32);
        }
    }
}

pub fn control(action: i8, song: &Music) {
    let queued = (!song.title.is_empty())
        .then_some(song.remote.as_ref())
        .flatten()
        .is_some_and(|target| {
            target
                .tx
                .try_send(Event::Control(target.generation, action))
                .is_ok()
        });
    if !queued {
        send_media_key(action);
    }
}

// Match page labels, not substrings of real songs such as "Home" or "X".
fn page_title(title: &str) -> bool {
    let mut text = title.trim();
    if let Some((prefix, rest)) = text.strip_prefix('(').and_then(|s| s.split_once(')')) {
        if prefix.parse::<u32>().is_ok() {
            text = rest.trim();
        }
    }
    if text.is_empty() {
        return true;
    }
    if let Some((page, site)) = text.rsplit_once('/') {
        if ["X", "Twitter"]
            .iter()
            .any(|s| site.trim().eq_ignore_ascii_case(s))
        {
            return [
                "Home",
                "Explore",
                "Notifications",
                "Messages",
                "Bookmarks",
                "Search",
            ]
            .iter()
            .any(|p| page.trim().eq_ignore_ascii_case(p));
        }
    }
    [
        "New Tab",
        "about:blank",
        "Home - YouTube",
        "YouTube - Home",
        "Facebook - Home",
    ]
    .iter()
    .any(|p| text.eq_ignore_ascii_case(p))
}

fn eligible(status: Status, title: &str, continuing: bool, position: i64, duration: i64) -> bool {
    if page_title(title) || (duration > 0 && position >= duration) {
        return false;
    }
    // GSMTC distinguishes Paused from Stopped, but does not identify who
    // paused. A pause must follow observed playback of this exact track.
    status == Status::Playing || (status == Status::Paused && continuing)
}

fn read(
    session: &Session,
    status: Status,
    previous: Option<&Music>,
    remote: &mut Remote,
) -> Option<Music> {
    let meta = session.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
    let title = meta.Title().ok()?.to_string().trim().to_owned();
    let artist = meta
        .Artist()
        .unwrap_or_default()
        .to_string()
        .trim()
        .to_owned();
    let same = previous.filter(|p| p.title == title && p.artist == artist);
    let (mut position, mut duration) = (0, 0);
    if let Ok(t) = session.GetTimelineProperties() {
        let start = t.StartTime().unwrap_or_default().Duration;
        position = t
            .Position()
            .unwrap_or_default()
            .Duration
            .saturating_sub(start)
            .max(0);
        duration = t
            .EndTime()
            .unwrap_or_default()
            .Duration
            .saturating_sub(start)
            .max(0);
    }
    if !eligible(status, &title, same.is_some(), position, duration) {
        return None;
    }
    if same.is_none() {
        remote.generation = remote.generation.wrapping_add(1);
    }
    // Some players signal a title before attaching its artwork. Retry a
    // missing thumbnail on the next update, but never recode a cached cover.
    let (art, backdrop) = if let Some(old) = same.filter(|p| p.art.w != 0) {
        (old.art.clone(), old.backdrop.clone())
    } else {
        let raw = meta
            .Thumbnail()
            .and_then(|r| unsafe { read_art_at(&r, cover::SIDE as u32) })
            .unwrap_or_default();
        let frosted = cover::blur(&raw);
        (Arc::new(raw.icon_ready(160)), Arc::new(frosted))
    };
    Some(Music {
        title,
        artist,
        playing: status == Status::Playing,
        art,
        backdrop,
        pos: position / 10_000_000,
        len: duration / 10_000_000,
        remote: Some(remote.clone()),
    })
}

// Callbacks only signal the worker. A bounded queue absorbs bursts on track
// changes without doing metadata I/O on the callback or rendering threads.
macro_rules! signal {
    ($tx:expr) => {{
        let tx = $tx.clone();
        TypedEventHandler::new(move |_, _| {
            let _ = tx.try_send(Event::Refresh);
            Ok(())
        })
    }};
}
struct Watch {
    session: Session,
    playback: Option<i64>,
    metadata: Option<i64>,
}
impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(id) = self.playback {
            let _ = self.session.RemovePlaybackInfoChanged(id);
        }
        if let Some(id) = self.metadata {
            let _ = self.session.RemoveMediaPropertiesChanged(id);
        }
    }
}

fn select(
    manager: &Manager,
    watches: &mut Vec<Watch>,
    selected: Option<&Session>,
    last: &Music,
    remote: &mut Remote,
) -> Option<(Session, Music)> {
    let mut sessions = Vec::new();
    if let Ok(current) = manager.GetCurrentSession() {
        sessions.push(current);
    }
    if let Ok(all) = manager.GetSessions() {
        for session in all {
            if !sessions.contains(&session) {
                sessions.push(session);
            }
        }
    }
    watches.retain(|w| sessions.contains(&w.session));
    for session in &sessions {
        if !watches.iter().any(|w| w.session == *session) {
            watches.push(Watch {
                session: session.clone(),
                playback: session.PlaybackInfoChanged(&signal!(remote.tx)).ok(),
                metadata: session.MediaPropertiesChanged(&signal!(remote.tx)).ok(),
            });
        }
    }
    let candidates = sessions.into_iter().filter_map(|session| {
        let status = session.GetPlaybackInfo().ok()?.PlaybackStatus().ok()?;
        Some((session, status))
    });
    choose(candidates, selected, |session, status, same| {
        read(session, status, same.then_some(last), remote)
    })
}

// The current session is first in the input. Any playing session beats a
// retained pause. Never query metadata of stopped or unrelated paused tabs.
fn choose<S: PartialEq>(
    sessions: impl IntoIterator<Item = (S, Status)>,
    selected: Option<&S>,
    mut load: impl FnMut(&S, Status, bool) -> Option<Music>,
) -> Option<(S, Music)> {
    let mut paused = None;
    for (session, status) in sessions {
        let same = selected == Some(&session);
        if status == Status::Playing {
            if let Some(song) = load(&session, status, same) {
                return Some((session, song));
            }
        } else if same && status == Status::Paused {
            paused = Some(session);
        }
    }
    let session = paused?;
    let song = load(&session, Status::Paused, true)?;
    Some((session, song))
}

pub(super) fn run(hwnd: usize, updates: mpsc::Sender<Update>) {
    let Ok(manager) = Manager::RequestAsync().and_then(|a| a.join()) else {
        return;
    };
    let (tx, rx) = mpsc::sync_channel(16);
    let sessions = manager.SessionsChanged(&signal!(tx)).ok();
    let current = manager.CurrentSessionChanged(&signal!(tx)).ok();
    let mut remote = Remote { generation: 0, tx };
    let mut watches = Vec::new();
    let mut selected = None;
    let mut last = Music::default();
    loop {
        let hidden = HIDDEN.load(Ordering::Relaxed);
        if !hidden {
            let next = select(
                &manager,
                &mut watches,
                selected.as_ref(),
                &last,
                &mut remote,
            );
            let now = if let Some((session, song)) = next {
                selected = Some(session);
                song
            } else {
                selected = None;
                Music::default()
            };
            if now != last {
                last = now.clone();
                if updates.send(Update::Music(now)).is_err() {
                    break;
                }
                unsafe {
                    let _ = PostMessageW(Some(HWND(hwnd as _)), READY, WPARAM(0), LPARAM(0));
                }
            }
        }
        // Play/pause and metadata arrive immediately. The timeout is only
        // for timeline progress and players that omit change events.
        let secs = if !hidden && watches.is_empty() && sessions.is_some() && current.is_some() {
            20
        } else {
            4
        };
        if let Ok(first) = rx.recv_timeout(Duration::from_secs(secs)) {
            for event in std::iter::once(first).chain(rx.try_iter().take(16)) {
                if let Event::Control(id, action) = event {
                    let handled = selected
                        .as_ref()
                        .filter(|_| remote.generation == id)
                        .and_then(|session| {
                            match action {
                                -1 => session.TrySkipPreviousAsync(),
                                1 => session.TrySkipNextAsync(),
                                _ => session.TryTogglePlayPauseAsync(),
                            }
                            .and_then(|op| op.join())
                            .ok()
                        })
                        .unwrap_or(false);
                    if !handled {
                        send_media_key(action);
                    }
                }
            }
        }
    }
    if let Some(id) = sessions {
        let _ = manager.RemoveSessionsChanged(id);
    }
    if let Some(id) = current {
        let _ = manager.RemoveCurrentSessionChanged(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_prefers_a_live_player_over_an_unrelated_current_tab() {
        let candidates = [
            ("stale", Status::Paused),
            ("stopped", Status::Stopped),
            ("last", Status::Paused),
            ("Home / X", Status::Playing),
            ("radio", Status::Playing),
            ("second", Status::Playing),
        ];
        let mut reads = Vec::new();
        let (selected, _) = choose(candidates, Some(&"last"), |title, status, same| {
            reads.push(*title);
            eligible(status, title, same, 0, 0).then(Music::default)
        })
        .unwrap();
        assert_eq!(selected, "radio");
        assert_eq!(reads, ["Home / X", "radio"]);
        let (selected, _) = choose(
            candidates[..3].iter().copied(),
            Some(&"last"),
            |_, status, same| {
                assert_eq!(status, Status::Paused);
                assert!(same);
                Some(Music::default())
            },
        )
        .unwrap();
        assert_eq!(selected, "last");
    }

    #[test]
    fn media_rejects_page_labels_without_hiding_songs() {
        for title in [
            "",
            "  ",
            "Home / X",
            "(42) Home / x ",
            "Explore / Twitter",
            "New Tab",
            "Home - YouTube",
        ] {
            assert!(!eligible(Status::Playing, title, false, 0, 0), "{title}");
        }
        for title in ["Home", "Home / Away", "X", "Without Me", "Live radio"] {
            assert!(eligible(Status::Playing, title, false, 0, 0), "{title}");
        }
    }

    #[test]
    fn media_only_retains_observed_pause_before_end() {
        let track = "Without Me";
        assert!(!eligible(Status::Paused, track, false, 23, 200));
        assert!(eligible(Status::Paused, track, true, 23, 200));
        assert!(!eligible(Status::Paused, track, true, 200, 200));
        assert!(!eligible(Status::Paused, "Home / X", true, 23, 200));
        for status in [
            Status::Stopped,
            Status::Opened,
            Status::Closed,
            Status::Changing,
        ] {
            assert!(!eligible(status, track, true, 23, 200));
        }
    }

    #[test]
    fn media_key_mapping_covers_prev_play_pause_next() {
        assert_eq!(media_key(-1), VK_MEDIA_PREV_TRACK);
        assert_eq!(media_key(0), VK_MEDIA_PLAY_PAUSE);
        assert_eq!(media_key(1), VK_MEDIA_NEXT_TRACK);
    }
}
