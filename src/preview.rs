//! Live window previews. The compositor owns the frame and text. DWM owns
//! each live thumbnail. One time sample drives both, plus the input geometry.
use super::*;
use std::{
    sync::mpsc::{sync_channel, SyncSender},
    time::Duration,
};
use windows::Win32::System::LibraryLoader::GetProcAddress;

#[derive(Default)]
pub(super) struct Clock {
    tx: Option<SyncSender<u32>>,
    pub(super) waiting: bool,
}
impl Clock {
    fn start(hwnd: HWND) -> Option<SyncSender<u32>> {
        let handle = hwnd.0 as usize;
        let (tx, rx) = sync_channel(1);
        std::thread::Builder::new()
            .name("glint-frame".into())
            .spawn(move || {
                // Resolve the Windows 11 clock lazily. Older versions still run
                // the dock using DwmFlush. Never hold up input on either call.
                type Wait = unsafe extern "system" fn(u32, *const HANDLE, u32) -> u32;
                let wait: Option<Wait> = unsafe {
                    GetModuleHandleW(w!("dcomp.dll"))
                        .ok()
                        .and_then(|module| {
                            GetProcAddress(module, s!("DCompositionWaitForCompositorClock"))
                        })
                        .map(|f| {
                            std::mem::transmute::<unsafe extern "system" fn() -> isize, Wait>(f)
                        })
                };
                while let Ok(msg) = rx.recv() {
                    let began = Instant::now();
                    unsafe {
                        if let Some(wait) = wait {
                            wait(0, std::ptr::null(), 28);
                        } else {
                            let _ = DwmFlush();
                        }
                        // A sleeping or unavailable display can return immediately.
                        if began.elapsed() < Duration::from_micros(900) {
                            std::thread::sleep(Duration::from_millis(4));
                        }
                        if PostMessageW(Some(HWND(handle as _)), msg, WPARAM(0), LPARAM(0)).is_err()
                        {
                            break;
                        }
                    }
                }
            })
            .ok()?;
        Some(tx)
    }
    pub(super) fn request(&mut self, hwnd: HWND) -> bool {
        self.request_msg(hwnd, FRAME_READY)
    }
    pub(super) fn request_msg(&mut self, hwnd: HWND, msg: u32) -> bool {
        if self.waiting {
            return true;
        }
        if self.tx.is_none() {
            self.tx = Self::start(hwnd);
        }
        self.waiting = self.tx.as_ref().is_some_and(|tx| tx.try_send(msg).is_ok());
        if !self.waiting {
            self.tx = None;
        }
        self.waiting
    }
}

fn page_target(l: Layout, slot: usize, count: usize, page: usize, width: f32) -> Box2 {
    let h = match count {
        0 => 36.,
        1..=5 => 188.,
        _ => 226.,
    };
    let w = ui::preview_width(count, page);
    // A short last page folds in from both sides. Keep the page controls
    // under the pointer, even if the full row was clamped at a screen edge.
    let full = ui::preview_width(count, 0);
    let max_x = (width - full - 12.).max(12.);
    let x = if width >= full + 24. {
        (l.icon(slot).x + 16. - full * 0.5).clamp(12., max_x) + (full - w) * 0.5
    } else {
        let local_max = (width - w - 12.).max(12.);
        (l.icon(slot).x + 16. - w * 0.5).clamp(12., local_max)
    };
    b(x, (l.apps.y - h - 23.).max(8.), w, h)
}

