#![windows_subsystem = "windows"]
mod audio;
mod control;
mod panel;
use quick::{Command as Quick, Page as QuickPage};
mod backlight;
mod devices;
mod edge;
mod flyout;
mod grid;
mod quick;
mod radios;
mod screens;
use flyout::{Flyout, Owner};
use grid::Grid;
mod model;
mod paint;
mod shell;
mod taskbar;
mod ui;
mod winkey;
use model::*;
use paint::*;
use std::{cell::RefCell, sync::mpsc::Receiver, time::Instant};
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::{LibraryLoader::GetModuleHandleW, WinRT::*},
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
};
const LOST: u32 = WM_APP + 2;
const REPOSITION: u32 = WM_APP + 3;
const OPEN: u32 = WM_APP + 4;
const LEAVE: u32 = 0x02a3;
const POLL: usize = 1;
const HOVERING: usize = 2;
const DISMISS: usize = 3;
const SETTLED: usize = 4;
const STREAM: usize = 5;
const CLOCK: usize = 6;
const NOTICE: usize = 7;
const REFRESH: usize = 8;
const END_FLY: usize = 9;
const TRIM: usize = 10;
const EDGE: usize = 11;
const EDGE_MS: u32 = 48;
const PARK: usize = 12;
const WINDOWS_CHANGED: usize = 13;
const QUICK_NOTICE: usize = 14;
const RELEASE_SHAPE: usize = 15;
const CANCEL_DRAG: u32 = WM_APP + 7;
thread_local! {static PREVIOUS:std::cell::Cell<HWND>=const{std::cell::Cell::new(HWND(std::ptr::null_mut()))};}
thread_local! {static LIFTED_HIT:std::cell::Cell<Option<Box2>>=const{std::cell::Cell::new(None)};}
thread_local! {static HIT:RefCell<(f32,Vec<Box2>)>=const{RefCell::new((1.,Vec::new()))};}
fn point(l: LPARAM) -> (f32, f32) {
    (l.0 as i16 as f32, (l.0 >> 16) as i16 as f32)
}
unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let post = |msg| {
        let _ = PostMessageW(Some(h), msg, WPARAM(0), LPARAM(0));
    };
    match m {
        WM_NCHITTEST => {
            let (x, y) = point(l);
            let mut p = POINT {
                x: x as _,
                y: y as _,
            };
            let _ = ScreenToClient(h, &mut p);
            let inside = HIT.with_borrow(|(k, z)| {
                let (x, y) = (p.x as f32 / k, p.y as f32 / k);
                z.iter().any(|a| a.has(x, y)) || LIFTED_HIT.get().is_some_and(|a| a.has(x, y))
            });
            return LRESULT(if inside {
                HTCLIENT as isize
            } else {
                HTTRANSPARENT as isize
            });
        }
        WM_CAPTURECHANGED | WM_CANCELMODE => post(CANCEL_DRAG),
        WM_ACTIVATE if w.0 & 65535 == 0 => post(LOST),
        WM_ACTIVATE if l.0 != 0 => PREVIOUS.set(HWND(l.0 as _)),
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE => post(REPOSITION),
        WM_ERASEBKGND => return LRESULT(1),
        WM_DESTROY => PostQuitMessage(0),
        _ => (),
    }
    DefWindowProcW(h, m, w, l)
}
#[derive(Clone, Copy, PartialEq)]
struct Screen {
    edge_bottom: i32,
    r: RECT,
    scale: f32,
}
impl Screen {
    fn fit(mut r: RECT, edge_bottom: i32, dpi: u32, lifted: bool) -> Self {
        let factor = dpi.max(48) as f32 / 96.;
        if lifted {
            r.bottom -= (factor * 78.).round() as i32;
        }
        let scale = factor
            .min((r.right - r.left) as f32 / 1420.)
            .min((r.bottom - r.top) as f32 / 818.);
        Self {
            edge_bottom,
            r,
            scale: scale.max(0.1),
        }
    }
    fn on_display(m: &screens::Monitor, lifted: bool, hidden_taskbar: bool) -> Self {
        let edge = if hidden_taskbar {
            m.bounds.bottom
        } else {
            m.work.bottom
        };
        Self::fit(m.work, edge, m.dpi, lifted)
    }
    unsafe fn current(s: &State) -> Result<Self> {
        if !s.demo {
            if let Some(m) = s.quick.monitors.get(s.quick.current) {
                return Ok(Self::on_display(m, s.lifted, s.hide_taskbar));
            }
        }
        let mut r = RECT::default();
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut r as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )?;
        if s.demo {
            r = RECT {
                left: 0,
                top: 0,
                right: GetSystemMetrics(SM_CXSCREEN),
                bottom: GetSystemMetrics(SM_CYSCREEN),
            };
        }
        Ok(Self::fit(r, r.bottom, GetDpiForSystem(), s.lifted))
    }
    fn width(self) -> f32 {
        (self.r.right - self.r.left) as f32 / self.scale
    }
    fn layout(self, mode: Mode) -> Layout {
        Layout::new(self.width(), 807., mode)
    }
    unsafe fn position(self, h: HWND) -> Result<()> {
        let height = (818. * self.scale).floor() as i32;
        SetWindowPos(
            h,
            Some(HWND_TOPMOST),
            self.r.left,
            self.r.bottom - height,
            self.r.right - self.r.left,
            height,
            SWP_NOACTIVATE,
        )
    }
}
struct Peek {
    layer: Layer,
    slot: usize,
    page: usize,
    clicked: bool,
    wins: Vec<shell::Window>,
    hits: ui::Hits,
    thumbs: Vec<shell::Thumb>,
}
// Keep the Today highlight and completion tick on their own visuals so
// crossing cards never needs to paint the panel's full-resolution surface.
struct DayHover {
    light: Rollover,
    check: Layer,
}
impl DayHover {
    fn new(scene: &Scene, parent: &Layer) -> Result<Self> {
        let light = Rollover::new(scene, parent)?;
        let check = scene.texture(b(0., 0., 18., 30.), 0., 1., Some(parent))?;
        scene.paint(&check, |c| c.sym("\u{e73e}", b(0., 0., 18., 30.), 13, GOLD))?;
        check.node.SetIsVisible(false)?;
        Ok(Self { light, check })
    }
    fn select(&mut self, scene: &Scene, hits: &ui::Hits, a: Action) -> Result<()> {
        let target = hits.iter().find(|(_, act)| *act == a).map(|h| h.0);
        self.light.set(scene, target)?;
        if let Some(t) = target.filter(|_| matches!(a, Action::Done(_))) {
            self.check.node.SetOffset(windows_numerics::Vector3 {
                X: t.x + 9.,
                Y: t.y,
                Z: 0.,
            })?;
            self.check.node.SetIsVisible(true)
        } else {
            self.check.node.SetIsVisible(false)
        }
    }
}
struct View {
    scene: Scene,
    tucked: bool,
    lens: Option<Lens>,
    day_hover: Option<DayHover>,
    screen: Screen,
    layout: Layout,
    hwnd: HWND,
    date: ClockPill,
    day_from_date: bool,
    media: Layer,
    apps: Layer,
    cpu: Layer,
    desk: Layer,
    status: Layer,
    icons: Vec<Layer>,
    mode: Mode,
    home: Option<Grid>,
    library: Option<Grid>,
    fly: Option<Flyout>,
    retired: Option<Layer>,
    panel: Option<Layer>,
    closing: Option<Layer>,
    hits: ui::Hits,
    peek: Option<Peek>,
    hover: Option<usize>,
}
impl View {
    unsafe fn new(hwnd: HWND, s: &State, screen: Screen) -> Result<Self> {
        screen.position(hwnd)?;
        let scene = Scene::new(hwnd, screen.scale, s.motion)?;
        let layout = screen.layout(Mode::Bar).with_pins(s.groups.len());
        let date = ClockPill::new(&scene, layout)?;
        let media = scene.pill(layout.main, 21., true)?;
        let apps = scene.pill(layout.apps, 17.5, false)?;
        let cpu = scene.pill(layout.cpu, 17.5, true)?;
        let desk = scene.pill(layout.desk, 17.5, true)?;
        let status = scene.pill(layout.status, 17.5, true)?;
        let mut icons = vec![];
        for i in 0..layout.slots {
            let a = layout.icon(i);
            let layer = scene.texture(b(a.x + 2., a.y + 7., 28., 28.), 0., 1.75, None)?;
            icons.push(layer);
        }
        let mut v = Self {
            tucked: false,
            lens: Lens::new(&scene).ok(),
            day_hover: None,
            scene,
            screen,
            layout,
            hwnd,
            date,
            day_from_date: false,
            media,
            apps,
            cpu,
            desk,
            status,
            icons,
            mode: Mode::Bar,
            home: None,
            library: None,
            fly: None,
            retired: None,
            panel: None,
            closing: None,
            hits: vec![],
            peek: None,
            hover: None,
        };
        v.dock(s)?;
        v.scene.paint(&v.status, |c| panel::tray(c, &s.quick))?;
        v.scene.paint(&v.desk, ui::desk)?;
        v.date.paint(&v.scene, s)?;
        v.scene.paint(&v.media, |c| ui::media(c, s))?;
        v.scene.paint(&v.cpu, |c| ui::cpu(c, s))?;
        v.region(false);
        Ok(v)
    }
    fn timer(&self, id: usize, delay: u32) {
        unsafe {
            SetTimer(Some(self.hwnd), id, delay, None);
        }
    }
    fn cancel(&self, id: usize) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), id);
        }
    }
    fn layout_for(&self, mode: Mode, s: &State) -> Layout {
        let mut l = self.screen.layout(mode).with_pins(s.groups.len());
        if mode == Mode::Day && self.day_from_date {
            l.main.x = (l.date.x + (l.date.w - l.main.w) * 0.5)
                .round()
                .clamp(12., self.screen.width() - l.main.w - 12.);
        }
        l
    }
    fn source(&self, mode: Mode, l: Layout) -> Box2 {
        match mode {
            Mode::Day if self.day_from_date => l.date,
            Mode::Day | Mode::Bar => l.media,
            _ => {
                let a = l.icon(0);
                b(a.x, l.apps.y, a.w, 35.)
            }
        }
    }
    fn pill_for(&self, anchor: Box2) -> Option<&Layer> {
        // A nested panel button is not a deformable dock surface.
        if anchor.h > 48. {
            return None;
        }
        let center = anchor.x + anchor.w * 0.5;
        [
            &self.date.base,
            &self.status,
            &self.media,
            &self.apps,
            &self.cpu,
            &self.desk,
        ]
        .into_iter()
        .find(|p| p.bounds.has(center, anchor.y + 0.5) && (p.bounds.y - anchor.y).abs() < 1.)
    }
    fn dock(&mut self, s: &State) -> Result<()> {
        let next = self.layout_for(self.mode, s);
        let changed = next != self.layout;
        if changed {
            self.clear_lens();
            self.cancel(HOVERING);
            self.lift(None)?;
        }
        self.arrange(s, next, true)?;
        if changed {
            self.region(self.scene.motion);
            self.timer(SETTLED, 220);
        }
        Ok(())
    }
    fn arrange(&mut self, s: &State, next: Layout, redraw: bool) -> Result<()> {
        let resized = next.apps.w != self.apps.bounds.w || next.apps.h != self.apps.bounds.h;
        let reflow = resized || self.icons.len() < next.slots;
        if resized {
            self.scene.remove(&self.apps);
            self.apps = self.scene.pill(next.apps, 17.5, false)?;
        }
        while self.icons.len() > next.slots {
            let icon = self.icons.pop().unwrap();
            self.scene.remove(&icon);
        }
        while self.icons.len() < next.slots {
            let a = next.icon(self.icons.len());
            self.icons.push(
                self.scene
                    .texture(b(a.x + 2., a.y + 7., 28., 28.), 0., 1.75, None)?,
            );
        }
        if reflow {
            self.scene.dock_stack(&self.apps, &self.icons)?;
        }
        if next != self.layout {
            self.date.arrange(&self.scene, next)?;
            self.scene.slide(&mut self.apps, next.apps.x, next.apps.y)?;
            self.scene.slide(&mut self.cpu, next.cpu.x, next.cpu.y)?;
            self.scene
                .slide(&mut self.status, next.status.x, next.status.y)?;
            self.scene.slide(&mut self.desk, next.desk.x, next.desk.y)?;
            self.scene
                .slide(&mut self.media, next.media.x, next.media.y)?;
            if let Some(panel) = &mut self.panel {
                self.scene.slide(panel, next.main.x, next.main.y)?;
            }
            for (i, l) in self.icons.iter_mut().enumerate() {
                let a = next.icon(i);
                self.scene.slide(l, a.x + 2., a.y + 7.)?;
            }
        }
        self.layout = next;
        if redraw || resized {
            self.scene.paint(&self.apps, |c| ui::running(c, s, next))?;
        }
        if redraw {
            for (i, l) in self.icons.iter().enumerate() {
                self.scene.paint(l, |c| ui::app_icon(c, s, i))?;
            }
        }
        Ok(())
    }
    fn region(&self, moving: bool) {
        if self.tucked {
            self.release_input();
            unsafe {
                let empty = CreateRectRgn(0, 0, 0, 0);
                if SetWindowRgn(self.hwnd, Some(empty), true) == 0 {
                    let _ = DeleteObject(empty.into());
                }
            }
            return;
        }
        let l = &self.layout;
        let scale = self.screen.scale;
        let mut areas = vec![l.date, l.media, l.apps, l.cpu, l.status, l.desk];
        if self.panel.is_some() {
            areas.push(l.main);
        }
        if let Some(f) = &self.fly {
            areas.push(f.layer.bounds);
        }
        if let Some(p) = &self.peek {
            areas.push(p.layer.bounds);
            areas.push(b(
                p.layer.bounds.x,
                p.layer.bounds.y + p.layer.bounds.h,
                p.layer.bounds.w,
                23.,
            ));
        }
        self.lifted_hit();
        HIT.with_borrow_mut(|z| *z = (scale, areas.clone()));
        for (origin, to) in self.fly.iter().map(|f| (f.origin, f.layer.bounds)) {
            let x = origin.x.min(to.x);
            let y = origin.y.min(to.y);
            areas.push(b(
                x,
                y,
                (origin.x + origin.w).max(to.x + to.w) - x,
                (origin.y + origin.h).max(to.y + to.h) - y,
            ));
        }
        if let Some(l) = &self.retired {
            areas.push(l.bounds);
        }
        if moving {
            let bar = self.screen.layout(Mode::Bar);
            areas.push(b(0., bar.main.y - 14., self.screen.width(), 57.));
            if let Some(ref old) = self.closing {
                areas.push(old.bounds);
            }
            // Covers the traveling silhouette, including when a click on the
            // left clock creates a card well outside the center launcher.
            if self.panel.is_some() {
                areas.push(b(
                    l.main.x - 12.,
                    l.main.y - 7.,
                    l.main.w + 24.,
                    807. - l.main.y + 8.,
                ));
            }
            let max = self.screen.layout(Mode::Search).main;
            areas.push(b(max.x - 20., 12., max.w + 120., 798.));
        }
        unsafe {
            let mask = CreateRectRgn(0, 0, 0, 0);
            for a in areas {
                let pad = if a.h > 80. { 28. } else { 14. };
                let px = |x: f32| (x * scale).round() as i32;
                let r = CreateRectRgn(
                    px(a.x - pad),
                    px(a.y - pad - 5.),
                    px(a.x + a.w + pad),
                    px(a.y + a.h + pad),
                );
                CombineRgn(Some(mask), Some(mask), Some(r), RGN_OR);
                let _ = DeleteObject(r.into());
            }
            if SetWindowRgn(self.hwnd, Some(mask), true) == 0 {
                let _ = DeleteObject(mask.into());
            }
        }
    }
    fn settle(&mut self) {
        if let Some(l) = self.closing.take() {
            self.scene.remove(&l);
        }
        self.scene.trim_wave();
        self.region(false);
    }
    fn regrid(&mut self, s: &State, all: bool) -> Result<()> {
        let active = (self.mode == Mode::All && all) || (self.mode == Mode::Home && !all);
        let bounds = self.layout_for(Mode::Home, s).main;
        let built = Grid::build(&self.scene, s, bounds, all)?;
        if active {
            self.clear_lens();
            if let Some(old) = self.panel.take() {
                self.scene.remove(&old);
            }
            self.scene.attach(&built.frame)?;
            self.hits = built.hits.clone();
            self.panel = Some(built.frame.clone());
        }
        if all {
            self.library = Some(built)
        } else {
            self.home = Some(built)
        }
        Ok(())
    }
    fn reset_grids(&mut self, s: &State) -> Result<()> {
        self.regrid(s, false)?;
        if self.mode == Mode::All {
            self.regrid(s, true)?;
        } else {
            self.library = None;
        }
        Ok(())
    }
    fn select_grid(&mut self, a: Action, press: bool) -> Result<()> {
        let grid = match self.mode {
            Mode::Home => &mut self.home,
            Mode::All => &mut self.library,
            _ => return Ok(()),
        };
        if let Some(g) = grid {
            g.highlight(&self.scene, a, press)?;
        }
        Ok(())
    }
    fn draw(&mut self, s: &State) -> Result<()> {
        if matches!(self.mode, Mode::Home | Mode::All) {
            let grid = if self.mode == Mode::Home {
                &mut self.home
            } else {
                &mut self.library
            };
            if let Some(g) = grid {
                g.notice(&self.scene, &s.note)?;
            }
            return self.select_grid(s.hot, false);
        }
        if let Some(l) = &self.panel {
            self.scene.paint(l, |c| ui::panel(c, s, &mut self.hits))?;
            if let Some(day) = &mut self.day_hover {
                day.select(&self.scene, &self.hits, s.hot)?;
            }
        }
        Ok(())
    }
    fn transition(&mut self, s: &State) -> Result<()> {
        self.clear_lens();
        self.day_hover = None;
        self.drop_peek();
        self.pop_down(false)?;
        self.select_grid(Action::None, false)?;
        if let Some(l) = self.closing.take() {
            self.scene.remove(&l);
        }
        let layout = self.layout_for(s.mode, s);
        let from = if self.mode == Mode::Bar {
            self.source(s.mode, layout)
        } else {
            self.layout.main
        };
        let to = layout.main;
        self.hits.clear();
        let returning = self.source(self.mode, self.layout);
        let old = self.panel.take();
        self.arrange(s, layout, false)?;
        if let Some(old) = old {
            if s.mode == Mode::Bar && self.scene.motion {
                self.scene
                    .collapse(&old, returning, self.pill_for(returning))?;
                self.closing = Some(old);
            } else {
                self.scene.remove(&old);
            }
        }
        if s.mode != Mode::Bar {
            if matches!(s.mode, Mode::Home | Mode::All) {
                let all = s.mode == Mode::All;
                let cached = if all {
                    self.library.as_ref().is_some_and(|g| g.page == s.page)
                } else {
                    self.home.is_some()
                };
                if !cached {
                    self.regrid(s, all)?;
                }
                let g = if all {
                    self.library.as_ref()
                } else {
                    self.home.as_ref()
                }
                .unwrap();
                self.scene.attach(&g.frame)?;
                self.hits = g.hits.clone();
                let mut frame = g.frame.clone();
                frame.bounds = to;
                self.panel = Some(frame);
            } else {
                let body = self.scene.layer(to, 27.)?;
                if s.mode == Mode::Day {
                    self.day_hover = Some(DayHover::new(&self.scene, &body)?);
                }
                self.panel = Some(body);
            }
            self.mode = s.mode;
            let surface = self.panel.as_ref().unwrap();
            if from != to {
                let ms = match s.mode {
                    Mode::Search => 165,
                    Mode::Home | Mode::All => 194,
                    _ => 238,
                };
                self.scene.reveal(surface, from, ms, self.pill_for(from))?;
            } else {
                self.scene.reset(surface)?;
                if self.scene.motion {
                    self.scene.fade(surface, 0.72, 1., 95)?;
                }
            }
            self.draw(s)?;
        } else {
            self.mode = Mode::Bar;
            self.day_from_date = false;
        }
        self.region(self.scene.motion);
        self.timer(SETTLED, if s.mode == Mode::Bar { 247 } else { 419 });
        Ok(())
    }
    fn finish_fly(&mut self) {
        self.cancel(END_FLY);
        if let Some(exit) = self.retired.take() {
            self.scene.remove(&exit);
        }
    }
    fn pop_down(&mut self, animated: bool) -> Result<()> {
        if !animated {
            self.finish_fly();
        }
        if let Some(f) = self.fly.take() {
            self.clear_lens();
            if animated {
                self.finish_fly();
            }
            if animated && self.scene.motion {
                self.scene
                    .collapse(&f.layer, f.origin, self.pill_for(f.origin))?;
                self.retired = Some(f.layer);
                self.timer(END_FLY, 231);
            } else {
                self.scene.remove(&f.layer);
            }
            self.region(false);
        }
        Ok(())
    }
    fn open_fly(&mut self, s: &State, owner: Owner, anchor: Box2) -> Result<()> {
        self.clear_lens();
        self.drop_peek();
        self.lift(None)?;
        let same = self
            .fly
            .as_ref()
            .is_some_and(|p| p.origin == anchor && p.owner == owner);
        self.pop_down(same)?;
        if !same {
            self.select_grid(Action::None, false)?;
            self.fly = Some(Flyout::open(
                &self.scene,
                s,
                anchor,
                owner,
                self.screen.width(),
                self.pill_for(anchor),
            )?);
            if self.scene.motion {
                self.timer(RELEASE_SHAPE, 382);
            }
            self.region(false);
        }
        Ok(())
    }
    fn anchor(&self, x: f32, y: f32) -> Box2 {
        let l = &self.layout;
        if let Some(slot) = self.dock_slot(x, y) {
            let a = l.icon(slot);
            return b(a.x, l.apps.y, a.w, 35.);
        }
        for a in [l.cpu, l.status, l.date, l.media, l.desk] {
            if a.has(x, y) {
                return a;
            }
        }
        if let Some((a, _)) = self
            .hits
            .iter()
            .rev()
            .find(|(r, _)| r.has(x - l.main.x, y - l.main.y))
        {
            return b(l.main.x + a.x, l.main.y + a.y, a.w, a.h);
        }
        l.main
    }
    // The window region already covers a generous shadow margin. Extend
    // only the interactive part over the raised icon, with no HRGN rebuild.
    fn release_input(&self) {
        HIT.with_borrow_mut(|z| z.1.clear());
        LIFTED_HIT.set(None);
    }
    fn lifted_hit(&self) {
        LIFTED_HIT.set(self.hover.map(|i| {
            let a = self.layout.icon(i);
            b(a.x - 2.5, a.y - 8., 37., 38.)
        }));
    }
    fn dock_slot(&self, x: f32, y: f32) -> Option<usize> {
        if self.panel.is_some() && self.layout.main.has(x, y) {
            return None;
        }
        self.layout.dock(x, y).or_else(|| {
            self.hover
                .filter(|_| LIFTED_HIT.get().is_some_and(|a| a.has(x, y)))
        })
    }
    fn lift(&mut self, slot: Option<usize>) -> Result<()> {
        if self.hover == slot {
            return Ok(());
        }
        let old = self.hover;
        self.hover = slot;
        self.lifted_hit();
        for (i, l) in self.icons.iter_mut().enumerate() {
            let distance = |j: usize| {
                if i / self.layout.cols == j / self.layout.cols {
                    i.abs_diff(j)
                } else {
                    10
                }
            };
            let d = slot.map_or(10, distance);
            let before = old.map_or(10, distance);
            if d > 2 && before > 2 {
                continue;
            }
            let dir = if slot.is_some_and(|j| i < j) { -1. } else { 1. };
            let shift = match d {
                1 => 4.5 * dir,
                2 => 2.0 * dir,
                _ => 0.,
            };
            let a = self.layout.icon(i);
            self.scene.glide(
                l,
                a.x + 2. + shift,
                a.y + 7. - if d == 0 { 1.5 } else { 0. },
                136,
            )?;
            if d == before {
                continue;
            }
            self.scene.lift(
                l,
                match d {
                    0 => 1.,
                    1 => 0.36,
                    2 => 0.08,
                    _ => 0.,
                },
            )?;
        }
        Ok(())
    }
    fn drop_peek(&mut self) {
        self.cancel(STREAM);
        self.cancel(HOVERING);
        self.cancel(DISMISS);
        if let Some(p) = self.peek.take() {
            self.clear_lens();
            self.scene.remove(&p.layer);
            self.region(false);
        }
    }
    fn preview(&mut self, s: &State, i: usize, clicked: bool) -> Result<()> {
        self.drop_peek();
        let Some(group) = s.group(i) else {
            return Ok(());
        };
        let app = group.item(s);
        let wins: Vec<_> = group
            .wins
            .iter()
            .map(|&idx| &s.wins[idx])
            .filter(|w| w.alive())
            .cloned()
            .collect();
        if wins.is_empty() && group.catalog().is_none() {
            return Ok(());
        }
        let (w, h) = if wins.is_empty() {
            (164., 36.)
        } else {
            (
                12. + wins.len().min(5) as f32 * 234.,
                if wins.len() > 5 { 226. } else { 188. },
            )
        };
        let src = self.layout.icon(i);
        let x = (src.x + 16. - w * 0.5).clamp(12., self.screen.width() - w - 12.);
        let area = b(x, (self.layout.apps.y - h - 19.).max(8.), w, h);
        let layer = self
            .scene
            .layer(area, if wins.is_empty() { 17. } else { 19. })?;
        let mut hits = vec![];
        self.scene
            .paint(&layer, |c| ui::previews(c, s, &mut hits, app, &wins, 0))?;
        self.scene.reveal(
            &layer,
            b(src.x, self.layout.apps.y, 32., 35.),
            220,
            Some(&self.apps),
        )?;
        self.peek = Some(Peek {
            layer,
            slot: i,
            page: 0,
            clicked,
            wins,
            hits,
            thumbs: vec![],
        });
        self.region(false);
        self.timer(STREAM, if self.scene.motion { 309 } else { 10 });
        if self.scene.motion {
            self.timer(RELEASE_SHAPE, 382);
        }
        Ok(())
    }
    fn paint_preview(&mut self, s: &State) -> Result<()> {
        if let Some(p) = &mut self.peek {
            if let Some(group) = s.group(p.slot) {
                self.scene.paint(&p.layer, |c| {
                    ui::previews(c, s, &mut p.hits, group.item(s), &p.wins, p.page)
                })?;
            }
        }
        Ok(())
    }
    fn thumbs(&mut self) {
        if let Some(p) = &mut self.peek {
            let a = p.layer.bounds;
            for (i, w) in p.wins.iter().skip(p.page * 5).take(5).enumerate() {
                let rect = b(
                    a.x + ui::preview_inset(p.wins.len(), p.page) + 20. + i as f32 * 234.,
                    a.y + 49.,
                    204.,
                    120.,
                );
                if let Ok(t) = shell::thumb(self.hwnd, w.hwnd, rect, self.screen.scale) {
                    p.thumbs.push(t);
                }
            }
        }
    }
    fn clear_lens(&mut self) {
        if let Some(lens) = &mut self.lens {
            lens.detach();
        }
    }
    fn shine(&mut self, x: f32, y: f32) {
        let Some(lens) = &mut self.lens else { return };
        let touched = |layer: &Layer, hits: &ui::Hits| {
            hits.iter()
                .rev()
                .find(|(a, _)| a.has(x - layer.bounds.x, y - layer.bounds.y))
                .map(|h| h.0)
        };
        let target = if let Some(f) = &self.fly {
            let rect = touched(&f.layer, &f.hits).or_else(|| {
                if f.owner != Owner::Activity {
                    return None;
                }
                ui::stat_cards()
                    .into_iter()
                    .find(|a| a.has(x - f.layer.bounds.x, y - f.layer.bounds.y))
            });
            rect.map(|a| (&f.layer, a, if a.h > 50. { 15. } else { 11. }))
        } else if let Some(p) = self.peek.as_ref().filter(|p| p.layer.bounds.has(x, y)) {
            touched(&p.layer, &p.hits).map(|a| (&p.layer, a, 12.))
        } else if let Some(l) = self.panel.as_ref().filter(|l| l.bounds.has(x, y)) {
            touched(l, &self.hits).map(|a| {
                let radius = match self.mode {
                    Mode::Day if a.h == 30. => 9.,
                    Mode::Day if a.h == 34. => 10.,
                    Mode::Day if a.h == 65. => 16.,
                    Mode::Day if a.h == 43. => 18.,
                    Mode::Day => 15.,
                    Mode::Home | Mode::All if a.h >= 70. => 15.55,
                    _ => 12.,
                };
                (l, a, radius)
            })
        } else if self.layout.date.has(x, y) {
            let clock = self.layout.date;
            Some((
                &self.date.base,
                b(clock.x - self.date.base.bounds.x, 0., clock.w, clock.h),
                17.5,
            ))
        } else {
            [&self.apps, &self.cpu, &self.status, &self.desk, &self.media]
                .into_iter()
                .find(|l| l.bounds.has(x, y))
                .map(|l| (l, b(0., 0., l.bounds.w, l.bounds.h), l.bounds.h / 2.))
        };
        let result = match target {
            Some((layer, rect, r)) => lens.track(
                &self.scene,
                layer,
                rect,
                r,
                (x, y),
                self.fly.is_some() || self.peek.is_some() || self.mode != Mode::Bar,
            ),
            None => lens.leave(&self.scene),
        };
        if result.is_err() {
            // A compositor without the optional effect still has all controls.
            lens.detach();
            self.lens = None;
        }
    }
    fn hit(&self, x: f32, y: f32) -> Action {
        let get = |a: Box2, h: &ui::Hits| {
            h.iter()
                .rev()
                .find(|(r, _)| r.has(x - a.x, y - a.y))
                .map_or(Action::None, |v| v.1)
        };
        if let Some(p) = &self.peek {
            if p.layer.bounds.has(x, y) {
                return get(p.layer.bounds, &p.hits);
            }
        }
        let l = &self.layout;
        if let Some(i) = self.dock_slot(x, y) {
            return Action::Dock(i);
        }
        if self.panel.is_some() && l.main.has(x, y) {
            get(l.main, &self.hits)
        } else if l.date.has(x, y) || l.media.has(x, y) {
            Action::Show(if self.mode == Mode::Day {
                Mode::Bar
            } else {
                Mode::Day
            })
        } else if l.cpu.has(x, y) {
            Action::Activity
        } else if l.status.has(x, y) {
            Action::Control(Quick::Page(QuickPage::Main))
        } else if l.desk.has(x, y) {
            Action::Desk
        } else {
            Action::None
        }
    }
}
struct App {
    v: View,
    s: State,
    rx: Receiver<shell::Update>,
    router: Option<winkey::Router>,
    taskbar: taskbar::Controller,
    edge: edge::Edge,
    hidden: bool,
    tracking: bool,
    shell_message: u32,
    scanned: Instant,
    devices: Option<devices::Service>,
    drag: Option<control::Drag>,
    destination: Option<(usize, Instant)>,
}
impl App {
    fn mode(&mut self, m: Mode) -> Result<()> {
        self.end_drag();
        self.v.pop_down(false)?;
        // Launcher opens from retained content. Enumerating other processes
        // or extracting icons here would block first paint.
        if m != Mode::Search {
            self.s.query.clear();
            self.s.selected = 0;
        }
        self.s.note.clear();
        self.s.page = 0;
        self.s.hot = Action::None;
        self.v.drop_peek();
        self.v.lift(None)?;
        if m != Mode::Bar {
            self.focus();
        }
        let changed = self.v.mode != m;
        if m == Mode::Bar {
            self.v.timer(TRIM, 30_000);
        } else {
            self.v.cancel(TRIM);
        }
        self.s.mode = m;
        if m != Mode::Bar {
            self.s.ensure_icons();
        }
        if changed {
            self.v.transition(&self.s)
        } else {
            self.v.draw(&self.s)
        }
    }
    fn results(&mut self) -> Result<()> {
        if self.s.query.is_empty() {
            return self.mode(Mode::Home);
        }
        self.s.search();
        self.mode(Mode::Search)
    }
    fn launch(&mut self, path: &str) -> Result<()> {
        if let Some(page) = QuickPage::route(path) {
            if self.s.mode == Mode::Search {
                self.mode(Mode::Bar)?;
            }
            return self.quick_page(page, self.v.layout.status);
        }
        if self.s.demo && (path.starts_with("ms-") || path == "DisplaySwitch.exe") {
            return self.mode(Mode::Bar);
        }
        let system_path;
        let path = if path == "DisplaySwitch.exe" {
            system_path = std::path::PathBuf::from(
                std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()),
            )
            .join("System32")
            .join(path);
            system_path.to_str().unwrap_or(path)
        } else {
            path
        };
        if shell::launch(path) {
            self.mode(Mode::Bar)
        } else {
            if self.s.mode == Mode::Bar {
                self.mode(Mode::Home)?;
            }
            self.note("Windows couldn’t open that item")
        }
    }
    fn note(&mut self, msg: &str) -> Result<()> {
        self.s.note = msg.into();
        self.v.timer(NOTICE, 2300);
        self.v.draw(&self.s)
    }
    fn tasks(&mut self) -> Result<()> {
        if !self.s.demo && !shell::save("today.txt", &self.s.tasks) {
            return self.note("Changes couldn’t be saved");
        }
        self.v.draw(&self.s)
    }
    fn focus(&self) {
        unsafe {
            let h = self.v.hwnd;
            if GetForegroundWindow() != h {
                let previous = GetForegroundWindow();
                if !previous.0.is_null() {
                    PREVIOUS.set(previous);
                }
                let _ = SetForegroundWindow(h);
            }
            let _ = SetFocus(Some(h));
        }
    }
    fn restore_focus(&self) {
        unsafe {
            let other = PREVIOUS.get();
            if GetForegroundWindow() == self.v.hwnd
                && other != self.v.hwnd
                && !other.0.is_null()
                && IsWindowVisible(other).as_bool()
            {
                let _ = SetForegroundWindow(other);
            }
        }
    }
    fn clear_fly(&mut self, animated: bool) -> Result<()> {
        self.end_drag();
        self.s.hot = Action::None;
        self.v.pop_down(animated)?;
        if self.s.mode == Mode::Bar {
            self.restore_focus();
        } else if matches!(self.s.mode, Mode::Day | Mode::Search) {
            self.v.draw(&self.s)?;
        }
        Ok(())
    }
    fn fly(&mut self, owner: Owner, anchor: Box2) -> Result<()> {
        self.focus();
        self.s.hot = Action::None;

        if let Some(day) = &mut self.v.day_hover {
            day.select(&self.v.scene, &self.v.hits, Action::None)?;
        }
        self.v.open_fly(&self.s, owner, anchor)?;
        if self.v.fly.is_none() && self.s.mode == Mode::Bar {
            self.restore_focus();
        }
        Ok(())
    }
    fn context(&mut self, x: f32, y: f32) -> Result<()> {
        if self
            .v
            .fly
            .as_ref()
            .is_some_and(|f| f.layer.bounds.has(x, y))
        {
            return self.clear_fly(true);
        }
        let source = self.v.anchor(x, y);
        let owner = match self.v.hit(x, y) {
            Action::Dock(0) => Owner::Start,
            Action::Dock(i) if i <= self.s.groups.len() => self.s.groups[i - 1]
                .catalog()
                .map_or(Owner::Live(i), Owner::App),
            Action::Run(Target::App(i)) => Owner::App(i),
            Action::Control(_) => Owner::Tray,
            Action::Activity => Owner::Performance,
            Action::Desk => Owner::Desktop,
            Action::Show(_) if self.v.layout.date.has(x, y) => Owner::Date,
            Action::Show(_) if self.v.layout.media.has(x, y) => Owner::Media,
            _ => return self.clear_fly(true),
        };
        self.fly(owner, source)
    }
    fn choose_fly(&mut self, hit: Option<usize>) -> Result<()> {
        let Some(f) = &self.v.fly else { return Ok(()) };
        let Some((_, action)) = hit.and_then(|i| f.hits.get(i)).copied() else {
            return Ok(());
        };
        let origin = f.origin;
        if let Action::Control(cmd) = action {
            return self.control(cmd, origin);
        }
        if action == Action::Dismiss {
            return self.clear_fly(true);
        }
        if action == Action::Activity {
            return self.fly(Owner::Activity, origin);
        }
        if action == Action::Motion && f.owner == Owner::Activity {
            self.s.hot = Action::None;
            self.act(action)?;
            if let Some(p) = &mut self.v.fly {
                p.draw(&self.v.scene, &self.s)?;
            }
            return Ok(());
        }
        self.s.hot = Action::None;
        self.v.pop_down(!matches!(action, Action::Show(_)))?;
        self.act(action)?;
        if matches!(
            action,
            Action::Pin(_)
                | Action::UndoDock
                | Action::DefaultDock
                | Action::Reorder(_, _)
                | Action::WindowsBar
                | Action::AutoHide
                | Action::Motion
                | Action::WinKey
                | Action::Media(_)
                | Action::Lift
        ) && self.s.mode == Mode::Bar
        {
            self.restore_focus();
        }
        Ok(())
    }
    fn click(&mut self, x: f32, y: f32) -> Result<()> {
        if let Some(p) = self.v.fly.as_ref() {
            if p.layer.bounds.has(x, y) {
                return self.choose_fly(p.hit(x, y));
            }
            if p.origin.has(x, y) {
                return self.clear_fly(true);
            }
            self.v.pop_down(true)?;
            self.s.hot = Action::None;
            if self.v.layout.main.has(x, y) && self.s.mode != Mode::Bar {
                return Ok(());
            }
        }
        let action = self.v.hit(x, y);
        if action == Action::Show(Mode::Day) {
            self.v.day_from_date = self.v.layout.date.has(x, y);
        }
        if let Action::Control(cmd) = action {
            return self.control(cmd, self.v.anchor(x, y));
        }
        if action == Action::Activity {
            return self.fly(Owner::Activity, self.v.anchor(x, y));
        }
        self.act(action)
    }
    fn change_dock(&mut self, action: Action) -> Result<()> {
        if self.s.ordered.is_empty() {
            return Ok(());
        }
        match action {
            Action::Reorder(i, d) => self.s.reorder(i, d),
            Action::Pin(i) => self.s.pin(i),
            Action::DefaultDock => self.s.reset_dock(),
            Action::UndoDock => self.s.undo_dock(),
            _ => return Ok(()),
        }
        self.s.regroup();
        self.s.ensure_icons();
        self.s.hot = Action::None;
        self.v.dock(&self.s)?;
        self.v.reset_grids(&self.s)?;
        self.v.draw(&self.s)
    }
    fn act(&mut self, a: Action) -> Result<()> {
        match a {
            Action::None => (),
            Action::Control(cmd) => return self.control(cmd, self.v.layout.status),
            Action::Back => return self.key(27),
            Action::Show(m) => {
                self.mode(m)?;
                if m == Mode::Bar {
                    self.restore_focus();
                }
            }
            Action::Dismiss => return self.clear_fly(true),
            Action::WinKey => {
                if self.s.key_available {
                    if self.router.is_some() {
                        // Dropping the router unregisters the hook and exits its
                        // message thread. Native Start needs no background hook.
                        self.router.take();
                    } else {
                        self.router = winkey::Router::install(self.v.hwnd);
                        if self.router.is_none() {
                            return self.note("Windows key unavailable. Use Ctrl + Alt + Space.");
                        }
                    }
                    let enabled = self.router.is_some();
                    winkey::ENABLED.store(enabled, std::sync::atomic::Ordering::Relaxed);
                    if !self.s.demo {
                        let _ = shell::save(
                            "native-start.txt",
                            &[if enabled {
                                "glint".into()
                            } else {
                                "native".into()
                            }],
                        );
                    }
                }
            }
            Action::Activity => return self.fly(Owner::Activity, self.v.layout.cpu),
            Action::Reorder(..) | Action::UndoDock | Action::DefaultDock | Action::Pin(_) => {
                return self.change_dock(a)
            }
            Action::Exit => unsafe { PostQuitMessage(0) },
            Action::Lift => {
                self.s.lifted = !self.s.lifted;
                if !self.s.demo {
                    let _ = shell::save(
                        "position.txt",
                        &[if self.s.lifted {
                            "raised".into()
                        } else {
                            "normal".into()
                        }],
                    );
                }
                self.v.timer(REFRESH, 10);
            }
            Action::WindowsBar => {
                if !self.s.demo {
                    self.s.hide_taskbar = !self.s.hide_taskbar;
                    self.taskbar.sync(self.v.hwnd, self.s.hide_taskbar);
                    let pref = if self.s.hide_taskbar {
                        "glint"
                    } else {
                        "native"
                    };
                    let _ = shell::save("taskbar.txt", &[pref.into()]);
                    self.v.timer(REFRESH, 100);
                }
            }
            Action::AutoHide => {
                self.s.auto_hide = !self.s.auto_hide;
                if !self.s.demo {
                    let setting = if self.s.auto_hide { "auto" } else { "pinned" };
                    let _ = shell::save("autohide.txt", &[setting.into()]);
                }
                self.edge.reset();
                self.track_edges();
                if !self.s.auto_hide {
                    self.wake(true)?;
                }
            }
            Action::Motion => {
                self.s.motion = !self.s.motion;
                self.v.scene.motion = self.s.motion;
                self.v.draw(&self.s)?;
            }
            Action::Run(t) => {
                let path = match t {
                    Target::App(i) => self.s.apps[i].path.clone(),
                    Target::Setting(i) => SETTINGS[i].1.into(),
                    Target::File(i) => self.s.files[i].path.clone(),
                    Target::Web => web(&self.s.query),
                    Target::Window(i) => {
                        let Some(h) = self.s.wins.get(i).filter(|w| w.alive()).map(|w| w.hwnd)
                        else {
                            return self.note("That window is no longer open");
                        };
                        self.mode(Mode::Bar)?;
                        shell::activate(h);
                        return Ok(());
                    }
                };
                return self.launch(&path);
            }
            Action::Open(p) => return self.launch(p),
            Action::Desk => {
                self.mode(Mode::Bar)?;
                shell::desktop();
            }
            Action::Dock(0) => {
                if matches!(self.s.mode, Mode::Home | Mode::All | Mode::Search) {
                    self.mode(Mode::Bar)?;
                    self.restore_focus();
                } else {
                    self.mode(Mode::Home)?;
                }
            }
            Action::Dock(i) => {
                let Some(group) = self.s.group(i) else {
                    return Ok(());
                };
                let handles: Vec<_> = group
                    .wins
                    .iter()
                    .map(|&idx| &self.s.wins[idx])
                    .filter(|w| w.alive())
                    .map(|w| w.hwnd)
                    .collect();
                if handles.is_empty() {
                    if let Some(idx) = group.catalog() {
                        return self.launch(&self.s.apps[idx].path.clone());
                    }
                    return self.update_dock();
                }
                self.mode(Mode::Bar)?;
                if handles.len() > 1 {
                    self.v.lift(Some(i))?;
                    self.v.preview(&self.s, i, true)?;
                } else {
                    shell::activate(handles[0]);
                }
            }
            Action::PreviewPage(d) => {
                if let Some(p) = &mut self.v.peek {
                    let pages = p.wins.len().div_ceil(5).max(1) as i32;
                    p.page = (p.page as i32 + d).rem_euclid(pages) as usize;
                    p.thumbs.clear();
                    self.v.cancel(STREAM);
                    self.v.clear_lens();
                    self.s.hot = Action::None;
                    self.v.paint_preview(&self.s)?;
                    self.v.thumbs();
                }
            }
            Action::Preview(i) | Action::CloseWin(i) => {
                if let Some(p) = &self.v.peek {
                    let Some(w) = p.wins.get(i).filter(|w| w.alive()) else {
                        self.v.drop_peek();
                        return self.update_dock();
                    };
                    let h = w.hwnd;
                    let slot = p.slot;
                    self.v.drop_peek();
                    if matches!(a, Action::CloseWin(_)) {
                        unsafe {
                            let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
                        }
                        self.v.hover = Some(slot);
                        self.v.timer(HOVERING, 350);
                    } else {
                        self.v.lift(None)?;
                        shell::activate(h);
                    }
                }
            }

            Action::Page(step) => {
                let count = self.s.apps.len().div_ceil(36).max(1) as i32;
                self.s.page = (self.s.page + step).rem_euclid(count);
                self.s.hot = Action::None;
                self.s.ensure_icons();
                self.v.regrid(&self.s, true)?;
                self.v.draw(&self.s)?;
            }
            Action::Entry => {
                if self.s.mode == Mode::Day {
                    return self.note("Type a task and press Enter");
                }
            }
            Action::Done(i) => {
                self.s.tasks.remove(i);
                self.tasks()?;
            }
            Action::Focus(n) => {
                self.s.focus(n);
                self.v.timer(CLOCK, 1000);
                self.v
                    .scene
                    .paint(&self.v.media, |c| ui::media(c, &self.s))?;
                self.v.draw(&self.s)?;
            }
            Action::Media(n) => {
                if !self.s.demo {
                    shell::control(n);
                }
                if n == 0 {
                    self.s.song.playing = !self.s.song.playing;
                    self.v.draw(&self.s)?;
                }
            }
            Action::Hide => {
                self.mode(Mode::Bar)?;
                self.hidden = true;
                shell::HIDDEN.store(true, std::sync::atomic::Ordering::Relaxed);
                self.v.cancel(POLL);
                self.v.cancel(EDGE);
                unsafe {
                    let _ = ShowWindow(self.v.hwnd, SW_HIDE);
                }
            }
        }
        Ok(())
    }
    fn mouse(&mut self, x: f32, y: f32) -> Result<()> {
        self.v.shine(x, y);
        if let Some(f) = &mut self.v.fly {
            let hit = f.hit(x, y);
            self.s.hot = Action::None;
            return f.navigate(&self.v.scene, hit);
        }
        let a = self.v.hit(x, y);
        let over = self.v.peek.as_ref().is_some_and(|p| {
            let r = p.layer.bounds;
            b(r.x, r.y, r.w, r.h + 22.).has(x, y)
        });
        if self.v.peek.as_ref().is_some_and(|p| p.clicked) && self.v.layout.apps.has(x, y) {
            self.v.cancel(DISMISS);
        } else if let Action::Dock(i) = a {
            self.v.cancel(DISMISS);
            if self.v.hover != Some(i) {
                self.v.drop_peek();
                self.v.lift(Some(i))?;
                if i > 0 && self.s.mode == Mode::Bar {
                    self.v.timer(HOVERING, 265);
                }
            }
        } else if over {
            self.v.cancel(DISMISS);
        } else {
            self.v.cancel(HOVERING);
            self.v.lift(None)?;
            if self.v.peek.is_some() {
                self.v.timer(DISMISS, 115);
            }
        }
        if self.s.hot == a {
            return Ok(());
        }
        self.s.hot = a;
        if a == Action::Show(Mode::All) {
            // Aiming for All apps starts decoding without delaying the Win key.
            self.s.prefetch_library();
        }
        self.v.paint_preview(&self.s)?;
        if let Action::Run(t) = a {
            if self.s.mode == Mode::Search && x < self.v.layout.main.x + 440. {
                if let Some(idx) = self.s.results.iter().position(|v| *v == t) {
                    self.s.selected = idx;
                }
            }
        }
        if let Some(day) = &mut self.v.day_hover {
            return day.select(&self.v.scene, &self.v.hits, a);
        }
        self.v.draw(&self.s)
    }
    fn key(&mut self, key: u16) -> Result<()> {
        self.v.clear_lens();
        if self.in_controls() {
            let q = &self.s.quick;
            if let Some(parent) = q.back().filter(|_| matches!(key, 27 | 8)) {
                return self.quick_page(parent, self.v.layout.status);
            }
            if let Some(f) = &self.v.fly {
                if let Some((_, Action::Control(Quick::Slide(ch)))) =
                    f.selected().and_then(|i| f.hits.get(i)).copied()
                {
                    match key {
                        37 | 39 => return self.adjust(ch, if key == 37 { -2 } else { 2 }),
                        35 | 36 => return self.adjust(ch, if key == 36 { -100 } else { 100 }),
                        32 if ch != audio::Channel::Brightness => {
                            return self.control(Quick::Mute(ch), f.origin)
                        }
                        _ => (),
                    }
                }
                if q.pages() > 1 && matches!(key, 33 | 34) {
                    return self.control(Quick::Move(if key == 33 { -1 } else { 1 }), f.origin);
                }
            }
        }
        if let Some(f) = &mut self.v.fly {
            return match key {
                27 => self.clear_fly(true),
                9 | 38 | 40 => {
                    let backwards =
                        key == 38 || (key == 9 && unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 });
                    let idx = f.step(if backwards { -1 } else { 1 });
                    self.s.hot = Action::None;
                    f.navigate(&self.v.scene, Some(idx))
                }
                13 | 32 => self.choose_fly(self.v.fly.as_ref().and_then(Flyout::selected)),
                _ => Ok(()),
            };
        }
        if matches!(self.s.mode, Mode::Home | Mode::All) {
            let grid_apps = || {
                self.v.hits.iter().filter_map(|&(a, action)| {
                    matches!(action, Action::Run(Target::App(_))).then_some((a, action))
                })
            };
            match key {
                13 if matches!(self.s.hot, Action::Run(Target::App(_))) => {
                    return self.act(self.s.hot)
                }
                // The context-menu key and Shift+F10 use the selected tile as anchor.
                93 | 121 if key == 93 || unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 } => {
                    if let Some((r, _)) = grid_apps()
                        .find(|(_, act)| *act == self.s.hot)
                        .or_else(|| grid_apps().next())
                    {
                        let p = self.v.layout.main;
                        return self.context(p.x + r.x + r.w * 0.5, p.y + r.y + r.h * 0.5);
                    }
                }
                33 | 34 if self.s.mode == Mode::All => {
                    return self.act(Action::Page(if key == 33 { -1 } else { 1 }))
                }
                37 | 39
                    if self.s.mode == Mode::All
                        && !matches!(self.s.hot, Action::Run(Target::App(_))) =>
                {
                    return self.act(Action::Page(if key == 37 { -1 } else { 1 }))
                }
                37..=40 => {
                    let cells: Vec<_> = grid_apps().collect();
                    if !cells.is_empty() {
                        let delta = match key {
                            37 => -1,
                            38 => -6,
                            39 => 1,
                            _ => 6,
                        };
                        let next = if let Some(i) = cells.iter().position(|(_, a)| *a == self.s.hot)
                        {
                            (i as i32 + delta).rem_euclid(cells.len() as i32) as usize
                        } else if delta < 0 {
                            cells.len() - 1
                        } else {
                            0
                        };
                        self.s.hot = cells[next].1;
                        return self.v.select_grid(self.s.hot, false);
                    }
                }
                _ => {}
            }
        }
        match key {
            27 => {
                if matches!(self.s.mode, Mode::Search | Mode::All) {
                    return self.mode(Mode::Home);
                }
                self.mode(Mode::Bar)?;
                self.restore_focus();
            }
            13 if self.s.mode == Mode::Day => {
                let value = self.s.entry.trim().to_owned();
                self.s.entry.clear();
                if !value.is_empty() {
                    self.s.tasks.insert(0, value);
                    self.tasks()?;
                }
            }
            13 if self.s.mode == Mode::Search => {
                if let Some(&t) = self.s.results.get(self.s.selected) {
                    return self.act(Action::Run(t));
                }
            }
            38 | 40 if self.s.mode == Mode::Search => {
                let n = self.s.results.len();
                self.s.selected = (self.s.selected + if key == 38 { n - 1 } else { 1 }) % n;
                self.s.hot = Action::None;
                self.v.draw(&self.s)?;
            }
            _ => (),
        }
        Ok(())
    }
    fn input(&mut self, ch: char) -> Result<()> {
        if self.v.fly.is_some() {
            return Ok(());
        }
        let day = self.s.mode == Mode::Day;
        if !day && !matches!(self.s.mode, Mode::Home | Mode::Search | Mode::All) {
            return Ok(());
        }
        let edit = if day {
            &mut self.s.entry
        } else {
            &mut self.s.query
        };
        if ch == '\u{8}' {
            edit.pop();
        } else if !ch.is_control() && edit.chars().count() < 120 {
            edit.push(ch);
        } else {
            return Ok(());
        }
        self.s.note.clear();
        if day {
            self.v.draw(&self.s)
        } else {
            self.results()
        }
    }
}

