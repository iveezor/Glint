//! Transfer the last stretch of setup's descent into the native dock.
//! Both first launch and the dock menu use the same transition.
use super::*;

impl App {
    fn landing_target(&mut self, frame: RECT) -> Result<setup::Destination> {
        self.refresh_displays()?;
        let q = &mut self.s.quick;
        if q.pin.is_empty() {
            if let Some(i) = q.monitors.iter().position(|m| m.bounds == frame) {
                q.current = i;
                self.relocate(unsafe { Screen::current(&self.s)? })?;
            }
        }
        // Shell discovery ran while the last setup screen was visible. Resolve
        // pins, running windows and multiple rows before choosing the target.
        self.updates()?;
        self.device_updates()?;
        self.update_dock()?;
        self.s.sync_clock();
        self.v.date.paint(&self.v.scene, &self.s)?;
        self.v
            .scene
            .paint(&self.v.media, |c| ui::media(c, &self.s))?;
        self.v.region(false);
        unsafe {
            self.v.screen.ensure_position(self.v.hwnd)?;
        }
        let mut r = RECT::default();
        unsafe {
            GetWindowRect(self.v.hwnd, &mut r)?;
        }
        Ok(setup::Destination::new(
            frame,
            r,
            self.v.screen.scale,
            self.v.layout.media,
            ui::greeting(&self.s),
            self.s.motion,
        ))
    }
}

impl View {
    pub(crate) fn reveal_sides(&mut self, rect: RECT, sky: &Picture) {
        if !self.scene.motion {
            return;
        }
        let sky = Arrival::begin(&self.scene, self.hwnd, rect, sky).ok();
        if let Ok(entrance) = Entrance::start(self, sky) {
            self.arrival = Some(entrance);
            self.region(true);
            self.timer(ARRIVED, SLIDE_MS + 24);
            unsafe {
                let _ = DwmFlush();
            }
        }
    }

    pub(crate) fn finish_arrival(&mut self) {
        if self.arrival.take().is_some() {
            // On interruption the one-shot ARRIVED timer still needs to
            // drain shell events queued while the controls were in motion.
            self.region(false);
        }
    }
}

impl App {
    pub fn reveal_dock(&mut self, mut outcome: setup::Outcome) -> Result<()> {
        let hwnd = self.v.hwnd;
        let window = outcome.window.take();
        let landing = window.as_ref().and_then(|w| {
            // A close, display change, or a failed renderer must still leave
            // the user with a usable dock.
            w.land(|frame| self.landing_target(frame)).ok().flatten()
        });
        if unsafe { !IsWindow(Some(hwnd)).as_bool() } {
            return Ok(());
        }
        if let Some(w) = &window {
            w.cover_dock(hwnd);
        }
        unsafe {
            // A hidden process can consume the first ShowWindow call. Avoid
            // changing the z-order if setup already placed us underneath it.
            for _ in 0..2 {
                if IsWindowVisible(hwnd).as_bool() {
                    break;
                }
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
        }
        let had_setup = window.is_some();
        if had_setup {
            // Drain worker updates before starting the side entrance animation so
            // an incoming app list cannot recreate the app pill mid-flight.
            self.updates()?;
            self.device_updates()?;
            self.phone_update()?;
        }
        self.v.scene.backdrop(true, landing.is_none());
        if let Some((rect, sky)) = landing {
            self.v.reveal_sides(rect, &sky);
        }
        if !self.s.demo {
            self.taskbar.shown(hwnd, self.s.hide_taskbar);
        }
        drop(window);
        self.v.timer(POLL, 2000);
        self.track_edges();
        self.complete_setup(outcome);
        Ok(())
    }
}
