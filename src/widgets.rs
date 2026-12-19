//! A desktop widget is opt-in. Only live cards own surfaces. A single
//! existing dock timer feeds the cards that need refreshed data.
use super::*;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

pub const WIDTH: f32 = 460.;
pub const HEIGHT: f32 = 544.;
const GROUPS: [&str; 6] = ["Time", "Dates", "Tasks", "Audio", "System", "Devices"];
const COUNT: usize = widget_art::NAMES.len();
pub(crate) const TOTAL_IDS: usize = COUNT + 6;
pub(crate) const CORE_MASK: u32 = (1 << COUNT) - 1;
const LIMIT: u32 = 6;
const DRIVE: u32 = 1 << 19;
const DEVICES: u32 = (7 << 13) | (3 << 20);

pub struct Prefs {
    pub(crate) enabled: u32,
    pub(crate) studio: Vec<widget_art::StudioCard>,
    pub tab: usize,
    message: &'static str,
    pub disk: Option<(u64, u64)>,
    power: Option<(u8, bool)>,
}
fn valid(mask: u32) -> bool {
    mask < (1 << COUNT) && mask.count_ones() <= LIMIT
}
impl Prefs {
    pub fn new(demo: bool) -> Self {
        let enabled = if demo {
            0
        } else {
            shell::load("widgets.txt")
                .first()
                .and_then(|n| n.parse().ok())
                .filter(|&n| valid(n))
                .unwrap_or(0)
        };
        Self {
            enabled,
            studio: Vec::new(),
            tab: 0,
            message: "",
            disk: None,
            power: None,
        }
    }
    fn preview(&self) -> u32 {
        15 << (4 * self.tab)
    }
    fn disk(&mut self, demo: bool) {
        if demo {
            self.disk = Some((173 << 30, 512 << 30));
            return;
        }
        self.disk = std::env::var_os("SystemRoot").and_then(|root| {
            let (mut free, mut total) = (0, 0);
            unsafe {
                GetDiskFreeSpaceExW(
                    &HSTRING::from(root.as_os_str()),
                    Some(&mut free),
                    Some(&mut total),
                    None,
                )
                .ok()?;
            }
            (total > 0).then_some((free.min(total), total))
        });
    }
}
pub fn draw(c: &Canvas, s: &State, h: &mut ui::Hits) {
    let w = &s.widgets;
    // A quiet opaque surface keeps small previews legible over bright windows.
    c.gradient(
        inset(b(0., 0., c.w, c.h), 1.),
        PANEL_RADIUS - 1.,
        &[(0., 0xff192336), (0.58, 0xff101622), (1., 0xff201d2a)],
    );
    const ICE: u32 = 0xffb1dfff;
    let back = b(12., 13., 36., 36.);
    let close = b(410., 13., 36., 36.);
    c.sym("\u{e72b}", back, 17, WHITE);
    h.push((back, Action::Desktop(Tool::Board)));
    c.bold("Desktop widgets", b(55., 9., 253., 43.), 23, WHITE);
    c.sym("\u{e711}", close, 16, WHITE);
    h.push((close, Action::Dismiss));
    c.right(
        &format!("{} of {}", w.enabled.count_ones(), LIMIT),
        b(310., 11., 86., 40.),
        14,
        DIM,
    );
    c.fill(b(18., 62., 424., 40.), 20., 0x580a0f18);
    for (i, title) in GROUPS.iter().enumerate() {
        let a = b(21. + i as f32 * 69.6667, 65., 69.6667, 34.);
        if w.tab == i {
            c.fill(a, 17., 0xff365570);
        }
        c.mid(title, a, 13, if w.tab == i { 0xffe1f2ff } else { DIM });
        h.push((a, Action::WidgetTab(i)));
    }
    for i in 0..4 {
        let id = w.tab * 4 + i;
        let active = w.enabled & (1 << id) != 0;
        let (x, y) = (18. + 216. * (i % 2) as f32, 116. + 177. * (i / 2) as f32);
        let tile = b(x, y, 208., 169.);
        c.fill(tile, 19., if active { 0x334da6e4 } else { 0x0effffff });
        c.border(
            inset(tile, 0.55),
            18.45,
            if active { 0x9972c4ff } else { 0x11ffffff },
            1.1,
        );
        let (width, height) = widget_art::size(id);
        c.preview(b(x + 11., y + 10., 186., 115.), width, height, |canvas| {
            widget_art::draw(canvas, s, id)
        });
        c.bold(
            widget_art::NAMES[id],
            b(x + 15., y + 129., 143., 31.),
            15,
            if active { ICE } else { WHITE },
        );
        let button = b(x + 166., y + 131., 26., 26.);
        c.fill(button, 13., if active { ICE } else { 0x18ffffff });
        c.sym(
            if active { "\u{e73e}" } else { "\u{e710}" },
            button,
            12,
            if active { 0xff0a2741 } else { ICE },
        );
        h.push((tile, Action::Widget(id)));
    }
    if w.message.is_empty() {
        c.mid(
            "Drag edges to resize  ·  Right-click to remove",
            b(15., 469., 430., 32.),
            14,
            DIM,
        );
    } else {
        c.mid(w.message, b(10., 469., 440., 32.), 14, 0xffffcf94);
    }
    let system = b(119., 500., 222., 31.);
    c.mid("Open Windows widgets", system, 13, ICE);
    h.push((system, Action::Desktop(Tool::Widgets)));
}