impl App {
    fn updates(&mut self) -> Result<()> {
        while let Ok(update) = self.rx.try_recv() {
            match update {
                shell::Update::Extra(path, pic) => {
                    if self.s.accept_extra(&path, pic) {
                        self.v.dock(&self.s)?;
                    }
                }
                shell::Update::Icons(images) => {
                    let ids: Vec<usize> = images.iter().map(|x| x.0).collect();
                    self.s.accept_icons(images);
                    if let Some(g) = &self.v.library {
                        g.refresh_icons(&self.v.scene, &self.s, &ids)?;
                    }
                    if let Some(g) = &self.v.home {
                        g.refresh_icons(&self.v.scene, &self.s, &ids)?;
                    }
                    if self
                        .s
                        .groups
                        .iter()
                        .filter_map(Group::catalog)
                        .any(|id| ids.contains(&id))
                    {
                        self.v.dock(&self.s)?;
                    }
                    if self.s.mode == Mode::Search {
                        self.v.draw(&self.s)?;
                    }
                }
                shell::Update::Apps(list, files) => {
                    if !self.in_controls() {
                        self.v.pop_down(false)?;
                    }
                    self.v.drop_peek();
                    self.s.index(list, files);
                    self.s.stats.sample();
                    self.v.scene.paint(&self.v.cpu, |c| ui::cpu(c, &self.s))?;
                    self.s.refresh_windows();
                    if self.s.mode == Mode::Search {
                        self.s.search();
                    }
                    self.s.ensure_icons();
                    self.v.dock(&self.s)?;
                    self.v.reset_grids(&self.s)?;
                    self.v.draw(&self.s)?;
                }
                shell::Update::Music(track) => {
                    let changed = self.s.song.title != track.title
                        || self.s.song.playing != track.playing
                        || self.s.song.artist != track.artist
                        || self.s.song.art != track.art;
                    self.s.song = track;
                    if changed {
                        self.v
                            .scene
                            .paint(&self.v.media, |c| ui::media(c, &self.s))?;
                        if self.s.motion && self.s.mode == Mode::Bar && !self.v.tucked {
                            self.v.scene.fade(&self.v.media, 0.65, 1., 240)?;
                        }
                    }
                    if self.s.mode == Mode::Day {
                        self.v.draw(&self.s)?;
                    }
                }
            }
        }
        Ok(())
    }
    fn update_dock(&mut self) -> Result<()> {
        if self.s.demo || self.s.ordered.is_empty() {
            return Ok(());
        }
        // Do not reassign a menu's window indices under the pointer.
        if self.s.mode == Mode::Search || self.v.fly.is_some() || self.v.peek.is_some() {
            return Ok(());
        }
        self.scanned = Instant::now();
        if self.s.refresh_windows() {
            self.s.hot = Action::None;
            self.v.dock(&self.s)?;
        }
        Ok(())
    }
    fn wake(&mut self, instant: bool) -> Result<()> {
        self.edge.reset();
        if self.scanned.elapsed().as_millis() > 400 {
            if instant {
                self.v.timer(WINDOWS_CHANGED, 90);
            } else {
                self.update_dock()?;
            }
        }
        if self.v.tucked {
            self.query_devices();
            self.v.cancel(PARK);
            self.v.tucked = false;
            self.v.region(false);
            self.v.scene.shelve(false, instant)?;
            self.v.date.paint(&self.v.scene, &self.s)?;
            self.v.scene.paint(&self.v.cpu, |c| ui::cpu(c, &self.s))?;
        } else if instant {
            // A key press can arrive while the edge animation is still running.
            self.v.scene.shelve(false, true)?;
        }
        Ok(())
    }

