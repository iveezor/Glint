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
    fn height(&self) -> f32 {
        76. + self.rows.len() as f32 * 37.
            + self.rows.iter().filter(|r| r.divider).count() as f32 * 11.
    }
    fn build(s: &State, owner: Owner) -> Self {
        use Action::*;
        match owner {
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
                if let Some(slot) = s.dock.iter().position(|&k| k == i) {
                    if slot > 0 {
                        m.add("\u{e72b}", "Move left", Reorder(i, -1));
                    }
                    if slot + 1 < s.dock.len() {
                        m.add("\u{e72a}", "Move right", Reorder(i, 1));
                    }
                    m.group("\u{e77a}", "Unpin from dock", Pin(i));
                } else {
                    m.group("\u{e718}", &s.pin_label(i), Pin(i));
                }
                if s.prior_dock.is_some() {
                    m.add("\u{e7a7}", "Undo dock change", UndoDock);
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
                m.group("\u{e767}", "Sound settings", Open("ms-settings:sound"));
                m
            }
            Owner::Date => {
                let mut m = Menu::new(&s.date(), "Time & power");
                m.add("\u{e787}", "Open Today", Show(Mode::Day));
                m.add(
                    "\u{e823}",
                    "Date and time settings",
                    Open("ms-settings:dateandtime"),
                );
                m.add(
                    "\u{e945}",
                    "Power and battery",
                    Open("ms-settings:powersleep"),
                );
                m
            }
            Owner::Desktop => {
                let mut m = Menu::new("Desktop", "Windows");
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
                ] {
                    m.add(icon, page.title(), Control(Command::Page(page)));
                }
                m.group("\u{e713}", "Windows settings", Open("ms-settings:"));
                m
            }
            Owner::Start | Owner::Performance | Owner::Activity => {
                let mut m = Menu::new("Glint", "Desktop controls");
                m.add("\u{e71d}", "Open launcher", Show(Mode::Home));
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
    pub hits: ui::Hits,
    menu: Option<Menu>,
    highlight: Option<Layer>,
    buttons: Option<Rollover>,
    face: Option<QuickFace>,
    strips: Vec<panel::Strip>,
    selected: Option<usize>,
}
pub fn above(origin: Box2, w: f32, h: f32, width: f32) -> Box2 {
    let y = if origin.y >= h + 20. {
        origin.y - h - 9.
    } else if origin.y + origin.h + 9. + h <= 807. {
        origin.y + origin.h + 9.
    } else {
        (origin.y + origin.h * 0.5 - h * 0.5).clamp(12., 807. - h)
    };
    b(
        (origin.x + (origin.w - w) * 0.5)
            .round()
            .clamp(12., width - w - 12.),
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
        source: Option<&Layer>,
    ) -> Result<Self> {
        let menu =
            (!matches!(owner, Owner::Activity | Owner::Controls)).then(|| Menu::build(s, owner));
        let (w, h) = if let Some(m) = &menu {
            (272., m.height())
        } else if owner == Owner::Controls {
            (panel::WIDTH, panel::HEIGHT)
        } else {
            (396., 423.)
        };
        let mut bounds = above(origin, w, h, width);
        if owner == Owner::Activity && origin.w > 300. {
            // The dashboard card unfolds down from its own top edge.
            bounds.y = origin.y.min(807. - h);
        }
        let layer = scene.layer(bounds, if menu.is_some() { 20. } else { 23. })?;
        let mut f = Self {
            owner,
            origin,
            menu,
            hits: vec![],
            layer,
            highlight: None,
            buttons: None,
            face: None,
            strips: vec![],
            selected: None,
        };
        f.draw(scene, s)?;
        if f.menu.is_some() {
            let light = scene.texture(b(9., 67., w - 18., 36.), 0., 1., Some(&f.layer))?;
            scene.paint(&light, |c| {
                c.gradient(
                    b(0., 0., c.w, c.h),
                    10.,
                    &[(0., 0x20ffffff), (1., 0x14ffffff)],
                );
                c.border(b(0.5, 0.5, c.w - 1., c.h - 1.), 10., 0x14ffffff, 0.8);
            })?;
            light.node.SetOpacity(0.)?;
            f.highlight = Some(light);
        } else {
            f.buttons = Some(Rollover::new(scene, &f.layer)?);
        }
        scene.reveal(
            &f.layer,
            origin,
            if f.menu.is_some() { 174 } else { 214 },
            source,
        )?;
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
            if self
                .face
                .as_ref()
                .is_none_or(|face| (face.page == ScreenPage::Main) != main)
            {
                scene.paint(&self.layer, |c| blue_glass(c, 23., main))?;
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
            scene.paint(&face.art, |c| {
                panel::draw(c, s, &mut self.hits, &mut meters)
            })?;
            panel::Strip::sync(&mut self.strips, meters, scene, &face.art, &s.quick)?;
            if (page, index) != (face.page, face.index) {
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
        let owner = self.owner;
        let hits = &mut self.hits;
        hits.clear();
        scene.paint(&self.layer, |c| {
            if let Some(menu) = &self.menu {
                c.glass(20.);
                c.fill(b(0., 0., c.w, c.h), 20., 0x13121a25);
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
                        if row.action == Action::Exit {
                            0xffffb7ab
                        } else {
                            DIM
                        },
                    );
                    c.bold(&row.caption, b(53., y, c.w - 70., 36.), 14, WHITE);
                    y += 37.;
                }
            } else {
                ui::system(c, s, hits);
            }
        })
    }
    pub fn redraw_meter(&self, scene: &Scene, s: &State, ch: crate::audio::Channel) -> Result<()> {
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
        if self.selected == next {
            return Ok(());
        }
        if let Some(highlight) = &mut self.highlight {
            if let Some(i) = next {
                let a = self.hits[i].0;
                if self.selected.is_none() {
                    highlight.bounds = a;
                    scene.reset(highlight)?;
                    scene.fade(highlight, 0., 1., if scene.motion { 36 } else { 1 })?;
                } else {
                    if (highlight.bounds.y - a.y).abs() > 49. {
                        highlight.bounds = a;
                        scene.reset(highlight)?;
                    } else {
                        scene.glide(highlight, a.x, a.y, 36)?;
                    }
                }
            } else {
                scene.opacity(highlight, 0., 48)?;
            }
        } else if let Some(buttons) = &mut self.buttons {
            buttons.set(scene, next.map(|i| self.hits[i].0))?;
        }
        self.selected = next;
        Ok(())
    }
    pub fn step(&self, delta: i32) -> usize {
        let n = self.hits.len() as i32;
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
            let a = above(l.cpu, 396., 423., w);
            assert!(a.x > a.w && a.x + a.w <= w - 12. && a.y + a.h < l.cpu.y);
            assert!(!a.has(l.main.x + l.main.w * 0.5, l.main.y));
            for i in 0..10 {
                let p = above(l.icon(i), 272., 360., w);
                assert!(p.x >= 12. && p.x + p.w <= w - 12. && p.y > 12.);
            }
        }
    }
    #[test]
    fn building_menu_leaves_order_intact() {
        let s = State::new(true, true);
        let before = s.dock.clone();
        let m = Menu::build(&s, Owner::App(3));
        assert_eq!(s.dock, before);
        assert!(m.rows.iter().any(|r| r.action == Action::Pin(3)));
    }
}