#[derive(Clone, Copy)]
struct Slide {
    from: Box2,
    to: Box2,
    duration: f32,
}
impl Slide {
    fn new(from: Box2, to: Box2, animate: bool) -> Self {
        let distance = ((from.x + from.w * 0.5) - (to.x + to.w * 0.5)).abs();
        let resize = (from.w - to.w).abs().max((from.h - to.h).abs());
        let duration = if !animate {
            0.
        } else if resize > 0. {
            (110. + resize * 0.038).min(146.)
        } else {
            // Even a full 44-DIP Orbit step settles within 3 DIP by 50 ms.
            (76. + distance * 0.16).min(115.)
        };
        Self { from, to, duration }
    }
    fn sample(self, elapsed: f32) -> (Box2, f32) {
        if elapsed >= self.duration {
            return (self.to, 1.);
        }
        let t = (elapsed / self.duration).clamp(0., 1.);
        let k = 1. - (1. - t).powi(3);
        (interpolate(self.from, self.to, k), k)
    }
    fn envelope(self) -> Box2 {
        let (a, z) = (self.from, self.to);
        let (x, y) = (a.x.min(z.x), a.y.min(z.y));
        b(
            x,
            y,
            (a.x + a.w).max(z.x + z.w) - x,
            (a.y + a.h).max(z.y + z.h) - y + 23.,
        )
    }
}
// The preview remains reachable as it catches up to a quickly moving cursor.
// Only its visible footprint and a short link to the source slot accept input.
#[derive(Clone, Copy)]
pub(super) struct Footprint {
    frame: Box2,
    gap: Box2,
}
impl Footprint {
    fn new(frame: Box2, icon: Box2) -> Self {
        let x = frame.x.min(icon.x);
        let right = (frame.x + frame.w).max(icon.x + icon.w);
        let y = frame.y + frame.h;
        Self {
            frame,
            // Layout::icon includes five DIPs of hover padding above the
            // strip. Cover the entire gap to the first row, including that
            // padding, but never cover adjacent controls or a lower row.
            gap: b(x, y, right - x, (icon.y + 5. - y).clamp(0., 23.)),
        }
    }
    pub(super) fn has(self, x: f32, y: f32) -> bool {
        self.frame.round_hit(x, y, PREVIEW_RADIUS) || self.gap.has(x, y)
    }
}
pub(super) fn projection(
    size: (i32, i32),
    cell: Box2,
    clip: Box2,
    scale: f32,
) -> Option<(RECT, RECT)> {
    if cell.w <= 0. || cell.h <= 0. || scale <= 0. || size.0 <= 0 || size.1 <= 0 {
        return None;
    }
    let (sw, sh) = (size.0 as f32, size.1 as f32);
    let factor = (cell.w / sw).min(cell.h / sh);
    let (w, h) = (sw * factor, sh * factor);
    let (x, y) = (cell.x + (cell.w - w) * 0.5, cell.y + (cell.h - h) * 0.5);
    let (l, t) = (x.max(clip.x), y.max(clip.y));
    let (r, d) = ((x + w).min(clip.x + clip.w), (y + h).min(clip.y + clip.h));
    if l >= r || t >= d {
        return None;
    }
    let px = |v: f32| (v * scale).round() as i32;
    let src = |delta: f32, max: i32| ((delta / factor).round() as i32).clamp(0, max);
    let dst = RECT {
        left: px(l),
        top: px(t),
        right: px(r),
        bottom: px(d),
    };
    let original = RECT {
        left: src(l - x, size.0),
        top: src(t - y, size.1),
        right: src(r - x, size.0),
        bottom: src(d - y, size.1),
    };
    let ok = |v: RECT| v.left < v.right && v.top < v.bottom;
    (ok(dst) && ok(original)).then_some((original, dst))
}
fn interpolate(a: Box2, z: Box2, k: f32) -> Box2 {
    let mix = |x, y| x + (y - x) * k;
    b(mix(a.x, z.x), mix(a.y, z.y), mix(a.w, z.w), mix(a.h, z.h))
}
fn fit(frame: Box2, page: Box2, cell: Box2) -> Box2 {
    let k = (frame.w / page.w).min(frame.h / page.h).min(1.);
    b(
        frame.x + (frame.w - page.w * k) * 0.5 + (cell.x - page.x) * k,
        frame.y + (frame.h - page.h * k) * 0.5 + (cell.y - page.y) * k,
        cell.w * k,
        cell.h * k,
    )
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Label,
    Footer,
    Window { hwnd: HWND, pid: u32 },
}
impl Kind {
    fn of(w: &shell::Window) -> Self {
        Self::Window {
            hwnd: w.hwnd,
            pid: w.pid,
        }
    }
}
struct Card {
    kind: Kind,
    index: usize,
    layer: Layer,
    thumb: Option<shell::Thumb>,
    hits: ui::Hits,
    from: Box2,
    now: Box2,
    hot: Option<Action>,
    arriving: bool,
}
impl Card {
    fn paint(
        &mut self,
        scene: &Scene,
        s: &State,
        app: &shell::Item,
        wins: &[shell::Window],
        page: usize,
    ) -> Result<()> {
        let hot = match s.hot {
            Action::Preview(i) | Action::CloseWin(i) if i == self.index => s.hot,
            Action::PreviewPage(_) if self.kind == Kind::Footer => s.hot,
            _ => Action::None,
        };
        if self.hot == Some(hot) {
            return Ok(());
        }
        scene.paint(&self.layer, |c| match self.kind {
            Kind::Window { .. } => ui::preview_card(
                c,
                s,
                &mut self.hits,
                app,
                wins,
                self.index,
                self.thumb.is_some(),
            ),
            Kind::Label => c.mid(&app.name, b(9., 0., c.w - 18., c.h), 14, WHITE),
            Kind::Footer => ui::preview_footer(c, s, &mut self.hits, wins.len(), page),
        })?;
        self.hot = Some(hot);
        Ok(())
    }
    fn place(&mut self, plate: &Plate, frame: Box2, k: f32, scale: f32) -> Result<bool> {
        let pos = interpolate(self.from, self.layer.bounds, k);
        let ratio = if self.layer.bounds.w > 0. {
            pos.w / self.layer.bounds.w
        } else {
            1.
        };
        let alpha = if self.arriving {
            0.80 + 0.20 * (k * 1.5).min(1.)
        } else {
            1.
        };
        plate.position(&self.layer, pos, alpha)?;
        self.now = pos;
        let mut lost = false;
        if let Some(thumb) = &mut self.thumb {
            let cell = b(
                pos.x + 14. * ratio,
                pos.y + 49. * ratio,
                204. * ratio,
                120. * ratio,
            );
            if thumb
                .place(cell, inset(frame, 7.), scale, (alpha * 255.).round() as u8)
                .is_err()
            {
                self.thumb = None;
                self.hot = None;
                lost = true;
            }
        }
        Ok(lost)
    }
    fn hit(&self, x: f32, y: f32) -> Option<Action> {
        if !self.now.has(x, y) || self.now.w < 1. {
            return None;
        }
        let inverse = self.layer.bounds.w / self.now.w;
        let (x, y) = ((x - self.now.x) * inverse, (y - self.now.y) * inverse);
        self.hits
            .iter()
            .rev()
            .find(|(r, _)| r.has(x, y))
            .map(|v| v.1)
    }
}

