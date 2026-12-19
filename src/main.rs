#![windows_subsystem = "windows"]
mod actions;
mod arrival;
mod audio;
mod banner;
mod calendar;
mod desktop;
mod dock_drag;
#[cfg(test)]
mod nightfall_test;
mod notifications;
mod typing;
use desktop::Tool;
mod control;
mod panel;
mod phone;
use quick::{Command as Quick, Page as QuickPage};
mod backlight;
mod devices;
mod edge;
mod flyout;
mod grid;
mod quick;
mod radios;
mod screens;
mod setup;
use flyout::{Flyout, Owner};
use grid::Grid;
mod expose;
mod focus;
mod model;
mod paint;
mod platform;
mod preview;
mod workspace;
use preview::Peek;
mod icon_flow;
mod shell;
mod suite;
mod taskbar;
mod theme_studio;
mod ui;
mod update;
mod widget_art;
mod widget_host;
mod widgets;
mod winkey;
use model::*;
use paint::*;
use std::{cell::RefCell, sync::mpsc::Receiver, time::Instant};
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::{
            DataExchange::{
                AddClipboardFormatListener, GetClipboardSequenceNumber,
                RemoveClipboardFormatListener,
            },
            LibraryLoader::GetModuleHandleW,
            WinRT::*,
        },
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
};
const LOST: u32 = WM_APP + 2;
const REPOSITION: u32 = WM_APP + 3;
const OPEN: u32 = WM_APP + 4;
const INTRODUCE: u32 = WM_APP + 10;
const CLIPBOARD_RETRY: usize = 24;
const PRISM_FRAME: usize = 25;
const WELCOME: usize = 21;
const ARRIVED: usize = 22;
const DEMO_ALERT: usize = 23;
const WELCOME_MS: u32 = 5_000;
const SETUP: u32 = WM_APP + 12;
const LEAVE: u32 = 0x02a3;
const POLL: usize = 1;
const HOVERING: usize = 2;
const DISMISS: usize = 3;
const SETTLED: usize = 4;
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
const FIRST_PREVIEW_MS: u32 = 46;
const SWITCH_INTERVAL_MS: u32 = 8;
const CANCEL_DRAG: u32 = WM_APP + 7;
const PREVIEW_READY: u32 = WM_APP + 8;
const FRAME_READY: u32 = WM_APP + 9;
const FRAME_FALLBACK: usize = 15;
const HSHELL_RUDEAPPACTIVATED: u32 = HSHELL_WINDOWACTIVATED | HSHELL_HIGHBIT;
thread_local! {static PREVIEW_HIT:std::cell::Cell<Option<preview::Footprint>>=const{std::cell::Cell::new(None)};}
thread_local! {static PREVIOUS:std::cell::Cell<HWND>=const{std::cell::Cell::new(HWND(std::ptr::null_mut()))};}
thread_local! {static EDIT_HIT:std::cell::Cell<Option<Box2>>=const{std::cell::Cell::new(None)};}
thread_local! {static LIFTED_HIT:std::cell::Cell<Option<Box2>>=const{std::cell::Cell::new(None)};}
thread_local! {static HIT:RefCell<(f32,Vec<(Box2,f32)>)>=const{RefCell::new((1.,Vec::new()))};}
fn point(l: LPARAM) -> (f32, f32) {
    (l.0 as i16 as f32, (l.0 >> 16) as i16 as f32)
}
fn remember_previous(h: HWND) {
    if h.0.is_null() {
        return;
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(h, Some(&mut pid));
    }
    if pid != 0 && pid != std::process::id() {
        PREVIOUS.set(h);
    }
}
unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let post = |msg| {
        let _ = PostMessageW(Some(h), msg, WPARAM(0), LPARAM(0));
    };
    match m {
        WM_SETCURSOR if l.0 as u16 == HTCLIENT as u16 => {
            if let Some(rect) = EDIT_HIT.get() {
                let mut p = POINT::default();
                let k = HIT.with_borrow(|z| z.0);
                if GetCursorPos(&mut p).is_ok()
                    && ScreenToClient(h, &mut p).as_bool()
                    && rect.has(p.x as f32 / k, p.y as f32 / k)
                {
                    if let Ok(cursor) = LoadCursorW(None, IDC_IBEAM) {
                        SetCursor(Some(cursor));
                        return LRESULT(1);
                    }
                }
            }
        }
        WM_NCHITTEST => {
            let (x, y) = point(l);
            let mut p = POINT {
                x: x as _,
                y: y as _,
            };
            let _ = ScreenToClient(h, &mut p);
            let inside = HIT.with_borrow(|(k, z)| {
                let (x, y) = (p.x as f32 / k, p.y as f32 / k);
                z.iter().any(|(a, r)| a.round_hit(x, y, *r))
                    || PREVIEW_HIT.get().is_some_and(|a| a.has(x, y))
                    || LIFTED_HIT.get().is_some_and(|a| a.has(x, y))
            });
            return LRESULT(if inside {
                HTCLIENT as isize
            } else {
                HTTRANSPARENT as isize
            });
        }
        WM_CAPTURECHANGED | WM_CANCELMODE => post(CANCEL_DRAG),
        WM_ACTIVATE if w.0 & 65535 == 0 => post(LOST),
        WM_ACTIVATE if l.0 != 0 => remember_previous(HWND(l.0 as _)),
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE => post(REPOSITION),
        WM_ERASEBKGND => return LRESULT(1),
        WM_DESTROY => PostQuitMessage(0),
        _ => (),
    }
    DefWindowProcW(h, m, w, l)
}
#[derive(Clone, Copy, PartialEq)]
struct Screen {
    bounds: RECT,
    dpi: u32,
    edge_bottom: i32,
    r: RECT,
    scale: f32,
}
impl Screen {
    fn fit(bounds: RECT, mut r: RECT, edge_bottom: i32, dpi: u32, lifted: bool) -> Self {
        let factor = dpi.max(48) as f32 / 96.;
        // Only the explicit Lift setting moves the dock off its chosen edge.
        r.bottom = edge_bottom
            - if lifted {
                (factor * 78.).round() as i32
            } else {
                0
            };
        let scale = factor
            .min((r.right - r.left) as f32 / 1420.)
            .min((r.bottom - r.top) as f32 / 818.);
        Self {
            bounds,
            dpi,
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
        // Hiding Shell_TrayWnd does not release Explorer's appbar reservation.
        // Use the monitor's actual bottom while Glint owns that edge.
        Self::fit(m.bounds, m.work, edge, m.dpi, lifted)
    }
    unsafe fn current(s: &State) -> Result<Self> {
        if !s.demo {
            if let Some(m) = s.quick.monitors.get(s.quick.current) {
                return Ok(Self::on_display(m, s.lifted, s.hide_taskbar));
            }
        }
        let full = RECT {
            left: 0,
            top: 0,
            right: GetSystemMetrics(SM_CXSCREEN),
            bottom: GetSystemMetrics(SM_CYSCREEN),
        };
        let mut r = RECT::default();
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut r as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )?;
        if s.demo {
            r = full;
        }
        if s.hide_taskbar {
            r.bottom = full.bottom;
        }
        Ok(Self::fit(full, r, r.bottom, GetDpiForSystem(), s.lifted))
    }
    fn width(self) -> f32 {
        (self.r.right - self.r.left) as f32 / self.scale
    }
    fn responsive_metrics(self) -> theme_studio::ResponsiveMetrics {
        theme_studio::ResponsiveMetrics::for_viewport(
            (self.bounds.right - self.bounds.left).max(320) as u32,
            (self.bounds.bottom - self.bounds.top).max(240) as u32,
            self.dpi,
        )
    }
    fn layout(self, mode: Mode) -> Layout {
        Layout::new(self.width(), 807., mode)
    }
    fn window_rect(self) -> RECT {
        RECT {
            top: self.r.bottom - (818. * self.scale).floor() as i32,
            ..self.r
        }
    }
    fn workspace_reserve(self, layout: &Layout) -> f32 {
        let ws_scale = (self.dpi.max(48) as f32 / 96.).max(0.5);
        let win = self.window_rect();
        let dock_top_px = win.top + (layout.apps.y.min(layout.media.y) * self.scale).floor() as i32;
        ((self.bounds.bottom - dock_top_px) as f32 / ws_scale + 14.).max(56.)
    }
    unsafe fn ensure_position(self, h: HWND) -> Result<bool> {
        // After sleep, DPI changes or a shell restart Windows can constrain
        // the existing window even when monitor metrics have not changed.
        let mut actual = RECT::default();
        GetWindowRect(h, &mut actual)?;
        if actual == self.window_rect() || IsIconic(h).as_bool() {
            return Ok(false);
        }
        self.position(h)?;
        Ok(true)
    }
    unsafe fn position(self, h: HWND) -> Result<()> {
        let r = self.window_rect();
        SetWindowPos(
            h,
            Some(HWND_TOPMOST),
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_NOACTIVATE,
        )
    }
}
fn preview_delay(elapsed: Option<std::time::Duration>) -> u32 {
    // A dwell prevents flashing when simply crossing the dock. Once a
    // preview is visible, only coalesce moves faster than a 120 Hz frame.
    elapsed.map_or(FIRST_PREVIEW_MS, |age| {
        SWITCH_INTERVAL_MS.saturating_sub(age.as_millis().min(u32::MAX as u128) as u32)
    })
}