fn task_row(y: f32, count: usize) -> Option<usize> {
    let row = ((y - 55.) / 44.) as usize;
    ((55.0..187.).contains(&y) && row < count).then_some(row)
}
fn level(x: f32) -> u8 {
    ((x - 22.) / 266. * 100.).clamp(0., 100.).round() as u8
}

fn media_button(x: f32, y: f32) -> Option<i8> {
    (y >= 101. && (69.5..240.5).contains(&x)).then(|| ((x - 69.5) / 57.).floor() as i8 - 1)
}
fn meter(id: usize, x: f32, y: f32) -> Option<(audio::Channel, u8)> {
    use audio::Channel::*;
    match id {
        13 if y >= 85. => Some((Output, level(x))),
        14 if y <= 138. && (76.0..=120.).contains(&(x - 155.).hypot(y - 118.)) => Some((
            Brightness,
            ((118. - y).max(0.).atan2(155. - x) / std::f32::consts::PI * 100.).round() as u8,
        )),
        15 if (17.0..293.).contains(&x) && (47.0..=165.).contains(&y) => {
            let col = ((x - 17.) / 92.).floor() as usize;
            ((x - 63. - 92. * col as f32).abs() <= 24.).then(|| {
                (
                    App(col),
                    ((153. - y) / 93. * 100.).round().clamp(0., 100.) as u8,
                )
            })
        }
        _ => None,
    }
}
impl App {
    pub(crate) fn arrange_icons(&mut self) {
        if !self.s.demo {
            self.flow.schedule(
                self.v.hwnd,
                &self.s.quick.monitors,
                self.widgets.rects(),
                self.widgets.editing(),
                self.s.motion,
            );
        }
    }
    pub(crate) fn uncover_icons(&mut self) {
        if let Some(occupied) = self.flow.blocked() {
            self.widgets.occupied(occupied);
            if !self.hidden && !self.widgets.editing() {
                self.widgets.avoid_icons(
                    self.v.hwnd,
                    &self.v.scene,
                    &self.s,
                    self.s.widgets.enabled,
                );
            }
        }
    }
    pub(crate) fn in_widgets(&self) -> bool {
        self.v
            .fly
            .as_ref()
            .is_some_and(|f| f.owner == Owner::Widgets)
    }
    pub(crate) fn widget_interest(&self) -> u32 {
        self.s.widgets.enabled
            | if self.in_widgets() {
                self.s.widgets.preview()
            } else {
                0
            }
    }
    pub(crate) fn open_widgets(&mut self) -> Result<()> {
        self.s.widgets.message = "";
        if self.s.widgets.preview() & DRIVE != 0 {
            self.s.widgets.disk(self.s.demo);
        }
        self.fly(Owner::Widgets, self.v.layout.tools())?;
        if self.widget_interest() & DEVICES != 0 {
            self.query_selected(true);
        }
        Ok(())
    }
    fn refresh_gallery(&mut self, clear: bool) -> Result<()> {
        if let Some(f) = self.v.fly.as_mut().filter(|f| f.owner == Owner::Widgets) {
            if clear {
                f.navigate(&self.v.scene, None)?;
            }
            f.draw(&self.v.scene, &self.s)?;
        }
        Ok(())
    }
    pub(crate) fn move_widgets(&mut self, next: bool) -> Result<()> {
        self.widget_tab((self.s.widgets.tab + if next { 1 } else { 5 }) % 6)
    }
    pub(crate) fn widget_tab(&mut self, tab: usize) -> Result<()> {
        if tab >= GROUPS.len() || !self.in_widgets() {
            return Ok(());
        }
        self.s.widgets.tab = tab;
        self.s.widgets.message = "";
        if self.s.widgets.preview() & DRIVE != 0 {
            self.s.widgets.disk(self.s.demo);
        }
        if self.s.widgets.preview() & DEVICES != 0 {
            self.query_selected(true);
        }
        self.refresh_gallery(true)
    }
    pub(crate) fn toggle_widget(&mut self, id: usize) -> Result<()> {
        if id >= COUNT {
            return Ok(());
        }
        let old = self.s.widgets.enabled;
        let next = old ^ (1 << id);
        let adding = next & (1 << id) != 0;
        self.s.widgets.message = if next.count_ones() > LIMIT {
            "Remove a widget before adding another."
        } else {
            self.widgets.sync(self.v.hwnd, &self.v.scene, &self.s, next);
            if adding && self.widgets.visible() & (1 << id) == 0 {
                self.widgets.sync(self.v.hwnd, &self.v.scene, &self.s, old);
                "Couldn’t place this widget. Try freeing some space."
            } else if !self.s.demo && !shell::save("widgets.txt", &[(next & CORE_MASK).to_string()])
            {
                self.widgets.sync(self.v.hwnd, &self.v.scene, &self.s, old);
                "Couldn’t save this change."
            } else {
                self.s.widgets.enabled = next;
                self.arrange_icons();
                ""
            }
        };
        self.refresh_gallery(false)
    }
    pub(crate) fn sync_widgets(&mut self) {
        let mask = self.s.widgets.enabled;
        if mask == 0 {
            self.arrange_icons();
            return;
        }
        if mask & DRIVE != 0 {
            self.s.widgets.disk(self.s.demo);
        }
        self.widgets.sync(self.v.hwnd, &self.v.scene, &self.s, mask);
        self.arrange_icons();
    }
    pub(crate) fn reflow_widgets(&mut self) {
        let mask = self.s.widgets.enabled;
        if mask != 0 {
            self.widgets
                .reflow(self.v.hwnd, &self.v.scene, &self.s, mask);
            self.arrange_icons();
        }
    }
    pub(crate) fn repaint_widgets(&mut self, dirty: u32) {
        if dirty == 0 || self.hidden {
            return;
        }
        self.widgets
            .repaint(&self.s, dirty & self.s.widgets.enabled);
        if self.in_widgets() && dirty & self.s.widgets.preview() != 0 {
            let _ = self.refresh_gallery(false);
        }
    }
    pub(crate) fn poll_widgets(&mut self, clock: bool) -> Result<()> {
        let mask = self.widget_interest();
        if mask == 0 {
            return Ok(());
        }
        if self.s.widgets.enabled != 0 && self.flow.poll() && !self.widgets.editing() {
            self.arrange_icons();
        }
        let power = (self.s.stats.battery, self.s.stats.ac);
        let power_changed = self.s.widgets.power.replace(power) != Some(power);
        let mut dirty = (1 << 17) | (1 << 18);
        if power_changed {
            dirty |= 1 << 16;
        }
        if clock {
            if mask & DRIVE != 0 {
                self.s.widgets.disk(self.s.demo);
            }
            dirty |= 255 | DRIVE;
        }
        if self.v.tucked {
            if mask & DEVICES != 0 {
                self.query_selected(true);
            }
            if mask & (1 << 22) != 0 && self.scanned.elapsed().as_millis() > 900 {
                self.update_dock()?;
            }
        }
        self.repaint_widgets(dirty & mask);
        Ok(())
    }

