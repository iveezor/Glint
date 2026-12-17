//! Keep setup alive until its preview occupies the native center pill's pixels.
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
        let scene = &self.scene;
        if let Ok(cover) = Arrival::begin(scene, self.hwnd, rect, sky) {
            self.arrival = Some(cover);
            for (layer, left, delay) in [
                (&self.date.base, true, 0.19),
                (&self.status, true, 0.045),
                (&self.apps, false, 0.045),
                (&self.cpu, false, 0.18),
                (&self.desk, false, 0.27),
            ] {
                let _ = scene.arrive(layer, left, delay);
            }
            for icon in &self.icons {
                let _ = scene.arrive(icon, false, 0.045);
            }
            self.timer(ARRIVED, 555);
            unsafe {
                let _ = DwmFlush();
            }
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
