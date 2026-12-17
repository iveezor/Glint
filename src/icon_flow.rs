//! Reflow is always calculated from the user's original positions. A worker
//! owns Explorer's COM interfaces. Pointer samples are coalesced, never queued
//! as animations on the UI thread.
use crate::{screens::Monitor, shell};
use std::{
    collections::BTreeMap,
    sync::mpsc,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, POINT, RECT, WPARAM},
    System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED},
    UI::WindowsAndMessaging::{PostMessageW, WM_APP},
};
pub(crate) mod explorer;
mod grid;
pub const BLOCKED: u32 = WM_APP + 107;
const FILE: &str = "widget-icon-layout.json";
type XY = [i32; 2];
fn xy(p: POINT) -> XY {
    [p.x, p.y]
}
fn pt(v: XY) -> POINT {
    POINT { x: v[0], y: v[1] }
}
fn signature(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf29ce484222325u64, |a, &v| {
        (a ^ u64::from(v)).wrapping_mul(0x100000001b3)
    })
}

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
struct Entry {
    display: u64,
    pitch: XY,
    home: XY,
    before: XY,
    placed: XY,
}
type Record = BTreeMap<u64, Entry>;

fn load() -> Option<Record> {
    match std::fs::read(shell::data_file(FILE)) {
        Ok(b) if b.len() < 1_000_000 => serde_json::from_slice(&b).ok(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Record::new()),
        _ => None,
    }
}
fn save(book: &Record) -> bool {
    let path = shell::data_file(FILE);
    let Some(parent) = path.parent() else {
        return false;
    };
    let Ok(bytes) = serde_json::to_vec(book) else {
        return false;
    };
    let temp = path.with_extension("json.tmp");
    std::fs::create_dir_all(parent)
        .and_then(|_| std::fs::write(&temp, bytes))
        .and_then(|_| std::fs::rename(&temp, path))
        .is_ok()
}
fn display(m: &Monitor) -> u64 {
    signature(format!("{} {:?} {}", m.id, m.bounds, m.dpi).as_bytes())
}
fn intersects(p: POINT, q: POINT, d: POINT) -> bool {
    p.x.abs_diff(q.x) < d.x as u32 && p.y.abs_diff(q.y) < d.y as u32
}
fn conflict(points: &[POINT], cards: &[RECT], d: POINT) -> bool {
    points.iter().any(|p| {
        cards
            .iter()
            .any(|r| p.x < r.right && p.x + d.x > r.left && p.y < r.bottom && p.y + d.y > r.top)
    })
}
fn padded(cards: &[RECT]) -> Vec<RECT> {
    cards
        .iter()
        .map(|r| RECT {
            left: r.left - 6,
            top: r.top - 6,
            right: r.right + 6,
            bottom: r.bottom + 6,
        })
        .collect()
}

// Recover only positions still owned by Glint, on the same monitor and grid.
// A user's later move, a newly placed file or changed DPI wins over recovery.
fn plan(
    monitors: &[Monitor],
    keys: &[u64],
    positions: &[POINT],
    pitch: POINT,
    cards: &[RECT],
    saved: &Record,
) -> Option<(Vec<POINT>, Record)> {
    if keys.len() != positions.len() || monitors.is_empty() {
        return None;
    }
    let mut targets = positions.to_vec();
    let mut next = Record::new();
    let mut by_display = vec![vec![]; monitors.len()];
    for (i, p) in positions.iter().enumerate() {
        let m = monitors
            .iter()
            .position(|m| m.contains(p.x + pitch.x / 2, p.y + pitch.y / 2))?;
        by_display[m].push(i);
    }
    for (m, ids) in monitors.iter().zip(by_display) {
        if ids.is_empty() {
            continue;
        }
        let tag = display(m);
        let current: Vec<_> = ids.iter().map(|&i| positions[i]).collect();
        let mut original = current.clone();
        for (j, &i) in ids.iter().enumerate() {
            let Some(e) = saved.get(&keys[i]) else {
                continue;
            };
            if e.display == tag
                && e.pitch == xy(pitch)
                && (e.placed == xy(current[j]) || e.before == xy(current[j]))
                && e.home.iter().all(|v| v.unsigned_abs() < 1_000_000)
                && m.contains(e.home[0] + pitch.x / 2, e.home[1] + pitch.y / 2)
            {
                original[j] = pt(e.home);
            }
        }
        // An external shortcut can take an old spot. Preserve it, and also
        // invalidate any dependency chain that would overwrite that spot.
        if original != current {
            let mut reserved = Vec::new();
            for (i, &p) in original.iter().enumerate() {
                if p == current[i] {
                    reserved.push(p)
                }
            }
            while let Some(fixed) = reserved.pop() {
                for (i, home) in original.iter_mut().enumerate() {
                    if current[i] != *home && intersects(*home, fixed, pitch) {
                        *home = current[i];
                        reserved.push(current[i]);
                    }
                }
            }
        }
        if current == original && !conflict(&current, cards, pitch) {
            continue;
        }
        let new = if cards.is_empty() {
            original.clone()
        } else {
            grid::plan(m.work, pitch, &original, cards)?
        };
        for (j, &i) in ids.iter().enumerate() {
            targets[i] = new[j];
            if new[j] != original[j] || current[j] != original[j] {
                next.insert(
                    keys[i],
                    Entry {
                        display: tag,
                        pitch: xy(pitch),
                        home: xy(original[j]),
                        before: xy(current[j]),
                        placed: xy(new[j]),
                    },
                );
            }
        }
    }
    Some((targets, next))
}
fn settled(book: &mut Record) {
    book.retain(|_, e| {
        e.before = e.placed;
        e.home != e.placed
    });
}

