use crate::{
    paint::*,
    shell::{self, Item, Music, Stats, Window},
};
use std::time::{Duration, Instant};
use windows::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetLocalTime};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Bar,
    Home,
    All,
    Search,
    Day,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    App(usize),
    File(usize),
    Window(usize),
    Setting(usize),
    Web,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Action {
    #[default]
    None,
    Show(Mode),
    Run(Target),
    Pin(usize),
    Dock(usize),
    Page(i32),
    Desk,
    Media(i8),
    Lift,
    Focus(u64),
    Done(usize),
    Entry,
    Exit,
    Hide,
    Motion,
    AutoHide,
    WindowsBar,
    Activity,
    Control(crate::quick::Command),
    WinKey,
    Back,
    Reorder(usize, i32),
    UndoDock,
    DefaultDock,
    Dismiss,
    CloseWin(usize),
    Preview(usize),
    PreviewPage(i32),
    Open(&'static str),
}
pub const SETTINGS: &[(&str, &str)] = &[
    ("Quick settings", "glint:quick"),
    ("Wi-Fi", "glint:wifi"),
    ("Bluetooth", "glint:bluetooth"),
    ("Sound & volume", "glint:sound"),
    ("Volume mixer", "glint:mixer"),
    ("Displays & brightness", "glint:display"),
    ("Power & battery", "glint:power"),
    ("Display settings", "ms-settings:display"),
    ("Sound settings", "ms-settings:sound"),
    ("Do not disturb", "ms-settings:notifications"),
    ("Bluetooth & devices", "ms-settings:bluetooth"),
    ("Storage", "ms-settings:storagesense"),
    ("Network settings", "ms-settings:network-wifi"),
    ("Airplane mode", "ms-settings:network-airplanemode"),
    ("Night light", "ms-settings:nightlight"),
    ("VPN", "ms-settings:network-vpn"),
    ("Mobile hotspot", "ms-settings:network-mobilehotspot"),
    ("Windows Update", "ms-settings:windowsupdate"),
    ("Personalization", "ms-settings:personalization"),
    ("Taskbar settings", "ms-settings:taskbar"),
    ("Installed apps", "ms-settings:appsfeatures"),
    ("Accessibility", "ms-settings:easeofaccess"),
    ("Background", "ms-settings:personalization-background"),
    ("Mouse", "ms-settings:mousetouchpad"),
    ("Keyboard", "ms-settings:keyboard"),
    ("Notifications", "ms-settings:notifications"),
];
pub const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
pub const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub date: Box2,
    pub main: Box2,
    pub media: Box2,
    pub apps: Box2,
    pub cpu: Box2,
    pub desk: Box2,
    pub status: Box2,
    pub slots: usize,
    pub cols: usize,
    width: f32,
}
impl Layout {
    pub fn new(width: f32, bottom: f32, mode: Mode) -> Self {
        let (w, h) = match mode {
            Mode::Bar => (324., 42.),
            Mode::Home | Mode::All => (642., 634.),
            Mode::Search => (738., 419.),
            Mode::Day => (416., 700.),
        };
        let y = bottom.floor();
        let datew = if mode == Mode::Day { 90. } else { 204. };
        Self {
            date: b(0., y - 35., datew, 35.),
            status: b(0., y - 35., 98., 35.),
            media: b(0., y - 42., 324., 42.),
            main: b(0., y - h, w, h),
            apps: b(0., y - 35., 338., 35.),
            cpu: b(0., y - 35., 110., 35.),
            desk: b(0., y - 35., 48., 35.),
            slots: 10,
            cols: 10,
            width,
        }
        .with_pins(9)
    }
    pub fn full_date(&self) -> Box2 {
        b(self.date.x + self.date.w - 204., self.date.y, 204., 35.)
    }
    // Center the entire strip, including live app groups. The clock retracts
    // within its original slot, keeping the battery and all other targets still.
    pub fn with_pins(mut self, count: usize) -> Self {
        let gap = 9.;
        let fixed = 204. + self.status.w + self.media.w + self.cpu.w + self.desk.w + 5. * gap;
        let max = (((self.width - fixed - 24. - 18.) / 32.).floor() as usize).max(1);
        self.slots = count + 1;
        let rows = self.slots.div_ceil(max);
        self.cols = if rows == 1 {
            self.slots
        } else {
            self.slots.div_ceil(rows).max(10).min(max)
        };
        let appw = 18. + self.cols as f32 * 32.;
        let left = ((self.width - fixed - appw) * 0.5).round();
        self.date.x = left + 204. - self.date.w;
        self.status.x = left + 204. + gap;
        self.media.x = self.status.x + self.status.w + gap;
        let h = 35. + 38. * (rows - 1) as f32;
        self.apps = b(
            self.media.x + self.media.w + gap,
            self.desk.y + 35. - h,
            appw,
            h,
        );
        self.cpu.x = self.apps.x + appw + gap;
        self.desk.x = self.cpu.x + self.cpu.w + gap;
        if self.main.h == 42. {
            self.main = self.media;
        } else {
            let center = if self.main.h == 700. {
                self.media.x + self.media.w * 0.5
            } else {
                self.width * 0.5
            };
            self.main.x = (center - self.main.w * 0.5)
                .round()
                .clamp(12., self.width - self.main.w - 12.);
            self.main.y = (self.media.y.min(self.apps.y) - 12. - self.main.h).max(14.);
            // A third row of icons can reach above the floor of Today.
            // Keep that panel to the left of the grid in the crowded case.
            if self.main.h == 700. && self.main.y + self.main.h > self.apps.y - 9. {
                self.main.x = self.main.x.min(self.apps.x - 12. - self.main.w).max(12.);
            }
        }
        self
    }
    pub fn icon(&self, i: usize) -> Box2 {
        b(
            self.apps.x + 9. + 32. * (i % self.cols) as f32,
            self.apps.y - 5. + 38. * (i / self.cols) as f32,
            32.,
            40.,
        )
    }
    pub fn dock(&self, x: f32, y: f32) -> Option<usize> {
        (0..self.slots).rev().find(|&i| self.icon(i).has(x, y))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum GroupKey {
    Catalog(usize),
    External(String),
}
pub struct Group {
    key: GroupKey,
    extra: Option<Item>,
    pub wins: Vec<usize>,
}
impl Group {
    fn installed(i: usize) -> Self {
        Self {
            key: GroupKey::Catalog(i),
            extra: None,
            wins: vec![],
        }
    }
    pub fn catalog(&self) -> Option<usize> {
        if let GroupKey::Catalog(i) = self.key {
            Some(i)
        } else {
            None
        }
    }
    pub fn item<'a>(&'a self, s: &'a State) -> &'a Item {
        match self.key {
            GroupKey::Catalog(i) => &s.apps[i],
            GroupKey::External(_) => self.extra.as_ref().unwrap(),
        }
    }
}
pub struct State {
    pub quick: crate::quick::Controls,
    pub mode: Mode,
    pub apps: Vec<Item>,
    pub files: Vec<Item>,
    pub wins: Vec<Window>,
    pub dock: Vec<usize>,
    pub groups: Vec<Group>,
    pub prior_dock: Option<Vec<usize>>,
    pub ordered: Vec<usize>,
    pub hot: Action,
    pub query: String,
    pub results: Vec<Target>,
    pub selected: usize,
    pub page: i32,
    pub stats: Stats,
    pub song: Music,
    pub now: SYSTEMTIME,
    pub name: String,
    pub tasks: Vec<String>,
    pub entry: String,
    pub timer: Option<(Instant, u64)>,
    pub finished: bool,
    pub demo: bool,
    pub lifted: bool,
    pub auto_hide: bool,
    pub hide_taskbar: bool,
    pub motion: bool,
    pub note: String,
    pub shortcut: bool,
    pub key_available: bool,
    pub icons: Option<shell::IconRequest>,
    requested: std::collections::HashSet<usize>,
}
impl State {
    pub fn new(demo: bool, motion: bool) -> Self {
        let mut stats = Stats::default();
        stats.sample();
        let name = if demo {
            "Alex".into()
        } else {
            std::env::var("USERNAME").unwrap_or_else(|_| "there".into())
        };
        let tasks = if demo {
            vec![
                "09:30    Morning standup".into(),
                "14:00    Design review".into(),
                "19:30    Dinner with Sam".into(),
            ]
        } else {
            shell::load("today.txt")
        };
        let song = if demo {
            Music {
                title: "Amber Skies".into(),
                artist: "Northlake".into(),
                pos: 48,
                len: 209,
                playing: true,
                ..Default::default()
            }
        } else {
            Music::default()
        };
        Self {
            mode: Mode::Bar,
            apps: shell::fallback(),
            files: vec![],
            wins: vec![],
            dock: (0..6).collect(),
            groups: (0..6).map(Group::installed).collect(),
            prior_dock: None,
            ordered: vec![],
            hot: Action::None,
            query: String::new(),
            results: vec![],
            selected: 0,
            page: 0,
            stats,
            quick: crate::quick::Controls::new(demo),
            song,
            now: unsafe { GetLocalTime() },
            name,
            tasks,
            entry: String::new(),
            timer: None,
            finished: false,
            demo,
            hide_taskbar: !demo && !shell::load("taskbar.txt").iter().any(|x| x == "native"),
            auto_hide: demo || !shell::load("autohide.txt").iter().any(|v| v == "pinned"),
            lifted: !demo
                && shell::load("position.txt")
                    .first()
                    .is_some_and(|v| v == "raised"),
            motion,
            note: String::new(),
            shortcut: false,
            key_available: false,
            icons: None,
            requested: Default::default(),
        }
    }
    pub fn index(&mut self, apps: Vec<Item>, files: Vec<Item>) {
        self.groups.clear();
        self.apps = apps;
        self.requested.clear();
        self.files = files;
        self.prior_dock = None;
        self.dock = self.defaults();
        if !self.demo {
            if let Ok(saved) = std::fs::read_to_string(shell::data_file("dock.txt")) {
                // An empty file means the user explicitly unpinned every app.
                self.dock.clear();
                for name in saved.lines() {
                    if let Some(i) = self.apps.iter().position(|a| a.name == name) {
                        if !self.dock.contains(&i) && self.dock.len() < 9 {
                            self.dock.push(i)
                        }
                    }
                }
            }
        }
        self.ordered = (0..self.apps.len()).collect();
        self.ordered
            .sort_by_cached_key(|i| self.apps[*i].name.to_lowercase());
        self.regroup();
    }
    pub fn pins(&self) -> Vec<usize> {
        self.dock
            .iter()
            .copied()
            .chain((0..self.apps.len()).filter(|i| !self.dock.contains(i)))
            .take(18)
            .collect()
    }
    pub fn defaults(&self) -> Vec<usize> {
        (0..self.apps.len().min(9)).collect()
    }
    pub fn pin_label(&self, app: usize) -> String {
        if self.dock.contains(&app) {
            "Unpin from dock".to_owned()
        } else if self.dock.len() == 9 {
            format!("Replace {} on dock", self.apps[self.dock[8]].name)
        } else {
            "Pin to dock".to_owned()
        }
    }
    pub fn pin(&mut self, i: usize) {
        if i >= self.apps.len() {
            return;
        }
        self.prior_dock = Some(self.dock.clone());
        if self.dock.contains(&i) {
            self.dock.retain(|&j| j != i);
        } else if self.dock.len() < 9 {
            self.dock.push(i);
        } else {
            // Full dock: replace just the named last app. Other slots stay put.
            self.dock[8] = i;
        }
        self.save_order();
    }
    pub fn undo_dock(&mut self) {
        if let Some(prev) = self.prior_dock.take() {
            self.dock = prev;
            self.save_order();
        }
    }
    pub fn reset_dock(&mut self) {
        self.prior_dock = Some(std::mem::replace(
            &mut self.dock,
            (0..self.apps.len().min(9)).collect(),
        ));
        self.save_order();
    }
    pub fn reorder(&mut self, app: usize, delta: i32) {
        if let Some(i) = self.dock.iter().position(|&n| n == app) {
            let j = (i as i32 + delta).clamp(0, self.dock.len() as i32 - 1) as usize;
            if i == j {
                return;
            }
            self.prior_dock = Some(self.dock.clone());
            self.dock.swap(i, j);
            self.save_order();
        }
    }
    fn save_order(&mut self) {
        let names: Vec<_> = self
            .dock
            .iter()
            .map(|&i| self.apps[i].name.clone())
            .collect();
        if !self.demo && !shell::save("dock.txt", &names) {
            self.note = "Could not save dock".into();
        }
    }
    pub fn clock(&self) -> String {
        format!("{:02}:{:02}", self.now.wHour, self.now.wMinute)
    }
    pub fn date(&self) -> String {
        format!(
            "{}, {} {}",
            DAYS[self.now.wDayOfWeek as usize],
            MONTHS[self.now.wMonth as usize - 1],
            self.now.wDay
        )
    }
    pub fn remaining(&self) -> Option<String> {
        self.timer.map(|(until, _)| {
            let s = until.saturating_duration_since(Instant::now()).as_secs() + 1;
            format!("{:02}:{:02}", s / 60, s % 60)
        })
    }
    pub fn focus(&mut self, seconds: u64) {
        self.finished = false;
        if self.timer.is_some_and(|(_, s)| s == seconds) {
            self.timer = None;
        } else {
            self.timer = Some((Instant::now() + Duration::from_secs(seconds), seconds));
        }
    }
    pub fn tick(&mut self) {
        self.now = unsafe { GetLocalTime() };
        if self.timer.is_some_and(|(t, _)| Instant::now() >= t) {
            self.timer = None;
            self.finished = true;
        }
    }
    pub fn refresh_windows(&mut self) -> bool {
        if self.demo {
            return false;
        }
        self.update_windows(shell::windows())
    }
    pub fn update_windows(&mut self, mut next: Vec<Window>) -> bool {
        // Z-order changes on every switch. Keep groups and previews in a fixed
        // order while a window lives, and append newly opened ones at the end.
        next.sort_by_key(|w| {
            self.wins
                .iter()
                .position(|old| old.hwnd == w.hwnd && old.pid == w.pid)
                .unwrap_or(usize::MAX)
        });
        let changed = next.len() != self.wins.len()
            || next
                .iter()
                .zip(&self.wins)
                .any(|(a, b)| (a.hwnd, a.pid, &a.exe) != (b.hwnd, b.pid, &b.exe));
        self.wins = next;
        if changed {
            self.regroup();
        }
        changed
    }
    pub fn regroup(&mut self) {
        let mut prior = std::mem::take(&mut self.groups);
        let mut groups: Vec<Group> = self.dock.iter().copied().map(Group::installed).collect();
        for (n, w) in self.wins.iter().enumerate() {
            let app = self
                .dock
                .iter()
                .copied()
                .find(|&i| self.apps[i].matches(w))
                .or_else(|| self.apps.iter().position(|a| a.matches(w)));
            let key = if let Some(i) = app {
                GroupKey::Catalog(i)
            } else if !w.path.is_empty() {
                GroupKey::External(w.path.to_lowercase())
            } else {
                GroupKey::External(format!("{}:{}", w.exe, w.pid))
            };
            let slot = groups.iter().position(|g| g.key == key).unwrap_or_else(|| {
                let extra = if app.is_none() {
                    let saved = prior
                        .iter_mut()
                        .find(|g| g.key == key)
                        .and_then(|g| g.extra.take());
                    Some(saved.unwrap_or_else(|| {
                        if let Some(r) = &self.icons {
                            if !w.path.is_empty() {
                                let _ = r.send(shell::Request::File(w.path.clone()));
                            }
                        }
                        w.fallback()
                    }))
                } else {
                    None
                };
                groups.push(Group {
                    key,
                    extra,
                    wins: vec![],
                });
                groups.len() - 1
            });
            groups[slot].wins.push(n);
        }
        groups[self.dock.len()..].sort_by_key(|g| {
            prior
                .iter()
                .position(|old| old.key == g.key)
                .unwrap_or(usize::MAX)
        });
        self.groups = groups;
        self.request_icons(self.groups.iter().filter_map(Group::catalog).collect());
    }
    pub fn accept_extra(&mut self, path: &str, picture: Picture) -> bool {
        if let Some(app) = self
            .groups
            .iter_mut()
            .filter_map(|g| g.extra.as_mut())
            .find(|a| a.path == path)
        {
            app.image = picture;
            true
        } else {
            false
        }
    }
    pub fn group(&self, slot: usize) -> Option<&Group> {
        self.groups.get(slot.checked_sub(1)?)
    }
    pub fn label(&self, t: Target) -> (&str, &str) {
        match t {
            Target::App(i) => (&self.apps[i].name, "App"),
            Target::Window(i) => (&self.wins[i].name, "Open window"),
            Target::File(i) => (
                &self.files[i].name,
                if self.files[i].path.ends_with(".lnk") {
                    "Recent item"
                } else {
                    "Folder"
                },
            ),
            Target::Setting(i) => (SETTINGS[i].0, "Settings"),
            Target::Web => (&self.query, "Search the web"),
        }
    }
    pub fn search(&mut self) {
        let q = self.query.trim().to_lowercase();
        let mut hits = vec![];
        for (kind, items) in [
            self.apps.len(),
            self.wins.len(),
            SETTINGS.len(),
            self.files.len(),
        ]
        .into_iter()
        .enumerate()
        {
            for i in 0..items {
                let t = match kind {
                    0 => Target::App(i),
                    1 => Target::Window(i),
                    2 => Target::Setting(i),
                    _ => Target::File(i),
                };
                let name = self.label(t).0.to_lowercase();
                let alias = if let Target::Setting(id) = t {
                    crate::quick::alias(SETTINGS[id].1, &q)
                } else {
                    false
                };
                let score = if name == q || alias {
                    0
                } else if name.starts_with(&q) {
                    1
                } else if name.split_whitespace().any(|s| s.starts_with(&q)) {
                    2
                } else if name.contains(&q) {
                    3
                } else {
                    continue;
                };
                hits.push(((score, kind, name.len()), t));
            }
        }
        hits.sort_by_key(|h| h.0);
        self.results = hits.into_iter().take(6).map(|v| v.1).collect();
        self.results.push(Target::Web);
        self.selected = 0;
    }
    pub fn prefetch_library(&mut self) {
        self.request_icons(self.ordered.iter().copied().take(36).collect());
    }
    pub fn ensure_icons(&mut self) {
        let mut visible = match self.mode {
            Mode::All => self
                .ordered
                .iter()
                .skip(self.page as usize * 36)
                .take(36)
                .copied()
                .collect(),
            Mode::Search => self
                .results
                .iter()
                .filter_map(|&t| {
                    if let Target::App(i) = t {
                        Some(i)
                    } else {
                        None
                    }
                })
                .collect(),
            _ => self.pins(),
        };
        visible.extend(self.groups.iter().filter_map(Group::catalog));
        self.request_icons(visible);
    }
    fn request_icons(&mut self, visible: Vec<usize>) {
        if self.ordered.is_empty() {
            return;
        }
        let mut needed = vec![];
        for i in visible {
            let a = &self.apps[i];
            if a.image.w == 0 && self.requested.insert(i) {
                needed.push(i);
            }
        }
        if !needed.is_empty() {
            if let Some(r) = &self.icons {
                let _ = r.send(shell::Request::Catalog(needed));
            }
        }
    }
    pub fn trim_icons(&mut self) {
        let mut keep = self.pins();
        keep.extend(self.groups.iter().filter_map(Group::catalog));
        for (i, a) in self.apps.iter_mut().enumerate() {
            if !keep.contains(&i) && a.image.w > 0 {
                a.image = Picture::default();
                self.requested.remove(&i);
            }
        }
    }
    pub fn accept_icons(&mut self, batch: Vec<(usize, Picture)>) {
        for (i, pic) in batch {
            if let Some(a) = self.apps.get_mut(i) {
                a.image = pic;
            }
        }
        // Bound the cache when paging through very large libraries.
        if self.apps.iter().filter(|a| a.image.w > 0).count() > 84 {
            let mut keep = self.pins();
            keep.extend(self.groups.iter().filter_map(Group::catalog));
            keep.extend(self.ordered.iter().skip(self.page as usize * 36).take(36));
            keep.extend(self.results.iter().filter_map(|t| {
                if let Target::App(i) = t {
                    Some(*i)
                } else {
                    None
                }
            }));
            for (i, a) in self.apps.iter_mut().enumerate() {
                if !keep.contains(&i) {
                    a.image = Picture::default();
                    self.requested.remove(&i);
                }
            }
        }
    }
}
pub fn web(q: &str) -> String {
    let mut out = "https://www.google.com/search?q=".to_string();
    for c in q.bytes() {
        if c.is_ascii_alphanumeric() {
            out.push(c as char);
        } else {
            out.push_str(&format!("%{c:02X}"));
        }
    }
    out
}
pub fn week(t: SYSTEMTIME) -> [u16; 7] {
    let month = t.wMonth as usize;
    let year = t.wYear;
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    std::array::from_fn(|i| {
        let d = t.wDay as i32 + i as i32 - t.wDayOfWeek as i32;
        (if d < 1 {
            d + days[(month + 10) % 12]
        } else if d > days[month - 1] {
            d - days[month - 1]
        } else {
            d
        }) as u16
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn running_apps_do_not_edit_pins_or_follow_z_order() {
        let mut s = State::new(true, true);
        s.apps = vec![
            Item::new("File Explorer", "explorer.exe"),
            Item::new("Terminal", "terminal"),
        ];
        s.dock = vec![0];
        let a = window(1, "windowsterminal");
        let b = window(2, "windowsterminal");
        let c = window(3, "studio");
        let d = window(4, "explorer");
        assert!(s.update_windows(vec![a.clone(), c.clone(), b.clone(), d.clone()]));
        assert_eq!(s.groups.len(), 3);
        assert_eq!(s.groups[0].wins.len(), 1);
        assert_eq!(s.groups[1].catalog(), Some(1));
        assert_eq!(s.groups[1].wins, vec![0, 2]);
        assert_eq!(s.groups[2].item(&s).name, "studio");
        assert!(!s.update_windows(vec![d, c.clone(), b.clone(), a]));
        assert_eq!(s.groups[1].wins, vec![0, 2]);
        assert!(s.update_windows(vec![b, c.clone()]));
        assert!(s.groups[0].wins.is_empty());
        assert_eq!(s.groups[1].wins.len(), 1);
        assert!(s.update_windows(vec![c]));
        assert_eq!(s.groups.len(), 2);
        assert!(s.update_windows(vec![]));
        assert_eq!(s.groups.len(), 1);
        assert_eq!(s.dock, vec![0]);
    }
    fn window(id: usize, exe: &str) -> Window {
        Window {
            hwnd: windows::Win32::Foundation::HWND(id as *mut _),
            pid: id as u32,
            name: "same title".into(),
            exe: exe.into(),
            path: format!(r"C:\Test\{exe}.exe"),
        }
    }
    #[test]
    fn all_windows_remain_accessible_beyond_the_first_page() {
        let mut s = State::new(true, true);
        s.dock.clear();
        s.update_windows((1..=12).map(|i| window(i, "windowsterminal")).collect());
        assert_eq!(s.groups.len(), 1);
        assert_eq!(s.groups[0].wins.len(), 12);
        assert_eq!(
            s.groups[0]
                .wins
                .chunks(5)
                .map(|v| v.len())
                .collect::<Vec<_>>(),
            vec![5, 5, 2]
        );
        assert_eq!(s.groups[0].item(&s).name, "Terminal");
    }
    #[test]
    fn large_sets_wrap_without_overlapping_widgets() {
        for mode in [Mode::Bar, Mode::Day, Mode::Home, Mode::All, Mode::Search] {
            for width in [1420., 1440., 1536., 2250.] {
                for n in 0..101 {
                    let l = Layout::new(width, 807., mode).with_pins(n);
                    assert!(l.date.x >= 10. && l.desk.x + l.desk.w <= width - 10.);
                    assert!(l.media.x + l.media.w < l.apps.x && l.apps.x + l.apps.w < l.cpu.x);
                    assert!(
                        l.date.x + l.date.w < l.status.x && l.status.x + l.status.w < l.media.x
                    );
                    assert!((l.full_date().x - (width - l.desk.x - l.desk.w)).abs() <= 1.);
                    assert!(l.cpu.x + l.cpu.w < l.desk.x);
                    assert_eq!(l, l.with_pins(n));
                    if mode != Mode::Bar {
                        assert!(l.main.y + l.main.h < l.media.y);
                    }
                    if mode == Mode::Day {
                        assert!(
                            l.main.y + l.main.h <= l.apps.y - 9.
                                || l.main.x + l.main.w <= l.apps.x - 10.
                        );
                    }
                    for i in 0..=n {
                        let a = l.icon(i);
                        assert_eq!(l.dock(a.x + 16., a.y + 20.), Some(i));
                        assert!(l.apps.has(a.x + 16., a.y + 20.));
                    }
                }
            }
        }
    }
    #[test]
    fn day_retracts_only_the_clock_side_of_the_pill() {
        for n in 0..50 {
            let idle = Layout::new(1440., 807., Mode::Bar).with_pins(n);
            let day = Layout::new(1440., 807., Mode::Day).with_pins(n);
            assert_eq!(idle.date, day.full_date());
            assert_eq!(idle.media, day.media);
            assert_eq!(idle.apps, day.apps);
            assert_eq!(idle.status, day.status);
            assert_eq!(idle.date.x + idle.date.w, day.date.x + day.date.w);
            assert!(idle.date.x < day.date.x);
        }
    }
    #[test]
    fn week_wraps() {
        let t = SYSTEMTIME {
            wYear: 2024,
            wMonth: 3,
            wDay: 1,
            wDayOfWeek: 5,
            ..Default::default()
        };
        assert_eq!(week(t), [25, 26, 27, 28, 29, 1, 2]);
    }
    #[test]
    fn escape_search() {
        assert_eq!(web("a&b ?"), "https://www.google.com/search?q=a%26b%20%3F");
    }
    #[test]
    fn year_rollover() {
        let t = SYSTEMTIME {
            wYear: 2027,
            wMonth: 1,
            wDay: 1,
            wDayOfWeek: 5,
            ..Default::default()
        };
        assert_eq!(week(t), [27, 28, 29, 30, 31, 1, 2]);
    }
    #[test]
    fn search_orders_exact_before_prefix() {
        let mut s = State::new(true, true);
        s.index(
            vec![
                Item::new("Paint edition", "first"),
                Item::new("Paint", "second"),
            ],
            vec![],
        );
        s.query = "PAINT".into();
        s.search();
        assert_eq!(s.results, vec![Target::App(1), Target::App(0), Target::Web]);
        for (query, route) in [
            ("display", "glint:display"),
            ("volume", "glint:sound"),
            ("WiFi", "glint:wifi"),
            ("bt", "glint:bluetooth"),
            ("mixer", "glint:mixer"),
            ("microphone", "glint:sound"),
        ] {
            s.query = query.into();
            s.search();
            let Target::Setting(i) = s.results[0] else {
                panic!("Missing settings result for {query}")
            };
            assert_eq!(SETTINGS[i].1, route);
        }
    }
    #[test]
    fn pin_survives_reordering() {
        let mut s = State::new(true, true);
        s.index(
            (0..19).map(|i| Item::new(&format!("app{i}"), "")).collect(),
            vec![],
        );
        s.pin(14);
        assert_eq!(s.pins()[8], 14);
        assert_eq!(&s.dock[..8], &[0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(s.dock.len(), 9);
        s.pin(14);
        assert!(!s.dock.contains(&14));
        assert_eq!(s.dock.len(), 8);
        s.undo_dock();
        assert_eq!(s.dock[8], 14);
        s.reorder(14, -1);
        assert_eq!(s.dock[7], 14);
        s.undo_dock();
        assert_eq!(s.dock[8], 14);
        s.reset_dock();
        assert_eq!(s.dock, s.defaults());
        let mut all = s.pins();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), 18);
    }
    #[test]
    fn timers_toggle_and_expire() {
        let mut s = State::new(true, true);
        s.focus(300);
        assert!(s.remaining().is_some());
        s.focus(300);
        assert!(s.remaining().is_none());
        s.focus(0);
        s.tick();
        assert!(s.finished && s.timer.is_none());
    }
    #[test]
    fn icon_hitboxes_keep_their_positions() {
        for m in [Mode::Bar, Mode::Day, Mode::Home, Mode::Search] {
            let l = Layout::new(1440., 807., m);
            for i in 0..10 {
                let a = l.icon(i);
                assert_eq!(l.dock(a.x + 16., a.y + 15.), Some(i));
            }
            assert_eq!(l.dock(l.main.x + 1., l.main.y + 1.), None);
        }
    }
    #[test]
    fn no_phantom_slots_when_dock_shrinks() {
        for n in 0..=9 {
            let l = Layout::new(1440., 807., Mode::Bar).with_pins(n);
            let tail = l.icon(n);
            assert_eq!(l.dock(tail.x + 16., tail.y + 20.), Some(n));
            assert_eq!(l.dock(tail.x + 48., tail.y + 20.), None);
            assert_eq!(l.cpu.x, l.apps.x + l.apps.w + 9.);
        }
    }
    #[test]
    fn fits() {
        for w in [1420., 1440., 1536., 1920., 2500.] {
            for m in [Mode::Bar, Mode::Day, Mode::Home, Mode::All, Mode::Search] {
                let l = Layout::new(w, 803., m);
                assert!(l.date.x > 0. && l.desk.x + l.desk.w < w && l.main.y > 0.);
            }
        }
    }
}
