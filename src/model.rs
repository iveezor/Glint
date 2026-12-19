use crate::{
    paint::*,
    shell::{self, Item, Music, Stats, Window},
};
use std::time::{Duration, Instant};
use windows::Win32::{
    Foundation::{HWND, SYSTEMTIME},
    System::SystemInformation::GetLocalTime,
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Bar,
    Home,
    All,
    Search,
    Day,
    Workspace,
    Suite(crate::suite::ui_surface::SuitePanelTab),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    App(usize),
    File(usize),
    Window(usize),
    Setting(usize),
    SuiteAnswer,
    SuiteFeature(crate::suite::FeatureId),
    SuiteFile(usize),
    Web,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Action {
    #[default]
    None,
    Show(Mode),
    Run(Target),
    Suite(crate::suite::ui_surface::SuiteUiCmd),
    Pin(usize),
    Dock(usize),
    Page(i32),
    Desk,
    Media(i8),
    Lift,
    Focus(u64),
    Soundscape,
    Workspace,
    Expose,
    WidgetTab(usize),
    Widget(usize),
    Done(usize),
    Entry,
    FocusEntry,
    ToggleNotices,
    HideNotice,
    ClearAllNotices,
    Exit,
    Hide,
    Motion,
    Setup,
    AutoUpdate,
    AutoHide,
    WindowsBar,
    Activity,
    Desktop(crate::desktop::Tool),
    Date(crate::calendar::Change),
    Control(crate::quick::Command),
    WinKey,
    Back,
    UndoDock,
    DefaultDock,
    Dismiss,
    CloseWin(usize),
    CloseTask(usize),
    Preview(usize),
    PreviewPage(i32),
    Open(&'static str),
}
pub const SETTINGS: &[(&str, &str)] = &[
    ("Quick settings", "glint:quick"),
    ("Calendar", "glint:calendar"),
    ("Desktop tools", "glint:tools"),
    ("Notification center", "glint:notifications"),
    ("Tray icons", "glint:tray"),
    ("Task view and desktops", "glint:tasks"),
    ("Desktop widgets", "glint:widgets"),
    ("Clipboard history", "glint:clipboard"),
    ("Cast to a display", "glint:cast"),
    ("Power options", "glint:shutdown"),
    ("Wi-Fi", "glint:wifi"),
    ("Bluetooth", "glint:bluetooth"),
    ("Sound & volume", "glint:sound"),
    ("Volume mixer", "glint:mixer"),
    ("Displays & brightness", "glint:display"),
    ("Power & battery", "glint:power"),
    ("Phone transfer", "glint:phone"),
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
    ("Keyboard language", "ms-settings:keyboard"),
    ("On-screen keyboard", "ms-settings:easeofaccess-keyboard"),
    ("Date and time", "ms-settings:dateandtime"),
    ("Account info", "ms-settings:yourinfo"),
    ("Sign-in options", "ms-settings:signinoptions"),
    ("Default apps", "ms-settings:defaultapps"),
    ("Clipboard settings", "ms-settings:clipboard"),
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bay {
    Clock,
    Status,
    Center,
    Activity,
    Desktop,
}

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
    pub mode: Mode,
}
impl Layout {
    pub fn new(width: f32, bottom: f32, mode: Mode) -> Self {
        let (w, h) = match mode {
            Mode::Bar => (324., 42.),
            Mode::Home | Mode::All | Mode::Search => (642., 634.),
            Mode::Day => (416., 700.),
            Mode::Workspace => (416., 548.),
            Mode::Suite(_) => crate::suite::ui_surface::suite_panel_size(width, bottom),
        };
        let y = bottom.floor();
        let datew = if matches!(mode, Mode::Day | Mode::Workspace) {
            90.
        } else {
            204.
        };
        Self {
            date: b(0., y - 35., datew, 35.),
            status: b(0., y - 35., 130., 35.),
            media: b(0., y - 42., 324., 42.),
            main: b(0., y - h, w, h),
            apps: b(0., y - 35., 338., 35.),
            cpu: b(0., y - 35., 110., 35.),
            desk: b(0., y - 35., 80., 35.),
            slots: 10,
            cols: 10,
            width,
            mode,
        }
        .with_pins(9)
    }
    pub fn quick(self) -> Box2 {
        b(self.status.x + 32., self.status.y, 98., 35.)
    }
    pub fn tools(self) -> Box2 {
        b(self.status.x, self.status.y, 32., 35.)
    }
    pub fn clock(self) -> Box2 {
        let full = self.full_date();
        b(self.date.x, full.y, (self.date.w - 84.).max(0.), 35.)
    }
    pub fn battery(self) -> Box2 {
        let full = self.full_date();
        let w = if self.date.w < 144. { self.date.w } else { 84. };
        b(full.x + 204. - w, full.y, w, 35.)
    }
    pub fn full_date(&self) -> Box2 {
        b(self.date.x + self.date.w - 204., self.date.y, 204., 35.)
    }
    // Every view uses the same grid of running apps. A launcher transition
    // only slides the strip, never reallocates or reorders its icons.
    pub fn with_pins(mut self, count: usize) -> Self {
        let fixed = 204. + 130. + 324. + 110. + 80. + 5. * 9.;
        let max = (((self.width - fixed - 24. - 18.) / 32.).floor() as usize).max(1);
        self.slots = count + 1;
        let rows = self.slots.div_ceil(max);
        self.cols = if rows == 1 {
            self.slots
        } else {
            self.slots.div_ceil(rows).max(10).min(max)
        };
        let y = self.apps.y + self.apps.h;
        let h = 35. + 38. * (rows - 1) as f32;
        let grid = self.cols as f32 * 32. + 18.;
        let rail = grid
            .max((self.width * 0.35).round().clamp(420., 580.))
            .min((self.width - 590.).max(grid));
        let x = ((self.width - rail) * 0.5).round();
        // Orbit keeps the app row centered on the display. No part of Today
        // consumes a slot or shifts the icons when the active activity changes.
        self.apps = b(x, y - h, rail, h);
        self.media = b(x + (rail - 324.) * 0.5, y - h - 42., 324., 42.);
        self.status = b(x - 144., y - 35., 130., 35.);
        self.date = b(self.status.x - 144., y - 35., 144., 35.);
        self.cpu = b(x + rail + 14., y - 35., 110., 35.);
        self.desk = b(self.cpu.x + 110., y - 35., 80., 35.);
        if self.mode == Mode::Bar {
            self.main = self.media;
        } else {
            // The open Studio and launcher need the extra horizontal room.
            // Fold the app gutters away while retaining every live icon.
            self.apps.w = grid;
            self.date.w = 204.;
            let (mut next, body) = self.expand(Bay::Center, self.main.w, self.main.h);
            next.main = body;
            return next;
        }
        self
    }

    pub fn orbit(self) -> bool {
        self.mode == Mode::Bar
            && self.status.x == self.date.x + self.date.w
            && self.cpu.x == self.apps.x + self.apps.w + 14.
            && self.desk.x == self.cpu.x + self.cpu.w
    }

    /// Extra reach above a single app row, including Orbit's raised tab.
    pub fn hover_lift(self) -> f32 {
        self.apps.y + self.apps.h - self.apps.y.min(self.media.y) - 35.
    }

    pub fn pitch(self) -> f32 {
        ((self.apps.w - 18.) / self.cols as f32).clamp(32., 44.)
    }

    pub fn grid_start(self) -> f32 {
        self.apps.x + (self.apps.w - self.cols as f32 * self.pitch()) * 0.5
    }

    pub fn bay(self, owner: Bay) -> Box2 {
        match owner {
            Bay::Clock => self.date,
            Bay::Status => self.status,
            Bay::Center => self.media,
            Bay::Activity => self.cpu,
            Bay::Desktop => self.desk,
        }
    }

    // Lay out the *expanded* pill in the row. Its compact visual remains
    // anchored to its original coordinates throughout the morph. Every other
    // pill gets a new position, and the bottom of the page stays on the dock.
    pub fn expand(mut self, owner: Bay, w: f32, h: f32) -> (Self, Box2) {
        let bottom = self.apps.y + self.apps.h;
        let ordinary = [
            self.date,
            self.status,
            self.media,
            self.apps,
            self.cpu,
            self.desk,
        ];
        let which = match owner {
            Bay::Clock => 0,
            Bay::Status => 1,
            Bay::Center => 2,
            Bay::Activity => 4,
            Bay::Desktop => 5,
        };
        let mut widths = ordinary.map(|a| a.w);
        widths[which] = w;
        if which != 2 {
            widths[2] = 0.;
        }
        let available = self.width - 20.;
        let min_span = |v: &[f32; 6]| {
            v.iter().sum::<f32>() + 6. * (v.iter().filter(|x| **x > 0.).count() - 1) as f32
        };
        if which != 0
            && (matches!(self.mode, Mode::Day | Mode::Workspace) || min_span(&widths) > available)
        {
            widths[0] = 90.;
        }
        // In a crowded row, keep all app slots accessible at their original
        // DPI. Move the end controls into the space above the apps as needed.
        let mut upper = false;
        let mut folded = false;
        if min_span(&widths) > available {
            upper = true;
            if which != 5 {
                widths[5] = 0.;
            }
            if which != 4 {
                widths[4] = 0.;
            }
        }
        if min_span(&widths) > available && which != 0 && which != 1 {
            folded = true;
            widths[0] = 130.;
            widths[1] = 0.;
        }
        let gaps = (widths.iter().filter(|v| **v > 0.).count() - 1) as f32;
        let used = widths.iter().sum::<f32>();
        // A dense Today row needs to retain the middle of the raised tab
        // under the pointer as the desktop panel opens.
        let gap_limit = if matches!(self.mode, Mode::Day | Mode::Workspace)
            && used + 5. * 9. > self.width - 90.
        {
            6.
        } else {
            9.
        };
        let gap = ((available - used) / gaps).clamp(5., gap_limit).floor();
        let room = (self.width - used - gap * gaps).max(0.);
        let clock_bias = if matches!(self.mode, Mode::Day | Mode::Workspace) {
            114f32.min((room - 20.).max(0.))
        } else {
            0.
        };
        let mut x = ((room + clock_bias) * 0.5).round();
        let mut cells = ordinary;
        let mut body = Box2::default();
        for (i, width) in widths.into_iter().enumerate() {
            if width == 0. {
                continue;
            }
            if i == which {
                body = b(x, bottom - h, w, h);
            } else {
                cells[i].x = x;
                if i == 0 {
                    cells[i].w = width;
                }
            }
            x += width + gap;
        }
        if folded {
            cells[1].x = cells[0].x;
            cells[1].y = bottom - 79.;
            cells[0].x += 20.;
            cells[0].w = 90.;
        }
        if upper {
            let up_w = [5, 4]
                .into_iter()
                .filter(|&i| i != which)
                .map(|i| cells[i].w)
                .sum::<f32>()
                + if which != 4 && which != 5 { 9. } else { 0. };
            let mut edge = (cells[3].x + cells[3].w).min(self.width - 8.);
            let mut y = cells[3].y - if which == 2 { 55. } else { 98. };
            let hits_body = |edge: f32, y: f32| {
                let left = edge - up_w;
                left < body.x + body.w && edge > body.x && y < body.y + body.h && y + 35. > body.y
            };
            if y < 10. {
                // Exceptionally tall app grids can use the opposite wing.
                let anchor = if which == 2 { body.x } else { cells[2].x };
                y = bottom - 127.;
                edge = (anchor - 9.).min(self.width - 8.);
                if edge - up_w < 8. || hits_body(edge, y) {
                    y = (body.y - 44.).max(8.);
                    edge = (body.x + body.w).min(self.width - 8.).max(up_w + 8.);
                }
            } else if hits_body(edge, y) {
                let above_body = (body.y - 44.).min(cells[3].y - 44.);
                if above_body >= 8. {
                    y = above_body;
                } else {
                    let left_edge = (body.x - 9.).min(self.width - 8.);
                    if left_edge - up_w >= 8. && !hits_body(left_edge, bottom - 127.) {
                        edge = left_edge;
                        y = bottom - 127.;
                    }
                }
            }
            for i in [5, 4] {
                if i == which {
                    continue;
                }
                edge -= cells[i].w;
                cells[i].x = edge;
                cells[i].y = y;
                edge -= 9.;
            }
        }
        [
            self.date,
            self.status,
            self.media,
            self.apps,
            self.cpu,
            self.desk,
        ] = cells;
        if which != 2 {
            self.media.x = self.apps.x + (self.apps.w - self.media.w) * 0.5;
            self.media.y = self.apps.y - self.media.h;
        }
        if self.mode == Mode::Bar {
            self.main = self.media;
        }
        (self, body)
    }

    pub fn icon(&self, i: usize) -> Box2 {
        b(
            self.grid_start() + self.pitch() * (i % self.cols) as f32 + (self.pitch() - 32.) * 0.5,
            self.apps.y - 5. + 38. * (i / self.cols) as f32,
            32.,
            40.,
        )
    }
    pub fn icon_pose(self, i: usize, hover: Option<usize>) -> (Box2, f32) {
        let slot = self.icon(i);
        let selected = hover.filter(|&j| j / self.cols == i / self.cols);
        let distance = selected.map_or(usize::MAX, |j| i.abs_diff(j));
        let dir = if selected.is_some_and(|j| i < j) {
            -1.
        } else {
            1.
        };
        let (scale, dx, dy) = if i < self.cols {
            match distance {
                0 => (1.18, 0., -0.4),
                1 => (1.026, 1.45, 0.),
                2 => (1.012, 0.55, 0.),
                _ => (1., 0., 0.),
            }
        } else {
            // The next row must leave the running markers above it visible.
            match distance {
                0 => (1.12, 0., 0.),
                1 => (1.045, 1.6, 0.),
                _ => (1., 0., 0.),
            }
        };
        (b(slot.x + 2. + dx * dir, slot.y + 7. + dy, 28., 28.), scale)
    }
    pub fn lifted(self, i: usize) -> Box2 {
        let (a, k) = self.icon_pose(i, Some(i));
        b(
            a.x + (1. - k) * a.w * 0.5,
            a.y + (1. - k) * a.h,
            a.w * k,
            a.h * k,
        )
    }
    pub fn dock(&self, x: f32, y: f32) -> Option<usize> {
        if self.orbit() && y < self.apps.y {
            return None;
        }
        (0..self.slots).rev().find(|&i| {
            let mut slot = self.icon(i);
            slot.x -= (self.pitch() - 32.) * 0.5;
            slot.w = self.pitch();
            slot.has(x, y)
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum GroupKey {
    Catalog(usize),
    External(String),
}
pub struct Group {
    pub(crate) key: GroupKey,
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
pub struct DockSnapshot {
    pins: Vec<usize>,
    groups: Vec<GroupKey>,
}

pub struct State {
    pub widgets: crate::widgets::Prefs,
    pub calendar: crate::calendar::Date,
    pub quick: crate::quick::Controls,
    pub mode: Mode,
    pub apps: Vec<Item>,
    pub files: Vec<Item>,
    pub wins: Vec<Window>,
    pub active_hwnd: HWND,
    pub dock: Vec<usize>,
    pub groups: Vec<Group>,
    pub prior_dock: Option<DockSnapshot>,
    pub ordered: Vec<usize>,
    pub hot: Action,
    pub query: String,
    pub results: Vec<Target>,
    pub selected: usize,
    pub page: i32,
    pub stats: Stats,
    pub song: Music,
    pub toast: Option<crate::notifications::Notice>,
    pub pending_notices: usize,
    pub welcome: bool,
    pub auto_update: Option<bool>,
    pub alerts: bool,
    pub access: crate::notifications::Access,
    pub now: SYSTEMTIME,
    pub name: String,
    pub tasks: Vec<String>,
    pub entry: crate::typing::Field,
    pub timer: Option<(Instant, u64)>,
    pub soundscape: crate::focus::Sound,
    pub browsing_month: bool,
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
    pub suite_ui: crate::suite::ui_surface::SuiteUiSnapshot,
    requested: std::collections::HashSet<usize>,
}
impl State {
    pub fn new(demo: bool, motion: bool) -> Self {
        let stats = if demo {
            Stats::demo()
        } else {
            let mut stats = Stats::default();
            stats.sample();
            stats
        };
        let name = if demo {
            "Alex".into()
        } else {
            crate::setup::display_name()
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
            Music::demo()
        } else {
            Music::default()
        };
        let now = unsafe { GetLocalTime() };
        Self {
            widgets: crate::widgets::Prefs::new(demo),
            mode: Mode::Bar,
            apps: shell::fallback(),
            files: vec![],
            wins: vec![],
            active_hwnd: HWND::default(),
            dock: (0..6).collect(),
            groups: (0..6).map(Group::installed).collect(),
            prior_dock: None,
            ordered: (0..6).collect(),
            hot: Action::None,
            query: String::new(),
            results: vec![],
            selected: 0,
            page: 0,
            stats,
            quick: crate::quick::Controls::new(demo),
            song,
            toast: None,
            pending_notices: 0,
            welcome: false,
            auto_update: if demo {
                None
            } else {
                crate::update::preference()
            },
            alerts: demo || shell::load("notifications.txt").iter().any(|x| x == "on"),
            access: crate::notifications::Access::Checking,
            now,
            calendar: now.into(),
            name,
            tasks,
            entry: crate::typing::Field::default(),
            timer: None,
            soundscape: Default::default(),
            browsing_month: false,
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
            suite_ui: crate::suite::ui_surface::SuiteUiSnapshot::default(),
            requested: Default::default(),
        }
    }

    pub fn index(&mut self, apps: Vec<Item>, files: Vec<Item>) {
        self.groups.clear();
        self.results.clear();
        self.selected = 0;
        self.hot = Action::None;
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
        let max_page = self.ordered.len().saturating_sub(1) / 36;
        self.page = (self.page.max(0) as usize).min(max_page) as i32;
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
        self.remember_dock();
        if self.dock.contains(&i) {
            self.dock.retain(|&j| j != i);
        } else if self.dock.len() < 9 {
            self.dock.push(i);
        } else {
            // Full dock: replace just the named last app. Other slots stay put.
            self.dock[8] = i;
        }
        self.apply_pins();
    }
    pub fn undo_dock(&mut self) {
        if let Some(prev) = self.prior_dock.take() {
            let changed = self.dock != prev.pins;
            self.dock = prev.pins;
            self.regroup();
            self.groups.sort_by_key(|g| {
                prev.groups
                    .iter()
                    .position(|k| k == &g.key)
                    .unwrap_or(usize::MAX)
            });
            if changed {
                self.save_order();
            }
        }
    }
    pub fn reset_dock(&mut self) {
        self.remember_dock();
        self.dock = self.defaults();
        self.apply_pins();
    }
    fn apply_pins(&mut self) {
        self.regroup();
        self.groups.sort_by_key(|g| {
            g.catalog()
                .and_then(|i| self.dock.iter().position(|&n| n == i))
                .unwrap_or(usize::MAX)
        });
        self.save_order();
    }
    pub(crate) fn remember_dock(&mut self) {
        self.prior_dock = Some(DockSnapshot {
            pins: self.dock.clone(),
            groups: self.groups.iter().map(|g| g.key.clone()).collect(),
        });
    }
    // Slot 0 is Start. Running-only groups move freely but never become
    // permanent pins. A gesture writes the pin file at most once, on drop.
    pub fn reorder(&mut self, from: usize, to: usize) -> bool {
        if from == to || self.group(from).is_none() || self.group(to).is_none() {
            return false;
        }
        self.remember_dock();
        let moving = self.groups.remove(from - 1);
        self.groups.insert(to - 1, moving);
        let pins: Vec<_> = self
            .groups
            .iter()
            .filter_map(Group::catalog)
            .filter(|i| self.dock.contains(i))
            .collect();
        if pins != self.dock {
            self.dock = pins;
            self.save_order();
        }
        true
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
            let d = until.saturating_duration_since(Instant::now());
            let s = d.as_secs() + u64::from(d.subsec_nanos() > 0);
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
    pub fn sync_clock(&mut self) -> bool {
        self.set_clock(unsafe { GetLocalTime() })
    }
    fn set_clock(&mut self, now: SYSTEMTIME) -> bool {
        use crate::calendar::Date;
        let last = Date::from(self.now);
        let next = Date::from(now);
        let changed =
            last != next || self.now.wHour != now.wHour || self.now.wMinute != now.wMinute;
        if !self.browsing_month && self.calendar == last {
            self.calendar = next;
        }
        self.now = now;
        changed
    }
    pub fn tick(&mut self) {
        // A timer tick must never consume the minute change before the
        // dock and calendar have a chance to redraw.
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
        groups.sort_by_key(|g| {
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
    pub fn active_group(&self) -> Option<usize> {
        if !self.active_hwnd.0.is_null() {
            return self.groups.iter().position(|g| {
                g.wins.iter().any(|&idx| {
                    self.wins
                        .get(idx)
                        .is_some_and(|w| w.hwnd == self.active_hwnd)
                })
            });
        }
        if self.demo && !self.groups.is_empty() {
            return Some(0);
        }
        None
    }
    pub fn sync_foreground(&mut self, hwnd: HWND) -> bool {
        let before = self.active_group();
        self.active_hwnd = hwnd;
        self.active_group() != before
    }
    pub fn window_item(&self, win_idx: usize) -> Option<&Item> {
        self.groups
            .iter()
            .find(|g| g.wins.contains(&win_idx))
            .map(|g| g.item(self))
    }
    pub fn window_catalog(&self, win_idx: usize) -> Option<usize> {
        self.groups
            .iter()
            .find(|g| g.wins.contains(&win_idx))
            .and_then(Group::catalog)
    }
    pub fn label(&self, t: Target) -> (&str, &str) {
        match t {
            Target::App(i) => (&self.apps[i].name, "App"),
            Target::Window(i) => (&self.wins[i].name, "Open window"),
            Target::File(i) => (
                &self.files[i].name,
                if std::path::Path::new(&self.files[i].path)
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
                {
                    "Recent item"
                } else {
                    "Folder"
                },
            ),
            Target::Setting(i) => (SETTINGS[i].0, "Settings"),
            Target::SuiteAnswer => (
                self.suite_ui
                    .palette_answer
                    .as_ref()
                    .map(|a| a.primary.as_str())
                    .unwrap_or(&self.query),
                self.suite_ui
                    .palette_answer
                    .as_ref()
                    .map(|a| a.badge.as_str())
                    .unwrap_or("Instant Answer"),
            ),
            Target::SuiteFeature(fid) => (fid.title(), "Glint 1.0 Feature"),
            Target::SuiteFile(i) => self
                .suite_ui
                .palette_files
                .get(i)
                .map_or(("", "Indexed file"), |(name, parent, _)| {
                    (name.as_str(), parent.as_str())
                }),
            Target::Web => (&self.query, "Search the web"),
        }
    }
    pub fn task_page(&self) -> usize {
        (self.page.max(0) as usize).min(self.tasks.len().saturating_sub(1) / 3)
    }
    pub fn search(&mut self) {
        let q = self.query.trim().to_lowercase();
        if q.is_empty() {
            self.results.clear();
            self.selected = 0;
            return;
        }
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
                    crate::quick::alias_score(SETTINGS[id].1, &q)
                } else {
                    None
                };
                let base = if name == q {
                    Some(0u8)
                } else if name.starts_with(&q) {
                    Some(1)
                } else if name.split_whitespace().any(|s| s.starts_with(&q)) {
                    Some(2)
                } else if name.contains(&q) {
                    Some(3)
                } else {
                    None
                };
                let Some(score) = (match (base, alias) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                }) else {
                    continue;
                };
                hits.push(((score, kind, name.chars().count()), t));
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
                .skip(self.page.max(0) as usize * 36)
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
            if let Some(a) = self.apps.get(i) {
                if a.image.w == 0 && self.requested.insert(i) {
                    needed.push(i);
                }
            }
        }
        if !needed.is_empty() {
            if let Some(r) = &self.icons {
                let _ = r.send(shell::Request::Catalog(needed));
            }
        }
    }
    pub fn trim_icons(&mut self) {
        let mut keep: std::collections::HashSet<usize> = self.pins().into_iter().collect();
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
            let mut keep: std::collections::HashSet<usize> = self.pins().into_iter().collect();
            keep.extend(self.groups.iter().filter_map(Group::catalog));
            if self.mode == Mode::All {
                keep.extend(
                    self.ordered
                        .iter()
                        .skip(self.page.max(0) as usize * 36)
                        .take(36),
                );
            }
            keep.extend(self.results.iter().filter_map(|t| {
                if let Target::App(i) = t {
                    Some(*i)
                } else {
                    None
                }
            }));
            for (i, a) in self.apps.iter_mut().enumerate() {
                if !keep.contains(&i) && a.image.w > 0 {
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
    #[test]
    fn drag_preserves_pins_across_live_groups_and_undo_handles_exits() {
        let mut s = State::new(true, true);
        s.index(
            vec![
                Item::new("File Explorer", "explorer.exe"),
                Item::new("Terminal", "terminal"),
                Item::new("Editor", "editor"),
            ],
            vec![],
        );
        s.pin(1);
        let terminal = window(1, "windowsterminal");
        let live = window(2, "studio");
        s.update_windows(vec![terminal.clone(), live.clone()]);
        let labels = |s: &State| {
            s.groups
                .iter()
                .map(|g| g.item(s).name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            labels(&s),
            ["File Explorer", "Editor", "Terminal", "studio"]
        );
        assert!(s.reorder(4, 2));
        assert_eq!(
            labels(&s),
            ["File Explorer", "studio", "Editor", "Terminal"]
        );
        assert_eq!(s.dock, [0, 2]);
        assert!(s.reorder(1, 4));
        assert_eq!(s.dock, [2, 0]);
        s.update_windows(vec![terminal.clone(), live, window(3, "studio")]);
        assert_eq!(
            labels(&s),
            ["studio", "Editor", "Terminal", "File Explorer"]
        );
        assert_eq!(s.group(1).unwrap().wins.len(), 2);
        s.update_windows(vec![terminal]);
        assert!(!s.reorder(0, 1));
        assert!(!s.reorder(1, 0));
        assert!(!s.reorder(3, 3));
        assert!(!s.reorder(1, 4));
        s.undo_dock();
        assert_eq!(labels(&s), ["File Explorer", "Editor", "Terminal"]);
        assert_eq!(s.dock, [0, 2]);
        s.update_windows(vec![]);
        assert_eq!(labels(&s), ["File Explorer", "Editor"]);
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
    fn explorer_windows_share_the_native_pin() {
        let mut s = State::new(true, true);
        s.index(vec![Item::new("File Explorer", "explorer.exe")], vec![]);
        s.update_windows(vec![window(1, "explorer"), window(2, "explorer")]);
        assert_eq!(s.groups.len(), 1);
        assert_eq!(s.groups[0].wins, vec![0, 1]);
        assert_eq!(s.groups[0].catalog(), Some(0));
    }
    #[test]
    fn home_all_and_search_share_exact_frame_geometry() {
        for width in [1280., 1440., 1920., 2560.] {
            for pins in [0usize, 6, 12] {
                let home = Layout::new(width, 807., Mode::Home).with_pins(pins);
                let all = Layout::new(width, 807., Mode::All).with_pins(pins);
                let search = Layout::new(width, 807., Mode::Search).with_pins(pins);
                assert_eq!(home.main, search.main);
                assert_eq!(home.main, all.main);
            }
        }
    }
    #[test]
    fn large_sets_wrap_without_overlapping_widgets() {
        for mode in [Mode::Bar, Mode::Day, Mode::Home, Mode::All, Mode::Search] {
            for width in [1420., 1440., 1536., 2250.] {
                for n in (0..101).chain([135, 170, 205, 249]) {
                    let l = Layout::new(width, 807., mode).with_pins(n);
                    assert_eq!(l, l.with_pins(n));
                    assert_eq!(
                        l.main.y + l.main.h,
                        if mode == Mode::Bar { l.apps.y } else { 807. }
                    );
                    let rects = [l.date, l.status, l.main, l.apps, l.cpu, l.desk];
                    for (idx, r) in rects.iter().enumerate() {
                        assert!(
                            r.x >= 8. && r.x + r.w <= width - 8. && r.y >= 0. && r.y + r.h <= 807.,
                            "{mode:?}, {width} {n} {r:?}"
                        );
                        for s in &rects[idx + 1..] {
                            assert!(
                                r.x + r.w <= s.x
                                    || s.x + s.w <= r.x
                                    || r.y + r.h <= s.y
                                    || s.y + s.h <= r.y,
                                "overlap {mode:?} {width} {n}: {r:?} {s:?}"
                            );
                        }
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
    fn orbit_tab_stays_centered_above_apps_and_expands_to_the_baseline() {
        for n in 0..50 {
            let idle = Layout::new(1440., 807., Mode::Bar).with_pins(n);
            let day = Layout::new(1440., 807., Mode::Day).with_pins(n);
            assert_eq!(idle.media, day.media);
            assert_eq!(idle.media.y + idle.media.h, idle.apps.y);
            assert_eq!(idle.apps.y + idle.apps.h, day.main.y + day.main.h);
            assert!((idle.media.x + idle.media.w * 0.5 - 720.).abs() <= 0.5);
            assert!(idle.orbit());
            assert_eq!(day.date.w, 90.);
            assert!(day.date.x >= 8.);
            assert!(day.apps.x > idle.apps.x);
            assert_eq!(idle.cols, day.cols);
            assert!(day.main.has(idle.media.x + 162., 790.));
        }
    }
    #[test]
    fn side_panels_also_consume_their_slot() {
        for width in [1420., 1440., 1536., 1920., 2560.] {
            for n in (0..75).chain([135, 170, 205, 249]) {
                let base = Layout::new(width, 807., Mode::Bar).with_pins(n);
                for (bay, w, h) in [
                    (Bay::Status, 422., 494.),
                    (Bay::Clock, 388., 536.),
                    (Bay::Clock, 422., 478.),
                    (Bay::Activity, 396., 423.),
                    (Bay::Desktop, 272., 279.),
                ] {
                    let (l, body) = base.expand(bay, w, h);
                    assert_eq!(body.y + body.h, 807.);
                    assert_eq!(base.bay(bay), l.bay(bay));
                    let rects = [
                        (Bay::Clock, l.date),
                        (Bay::Status, l.status),
                        (Bay::Center, l.media),
                        (Bay::Activity, l.cpu),
                        (Bay::Desktop, l.desk),
                    ]
                    .map(|(id, r)| if id == bay { body } else { r });
                    for (idx, r) in rects.iter().enumerate() {
                        assert!(
                            r.x >= 8. && r.x + r.w <= width - 8. && r.y > 0.,
                            "{bay:?}, {width}, {n}, {r:?}"
                        );
                        for s in rects[idx + 1..].iter().chain([&l.apps]) {
                            assert!(
                                r.x + r.w <= s.x
                                    || s.x + s.w <= r.x
                                    || r.y + r.h <= s.y
                                    || s.y + s.h <= r.y,
                                "{bay:?} {width} {n} {r:?} overlaps {s:?}"
                            );
                        }
                    }
                }
            }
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
            ("phone", "glint:phone"),
            ("send files", "glint:phone"),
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
        assert!(s.reorder(9, 8));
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
    fn calendar_tracks_midnight_without_moving_a_browsed_date() {
        let mut s = State::new(true, true);
        let old = SYSTEMTIME {
            wYear: 2026,
            wMonth: 12,
            wDay: 31,
            wHour: 23,
            wMinute: 59,
            ..Default::default()
        };
        s.set_clock(old);
        s.calendar = old.into();
        s.focus(0);
        s.tick();
        assert_eq!(s.now.wMinute, 59);
        let today = SYSTEMTIME {
            wYear: 2027,
            wMonth: 1,
            wDay: 1,
            wHour: 0,
            wMinute: 0,
            ..Default::default()
        };
        assert!(s.set_clock(today));
        assert_eq!(s.calendar, today.into());
        assert!(!s.set_clock(SYSTEMTIME {
            wSecond: 58,
            ..today
        }));
        assert!(s.set_clock(SYSTEMTIME { wHour: 1, ..today }));
        s.calendar = old.into();
        assert!(s.set_clock(SYSTEMTIME { wDay: 2, ..today }));
        assert_eq!(s.calendar, old.into());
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
            assert_eq!(l.cpu.x, l.apps.x + l.apps.w + 14.);
        }
    }
    #[test]
    fn rounded_transparent_corners_do_not_capture_bottom_app() {
        for width in [1420., 1440., 2240.] {
            let l = Layout::new(width, 807., Mode::Bar);
            for (p, r) in [
                (l.status, 17.5),
                (l.media, 21.),
                (l.apps, 17.5),
                (l.desk, 17.5),
                (l.date, 17.5),
                (l.cpu, 17.5),
            ] {
                assert!(!p.round_hit(p.x + 0.5, p.y + 0.5, r));
                assert!(!p.round_hit(p.x + p.w - 0.5, p.y + p.h - 0.5, r));
                assert!(p.round_hit(p.x + 0.5, p.y + p.h * 0.5, r));
                assert!(p.round_hit(p.x + p.w * 0.5, p.y + 0.5, r));
            }
        }
    }
    #[test]
    fn fits() {
        for w in [1420., 1440., 1536., 1920., 2500.] {
            for m in [
                Mode::Bar,
                Mode::Day,
                Mode::Home,
                Mode::All,
                Mode::Search,
                Mode::Workspace,
                Mode::Suite(crate::suite::ui_surface::SuitePanelTab::Overview),
            ] {
                let l = Layout::new(w, 803., m);
                assert!(l.date.x > 0. && l.desk.x + l.desk.w < w && l.main.y > 0.);
            }
        }
    }
    #[test]
    fn expand_never_overlaps_pills_across_widths_and_pin_counts() {
        let overlaps = |a: Box2, b: Box2| {
            let x = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
            let y = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
            x > 0.5 && y > 0.5
        };
        for w in [960., 1080., 1280., 1440., 1920., 2560.] {
            for pins in [0, 1, 9, 15, 25, 45, 260] {
                for mode in [
                    Mode::Day,
                    Mode::Home,
                    Mode::Search,
                    Mode::Workspace,
                    Mode::Suite(crate::suite::ui_surface::SuitePanelTab::Overview),
                ] {
                    let l = Layout::new(w, 807., mode).with_pins(pins);
                    let active = [l.date, l.status, l.apps, l.cpu, l.desk, l.main];
                    for i in 0..active.len() {
                        for j in (i + 1)..active.len() {
                            assert!(
                                !overlaps(active[i], active[j]),
                                "overlap w={w} pins={pins} mode={mode:?}: {:?} vs {:?}",
                                active[i],
                                active[j]
                            );
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn search_preserves_short_app_prefixes_and_ignores_blank_queries() {
        let mut s = State::new(true, true);
        s.index(
            vec![
                Item::new("Settings", "settings"),
                Item::new("Spotify", "spotify"),
                Item::new("Paint", "paint"),
                Item::new("Discord", "discord"),
                Item::new("Visual Studio Code", "code"),
                Item::new("Microsoft Edge", "edge"),
                Item::new("Photos", "photos"),
            ],
            vec![],
        );
        for (q, expected) in [
            ("se", 0),
            ("sp", 1),
            ("pa", 2),
            ("di", 3),
            ("co", 4),
            ("mi", 5),
            ("ph", 6),
        ] {
            s.query = q.into();
            s.search();
            assert_eq!(s.results.first(), Some(&Target::App(expected)), "query={q}");
        }
        s.query = "   ".into();
        s.search();
        assert!(s.results.is_empty());
        // Re-indexing clears stale search results and clamps page.
        s.query = "sp".into();
        s.search();
        s.page = 5;
        s.hot = Action::Run(Target::App(1));
        s.index(vec![Item::new("Only", "only")], vec![]);
        assert!(s.results.is_empty());
        assert_eq!(s.page, 0);
        assert_eq!(s.hot, Action::None);
    }
    #[test]
    fn active_group_tracks_foreground_hwnd_and_survives_reorder() {
        let mut s = State::new(true, true);
        assert_eq!(s.active_group(), Some(0));
        s.demo = false;
        assert_eq!(s.active_group(), None);
        s.apps = vec![
            Item::new("File Explorer", "explorer.exe"),
            Item::new("Terminal", "terminal"),
        ];
        s.dock = vec![0];
        let term = window(11, "windowsterminal");
        let exp = window(22, "explorer");
        s.update_windows(vec![term.clone(), exp.clone()]);
        assert!(s.sync_foreground(term.hwnd));
        assert_eq!(s.active_group(), Some(1));
        assert!(!s.sync_foreground(term.hwnd));
        assert!(s.reorder(2, 1));
        assert_eq!(s.active_group(), Some(0));
        assert!(s.sync_foreground(exp.hwnd));
        assert_eq!(s.active_group(), Some(1));
        assert!(s.sync_foreground(HWND::default()));
        assert_eq!(s.active_group(), None);
    }
}