#[derive(Clone)]
struct Request {
    seq: usize,
    monitors: Vec<Monitor>,
    cards: Vec<RECT>,
    motion: bool,
    moving: bool,
    finish: bool,
}
struct Reply {
    seq: usize,
    occupied: Vec<RECT>,
}
struct Pipe {
    tx: mpsc::Sender<Request>,
    rx: mpsc::Receiver<Reply>,
    done: mpsc::Receiver<()>,
}
#[derive(Default)]
pub struct Flow {
    pipe: Option<Pipe>,
    last: Option<Request>,
    checked: Option<Instant>,
}
impl Flow {
    pub fn poll(&mut self) -> bool {
        self.checked
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(6))
    }
    pub fn schedule(
        &mut self,
        dock: HWND,
        monitors: &[Monitor],
        cards: Vec<RECT>,
        moving: bool,
        motion: bool,
    ) {
        if self.pipe.is_none() && cards.is_empty() && !shell::data_file(FILE).exists() {
            return;
        }
        if moving
            && self
                .last
                .as_ref()
                .is_some_and(|r| r.moving && r.cards == cards)
        {
            return;
        }
        self.checked = Some(Instant::now());
        if self.pipe.is_none() {
            let (tx, jobs) = mpsc::channel();
            let (replies, rx) = mpsc::channel();
            let (end, done) = mpsc::channel();
            let hwnd = dock.0 as isize;
            if std::thread::Builder::new()
                .name("Desktop icon flow".into())
                .spawn(move || {
                    if unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok() {
                        worker(hwnd, jobs, replies);
                        unsafe { CoUninitialize() };
                    }
                    let _ = end.send(());
                })
                .is_err()
            {
                return;
            }
            self.pipe = Some(Pipe { tx, rx, done });
        }
        let req = Request {
            seq: self.last.as_ref().map_or(1, |r| r.seq.wrapping_add(1)),
            monitors: monitors.to_vec(),
            cards,
            moving,
            motion,
            finish: false,
        };
        if let Some(p) = &self.pipe {
            let _ = p.tx.send(req.clone());
        }
        self.last = Some(req);
    }
    pub fn blocked(&mut self) -> Option<Vec<RECT>> {
        let reply = self.pipe.as_ref()?.rx.try_iter().last()?;
        (self.last.as_ref()?.seq == reply.seq).then_some(reply.occupied)
    }
}
impl Drop for Flow {
    fn drop(&mut self) {
        if let (Some(p), Some(mut r)) = (self.pipe.take(), self.last.take()) {
            r.cards.clear();
            r.motion = false;
            r.moving = false;
            r.finish = true;
            let _ = p.tx.send(r);
            let _ = p.done.recv_timeout(Duration::from_millis(850));
        }
    }
}

fn sample(from: POINT, to: POINT, t: f32) -> POINT {
    let f = t.clamp(0., 1.);
    let f = f * f * (3. - 2. * f);
    let axis = |a: i32, b: i32| a + ((b - a) as f32 * f).round() as i32;
    POINT {
        x: axis(from.x, to.x),
        y: axis(from.y, to.y),
    }
}

