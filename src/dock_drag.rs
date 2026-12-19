//! Reorder the retained icon layers during a pointer gesture. Window groups,
//! launcher pins and the settings file only change after a valid drop.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Drag {
    layout: Layout,
    from: usize,
    to: usize,
    start: (f32, f32),
    moving: bool,
}

impl Drag {
    fn new(layout: Layout, from: usize, x: f32, y: f32) -> Self {
        Self {
            layout,
            from,
            to: from,
            start: (x, y),
            moving: false,
        }
    }

    fn crossed(self, x: f32, y: f32) -> bool {
        (x - self.start.0).abs().max((y - self.start.1).abs()) >= 5.
    }

    fn accepts(self, x: f32, y: f32) -> bool {
        let a = self.layout.apps;
        b(a.x - 12., a.y - 22., a.w + 24., a.h + 34.).has(x, y)
    }

    fn target(self, x: f32, y: f32) -> usize {
        let l = self.layout;
        let row = ((y - l.apps.y) / 38.).floor() as usize;
        let col = ((x - l.grid_start()) / l.pitch()).floor() as usize;
        let row = row.min((l.slots - 1) / l.cols);
        (row * l.cols + col.min(l.cols - 1)).clamp(1, l.slots - 1)
    }

    fn position(self, x: f32) -> (f32, f32) {
        let l = self.layout;
        let row = self.to / l.cols;
        let first = (row * l.cols).max(1);
        let last = ((row + 1) * l.cols).min(l.slots) - 1;
        let left = l.icon(self.from).x + (x - self.start.0);
        (
            left.clamp(l.icon(first).x, l.icon(last).x) + 2.,
            l.icon(self.to).y + 7.,
        )
    }

    // Map a source slot to the preview of the insertion. A complete
    // permutation keeps the order of all other icons stable.
    fn slot(self, i: usize) -> usize {
        if i == self.from {
            self.to
        } else if self.from < i && i <= self.to {
            i - 1
        } else if self.to <= i && i < self.from {
            i + 1
        } else {
            i
        }
    }
}

impl App {
    pub(super) fn arm_dock(&mut self, slot: usize, x: f32, y: f32) {
        if self.s.mode != Mode::Bar
            || self.expose.is_some()
            || self.s.groups.len() < 2
            || self.s.group(slot).is_none()
        {
            return;
        }
        unsafe {
            let _ = SetCapture(self.v.hwnd);
            if GetCapture() == self.v.hwnd {
                self.dock_drag = Some(Drag::new(self.v.layout, slot, x, y));
                self.v.cancel_preview();
            }
        }
    }

    fn preview_order(&mut self, d: Drag) -> Result<()> {
        for (i, icon) in self.v.icons.iter_mut().enumerate().skip(1) {
            if !d.moving || i != d.from {
                let slot = d.layout.icon(d.slot(i));
                self.v.scene.glide(icon, slot.x + 2., slot.y + 7., 116)?;
            }
        }
        self.v.scene.paint(&self.v.apps, |c| {
            ui::running_at(c, &self.s, d.layout, |i| d.slot(i))
        })
    }

    pub(super) fn cancel_dock_drag(&mut self) -> Result<()> {
        if self.dock_drag.is_some() {
            self.suppress_dock_release = true;
            self.finish_dock_drag(false)?;
        }
        Ok(())
    }

    fn finish_dock_drag(&mut self, commit: bool) -> Result<()> {
        let Some(d) = self.dock_drag.take() else {
            return Ok(());
        };
        unsafe {
            if GetCapture() == self.v.hwnd {
                let _ = ReleaseCapture();
            }
        }
        if !d.moving {
            return Ok(());
        }
        self.s.hot = Action::None;
        self.v.scene.magnify(&self.v.icons[d.from], 1., 100)?;
        let changed = commit && self.s.reorder(d.from, d.to);
        if changed {
            let icon = self.v.icons.remove(d.from);
            self.v.icons.insert(d.to, icon);
            let round = self.v.roundness.remove(d.from);
            self.v.roundness.insert(d.to, round);
            self.v.home = None;
        }
        // Return the held layer to its new slot or animate everything back.
        self.preview_order(Drag {
            moving: false,
            to: d.from,
            ..d
        })?;
        self.v.scene.dock_stack(&self.v.apps, &self.v.icons)?;
        self.v.timer(WINDOWS_CHANGED, 120);
        self.restore_focus();
        Ok(())
    }