    pub(crate) fn widget_event(&mut self, msg: u32, id: usize, l: LPARAM) -> Result<()> {
        if msg == widget_host::REFLOW {
            self.reflow_widgets();
            return Ok(());
        }
        if self.hidden || id >= TOTAL_IDS || self.widgets.visible() & (1 << id) == 0 {
            return Ok(());
        }
        if id >= COUNT {
            if let Err(e) = crate::actions::productivity::studio_click(
                self,
                id - COUNT,
                msg == widget_host::REMOVE,
            ) {
                return self.note(&e);
            }
            return Ok(());
        }
        if msg == widget_host::REMOVE {
            return self.toggle_widget(id);
        }
        let (mut x, mut y) = widget_host::local(l);
        let (w, h) = widget_art::size(id);
        x *= w;
        y *= h;
        // Task completion and transport actions should not steal focus.
        match id {
            8 if (x - 277.).hypot(y - 31.) <= 22. => {
                self.close_expose(false);
                self.wake(true)?;
                self.mode(Mode::Day)?;
                return self.act(Action::FocusEntry);
            }
            8 => {
                if let Some(row) = task_row(y, self.s.tasks.len()) {
                    return self.act(Action::Done(row));
                }
            }
            11 if !self.s.tasks.is_empty() && x >= 242. && (45.0..109.).contains(&y) => {
                return self.act(Action::Done(0))
            }
            12 if !self.s.song.title.is_empty() => {
                if let Some(cmd) = media_button(x, y) {
                    return self.act(Action::Media(cmd));
                }
            }
            13..=15 => {
                if let Some((ch, z)) = meter(id, x, y) {
                    if self.s.quick.level(ch).is_some() {
                        return self.edit(ch, audio::Edit::Level(z));
                    }
                }
            }
            21 if x >= 224. && y < 58. && self.s.quick.wireless.bluetooth.available() => {
                return self.act(Action::Control(Quick::Radio(radios::Kind::Bluetooth)))
            }
            _ => (),
        }
        self.close_expose(false);
        self.wake(true)?;
        if self.s.mode != Mode::Bar || self.v.fly.is_some() {
            self.mode(Mode::Bar)?;
        }
        let action = match id {
            0..=7 => Action::Desktop(Tool::Month),
            8 | 11 | 12 => Action::Show(Mode::Day),
            9 => Action::Focus(1500),
            10 => Action::Focus(300),
            17 | 18 => Action::Activity,
            19 => Action::Open("ms-settings:storagesense"),
            22 => Action::Workspace,
            _ => Action::Control(Quick::Page(match id {
                13 => QuickPage::Sound,
                14 => QuickPage::Main,
                15 => QuickPage::Mixer,
                16 => QuickPage::Power,
                20 => QuickPage::Wifi,
                21 => QuickPage::Bluetooth,
                23 => QuickPage::Phone,
                _ => return Ok(()),
            })),
        };
        self.act(action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn availability_and_gallery_agree() {
        assert!(valid(0));
        assert!(valid(0b111111));
        assert!(!valid(0b1111111));
        assert!(!valid(1 << COUNT));
        assert!(!valid(u32::MAX));
        let mut p = Prefs::new(true);
        let mut all = 0;
        for tab in 0..GROUPS.len() {
            p.tab = tab;
            assert_eq!(p.preview() & all, 0);
            all |= p.preview();
        }
        assert_eq!(all, (1 << COUNT) - 1);
    }
    #[test]
    fn click_targets_respect_edges() {
        assert_eq!(
            [98., 155., 212.].map(|x| media_button(x, 123.)),
            [Some(-1), Some(0), Some(1)]
        );
        assert_eq!(media_button(61., 123.), None);
        assert_eq!(meter(14, 57., 118.), Some((audio::Channel::Brightness, 0)));
        assert_eq!(
            meter(14, 253., 118.),
            Some((audio::Channel::Brightness, 100))
        );
        assert_eq!(meter(14, 155., 20.), Some((audio::Channel::Brightness, 50)));
        assert_eq!(meter(15, 247., 60.), Some((audio::Channel::App(2), 100)));
        assert_eq!(meter(15, 109., 60.), None);
        assert_eq!(task_row(52., 3), None);
        assert_eq!(task_row(55., 2), Some(0));
        assert_eq!(task_row(111., 1), None);
        assert_eq!(task_row(186., 3), Some(2));
        assert_eq!(task_row(187., 7), None);
        assert_eq!([level(10.), level(155.), level(304.)], [0, 50, 100]);
    }
}