pub(super) struct Peek {
    pub(super) presented: Instant,
    pub(super) slot: usize,
    pub(super) page: usize,
    pub(super) wins: Vec<shell::Window>,
    pub(super) key: GroupKey,
    pub(super) frame: Box2,
    plate: Plate,
    cards: Vec<Card>,
    slide: Slide,
    source: Box2,
}
impl Peek {
    pub(super) fn contact(&self, x: f32, y: f32) -> Option<(HWND, u32, bool)> {
        let (i, close) = match self.hit(x, y)? {
            Action::Preview(i) => (i, false),
            Action::CloseWin(i) => (i, true),
            _ => return None,
        };
        self.wins.get(i).map(|w| (w.hwnd, w.pid, close))
    }
    pub(super) fn aligned(&self, l: Layout) -> bool {
        self.source == l.icon(self.slot)
    }
    pub(super) fn envelope(&self) -> Box2 {
        self.slide.envelope()
    }
    pub(super) fn footprint(&self) -> Footprint {
        Footprint::new(self.frame, self.source)
    }
    pub(super) fn hit(&self, x: f32, y: f32) -> Option<Action> {
        self.frame.round_hit(x, y, PREVIEW_RADIUS).then(|| {
            self.cards
                .iter()
                .rev()
                .find_map(|card| card.hit(x, y))
                .unwrap_or(Action::None)
        })
    }
    fn present(&mut self, scale: f32, now: Instant) -> Result<(bool, bool)> {
        let elapsed = now.saturating_duration_since(self.presented).as_secs_f32() * 1000.;
        let (frame, k) = self.slide.sample(elapsed);
        self.frame = frame;
        self.plate.frame(frame)?;
        let mut dirty = false;
        for card in &mut self.cards {
            dirty |= card.place(&self.plate, frame, k, scale)?;
        }
        PREVIEW_HIT.set(Some(self.footprint()));
        Ok((elapsed < self.slide.duration, dirty))
    }
}
// Stable window identity lets a surviving card slide to its new index. A
// new neighbor begins at the gap between survivors. When switching apps,
// fit the whole incoming row into the existing frame and grow it uniformly.
fn row_plan(
    area: Box2,
    from: Box2,
    indices: &[(Kind, usize)],
    old: &[(Kind, Box2)],
    pad: f32,
) -> Vec<(Kind, usize, Box2, Box2)> {
    let retained = indices
        .iter()
        .any(|(id, _)| old.iter().any(|(k, _)| id == k));
    let mut insert = from.x + 6.;
    indices
        .iter()
        .enumerate()
        .map(|(j, &(id, index))| {
            let end = b(area.x + 6. + pad + j as f32 * 234., area.y, 234., 188.);
            let start = if let Some((_, cell)) = old.iter().find(|(k, _)| *k == id) {
                insert = cell.x + cell.w;
                *cell
            } else if retained {
                b(insert, from.y + from.h.min(188.) * 0.5, 0., 0.)
            } else {
                fit(from, area, end)
            };
            (id, index, start, end)
        })
        .collect()
}
impl View {
    pub(super) fn drop_peek(&mut self) {
        self.cancel_preview();
        self.cancel(DISMISS);
        self.cancel(FRAME_FALLBACK);
        PREVIEW_HIT.set(None);
        if self.peek.take().is_some() {
            self.region(false);
        }
    }
    pub(super) fn preview(&mut self, s: &State, i: usize) -> Result<()> {
        self.preview_page(s, i, 0)
    }
    pub(super) fn preview_page(&mut self, s: &State, i: usize, page: usize) -> Result<()> {
        self.cancel_preview();
        self.cancel(DISMISS);
        let Some(group) = s.group(i) else {
            self.drop_peek();
            return Ok(());
        };
        let wins: Vec<_> = group
            .wins
            .iter()
            .map(|&idx| &s.wins[idx])
            .filter(|w| w.alive())
            .cloned()
            .collect();
        if wins.is_empty() && group.catalog().is_none() {
            self.drop_peek();
            return Ok(());
        }
        let page = page.min(wins.len().saturating_sub(1) / 5);
        let area = page_target(self.layout, i, wins.len(), page, self.screen.width());
        let previous = self.peek.take();
        let animate = self.scene.motion && previous.is_some();
        let (plate, from, mut pool, prev_multi, prev_wins) = if let Some(p) = previous {
            (p.plate, p.frame, p.cards, p.wins.len() > 1, p.wins)
        } else {
            (Plate::new(&self.scene)?, area, vec![], false, vec![])
        };
        let old: Vec<_> = pool.iter().map(|c| (c.kind, c.now)).collect();
        let indices: Vec<_> = wins
            .iter()
            .enumerate()
            .skip(page * 5)
            .take(5)
            .map(|(i, w)| (Kind::of(w), i))
            .collect();
        let mut plan = row_plan(
            area,
            from,
            &indices,
            &old,
            ui::preview_inset(wins.len(), page),
        );
        if wins.is_empty() {
            plan.push((Kind::Label, usize::MAX, fit(from, area, area), area));
        } else if wins.len() > 5 {
            let end = b(area.x + area.w * 0.5 - 150., area.y + 187., 300., 31.);
            let start = old
                .iter()
                .find(|(id, _)| *id == Kind::Footer)
                .map(|(_, a)| *a)
                .unwrap_or_else(|| b(from.x + from.w * 0.5, from.y + from.h, 0., 0.));
            plan.push((Kind::Footer, usize::MAX, start, end));
        }
        let multi = wins.len() > 1;
        let mut cards = Vec::with_capacity(plan.len());
        for (kind, index, start, end) in plan {
            // Recycle surfaces across applications, but never reassign a
            // thumbnail that still belongs to a visible window.
            let reuse = pool.iter().position(|c| c.kind == kind).or_else(|| {
                pool.iter().position(|c| {
                    c.layer.bounds.w == end.w
                        && c.layer.bounds.h == end.h
                        && !indices.iter().any(|(k, _)| *k == c.kind)
                })
            });
            let (mut layer, mut thumb, keep, hits, hot) = if let Some(i) = reuse {
                let old = pool.swap_remove(i);
                let keep = old.kind == kind;
                let unchanged = keep
                    && old.index == index
                    && prev_multi == multi
                    && matches!(kind, Kind::Window { .. })
                    && prev_wins
                        .get(old.index)
                        .zip(wins.get(index))
                        .is_some_and(|(a, b)| a.name == b.name);
                (
                    old.layer,
                    old.thumb,
                    keep,
                    if unchanged { old.hits } else { vec![] },
                    if unchanged { old.hot } else { None },
                )
            } else {
                (plate.page(&self.scene, end)?, None, false, vec![], None)
            };
            layer.bounds = end;
            if let Kind::Window { hwnd, .. } = kind {
                if !keep || thumb.is_none() {
                    thumb = shell::Thumb::new(self.hwnd, hwnd).ok();
                } else if let Some(t) = &mut thumb {
                    t.refresh_size();
                }
            }
            cards.push(Card {
                kind,
                index,
                layer,
                thumb,
                hits,
                from: start,
                now: start,
                hot,
                arriving: animate && !keep,
            });
        }
        for old in pool {
            plate.discard(&old.layer);
        }
        self.peek = Some(Peek {
            presented: Instant::now(),
            slot: i,
            page,
            wins,
            key: group.key.clone(),
            frame: from,
            plate,
            cards,
            slide: Slide::new(from, area, animate),
            source: self.layout.icon(i),
        });
        self.paint_preview(s)?;
        self.region(false);
        self.advance_preview(s)
    }
    pub(super) fn paint_preview(&mut self, s: &State) -> Result<()> {
        if let Some(p) = &mut self.peek {
            if let Some(g) = s.group(p.slot).filter(|g| g.key == p.key) {
                for c in &mut p.cards {
                    c.paint(&self.scene, s, g.item(s), &p.wins, p.page)?;
                }
            }
        }
        Ok(())
    }
    pub(super) fn animate_preview(&mut self, s: &State) -> Result<()> {
        self.frames.waiting = false;
        self.advance_preview(s)
    }
    fn advance_preview(&mut self, s: &State) -> Result<()> {
        let mut dirty = false;
        if let Some(p) = &mut self.peek {
            let (more, lost) = p.present(self.screen.scale, Instant::now())?;
            dirty = lost;
            if more && !self.frames.request(self.hwnd) {
                self.timer(FRAME_FALLBACK, 10);
            }
        }
        if dirty {
            self.paint_preview(s)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn target(l: Layout, slot: usize, count: usize, width: f32) -> Box2 {
        page_target(l, slot, count, 0, width)
    }
    #[test]
    fn short_pages_keep_the_arrows_stationary_without_four_empty_slots() {
        let l = Layout::new(1440., 807., Mode::Bar);
        for i in 1..=9 {
            let full = page_target(l, i, 6, 0, 1440.);
            let last = page_target(l, i, 6, 1, 1440.);
            assert_eq!(last.x + last.w / 2., full.x + full.w / 2.);
            assert_eq!(last.w, 312.);
            assert_eq!(last.y, full.y);
            assert_eq!(ui::preview_inset(6, 1), 33.);
            assert_eq!(page_target(l, i, 7, 1, 1440.).w, 480.);
            assert_eq!(page_target(l, i, 13, 2, 1440.).w, 714.);
        }
    }

    #[test]
    fn retargeting_starts_at_the_visible_frame_and_reverses_immediately() {
        let l = Layout::new(1440., 807., Mode::Bar);
        let a = target(l, 1, 1, 1440.);
        let b = target(l, 5, 1, 1440.);
        let first = Slide::new(a, b, true);
        let mid = first.sample(19.).0;
        assert!(mid.x > a.x && mid.x < b.x);
        let reverse = Slide::new(mid, a, true);
        assert_eq!(reverse.sample(0.).0, mid);
        assert!(reverse.sample(4.).0.x < mid.x);
        assert_eq!(reverse.sample(120.).0, a);
        assert_eq!(Slide::new(b, a, false).sample(0.), (a, 1.));
    }
    #[test]
    fn switching_window_counts_is_bounded_monotonic_and_instant_with_motion_off() {
        for width in [1420., 1440., 1536., 1920., 2560.] {
            let l = Layout::new(width, 807., Mode::Bar).with_pins(18);
            for from in 0..8 {
                for to in 0..8 {
                    let a = target(l, 1, from, width);
                    let z = target(l, 18, to, width);
                    let slide = Slide::new(a, z, true);
                    assert_eq!(slide.sample(0.).0, a);
                    assert_eq!(slide.sample(150.), (z, 1.));
                    assert_eq!(Slide::new(a, z, false).sample(0.), (z, 1.));
                    let mut last = a;
                    for ms in 1..=150 {
                        let (now, blend) = slide.sample(ms as f32);
                        assert!((0.0..=1.0).contains(&blend));
                        assert!(now.x >= 11.99 && now.x + now.w <= width - 11.99 && now.y >= 8.);
                        assert!((now.y + now.h - (l.apps.y - 23.)).abs() < 0.001);
                        assert!((now.w - z.w).abs() <= (last.w - z.w).abs() + 0.001);
                        assert!((now.h - z.h).abs() <= (last.h - z.h).abs() + 0.001);
                        assert!(slide.envelope().has(now.x + 0.1, now.y + 0.1));
                        assert!(slide
                            .envelope()
                            .has(now.x + now.w - 0.1, now.y + now.h - 0.1));
                        last = now;
                    }
                }
            }
        }
    }
    #[test]
    fn short_slide_is_responsive_at_60_and_120_hz() {
        let l = Layout::new(1440., 807., Mode::Bar);
        let a = target(l, 1, 1, 1440.);
        let z = target(l, 2, 1, 1440.);
        let slide = Slide::new(a, z, true);
        assert!(slide.sample(8.33).0.x > a.x + 6.);
        assert!(slide.sample(16.67).0.x > a.x + 13.);
        assert!(slide.sample(50.).0.x > z.x - 3.);
        assert_eq!(slide.sample(100.), (z, 1.));
        let mut now = a;
        for i in 2..=8 {
            let next = target(l, i, 1, 1440.);
            let last = now;
            now = Slide::new(now, next, true).sample(16.67).0;
            assert!(now.x > last.x && now.x < next.x);
        }
        let recovered = Slide::new(now, a, true);
        assert_eq!(recovered.sample(120.).0, a);
    }
    #[test]
    fn clip_crops_instead_of_stretching() {
        let box1 = b(0., 0., 200., 100.);
        let (src, dst) = projection((1000, 500), box1, b(50., 10., 100., 60.), 2.).unwrap();
        assert_eq!(
            (src.left, src.top, src.right, src.bottom),
            (250, 50, 750, 350)
        );
        assert_eq!(
            (dst.left, dst.top, dst.right, dst.bottom),
            (100, 20, 300, 140)
        );
        assert!(projection((100, 50), box1, b(-200., 0., 20., 35.), 1.).is_none());
        let (src, dst) = projection((600, 1200), box1, box1, 1.).unwrap();
        assert_eq!(
            (src.left, src.top, src.right, src.bottom),
            (0, 0, 600, 1200)
        );
        assert_eq!(
            (dst.left, dst.top, dst.right, dst.bottom),
            (75, 0, 125, 100)
        );
    }
    #[test]
    fn live_rectangles_stay_inside_resizing_frame_at_fractional_dpi() {
        let l = Layout::new(1440., 807., Mode::Bar);
        let large = target(l, 9, 6, 1440.);
        let slide = Slide::new(target(l, 1, 0, 1440.), large, true);
        for scale in [0.75, 1., 1.25, 1.5, 1.75, 2., 2.5] {
            for ms in 0..=150 {
                let (frame, k) = slide.sample(ms as f32);
                for i in 0..5 {
                    let z = b(large.x + 6. + i as f32 * 234., large.y, 234., 188.);
                    let art = interpolate(fit(slide.from, large, z), z, k);
                    let m = art.w / 234.;
                    let cell = b(art.x + 14. * m, art.y + 49. * m, 204. * m, 120. * m);
                    if let Some((s, d)) = projection((1536, 864), cell, inset(frame, 7.), scale) {
                        assert!(s.left >= 0 && s.right <= 1536 && s.top >= 0 && s.bottom <= 864);
                        assert!(
                            d.left as f32 >= frame.x * scale && d.top as f32 >= frame.y * scale
                        );
                        assert!(d.right as f32 <= (frame.x + frame.w) * scale);
                        assert!(d.bottom as f32 <= (frame.y + frame.h) * scale);
                    }
                }
            }
        }
    }
    fn identities(ids: &[u32]) -> Vec<(Kind, usize)> {
        ids.iter()
            .enumerate()
            .map(|(index, &pid)| {
                (
                    Kind::Window {
                        hwnd: HWND(pid as usize as _),
                        pid,
                    },
                    index,
                )
            })
            .collect()
    }
    #[test]
    fn survivors_keep_position_and_new_windows_expand_into_their_own_space() {
        let l = Layout::new(1440., 807., Mode::Bar);
        let large = target(l, 4, 3, 1440.);
        let two = target(l, 4, 2, 1440.);
        let id = identities(&[1, 2, 3]);
        let old: Vec<_> = row_plan(large, large, &id, &[], 0.)
            .into_iter()
            .map(|(id, _, _, end)| (id, end))
            .collect();
        let removed = row_plan(two, large, &identities(&[1, 3]), &old, 0.);
        assert_eq!(removed[0].2, old[0].1);
        assert_eq!(removed[1].2, old[2].1);
        let fewer: Vec<_> = removed.iter().map(|&(id, _, _, end)| (id, end)).collect();
        let added = row_plan(large, two, &id, &fewer, 0.);
        assert_eq!(added[1].2.w, 0.);
        for plan in [&added, &removed] {
            for t in 0..=120 {
                let k = t as f32 / 120.;
                let mut right = 0.;
                for &(_, _, a, z) in plan {
                    let rect = interpolate(a, z, k);
                    assert!(rect.x + 0.001 >= right);
                    assert!((rect.h * 234. - rect.w * 188.).abs() < 0.01);
                    right = rect.x + rect.w;
                }
            }
        }
    }
    #[test]
    fn travel_corridor_ends_at_dock_and_misses_the_swept_rectangle() {
        let frame = b(100., 130., 246., 188.);
        let icon = b(515., 341., 32., 35.);
        let hit = Footprint::new(frame, icon);
        assert!(hit.has(icon.x + 16., 333.));
        assert!(hit.has(frame.x + 30., frame.y + 25.));
        assert!(!hit.has(frame.x + 1., frame.y + 1.));
        assert!(!hit.has(icon.x + 16., 220.));
        assert!(!hit.has(icon.x + 16., 350.));
    }
    #[test]
    fn diagonal_paths_into_a_moving_preview_have_no_dead_strip() {
        let l = Layout::new(1440., 807., Mode::Bar);
        let p = target(l, 1, 1, 1440.);
        let i = l.icon(9);
        let area = Footprint::new(p, i);
        for step in 0..=22 {
            let t = step as f32 / 23.;
            assert!(area.has(
                p.x + 84. + (i.x + 16. - p.x - 84.) * t,
                p.y + p.h + step as f32
            ));
        }
        assert!(!area.has(i.x + 16., l.apps.y));
    }
    #[test]
    fn page_target_never_panics_on_narrow_screens() {
        for width in [380., 853., 960., 1080., 1097., 1200., 1205., 1206., 1440.] {
            let l = Layout::new(width, 807., Mode::Bar).with_pins(15);
            for count in [0usize, 1, 3, 5, 7, 12] {
                for page in 0..count.div_ceil(5).max(1) {
                    let r = page_target(l, 1, count, page, width);
                    assert!(r.x.is_finite() && r.y >= 8. && r.w > 0. && r.h > 0.);
                }
            }
        }
    }
}