    fn track_edges(&self) {
        if !self.hidden
            && (self.s.auto_hide
                || (!self.s.demo && self.s.quick.pin.is_empty() && self.s.quick.monitors.len() > 1))
        {
            self.v.timer(EDGE, EDGE_MS);
        } else {
            self.v.cancel(EDGE);
        }
    }
    fn relocate(&mut self, screen: Screen) -> Result<()> {
        if screen == self.v.screen {
            return Ok(());
        }
        self.end_drag();
        self.edge.reset();
        self.destination = None;
        let h = self.v.hwnd;
        let tucked = self.v.tucked;
        self.v.pop_down(false)?;
        self.s.mode = Mode::Bar;
        self.s.hot = Action::None;
        self.v.lift(None)?;
        self.v.drop_peek();
        self.v.clear_lens();
        self.v.cancel(HOVERING);
        self.v.cancel(PARK);
        if self.v.screen.scale == screen.scale && self.v.screen.width() == screen.width() {
            self.v.screen = screen;
            if self.v.mode != Mode::Bar {
                self.v.transition(&self.s)?;
            }
            unsafe {
                screen.position(h)?;
            }
        } else {
            self.v.scene.detach()?;
            self.v = unsafe { View::new(h, &self.s, screen)? };
            self.v.reset_grids(&self.s)?;
        }
        self.v.tucked = tucked;
        self.v.scene.shelve(tucked, true)?;
        self.v.region(false);
        Ok(())
    }
    fn refresh_displays(&mut self) -> Result<()> {
        let mut changed = false;
        if !self.s.demo {
            let next = screens::discover();
            let q = &mut self.s.quick;
            // Windows can report no monitors during a topology change.
            if !next.is_empty() {
                let old = q.monitors.get(q.current).map_or("", |m| m.id.as_str());
                let current = screens::preferred(&next, &q.pin, old);
                changed = next != q.monitors || current != q.current;
                q.current = current;
                q.monitors = next;
            }
        }
        self.relocate(unsafe { Screen::current(&self.s)? })?;
        if changed && self.s.quick.page == QuickPage::Display {
            self.paint_controls(false)?;
        }
        self.track_edges();
        Ok(())
    }
    fn follow(&mut self, hotkey: bool) -> Result<bool> {
        let q = &self.s.quick;
        if self.s.demo
            || !q.pin.is_empty()
            || q.monitors.len() < 2
            || self.s.mode != Mode::Bar
            || self.v.fly.is_some()
            || self.v.peek.is_some()
        {
            self.destination = None;
            return Ok(false);
        }
        let mut p = POINT::default();
        if unsafe { GetCursorPos(&mut p) }.is_err() {
            return Ok(false);
        }
        let Some(index) = q.destination(p.x, p.y) else {
            self.destination = None;
            return Ok(false);
        };
        let screen = Screen::on_display(&q.monitors[index], self.s.lifted, self.s.hide_taskbar);
        if !hotkey {
            let x = (p.x - screen.r.left) as f32 / screen.scale;
            let bottom = (screen.edge_bottom - p.y) as f32 / screen.scale;
            let l = screen.layout(Mode::Bar).with_pins(self.s.groups.len());
            let pressed = [VK_LBUTTON, VK_MBUTTON, VK_RBUTTON]
                .iter()
                .any(|v| unsafe { GetAsyncKeyState(v.0 as i32) } < 0);
            if pressed
                || x < l.date.x - 20.
                || x > l.desk.x + l.desk.w + 20.
                || !(-2.0..=12.).contains(&bottom)
            {
                self.destination = None;
                return Ok(false);
            }
            if self.destination.is_none_or(|(which, _)| which != index) {
                self.destination = Some((index, Instant::now()));
                return Ok(true);
            }
            if self
                .destination
                .is_some_and(|(_, when)| when.elapsed().as_millis() < 35)
            {
                return Ok(true);
            }
        }
        self.s.quick.current = index;
        self.relocate(screen)?;
        if !hotkey {
            self.wake(false)?;
        }
        Ok(true)
    }
    fn pointer(&self) -> Option<edge::Pointer> {
        let s = self.v.screen;
        let l = &self.v.layout;
        let mut p = POINT::default();
        let pressed = unsafe {
            GetCursorPos(&mut p).ok()?;
            [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON]
                .iter()
                .any(|key| GetAsyncKeyState(key.0 as i32) < 0)
        };
        let x = (p.x - s.r.left) as f32 / s.scale;
        Some(edge::Pointer {
            in_span: x >= l.date.x - 20. && x <= l.desk.x + l.desk.w + 20.,
            bottom: (s.edge_bottom - p.y) as f32 / s.scale,
            lift: (s.edge_bottom - s.r.bottom) as f32 / s.scale + l.apps.h - 35.,
            pressed,
        })
    }
    fn edge_tick(&mut self) -> Result<()> {
        // The auto-hide grace interval exceeds the complete return motion.
        // Start it as soon as a panel releases input, even during its exit.
        if self.hidden || self.s.mode != Mode::Bar || self.v.fly.is_some() || self.v.peek.is_some()
        {
            self.edge.reset();
            return Ok(());
        }
        if self.follow(false)? || !self.s.auto_hide {
            self.edge.reset();
            return Ok(());
        }
        let Some(p) = self.pointer() else {
            self.edge.reset();
            return Ok(());
        };
        match self.edge.check(Instant::now(), self.v.tucked, p) {
            edge::Change::Show => self.wake(false)?,
            edge::Change::Hide => {
                self.s.hot = Action::None;
                self.v.cancel(HOVERING);
                self.v.lift(None)?;
                self.v.clear_lens();
                self.restore_focus();
                self.v.tucked = true;
                self.v.release_input();
                self.v.scene.shelve(true, false)?;
                if self.v.scene.motion {
                    self.v.timer(PARK, 160);
                } else {
                    self.v.region(false);
                }
            }
            edge::Change::Wait => (),
        }
        Ok(())
    }
    fn timer(&mut self, id: usize) -> Result<()> {
        if !matches!(id, POLL | CLOCK | EDGE) {
            self.v.cancel(id);
        }
        match id {
            WINDOWS_CHANGED => self.update_dock()?,
            EDGE => self.edge_tick()?,
            PARK if self.v.tucked => self.v.region(false),
            POLL => {
                if self.hidden {
                    return Ok(());
                }
                if self.s.hide_taskbar {
                    self.taskbar.sync(self.v.hwnd, true);
                }
                let prev = (self.s.now.wMinute, self.s.stats.battery, self.s.stats.ac);
                self.s.stats.sample();
                self.s.tick();
                if self.v.tucked {
                    return Ok(());
                }
                self.query_devices();
                if prev != (self.s.now.wMinute, self.s.stats.battery, self.s.stats.ac) {
                    if matches!(self.s.quick.page, QuickPage::Main | QuickPage::Power) {
                        self.paint_controls(false)?;
                    }
                    self.v.date.paint(&self.v.scene, &self.s)?;
                }
                self.v.scene.paint(&self.v.cpu, |c| ui::cpu(c, &self.s))?;
                if self.s.mode == Mode::Day {
                    self.v.draw(&self.s)?;
                }
                if let Some(f) = &mut self.v.fly {
                    if f.owner == Owner::Activity {
                        f.draw(&self.v.scene, &self.s)?;
                    }
                }
                if self.scanned.elapsed().as_millis() >= 900 && self.v.hover.is_none() {
                    self.update_dock()?;
                }
            }
            CLOCK => {
                self.s.tick();
                if self.s.timer.is_none() {
                    self.v.cancel(CLOCK);
                }
                self.v
                    .scene
                    .paint(&self.v.media, |c| ui::media(c, &self.s))?;
                if self.s.mode == Mode::Day {
                    self.v.draw(&self.s)?;
                }
            }
            HOVERING if self.v.fly.is_none() && self.s.mode == Mode::Bar => {
                if let Some(i) = self.v.hover {
                    if self.scanned.elapsed().as_millis() >= 500 {
                        self.update_dock()?;
                    }
                    if self.v.hover == Some(i) {
                        self.v.preview(&self.s, i, false)?;
                    }
                }
            }
            DISMISS => {
                self.v.drop_peek();
                self.v.timer(WINDOWS_CHANGED, 100);
                self.v.lift(None)?;
            }
            STREAM => self.v.thumbs(),
            END_FLY => {
                self.v.finish_fly();
                self.v.region(false);
            }
            SETTLED => self.v.settle(),
            RELEASE_SHAPE => self.v.scene.trim_wave(),
            TRIM if self.s.mode == Mode::Bar => {
                self.v.library = None;
                self.s.trim_icons();
            }
            QUICK_NOTICE => {
                self.s.quick.message = "";
                self.paint_controls(false)?;
            }
            NOTICE => {
                self.s.note.clear();
                self.v.draw(&self.s)?;
            }
            REFRESH => self.refresh_displays()?,
            _ => (),
        }
        Ok(())
    }
    fn event(&mut self, msg: &MSG) -> Result<()> {
        let (w, l) = (msg.wParam.0, msg.lParam);
        let h = self.v.hwnd;
        match msg.message {
            WM_LBUTTONDOWN | WM_MOUSEMOVE | WM_LBUTTONUP | WM_RBUTTONUP if self.v.tucked => (),
            WM_LBUTTONDOWN if self.in_controls() => {
                let (x, y) = point(l);
                let k = self.v.screen.scale;
                self.begin_drag(x / k, y / k)?;
            }
            WM_LBUTTONDOWN if self.v.fly.is_none() => {
                let (x, y) = point(l);
                let k = self.v.screen.scale;
                let a = self.v.hit(x / k, y / k);
                self.v.select_grid(a, true)?;
            }
            WM_MOUSEMOVE | WM_LBUTTONUP | WM_RBUTTONUP => {
                let (x, y) = point(l);
                let k = self.v.screen.scale;
                let (x, y) = (x / k, y / k);
                if self.drag.is_some() {
                    if matches!(msg.message, WM_MOUSEMOVE | WM_LBUTTONUP) {
                        self.drag_level(x)?;
                    }
                    if msg.message != WM_MOUSEMOVE {
                        self.end_drag();
                    }
                    return Ok(());
                }
                if msg.message == WM_MOUSEMOVE {
                    if !self.tracking {
                        unsafe {
                            let mut t = TRACKMOUSEEVENT {
                                cbSize: size_of::<TRACKMOUSEEVENT>() as _,
                                dwFlags: TME_LEAVE,
                                hwndTrack: h,
                                dwHoverTime: 0,
                            };
                            self.tracking = TrackMouseEvent(&mut t).is_ok();
                        }
                    }
                    self.mouse(x, y)?;
                } else if msg.message == WM_RBUTTONUP {
                    self.context(x, y)?;
                } else {
                    if self.v.fly.is_none() {
                        self.v.select_grid(self.v.hit(x, y), false)?;
                    }
                    self.click(x, y)?;
                }
            }
            WM_MOUSEWHEEL if self.in_controls() => {
                let (x, y) = point(l);
                let k = self.v.screen.scale;
                let mut p = POINT {
                    x: x as i32,
                    y: y as i32,
                };
                let _ = unsafe { ScreenToClient(h, &mut p) };
                let (x, y) = (p.x as f32 / k, p.y as f32 / k);
                let direction = ((w >> 16) as i16).signum() as i32;
                if let Some(ch) = self.over_meter(x, y) {
                    self.adjust(ch, direction * 2)?;
                } else if self.s.quick.pages() > 1
                    && self
                        .v
                        .fly
                        .as_ref()
                        .is_some_and(|f| f.layer.bounds.has(x, y))
                {
                    self.control(Quick::Move(-direction), self.v.layout.status)?;
                }
            }
            WM_MOUSEWHEEL if self.v.peek.as_ref().is_some_and(|p| p.wins.len() > 5) => {
                self.act(Action::PreviewPage(if ((w >> 16) as i16) < 0 {
                    1
                } else {
                    -1
                }))?
            }
            WM_MOUSEWHEEL if self.s.mode == Mode::All && self.v.fly.is_none() => {
                self.act(Action::Page(if ((w >> 16) as i16) < 0 { 1 } else { -1 }))?
            }
            LEAVE => {
                self.tracking = false;
                self.mouse(-1., -1.)?;
            }
            WM_KEYDOWN => self.key(w as u16)?,
            WM_CHAR => {
                if let Some(ch) = char::from_u32(w as u32) {
                    self.input(ch)?;
                }
            }
            WM_HOTKEY | OPEN | winkey::TOGGLE => {
                if w == 2 && !self.hidden {
                    self.act(Action::Hide)?;
                } else {
                    self.follow(true)?;
                    self.wake(true)?;
                    if self.hidden {
                        self.hidden = false;
                        shell::HIDDEN.store(false, std::sync::atomic::Ordering::Relaxed);
                        self.v.timer(POLL, 2000);
                        self.track_edges();
                        unsafe {
                            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                        }
                    }
                    if w != 2 {
                        self.act(Action::Dock(0))?;
                    }
                }
            }
            CANCEL_DRAG => {
                if unsafe { GetCapture() } != h {
                    self.end_drag();
                }
            }
            LOST => unsafe {
                if GetForegroundWindow() != h {
                    self.end_drag();
                    self.v.pop_down(true)?;
                    self.v.drop_peek();
                    if self.s.mode != Mode::Bar {
                        self.mode(Mode::Bar)?;
                    }
                }
            },
            REPOSITION => self.v.timer(REFRESH, 200),
            shell::READY => self.updates()?,
            devices::READY => self.device_updates()?,
            WM_TIMER => self.timer(w)?,
            m if m != 0
                && m == self.shell_message
                && matches!(w as u32, HSHELL_WINDOWCREATED | HSHELL_WINDOWDESTROYED) =>
            {
                self.v.timer(WINDOWS_CHANGED, 160);
            }
            _ => (),
        }
        Ok(())
    }
}
unsafe fn run() -> Result<()> {
    let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    RoInitialize(RO_INIT_SINGLETHREADED)?;
    let _queue = CreateDispatcherQueueController(DispatcherQueueOptions {
        dwSize: size_of::<DispatcherQueueOptions>() as _,
        threadType: DQTYPE_THREAD_CURRENT,
        apartmentType: DQTAT_COM_STA,
    })?;
    let demo = std::env::args().any(|x| x == "--demo");
    let class = if demo {
        w!("Glint.Showcase")
    } else {
        w!("Glint.Dock")
    };
    if let Ok(existing) = FindWindowW(class, PCWSTR::null()) {
        let _ = PostMessageW(Some(existing), OPEN, WPARAM(0), LPARAM(0));
        return Ok(());
    }
    let module = GetModuleHandleW(None)?;
    let wc = WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: module.into(),
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        lpszClassName: class,
        ..Default::default()
    };
    if RegisterClassW(&wc) == 0 {
        return Err(Error::from_thread());
    }
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP,
        class,
        w!("Glint"),
        WS_POPUP,
        0,
        0,
        1,
        1,
        None,
        None,
        Some(module.into()),
        None,
    )?;
    for flag in [
        DWMWA_USE_HOSTBACKDROPBRUSH,
        DWMWA_TRANSITIONS_FORCEDISABLED,
        DWMWA_EXCLUDED_FROM_PEEK,
    ] {
        let _ = DwmSetWindowAttribute(hwnd, flag, (&1u32 as *const u32).cast(), 4);
    }
    let mut motion = TRUE;
    let _ = SystemParametersInfoW(
        SPI_GETCLIENTAREAANIMATION,
        0,
        Some((&mut motion as *mut BOOL).cast()),
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
    );
    let mut s = State::new(demo, motion.as_bool());
    if !demo {
        let mods = MOD_NOREPEAT | MOD_CONTROL | MOD_ALT;
        s.shortcut = RegisterHotKey(Some(hwnd), 1, mods, VK_SPACE.0 as u32).is_ok();
        let _ = RegisterHotKey(Some(hwnd), 2, mods, 0x47);
    }
    let wants_win = !shell::load("native-start.txt")
        .iter()
        .any(|v| v == "native");
    let router = if !demo && wants_win {
        winkey::Router::install(hwnd)
    } else {
        None
    };
    winkey::ENABLED.store(router.is_some(), std::sync::atomic::Ordering::Relaxed);
    s.key_available = !demo || router.is_some();
    let (rx, icons) = shell::workers(hwnd, demo);
    s.icons = Some(icons);
    let v = View::new(hwnd, &s, Screen::current(&s)?)?;
    let mut app = App {
        v,
        s,
        rx,
        router,
        taskbar: taskbar::Controller::default(),
        edge: edge::Edge::default(),
        hidden: false,
        tracking: false,
        shell_message: if !demo && RegisterShellHookWindow(hwnd).as_bool() {
            RegisterWindowMessageW(w!("SHELLHOOK"))
        } else {
            0
        },
        scanned: Instant::now(),
        devices: (!demo).then(|| devices::Service::new(hwnd)),
        drag: None,
        destination: None,
    };
    app.query_devices();
    app.v.timer(POLL, 2000);
    app.track_edges();
    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    if !IsWindowVisible(hwnd).as_bool() {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    if !demo {
        app.taskbar.sync(hwnd, app.s.hide_taskbar);
    }
    let mut msg = MSG::default();
    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
        if msg.hwnd == hwnd {
            app.event(&msg)?;
        }
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    if app.shell_message != 0 {
        let _ = DeregisterShellHookWindow(hwnd);
    }
    let _ = DestroyWindow(hwnd);
    Ok(())
}
fn main() {
    if taskbar::is_worker() {
        return;
    }
    unsafe {
        if let Err(e) = run() {
            let text = format!("Glint could not continue.\n\n{e:?}");
            let _ = MessageBoxW(
                None,
                &HSTRING::from(text),
                w!("Glint"),
                MB_ICONERROR | MB_OK,
            );
        }
    }
}