    pub(super) fn dock_gesture(&mut self, msg: &MSG) -> Result<bool> {
        let m = msg.message;
        if m == WM_LBUTTONDOWN {
            self.cancel_dock_drag()?;
            self.suppress_dock_release = false;
        } else if m == WM_LBUTTONUP && std::mem::take(&mut self.suppress_dock_release) {
            return Ok(true);
        }
        let Some(mut d) = self.dock_drag else {
            return Ok(false);
        };
        let lost = unsafe {
            GetCapture() != self.v.hwnd || (m == LOST && GetForegroundWindow() != self.v.hwnd)
        };
        if lost
            || self.v.layout != d.layout
            || matches!(
                m,
                REPOSITION
                    | CANCEL_DRAG
                    | SETUP
                    | OPEN
                    | INTRODUCE
                    | winkey::TOGGLE
                    | winkey::WORKSPACE
                    | WM_HOTKEY
                    | WM_KEYDOWN
                    | WM_RBUTTONDOWN
                    | WM_MBUTTONDOWN
            )
        {
            self.cancel_dock_drag()?;
            return Ok(matches!(m, WM_LBUTTONUP | WM_KEYDOWN));
        }
        if m == LEAVE {
            self.tracking = false;
            return Ok(true);
        }
        if !matches!(m, WM_MOUSEMOVE | WM_LBUTTONUP) {
            return Ok(false);
        }
        let (x, y) = point(msg.lParam);
        let k = self.v.screen.scale;
        let (x, y) = (x / k, y / k);
        if !d.moving && !d.crossed(x, y) {
            if m == WM_LBUTTONUP {
                self.finish_dock_drag(false)?;
                return Ok(self.v.hit(x, y) != Action::Dock(d.from));
            }
            return Ok(true);
        }
        if !d.moving {
            self.press = None;
            self.preview_press = None;
            self.v.drop_peek();
            self.v.lift(None)?;
            self.v.apps.clear_glow(&self.v.scene)?;
            let held = &self.v.icons[d.from];
            self.v.scene.raise(held)?;
            self.v.scene.magnify(held, 1.05, 72)?;
            d.moving = true;
        }
        let next = d.target(x, y);
        if next != d.to {
            d.to = next;
            self.preview_order(d)?;
        }
        self.dock_drag = Some(d);
        if m == WM_LBUTTONUP {
            self.finish_dock_drag(d.accepts(x, y))?;
        } else {
            let (left, top) = d.position(x);
            self.v
                .scene
                .slide(&mut self.v.icons[d.from], left, top, 0)?;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insertion_preview_is_stable_with_wrap_and_partial_rows() {
        for width in [936., 1024., 1440., 2560.] {
            let l = Layout::new(width, 840., Mode::Bar).with_pins(22);
            for from in 1..l.slots {
                let origin = l.icon(from);
                let mut d = Drag::new(l, from, origin.x + 16., origin.y + 18.);
                for to in 1..l.slots {
                    let a = l.icon(to);
                    d.to = d.target(a.x + 16., a.y + 18.);
                    assert_eq!(d.to, to);
                    let mut expected: Vec<_> = (0..l.slots).collect();
                    expected.remove(from);
                    expected.insert(to, from);
                    for (i, &source) in expected.iter().enumerate() {
                        assert_eq!(d.slot(source), i);
                    }
                    let (x, y) = d.position(a.x + 16.);
                    assert_eq!((x, y), (a.x + 2., a.y + 7.));
                }
            }
        }
    }

    #[test]
    fn touch_slop_and_off_dock_release_are_distinct() {
        let l = Layout::new(1440., 810., Mode::Bar);
        let a = l.icon(1);
        let d = Drag::new(l, 1, a.x, a.y);
        assert!(!d.crossed(a.x + 3., a.y + 2.));
        assert!(d.crossed(a.x + 5., a.y));
        assert!(d.accepts(a.x + 6., a.y));
        assert!(!d.accepts(a.x, a.y - 70.));
        assert!(!d.accepts(l.apps.x - 30., a.y));
        assert_eq!(d.target(l.icon(0).x, a.y), 1);
        assert_eq!(d.target(10_000., 10_000.), l.slots - 1);
    }
}