#[test]
fn preview_intent_and_fast_handoff() {
    use std::time::Duration;
    assert_eq!(preview_delay(None), 46);
    assert_eq!(preview_delay(Some(Duration::ZERO)), 8);
    assert_eq!(preview_delay(Some(Duration::from_millis(3))), 5);
    assert_eq!(preview_delay(Some(Duration::from_millis(8))), 0);
    assert_eq!(preview_delay(Some(Duration::from_millis(16))), 0);
    assert_eq!(preview_delay(Some(Duration::MAX)), 0);
}
// Keep the Today highlight and completion tick on their own visuals so
// crossing cards never needs to paint the panel's full-resolution surface.
struct DayHover {
    field: TaskEntry,
    light: Rollover,
    check: Layer,
    check_rect: Option<Box2>,
}
impl DayHover {
    fn new(scene: &Scene, parent: &Layer) -> Result<Self> {
        let light = Rollover::new(scene, parent)?;
        let check = scene.texture(b(0., 0., 18., 30.), 0., 1., Some(parent))?;
        scene.paint(&check, |c| c.sym("\u{e73e}", b(0., 0., 18., 30.), 13, GOLD))?;
        check.node.SetIsVisible(false)?;
        Ok(Self {
            field: TaskEntry::new(scene, parent)?,
            light,
            check,
            check_rect: None,
        })
    }
    fn track(&mut self, scene: &Scene, local: (f32, f32)) -> Result<()> {
        self.light.track(scene, local)?;
        if let Some(t) = self.check_rect {
            let (nx, ny) = if scene.motion {
                paint::magnetic_pull(t, local)
            } else {
                (0., 0.)
            };
            self.check.node.SetOffset(windows_numerics::Vector3 {
                X: t.x + 9. + nx * 2.5,
                Y: t.y + ny * 1.8,
                Z: 0.,
            })?;
        }
        Ok(())
    }
    fn select(&mut self, scene: &Scene, hits: &ui::Hits, a: Action) -> Result<()> {
        let target = hits
            .iter()
            .find(|(_, act)| *act == a && a != Action::Entry)
            .map(|h| h.0);
        self.light.set(scene, target)?;
        if let Some(t) = target.filter(|_| matches!(a, Action::Done(_))) {
            self.check_rect = Some(t);
            self.check.node.SetOffset(windows_numerics::Vector3 {
                X: t.x + 9.,
                Y: t.y,
                Z: 0.,
            })?;
            self.check.node.SetIsVisible(true)
        } else {
            self.check_rect = None;
            self.check.node.SetIsVisible(false)
        }
    }
}
struct View {
    visible_pills: u8,
    arrival: Option<Entrance>,
    scene: Scene,
    tucked: bool,
    dock_hover: [Rollover; 4],
    magnetic_icon: Option<usize>,
    day_hover: Option<DayHover>,
    workspace_hover: Option<Rollover>,
    panel_hover: Option<(Action, f32, f32)>,
    last_panel_magnet: Option<Instant>,
    pub(crate) bt_badge: panel::BluetoothBadge,
    screen: Screen,
    layout: Layout,
    hwnd: HWND,
    date: ClockPill,
    media: Layer,
    banner: Option<Layer>,
    outgoing_banner: Option<Layer>,
    pub(crate) notice_stack: Vec<Layer>,
    pub(crate) outgoing_stack: Option<Layer>,
    pub(crate) marquee: Option<banner::Marquee>,
    apps: Layer,
    cpu: Layer,
    desk: Layer,
    status: Layer,
    icons: Vec<Layer>,
    roundness: Vec<f32>,
    mode: Mode,
    home: Option<Grid>,
    library: Option<Grid>,
    fly: Option<Flyout>,
    retired: Option<Layer>,
    panel: Option<Layer>,
    closing: Option<Layer>,
    hits: ui::Hits,
    peek: Option<Peek>,
    frames: preview::Clock,
    hover: Option<usize>,
    preview_due: Option<Instant>,
    trim_retries: u8,
}
impl View {
    unsafe fn new(hwnd: HWND, s: &State, screen: Screen) -> Result<Self> {
        screen.position(hwnd)?;
        let scene = Scene::new(hwnd, screen.scale, s.motion)?;
        let layout = screen.layout(Mode::Bar).with_pins(s.groups.len());
        let date = ClockPill::new(&scene, layout)?;
        // The rail paints the glass behind Today. Keep its content above
        // the rail from the first frame, just as dock_stack does on reflow.
        let apps = scene.pill(layout.apps, 17.5)?;
        let media = scene.pill(layout.main, 21.)?;
        let cpu = scene.pill(layout.cpu, 17.5)?;
        let desk = scene.pill(layout.desk, 17.5)?;
        let status = scene.pill(layout.status, 17.5)?;
        let mut icons = vec![];
        for i in 0..layout.slots {
            let a = layout.icon(i);
            let layer = scene.texture(b(a.x + 2., a.y + 7., 28., 28.), 0., 1.75, None)?;
            icons.push(layer);
        }
        let dock_hover = [
            Rollover::new(&scene, &date.base)?,
            Rollover::new(&scene, &status)?,
            Rollover::new_on_body(&scene, &media)?,
            Rollover::new(&scene, &desk)?,
        ];
        let bt_badge = panel::BluetoothBadge::new(&scene, &status.content)?;
        let mut v = Self {
            visible_pills: focus::ALL,
            arrival: None,
            tucked: false,
            dock_hover,
            magnetic_icon: None,
            day_hover: None,
            workspace_hover: None,
            panel_hover: None,
            last_panel_magnet: None,
            bt_badge,
            scene,
            screen,
            layout,
            hwnd,
            date,
            media,
            banner: None,
            outgoing_banner: None,
            notice_stack: Vec::new(),
            outgoing_stack: None,
            marquee: None,
            apps,
            cpu,
            desk,
            status,
            icons,
            roundness: Vec::new(),
            mode: Mode::Bar,
            home: None,
            library: None,
            fly: None,
            retired: None,
            panel: None,
            closing: None,
            hits: vec![],
            peek: None,
            frames: preview::Clock::default(),
            hover: None,
            preview_due: None,
            trim_retries: 0,
        };
        v.date.arrange(&v.scene, layout, 0)?;
        v.orbit_skin(0)?;
        v.dock(s)?;
        v.scene.paint(&v.status, |c| panel::tray(c, &s.quick))?;
        v.bt_badge.sync(
            &v.scene,
            s.quick.bluetooth_phase(),
            s.quick.bt_connected_pulse,
            focus::active(s),
        )?;
        v.scene.paint(&v.desk, ui::desk)?;
        v.date.paint(&v.scene, s)?;
        v.scene.paint(&v.media, |c| ui::media(c, s))?;
        v.scene.paint(&v.cpu, |c| ui::cpu(c, s))?;
        if let Some(n) = &s.toast {
            v.show_banner(n)?;
        }
        if focus::active(s) {
            v.focus_mask(focus::CENTER)?;
        }
        v.region(false);
        Ok(v)
    }
    fn timer(&self, id: usize, delay: u32) {
        unsafe {
            SetTimer(Some(self.hwnd), id, delay, None);
        }
    }
    fn apply_theme(&self, tokens: &theme_studio::ThemeTokens) -> Result<()> {
        for layer in [
            &self.date.base,
            &self.status,
            &self.media,
            &self.apps,
            &self.cpu,
            &self.desk,
        ] {
            layer.apply_theme(&self.scene, tokens)?;
        }
        if let Some(panel) = &self.panel {
            panel.apply_theme(&self.scene, tokens)?;
        }
        if let Some(fly) = &self.fly {
            fly.layer.apply_theme(&self.scene, tokens)?;
        }
        Ok(())
    }
    fn cancel(&self, id: usize) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), id);
        }
    }
    fn layout_for(&self, mode: Mode, s: &State) -> Layout {
        self.screen.layout(mode).with_pins(s.groups.len())
    }
    fn trim_shapes(&self) -> bool {
        let mut all_trimmed = true;
        for pill in [
            &self.date.base,
            &self.status,
            &self.media,
            &self.apps,
            &self.cpu,
            &self.desk,
        ] {
            if matches!(pill.trim(), Ok(false)) {
                all_trimmed = false;
            }
        }
        all_trimmed
    }
    fn settle_shapes(&mut self) {
        if self.trim_shapes() {
            self.trim_retries = 0;
        } else if self.trim_retries < 5 {
            self.trim_retries += 1;
            self.timer(SETTLED, 64);
        } else {
            self.trim_retries = 0;
        }
    }
    fn bay_for(&self, anchor: Box2) -> Option<Bay> {
        if anchor.h > 48. {
            return None;
        }
        let center = anchor.x + anchor.w * 0.5;
        [
            Bay::Clock,
            Bay::Status,
            Bay::Center,
            Bay::Activity,
            Bay::Desktop,
        ]
        .into_iter()
        .find(|&side| {
            let a = self.layout.bay(side);
            a.has(center, anchor.y + 0.5)
                && (a.y - anchor.y).abs() < 1.
                && (side != Bay::Center || self.panel.is_none())
        })
    }
    fn pill(&self, side: Bay) -> &Layer {
        match side {
            Bay::Clock => &self.date.base,
            Bay::Status => &self.status,
            Bay::Center => &self.media,
            Bay::Activity => &self.cpu,
            Bay::Desktop => &self.desk,
        }
    }
    fn orbit_skin(&self, duration: i64) -> Result<()> {
        let joined = self.layout.orbit() && self.visible_pills == focus::ALL;
        for (layer, rest) in [
            (&self.date.base, Orbit::Wing(self.layout.status.w)),
            (&self.status, Orbit::Content),
            (&self.apps, Orbit::Rail),
            (&self.media, Orbit::Content),
            (&self.cpu, Orbit::Wing(self.layout.desk.w)),
            (&self.desk, Orbit::Content),
        ] {
            layer.orbit_skin(
                &self.scene,
                if joined { rest } else { Orbit::Independent },
                duration,
            )?;
        }
        Ok(())
    }

    fn place(&mut self, next: Layout, duration: i64) -> Result<()> {
        self.date.arrange(&self.scene, next, duration)?;
        for (layer, bounds) in [
            (&mut self.apps, next.apps),
            (&mut self.cpu, next.cpu),
            (&mut self.status, next.status),
            (&mut self.desk, next.desk),
            (&mut self.media, next.media),
        ] {
            self.scene.slide(layer, bounds.x, bounds.y, duration)?;
        }
        self.place_notice_stack(next.media, duration)?;
        if let Some(panel) = &mut self.panel {
            self.scene
                .slide(panel, next.main.x, next.main.y, duration)?;
        }
        for (i, icon) in self.icons.iter_mut().enumerate() {
            let a = next.icon(i);
            self.scene.slide(icon, a.x + 2., a.y + 7., duration)?;
        }
        self.layout = next;
        self.orbit_skin(duration)
    }
    fn dock(&mut self, s: &State) -> Result<()> {
        if self.layout.slots != s.groups.len() + 1 && self.fly.is_some() {
            self.pop_down(false)?;
        }
        let next = self
            .fly
            .as_ref()
            .and_then(|f| f.dock)
            .unwrap_or_else(|| self.layout_for(self.mode, s));
        let changed = next != self.layout;
        if changed {
            self.cancel_preview();
            self.lift(None)?;
        }
        self.arrange(s, next, true)?;
        if changed {
            self.region(self.scene.motion);
            self.trim_retries = 0;
            self.timer(
                SETTLED,
                if self.closing.is_some() {
                    (CLOSE_PANEL + 36) as u32
                } else {
                    220
                },
            );
        }
        Ok(())
    }
    fn arrange(&mut self, s: &State, next: Layout, redraw: bool) -> Result<()> {
        if self.layout != next {
            self.finish_arrival();
        }
        let resized = next.apps.w != self.apps.bounds.w || next.apps.h != self.apps.bounds.h;
        let reflow = resized || self.icons.len() < next.slots;
        if resized {
            if let Some(old) = self.magnetic_icon.take() {
                self.clear_icon_magnet(old, false)?;
            }
            self.scene.remove(&self.apps);
            self.apps = self.scene.pill(next.apps, 17.5)?;
            self.apps.apply_theme(&self.scene, &s.suite_ui.tokens)?;
        }
        while self.icons.len() > next.slots {
            let icon = self.icons.pop().unwrap();
            self.scene.remove(&icon);
        }
        if self.magnetic_icon.is_some_and(|i| i >= next.slots) {
            self.magnetic_icon = None;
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
            self.focus_reflow()?;
        }
        if next != self.layout {
            let duration = match (self.mode, next.mode) {
                (Mode::Bar, Mode::Bar) => 178,
                (Mode::Bar, Mode::Day) => OPEN_TODAY,
                (Mode::Bar, _) => OPEN_MAIN,
                (_, Mode::Bar) => CLOSE_PANEL,
                _ => SWITCH_PAGE,
            };
            self.place(next, duration)?;
            if let Some(ref l) = self.panel {
                if resized {
                    self.scene.reset(l)?;
                }
                self.scene
                    .bind(l, &self.media, if resized { 0 } else { duration })?;
            }
        }
        if redraw || resized {
            self.scene.paint(&self.apps, |c| ui::running(c, s, next))?;
        }
        if redraw {
            self.roundness.clear();
            for (i, l) in self.icons.iter().enumerate() {
                self.roundness.push(
                    s.group(i)
                        .map_or(0., |g| g.item(s).image.roundness(g.wins.len() > 1)),
                );
                self.scene.paint(l, |c| ui::app_icon(c, s, i))?;
            }
        }
        Ok(())
    }
    fn region(&self, moving: bool) {
        if self.tucked {
            self.scene.park_backdrop();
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
        // The compact hit box ceases to exist while its pill is expanded.
        // Carry each layer’s real radius into the native hit test.
        let mut radii = vec![17.5, 21., 17.5, 17.5, 17.5, 17.5];
        if l.orbit() && self.visible_pills == focus::ALL {
            // Include the inner joins in the click region while retaining
            // rounded outside corners and independent actions per subtarget.
            areas[0].w += l.status.w;
            areas[3].w += l.desk.w;
        }
        if let Some(panel) = &self.panel {
            radii.push(panel.radius);
            areas[1] = Box2::default();
            areas.push(l.main);
        }
        if let Some(f) = &self.fly {
            if let Some(side) = f.bay {
                let index = match side {
                    Bay::Clock => 0,
                    Bay::Center => 1,
                    Bay::Activity => 3,
                    Bay::Status => 4,
                    Bay::Desktop => 5,
                };
                areas[index] = Box2::default();
            }
            areas.push(f.layer.bounds);
            radii.push(f.layer.radius);
        }
        self.lifted_hit();
        EDIT_HIT.set((self.mode == Mode::Day && self.fly.is_none()).then(|| {
            let a = field_rect();
            b(l.main.x + a.x, l.main.y + a.y, a.w, a.h)
        }));
        // The sliding pills have not reached their hit targets yet. Only the
        // center can be clicked until the two tracks reach their stops.
        let hit = if self.arrival.is_some() {
            vec![(l.media, 21.)]
        } else {
            areas
                .iter()
                .copied()
                .zip(radii)
                .enumerate()
                .filter_map(|(i, p)| (i >= 6 || self.visible_pills & (1u8 << i) != 0).then_some(p))
                .collect()
        };
        HIT.with_borrow_mut(|z| *z = (scale, hit));
        if self.notice_stack_depth() > 0 && self.panel.is_none() {
            let reach = banner::stack_reach(self.notice_stack_depth());
            areas.push(b(
                l.media.x,
                l.media.y - reach,
                l.media.w,
                l.media.h + reach,
            ));
        }
        if let Some(p) = &self.peek {
            // The compositor can paint anywhere along this path. Only the
            // frame that is on screen actually receives pointer events.
            areas.push(p.envelope());
        }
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
        if moving || self.arrival.is_some() || self.retired.is_some() || self.closing.is_some() {
            let top = (l.apps.y - 84.).clamp(0., 673.);
            areas.push(b(0., top, self.screen.width(), 807. - top));
            if let Some(ref old) = self.closing {
                areas.push(old.bounds);
            }
            if self.panel.is_some() {
                let x = l.media.x.min(l.main.x);
                let right = (l.main.x + l.main.w).max(l.media.x + l.media.w);
                areas.push(b(x, l.main.y, right - x, l.main.h));
            }
        }
        unsafe {
            let mask = CreateRectRgn(0, 0, 0, 0);
            for a in areas {
                if a.w <= 0. || a.h <= 0. {
                    continue;
                }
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
        self.settle_shapes();
        self.region(false);
    }
    fn regrid(&mut self, s: &State, all: bool) -> Result<()> {
        let active = (self.mode == Mode::All && all) || (self.mode == Mode::Home && !all);
        let bounds = self.layout_for(Mode::Home, s).main;
        let built = Grid::build(&self.scene, s, bounds, all)?;
        if active {
            if let Some(old) = self.panel.take() {
                self.scene.replace_page(&old);
            }
            self.scene.attach(&built.frame)?;
            self.hits = built.hits.clone();
            let layer = built.frame.clone();
            self.scene.bind(&layer, &self.media, 0)?;
            self.panel = Some(layer);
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
    fn draw_entry(&mut self, s: &State) -> Result<()> {
        if let Some(day) = &mut self.day_hover {
            day.field.set_visible(s.note.is_empty())?;
            if s.note.is_empty() {
                day.field.render(&self.scene, &s.entry)?;
            }
        }
        Ok(())
    }
    fn select_workspace(&mut self, action: Action) -> Result<()> {
        if let Some(light) = &mut self.workspace_hover {
            let rect = self.hits.iter().find(|h| h.1 == action).map(|h| h.0);
            light.set(&self.scene, rect)?;
        }
        Ok(())
    }
    fn track_panel_hover(&mut self, s: &State, x: f32, y: f32, a: Action) -> Result<()> {
        if !matches!(self.mode, Mode::Day | Mode::Workspace | Mode::Suite(_)) {
            return Ok(());
        }
        let local = (x - self.layout.main.x, y - self.layout.main.y);
        if let Some(day) = &mut self.day_hover {
            day.track(&self.scene, local)?;
        }
        if let Some(ws) = &mut self.workspace_hover {
            ws.track(&self.scene, local)?;
        }
        let next = if a == Action::None || a == Action::Entry {
            None
        } else if !self.scene.motion {
            matches!(self.mode, Mode::Suite(_)).then_some((a, 0.0, 0.0))
        } else {
            self.hits
                .iter()
                .find(|(_, act)| *act == a)
                .map(|(rect, _)| {
                    let (nx, ny) = paint::magnetic_pull(*rect, local);
                    (a, nx, ny)
                })
        };
        if self.panel_hover == next {
            return Ok(());
        }
        let switched = self.panel_hover.map(|h| h.0) != next.map(|h| h.0);
        if !switched
            && self
                .last_panel_magnet
                .is_some_and(|t| t.elapsed().as_millis() < 16)
        {
            return Ok(());
        }
        self.panel_hover = next;
        self.last_panel_magnet = next.map(|_| Instant::now());
        if let Some(l) = &mut self.panel {
            let hover = self.panel_hover;
            self.scene
                .paint(l, |c| ui::panel(c, s, hover, &mut self.hits))?;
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
        if let Some(l) = &mut self.panel {
            if self.mode == Mode::Day {
                self.scene.today_details(l, s)?;
            }
            let hover = self.panel_hover;
            self.scene
                .paint(l, |c| ui::panel(c, s, hover, &mut self.hits))?;
            self.scene.paint_details(l, s)?;
            if let Some(day) = &mut self.day_hover {
                day.field.set_visible(s.note.is_empty())?;
                if s.note.is_empty() {
                    day.field.render(&self.scene, &s.entry)?;
                }
                day.select(&self.scene, &self.hits, s.hot)?;
            }
        }
        self.select_workspace(s.hot)
    }
    fn transition(&mut self, s: &State) -> Result<()> {
        self.day_hover = None;
        self.workspace_hover = None;
        self.panel_hover = None;
        self.last_panel_magnet = None;
        self.drop_peek();
        self.pop_down(false)?;
        self.select_grid(Action::None, false)?;
        if let Some(l) = self.closing.take() {
            self.scene.remove(&l);
        }
        let layout = self.layout_for(s.mode, s);
        let to = layout.main;
        let same_owner = self.mode != Mode::Bar && s.mode != Mode::Bar;
        let opening = if same_owner {
            SWITCH_PAGE
        } else if s.mode == Mode::Day {
            OPEN_TODAY
        } else {
            OPEN_MAIN
        };
        self.hits.clear();
        self.lift(None)?;
        let returning = self.media.bounds;
        if !same_owner {
            self.clear_dock_hover()?;
        }
        if !same_owner && s.mode != Mode::Bar {
            self.scene.raise(&self.media)?;
        }
        let old = self.panel.take();
        self.arrange(s, layout, false)?;
        if let Some(old) = old {
            if !same_owner && self.scene.motion {
                self.scene.collapse(&old, returning)?;
                self.closing = Some(old);
            } else if same_owner && self.scene.motion {
                self.scene.fit_page(&old, to, SWITCH_PAGE, false)?;
                self.scene.fade_page(&old)?;
                self.closing = Some(old);
            } else if same_owner {
                self.scene.replace_page(&old);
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
                let mut body = self.scene.sheet(to, PANEL_RADIUS)?;
                body.apply_theme(&self.scene, &s.suite_ui.tokens)?;
                if s.mode == Mode::Day {
                    self.scene.today_details(&mut body, s)?;
                    self.day_hover = Some(DayHover::new(&self.scene, &body)?);
                } else if s.mode == Mode::Workspace {
                    self.workspace_hover = Some(Rollover::new(&self.scene, &body)?);
                }
                self.panel = Some(body);
            }
            self.mode = s.mode;
            self.pause_marquee();
            self.show_notice_stack(false, opening)?;
            let surface = self.panel.as_ref().unwrap();
            self.scene.expand(surface, &self.media, opening)?;
            self.draw(s)?;
        } else {
            self.mode = Mode::Bar;
            self.show_notice_stack(true, CLOSE_PANEL)?;
            self.resume_marquee();
            if s.timer.is_some() || s.finished {
                self.scene.paint(&self.media, |c| ui::media(c, s))?;
            }
        }
        self.region(self.scene.motion);
        self.trim_retries = 0;
        self.timer(
            SETTLED,
            if s.mode == Mode::Bar {
                (CLOSE_PANEL + 36) as u32
            } else {
                (opening + 36) as u32
            },
        );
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
            if let Some(active) = f.dock {
                let restored = self.screen.layout(Mode::Bar).with_pins(active.slots - 1);
                self.place(restored, if animated { CLOSE_PANEL } else { 0 })?;
            }
            if f.bay == Some(Bay::Center) && self.panel.is_none() {
                self.show_notice_stack(true, if animated { CLOSE_PANEL } else { 0 })?;
                self.resume_marquee();
            }
            if animated {
                self.finish_fly();
            }
            if animated && self.scene.motion {
                self.scene.collapse(&f.layer, f.origin)?;
                self.retired = Some(f.layer);
                self.trim_retries = 0;
                self.timer(END_FLY, (CLOSE_PANEL + 36) as u32);
            } else {
                self.scene.remove(&f.layer);
            }
            self.region(false);
        }
        Ok(())
    }
    fn shares_fly_pill(&self, anchor: Box2) -> bool {
        self.fly
            .as_ref()
            .zip(self.bay_for(anchor).map(|side| self.pill(side)))
            .is_some_and(|(f, source)| f.layer.joined_to(source))
    }
    fn open_fly(&mut self, s: &State, owner: Owner, anchor: Box2) -> Result<()> {
        self.drop_peek();
        self.lift(None)?;
        self.apps.clear_glow(&self.scene)?;
        let side = self.bay_for(anchor);
        if let Some(side) = side {
            match side {
                Bay::Clock => {
                    self.dock_hover[0].clear()?;
                    self.date.base.clear_glow(&self.scene)?;
                }
                Bay::Status => self.dock_hover[1].clear()?,
                Bay::Center => {
                    self.dock_hover[2].clear()?;
                    self.media.clear_glow(&self.scene)?;
                    self.pause_marquee();
                    self.show_notice_stack(false, OPEN_PANEL)?;
                }
                Bay::Activity => self.cpu.clear_glow(&self.scene)?,
                Bay::Desktop => self.dock_hover[3].clear()?,
            }
        }
        let anchor = if side == Some(Bay::Status) {
            match owner {
                Owner::Board | Owner::Widgets => self.layout.tools(),
                Owner::Controls => self.layout.quick(),
                _ => anchor,
            }
        } else {
            anchor
        };
        let same = self
            .fly
            .as_ref()
            .is_some_and(|p| p.origin == anchor && p.owner == owner);
        if same {
            return self.pop_down(true);
        }
        // Navigation within the open panel (e.g. Quick settings → Tools)
        // keeps the surface. Only the content and target bounds change.
        let replace = self.shares_fly_pill(anchor);
        if replace {
            self.finish_fly();
            let old = self.fly.take().unwrap().layer;
            if self.scene.motion {
                self.scene.fade_page(&old)?;
                self.retired = Some(old);
                self.trim_retries = 0;
                self.timer(END_FLY, 215);
            } else {
                self.scene.replace_page(&old);
            }
        } else {
            self.pop_down(true)?;
        }
        self.select_grid(Action::None, false)?;
        let base = if self.mode == Mode::Bar {
            self.screen
                .layout(Mode::Bar)
                .with_pins(self.layout.slots - 1)
        } else {
            self.layout
        };
        let source = side
            .map(|bay| (bay, self.pill(bay)))
            .filter(|(_, p)| replace || !p.holding_panel());
        self.fly = Some(Flyout::open(
            &self.scene,
            s,
            anchor,
            owner,
            self.screen.width(),
            base,
            source,
        )?);
        if let Some(f) = &self.fly {
            f.layer.apply_theme(&self.scene, &s.suite_ui.tokens)?;
            if let Some(old) = self
                .retired
                .as_ref()
                .filter(|_| replace && self.scene.motion)
            {
                self.scene
                    .fit_page(old, f.layer.bounds, f.duration, false)?;
            }
            if let Some(next) = f.dock {
                let duration = f.duration;
                self.place(next, duration)?;
            }
        }
        self.trim_retries = 0;
        self.timer(
            SETTLED,
            (self
                .fly
                .as_ref()
                .map_or(OPEN_PANEL, |f| f.duration)
                .max(if self.closing.is_some() {
                    CLOSE_PANEL
                } else {
                    0
                })
                + 36) as u32,
        );
        self.region(self.scene.motion);
        Ok(())
    }
    fn anchor(&self, x: f32, y: f32) -> Box2 {
        let l = &self.layout;
        if let Some(slot) = self.dock_slot(x, y) {
            let a = l.icon(slot);
            return b(a.x, l.apps.y, a.w, 35.);
        }
        if l.date.has(x, y) {
            return if l.battery().has(x, y) {
                l.battery()
            } else {
                l.clock()
            };
        }
        for a in [l.cpu, l.tools(), l.quick(), l.desk, l.media] {
            if a.has(x, y) && (a != l.media || self.panel.is_none()) {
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
        EDIT_HIT.set(None);
        LIFTED_HIT.set(None);
        PREVIEW_HIT.set(None);
    }
    fn lifted_hit(&self) {
        LIFTED_HIT.set(self.hover.map(|i| self.layout.lifted(i)));
    }
    fn clear_icon_magnet(&self, index: usize, animate: bool) -> Result<()> {
        let Some(icon) = self.icons.get(index) else {
            return Ok(());
        };
        let zero = windows_numerics::Vector3 {
            X: 0.,
            Y: 0.,
            Z: 0.,
        };
        let one = windows_numerics::Vector3 {
            X: 1.,
            Y: 1.,
            Z: 1.,
        };
        icon.content.SetCenterPoint(windows_numerics::Vector3 {
            X: 14.,
            Y: 14.,
            Z: 0.,
        })?;
        if animate && self.scene.motion {
            let dur = windows::Foundation::TimeSpan {
                Duration: 120 * 10_000,
            };
            let ease = self.scene.comp.CreateCubicBezierEasingFunction(
                windows_numerics::Vector2 { X: 0.22, Y: 1. },
                windows_numerics::Vector2 { X: 0.36, Y: 1. },
            )?;
            let off = self.scene.comp.CreateVector3KeyFrameAnimation()?;
            off.SetDuration(dur)?;
            off.InsertKeyFrameWithEasingFunction(1., zero, &ease)?;
            icon.content.StartAnimation(h!("Offset"), &off)?;
            let scl = self.scene.comp.CreateVector3KeyFrameAnimation()?;
            scl.SetDuration(dur)?;
            scl.InsertKeyFrameWithEasingFunction(1., one, &ease)?;
            icon.content.StartAnimation(h!("Scale"), &scl)?;
        } else {
            icon.content.StopAnimation(h!("Offset"))?;
            icon.content.StopAnimation(h!("Scale"))?;
            icon.content.SetOffset(zero)?;
            icon.content.SetScale(one)?;
        }
        Ok(())
    }
    fn track_icon_magnet(&mut self, x: f32, y: f32, active: Option<usize>) -> Result<()> {
        if !self.scene.motion {
            if let Some(old) = self.magnetic_icon.take() {
                self.clear_icon_magnet(old, false)?;
            }
            return Ok(());
        }
        if let Some(old) = self.magnetic_icon.take_if(|&mut old| Some(old) != active) {
            self.clear_icon_magnet(old, true)?;
        }
        if let Some((i, icon)) = active.and_then(|i| self.icons.get(i).map(|icon| (i, icon))) {
            let icon_box = self.layout.icon(i);
            let (nx, ny) = paint::magnetic_pull(icon_box, (x, y));
            icon.content.StopAnimation(h!("Offset"))?;
            icon.content.StopAnimation(h!("Scale"))?;
            icon.content.SetCenterPoint(windows_numerics::Vector3 {
                X: 14.,
                Y: 14.,
                Z: 0.,
            })?;
            icon.content.SetOffset(windows_numerics::Vector3 {
                X: nx * 3.0,
                Y: ny * 2.2,
                Z: 0.,
            })?;
            icon.content.SetScale(windows_numerics::Vector3 {
                X: 1.04,
                Y: 1.04,
                Z: 1.,
            })?;
            self.magnetic_icon = Some(i);
        }
        Ok(())
    }
    fn clear_dock_hover(&mut self) -> Result<()> {
        for h in &mut self.dock_hover {
            h.clear()?;
        }
        for p in [&self.date.base, &self.media, &self.apps, &self.cpu] {
            p.clear_glow(&self.scene)?;
        }
        Ok(())
    }
    // Indicate which half of a shared pill will open, and drive path-exact
    // Liquid Prism glow inside full pills (including the rising App Dock arch).
    fn highlight_dock(&mut self, x: f32, y: f32) -> Result<()> {
        let occluded = self.fly.as_ref().is_some_and(|f| f.layer.bounds.has(x, y));
        let (x, y) = if occluded { (-1., -1.) } else { (x, y) };
        let l = self.layout;
        // Clock / Battery pill: Rollover on split halves; path-exact glow when shrunk to single battery pill.
        let full_date = l.full_date();
        if !self.date.base.holding_panel() && l.date.has(x, y) {
            if l.date.w < full_date.w {
                self.dock_hover[0].set(&self.scene, None)?;
                self.date
                    .base
                    .track_glow(&self.scene, (x - full_date.x, y - full_date.y))?;
            } else {
                self.date.base.clear_glow(&self.scene)?;
                let mut part = b(l.date.x - full_date.x, 0., l.date.w, l.date.h);
                if x < full_date.x + 120. {
                    part.w = 120.;
                } else {
                    part.x = 120.;
                    part.w -= 120.;
                }
                self.dock_hover[0].set(&self.scene, Some(inset(part, 3.)))?;
                self.dock_hover[0].track(&self.scene, (x - full_date.x, y - full_date.y))?;
            }
        } else {
            self.dock_hover[0].set(&self.scene, None)?;
            self.date.base.clear_glow(&self.scene)?;
        }
        // Status (Tools | Quick Settings) and Desktop (Exposé | Desktop) split pills.
        for (idx, (rect, split, owner)) in [
            (1usize, (l.status, 32., &self.status)),
            (3usize, (l.desk, 36., &self.desk)),
        ] {
            let target = (!owner.holding_panel() && rect.has(x, y)).then(|| {
                let mut part = b(0., 0., rect.w, rect.h);
                if x < rect.x + split {
                    part.w = split;
                } else {
                    part.x = split;
                    part.w -= split;
                }
                inset(part, 3.)
            });
            self.dock_hover[idx].set(&self.scene, target)?;
            if target.is_some() {
                self.dock_hover[idx].track(&self.scene, (x - rect.x, y - rect.y))?;
            }
        }
        // Center / Notification pill: path-exact rimless glow on body (zero double border),
        // circular Rollover reserved strictly for the active notification close button.
        if !self.media.holding_panel() && self.panel.is_none() && l.media.has(x, y) {
            let local = (x - l.media.x, y - l.media.y);
            if self.banner.is_some()
                && self.visible_pills == focus::ALL
                && banner::dismiss_at(l.media).has(x, y)
            {
                self.media.clear_glow(&self.scene)?;
                let close = inset(banner::dismiss_at(b(0., 0., l.media.w, l.media.h)), 5.);
                self.dock_hover[2].set(&self.scene, Some(close))?;
                self.dock_hover[2].track(&self.scene, local)?;
            } else {
                self.dock_hover[2].set(&self.scene, None)?;
                self.media.track_glow(&self.scene, local)?;
            }
        } else {
            self.dock_hover[2].set(&self.scene, None)?;
            self.media.clear_glow(&self.scene)?;
        }
        // CPU / Activity pill: full-pill path-exact rimless glow (zero double border).
        if !self.cpu.holding_panel() && l.cpu.has(x, y) {
            self.cpu
                .track_glow(&self.scene, (x - l.cpu.x, y - l.cpu.y))?;
        } else {
            self.cpu.clear_glow(&self.scene)?;
        }
        // App Dock pill: shares Pill's live arched CompositionPathGeometry so cursor glow
        // floods cleanly up into the rising hover bulge with zero horizontal clip seam.
        let slot = if occluded || self.visible_pills & 4 == 0 {
            None
        } else {
            self.dock_slot(x, y)
        };
        let over_apps = !occluded
            && self.visible_pills & 4 != 0
            && !(self.panel.is_some() && l.main.has(x, y))
            && !self.apps.holding_panel()
            && (l.apps.has(x, y) || slot.is_some());
        if over_apps {
            self.apps.track_glow(
                &self.scene,
                (
                    (x - l.apps.x).clamp(0., l.apps.w),
                    (y - l.apps.y).clamp(-14., l.apps.h),
                ),
            )?;
        } else {
            self.apps.clear_glow(&self.scene)?;
        }
        self.track_icon_magnet(x, y, slot)?;
        Ok(())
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
        if let Some(old) = self.magnetic_icon.take_if(|_| slot.is_none()) {
            self.clear_icon_magnet(old, true)?;
        }
        if self.hover == slot {
            return Ok(());
        }
        let old = self.hover;
        self.hover = slot;
        self.lifted_hit();
        let duration = match (old, slot) {
            (_, None) => 112,
            (Some(_), Some(_)) => 98,
            (None, Some(_)) => 80,
        };
        let center = slot.filter(|i| *i < self.layout.cols).map(|i| Crown {
            center: self.layout.icon(i).x + 16. - self.layout.apps.x,
            roundness: self.roundness.get(i).copied().unwrap_or_default(),
        });
        self.scene.arch(&self.apps, center, duration)?;
        for (i, l) in self.icons.iter_mut().enumerate() {
            let (pose, k) = self.layout.icon_pose(i, slot);
            let (prev, old_k) = self.layout.icon_pose(i, old);
            if pose != prev {
                self.scene.glide(l, pose.x, pose.y, duration)?;
            }
            if k != old_k {
                self.scene.magnify(l, k, duration)?;
            }
        }
        Ok(())
    }
    fn cancel_preview(&mut self) {
        self.preview_due = None;
        self.cancel(HOVERING);
    }
    fn request_preview(&mut self, delay: u32) {
        // A fast sweep should sample the most recent slot, not postpone
        // the preview until the mouse stops crossing icons.
        if self.preview_due.is_some() {
            return;
        }
        self.preview_due = Some(Instant::now() + std::time::Duration::from_millis(delay.into()));
        if delay > 0 && self.frames.request(self.hwnd) {
            // Measure the short initial dwell on the same presentation
            // clock. This also warms the clock before the first handoff.
            return;
        }
        // A short Win32 timer can cost a full extra display frame. Queue a
        // single update behind already received input for a warm handoff.
        if delay > 0
            || unsafe {
                PostMessageW(Some(self.hwnd), PREVIEW_READY, WPARAM(0), LPARAM(0)).is_err()
            }
        {
            self.timer(HOVERING, delay.max(1));
        }
    }
    fn hit(&self, x: f32, y: f32) -> Action {
        let get = |a: Box2, h: &ui::Hits| {
            h.iter()
                .rev()
                .find(|(r, _)| r.has(x - a.x, y - a.y))
                .map_or(Action::None, |v| v.1)
        };
        if let Some(action) = self.peek.as_ref().and_then(|p| p.hit(x, y)) {
            return action;
        }
        let l = &self.layout;
        if let Some(i) = self.dock_slot(x, y) {
            return Action::Dock(i);
        }
        if self.panel.is_some() && l.main.has(x, y) {
            get(l.main, &self.hits)
        } else if l.date.has(x, y) {
            if l.battery().has(x, y) {
                Action::Control(Quick::Page(QuickPage::Power))
            } else {
                Action::Desktop(Tool::Month)
            }
        } else if self.panel.is_none() && l.media.has(x, y) {
            if self.visible_pills != focus::ALL {
                focus::control(x - l.media.x)
            } else if self.banner.is_some() && banner::dismiss_at(l.media).has(x, y) {
                Action::HideNotice
            } else {
                Action::Show(Mode::Day)
            }
        } else if l.cpu.has(x, y) {
            Action::Activity
        } else if l.tools().has(x, y) {
            Action::Desktop(Tool::Board)
        } else if l.status.has(x, y) {
            Action::Control(Quick::Page(QuickPage::Main))
        } else if l.desk.has(x, y) {
            if x < l.desk.x + 36. {
                Action::Expose
            } else {
                Action::Desk
            }
        } else {
            Action::None
        }
    }
}
struct App {
    flow: icon_flow::Flow,
    widgets: widget_host::Host,
    session_audio: focus::Audio,
    listener: Option<notifications::Client>,
    pending: std::collections::VecDeque<notifications::Notice>,
    demo_alerts: std::collections::VecDeque<notifications::Notice>,
    pub(crate) notice_peek_until: Option<Instant>,
    notice_touched: bool,
    v: View,
    s: State,
    rx: Receiver<shell::Update>,
    router: Option<winkey::Router>,
    taskbar: taskbar::Controller,
    updater: update::Manager,
    edge: edge::Edge,
    hidden: bool,
    tracking: bool,
    shell_message: u32,
    scanned: Instant,
    devices: Option<devices::Service>,
    drag: Option<control::Drag>,
    dock_drag: Option<dock_drag::Drag>,
    suppress_dock_release: bool,
    selecting: bool,
    destination: Option<(usize, Instant)>,
    visit: Option<desktop::TrayVisit>,
    press: Option<(bool, Box2, f32, f32)>,
    surrogate: Option<u16>,
    keyboard_tile: Option<Box2>,
    preview_press: Option<(HWND, u32, bool)>,
    pub(crate) expose: Option<expose::Expose>,
    pub(crate) suite: suite::runtime::SuiteRuntime,
    applied_theme_rev: u64,
    was_gaming_yielding: bool,
    suite_hotkeys: Vec<i32>,
    file_index_rx: Option<Receiver<suite::palette::mft_index::FileIndex>>,
    clipboard_listening: bool,
    last_clipboard_seq: u32,
    clipboard_retry: Option<(u32, u8)>,
    actions: actions::Actions,
}
impl App {
    fn close_activity_consumers(&mut self) {
        if self.s.suite_ui.show_consumers || self.suite.widgets_v2.activity.is_panel_open() {
            self.s.suite_ui.show_consumers = false;
            self.suite.widgets_v2.activity.set_panel_open(false);
        }
    }

    fn sync_gaming_yield_backdrop(&mut self) {
        let yielding = self.suite.gaming_yield.should_yield_gpu();
        if yielding == self.was_gaming_yielding {
            return;
        }
        self.was_gaming_yielding = yielding;
        if yielding {
            self.v.scene.park_backdrop();
        } else if !self.hidden
            && !self.v.tucked
            && self.expose.is_none()
            && self.v.arrival.is_none()
            && unsafe { IsWindowVisible(self.v.hwnd).as_bool() }
        {
            self.v.scene.backdrop(true, false);
        }
    }
    pub(crate) fn sync_app_overlays_and_repaint(&mut self) -> Result<()> {
        let keys: Vec<String> = self
            .s
            .groups
            .iter()
            .map(|g| g.item(&self.s).name.clone())
            .collect();
        self.s
            .suite_ui
            .sync_app_overlays(&self.suite, keys.iter().map(String::as_str));
        if !self.hidden && !self.v.tucked {
            let layout = self.v.layout;
            self.v
                .scene
                .paint(&self.v.apps, |c| ui::running(c, &self.s, layout))?;
            for (i, icon) in self.v.icons.iter().enumerate() {
                self.v.scene.paint(icon, |c| ui::app_icon(c, &self.s, i))?;
            }
        }
        Ok(())
    }

    fn sync_suite_ui(&mut self, include_full_studio: bool) -> Result<()> {
        let metrics = self.v.screen.responsive_metrics();
        self.suite.set_app_count_hint(self.s.groups.len() + 1);
        self.s
            .suite_ui
            .sync_from(&self.suite, metrics, include_full_studio);
        if include_full_studio {
            self.s.suite_ui.phone_status = self.s.quick.phone.widget_status().into();
        }
        let keys: Vec<String> = self
            .s
            .groups
            .iter()
            .map(|g| g.item(&self.s).name.clone())
            .collect();
        self.s
            .suite_ui
            .sync_app_overlays(&self.suite, keys.iter().map(String::as_str));
        let rev = self.suite.theme_studio.revision();
        if self.applied_theme_rev != rev {
            let tokens = self.suite.theme_studio.tokens();
            self.v.apply_theme(&tokens)?;
            self.applied_theme_rev = rev;
        }
        Ok(())
    }

    fn outcome_banner(outcome: &suite::ActionOutcome) -> String {
        match outcome {
            suite::ActionOutcome::Handled { message, .. } => message.clone(),
            suite::ActionOutcome::Rejected { reason, .. } => reason.clone(),
            suite::ActionOutcome::Unhandled => "Ready".into(),
        }
    }

    fn tick_suite(&mut self) -> Result<bool> {
        if let Some(rx) = &self.file_index_rx {
            if let Ok(index) = rx.try_recv() {
                self.suite.palette.palette.file_index = index;
                self.file_index_rx = None;
            }
        }
        let now_ms = suite::vaults::clipboard_vault::now_epoch_ms();
        let metrics = self.v.screen.responsive_metrics();
        self.suite.set_app_count_hint(self.s.groups.len() + 1);
        self.suite.set_motion_allowed(self.s.motion);
        let summary = self.suite.tick_background(now_ms, metrics);
        self.sync_gaming_yield_backdrop();
        if !summary.yielded
            && !self.suite.config.reduce_motion
            && self.s.motion
            && !self.hidden
            && !self.v.tucked
            && self.suite.overlays.prism_pet.is_enabled()
        {
            self.v.timer(PRISM_FRAME, 42);
        }
        if summary.yielded {
            actions::windows::suspend(self);
            self.v.scene.park_backdrop();
            self.sync_suite_ui(matches!(self.s.mode, Mode::Suite(_)))?;
            return Ok(true);
        }
        let refreshed = actions::tick(self, now_ms);
        let mut need_media_paint = summary.pipe_events_ingested > 0
            || summary.dirty.contains(suite::bus::DirtyFlags::CENTER_PILL);
        let mut need_apps_paint = summary.dirty.contains(suite::bus::DirtyFlags::DOCK)
            || self.suite.overlays.prism_pet.is_enabled();
        let mut need_panel_paint =
            matches!(self.s.mode, Mode::Suite(_)) && (refreshed || !summary.dirty.is_empty());

        // Poll Audio Studio VU meters strictly while Audio tab is open (0% CPU closed).
        if matches!(
            self.s.mode,
            Mode::Suite(suite::ui_surface::SuitePanelTab::Audio)
        ) && self.suite.hardware.audio.poll_vu_meters_if_open()
        {
            need_panel_paint = true;
        }

        // Poll Activity Monitor Pro grouped consumers strictly while expanded (0% CPU closed).
        let activity_flyout_open = self
            .v
            .fly
            .as_ref()
            .is_some_and(|f| f.owner == Owner::Activity);
        if !activity_flyout_open && self.s.suite_ui.show_consumers {
            self.s.suite_ui.show_consumers = false;
            self.suite.widgets_v2.activity.set_panel_open(false);
        }
        let activity_open = activity_flyout_open && self.s.suite_ui.show_consumers;
        if activity_open {
            let _ = self.suite.widgets_v2.activity.poll_if_open(now_ms);
        }

        if summary.dirty.contains(suite::bus::DirtyFlags::THEME) {
            need_media_paint = true;
            need_apps_paint = true;
            need_panel_paint = true;
        }

        self.sync_suite_ui(matches!(self.s.mode, Mode::Suite(_)))?;

        if !self.hidden && !self.v.tucked {
            if need_media_paint && self.v.panel.is_none() {
                self.v
                    .scene
                    .paint(&self.v.media, |c| ui::media(c, &self.s))?;
            }
            if need_apps_paint {
                let layout = self.v.layout;
                self.v
                    .scene
                    .paint(&self.v.apps, |c| ui::running(c, &self.s, layout))?;
                for (i, icon) in self.v.icons.iter().enumerate() {
                    self.v.scene.paint(icon, |c| ui::app_icon(c, &self.s, i))?;
                }
            }
            if need_panel_paint && matches!(self.s.mode, Mode::Suite(_)) {
                self.v.draw(&self.s)?;
            }
            if activity_open {
                if let Some(f) = &mut self.v.fly {
                    f.draw(&self.v.scene, &self.s)?;
                }
            }
        }
        Ok(false)
    }

    fn handle_suite_cmd(&mut self, cmd: suite::ui_surface::SuiteUiCmd) -> Result<()> {
        use suite::{
            ui_surface::{SuitePanelTab, SuiteUiCmd, OVERVIEW_PER_PAGE, TOOLS_TOTAL_PAGES},
            FeatureId, SuiteAction,
        };
        let now_ms = suite::vaults::clipboard_vault::now_epoch_ms();
        match cmd {
            SuiteUiCmd::DetailKey(key) => return self.detail_key(key),
            SuiteUiCmd::DetailRow(index) => return self.detail_action(index),
            SuiteUiCmd::OpenTab(tab) => {
                self.s.suite_ui.detail = None;
                if tab == SuitePanelTab::Clipboard
                    && !self.suite.config.is_enabled(FeatureId::F02ClipboardVault)
                {
                    return self.run_suite_feature(FeatureId::F02ClipboardVault);
                }
                self.s.suite_ui.tab = tab;
                let audio_open = tab == SuitePanelTab::Audio;
                self.suite.hardware.audio.set_panel_open(audio_open);
                if audio_open && !self.s.demo {
                    let _ = self.suite.hardware.audio.refresh_live();
                } else if tab == SuitePanelTab::Displays
                    && !self.s.demo
                    && self.suite.hardware.monitors.monitors().is_empty()
                {
                    let _ = self.suite.hardware.monitors.refresh_monitors();
                } else if tab == SuitePanelTab::Tools
                    && !self.s.demo
                    && self.suite.hardware.tray.icons().is_empty()
                {
                    let _ = self.suite.hardware.tray.refresh_live(false);
                }
                self.sync_suite_ui(true)?;
                return self.mode(Mode::Suite(tab));
            }
            SuiteUiCmd::OverviewPage(delta) => {
                let total = self.s.suite_ui.health_50.len().max(50);
                let pages = total.div_ceil(OVERVIEW_PER_PAGE).max(1) as i32;
                self.s.suite_ui.overview_page = (self.s.suite_ui.overview_page as i32
                    + delta as i32)
                    .rem_euclid(pages) as usize;
                return self.v.draw(&self.s);
            }
            SuiteUiCmd::ToolsPage(delta) => {
                let pages = TOOLS_TOTAL_PAGES as i32;
                self.s.suite_ui.tools_page =
                    (self.s.suite_ui.tools_page as i32 + delta as i32).rem_euclid(pages) as usize;
                return self.v.draw(&self.s);
            }
            SuiteUiCmd::ToggleFeature(fid) => {
                let next = !self.suite.config.is_enabled(fid);
                let out = self.suite.dispatch(&SuiteAction::SetFeatureEnabled {
                    feature: fid,
                    enabled: next,
                });
                self.s.suite_ui.status_banner = Self::outcome_banner(&out);
                self.feature_changed(fid);
            }
            SuiteUiCmd::TriggerFeature(fid) => {
                return self.run_suite_feature(fid);
            }
            SuiteUiCmd::SelectMaterial(family) => {
                let out = self
                    .suite
                    .dispatch(&SuiteAction::ApplyThemeFamily { family });
                self.s.suite_ui.status_banner = Self::outcome_banner(&out);
                if !self.s.demo {
                    let _ = theme_studio::save_active_theme(self.suite.theme_studio.active());
                }
            }
            SuiteUiCmd::AdjustFrost(d) => {
                let rev = self
                    .suite
                    .theme_studio
                    .update_optics(|o| o.frost_sigma += d as f32);
                self.suite.sync_after_theme_edit();
                self.s.suite_ui.status_banner = format!(
                    "Frost sigma: {:.0}px (rev {rev})",
                    self.suite.theme_studio.tokens().optics.frost_sigma
                );
            }
            SuiteUiCmd::AdjustRim(d) => {
                let rev = self
                    .suite
                    .theme_studio
                    .update_optics(|o| o.specular_rim_opacity += d as f32 * 0.01);
                self.suite.sync_after_theme_edit();
                self.s.suite_ui.status_banner = format!(
                    "Specular rim: {:.0}% (rev {rev})",
                    self.suite.theme_studio.tokens().optics.specular_rim_opacity * 100.0
                );
            }
            SuiteUiCmd::AdjustCorner(d) => {
                let rev = self
                    .suite
                    .theme_studio
                    .update_optics(|o| o.corner_radius_scale += d as f32 * 0.01);
                self.suite.sync_after_theme_edit();
                self.s.suite_ui.status_banner = format!(
                    "Corner radius scale: {:.2}x (rev {rev})",
                    self.suite.theme_studio.tokens().optics.corner_radius_scale
                );
            }
            SuiteUiCmd::AdjustDockScale(d) => {
                let rev = self
                    .suite
                    .theme_studio
                    .update_optics(|o| o.dock_scale += d as f32 * 0.01);
                self.suite.sync_after_theme_edit();
                self.s.suite_ui.status_banner = format!(
                    "Dock scale: {:.0}% (rev {rev})",
                    self.suite.theme_studio.tokens().optics.dock_scale * 100.0
                );
            }
            SuiteUiCmd::AdjustPrismStretch(d) => {
                let rev = self
                    .suite
                    .theme_studio
                    .update_optics(|o| o.prism_velocity_stretch += d as f32 * 0.01);
                self.suite.sync_after_theme_edit();
                self.s.suite_ui.status_banner = format!(
                    "Prism velocity stretch: {:.2}x (rev {rev})",
                    self.suite
                        .theme_studio
                        .tokens()
                        .optics
                        .prism_velocity_stretch
                );
            }
            SuiteUiCmd::ExportTheme => {
                if self.s.demo {
                    let msg = match self.suite.theme_studio.export_json() {
                        Ok(j) => format!("Demo .glinttheme JSON valid ({} bytes)", j.len()),
                        Err(e) => e.to_string(),
                    };
                    self.s.suite_ui.status_banner = msg;
                } else {
                    let active = self.suite.theme_studio.active().clone();
                    let _ = theme_studio::save_active_theme(&active);
                    match theme_studio::save_theme_to_dir(&theme_studio::themes_dir(), &active) {
                        Ok(p) => {
                            self.s.suite_ui.status_banner = format!("Saved {}", p.display());
                        }
                        Err(e) => self.s.suite_ui.status_banner = e.to_string(),
                    }
                }
            }
            SuiteUiCmd::ReloadSavedTheme => {
                if !self.s.demo {
                    let loaded = theme_studio::load_active_theme();
                    match self.suite.theme_studio.apply_theme(loaded) {
                        Ok(rev) => {
                            self.suite.sync_after_theme_edit();
                            self.s.suite_ui.status_banner = format!(
                                "Reloaded `{}` (rev {rev})",
                                self.suite.theme_studio.active().name
                            );
                        }
                        Err(e) => self.s.suite_ui.status_banner = e.to_string(),
                    }
                } else {
                    self.s.suite_ui.status_banner = "Demo mode: active theme intact".into();
                }
            }
            SuiteUiCmd::ClipboardFilter(idx) => {
                self.s.suite_ui.clipboard_filter = idx;
            }
            SuiteUiCmd::ClipboardPaste(idx) => {
                if let Some(card) = self.s.suite_ui.clipboard_cards.get(idx).cloned() {
                    let out = self.suite.dispatch(&SuiteAction::PasteClipboardItem {
                        id: card.id,
                        plain_text: false,
                    });
                    self.s.suite_ui.status_banner = Self::outcome_banner(&out);
                }
            }
            SuiteUiCmd::ClipboardPin(idx) => {
                if let Some(card) = self.s.suite_ui.clipboard_cards.get(idx).cloned() {
                    let out = self.suite.dispatch(&SuiteAction::Custom {
                        feature: FeatureId::F02ClipboardVault,
                        command: "pin".into(),
                        payload: Some(card.id),
                    });
                    self.s.suite_ui.status_banner = Self::outcome_banner(&out);
                }
            }
            SuiteUiCmd::ClipboardClear => {
                let out = self.suite.dispatch(&SuiteAction::Custom {
                    feature: FeatureId::F02ClipboardVault,
                    command: "clear".into(),
                    payload: None,
                });
                self.s.suite_ui.status_banner = Self::outcome_banner(&out);
            }
            SuiteUiCmd::AudioToggleMic => {
                let out = self.suite.dispatch(&SuiteAction::ToggleMicMute);
                self.s.suite_ui.status_banner = Self::outcome_banner(&out);
            }
            SuiteUiCmd::AudioToggleA2dpLock => {
                let locked = self
                    .suite
                    .hardware
                    .codec_guard
                    .is_a2dp_stereo_lock_enabled();
                let out = self.suite.dispatch(&SuiteAction::Custom {
                    feature: FeatureId::F39AudioCodecGuard,
                    command: if locked { "lock_off" } else { "lock_on" }.into(),
                    payload: None,
                });
                self.s.suite_ui.status_banner = Self::outcome_banner(&out);
            }
            SuiteUiCmd::AudioSelectDevice(idx) => {
                if let Some(dev) = self.s.suite_ui.audio_devices.get(idx).cloned() {
                    let out = self
                        .suite
                        .dispatch(&SuiteAction::SetMasterAudioDevice { device_id: dev.id });
                    self.s.suite_ui.status_banner = Self::outcome_banner(&out);
                }
            }
            SuiteUiCmd::AudioAppVolume(idx, delta) => {
                if let Some(sess) = self.s.suite_ui.audio_sessions.get(idx).cloned() {
                    let next = (sess.volume_pct as i16 + delta as i16).clamp(0, 100) as u8;
                    let res = self
                        .suite
                        .hardware
                        .audio
                        .set_app_session_volume(&sess.session_id, next);
                    self.s.suite_ui.status_banner = match res {
                        Ok(()) => format!("{} volume -> {next}%", sess.app_name),
                        Err(e) => e,
                    };
                }
            }
            SuiteUiCmd::AudioToggleAppMute(idx) => {
                if let Some(sess) = self.s.suite_ui.audio_sessions.get(idx).cloned() {
                    let res = self
                        .suite
                        .hardware
                        .audio
                        .set_app_session_mute(&sess.session_id, !sess.muted);
                    self.s.suite_ui.status_banner = match res {
                        Ok(()) => format!(
                            "{} {}",
                            sess.app_name,
                            if !sess.muted { "muted" } else { "unmuted" }
                        ),
                        Err(e) => e,
                    };
                }
            }
            SuiteUiCmd::DisplayBrightness(idx, delta) => {
                if let Some(mon) = self.s.suite_ui.monitors.get(idx).cloned() {
                    let next = (mon.brightness as i16 + delta as i16).clamp(0, 100) as u8;
                    let out = self.suite.dispatch(&SuiteAction::SetMonitorBrightness {
                        monitor_id: mon.id,
                        percent: next,
                    });
                    self.s.suite_ui.status_banner = Self::outcome_banner(&out);
                }
            }
            SuiteUiCmd::DisplayInput(idx, vcp) => {
                if let Some(mon) = self.s.suite_ui.monitors.get(idx).cloned() {
                    let out = self.suite.dispatch(&SuiteAction::SetMonitorInput {
                        monitor_id: mon.id,
                        vcp_code: vcp,
                    });
                    self.s.suite_ui.status_banner = Self::outcome_banner(&out);
                }
            }
            SuiteUiCmd::DisplayToggleLinkAll => {
                let on = self.suite.hardware.monitors.is_link_all_enabled();
                let out = self.suite.dispatch(&SuiteAction::Custom {
                    feature: FeatureId::F09MonitorStudio,
                    command: if on { "link_all_off" } else { "link_all_on" }.into(),
                    payload: None,
                });
                self.s.suite_ui.status_banner = Self::outcome_banner(&out);
            }
            SuiteUiCmd::NightShiftDelta(dk) => {
                let cur = self.suite.hardware.monitors.night_shift().current_kelvin as i32;
                let next = (cur + dk as i32).clamp(2700, 6500) as u16;
                let out = self
                    .suite
                    .dispatch(&SuiteAction::SetNightShiftKelvin { kelvin: next });
                self.s.suite_ui.status_banner = Self::outcome_banner(&out);
            }
            SuiteUiCmd::NightShiftReset => {
                let out = self.suite.dispatch(&SuiteAction::Custom {
                    feature: FeatureId::F09MonitorStudio,
                    command: "restore_gamma".into(),
                    payload: None,
                });
                self.s.suite_ui.status_banner = Self::outcome_banner(&out);
            }
            SuiteUiCmd::WallpaperToggleReactive => {
                let next = !self.suite.capture.wallpaper.reactive_tint_enabled;
                self.suite.capture.wallpaper.reactive_tint_enabled = next;
                self.s.suite_ui.status_banner = format!(
                    "Ambient Wallpaper Reactive tint {}",
                    if next { "ON" } else { "OFF" }
                );
            }
            SuiteUiCmd::WallpaperNextSolarPack => {
                use suite::capture::SolarPackId;
                let next_id = match self.suite.capture.wallpaper.active_pack {
                    SolarPackId::NightfallPeaks => "alpine-glacier",
                    SolarPackId::AlpineGlacier => "horizon-dunes",
                    SolarPackId::HorizonDunes => "nightfall-peaks",
                };
                let out = self.suite.dispatch(&SuiteAction::Custom {
                    feature: FeatureId::F40WallpaperReactive,
                    command: "set_solar_pack".into(),
                    payload: Some(next_id.into()),
                });
                self.s.suite_ui.status_banner = Self::outcome_banner(&out);
            }
            SuiteUiCmd::ApplyWorkspace(idx) => return actions::windows::workspace(self, idx),
            SuiteUiCmd::StartCapture(mode) => {
                if !self.suite.config.is_enabled(FeatureId::F05CaptureStudio) || self.s.demo {
                    return self.run_suite_feature(FeatureId::F05CaptureStudio);
                }
                self.s.suite_ui.status_banner =
                    actions::capture::start(self, mode).unwrap_or_else(|e| e);
            }
            SuiteUiCmd::TriggerPower(action) => {
                return actions::live::review_power(self, action);
            }
            SuiteUiCmd::ToggleKeepAwake => {
                let out = if self.suite.overlays.caffeine.is_awake() {
                    self.suite.dispatch(&SuiteAction::Custom {
                        feature: FeatureId::F22KeepAwake,
                        command: "awake_off".into(),
                        payload: None,
                    })
                } else {
                    self.suite.dispatch(&SuiteAction::SetKeepAwake {
                        minutes: None,
                        presentation: false,
                    })
                };
                self.s.suite_ui.status_banner = Self::outcome_banner(&out);
            }
            SuiteUiCmd::TogglePresentation => {
                let out = if self.suite.overlays.caffeine.is_presentation_mode() {
                    self.suite.dispatch(&SuiteAction::Custom {
                        feature: FeatureId::F22KeepAwake,
                        command: "awake_off".into(),
                        payload: None,
                    })
                } else {
                    self.suite.dispatch(&SuiteAction::SetKeepAwake {
                        minutes: None,
                        presentation: true,
                    })
                };
                self.s.suite_ui.status_banner = Self::outcome_banner(&out);
            }
            SuiteUiCmd::ToggleGamingYield => {
                let yielding = self.suite.gaming_yield.should_yield_gpu();
                let out = self.suite.dispatch(&SuiteAction::SetGamingYieldOverride {
                    force_yield: if yielding { None } else { Some(true) },
                });
                self.s.suite_ui.status_banner = Self::outcome_banner(&out);
            }
            SuiteUiCmd::ToggleStreamerShield | SuiteUiCmd::TogglePanicBlur => {
                if !self.suite.config.is_enabled(FeatureId::F42StreamerShield) || self.s.demo {
                    return self.run_suite_feature(FeatureId::F42StreamerShield);
                }
                let key = if cmd == SuiteUiCmd::ToggleStreamerShield {
                    1
                } else {
                    2
                };
                self.s.suite_ui.status_banner =
                    actions::capture::run(self, FeatureId::F42StreamerShield, key, "")
                        .unwrap_or_else(|e| e);
            }
            SuiteUiCmd::ToggleTopBar => {
                let out = self.suite.dispatch(&SuiteAction::ToggleFeature {
                    feature: FeatureId::F47TopMenuBar,
                });
                self.s.suite_ui.status_banner = Self::outcome_banner(&out);
            }
            SuiteUiCmd::ToggleVisualizer => {
                let out = self.suite.dispatch(&SuiteAction::ToggleFeature {
                    feature: FeatureId::F48MediaVisualizer,
                });
                self.s.suite_ui.status_banner = Self::outcome_banner(&out);
            }
            SuiteUiCmd::ToggleAcoustics => {
                let out = self.suite.dispatch(&SuiteAction::ToggleFeature {
                    feature: FeatureId::F45GlintAcoustics,
                });
                self.s.suite_ui.status_banner = Self::outcome_banner(&out);
            }
            SuiteUiCmd::ToggleEyeCare => {
                let out = self.suite.dispatch(&SuiteAction::ToggleFeature {
                    feature: FeatureId::F49EyeCareGuard,
                });
                self.s.suite_ui.status_banner = Self::outcome_banner(&out);
            }
            SuiteUiCmd::TogglePrismPet => {
                let out = self.suite.dispatch(&SuiteAction::ToggleFeature {
                    feature: FeatureId::F50PrismCompanion,
                });
                self.s.suite_ui.status_banner = Self::outcome_banner(&out);
            }
            SuiteUiCmd::TriggerPrismCelebrate => {
                let out = self.suite.dispatch(&SuiteAction::TriggerPrismCelebration);
                self.s.suite_ui.status_banner = Self::outcome_banner(&out);
            }
            SuiteUiCmd::CopyPaletteAnswer => {
                if let Some(ans) = self.s.suite_ui.palette_answer.clone() {
                    let msg = if ans.badge == "QR" {
                        if !self.suite.config.is_enabled(FeatureId::F41QrTool) || self.s.demo {
                            return self.run_suite_feature(FeatureId::F41QrTool);
                        }
                        actions::capture::copy_qr(&ans.copy_text).unwrap_or_else(|e| e)
                    } else {
                        suite::palette::dev_hub::copy_text_to_clipboard(&ans.copy_text)
                            .map_or_else(|e| e, |_| "Copied to clipboard".into())
                    };
                    self.s.suite_ui.status_banner = msg.clone();
                    return self.note(&msg);
                }
                return Ok(());
            }
            SuiteUiCmd::ActivityToggleConsumers => {
                let show = !self.s.suite_ui.show_consumers;
                self.s.suite_ui.show_consumers = show;
                self.suite.widgets_v2.activity.set_panel_open(show);
                if show {
                    let _ = self.suite.widgets_v2.activity.poll_if_open(now_ms);
                }
                self.sync_suite_ui(false)?;
                if let Some(f) = &mut self.v.fly {
                    f.draw(&self.v.scene, &self.s)?;
                }
                return Ok(());
            }
            SuiteUiCmd::ActivityEcoProcess(pid) => {
                let already = self
                    .s
                    .suite_ui
                    .top_consumers
                    .iter()
                    .find(|r| r.pid == pid)
                    .is_some_and(|r| r.eco_mode);
                let out = self.suite.dispatch(&SuiteAction::SetProcessEcoMode {
                    pid,
                    enabled: !already,
                });
                self.s.suite_ui.status_banner = Self::outcome_banner(&out);
                let _ = self.suite.widgets_v2.activity.poll_if_open(now_ms);
                self.sync_suite_ui(false)?;
                if let Some(f) = &mut self.v.fly {
                    f.draw(&self.v.scene, &self.s)?;
                }
                return Ok(());
            }
        }

        self.sync_gaming_yield_backdrop();
        self.sync_suite_ui(matches!(self.s.mode, Mode::Suite(_)))?;
        if !self.hidden && !self.v.tucked {
            if self.v.panel.is_none() {
                self.v
                    .scene
                    .paint(&self.v.media, |c| ui::media(c, &self.s))?;
            }
            let layout = self.v.layout;
            self.v
                .scene
                .paint(&self.v.apps, |c| ui::running(c, &self.s, layout))?;
        }
        if matches!(self.s.mode, Mode::Suite(_)) {
            self.v.draw(&self.s)?;
        }
        Ok(())
    }

    fn handle_suite_hotkey(&mut self, spec: winkey::SuiteHotkeySpec) -> Result<()> {
        use suite::{
            ui_surface::{SuitePanelTab, SuiteUiCmd},
            CaptureKind,
        };
        if self.hidden || (spec.id != 112 && self.suite.gaming_yield.should_block_edge_wake()) {
            return Ok(());
        }
        if spec.id != 112 && !self.suite.config.is_enabled(spec.feature) {
            return Ok(());
        }
        self.close_expose(false);
        self.return_tray();
        self.follow(true)?;
        self.wake(true)?;
        match spec.id {
            101 => {
                if self.s.mode == Mode::Search {
                    self.mode(Mode::Bar)?;
                    self.restore_focus();
                } else {
                    self.s.query.clear();
                    self.s.results.clear();
                    self.s.suite_ui.palette_answer = None;
                    self.mode(Mode::Search)?;
                }
            }
            102 => self.handle_suite_cmd(SuiteUiCmd::OpenTab(SuitePanelTab::Clipboard))?,
            103 => self.handle_suite_cmd(SuiteUiCmd::AudioToggleMic)?,
            104 => self.handle_suite_cmd(SuiteUiCmd::StartCapture(CaptureKind::Region))?,
            105 | 106 => {
                self.s.suite_ui.status_banner =
                    actions::capture::run(self, spec.feature, 1, "").unwrap_or_else(|e| e);
                self.sync_suite_ui(matches!(self.s.mode, Mode::Suite(_)))?;
            }
            107 | 109 | 110 => self.run_suite_feature(spec.feature)?,
            108 => self.handle_suite_cmd(SuiteUiCmd::TogglePanicBlur)?,
            111 => self.handle_suite_cmd(SuiteUiCmd::OpenTab(SuitePanelTab::Material))?,
            112 => {
                if matches!(self.s.mode, Mode::Suite(_)) {
                    self.mode(Mode::Bar)?;
                    self.restore_focus();
                } else {
                    self.handle_suite_cmd(SuiteUiCmd::OpenTab(SuitePanelTab::Overview))?;
                }
            }
            _ => (),
        }
        Ok(())
    }

    fn seed_file_index(&mut self) {
        if self.s.demo
            || !self
                .suite
                .config
                .is_enabled(suite::FeatureId::F01CommandPalette)
        {
            self.file_index_rx = None;
            self.suite.palette.palette.file_index = suite::palette::mft_index::FileIndex::new();
            return;
        }
        let (idx_tx, idx_rx) = std::sync::mpsc::sync_channel(1);
        self.file_index_rx = Some(idx_rx);
        let wake_hwnd = self.v.hwnd.0 as usize;
        let _ = std::thread::Builder::new()
            .name("glint-file-index".into())
            .spawn(move || {
                let roots: Vec<std::path::PathBuf> =
                    suite::palette::mft_index::default_user_profile_roots()
                        .into_iter()
                        .filter(|p| {
                            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                                n.eq_ignore_ascii_case("Desktop")
                                    || n.eq_ignore_ascii_case("Documents")
                                    || n.eq_ignore_ascii_case("Downloads")
                            })
                        })
                        .collect();
                if !roots.is_empty() {
                    let (index, _stats) =
                        suite::palette::mft_index::scan_directories_parallel(&roots, 4, 8_000);
                    let _ = idx_tx.send(index);
                    let target = HWND(wake_hwnd as *mut core::ffi::c_void);
                    unsafe {
                        let _ = PostMessageW(
                            Some(target),
                            suite::bus::SUITE_WAKE_MSG,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            });
    }

    fn feature_changed(&mut self, id: suite::FeatureId) {
        use suite::FeatureId::*;
        if self.s.demo {
            return;
        }
        let on = self.suite.config.is_enabled(id);
        if id == F01CommandPalette {
            self.seed_file_index();
        }
        if id == F12PhoneBridge {
            self.s.quick.phone.set_enabled(on);
        }
        if id == F02ClipboardVault {
            self.clipboard_retry = None;
            self.v.cancel(CLIPBOARD_RETRY);
            let listen = on && self.suite.vaults.clipboard.enabled;
            unsafe {
                if self.clipboard_listening && !listen {
                    let _ = RemoveClipboardFormatListener(self.v.hwnd);
                    self.clipboard_listening = false;
                }
                if !self.clipboard_listening && listen {
                    self.last_clipboard_seq = GetClipboardSequenceNumber();
                    self.clipboard_listening = AddClipboardFormatListener(self.v.hwnd).is_ok();
                    if !self.clipboard_listening {
                        self.s.suite_ui.status_banner =
                            "Windows could not start clipboard monitoring".into();
                    }
                }
            }
            if let Some(issue) = self.suite.vaults.clipboard.persistence_error() {
                self.s.suite_ui.status_banner = issue.to_string();
            }
            if !listen {
                self.s.suite_ui.clipboard_cards.clear();
            }
        }
        if matches!(
            id,
            F01CommandPalette
                | F02ClipboardVault
                | F03AudioStudio
                | F05CaptureStudio
                | F08GlintPocket
                | F11MaterialStudio
                | F15EmojiPicker
                | F21PowerOverlay
                | F26ColorPickerRuler
                | F30WindowPinPip
                | F38HotkeyRemapper
                | F42StreamerShield
        ) {
            unsafe {
                winkey::unregister_suite_hotkeys(self.v.hwnd, &self.suite_hotkeys);
                self.suite_hotkeys =
                    winkey::register_enabled_suite_hotkeys(self.v.hwnd, &self.suite.config);
            }
        }
        actions::input::tick(self, suite::vaults::clipboard_vault::now_epoch_ms());
        if let Err(e) = self.suite.config.save() {
            self.s.suite_ui.status_banner = format!("Could not save preferences · {e}");
        }
    }

    fn on_clipboard_update(&mut self) -> Result<()> {
        if !self.clipboard_listening || !self.suite.vaults.clipboard.enabled {
            return Ok(());
        }

        if self.s.demo
            || !self
                .suite
                .config
                .is_enabled(suite::FeatureId::F02ClipboardVault)
        {
            return Ok(());
        }
        let seq = unsafe { GetClipboardSequenceNumber() };
        if seq == 0 || seq == self.last_clipboard_seq {
            return Ok(());
        }
        let cap = match suite::vaults::clipboard_vault::read_live_clipboard_snapshot(seq) {
            Ok(cap) => cap,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                let attempts = self
                    .clipboard_retry
                    .filter(|r| r.0 == seq)
                    .map_or(0, |r| r.1);
                if attempts < 6 {
                    self.clipboard_retry = Some((seq, attempts + 1));
                    self.v.timer(CLIPBOARD_RETRY, 16);
                }
                return Ok(());
            }
            Err(_) => return Ok(()),
        };
        self.last_clipboard_seq = seq;
        self.clipboard_retry = None;
        let Some(payload) = cap.payload else {
            return Ok(());
        };
        let now_ms = suite::vaults::clipboard_vault::now_epoch_ms();
        if matches!(
            self.suite
                .vaults
                .clipboard
                .ingest(payload, &cap.privacy, cap.source_app, now_ms),
            Ok(Some(_))
        ) {
            self.suite.bus.mark_dirty(suite::bus::DirtyFlags::CLIPBOARD);
            if matches!(
                self.s.mode,
                Mode::Suite(suite::ui_surface::SuitePanelTab::Clipboard)
            ) {
                self.sync_suite_ui(true)?;
                self.v.draw(&self.s)?;
            }
        }
        Ok(())
    }

    fn shutdown(&mut self) {
        actions::windows::suspend(self);
        self.suite.unbind_ui_hwnd();
        self.suite.stop_live_activity_pipe();
        if self.clipboard_listening {
            unsafe {
                let _ = RemoveClipboardFormatListener(self.v.hwnd);
            }
            self.clipboard_listening = false;
        }
        if !self.s.demo {
            let now_ms = suite::vaults::clipboard_vault::now_epoch_ms();
            self.suite.hardware.monitors.restore_night_shift(true);
            let _ = self.suite.overlays.caffeine.deactivate_manual(now_ms);
            self.suite.overlays.privacy_shield.set_manual_shield(false);
            let _ = self.suite.overlays.privacy_shield.sync_capture_exclusions();
            let _ = self.suite.vaults.clipboard.save_default();
            let _ = self.suite.config.save();
            let _ = theme_studio::save_active_theme(self.suite.theme_studio.active());
        }
    }
    pub(crate) fn sync_bt_badge(&mut self) -> Result<()> {
        let paused = self.hidden
            || self.v.tucked
            || (self.v.visible_pills & 16 == 0)
            || self.v.status.holding_panel();
        self.v.bt_badge.sync(
            &self.v.scene,
            self.s.quick.bluetooth_phase(),
            self.s.quick.bt_connected_pulse,
            paused,
        )
    }
    fn sync_foreground(&mut self) -> Result<()> {
        if self.s.demo || self.hidden || self.v.tucked || self.dock_drag.is_some() {
            return Ok(());
        }
        let fg = shell::foreground(self.v.hwnd, PREVIOUS.get());
        if self.s.sync_foreground(fg) {
            self.v
                .scene
                .paint(&self.v.apps, |c| ui::running(c, &self.s, self.v.layout))?;
        }
        Ok(())
    }
    pub(crate) fn close_expose(&mut self, restore_focus: bool) {
        if self.expose.take().is_some() {
            self.v.frames.waiting = false;
            if focus::active(&self.s) {
                let _ = self.v.focus_mask(focus::CENTER);
            }
            if !self.hidden
                && !self.v.tucked
                && self.v.arrival.is_none()
                && unsafe { IsWindowVisible(self.v.hwnd).as_bool() }
            {
                self.v.scene.backdrop(true, false);
            }
            if restore_focus && self.s.mode == Mode::Bar && self.v.fly.is_none() {
                self.restore_focus();
            }
        }
    }
    pub(crate) fn open_expose(&mut self) -> Result<()> {
        self.v.finish_arrival();
        self.cancel_dock_drag()?;
        self.mode(Mode::Bar)?;
        self.v.pop_down(false)?;
        self.sync_bt_badge()?;
        self.v.drop_peek();
        if !self.s.demo && self.s.refresh_windows() {
            self.v.dock(&self.s)?;
            self.repaint_widgets(1 << 22);
        }
        self.wake(true)?;
        if focus::active(&self.s) {
            self.v.focus_mask(focus::ALL)?;
        }
        self.focus();
        self.v.scene.park_backdrop();
        let reserve = self.v.screen.workspace_reserve(&self.v.layout);
        let ex = match unsafe {
            expose::Expose::open(
                &self.v.scene,
                self.v.hwnd,
                &mut self.v.frames,
                &self.s,
                self.v.screen.bounds,
                self.v.screen.dpi,
                reserve,
            )
        } {
            Ok(ex) => ex,
            Err(e) => {
                if focus::active(&self.s) {
                    let _ = self.v.focus_mask(focus::CENTER);
                }
                if !self.hidden && !self.v.tucked && self.v.arrival.is_none() {
                    self.v.scene.backdrop(true, false);
                }
                return Err(e);
            }
        };
        self.expose = Some(ex);
        Ok(())
    }
    pub(crate) fn toggle_expose(&mut self) -> Result<()> {
        if self.expose.is_some() {
            self.close_expose(true);
            return Ok(());
        }
        self.open_expose()
    }
    fn apply_expose_outcome(&mut self, outcome: expose::Outcome) -> Result<()> {
        match outcome {
            expose::Outcome::Keep => (),
            expose::Outcome::Dismiss => self.close_expose(true),
            expose::Outcome::Activate(target) => {
                self.close_expose(false);
                if !self.s.demo {
                    shell::activate(target);
                }
            }
            expose::Outcome::CloseWindow(target) => {
                if !self.s.demo {
                    unsafe {
                        let _ = PostMessageW(Some(target), WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                    self.v.timer(WINDOWS_CHANGED, 110);
                }
            }
            expose::Outcome::SwitchDesktop(delta) => {
                self.close_expose(false);
                if !self.s.demo {
                    expose::switch_virtual_desktop(delta);
                    self.v.timer(WINDOWS_CHANGED, 220);
                }
            }
            expose::Outcome::NewDesktop => {
                self.close_expose(false);
                if !self.s.demo {
                    expose::create_virtual_desktop();
                    self.v.timer(WINDOWS_CHANGED, 220);
                }
            }
        }
        Ok(())
    }
    fn expose_event(&mut self, msg: &MSG) -> Result<()> {
        let Some(ex) = &mut self.expose else {
            return Ok(());
        };
        let outcome =
            ex.handle_mouse(&self.v.scene, self.v.hwnd, &mut self.v.frames, &self.s, msg)?;
        self.apply_expose_outcome(outcome)
    }
    fn mode(&mut self, m: Mode) -> Result<()> {
        if !matches!(m, Mode::Suite(suite::ui_surface::SuitePanelTab::Overview)) {
            self.s.suite_ui.detail = None;
        }
        if !self.s.demo && m != self.s.mode && (m == Mode::Bar || self.s.mode == Mode::Bar) {
            actions::devices::cue(self, if m == Mode::Bar { "close" } else { "open" });
        }
        if m != Mode::Bar {
            self.close_expose(false);
        }
        self.cancel_dock_drag()?;
        self.end_drag();
        self.surrogate = None;
        self.keyboard_tile = None;
        self.close_activity_consumers();
        self.v.pop_down(false)?;
        self.sync_bt_badge()?;
        // Launcher opens from retained content. Enumerating other processes
        // or extracting icons here would block first paint.
        if m != Mode::Search {
            self.s.query.clear();
            self.s.selected = 0;
            self.s.suite_ui.palette_answer = None;
            self.s.suite_ui.palette_files.clear();
        }
        if !matches!(m, Mode::Suite(suite::ui_surface::SuitePanelTab::Audio)) {
            self.suite.hardware.audio.set_panel_open(false);
        }
        if let Mode::Suite(tab) = m {
            self.s.suite_ui.tab = tab;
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
        if m != Mode::Day {
            self.s.entry.focused = false;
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
            self.s.suite_ui.palette_answer = None;
            self.s.suite_ui.palette_files.clear();
            return self.mode(Mode::Home);
        }
        self.s.search();
        let metrics = self.v.screen.responsive_metrics();
        let snap = self.suite.palette_query(&self.s.query, metrics);
        self.s.suite_ui.palette_answer =
            snap.snapshot
                .answer_card
                .as_ref()
                .map(|a| suite::ui_surface::PaletteAnswerUi {
                    badge: a.badge.clone(),
                    primary: a.primary.clone(),
                    secondary: a.secondary.clone(),
                    copy_text: a.copy_text.clone(),
                });
        // Merge Glint 1.0 Command Palette Answer Card, indexed files (#1), and 50-feature commands cleanly.
        self.s.suite_ui.palette_files.clear();
        let mut merged = Vec::with_capacity(10);
        if self.s.suite_ui.palette_answer.is_some() {
            merged.push(Target::SuiteAnswer);
        }
        let mut suite_hits = Vec::new();
        for res in &snap.snapshot.results {
            if let suite::palette::command_palette::PalettePrimaryAction::OpenFile { path } =
                &res.primary_action
            {
                if self.s.suite_ui.palette_files.len() < 4 {
                    self.s.suite_ui.palette_files.push((
                        res.title.clone(),
                        res.subtitle.clone(),
                        path.clone(),
                    ));
                }
            } else if let Some(slug) = res.id.strip_prefix("cmd:") {
                if let Some(fid) = suite::FeatureId::from_slug(slug) {
                    if !suite_hits.contains(&fid) && suite_hits.len() < 4 {
                        suite_hits.push(fid);
                    }
                }
            }
        }
        for &t in &self.s.results {
            if matches!(t, Target::Web) {
                continue;
            }
            if merged.len() < 5 {
                merged.push(t);
            }
        }
        for idx in 0..self.s.suite_ui.palette_files.len() {
            if merged.len() < 9 {
                merged.push(Target::SuiteFile(idx));
            }
        }
        for fid in suite_hits {
            if merged.len() < 9 {
                merged.push(Target::SuiteFeature(fid));
            }
        }
        for &t in &self.s.results {
            if matches!(t, Target::Web) {
                continue;
            }
            if merged.len() < 9 && !merged.contains(&t) {
                merged.push(t);
            }
        }
        merged.push(Target::Web);
        self.s.results = merged;
        self.s.selected = 0;
        self.mode(Mode::Search)
    }
    fn launch(&mut self, path: &str) -> Result<()> {
        if path == "glint:suite" {
            return self.handle_suite_cmd(suite::ui_surface::SuiteUiCmd::OpenTab(
                suite::ui_surface::SuitePanelTab::Overview,
            ));
        }
        if path == "glint:material" {
            return self.handle_suite_cmd(suite::ui_surface::SuiteUiCmd::OpenTab(
                suite::ui_surface::SuitePanelTab::Material,
            ));
        }
        if path == "glint:tasks" {
            if self.s.mode == Mode::Search {
                self.mode(Mode::Bar)?;
            }
            return self.act(Action::Expose);
        }
        if let Some(tool) = Tool::route(path) {
            if self.s.mode == Mode::Search {
                self.mode(Mode::Bar)?;
            }
            return self.act(Action::Desktop(tool));
        }
        if let Some(page) = QuickPage::route(path) {
            if self.s.mode == Mode::Search {
                self.mode(Mode::Bar)?;
            }
            return self.quick_page(page, self.v.layout.quick());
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
        self.close_expose(false);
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
        actions::productivity::today_changed(self);
        self.repaint_widgets((1 << 8) | (1 << 11));
        if !self.s.demo && !shell::save("today.txt", &self.s.tasks) {
            return self.note("Changes couldn’t be saved");
        }
        self.v.draw(&self.s)
    }
    fn focus(&self) {
        unsafe {
            let h = self.v.hwnd;
            if GetForegroundWindow() != h {
                remember_previous(GetForegroundWindow());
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
        // The pointer may already be on an app when Escape closes a menu.
        // Let its next move arm a preview even within that same slot.
        self.v.lift(None)?;
        self.s.hot = Action::None;
        if self
            .v
            .fly
            .as_ref()
            .is_some_and(|f| f.owner == Owner::Activity)
        {
            self.suite.widgets_v2.activity.set_panel_open(false);
            self.s.suite_ui.show_consumers = false;
        }
        self.v.pop_down(animated)?;
        self.sync_bt_badge()?;
        if self.s.mode == Mode::Bar {
            self.restore_focus();
        } else if matches!(self.s.mode, Mode::Day | Mode::Search) {
            self.v.draw(&self.s)?;
        }
        Ok(())
    }
    fn fly(&mut self, owner: Owner, anchor: Box2) -> Result<()> {
        self.close_expose(false);
        self.focus();
        self.s.hot = Action::None;
        if self.s.mode == Mode::Day && self.s.entry.focused {
            self.s.entry.focused = false;
            self.v.draw_entry(&self.s)?;
        }
        self.v.select_workspace(Action::None)?;
        if let Some(day) = &mut self.v.day_hover {
            day.select(&self.v.scene, &self.v.hits, Action::None)?;
        }
        if self.v.panel_hover.take().is_some() {
            self.v.last_panel_magnet = None;
            self.v.draw(&self.s)?;
        }
        self.v.open_fly(&self.s, owner, anchor)?;
        self.sync_bt_badge()?;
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
            Action::Control(_) if self.v.layout.date.has(x, y) => Owner::Date,
            Action::Control(_) | Action::Desktop(Tool::Board) => Owner::Tray,
            Action::Desktop(Tool::TaskView) | Action::Show(Mode::Workspace) | Action::Expose => {
                Owner::Desktop
            }
            Action::Desktop(Tool::Month) => Owner::Date,
            Action::Activity => Owner::Performance,
            Action::Desk => Owner::Desktop,
            Action::Show(_) if self.v.layout.date.has(x, y) => Owner::Date,
            Action::Show(_) | Action::HideNotice
                if self.v.panel.is_none() && self.v.layout.media.has(x, y) =>
            {
                Owner::Media
            }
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
        if matches!(action, Action::WidgetTab(_) | Action::Widget(_)) {
            return self.act(action);
        }
        if let Action::Date(change) = action {
            return self.calendar_change(change);
        }
        if let Action::Desktop(tool) = action {
            return self.desktop_tool(tool, origin);
        }
        if let Action::Control(cmd) = action {
            return self.control(cmd, origin);
        }
        if action == Action::Dismiss {
            return self.clear_fly(true);
        }
        if action == Action::Activity {
            return self.fly(Owner::Activity, origin);
        }
        if matches!(
            action,
            Action::Motion
                | Action::WinKey
                | Action::Suite(
                    suite::ui_surface::SuiteUiCmd::ActivityToggleConsumers
                        | suite::ui_surface::SuiteUiCmd::ActivityEcoProcess(_)
                )
        ) && f.owner == Owner::Activity
        {
            self.s.hot = Action::None;
            self.act(action)?;
            if let Some(p) = &mut self.v.fly {
                p.draw(&self.v.scene, &self.s)?;
            }
            return Ok(());
        }
        self.s.hot = Action::None;
        self.v
            .pop_down(!matches!(action, Action::Show(_) | Action::Expose))?;
        self.sync_bt_badge()?;
        self.act(action)?;
        if matches!(
            action,
            Action::Pin(_)
                | Action::UndoDock
                | Action::DefaultDock
                | Action::WindowsBar
                | Action::AutoHide
                | Action::ToggleNotices
                | Action::Motion
                | Action::WinKey
                | Action::Media(_)
                | Action::Focus(_)
                | Action::Lift
        ) && self.s.mode == Mode::Bar
        {
            self.restore_focus();
        }
        Ok(())
    }
    fn click(&mut self, x: f32, y: f32) -> Result<()> {
        self.keyboard_tile = None;
        // Resolve against the dock the user actually clicked, before the
        // surrounding controls spring back to their compact positions.
        let action = self.v.hit(x, y);
        let mut anchor = self.v.anchor(x, y);
        if let Some(p) = self.v.fly.as_ref() {
            if p.layer.bounds.has(x, y) {
                return self.choose_fly(p.hit(x, y));
            }
            if !matches!(
                action,
                Action::Control(Quick::Page(_)) | Action::Desktop(Tool::Board | Tool::Month)
            ) || !self.v.shares_fly_pill(anchor)
            {
                self.v.pop_down(true)?;
                self.sync_bt_badge()?;
                let l = self.v.layout;
                anchor = match action {
                    Action::Control(Quick::Page(QuickPage::Power)) => l.battery(),
                    Action::Control(Quick::Page(QuickPage::Main)) => l.quick(),
                    Action::Desktop(Tool::Month) => l.clock(),
                    Action::Desktop(Tool::Board) => l.tools(),
                    Action::Activity => l.cpu,
                    _ => anchor,
                };
            }
            self.s.hot = Action::None;
            if self.v.layout.main.has(x, y) && self.s.mode != Mode::Bar {
                return Ok(());
            }
        }
        if self.s.mode == Mode::Day {
            if action == Action::Entry {
                if let Some(day) = &self.v.day_hover {
                    let index = day.field.at(x - self.v.layout.main.x);
                    self.s
                        .entry
                        .seek(index, unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 });
                }
            } else if self.s.entry.focused && action != Action::FocusEntry {
                self.s.entry.focused = false;
                self.v.draw_entry(&self.s)?;
            }
        }
        if let Action::Dock(i) = action {
            if i > 0 && unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 } {
                return self.another(i);
            }
        }
        if let Action::Desktop(tool) = action {
            return self.desktop_tool(tool, anchor);
        }
        if let Action::Control(cmd) = action {
            return self.control(cmd, anchor);
        }
        if action == Action::Activity {
            return self.fly(Owner::Activity, anchor);
        }
        self.act(action)
    }
    fn another(&mut self, slot: usize) -> Result<()> {
        let Some(group) = self.s.group(slot) else {
            return Ok(());
        };
        if let Some(i) = group.catalog() {
            return self.act(Action::Run(Target::App(i)));
        }
        // A live-only group has no registered launch command.
        self.act(Action::Dock(slot))
    }
    fn change_dock(&mut self, action: Action) -> Result<()> {
        if self.s.ordered.is_empty() {
            return Ok(());
        }
        match action {
            Action::Pin(i) => {
                self.s.pin(i);
                if !self.s.demo {
                    actions::devices::cue(self, "pin");
                }
            }
            Action::DefaultDock => self.s.reset_dock(),
            Action::UndoDock => self.s.undo_dock(),
            _ => return Ok(()),
        }
        self.s.ensure_icons();
        self.s.hot = Action::None;
        self.v.dock(&self.s)?;
        self.v.reset_grids(&self.s)?;
        self.v.draw(&self.s)
    }
    fn finish_welcome(&mut self) -> Result<()> {
        self.v.finish_arrival();
        if self.s.welcome {
            self.v.cancel(WELCOME);
            self.s.welcome = false;
            self.edge.reset();
            self.v
                .scene
                .paint(&self.v.media, |c| ui::media(c, &self.s))?;
        }
        Ok(())
    }

    fn rerun_setup(&mut self) -> Result<()> {
        if self.s.demo {
            return Ok(());
        }
        self.close_expose(false);
        if focus::active(&self.s) {
            self.s.focus(focus::SESSION);
            self.session_change()?;
            self.sync_bt_badge()?;
            self.v.cancel(CLOCK);
        }
        self.v.cancel(ARRIVED);
        self.v.finish_arrival();
        self.return_tray();
        self.mode(Mode::Bar)?;
        self.v.pop_down(false)?;
        self.sync_bt_badge()?;
        self.v.drop_peek();
        self.suspend_notice()?;
        self.v.cancel(EDGE);
        self.v.cancel(POLL);
        self.router.take();
        winkey::ENABLED.store(false, std::sync::atomic::Ordering::Relaxed);
        if let Some(c) = &self.listener {
            c.switch(false);
        }
        let hwnd = self.v.hwnd;
        self.hidden = true;
        actions::windows::suspend(self);
        self.v.pause_marquee();
        self.sync_bt_badge()?;
        shell::HIDDEN.store(true, std::sync::atomic::Ordering::Relaxed);
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        self.widgets.show(false);
        self.v.scene.backdrop(false, false);
        let outcome = setup::show();
        self.s.name = setup::display_name();
        self.s.auto_hide = !shell::load("autohide.txt").iter().any(|s| s == "pinned");
        self.s.alerts = shell::load("notifications.txt").iter().any(|s| s == "on");
        if !self.s.alerts {
            self.pending.retain(|n| n.id.is_none());
        }
        let wants_win = !shell::load("native-start.txt")
            .iter()
            .any(|v| v == "native");
        if !self.s.demo {
            self.router = winkey::Router::install(hwnd);
        }
        winkey::ENABLED.store(
            wants_win && self.router.is_some(),
            std::sync::atomic::Ordering::Relaxed,
        );
        if let Some(c) = &self.listener {
            c.switch(self.s.alerts);
        }
        self.s.welcome = outcome.saved;
        self.refresh_displays()?;
        self.wake(true)?;
        self.v.scene.backdrop(false, false);
        self.v.reset_grids(&self.s)?;
        self.v.draw(&self.s)?;
        self.v
            .scene
            .paint(&self.v.media, |c| ui::media(c, &self.s))?;
        self.hidden = false;
        self.sync_bt_badge()?;
        shell::HIDDEN.store(false, std::sync::atomic::Ordering::Relaxed);
        self.widgets.show(true);
        self.arrange_icons();
        self.repaint_widgets(u32::MAX);
        self.updates()?;
        self.device_updates()?;
        self.phone_update()?;
        self.reveal_dock(outcome)
    }
    fn complete_setup(&mut self, outcome: setup::Outcome) {
        if self.s.welcome {
            self.v.timer(WELCOME, WELCOME_MS);
        }
        if outcome.prompt {
            if let Some(listener) = &self.listener {
                if listener.request().is_err() {
                    self.s.access = notifications::Access::Blocked;
                }
            }
        }
    }
    fn act(&mut self, a: Action) -> Result<()> {
        match a {
            Action::None => (),
            Action::Suite(cmd) => return self.handle_suite_cmd(cmd),
            Action::WidgetTab(tab) => return self.widget_tab(tab),
            Action::Widget(id) => return self.toggle_widget(id),
            Action::Setup => return self.rerun_setup(),
            Action::AutoUpdate => {
                if let Some(enabled) = self.s.auto_update {
                    if shell::save("updates.txt", &[if enabled { "off" } else { "on" }.into()]) {
                        self.s.auto_update = Some(!enabled);
                        self.updater.reset();
                    } else {
                        return self.note("Couldn’t save your update preference.");
                    }
                }
            }
            Action::ToggleNotices => return self.toggle_notices(),
            Action::HideNotice => {
                self.dismiss_notice()?;
                self.v.dock_hover[2].clear()?;
                self.v.media.clear_glow(&self.v.scene)?;
                if self.s.mode == Mode::Bar {
                    self.restore_focus();
                }
            }
            Action::ClearAllNotices => {
                self.clear_all_notices()?;
                self.v.dock_hover[2].clear()?;
                self.v.media.clear_glow(&self.v.scene)?;
                if self.s.mode == Mode::Bar {
                    self.restore_focus();
                }
            }
            Action::Control(cmd) => return self.control(cmd, self.v.layout.quick()),
            Action::Date(change) => return self.calendar_change(change),
            Action::Desktop(tool) => {
                let origin = match tool {
                    Tool::Month if self.v.layout.date.w > 120. => self.v.layout.clock(),
                    _ => self.v.layout.tools(),
                };
                return self.desktop_tool(tool, origin);
            }
            Action::Back => return self.key(27),
            Action::Show(Mode::Workspace) if self.s.mode == Mode::Workspace => {
                self.mode(Mode::Bar)?;
                self.restore_focus();
            }
            Action::Show(Mode::Workspace) => return self.act(Action::Workspace),
            Action::Show(m) => {
                self.mode(m)?;
                if m == Mode::Bar {
                    self.restore_focus();
                }
            }
            Action::Dismiss => return self.clear_fly(true),
            Action::WinKey => {
                if self.s.key_available {
                    if self.router.is_none() {
                        self.router = winkey::Router::install(self.v.hwnd);
                        if self.router.is_none() {
                            return self.note("Windows key unavailable. Use Ctrl + Alt + Space.");
                        }
                    }
                    let enabled = !winkey::ENABLED.load(std::sync::atomic::Ordering::Relaxed);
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
            Action::UndoDock | Action::DefaultDock | Action::Pin(_) => return self.change_dock(a),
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
                self.sync_bt_badge()?;
                if self.s.motion {
                    self.v.resume_marquee();
                } else {
                    self.v.pause_marquee();
                }
                self.v.draw(&self.s)?;
            }
            Action::Run(t) => {
                let path = match t {
                    Target::App(i) => {
                        let Some(app) = self.s.apps.get(i) else {
                            return Ok(());
                        };
                        app.path.clone()
                    }
                    Target::Setting(i) => SETTINGS[i].1.into(),
                    Target::File(i) => {
                        let Some(item) = self.s.files.get(i) else {
                            return Ok(());
                        };
                        item.path.clone()
                    }
                    Target::Web => web(&self.s.query),
                    Target::SuiteAnswer => {
                        return self
                            .handle_suite_cmd(suite::ui_surface::SuiteUiCmd::CopyPaletteAnswer);
                    }
                    Target::SuiteFeature(fid) => {
                        return self.run_suite_feature(fid);
                    }
                    Target::SuiteFile(i) => {
                        let Some((_, _, path)) = self.s.suite_ui.palette_files.get(i) else {
                            return Ok(());
                        };
                        path.clone()
                    }
                    Target::Window(i) => {
                        let Some(h) = self.s.wins.get(i).filter(|w| w.alive()).map(|w| w.hwnd)
                        else {
                            if self.s.mode == Mode::Workspace {
                                self.act(Action::Workspace)?;
                            }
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
                self.close_expose(false);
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
                self.close_expose(false);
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
                    if let Some(path) = group
                        .catalog()
                        .and_then(|idx| self.s.apps.get(idx))
                        .map(|a| a.path.clone())
                    {
                        return self.launch(&path);
                    }
                    return self.update_dock();
                }
                let direct = self.s.mode == Mode::Bar
                    && self
                        .v
                        .scene
                        .contact
                        .get()
                        .is_some_and(|(x, y)| self.v.dock_slot(x, y) == Some(i));
                if handles.len() > 1
                    && self.v.peek.as_ref().is_some_and(|p| {
                        p.slot == i && p.wins.iter().map(|w| w.hwnd).eq(handles.iter().copied())
                    })
                {
                    self.v.cancel(DISMISS);
                    self.v.cancel_preview();
                    return self.v.lift(Some(i));
                }
                self.mode(Mode::Bar)?;
                if handles.len() == 1
                    && direct
                    && !self.s.demo
                    && shell::minimize_active(self.v.hwnd, PREVIOUS.get(), handles[0])
                {
                    return Ok(());
                }
                if handles.len() > 1 {
                    self.v.lift(Some(i))?;
                    self.v.preview(&self.s, i)?;
                } else {
                    shell::activate(handles[0]);
                }
            }
            Action::PreviewPage(d) => {
                if let Some(p) = &self.v.peek {
                    let pages = p.wins.len().div_ceil(5).max(1) as i32;
                    let page = (p.page as i32 + d).rem_euclid(pages) as usize;
                    self.s.hot = Action::None;
                    self.v.preview_page(&self.s, p.slot, page)?;
                }
            }
            Action::CloseTask(i) => {
                if !self.s.demo {
                    if let Some(w) = self.s.wins.get(i).filter(|w| w.alive()) {
                        unsafe {
                            let _ = PostMessageW(Some(w.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                        }
                    }
                    self.v.timer(WINDOWS_CHANGED, 220);
                }
                self.restore_focus();
            }
            Action::Preview(i) | Action::CloseWin(i) => {
                if let Some(p) = &self.v.peek {
                    let Some(w) = p.wins.get(i).filter(|w| w.alive()) else {
                        self.v.drop_peek();
                        return self.update_dock();
                    };
                    let h = w.hwnd;
                    if matches!(a, Action::CloseWin(_)) {
                        if !self.s.demo {
                            unsafe {
                                let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
                            }
                            // Leave the page intact until the window is really
                            // gone. A save prompt can cancel the close.
                            self.v.timer(WINDOWS_CHANGED, 100);
                        }
                    } else {
                        self.v.drop_peek();
                        self.v.lift(None)?;
                        shell::activate(h);
                    }
                }
            }

            Action::Expose => {
                if unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 } {
                    return self.desktop_tool(Tool::TaskView, self.v.layout.desk);
                }
                return self.toggle_expose();
            }
            Action::Workspace if self.s.mode == Mode::Workspace => {
                self.s.hot = Action::None;
                self.v.panel_hover = None;
                self.v.last_panel_magnet = None;
                self.keyboard_tile = None;
                self.s.note.clear();
                if self.s.refresh_windows() {
                    self.reconcile_windows()?;
                }
                self.s.page = self
                    .s
                    .page
                    .clamp(0, workspace::pages(self.s.wins.len()) - 1);
                return self.v.draw(&self.s);
            }
            Action::Workspace => {
                if self.s.refresh_windows() {
                    self.reconcile_windows()?;
                }
                return self.mode(Mode::Workspace);
            }
            Action::Page(step) if self.s.mode == Mode::Workspace => {
                let count = workspace::pages(self.s.wins.len());
                if count == 1 {
                    return Ok(());
                }
                self.s.page = (self.s.page + step).rem_euclid(count);
                self.s.hot = Action::None;
                self.v.panel_hover = None;
                self.v.last_panel_magnet = None;
                self.keyboard_tile = None;
                self.s.note.clear();
                return self.v.draw(&self.s);
            }
            Action::Page(step) if self.s.mode == Mode::Day => {
                let pages = self.s.tasks.len().div_ceil(3).max(1) as i32;
                self.s.page = (self.s.task_page() as i32 + step).rem_euclid(pages);
                self.s.hot = Action::None;
                self.v.panel_hover = None;
                self.v.last_panel_magnet = None;
                self.v.draw(&self.s)?;
            }
            Action::Page(step) => {
                let count = self.s.apps.len().div_ceil(36).max(1) as i32;
                self.s.page = (self.s.page + step).rem_euclid(count);
                self.s.hot = Action::None;
                self.s.ensure_icons();
                self.v.regrid(&self.s, true)?;
                self.v.draw(&self.s)?;
            }
            Action::Entry | Action::FocusEntry => {
                if self.s.mode == Mode::Day {
                    let had_note = !self.s.note.is_empty();
                    self.s.note.clear();
                    if a == Action::FocusEntry {
                        self.s.entry.seek(u32::MAX, false);
                    }
                    self.s.entry.focused = true;
                    self.focus();
                    if had_note {
                        self.v.draw(&self.s)?;
                    } else {
                        self.v.draw_entry(&self.s)?;
                    }
                }
            }
            Action::Done(i) => {
                if i < self.s.tasks.len() {
                    self.s.tasks.remove(i);
                    self.s.hot = Action::None;
                    self.v.panel_hover = None;
                    self.v.last_panel_magnet = None;
                    self.s.page = self.s.task_page() as i32;
                    self.tasks()?;
                }
            }
            Action::Soundscape => {
                if focus::active(&self.s) {
                    self.s.soundscape = self.s.soundscape.next();
                    self.focus_audio();
                    self.v
                        .scene
                        .paint(&self.v.media, |c| ui::media(c, &self.s))?;
                }
            }
            Action::Focus(n) => {
                let active = focus::active(&self.s);
                self.s.focus(n);
                self.repaint_widgets((1 << 9) | (1 << 10));
                if active != focus::active(&self.s) {
                    self.session_change()?;
                    self.sync_bt_badge()?;
                }
                if self.s.timer.is_some() {
                    self.v.timer(CLOCK, 1000);
                } else {
                    self.v.cancel(CLOCK);
                }
                self.v
                    .scene
                    .paint(&self.v.media, |c| ui::media(c, &self.s))?;
                self.v.draw(&self.s)?;
            }
            Action::Media(n) => {
                if !self.s.demo {
                    shell::control(n, &self.s.song);
                } else if n == 0 && !self.s.song.title.is_empty() {
                    self.s.song.playing = !self.s.song.playing;
                    self.repaint_widgets(1 << 12);
                    self.v
                        .scene
                        .paint(&self.v.media, |c| ui::media(c, &self.s))?;
                    self.v.draw(&self.s)?;
                }
            }
            Action::Hide => {
                self.close_expose(false);
                self.close_activity_consumers();
                self.s.quick.phone.stop();
                self.s.welcome = false;
                self.notice_peek_until = None;
                self.notice_touched = false;
                self.suspend_notice()?;
                self.v.pause_marquee();
                self.v.finish_arrival();
                self.mode(Mode::Bar)?;
                self.v.scene.backdrop(false, false);
                self.hidden = true;
                actions::windows::suspend(self);
                self.sync_bt_badge()?;
                self.widgets.show(false);
                self.arrange_icons();
                self.focus_audio();
                self.taskbar.sync(self.v.hwnd, false);
                shell::HIDDEN.store(true, std::sync::atomic::Ordering::Relaxed);
                if let Some(c) = &self.listener {
                    c.switch(false);
                }
                for id in [
                    POLL,
                    EDGE,
                    CLOCK,
                    WELCOME,
                    ARRIVED,
                    DEMO_ALERT,
                    TRIM,
                    SETTLED,
                    END_FLY,
                    WINDOWS_CHANGED,
                    banner::PENDING,
                    banner::EXPIRE,
                    banner::CLEAR,
                ] {
                    self.v.cancel(id);
                }
                unsafe {
                    let _ = ShowWindow(self.v.hwnd, SW_HIDE);
                }
            }
        }
        Ok(())
    }
    fn drag_selection(&mut self, x: f32) -> Result<()> {
        if self.s.mode == Mode::Day && self.v.fly.is_none() {
            if let Some(day) = &self.v.day_hover {
                let a = field_rect();
                let local = x - self.v.layout.main.x;
                let index = if local <= a.x {
                    0
                } else if local >= a.x + a.w {
                    u32::MAX
                } else {
                    day.field.at(local)
                };
                self.s.entry.seek(index, true);
                self.v.draw_entry(&self.s)?;
            }
        }
        Ok(())
    }
    fn mouse(&mut self, x: f32, y: f32) -> Result<()> {
        self.keyboard_tile = None;
        if self.notice_peek_until.is_some() && x >= 0. && y >= 0. {
            self.notice_touched = true;
        }
        self.v.highlight_dock(x, y)?;

        if let Some(f) = &self.v.fly {
            let inside = f.layer.bounds.has(x, y);
            let local = (x - f.layer.bounds.x, y - f.layer.bounds.y);
            let slot = if inside { None } else { self.v.dock_slot(x, y) };
            self.v.lift(slot)?;
            self.s.hot = Action::None;
            let f = self.v.fly.as_mut().unwrap();
            return f.track(&self.v.scene, local, &self.s);
        }
        let a = self.v.hit(x, y);
        let over = self
            .v
            .peek
            .as_ref()
            .is_some_and(|p| p.footprint().has(x, y));
        if let Action::Dock(i) = a {
            self.v.cancel(DISMISS);
            if self.v.hover != Some(i) {
                self.v.lift(Some(i))?;
                if i == 0 || self.s.mode != Mode::Bar || self.expose.is_some() {
                    self.v.drop_peek();
                } else if self.v.peek.as_ref().is_some_and(|p| p.slot == i) {
                    self.v.cancel_preview();
                } else {
                    let delay = preview_delay(self.v.peek.as_ref().map(|p| p.presented.elapsed()));
                    self.v.request_preview(delay);
                }
            }
        } else if over {
            self.v.cancel(DISMISS);
            self.v.cancel_preview();
            self.v.lift(self.v.peek.as_ref().map(|p| p.slot))?;
        } else {
            self.v.cancel_preview();
            if self.v.peek.is_some() && self.v.hover.is_some() {
                self.v.timer(DISMISS, 113);
            }
            self.v.lift(None)?;
        }
        let prev = self.s.hot;
        if prev == a {
            return self.v.track_panel_hover(&self.s, x, y, a);
        }
        self.s.hot = a;
        if a == Action::Show(Mode::All) {
            // Aiming for All apps starts decoding without delaying the Win key.
            self.s.prefetch_library();
        }
        if self.v.peek.is_some()
            && (over
                || matches!(
                    a,
                    Action::Preview(_) | Action::CloseWin(_) | Action::PreviewPage(_)
                )
                || matches!(
                    prev,
                    Action::Preview(_) | Action::CloseWin(_) | Action::PreviewPage(_)
                ))
        {
            self.v.paint_preview(&self.s)?;
        }
        let prev_selected = self.s.selected;
        if let Action::Run(t) = a {
            if self.s.mode == Mode::Search && x < self.v.layout.main.x + 394. {
                if let Some(idx) = self.s.results.iter().position(|v| *v == t) {
                    self.s.selected = idx;
                }
            }
        }
        if let Some(day) = &mut self.v.day_hover {
            day.select(&self.v.scene, &self.v.hits, a)?;
            return self.v.track_panel_hover(&self.s, x, y, a);
        }
        if self.s.mode == Mode::Workspace {
            self.v.select_workspace(a)?;
            return self.v.track_panel_hover(&self.s, x, y, a);
        }
        if matches!(self.s.mode, Mode::Suite(_)) {
            return self.v.track_panel_hover(&self.s, x, y, a);
        }
        if self.s.mode == Mode::Search
            && self.s.selected == prev_selected
            && !matches!(
                prev,
                Action::Back | Action::Run(_) | Action::Pin(_) | Action::Open(_)
            )
            && !matches!(
                a,
                Action::Back | Action::Run(_) | Action::Pin(_) | Action::Open(_)
            )
        {
            return Ok(());
        }
        self.v.draw(&self.s)
    }
    fn key(&mut self, key: u16) -> Result<()> {
        if self.v.fly.is_none() && self.s.suite_ui.detail.is_some() {
            return self.detail_key(key);
        }
        if self.in_widgets() && matches!(key, 33 | 34 | 37 | 39) {
            return self.move_widgets(matches!(key, 34 | 39));
        }
        if self.v.fly.is_none() && self.s.mode == Mode::Workspace {
            match key {
                8 => return self.mode(Mode::Day),
                27 => {
                    self.mode(Mode::Bar)?;
                    self.restore_focus();
                    return Ok(());
                }
                33 | 34 | 37 | 39 => {
                    return self.act(Action::Page(if matches!(key, 33 | 37) { -1 } else { 1 }))
                }
                38 | 40 => {
                    let entries: Vec<_> = self
                        .v
                        .hits
                        .iter()
                        .copied()
                        .filter(|(_, a)| matches!(a, Action::Run(Target::Window(_))))
                        .collect();
                    if !entries.is_empty() {
                        let len = entries.len();
                        let current = entries.iter().position(|h| h.1 == self.s.hot);
                        let i = if key == 38 {
                            (current.unwrap_or(0) + len - 1) % len
                        } else {
                            current.map_or(0, |n| (n + 1) % len)
                        };
                        self.s.hot = entries[i].1;
                        self.keyboard_tile = Some(entries[i].0);
                        if self.v.panel_hover.take().is_some() {
                            self.v.last_panel_magnet = None;
                            self.v.draw(&self.s)?;
                        }
                        return self.v.select_workspace(self.s.hot);
                    }
                }
                _ => (),
            }
        }
        if self.v.fly.is_none()
            && matches!(
                self.s.mode,
                Mode::Home | Mode::All | Mode::Day | Mode::Workspace
            )
        {
            if key == VK_TAB.0 && !self.v.hits.is_empty() {
                let n = self.v.hits.len();
                let backwards = unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 };
                let prev = self
                    .keyboard_tile
                    .and_then(|a| self.v.hits.iter().position(|h| h.0 == a));
                let i = match (prev, backwards) {
                    (Some(i), true) => (i + n - 1) % n,
                    (Some(i), false) => (i + 1) % n,
                    (None, true) => n - 1,
                    (None, false) => self
                        .v
                        .hits
                        .iter()
                        .position(|h| h.1 != Action::Back)
                        .unwrap_or(0),
                };
                let (r, action) = self.v.hits[i];
                self.keyboard_tile = Some(r);
                self.s.hot = action;
                if self.v.panel_hover.take().is_some() {
                    self.v.last_panel_magnet = None;
                    self.v.draw(&self.s)?;
                }
                if let Some(day) = &mut self.v.day_hover {
                    self.s.entry.focused = action == Action::Entry;
                    day.field.render(&self.v.scene, &self.s.entry)?;
                    return day.select(&self.v.scene, &self.v.hits, action);
                }
                if self.s.mode == Mode::Workspace {
                    return self.v.select_workspace(action);
                }
                return self.v.select_grid(action, false);
            }
            if key == VK_RETURN.0 {
                if let Some(r) = self
                    .keyboard_tile
                    .take()
                    .filter(|&r| self.v.hits.contains(&(r, self.s.hot)))
                {
                    let p = self.v.layout.main;
                    if self.s.hot != Action::Entry || self.s.entry.text.is_empty() {
                        return self.click(p.x + r.x + r.w * 0.5, p.y + r.y + r.h * 0.5);
                    }
                }
            }
        }
        if self.v.fly.is_none() && self.s.mode == Mode::Day && self.s.entry.focused {
            let ctrl = unsafe {
                GetKeyState(VK_CONTROL.0 as i32) < 0 && GetKeyState(VK_MENU.0 as i32) >= 0
            };
            let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 };
            if self.s.entry.navigate(key, shift, ctrl) {
                self.keyboard_tile = None;
                return self.v.draw_entry(&self.s);
            }
        }
        if key != VK_SHIFT.0 {
            self.keyboard_tile = None;
        }
        if self.v.fly.is_none()
            && self.s.mode != Mode::Bar
            && key == VK_V.0
            && unsafe { GetKeyState(VK_CONTROL.0 as i32) < 0 && GetKeyState(VK_MENU.0 as i32) >= 0 }
        {
            if self.s.mode == Mode::Day {
                let mut block = String::new();
                if typing::paste(self.v.hwnd, &mut block) {
                    let had_note = !self.s.note.is_empty();
                    self.s.entry.insert(&block);
                    self.s.note.clear();
                    return if had_note {
                        self.v.draw(&self.s)
                    } else {
                        self.v.draw_entry(&self.s)
                    };
                }
            } else if matches!(self.s.mode, Mode::Home | Mode::Search | Mode::All)
                && typing::paste(self.v.hwnd, &mut self.s.query)
            {
                self.s.note.clear();
                return self.results();
            }
            return Ok(());
        }
        if self
            .v
            .fly
            .as_ref()
            .is_some_and(|f| f.owner == Owner::Calendar)
        {
            use calendar::Change::*;
            let change = match key {
                37 => Some(Days(-1)),
                39 => Some(Days(1)),
                38 => Some(Days(-7)),
                40 => Some(Days(7)),
                33 => Some(Month(-1)),
                34 => Some(Month(1)),
                36 => Some(Today),
                _ => None,
            };
            if let Some(change) = change {
                return self.calendar_change(change);
            }
        }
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
                    f.clear_hover(&self.v.scene, &self.s)?;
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
            33 | 34 if self.s.mode == Mode::Day && self.s.tasks.len() > 3 => {
                return self.act(Action::Page(if key == 33 { -1 } else { 1 }))
            }
            13 if self.s.mode == Mode::Day => {
                let value = self.s.entry.submit();
                if !value.is_empty() {
                    self.s.page = 0;
                    self.s.tasks.insert(0, value);
                    self.tasks()?;
                } else {
                    self.v.draw_entry(&self.s)?;
                }
            }
            13 if self.s.mode == Mode::Search => {
                if let Some(&t) = self.s.results.get(self.s.selected) {
                    return self.act(Action::Run(t));
                }
            }
            38 | 40 if self.s.mode == Mode::Search => {
                let n = self.s.results.len();
                if n == 0 {
                    return Ok(());
                }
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
        if self.s.suite_ui.detail.is_some() {
            return self.detail_char(ch);
        }
        let day = self.s.mode == Mode::Day;
        if !day && !matches!(self.s.mode, Mode::Home | Mode::Search | Mode::All) {
            return Ok(());
        }
        if day {
            if ch == '\u{8}' {
                self.s.entry.backspace();
            } else if !ch.is_control() {
                self.s.entry.insert(&ch.to_string());
            } else {
                return Ok(());
            }
            let had_note = !self.s.note.is_empty();
            self.s.note.clear();
            self.keyboard_tile = None;
            return if had_note {
                self.v.draw(&self.s)
            } else {
                self.v.draw_entry(&self.s)
            };
        }
        let edit = &mut self.s.query;
        if ch == '\u{8}' {
            if edit.pop().is_none() {
                return Ok(());
            }
        } else if !ch.is_control() && edit.chars().count() < 120 {
            edit.push(ch);
        } else {
            return Ok(());
        }
        self.s.note.clear();
        self.results()
    }
}

impl App {
    fn updates(&mut self) -> Result<()> {
        // Keep the measured layout intact until the slide completes. The
        // arrival timer drains messages even if the app catalog arrived late.
        if self.v.arrival.is_some() {
            return Ok(());
        }
        while let Ok(update) = self.rx.try_recv() {
            match update {
                shell::Update::Access(status) => {
                    self.s.access = status;
                    if status == notifications::Access::Checking {
                        // Temporarily hiding Glint stops the listener. Keep the queue
                        // in memory until permission has been checked again.
                        self.suspend_notice()?;
                    } else if status != notifications::Access::Ready {
                        self.pending.retain(|n| n.id.is_none());
                        if self.pending.is_empty() {
                            self.v.cancel(banner::PENDING);
                        }
                        if self.s.toast.as_ref().is_some_and(|n| n.id.is_some()) {
                            self.dismiss_notice()?;
                        }
                    }
                }
                shell::Update::Toast(n) => self.receive(n)?,
                shell::Update::Withdraw(key) => self.withdraw(key)?,
                shell::Update::Extra(path, pic) => {
                    if self.s.accept_extra(&path, pic) {
                        self.repaint_widgets(1 << 22);
                        self.v.dock(&self.s)?;
                        if let Some(ex) = &mut self.expose {
                            ex.refresh_icon(&self.v.scene, &self.s, &path)?;
                        }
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
                        self.repaint_widgets(1 << 22);
                        self.v.dock(&self.s)?;
                    }
                    if self.s.mode == Mode::Search {
                        self.v.draw(&self.s)?;
                    }
                    if let Some(ex) = &mut self.expose {
                        ex.refresh_catalog_icons(&self.v.scene, &self.s, &ids)?;
                    }
                }
                shell::Update::Apps(list, files) => {
                    self.cancel_dock_drag()?;
                    if !self.in_controls() && !self.in_widgets() {
                        self.v.pop_down(false)?;
                    }
                    self.v.drop_peek();
                    self.s.hot = Action::None;
                    self.keyboard_tile = None;
                    self.s.index(list, files);
                    if !self.s.demo {
                        self.s.stats.sample();
                    }
                    self.v.scene.paint(&self.v.cpu, |c| ui::cpu(c, &self.s))?;
                    if self.s.mode != Mode::Workspace {
                        self.s.refresh_windows();
                        if !self.s.demo {
                            self.s
                                .sync_foreground(shell::foreground(self.v.hwnd, PREVIOUS.get()));
                        }
                        self.repaint_widgets(1 << 22);
                    }
                    if self.s.mode == Mode::Search {
                        self.s.search();
                    }
                    self.s.ensure_icons();
                    self.v.dock(&self.s)?;
                    self.v.reset_grids(&self.s)?;
                    self.v.draw(&self.s)?;
                    if let Some(ex) = &mut self.expose {
                        ex.sync_windows(&self.v.scene, self.v.hwnd, &mut self.v.frames, &self.s)?;
                    }
                }
                shell::Update::Music(track) => {
                    let changed = self.s.song.title != track.title
                        || self.s.song.playing != track.playing
                        || self.s.song.artist != track.artist
                        || self.s.song.art != track.art;
                    // Repaint only the track. A media update must not dim an alert
                    // or restart a transition while the alert is disappearing.
                    self.s.song = track;
                    self.repaint_widgets(1 << 12);
                    if changed {
                        self.v
                            .scene
                            .paint(&self.v.media, |c| ui::media(c, &self.s))?;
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
        if self.dock_drag.is_some() {
            self.v.timer(WINDOWS_CHANGED, 250);
            return Ok(());
        }
        if self.v.arrival.is_some()
            || self.s.demo
            || self.s.ordered.is_empty()
            || self.hidden
            || (self.v.tucked && self.widget_interest() & (1 << 22) == 0)
        {
            return Ok(());
        }
        // Do not reassign a menu's window indices under the pointer.
        if matches!(self.s.mode, Mode::Search | Mode::Workspace) || self.v.fly.is_some() {
            return Ok(());
        }
        self.scanned = Instant::now();
        if self.s.refresh_windows() {
            self.reconcile_windows()?;
        } else {
            self.sync_foreground()?;
        }
        Ok(())
    }
    fn reconcile_windows(&mut self) -> Result<()> {
        self.repaint_widgets(1 << 22);
        let previous_hover = self.v.hover;
        let was_hot = matches!(self.s.hot, Action::Preview(_) | Action::CloseWin(_));
        self.s.hot = Action::None;
        if !self.s.demo {
            self.s
                .sync_foreground(shell::foreground(self.v.hwnd, PREVIOUS.get()));
        }
        self.v.dock(&self.s)?;
        if let Some(ex) = &mut self.expose {
            ex.sync_windows(&self.v.scene, self.v.hwnd, &mut self.v.frames, &self.s)?;
        }
        // Follow the group by identity, even if another app has moved
        // into its old slot. Never redirect a close click to another app.
        if let Some(p) = &self.v.peek {
            let Some(index) = self.s.groups.iter().position(|g| g.key == p.key) else {
                self.v.drop_peek();
                return self.v.lift(None);
            };
            let slot = index + 1;
            let group = &self.s.groups[index];
            let same = p
                .wins
                .iter()
                .map(|w| (w.hwnd, w.pid))
                .eq(group.wins.iter().map(|&j| {
                    let w = &self.s.wins[j];
                    (w.hwnd, w.pid)
                }));
            if slot != p.slot || !same || !p.aligned(self.v.layout) {
                let page = p.page;
                if previous_hover.is_none() {
                    self.v.drop_peek();
                } else {
                    self.v.lift(Some(slot))?;
                    self.v.preview_page(&self.s, slot, page)?;
                }
            } else if was_hot {
                self.v.paint_preview(&self.s)?;
            }
        }
        Ok(())
    }
    fn wake(&mut self, instant: bool) -> Result<()> {
        self.edge.reset();
        let visible = !self.hidden && unsafe { IsWindowVisible(self.v.hwnd).as_bool() };
        if self.v.tucked {
            self.query_devices();
            self.v.cancel(PARK);
            self.v.tucked = false;
            self.v.region(false);
            if visible {
                self.v.scene.shelve(false, instant)?;
            }
            self.sync_bt_badge()?;
            if self.v.panel.is_none() {
                self.v.resume_marquee();
            }
            if self.s.sync_clock() {
                self.poll_widgets(true)?;
            }
            if self.s.song.title.is_empty() || self.s.timer.is_some() || self.s.finished {
                self.v
                    .scene
                    .paint(&self.v.media, |c| ui::media(c, &self.s))?;
            }
            self.v.date.paint(&self.v.scene, &self.s)?;
            self.v.scene.paint(&self.v.cpu, |c| ui::cpu(c, &self.s))?;
            self.sync_foreground()?;
        } else if instant && visible {
            // A key press can arrive while the edge animation is still running.
            self.v.scene.shelve(false, true)?;
        }
        if self.scanned.elapsed().as_millis() > 400 {
            if instant {
                self.v.timer(WINDOWS_CHANGED, 90);
            } else {
                self.update_dock()?;
            }
        }
        Ok(())
    }

    fn track_edges(&self) {
        if !self.hidden
            && self.visit.is_none()
            && (self.s.auto_hide
                || focus::active(&self.s)
                || (!self.s.demo && self.s.quick.pin.is_empty() && self.s.quick.monitors.len() > 1))
        {
            self.v
                .timer(EDGE, if focus::active(&self.s) { 32 } else { EDGE_MS });
        } else {
            self.v.cancel(EDGE);
        }
    }
    fn repair_position(&self) -> Result<()> {
        if unsafe { self.v.screen.ensure_position(self.v.hwnd)? }
            && !self.hidden
            && !self.v.tucked
            && self.expose.is_none()
            && unsafe { IsWindowVisible(self.v.hwnd).as_bool() }
        {
            // The gradient lives in a separate, click-through window.
            self.v.scene.backdrop(true, false);
        }
        Ok(())
    }
    fn relocate(&mut self, screen: Screen) -> Result<()> {
        if screen == self.v.screen {
            return self.repair_position();
        }
        self.close_expose(false);
        self.v.cancel(ARRIVED);
        self.v.finish_arrival();
        self.cancel_dock_drag()?;
        self.end_drag();
        self.edge.reset();
        self.destination = None;
        let h = self.v.hwnd;
        let tucked = self.v.tucked;
        self.close_activity_consumers();
        self.v.pop_down(false)?;
        self.s.mode = Mode::Bar;
        self.s.hot = Action::None;
        self.s.entry.focused = false;
        self.s.query.clear();
        self.s.selected = 0;
        self.keyboard_tile = None;
        self.v.lift(None)?;
        self.v.drop_peek();

        self.v.cancel_preview();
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
            self.v.apply_theme(&self.s.suite_ui.tokens)?;
            if self.s.toast.is_some() && !self.pending.is_empty() {
                let layout = self.v.layout;
                self.v.sync_notice_stack(&self.pending, &layout, false)?;
            }
            self.v.reset_grids(&self.s)?;
        }
        self.v.tucked = tucked;
        if self.hidden || tucked {
            self.v.pause_marquee();
        }
        self.sync_bt_badge()?;
        if self.hidden || unsafe { !IsWindowVisible(h).as_bool() } {
            self.v.scene.backdrop(false, false);
        } else {
            self.v.scene.shelve(tucked, true)?;
        }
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
        self.reflow_widgets();
        if changed && self.s.quick.page == QuickPage::Display {
            self.paint_controls(false)?;
        }
        self.track_edges();
        Ok(())
    }
    fn follow(&mut self, hotkey: bool) -> Result<bool> {
        let q = &self.s.quick;
        if self.s.demo
            || (!hotkey
                && self
                    .suite
                    .config
                    .is_enabled(suite::FeatureId::F14MultiMonitorDocks))
            || !q.pin.is_empty()
            || q.monitors.len() < 2
            || self.s.mode != Mode::Bar
            || self.v.fly.is_some()
            || self.expose.is_some()
            || (self.notice_peek_until.is_some_and(|t| Instant::now() < t) && !hotkey)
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
        let stack_lift = if self.v.panel.is_none() {
            banner::stack_reach(self.v.notice_stack_depth())
        } else {
            0.
        };
        Some(edge::Pointer {
            in_span: x >= l.date.x - 20. && x <= l.desk.x + l.desk.w + 20.,
            bottom: (s.edge_bottom - p.y) as f32 / s.scale,
            lift: (s.edge_bottom - s.r.bottom) as f32 / s.scale + l.hover_lift() + stack_lift,
            pressed,
        })
    }
    fn edge_tick(&mut self) -> Result<()> {
        if self.v.tucked && self.suite.gaming_yield.should_block_edge_wake() {
            self.edge.reset();
            return Ok(());
        }
        if focus::active(&self.s) && !self.hidden && self.visit.is_none() && self.expose.is_none() {
            self.focus_tick()?;
            return self.sync_bt_badge();
        }
        if self.s.toast.is_none()
            || self
                .notice_peek_until
                .is_some_and(|until| Instant::now() >= until)
        {
            self.notice_peek_until = None;
            self.notice_touched = false;
        }
        // A Nightfall return lasts longer than the idle grace interval.
        // Never tuck the dock or switch monitors before the pill lands.
        if self.hidden
            || self.dock_drag.is_some()
            || self.s.welcome
            || self.visit.is_some()
            || self.notice_peek_until.is_some()
            || self.v.closing.is_some()
            || self.v.retired.is_some()
            || self.s.mode != Mode::Bar
            || self.v.fly.is_some()
            || self.v.peek.is_some()
            || self.expose.is_some()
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
                self.v.highlight_dock(-1., -1.)?;
                self.v.cancel_preview();
                self.v.lift(None)?;
                self.v.pause_marquee();

                self.restore_focus();
                self.v.tucked = true;
                self.sync_bt_badge()?;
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
            CLIPBOARD_RETRY => {
                if self
                    .clipboard_retry
                    .is_some_and(|r| r.0 == unsafe { GetClipboardSequenceNumber() })
                {
                    self.on_clipboard_update()?;
                }
            }
            PRISM_FRAME => {
                if self.s.motion
                    && !self.suite.config.reduce_motion
                    && !self.hidden
                    && !self.v.tucked
                    && self.suite.overlays.prism_pet.is_enabled()
                    && !self.suite.gaming_yield.should_yield_gpu()
                {
                    self.tick_suite()?;
                }
            }
            WELCOME => {
                if self.s.welcome && self.s.mode == Mode::Bar {
                    self.v.retire_greeting(&self.s)?;
                }
                self.finish_welcome()?;
            }
            ARRIVED => {
                self.v.finish_arrival();
                self.updates()?;
                self.update_dock()?;
            }
            DEMO_ALERT => {
                if let Some(next) = self.demo_alerts.pop_front() {
                    self.receive(next)?;
                    if !self.demo_alerts.is_empty() {
                        self.v.timer(DEMO_ALERT, 650);
                    }
                }
            }
            banner::EXPIRE => self.expire_notice()?,
            banner::PENDING => self.present()?,
            banner::CLEAR => self.v.finish_banner()?,
            desktop::RETURN_TRAY => self.check_tray()?,
            WINDOWS_CHANGED => self.update_dock()?,
            FRAME_FALLBACK => self.v.animate_preview(&self.s)?,
            EDGE => self.edge_tick()?,
            PARK if self.v.tucked => self.v.region(false),
            POLL => {
                if self.hidden {
                    return Ok(());
                }
                if self.tick_suite()? {
                    return Ok(());
                }
                if self.s.hide_taskbar && self.visit.is_none() {
                    self.taskbar.sync(self.v.hwnd, true);
                    self.repair_position()?;
                }
                if self.s.auto_update == Some(true) {
                    let idle = self.s.mode == Mode::Bar
                        && self.v.fly.is_none()
                        && self.v.peek.is_none()
                        && self.expose.is_none()
                        && !self.widgets.editing()
                        && self.v.hover.is_none()
                        && self.press.is_none()
                        && self.drag.is_none()
                        && self.dock_drag.is_none()
                        && self.visit.is_none()
                        && self.pending.is_empty()
                        && !self.s.welcome
                        && self.s.toast.is_none()
                        && self.s.timer.is_none()
                        && !self.s.quick.phone.active()
                        && !self.s.quick.phone.picking()
                        && self.s.quick.changing.is_none();
                    if self.updater.poll(idle) {
                        unsafe {
                            PostQuitMessage(0);
                        }
                        return Ok(());
                    }
                }
                if self.s.toast.as_ref().is_some_and(|n| n.id.is_some())
                    && !self.s.demo
                    && !notifications::accepting()
                {
                    self.suspend_notice()?;
                } else if self.s.toast.is_none()
                    && !self.pending.is_empty()
                    && !focus::active(&self.s)
                {
                    self.present()?;
                }
                let prev = (self.s.stats.battery, self.s.stats.ac);
                let prev_cpu = (self.s.stats.cpu, self.s.stats.samples, self.s.stats.history);
                if !self.s.demo {
                    self.s.stats.sample();
                }
                let old_day = calendar::Date::from(self.s.now);
                let clock_changed = self.s.sync_clock();
                self.poll_widgets(clock_changed)?;
                if self.s.song.title.is_empty() && old_day != self.s.now.into() {
                    self.v
                        .scene
                        .paint(&self.v.media, |c| ui::media(c, &self.s))?;
                }
                if self.v.tucked {
                    return Ok(());
                }
                self.sync_foreground()?;
                self.query_devices();
                let power_changed = prev != (self.s.stats.battery, self.s.stats.ac);
                if power_changed && matches!(self.s.quick.page, QuickPage::Main | QuickPage::Power)
                {
                    self.paint_controls(false)?;
                }
                if clock_changed || power_changed {
                    self.v.date.paint(&self.v.scene, &self.s)?;
                }
                if self.v.visible_pills & 8 != 0
                    && prev_cpu != (self.s.stats.cpu, self.s.stats.samples, self.s.stats.history)
                {
                    self.v.scene.paint(&self.v.cpu, |c| ui::cpu(c, &self.s))?;
                }
                if clock_changed
                    && self.s.mode == Mode::Day
                    && self.s.timer.is_none()
                    && self.s.toast.is_none()
                {
                    self.v.draw(&self.s)?;
                }
                if let Some(f) = &mut self.v.fly {
                    if f.owner == Owner::Activity || (f.owner == Owner::Calendar && clock_changed) {
                        f.draw(&self.v.scene, &self.s)?;
                    }
                }
                if self.scanned.elapsed().as_millis() >= 900
                    && (self.v.hover.is_none() || self.v.peek.is_some())
                {
                    self.update_dock()?;
                }
            }
            CLOCK => {
                let timer = self.s.timer;
                self.s.tick();
                self.repaint_widgets((1 << 9) | (1 << 10));
                if timer.is_some_and(|(_, n)| n == focus::SESSION) && self.s.timer.is_none() {
                    self.session_change()?;
                    self.sync_bt_badge()?;
                }
                if let Some((_, n)) = timer.filter(|_| self.s.finished) {
                    self.receive(notifications::Notice::timer(n == 1500))?;
                }
                if self.s.timer.is_none() {
                    self.v.cancel(CLOCK);
                }
                if self.hidden || self.v.tucked {
                    return Ok(());
                }
                if self.s.timer.is_none() {
                    if let Some(f) = self.v.fly.as_mut().filter(|f| f.owner == Owner::Calendar) {
                        f.draw(&self.v.scene, &self.s)?;
                    }
                }
                if self.v.panel.is_none() {
                    self.v
                        .scene
                        .paint(&self.v.media, |c| ui::media(c, &self.s))?;
                }
                if self.s.mode == Mode::Day {
                    self.v.draw(&self.s)?;
                }
            }
            HOVERING if self.v.fly.is_none() && self.s.mode == Mode::Bar && !self.v.tucked => {
                if let (Some(i), Some(due)) = (self.v.hover, self.v.preview_due) {
                    let rest = due.saturating_duration_since(Instant::now()).as_millis();
                    if rest > 1 {
                        if !self.v.frames.request(self.v.hwnd) {
                            self.v.timer(HOVERING, rest as u32);
                        }
                    } else if i > 0 {
                        // Use the already indexed window groups. Shell events
                        // and dock wakeups refresh them outside the hover path.
                        self.v.preview(&self.s, i)?;
                    }
                }
            }
            DISMISS if self.v.hover.is_none() => {
                self.v.drop_peek();
                self.v.timer(WINDOWS_CHANGED, 100);
                self.v.lift(None)?;
            }
            END_FLY => {
                self.v.finish_fly();
                self.v.settle_shapes();
                self.v.region(false);
            }
            SETTLED => self.v.settle(),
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
        if !self.s.demo && actions::windows::event(self, msg)? {
            return Ok(());
        }
        let (w, l) = (msg.wParam.0, msg.lParam);
        let h = self.v.hwnd;
        if self.s.welcome
            && matches!(
                msg.message,
                WM_LBUTTONDOWN
                    | WM_RBUTTONDOWN
                    | WM_HOTKEY
                    | OPEN
                    | winkey::TOGGLE
                    | winkey::WORKSPACE
            )
        {
            self.finish_welcome()?;
        }
        if self.dock_gesture(msg)? {
            return Ok(());
        }
        if matches!(msg.message, WM_LBUTTONDOWN | WM_RBUTTONDOWN) {
            let (x, y) = point(l);
            let k = self.v.screen.scale;
            let (x, y) = (x / k, y / k);
            self.preview_press = self.v.peek.as_ref().and_then(|p| p.contact(x, y));
            let anchor = self.v.anchor(x, y);
            self.press = (!self.v.tucked
                && (self.v.bay_for(anchor).is_some() || self.v.dock_slot(x, y).is_some())
                && self
                    .v
                    .fly
                    .as_ref()
                    .is_none_or(|f| !f.layer.bounds.has(x, y)))
            .then_some((msg.message == WM_RBUTTONDOWN, anchor, x, y));
        } else if matches!(msg.message, LOST | REPOSITION | LEAVE | CANCEL_DRAG) {
            self.press = None;
            self.preview_press = None;
        }
        match msg.message {
            WM_LBUTTONDOWN | WM_MOUSEMOVE | WM_LBUTTONUP | WM_RBUTTONUP if self.v.tucked => (),
            WM_MBUTTONUP if !self.v.tucked && self.v.fly.is_none() => {
                let (x, y) = point(l);
                let k = self.v.screen.scale;
                if let Action::Dock(i @ 1..) = self.v.hit(x / k, y / k) {
                    self.another(i)?;
                }
            }
            WM_LBUTTONDOWN if self.in_controls() => {
                let (x, y) = point(l);
                let k = self.v.screen.scale;
                self.begin_drag(x / k, y / k)?;
            }
            WM_LBUTTONDOWN if self.v.fly.is_none() => {
                let (x, y) = point(l);
                let k = self.v.screen.scale;
                let (x, y) = (x / k, y / k);
                let a = self.v.hit(x, y);
                if let Action::Dock(slot @ 1..) = a {
                    self.arm_dock(slot, x, y);
                } else if a == Action::Entry && self.s.mode == Mode::Day {
                    self.mouse(x, y)?;
                    self.click(x, y)?;
                    self.selecting = true;
                    unsafe {
                        let _ = SetCapture(h);
                    }
                } else {
                    self.v.select_grid(a, true)?;
                }
            }
            WM_MOUSEMOVE | WM_LBUTTONUP | WM_RBUTTONUP => {
                let (x, y) = point(l);
                let k = self.v.screen.scale;
                let (x, y) = (x / k, y / k);
                if self.drag.is_some() || self.selecting {
                    if self.selecting {
                        if msg.message == WM_MOUSEMOVE {
                            self.drag_selection(x)?;
                        }
                    } else if matches!(msg.message, WM_MOUSEMOVE | WM_LBUTTONUP) {
                        self.drag_level(x)?;
                    }
                    if msg.message == WM_LBUTTONUP {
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
                } else {
                    let right = msg.message == WM_RBUTTONUP;
                    if !right
                        && self.preview_press.take()
                            != self.v.peek.as_ref().and_then(|p| p.contact(x, y))
                    {
                        // A sliding target, or an app exiting between press
                        // and release, must never activate another window.
                        self.press = None;
                        return Ok(());
                    }
                    if !right && self.v.fly.is_none() {
                        self.v.select_grid(self.v.hit(x, y), false)?;
                    }
                    // A touchpad may move a few pixels during the click. Retain the
                    // original contact while still on the same control.
                    let point = self
                        .press
                        .take()
                        .filter(|(r, a, _, _)| *r == right && *a == self.v.anchor(x, y))
                        .map_or((x, y), |(_, _, u, v)| (u, v));
                    self.v.scene.contact.set(Some(point));
                    let r = if right {
                        self.context(x, y)
                    } else {
                        self.click(x, y)
                    };
                    self.v.scene.contact.set(None);
                    r?;
                }
            }
            WM_MOUSEWHEEL if ((w >> 16) as i16) != 0 && self.expose.is_some() => {
                self.expose_event(msg)?;
            }
            WM_MOUSEWHEEL
                if ((w >> 16) as i16) != 0
                    && self
                        .v
                        .fly
                        .as_ref()
                        .is_some_and(|f| f.owner == Owner::Calendar) =>
            {
                let step = ((w >> 16) as i16).signum() as i32;
                self.calendar_change(calendar::Change::Month(-step))?;
            }
            WM_MOUSEWHEEL
                if self.v.fly.is_none()
                    && self.s.suite_ui.detail.is_some()
                    && (w >> 16) as i16 != 0 =>
            {
                let up = (w >> 16) as i16 > 0;
                let pip = suite::FeatureId::F30WindowPinPip;
                if w & 0x08 != 0
                    && self.s.suite_ui.detail.as_ref().is_some_and(|v| v.id == pip)
                    && self.suite.config.is_enabled(pip)
                    && !self.s.demo
                {
                    let result = actions::capture::run(self, pip, if up { 4 } else { 3 }, "");
                    self.s.suite_ui.status_banner = result.unwrap_or_else(|e| e);
                    self.actions.refresh = true;
                    self.v.draw(&self.s)?;
                } else {
                    self.detail_key(if up { 38 } else { 40 })?;
                }
            }
            WM_MOUSEWHEEL if ((w >> 16) as i16) != 0 && self.in_widgets() => {
                self.move_widgets(((w >> 16) as i16) < 0)?;
            }
            WM_MOUSEWHEEL if ((w >> 16) as i16) != 0 && self.in_controls() => {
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
            WM_MOUSEWHEEL
                if ((w >> 16) as i16) != 0
                    && self.v.peek.as_ref().is_some_and(|p| p.wins.len() > 5) =>
            {
                self.act(Action::PreviewPage(if ((w >> 16) as i16) < 0 {
                    1
                } else {
                    -1
                }))?
            }
            WM_MOUSEWHEEL
                if ((w >> 16) as i16) != 0
                    && (matches!(self.s.mode, Mode::All | Mode::Workspace)
                        || (self.s.mode == Mode::Day && self.s.tasks.len() > 3))
                    && self.v.fly.is_none() =>
            {
                self.act(Action::Page(if ((w >> 16) as i16) < 0 { 1 } else { -1 }))?
            }
            LEAVE => {
                self.tracking = false;
                if self.notice_touched {
                    self.notice_peek_until = None;
                    self.notice_touched = false;
                }
                self.mouse(-1., -1.)?;
            }
            WM_KEYDOWN => {
                if self.s.suite_ui.detail.is_some() && w == 13 && l.0 & (1 << 30) != 0 {
                    return Ok(());
                }
                if let Some(ex) = &mut self.expose {
                    let outcome = ex.handle_key(
                        &self.v.scene,
                        self.v.hwnd,
                        &mut self.v.frames,
                        &self.s,
                        w as u16,
                    )?;
                    self.apply_expose_outcome(outcome)?;
                } else {
                    self.key(w as u16)?;
                }
            }
            WM_CHAR => {
                if let Some(ch) = typing::unit(&mut self.surrogate, w as u16) {
                    if let Some(ex) = &mut self.expose {
                        ex.handle_char(
                            &self.v.scene,
                            self.v.hwnd,
                            &mut self.v.frames,
                            &self.s,
                            ch,
                        )?;
                    } else {
                        self.input(ch)?;
                    }
                }
            }
            SETUP => self.rerun_setup()?,
            WM_CLIPBOARDUPDATE => {
                self.on_clipboard_update()?;
            }
            m if m == suite::bus::SUITE_WAKE_MSG => {
                let _ = self.tick_suite()?;
            }
            winkey::WORKSPACE if !self.hidden => {
                self.return_tray();
                self.follow(true)?;
                self.wake(true)?;
                self.toggle_expose()?;
            }
            WM_HOTKEY if (2100..=2299).contains(&w) => {
                if !self.s.demo {
                    actions::input::hotkey(self, w as i32);
                }
            }
            WM_HOTKEY if winkey::suite_hotkey_by_id(w as i32).is_some() => {
                if let Some(spec) = winkey::suite_hotkey_by_id(w as i32) {
                    self.handle_suite_hotkey(spec)?;
                }
            }
            WM_HOTKEY | OPEN | winkey::TOGGLE | INTRODUCE => {
                self.close_expose(false);
                self.return_tray();
                if w == 2 && !self.hidden {
                    self.act(Action::Hide)?;
                } else {
                    let was_hidden = self.hidden;
                    if was_hidden {
                        self.hidden = false;
                        self.widgets.show(true);
                        shell::HIDDEN.store(false, std::sync::atomic::Ordering::Relaxed);
                        if let Some(c) = &self.listener {
                            c.switch(self.s.alerts);
                        }
                        self.v.timer(POLL, 2000);
                        if self.s.timer.is_some() {
                            self.v.timer(CLOCK, 1000);
                        }
                        self.track_edges();
                        self.taskbar.sync(h, self.s.hide_taskbar);
                        unsafe {
                            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                        }
                    }
                    self.follow(true)?;
                    self.wake(true)?;
                    if was_hidden {
                        self.arrange_icons();
                        self.repaint_widgets(u32::MAX);
                        self.focus_audio();
                        self.sync_bt_badge()?;
                        if self.v.panel.is_none() {
                            self.v.resume_marquee();
                        }
                        if !self.s.demo {
                            self.s.stats.sample();
                        }
                        self.s.sync_clock();
                        self.query_devices();
                        self.v.date.paint(&self.v.scene, &self.s)?;
                        self.v.scene.paint(&self.v.cpu, |c| ui::cpu(c, &self.s))?;
                        self.v
                            .scene
                            .paint(&self.v.media, |c| ui::media(c, &self.s))?;
                        self.update_dock()?;
                    }
                    if msg.message == INTRODUCE && !self.s.demo {
                        self.mode(Mode::Bar)?;
                        self.s.welcome = true;
                        self.taskbar.sync(h, self.s.hide_taskbar);
                        self.refresh_displays()?;
                        self.v
                            .scene
                            .paint(&self.v.media, |c| ui::media(c, &self.s))?;
                        self.v.timer(WELCOME, WELCOME_MS);
                    } else if w != 2 {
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
                if GetForegroundWindow() != h && !self.s.quick.phone.picking() {
                    self.end_drag();
                    self.close_expose(false);
                    self.close_activity_consumers();
                    self.v.pop_down(true)?;
                    self.sync_bt_badge()?;
                    self.v.drop_peek();
                    if self.s.mode != Mode::Bar {
                        self.mode(Mode::Bar)?;
                    }
                }
            },
            REPOSITION => self.v.timer(REFRESH, 200),
            icon_flow::BLOCKED => self.uncover_icons(),
            widget_host::PREVIEW => self.arrange_icons(),
            widget_host::ACTIVATE | widget_host::REMOVE | widget_host::REFLOW => {
                self.widget_event(msg.message, w, l)?
            }
            shell::READY => self.updates()?,
            devices::READY => self.device_updates()?,
            phone::READY => self.phone_update()?,
            PREVIEW_READY => self.timer(HOVERING)?,
            expose::FRAME_MSG => {
                if let Some(ex) = &mut self.expose {
                    ex.tick_animation(self.v.hwnd, &mut self.v.frames, self.s.motion)?;
                } else {
                    self.v.frames.waiting = false;
                }
            }
            FRAME_READY if self.v.preview_due.is_some() => {
                self.v.frames.waiting = false;
                if self.v.peek.is_some() {
                    self.v.preview_due = Some(Instant::now());
                }
                self.timer(HOVERING)?;
            }
            FRAME_READY => self.v.animate_preview(&self.s)?,
            WM_TIMER => self.timer(w)?,
            m if m != 0 && m == self.shell_message && !self.hidden => match w as u32 {
                HSHELL_WINDOWCREATED | HSHELL_WINDOWDESTROYED
                    if !self.v.tucked || self.widget_interest() & (1 << 22) != 0 =>
                {
                    self.v.timer(
                        WINDOWS_CHANGED,
                        if self.v.peek.is_some() || self.expose.is_some() {
                            64
                        } else {
                            160
                        },
                    );
                }
                HSHELL_WINDOWACTIVATED | HSHELL_RUDEAPPACTIVATED if !self.v.tucked => {
                    self.sync_foreground()?;
                }
                _ => (),
            },
            _ => (),
        }
        Ok(())
    }
}
unsafe fn run() -> Result<()> {
    let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    RoInitialize(RO_INIT_SINGLETHREADED)?;
    let queue = CreateDispatcherQueueController(DispatcherQueueOptions {
        dwSize: size_of::<DispatcherQueueOptions>() as _,
        threadType: DQTYPE_THREAD_CURRENT,
        apartmentType: DQTAT_COM_STA,
    })?;
    let preview_today = std::env::args().any(|x| x == "--demo-today");
    let demo = preview_today || std::env::args().any(|x| x == "--demo");
    let installed = !demo && std::env::args().any(|x| x == "--after-install");
    let rerun = !demo && std::env::args().any(|x| x == "--setup");
    let class = if demo {
        w!("Glint.Showcase")
    } else {
        w!("Glint.Dock")
    };
    if let Ok(existing) = FindWindowW(class, PCWSTR::null()) {
        let _ = PostMessageW(
            Some(existing),
            if rerun {
                SETUP
            } else if installed {
                INTRODUCE
            } else {
                OPEN
            },
            WPARAM(0),
            LPARAM(0),
        );
        drop(queue);
        RoUninitialize();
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
    for flag in [DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_EXCLUDED_FROM_PEEK] {
        let _ = DwmSetWindowAttribute(hwnd, flag, (&1u32 as *const u32).cast(), 4);
    }
    let mut motion = TRUE;
    let _ = SystemParametersInfoW(
        SPI_GETCLIENTAREAANIMATION,
        0,
        Some((&mut motion as *mut BOOL).cast()),
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
    );
    let mut taskbar = taskbar::Controller::default();
    if !demo && !shell::load("taskbar.txt").iter().any(|s| s == "native") {
        taskbar.prepare(hwnd);
    }
    let outcome = if !demo && (rerun || setup::needed()) {
        setup::show()
    } else {
        setup::Outcome::default()
    };
    if !IsWindow(Some(hwnd)).as_bool() {
        drop(queue);
        RoUninitialize();
        return Ok(());
    }
    let mut s = State::new(demo, motion.as_bool());
    if preview_today {
        s.song = Default::default();
        s.auto_hide = false;
    }
    s.welcome = outcome.saved || installed;
    if !demo {
        let mods = MOD_NOREPEAT | MOD_CONTROL | MOD_ALT;
        s.shortcut = RegisterHotKey(Some(hwnd), 1, mods, VK_SPACE.0 as u32).is_ok();
        let _ = RegisterHotKey(Some(hwnd), 2, mods, 0x47);
    }
    let wants_win = !shell::load("native-start.txt")
        .iter()
        .any(|v| v == "native");
    let router = if !demo {
        winkey::Router::install(hwnd)
    } else {
        None
    };
    winkey::ENABLED.store(
        wants_win && router.is_some(),
        std::sync::atomic::Ordering::Relaxed,
    );
    s.key_available = !demo || router.is_some();
    let (rx, icons, listener) = shell::workers(hwnd, demo, s.alerts);
    s.icons = Some(icons);
    let suite_rt = if demo {
        suite::runtime::SuiteRuntime::new_simulated(
            suite::perf::HardwareProfile::from_metrics(
                8,
                16_384,
                120,
                suite::perf::PowerState::default(),
            ),
            std::env::temp_dir().join("glint-demo-marketplace"),
        )
    } else {
        let mut rt = suite::runtime::SuiteRuntime::load_or_default();
        if rt.config.is_enabled(suite::FeatureId::F06DynamicPill) {
            let _ = rt.start_live_activity_pipe(None);
        }
        rt
    };
    suite_rt.bind_ui_hwnd(hwnd, suite::bus::SUITE_WAKE_MSG);
    let suite_hotkeys = if !demo {
        winkey::register_enabled_suite_hotkeys(hwnd, &suite_rt.config)
    } else {
        Vec::new()
    };
    let screen = Screen::current(&s)?;
    s.suite_ui
        .sync_from(&suite_rt, screen.responsive_metrics(), false);
    let v = View::new(hwnd, &s, screen)?;
    v.apply_theme(&s.suite_ui.tokens)?;
    let applied_theme_rev = suite_rt.theme_studio.revision();
    let was_gaming_yielding = suite_rt.gaming_yield.should_yield_gpu();
    let clipboard_listening = !demo
        && suite_rt
            .config
            .is_enabled(suite::FeatureId::F02ClipboardVault)
        && suite_rt.vaults.clipboard.enabled
        && AddClipboardFormatListener(hwnd).is_ok();
    let last_clipboard_seq = if clipboard_listening {
        GetClipboardSequenceNumber()
    } else {
        0
    };
    let mut app = App {
        flow: icon_flow::Flow::default(),
        widgets: widget_host::Host::default(),
        session_audio: focus::Audio::default(),
        listener,
        pending: std::collections::VecDeque::new(),
        demo_alerts: std::collections::VecDeque::new(),
        notice_peek_until: None,
        notice_touched: false,
        v,
        s,
        rx,
        router,
        taskbar,
        updater: update::Manager::default(),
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
        dock_drag: None,
        suppress_dock_release: false,
        selecting: false,
        destination: None,
        visit: None,
        press: None,
        surrogate: None,
        keyboard_tile: None,
        preview_press: None,
        expose: None,
        suite: suite_rt,
        applied_theme_rev,
        was_gaming_yielding,
        suite_hotkeys,
        file_index_rx: None,
        clipboard_listening,
        last_clipboard_seq,
        clipboard_retry: None,
        actions: actions::Actions::default(),
    };
    app.query_devices();
    app.reveal_dock(outcome)?;
    app.seed_file_index();
    app.sync_widgets();
    app.sync_foreground()?;
    if demo && std::env::args().any(|arg| arg == "--demo-alerts") {
        let samples = [
            ("Calendar", "Standup in 5 minutes", "Room 4B · Product sync"),
            (
                "Mail",
                "Invoice #4821 approved",
                "Finance team confirmed transfer",
            ),
            ("Messages", "Maya", "See you at 7 by the harbor?"),
            ("Chat", "Alex", "I’ll bring the camera and lenses."),
            (
                "Slack",
                "Design review moved to 3:30 PM — bring the latest Nightfall motion prototypes and dock polish notes",
                "Updated room and review agenda",
            ),
        ];
        for (i, (app_name, title, body)) in samples.into_iter().enumerate() {
            app.demo_alerts.push_back(notifications::Notice {
                id: Some(notifications::Stamp(i as u32, 1)),
                app: app_name.into(),
                title: title.into(),
                body: body.into(),
                logo: Picture::default(),
            });
        }
        if let Some(first) = app.demo_alerts.pop_front() {
            app.receive(first)?;
            if !app.demo_alerts.is_empty() {
                app.v.timer(DEMO_ALERT, 650);
            }
        }
    }
    let mut msg = MSG::default();
    let mut consecutive_errors = 0u32;
    let mut fatal = Ok(());
    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
        let step = if msg.hwnd == hwnd {
            app.event(&msg)
        } else if app.expose.as_ref().is_some_and(|w| w.hwnd == msg.hwnd) {
            app.expose_event(&msg)
        } else {
            Ok(())
        };
        match step {
            Ok(()) => consecutive_errors = 0,
            Err(e) => {
                consecutive_errors += 1;
                if consecutive_errors >= 16 {
                    fatal = Err(e);
                    break;
                }
            }
        }
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    if !demo {
        let _ = UnregisterHotKey(Some(hwnd), 1);
        let _ = UnregisterHotKey(Some(hwnd), 2);
        winkey::unregister_suite_hotkeys(hwnd, &app.suite_hotkeys);
    }
    if app.shell_message != 0 {
        let _ = DeregisterShellHookWindow(hwnd);
    }
    app.shutdown();
    drop(app);
    let _ = DestroyWindow(hwnd);
    drop(queue);
    RoUninitialize();
    fatal
}
fn main() {
    if !platform::windows_11() {
        unsafe {
            let _ = MessageBoxW(
                None,
                w!("Glint requires Windows 11 (build 22000 or later) on a desktop PC."),
                w!("Glint"),
                MB_ICONERROR | MB_OK,
            );
        }
        return;
    }
    if taskbar::is_worker() || update::command() {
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
