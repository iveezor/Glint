//! Input and data binding for Quick settings.
use crate::{
    audio::{Channel, Edit},
    devices::Update,
    flyout::Owner,
    model::Action,
    paint::Box2,
    panel,
    quick::{self, Command, Page},
    App, QUICK_NOTICE, REFRESH,
};
use std::time::Instant;
use windows::{
    core::Result,
    Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture},
};
use Page::*;

#[derive(Copy, Clone)]
pub struct Drag {
    channel: Channel,
    start: f32,
    width: f32,
}

impl App {
    pub fn in_controls(&self) -> bool {
        self.v
            .fly
            .as_ref()
            .is_some_and(|f| f.owner == Owner::Controls)
    }
    fn paint_status(&self) -> Result<()> {
        self.v
            .scene
            .paint(&self.v.status, |c| panel::tray(c, &self.s.quick))
    }
    pub fn paint_controls(&mut self, transition: bool) -> Result<()> {
        if !self.in_controls() {
            return Ok(());
        }
        self.s.quick.validate_index();
        let scene = &self.v.scene;
        if let Some(f) = &mut self.v.fly {
            if transition {
                f.clear_hover(scene, &self.s)?;
            }
            f.draw(scene, &self.s)?;
        }
        Ok(())
    }
    pub fn query_devices(&mut self) {
        self.query_selected(false);
    }
    pub(crate) fn query_selected(&mut self, only_widgets: bool) {
        let show = self.in_controls();
        let interest = self.widget_interest();
        let q = &self.s.quick;
        if let Some(d) = &mut self.devices {
            if self.drag.is_none() {
                let mixer = show && q.page == Mixer || interest & (1 << 15) != 0;
                if !only_widgets || show || mixer || interest & (1 << 13) != 0 {
                    d.audio(show || mixer, mixer, false, None);
                }
                if show && q.page == Main || interest & (1 << 14) != 0 {
                    d.light(None, false);
                }
            }
            if q.changing.is_none() {
                let watching = d.watching_bluetooth();
                let bt_on = matches!(
                    q.wireless.bluetooth,
                    crate::radios::Switch::On | crate::radios::Switch::Loading
                );
                let detail = (bt_on && !q.bt_devices_ready)
                    || (show && q.page == Bluetooth)
                    || (q.last_devices.is_none()
                        && (show && q.page == Main || interest & (1 << 21) != 0))
                    || (!watching
                        && q.wireless.bluetooth == crate::radios::Switch::On
                        && q.last_devices.is_none_or(|t| t.elapsed().as_secs() >= 15));
                if !only_widgets || show || interest & (3 << 20) != 0 {
                    d.wireless(detail);
                }
            }
        }
    }
    fn message(&mut self, text: &'static str) -> Result<()> {
        self.s.quick.message = text;
        self.v.timer(QUICK_NOTICE, 3400);
        self.paint_controls(false)
    }
    pub fn device_updates(&mut self) -> Result<()> {
        let mut tray = false;
        let mut bt_sync = false;
        let mut changed = 0;
        let mut redraw = false;
        let mut note = None;
        let mut refresh = false;
        while let Some(update) = self.devices.as_ref().and_then(|d| d.next()) {
            let q = &mut self.s.quick;
            match update {
                Update::Audio(mut sound, full, mixer, error) => {
                    note = error.or(note);
                    if self
                        .drag
                        .is_some_and(|drag| drag.channel != Channel::Brightness)
                    {
                        continue;
                    }
                    if !full {
                        sound.mic = q.sound.mic.clone();
                    }
                    if !mixer {
                        sound.apps = std::mem::take(&mut q.sound.apps);
                    }
                    let tray_before = (
                        panel::sound_icon(q),
                        q.sound.output.as_ref().map(|l| l.muted),
                    );
                    let output_changed = sound.output != q.sound.output;
                    let mic_changed = sound.mic != q.sound.mic;
                    let apps_changed = if !mixer {
                        false
                    } else {
                        sound.apps != q.sound.apps || !q.mixer_ready
                    };
                    let sound_was_ready = q.sound_ready;
                    if output_changed || !sound_was_ready {
                        changed |= 1 << 13;
                    }
                    if apps_changed {
                        changed |= 1 << 15;
                    }
                    q.sound = sound;
                    q.sound_ready = true;
                    q.mixer_ready |= mixer;
                    let tray_after = (
                        panel::sound_icon(q),
                        q.sound.output.as_ref().map(|l| l.muted),
                    );
                    tray |= tray_before != tray_after;
                    redraw |= match q.page {
                        Sound => output_changed || mic_changed || !sound_was_ready,
                        Main => output_changed || !sound_was_ready,
                        Mixer => apps_changed,
                        _ => false,
                    };
                }
                Update::Light(level, error) => {
                    note = error.or(note);
                    if self
                        .drag
                        .is_some_and(|drag| drag.channel == Channel::Brightness)
                    {
                        continue;
                    }
                    if q.light != level || !q.light_ready {
                        changed |= 1 << 14;
                        redraw |= q.page == Main;
                    }
                    q.light = level;
                    q.light_ready = true;
                }
                Update::Radio(mut state, detail, error) => {
                    note = error.or(note);
                    let phase_before = q.bluetooth_phase();
                    let was_ready = q.bt_devices_ready;
                    let prev_count = q.wireless.devices.as_ref().map_or(0, Vec::len);
                    if !detail && state.bluetooth == q.wireless.bluetooth {
                        state.devices = q.wireless.devices.clone();
                    }
                    if detail {
                        redraw |= q.page == Bluetooth && !q.devices_ready;
                        q.devices_ready = true;
                        q.last_devices = Some(Instant::now());
                    }
                    if state.bluetooth != q.wireless.bluetooth && !detail {
                        q.devices_ready = false;
                        q.last_devices = None;
                    }
                    if state.bluetooth != crate::radios::Switch::On {
                        q.bt_devices_ready = false;
                    } else if let Some(devices) = &state.devices {
                        if (was_ready && devices.len() > prev_count)
                            || (phase_before == crate::quick::BluetoothPhase::Searching
                                && !devices.is_empty())
                        {
                            q.bt_connected_pulse = q.bt_connected_pulse.wrapping_add(1);
                            bt_sync = true;
                        }
                        q.bt_devices_ready = true;
                    }
                    if q.changing.take().is_some() {
                        redraw = true;
                        bt_sync = true;
                    }
                    if let Some((name, then)) = &q.joining {
                        if name.matches_profile(&state.connected) || then.elapsed().as_secs() >= 12
                        {
                            if !name.matches_profile(&state.connected) {
                                note = Some("Check the connection in Windows Wi-Fi.");
                            }
                            q.joining = None;
                            redraw = true;
                        }
                    }
                    if q.page == Networks && !q.reading {
                        for net in &mut q.networks {
                            let current = net.matches_profile(&state.connected);
                            if net.connected != current {
                                redraw = true;
                                net.connected = current;
                            }
                        }
                    }
                    if q.wireless != state {
                        changed |= 3 << 20;
                        tray = true;
                        redraw |= matches!(q.page, Main | Wifi | Bluetooth | Networks);
                        q.wireless = state;
                    }
                    if q.bluetooth_phase() != phase_before {
                        bt_sync = true;
                    }
                }
                Update::Networks(res) => {
                    if q.page != Networks || !q.reading {
                        continue;
                    }
                    q.reading = false;
                    q.denied = false;
                    match res {
                        Ok(nets) => q.networks = nets,
                        Err(msg) => {
                            q.denied = msg.starts_with("Allow");
                            q.networks.clear();
                            note = Some(msg);
                        }
                    }
                    redraw = true;
                }
                Update::Joined(error) => {
                    if error.is_some() {
                        self.s.quick.joining = None;
                        note = error;
                    }
                    refresh = true;
                }
            }
        }
        self.repaint_widgets(changed);
        if tray {
            self.paint_status()?;
        }
        if tray || bt_sync {
            self.sync_bt_badge()?;
        }
        if refresh {
            self.query_devices();
        }
        if self.in_controls() {
            if let Some(text) = note {
                return self.message(text);
            }
            if redraw {
                self.paint_controls(false)?;
            }
        }
        Ok(())
    }
    pub fn quick_page(&mut self, page: Page, origin: Box2) -> Result<()> {
        if self.drag.take().is_some() {
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        self.s.quick.mixer_from_sound =
            page == Mixer && self.in_controls() && self.s.quick.page == Sound;
        self.s.quick.set_page(page);
        self.v.cancel(QUICK_NOTICE);
        if self.in_controls() {
            self.paint_controls(true)?;
        } else {
            self.fly(Owner::Controls, origin)?;
        }
        self.query_devices();
        Ok(())
    }
    pub(crate) fn edit(&mut self, ch: Channel, edit: Edit) -> Result<()> {
        let q = &mut self.s.quick;
        let before = panel::sound_icon(q);
        let streaming = self.drag.is_some();
        let ok = if ch == Channel::Brightness {
            let Edit::Level(level) = edit else {
                return Ok(());
            };
            let prev = q.light;
            if prev.is_none() || prev == Some(level) {
                return Ok(());
            }
            q.light = Some(level);
            let sent = self
                .devices
                .as_mut()
                .is_none_or(|d| d.light(Some(level), streaming));
            if !sent {
                q.light = prev;
            }
            sent
        } else {
            if let Edit::Level(n) = edit {
                if q.level(ch) == Some(n) {
                    return Ok(());
                }
            }
            let prev_sound = q.sound.clone();
            let Some(id) = q.sound.edit(ch, edit) else {
                return Ok(());
            };
            let sent = self
                .devices
                .as_mut()
                .is_none_or(|d| d.audio(true, q.page == Mixer, streaming, Some((ch, id, edit))));
            if !sent {
                q.sound = prev_sound;
            }
            sent
        };
        if !ok {
            return self.message("Device unavailable. Try Windows settings.");
        }
        if ch == Channel::Output && before != panel::sound_icon(q) {
            self.paint_status()?;
        }
        self.repaint_widgets(7 << 13);
        if matches!(edit, Edit::Mute(_)) {
            return self.paint_controls(false);
        }
        if let Some(f) = &self.v.fly {
            f.redraw_meter(&self.v.scene, &self.s, ch)?;
        }
        Ok(())
    }
    pub fn adjust(&mut self, ch: Channel, steps: i32) -> Result<()> {
        if let Some(level) = self.s.quick.level(ch) {
            self.edit(ch, Edit::Level((level as i32 + steps).clamp(0, 100) as u8))?;
        }
        Ok(())
    }
    pub fn over_meter(&self, x: f32, y: f32) -> Option<Channel> {
        let f = self.v.fly.as_ref()?;
        if let Action::Control(Command::Slide(ch)) = f.hits.get(f.hit(x, y)?)?.1 {
            Some(ch)
        } else {
            None
        }
    }
    pub fn begin_drag(&mut self, x: f32, y: f32) -> Result<()> {
        let Some(f) = self.v.fly.as_ref() else {
            return Ok(());
        };
        let Some((a, Action::Control(Command::Slide(ch)))) =
            f.hit(x, y).and_then(|i| f.hits.get(i)).copied()
        else {
            return Ok(());
        };
        let start = f.layer.bounds.x + a.x + 7.;
        self.drag = Some(Drag {
            channel: ch,
            start,
            width: a.w - 14.,
        });
        unsafe {
            let _ = SetCapture(self.v.hwnd);
        }
        self.drag_level(x)
    }
    pub fn drag_level(&mut self, x: f32) -> Result<()> {
        if let Some(d) = self.drag {
            if self.in_controls() {
                self.edit(d.channel, Edit::Level(quick::percent(x, d.start, d.width)))?;
            }
        }
        Ok(())
    }
    pub fn end_drag(&mut self) {
        let level = self.drag.take().is_some();
        let selecting = std::mem::take(&mut self.selecting);
        if level || selecting {
            unsafe {
                if GetCapture() == self.v.hwnd {
                    let _ = ReleaseCapture();
                }
            }
            if level {
                self.query_devices();
            }
        }
    }
    fn nearby(&mut self) -> Result<()> {
        self.s.quick.set_page(Networks);
        self.s.quick.denied = false;
        self.s.quick.networks.clear();
        if let Some(d) = &self.devices {
            self.s.quick.reading = d.networks();
            if !self.s.quick.reading {
                return self.message("Network list unavailable. Try Windows Wi-Fi.");
            }
        } else {
            self.s.quick.samples();
        }
        self.paint_controls(true)
    }
    pub fn phone_update(&mut self) -> Result<()> {
        let status = self.s.quick.phone.widget_status();
        let transfer = self.s.quick.phone.widget_transfer();
        let transition = self.s.quick.phone.refresh();
        if status != self.s.quick.phone.widget_status()
            || transfer != self.s.quick.phone.widget_transfer()
        {
            self.repaint_widgets(1 << 23);
        }
        if transition {
            self.paint_status()?;
        }
        if self.s.quick.page == Phone || (transition && self.s.quick.page == Main) {
            self.paint_controls(transition && self.s.quick.page == Phone)?;
        }
        Ok(())
    }
    pub fn control(&mut self, cmd: Command, origin: Box2) -> Result<()> {
        match cmd {
            Command::Page(page) => return self.quick_page(page, origin),
            Command::Transfer(action) => {
                let before = self.s.quick.phone.active();
                self.s.quick.phone.tap(self.v.hwnd, action, self.s.demo);
                let changed = before != self.s.quick.phone.active();
                self.repaint_widgets(1 << 23);
                if changed {
                    self.paint_status()?;
                }
                self.paint_controls(changed)?;
            }
            Command::Refresh => {
                self.s.quick.last_devices = None;
                self.s.quick.message = "";
                if self.s.quick.page == Display {
                    self.v.timer(REFRESH, 10);
                }
                self.query_devices();
                self.paint_controls(true)?;
            }
            Command::Radio(kind) => {
                if self.s.quick.changing.is_some() {
                    return Ok(());
                }
                let state = self.s.quick.wireless.state(kind);
                if !state.available() {
                    return Ok(());
                }
                let on = state == crate::radios::Switch::Off;
                if let Some(d) = &mut self.devices {
                    if !d.radio(kind, on) {
                        return self.message("Radio control unavailable. Try Windows settings.");
                    }
                    self.s.quick.changing = Some(kind);
                } else {
                    self.s.quick.simulate_switch(kind, on);
                    self.paint_status()?;
                }
                if kind == crate::radios::Kind::Bluetooth {
                    self.sync_bt_badge()?;
                }
                self.s.quick.message = "";
                self.paint_controls(false)?;
            }
            Command::Slide(_) => (),
            Command::Mute(ch) => {
                if let Some(line) = self.s.quick.sound.line(ch) {
                    self.edit(ch, Edit::Mute(!line.muted))?;
                }
            }
            Command::Move(delta) => {
                let q = &mut self.s.quick;
                q.index = (q.index as i32 + delta).rem_euclid(q.pages() as i32) as usize;
                self.paint_controls(true)?;
            }
            Command::Networks => return self.nearby(),
            Command::Connect(i) => {
                let q = &mut self.s.quick;
                if q.joining.is_some() {
                    return Ok(());
                }
                let Some(net) = q
                    .networks
                    .get(i)
                    .filter(|n| n.saved() && !n.connected)
                    .cloned()
                else {
                    return Ok(());
                };
                q.message = "";
                if let Some(d) = &self.devices {
                    q.joining = Some((net.clone(), Instant::now()));
                    if !d.join(net) {
                        q.joining = None;
                        return self.message("Network unavailable.");
                    }
                } else {
                    q.wireless.connected = net.name;
                    q.samples();
                }
                self.paint_controls(false)?;
            }
            Command::Follow | Command::Pin(_) => {
                let q = &mut self.s.quick;
                let preference = if let Command::Pin(i) = cmd {
                    let Some(m) = q.monitors.get(i) else {
                        return Ok(());
                    };
                    m.id.clone()
                } else {
                    String::new()
                };
                if !self.s.demo
                    && !crate::shell::save("display.txt", std::slice::from_ref(&preference))
                {
                    return self.message("Couldn’t save the display preference.");
                }
                q.pin = preference;
                if !self.s.demo {
                    self.v.timer(REFRESH, 20);
                } else if let Command::Pin(i) = cmd {
                    q.current = i;
                }
                self.paint_controls(false)?;
            }
        }
        Ok(())
    }
}