fn worker(hwnd: isize, jobs: mpsc::Receiver<Request>, replies: mpsc::Sender<Reply>) {
    let mut saved = load();
    let mut next = None;
    while let Some(mut r) = next.take().or_else(|| jobs.recv().ok()) {
        if let Some(new) = jobs.try_iter().last() {
            r = new;
        }
        if r.cards.is_empty() && saved.as_ref().is_none_or(Record::is_empty) {
            if r.finish {
                break;
            }
            continue;
        }
        if let Some(mut desktop) = explorer::Desktop::read().filter(|d| !d.hidden()) {
            let ok = if let Some(book) = &mut saved {
                animate(&mut desktop, book, &mut r, &jobs, &mut next)
            } else {
                false
            };
            if !ok
                && !r.moving
                && !r.finish
                && conflict(&desktop.positions, &r.cards, desktop.pitch)
            {
                let _ = replies.send(Reply {
                    seq: r.seq,
                    occupied: desktop.occupied(),
                });
                let _ =
                    unsafe { PostMessageW(Some(HWND(hwnd as _)), BLOCKED, WPARAM(0), LPARAM(0)) };
            }
        }
        if r.finish {
            break;
        }
        // Removing the last card also ends the UI's layout polling. If the
        // desktop is currently hidden, retry recovery when it becomes visible.
        // Sleep on the channel so new edits and shutdown still run immediately.
        if r.cards.is_empty()
            && next.is_none()
            && saved.as_ref().is_some_and(|book| !book.is_empty())
        {
            next = match jobs.recv_timeout(Duration::from_secs(8)) {
                Ok(job) => Some(job),
                Err(mpsc::RecvTimeoutError::Timeout) => Some(r),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
        }
    }
}

// A new pointer sample starts from the current interpolated coordinates.
// Process only cell changes. One batch per frame, never one call per icon.
fn animate(
    d: &mut explorer::Desktop,
    book: &mut Record,
    r: &mut Request,
    jobs: &mpsc::Receiver<Request>,
    next: &mut Option<Request>,
) -> bool {
    if !d.allowed() {
        return false;
    }
    let original = d.positions.clone();
    let mut current = original.clone();
    let mut from = current.clone();
    let mut goal = current.clone();
    let mut transaction = book.clone();
    let mut started = Instant::now();
    let mut recalc = true;
    let mut preflight = false;
    let mut moved = false;
    loop {
        if recalc {
            let Some((targets, recovery)) = plan(
                &r.monitors,
                &d.keys,
                &original,
                d.pitch,
                &padded(&r.cards),
                book,
            ) else {
                if moved {
                    let _ = d.apply(&current, &original);
                }
                return false;
            };
            if targets != goal {
                if !preflight && !d.verify(&current) {
                    return false;
                }
                preflight = true;
                // Keep restoration data for interrupted writes. Include every
                // displaced icon, even on a reversal back toward its home.
                let mut temp = recovery.clone();
                for (i, key) in d.keys.iter().enumerate() {
                    if targets[i] != current[i] {
                        if let Some(e) = temp.get_mut(key) {
                            e.before = xy(current[i]);
                        } else if let Some(e) = transaction.get(key) {
                            temp.insert(
                                *key,
                                Entry {
                                    placed: xy(targets[i]),
                                    before: xy(current[i]),
                                    ..*e
                                },
                            );
                        }
                    }
                }
                if !save(&temp) {
                    if moved {
                        let _ = d.apply(&current, &original);
                    }
                    return false;
                }
                from.clone_from(&current);
                goal = targets;
                started = Instant::now();
            }
            transaction = recovery;
            recalc = false;
        }
        let t = if !r.motion || (!moved && from == goal) || r.finish {
            1.
        } else {
            (started.elapsed().as_secs_f32() / 0.15).min(1.)
        };
        let frame: Vec<_> = if t == 1. {
            goal.clone()
        } else {
            from.iter()
                .zip(&goal)
                .map(|(&a, &b)| sample(a, b, t))
                .collect()
        };
        if current != frame {
            if !d.apply(&current, &frame) {
                if let Some(actual) = d.refresh() {
                    let undo: Vec<_> = actual
                        .iter()
                        .enumerate()
                        .map(|(i, &p)| {
                            if p == current[i] || p == frame[i] {
                                original[i]
                            } else {
                                p
                            }
                        })
                        .collect();
                    let _ = d.apply(&actual, &undo);
                }
                return false;
            }
            current = frame;
            moved = true;
        }
        if t == 1. {
            break;
        }
        if let Ok(new) = jobs.recv_timeout(Duration::from_millis(12)) {
            let fresh = jobs.try_iter().last().unwrap_or(new);
            if fresh.monitors != r.monitors || fresh.finish {
                *next = Some(fresh);
                break;
            }
            *r = fresh;
            recalc = true;
        }
    }
    if moved && current != goal && !d.apply(&current, &goal) {
        return false;
    }
    if moved {
        let Some(actual) = d.refresh() else {
            return false;
        };
        if actual != goal {
            // Never fight auto-arrangement or roll back unrelated shortcuts.
            let rollback: Vec<_> = actual
                .iter()
                .enumerate()
                .map(|(i, &p)| {
                    if original[i] != goal[i]
                        && (p == goal[i]
                            || (p.x.abs_diff(goal[i].x) <= d.pitch.x as u32 / 2
                                && p.y.abs_diff(goal[i].y) <= d.pitch.y as u32 / 2))
                    {
                        original[i]
                    } else {
                        p
                    }
                })
                .collect();
            let _ = d.apply(&actual, &rollback);
            d.positions = d.refresh().unwrap_or(actual);
            return false;
        }
    }
    settled(&mut transaction);
    if transaction != *book || moved || preflight {
        if !save(&transaction) {
            return false;
        }
        *book = transaction;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    fn screen() -> Monitor {
        let r = RECT {
            left: 0,
            top: 0,
            right: 640,
            bottom: 480,
        };
        Monitor {
            id: "primary".into(),
            name: "test".into(),
            bounds: r,
            work: r,
            dpi: 96,
            primary: true,
            hz: 60,
        }
    }
    fn at(x: i32, y: i32) -> POINT {
        POINT { x, y }
    }
    fn card(x: i32, y: i32) -> RECT {
        RECT {
            left: x,
            top: y,
            right: x + 75,
            bottom: y + 75,
        }
    }
    #[test]
    fn move_resize_and_remove_with_saved_state() {
        let items = [11, 12, 13, 14];
        let homes = [at(0, 0), at(0, 80), at(0, 160), at(240, 320)];
        let d = at(80, 80);
        let mut book = Record::new();
        let mut pos = homes.to_vec();
        for box_ in [
            card(0, 0),
            RECT {
                left: 0,
                right: 159,
                top: 0,
                bottom: 239,
            },
            card(0, 160),
            card(240, 320),
            card(0, 0),
        ] {
            let (moved, mut after) = plan(&[screen()], &items, &pos, d, &[box_], &book).unwrap();
            assert_eq!(
                moved,
                plan(&[screen()], &items, &homes, d, &[box_], &Record::new())
                    .unwrap()
                    .0
            );
            assert!(!conflict(&moved, &[box_], d));
            settled(&mut after);
            book = serde_json::from_slice(&serde_json::to_vec(&after).unwrap()).unwrap();
            pos = moved;
        }
        let (restored, mut clean) = plan(&[screen()], &items, &pos, d, &[], &book).unwrap();
        assert_eq!(restored, homes);
        settled(&mut clean);
        assert!(clean.is_empty());
    }
    #[test]
    fn edits_new_icons_and_display_changes_take_priority() {
        let ids = [9, 10];
        let home = [at(0, 0), at(160, 80)];
        let d = at(80, 80);
        let (pos, mut book) =
            plan(&[screen()], &ids, &home, d, &[card(0, 0)], &Record::new()).unwrap();
        settled(&mut book);
        let manual = [at(0, 320), home[1]];
        assert_eq!(
            plan(&[screen()], &ids, &manual, d, &[], &book).unwrap().0,
            manual
        );
        let with_new = [pos[0], pos[1], home[0]];
        assert_eq!(
            plan(&[screen()], &[9, 10, 11], &with_new, d, &[], &book)
                .unwrap()
                .0,
            with_new
        );
        let mut other = screen();
        other.dpi = 144;
        assert_eq!(plan(&[other], &ids, &pos, d, &[], &book).unwrap().0, pos);
        assert_eq!(
            plan(&[screen()], &ids, &pos, at(100, 100), &[], &book)
                .unwrap()
                .0,
            pos
        );
    }
    #[test]
    fn spring_path_is_monotone_and_lands_exactly() {
        let a = at(-440, 760);
        let b = at(340, 0);
        let frames: Vec<_> = (0..=16).map(|t| sample(a, b, t as f32 / 16.)).collect();
        assert_eq!(frames[0], a);
        assert_eq!(frames[16], b);
        assert!(frames
            .windows(2)
            .all(|p| p[0].x < p[1].x && p[0].y > p[1].y));
        assert!(frames[1].x - a.x < frames[8].x - frames[7].x);
    }
}
