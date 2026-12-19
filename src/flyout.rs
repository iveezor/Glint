//! Anchored secondary surfaces. Opening a menu never changes the dock or
//! replaces the active launcher. The source rectangle also defines the exit.
use crate::{
    model::*,
    paint::*,
    panel,
    quick::{Command, Page as ScreenPage},
    ui,
};
use windows::core::Result;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Owner {
    App(usize),
    Live(usize),
    Start,
    Media,
    Date,
    Board,
    Widgets,
    Calendar,
    Performance,
    Desktop,
    Activity,
    Controls,
    Tray,
}
struct Row {
    glyph: &'static str,
    caption: String,
    action: Action,
    divider: bool,
}
struct Menu {
    title: String,
    info: String,
    rows: Vec<Row>,
}
impl Menu {
    fn new(title: &str, info: &str) -> Self {
        Self {
            title: title.to_owned(),
            info: info.to_owned(),
            rows: vec![],
        }
    }
    fn add(&mut self, glyph: &'static str, label: &str, a: Action) {
        self.rows.push(Row {
            glyph,
            caption: label.to_owned(),
            action: a,
            divider: false,
        });
    }
    fn group(&mut self, glyph: &'static str, label: &str, a: Action) {
        self.add(glyph, label, a);
        self.rows.last_mut().unwrap().divider = true;
    }
    fn close_row(&mut self, slot: usize, wins: &[usize]) {
        match wins {
            [] => (),
            &[i] => self.group("\u{e711}", "Close window", Action::CloseTask(i)),
            // The user chooses the exact instance in the live preview strip.
            // Never broadcast WM_CLOSE to a group of unrelated documents.
            _ => self.group("\u{e711}", "Close a window…", Action::Dock(slot)),
        }
    }
    fn height(&self) -> f32 {
        76. + self.rows.len() as f32 * 37.
            + self.rows.iter().filter(|r| r.divider).count() as f32 * 11.
    }
    fn build(s: &State, owner: Owner) -> Self {
        use crate::desktop::Tool;
        use Action::*;
        match owner {
            Owner::Calendar | Owner::Board | Owner::Widgets => unreachable!("custom card"),
            Owner::Live(slot) => {
                let Some(group) = s.group(slot) else {
                    return Menu::new("Windows", "");
                };
                let mut m = Menu::new(&group.item(s).name, "Running");
                for &j in group.wins.iter().take(5) {
                    m.add("\u{e737}", &s.wins[j].name, Run(Target::Window(j)));
                }
                if group.wins.len() > 5 {
                    m.group("\u{e8fd}", "Show all windows", Dock(slot));
                }
                if s.prior_dock.is_some() {
                    m.add("\u{e7a7}", "Undo dock change", UndoDock);
                }
                m.close_row(slot, &group.wins);
                m
            }
            Owner::App(i) => {
                let app = &s.apps[i];
                let group = s
                    .groups
                    .iter()
                    .enumerate()
                    .find(|(_, g)| g.catalog() == Some(i));
                let mut wins = group
                    .into_iter()
                    .flat_map(|(_, g)| &g.wins)
                    .map(|&j| (j, &s.wins[j]))
                    .peekable();
                let pinned = s.dock.contains(&i);
                let mut m = Menu::new(
                    &app.name,
                    if pinned {
                        "Pinned to dock"
                    } else {
                        "Application"
                    },
                );
                let running = wins.peek().is_some();
                if running {
                    for (j, w) in wins.take(4) {
                        m.add("\u{e737}", &w.name, Run(Target::Window(j)));
                    }
                    if let Some((slot, g)) = group.filter(|(_, g)| g.wins.len() > 4) {
                        m.add(
                            "\u{e8fd}",
                            &format!("Show all {} windows", g.wins.len()),
                            Dock(slot + 1),
                        );
                    }
                    m.group("\u{e8a7}", "Open app", Run(Target::App(i)));
                } else {
                    m.add("\u{e8a7}", "Open", Run(Target::App(i)));
                }
                if pinned {
                    m.add("\u{e77a}", "Unpin from dock", Pin(i));
                } else {
                    m.add("\u{e718}", &s.pin_label(i), Pin(i));
                }
                if s.prior_dock.is_some() {
                    m.add("\u{e7a7}", "Undo dock change", UndoDock);
                }
                if let Some((slot, g)) = group {
                    m.close_row(slot + 1, &g.wins);
                }
                m
            }
            Owner::Media => {
                let mut m = Menu::new(
                    if s.song.title.is_empty() {
                        "Today"
                    } else {
                        &s.song.title
                    },
                    "Media & focus",
                );
                m.add("\u{e787}", "Open Today", Show(Mode::Day));
                if s.toast.is_some() || s.pending_notices > 0 {
                    let count = usize::from(s.toast.is_some()) + s.pending_notices;
                    let label = if count > 1 {
                        format!("Clear all notifications ({count})")
                    } else {
                        "Clear all notifications".to_string()
                    };
                    m.add("\u{e74d}", &label, ClearAllNotices);
                }
                if !s.song.title.is_empty() {
                    m.add(
                        if s.song.playing {
                            "\u{e769}"
                        } else {
                            "\u{e768}"
                        },
                        if s.song.playing { "Pause" } else { "Play" },
                        Media(0),
                    );
                    m.add("\u{e893}", "Next track", Media(1));
                }
                m.group(
                    "\u{ea8f}",
                    "Notification Center",
                    Desktop(Tool::Notifications),
                );
                use crate::notifications::Access;
                match (s.alerts, s.access) {
                    (true, Access::Ask) => m.add("\u{e8fa}", "Allow notifications", ToggleNotices),
                    (true, Access::Blocked) => m.add(
                        "\u{e713}",
                        "Notification access",
                        Open("ms-settings:privacy-notifications"),
                    ),
                    _ => (),
                }
                if s.access != Access::Ask || !s.alerts {
                    m.add(
                        if s.alerts { "\u{e7ed}" } else { "\u{ea8f}" },
                        if s.alerts {
                            "Pause dock notifications"
                        } else {
                            "Show dock notifications"
                        },
                        ToggleNotices,
                    );
                }
                m.add("\u{e767}", "Sound settings", Open("ms-settings:sound"));
                m
            }
            Owner::Date => {
                let mut m = Menu::new(&s.date(), "Time & power");
                m.add("\u{e787}", "Calendar", Desktop(Tool::Month));
                m.add("\u{ea8f}", "Notifications", Desktop(Tool::Notifications));
                m.add("\u{e787}", "Open Today", Show(Mode::Day));
                if s.toast.is_some() || s.pending_notices > 0 {
                    let count = usize::from(s.toast.is_some()) + s.pending_notices;
                    let label = if count > 1 {
                        format!("Clear all notifications ({count})")
                    } else {
                        "Clear all notifications".to_string()
                    };
                    m.add("\u{e74d}", &label, ClearAllNotices);
                }
                m.add(
                    "\u{e823}",
                    "Date and time settings",
                    Open("ms-settings:dateandtime"),
                );
                m.add(
                    "\u{e945}",
                    "Power and battery",
                    Control(Command::Page(ScreenPage::Power)),
                );
                m
            }
            Owner::Desktop => {
                let mut m = Menu::new("Desktop", "Windows");
                m.add("\u{e7c4}", "Workspace Exposé", Expose);
                m.add("\u{e8fd}", "Window list", Show(Mode::Workspace));
                m.add("\u{e7c4}", "Windows Task View", Desktop(Tool::TaskView));
                m.add("\u{e80f}", "Desktop tools", Desktop(Tool::Board));
                m.add("\u{e737}", "Desktop widgets", Desktop(Tool::Gallery));
                m.add("\u{e8b7}", "File Explorer", Desktop(Tool::Explorer));
                m.add("\u{e770}", "Show desktop", Desk);
                m.add(
                    "\u{e790}",
                    "Personalization",
                    Open("ms-settings:personalization"),
                );
                m.add("\u{e91b}", "Taskbar settings", Open("ms-settings:taskbar"));
                m
            }
            Owner::Tray | Owner::Controls => {
                let mut m = Menu::new("Quick settings", "Connections and devices");
                for (icon, page) in [
                    ("\u{e9e9}", ScreenPage::Main),
                    ("\u{e701}", ScreenPage::Wifi),
                    ("\u{e702}", ScreenPage::Bluetooth),
                    ("\u{e767}", ScreenPage::Sound),
                    ("\u{e9e9}", ScreenPage::Mixer),
                    ("\u{e7f8}", ScreenPage::Display),
                    ("\u{e83f}", ScreenPage::Power),
                    ("\u{e8ea}", ScreenPage::Phone),
                ] {
                    m.add(icon, page.title(), Control(Command::Page(page)));
                }
                m.group("\u{e70e}", "Tray icons", Desktop(Tool::Tray));
                m.add("\u{e80f}", "Desktop tools", Desktop(Tool::Board));
                m.add("\u{e713}", "Windows settings", Open("ms-settings:"));
                m
            }
            Owner::Start | Owner::Performance | Owner::Activity => {
                let mut m = Menu::new("Glint", "Desktop controls");
                m.add("\u{e71d}", "Open launcher", Show(Mode::Home));
                m.add("\u{e8b7}", "File Explorer", Desktop(Tool::Explorer));
                m.add("\u{e80f}", "Desktop tools", Desktop(Tool::Board));
                m.add(
                    "\u{e9e9}",
                    "Quick settings",
                    Control(Command::Page(ScreenPage::Main)),
                );
                m.add("\u{e950}", "System activity", Activity);
                m.add("\u{e9d9}", "Task Manager", Open("taskmgr.exe"));
                if owner == Owner::Start {
                    if s.prior_dock.is_some() {
                        m.add("\u{e7a7}", "Undo dock change", UndoDock);
                    }
                    if s.dock != s.defaults() {
                        m.add("\u{e777}", "Restore default pins", DefaultDock);
                    }
                }
                if s.key_available {
                    m.group(
                        "\u{e765}",
                        if crate::winkey::ENABLED.load(std::sync::atomic::Ordering::Relaxed) {
                            "Use Windows Start for Win"
                        } else {
                            "Use Glint for Win"
                        },
                        WinKey,
                    );
                }
                if !s.demo {
                    m.add(
                        "\u{e7f4}",
                        if s.hide_taskbar {
                            "Show Windows taskbar"
                        } else {
                            "Hide Windows taskbar"
                        },
                        WindowsBar,
                    );
                }
                m.add(
                    if s.auto_hide { "\u{e718}" } else { "\u{e77a}" },
                    if s.auto_hide {
                        "Keep dock visible"
                    } else {
                        "Auto-hide dock"
                    },
                    AutoHide,
                );
                m.add(
                    "\u{e768}",
                    if s.motion {
                        "Reduce motion"
                    } else {
                        "Enable motion"
                    },
                    Motion,
                );
                m.add(
                    "\u{e70d}",
                    if s.lifted {
                        "Return dock to bottom"
                    } else {
                        "Lift dock"
                    },
                    Lift,
                );
                if owner == Owner::Start && !s.demo {
                    m.add("\u{e713}", "Run setup again", Setup);
                    if let Some(on) = s.auto_update {
                        m.add(
                            "\u{e895}",
                            if on {
                                "Pause automatic updates"
                            } else {
                                "Enable automatic updates"
                            },
                            AutoUpdate,
                        );
                    }
                }
                m.group("\u{e711}", "Quit Glint", Exit);
                m
            }
        }
    }
}
struct QuickFace {
    art: Layer,
    page: ScreenPage,
    index: usize,
}
pub struct Flyout {
    pub owner: Owner,
    pub layer: Layer,
    pub origin: Box2,
    pub bay: Option<Bay>,
    pub dock: Option<Layout>,
    pub duration: i64,
    pub hits: ui::Hits,
    menu: Option<Menu>,
    highlight: Option<Layer>,
    buttons: Option<Rollover>,
    face: Option<QuickFace>,
    strips: Vec<panel::Strip>,
    selected: Option<usize>,
    hover_pull: Option<(Action, f32, f32)>,
    last_pull_draw: Option<std::time::Instant>,
}
pub fn above(origin: Box2, w: f32, h: f32, width: f32) -> Box2 {
    let y = if origin.y >= h + 8. {
        (origin.y - h - 9.).max(8.)
    } else if origin.y + origin.h + 9. + h <= 807. {
        (origin.y + origin.h + 9.).max(8.)
    } else {
        let max_y = (807. - h).max(8.);
        (origin.y + origin.h * 0.5 - h * 0.5).clamp(8., max_y)
    };
    let max_x = (width - w - 12.).max(12.);
    b(
        (origin.x + (origin.w - w) * 0.5).round().clamp(12., max_x),
        y.round(),
        w,
        h,
    )
}
impl Flyout {
    pub fn open(
        scene: &Scene,
        s: &State,
        origin: Box2,
        owner: Owner,
        width: f32,
        layout: Layout,
        source: Option<(Bay, &Layer)>,
    ) -> Result<Self> {
        let menu = (!matches!(
            owner,
            Owner::Activity | Owner::Controls | Owner::Calendar | Owner::Board | Owner::Widgets
        ))
        .then(|| Menu::build(s, owner));
        let (w, h) = if let Some(m) = &menu {
            (272., m.height())
        } else if owner == Owner::Widgets {
            (crate::widgets::WIDTH, crate::widgets::HEIGHT)
        } else if owner == Owner::Board {
            (crate::desktop::WIDTH, crate::desktop::HEIGHT)
        } else if owner == Owner::Calendar {
            (crate::calendar::WIDTH, crate::calendar::HEIGHT)
        } else if owner == Owner::Controls {
            (panel::WIDTH, panel::HEIGHT)
        } else {
            (396., 432.)
        };
        let source =
            source.filter(|_| !matches!(owner, Owner::App(_) | Owner::Live(_) | Owner::Start));
        let bay = source.map(|(side, _)| side);
        let mut dock = None;
        let mut bounds = above(origin, w, h, width);
        if let Some((side, parent)) = source {
            if layout.mode == Mode::Bar {
                let (next, page) = layout.expand(side, w, h);
                dock = Some(next);
                bounds = page;
            } else {
                // Over an open launcher keep the rest of the dock in place.
                let pill = parent.base_bounds();
                bounds = above(pill, w, h, width);
                bounds.y = (pill.y + pill.h - h).max(8.);
            }
        } else if owner == Owner::Activity && origin.w > 300. {
            bounds.y = origin.y.min((807. - h).max(8.));
        }
        let source = source.map(|(_, p)| p);
        let switching = source.is_some_and(Layer::holding_panel);
        let r = if menu.is_some() { 24. } else { PANEL_RADIUS };
        let layer = if let Some(p) = source {
            // Keep the originating pill and its controls over any existing
            // panel, including when opening power while Today is showing.
            if !switching {
                scene.raise(p)?;
            }
            scene.sheet(bounds, r)?
        } else {
            scene.layer(bounds, r)?
        };
        let duration = if switching {
            SWITCH_PAGE
        } else if menu.is_some() && source.is_none() {
            156
        } else if source.is_none() || menu.is_some() {
            236
        } else {
            OPEN_PANEL
        };
        let mut f = Self {
            duration,
            owner,
            origin,
            bay,
            dock,
            menu,
            hits: vec![],
            layer,
            highlight: None,
            buttons: None,
            face: None,
            strips: vec![],
            selected: None,
            hover_pull: None,
            last_pull_draw: None,
        };
        match owner {
            Owner::Calendar => scene.details(&mut f.layer, &[Detail::Clock])?,
            Owner::Activity => scene.details(&mut f.layer, &[Detail::Usage, Detail::Trace])?,
            _ => (),
        }
        f.draw(scene, s)?;
        if f.menu.is_some() {
            let light = scene.texture(b(9., 67., w - 18., 36.), 0., 1., Some(&f.layer))?;
            scene.paint(&light, |c| {
                c.fill(b(0., 0., c.w, c.h), 10., HOVER);
            })?;
            light.node.SetOpacity(0.)?;
            f.highlight = Some(light);
        } else {
            f.buttons = Some(Rollover::new(scene, &f.layer)?);
        }
        if let Some(p) = source {
            scene.expand(&f.layer, p, duration)?;
        } else {
            scene.reveal(&f.layer, origin, duration)?;
        }
        Ok(f)
    }
    pub fn draw(&mut self, scene: &Scene, s: &State) -> Result<()> {
        if self.owner == Owner::Controls {
            let mut meters = vec![];
            let previous = self.selected.and_then(|i| self.hits.get(i).copied());
            self.hits.clear();
            let page = s.quick.page;
            let index = s.quick.index;
            let main = page == ScreenPage::Main;
            let parts: &[Detail] = if main {
                &[Detail::Wifi, Detail::Bluetooth, Detail::Speaker]
            } else {
                &[]
            };
            scene.details(&mut self.layer, parts)?;
            scene.paint_details(&self.layer, s)?;
            if self.face.is_none() {
                scene.paint(&self.layer, |_| {})?;
            }
            if self.face.is_none() {
                let art = scene.texture(
                    b(0., 0., panel::WIDTH, panel::HEIGHT),
                    0.,
                    1.,
                    Some(&self.layer),
                )?;
                self.face = Some(QuickFace { art, page, index });
            }
            let face = self.face.as_mut().unwrap();
            let turned = (page, index) != (face.page, face.index);
            if turned {
                self.hover_pull = None;
                self.last_pull_draw = None;
            }
            let hover = self.hover_pull;
            scene.paint(&face.art, |c| {
                panel::draw(c, s, hover, &mut self.hits, &mut meters)
            })?;
            panel::Strip::sync(&mut self.strips, meters, scene, &face.art, &s.quick)?;
            if turned {
                let backwards = if page == face.page {
                    index < face.index
                } else {
                    main || face.page.back() == Some(page)
                };
                scene.turn(&face.art, backwards)?;
                face.page = page;
                face.index = index;
            }
            if previous != self.selected.and_then(|i| self.hits.get(i).copied()) {
                self.navigate(scene, None)?;
            }
            return Ok(());
        }
        scene.paint_details(&self.layer, s)?;
        let owner = self.owner;
        let hover = self.hover_pull;
        let hits = &mut self.hits;
        hits.clear();
        scene.paint(&self.layer, |c| {
            if let Some(menu) = &self.menu {
                if let Owner::Live(slot) = owner {
                    if let Some(group) = s.group(slot) {
                        ui::icon(c, group.item(s), b(19., 15., 34., 34.));
                    }
                } else if let Owner::App(i) = owner {
                    ui::icon(c, &s.apps[i], b(19., 15., 34., 34.));
                } else {
                    let g = match owner {
                        Owner::Media => "\u{e8d6}",
                        Owner::Tray => "\u{e9e9}",
                        Owner::Date => "\u{e787}",
                        Owner::Desktop => "\u{e770}",
                        _ => "\u{e734}",
                    };
                    c.fill(b(17., 14., 37., 37.), 12., 0x25ffffff);
                    c.sym(g, b(17., 14., 37., 37.), 19, GOLD);
                }
                c.bold(&menu.title, b(65., 9., c.w - 82., 25.), 15, WHITE);
                c.text(&menu.info, b(65., 32., c.w - 82., 21.), 12, DIM);
                c.line(17., 61., c.w - 17., 61., 0x26ffffff, 0.8);
                let mut y = 67.;
                for row in &menu.rows {
                    if row.divider {
                        c.line(17., y + 5., c.w - 17., y + 5., 0x21ffffff, 0.8);
                        y += 11.;
                    }
                    let rect = b(9., y, c.w - 18., 36.);
                    hits.push((rect, row.action));
                    c.sym(
                        row.glyph,
                        b(15., y, 34., 36.),
                        15,
                        if matches!(row.action, Action::Exit | Action::CloseTask(_)) {
                            0xffffb7ab
                        } else {
                            DIM
                        },
                    );
                    c.bold(&row.caption, b(53., y, c.w - 70., 36.), 14, WHITE);
                    y += 37.;
                }
            } else if owner == Owner::Widgets {
                crate::widgets::draw(c, s, hits);
            } else if owner == Owner::Board {
                crate::desktop::draw(c, s, hits);
            } else if owner == Owner::Calendar {
                crate::calendar::draw(c, s, hits);
            } else {
                ui::system(c, s, hover, hits);
            }
        })
    }
    pub fn redraw_meter(&self, scene: &Scene, s: &State, ch: crate::audio::Channel) -> Result<()> {
        if ch == crate::audio::Channel::Output {
            scene.speaker_detail(&self.layer, s)?;
        }
        for strip in &self.strips {
            if strip.channel() == ch {
                strip.draw(scene, &s.quick)?;
            }
        }
        Ok(())
    }
    pub fn hit(&self, x: f32, y: f32) -> Option<usize> {
        self.hits
            .iter()
            .position(|(a, _)| a.has(x - self.layer.bounds.x, y - self.layer.bounds.y))
    }
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }
    pub fn navigate(&mut self, scene: &Scene, next: Option<usize>) -> Result<()> {
        let next = next.filter(|&i| i < self.hits.len());
        if self.selected == next {
            return Ok(());
        }
        if let Some(highlight) = &mut self.highlight {
            if let Some(i) = next {
                let a = self.hits[i].0;
                if self.selected.is_none() {
                    highlight.bounds = a;
                    scene.glide(highlight, a.x, a.y, 0)?;
                    scene.opacity(highlight, 1., 36)?;
                } else if (highlight.bounds.y - a.y).abs() > 49. {
                    highlight.bounds = a;
                    scene.reset(highlight)?;
                } else {
                    scene.glide(highlight, a.x, a.y, 36)?;
                }
            } else {
                scene.opacity(highlight, 0., 48)?;
            }
        } else if let Some(buttons) = &mut self.buttons {
            let active = next.filter(|&i| {
                !matches!(
                    self.hits[i].1,
                    Action::Control(crate::quick::Command::Slide(_))
                )
            });
            let quit = active.is_some_and(|i| self.hits[i].1 == Action::Exit);
            buttons.set_quit_tint(quit)?;
            buttons.set(scene, active.map(|i| self.hits[i].0))?;
        }
        self.selected = next;
        Ok(())
    }
    pub fn clear_hover(&mut self, scene: &Scene, s: &State) -> Result<()> {
        self.navigate(scene, None)?;
        self.last_pull_draw = None;
        if self.hover_pull.take().is_some() {
            self.repaint_hover(scene, s)?;
        }
        Ok(())
    }
    fn repaint_hover(&mut self, scene: &Scene, s: &State) -> Result<()> {
        let hover = self.hover_pull;
        match self.owner {
            Owner::Activity => {
                let mut scratch = ui::Hits::new();
                scene.paint(&self.layer, |c| ui::system(c, s, hover, &mut scratch))
            }
            Owner::Controls => {
                if let Some(face) = &self.face {
                    let mut scratch = ui::Hits::new();
                    let mut meters = vec![];
                    scene.paint(&face.art, |c| {
                        panel::draw(c, s, hover, &mut scratch, &mut meters)
                    })?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
    pub fn track(&mut self, scene: &Scene, local: (f32, f32), s: &State) -> Result<()> {
        let prev_pull = self.hover_pull;
        let hit = self.hits.iter().position(|(a, _)| a.has(local.0, local.1));
        self.navigate(scene, hit)?;
        if let Some(buttons) = &mut self.buttons {
            buttons.track(scene, local)?;
        }
        if !matches!(self.owner, Owner::Activity | Owner::Controls) {
            return Ok(());
        }
        let desired = hit.filter(|_| scene.motion).and_then(|i| {
            let (rect, act) = self.hits[i];
            if matches!(act, Action::Control(crate::quick::Command::Slide(_))) {
                return None;
            }
            let (nx, ny) = magnetic_pull(rect, local);
            Some((act, nx, ny))
        });
        let changed = match (prev_pull, desired) {
            (None, None) => false,
            (Some((a, ax, ay)), Some((b, bx, by))) if a == b => {
                ((ax - bx).abs() > 0.05 || (ay - by).abs() > 0.05)
                    && self
                        .last_pull_draw
                        .is_none_or(|t| t.elapsed().as_millis() >= 16)
            }
            _ => true,
        };
        if changed {
            self.hover_pull = desired;
            self.last_pull_draw = desired.map(|_| std::time::Instant::now());
            self.repaint_hover(scene, s)?;
        }
        Ok(())
    }
    pub fn step(&self, delta: i32) -> usize {
        let n = self.hits.len().max(1) as i32;
        let old = self
            .selected
            .map(|i| i as i32)
            .unwrap_or(if delta > 0 { -1 } else { 0 });
        (old + delta).rem_euclid(n) as usize
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn popup_clamps_to_work_area() {
        for w in [1420., 1440., 1536., 1920., 2560.] {
            let l = Layout::new(w, 807., Mode::Bar);
            let a = above(l.cpu, 396., 432., w);
            assert!(a.x > a.w && a.x + a.w <= w - 12. && a.y + a.h < l.cpu.y);
            assert!(!a.has(l.main.x + l.main.w * 0.5, l.main.y));
            for i in 0..10 {
                let p = above(l.icon(i), 272., 360., w);
                assert!(p.x >= 12. && p.x + p.w <= w - 12. && p.y > 12.);
            }
        }
    }
    #[test]
    fn close_action_is_last_and_uses_the_selected_instance() {
        let mut s = State::new(true, true);
        s.remember_dock();
        let w = crate::shell::Window {
            hwnd: Default::default(),
            pid: 123,
            name: "Project".into(),
            path: "".into(),
            exe: "demo".into(),
        };
        s.wins = vec![w.clone(), w];
        s.groups[2].wins = vec![1];
        for owner in [Owner::App(2), Owner::Live(3)] {
            let m = Menu::build(&s, owner);
            let close = m.rows.last().unwrap();
            assert!(close.divider && close.action == Action::CloseTask(1));
            if owner == Owner::App(2) {
                assert_eq!(m.rows[2].action, Action::Pin(2));
                assert!(
                    m.rows
                        .iter()
                        .position(|r| r.action == Action::UndoDock)
                        .unwrap()
                        < m.rows.len() - 1
                );
            }
        }
        s.groups[2].wins.push(0);
        let chosen = Menu::build(&s, Owner::App(2));
        assert_eq!(chosen.rows.last().unwrap().action, Action::Dock(3));
        assert!(!chosen
            .rows
            .iter()
            .any(|r| matches!(r.action, Action::CloseTask(_))));
        s.groups[2].wins.clear();
        let none = Menu::build(&s, Owner::App(2));
        assert!(!none
            .rows
            .iter()
            .any(|r| matches!(r.action, Action::CloseTask(_))));
    }
    #[test]
    fn building_menu_leaves_order_intact() {
        let s = State::new(true, true);
        let before = s.dock.clone();
        let m = Menu::build(&s, Owner::App(3));
        assert_eq!(s.dock, before);
        assert!(m.rows.iter().any(|r| r.action == Action::Pin(3)));
        assert_eq!(m.rows.len(), 2);
    }
    #[test]
    fn above_never_panics_on_narrow_screens_and_clears_wrapped_dock() {
        for w in [380., 445., 960., 1080., 1440.] {
            let l = Layout::new(w, 807., Mode::Bar).with_pins(28);
            for (fw, fh) in [(272., 690.), (422., 478.), (272., 801.)] {
                let r = above(l.icon(0), fw, fh, w);
                assert!(r.x.is_finite() && r.y >= 8. && r.w == fw && r.h == fh);
            }
        }
        let l = Layout::new(1440., 807., Mode::Bar).with_pins(28);
        let start = above(l.icon(0), 272., 690., 1440.);
        assert!(start.y >= 8. && start.y + start.h <= l.apps.y);
    }
}
