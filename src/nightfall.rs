//! Nightfall uses one retained, native-resolution visual per moving detail.
//! The shell and these layers share a timeline on the Windows compositor.
//! Changing the song or the CPU reading updates the artwork, not its motion.
use super::*;
use crate::{model::State, panel, ui};

pub const PANEL_RADIUS: f32 = 31.;

pub(super) fn finish(comp: &Compositor, rim: bool) -> Result<CompositionBrush> {
    let gradient = comp.CreateLinearGradientBrush()?;
    gradient.SetStartPoint(v(0.12, 0.))?;
    gradient.SetEndPoint(v(0.85, 1.))?;
    let stops = if rim {
        [(0., 0x2cdeeeff), (0.53, 0x14ffffff), (1., 0x06c8daff)]
    } else {
        [(0., 0xaa192336), (0.58, 0xa4101622), (1., 0xb0201d2a)]
    };
    for (pos, argb) in stops {
        gradient.ColorStops()?.Append(
            &comp.CreateColorGradientStopWithOffsetAndColor(pos, dock_shape::color(argb))?,
        )?;
    }
    gradient.cast()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detail {
    Cover,
    Title,
    CompactCover,
    CompactTitle,
    Wifi,
    Bluetooth,
    Speaker,
    Clock,
    Usage,
    Trace,
}
impl Detail {
    // Pairs of local rectangles in the compact pill and the expanded page.
    fn frames(self) -> (Box2, Box2) {
        use Detail::*;
        match self {
            Cover => (b(5., 5., 32., 32.), ui::player_card(false)),
            Title => (b(48., 9.25, 207.4, 22.5), ui::player_title(false)),
            CompactCover => (b(5., 5., 32., 32.), ui::player_card(true)),
            CompactTitle => (b(48., 9.25, 134., 22.5), ui::player_title(true)),
            Wifi => (b(40., 6.5, 22., 22.), b(28., 82.5, 44., 44.)),
            Bluetooth => (b(70., 6.5, 22., 22.), b(228., 82.5, 44., 44.)),
            Speaker => (b(99., 5.5, 24., 24.), b(33., 163., 32., 32.)),
            Clock => (b(60., 5., 51., 24.), b(9., 11., 91.8, 43.2)),
            Usage => (b(30., 5., 39., 25.), b(30., 88., 96., 46.)),
            Trace => (b(70., 7., 29., 17.), b(130., 70., 238., 88.)),
        }
    }
    fn paint(self, c: &Canvas, s: &State) {
        let rect = b(0., 0., c.w, c.h);
        match self {
            Self::Cover | Self::CompactCover => ui::player_backdrop(c, s, rect),
            Self::Title | Self::CompactTitle => c.bold(
                &s.song.title,
                rect,
                if self == Self::Title { 17 } else { 16 },
                WHITE,
            ),
            Self::Clock => c.mid(&s.clock(), rect, 27, WHITE),
            Self::Usage => c.bold(&format!("{}%", s.stats.cpu), rect, 34, WHITE),
            Self::Trace => ui::graph(c, s, inset(rect, 2.), ui::load_color(s.stats.cpu), 2.2),
            Self::Wifi | Self::Bluetooth | Self::Speaker => panel::detail(c, &s.quick, self, rect),
        }
    }
}
#[derive(Clone)]
pub(super) struct Mark {
    kind: Detail,
    art: Layer,
    painted_cover: RefCell<std::sync::Weak<Picture>>,
}
impl Scene {
    pub fn today_details(&self, page: &mut Layer, s: &State) -> Result<()> {
        use Detail::*;
        let kinds: &[Detail] = if s.song.title.is_empty() {
            &[]
        } else if s.toast.is_some() {
            &[CompactCover, CompactTitle]
        } else {
            &[Cover, Title]
        };
        self.details(page, kinds)
    }

    // These are siblings of the page contents, inside the same moving clip.
    // They remain legible while the supporting rows dissolve underneath.
    pub fn details(&self, page: &mut Layer, kinds: &[Detail]) -> Result<()> {
        if page.marks.iter().map(|p| p.kind).eq(kinds.iter().copied()) {
            return Ok(());
        }
        let children = page.node.Children()?;
        for mark in page.marks.drain(..) {
            children.Remove(&mark.art.node)?;
        }
        for &kind in kinds {
            let (_, target) = kind.frames();
            let art = self.surface(target, 0., 1., Some(&page.node), false)?;
            art.content
                .SetCenterPoint(xyz(target.w * 0.5, target.h * 0.5, 0.))?;
            // The cover now fills the whole player. Keep it behind the layer
            // carrying the transport, caption and playback timeline.
            if matches!(kind, Detail::Cover | Detail::CompactCover) {
                children.Remove(&art.node)?;
                children.InsertBelow(&art.node, &page.content.Parent()?)?;
            }
            page.marks.push(Mark {
                kind,
                art,
                painted_cover: Default::default(),
            });
        }
        Ok(())
    }
    pub fn paint_details(&self, page: &Layer, s: &State) -> Result<()> {
        for mark in &page.marks {
            if matches!(mark.kind, Detail::Cover | Detail::CompactCover) {
                // A timeline update can reuse the entire full-resolution surface.
                let mut previous = mark.painted_cover.borrow_mut();
                let current = std::sync::Arc::downgrade(&s.song.backdrop);
                if previous.ptr_eq(&current) {
                    continue;
                }
                self.paint(&mark.art, |c| mark.kind.paint(c, s))?;
                *previous = current;
            } else {
                self.paint(&mark.art, |c| mark.kind.paint(c, s))?;
            }
        }
        Ok(())
    }
    pub fn speaker_detail(&self, page: &Layer, s: &State) -> Result<()> {
        if let Some(mark) = page.marks.iter().find(|m| m.kind == Detail::Speaker) {
            self.paint(&mark.art, |c| mark.kind.paint(c, s))?;
        }
        Ok(())
    }

    // Offset is measured from the page's top-left. The final scale is always
    // exactly one. No glyphs are resized after the animation completes.
    pub(super) fn travel(
        &self,
        page: &Layer,
        start: Box2,
        duration: i64,
        opening: bool,
    ) -> Result<()> {
        let end = page.bounds;
        let curve = Self::dock_curve(&self.comp, duration)?;
        let dx = start.x - end.x;
        let dy = start.y - end.y;
        let scale = (start.w / end.w).min(1.);
        let origin = xyz(dx + (start.w - scale * end.w) * 0.5, dy, 0.);
        let zero = xyz(0., 0., 0.);
        let going =
            |node: &SpriteVisual, prop: &HSTRING, from: Vector3, to: Vector3| -> Result<()> {
                let a = self.comp.CreateVector3KeyFrameAnimation()?;
                a.SetDuration(ms(duration))?;
                if opening {
                    a.InsertKeyFrame(0., from)?;
                }
                a.InsertKeyFrameWithEasingFunction(1., if opening { to } else { from }, &curve)?;
                node.StartAnimation(prop, &a)
            };
        for mark in &page.marks {
            let (small, big) = mark.kind.frames();
            // First move the page and each detail along exactly the same path.
            // Only the detail’s inner texture travels from the compact icon.
            // It lands in its final row before the labels become visible.
            let (from, correction) = projected_centers(origin, scale, dx, dy, small, big);
            let node = &mark.art.node;
            going(node, h!("Offset"), from, xyz(big.x, big.y, 0.))?;
            let align = self.comp.CreateVector3KeyFrameAnimation()?;
            align.SetDuration(ms(duration))?;
            if opening {
                align.InsertKeyFrame(0., correction)?;
                align.InsertKeyFrame(0.19, zero)?;
                align.InsertKeyFrame(1., zero)?;
            } else {
                align.InsertKeyFrame(0.61, zero)?;
                align.InsertKeyFrame(1., correction)?;
            }
            mark.art.content.StartAnimation(h!("Offset"), &align)?;
            // Hand the last few frames back to the compact label. Never
            // leave a duplicate icon or a stale graph in the closed pill.
            if !opening {
                let fade = self.comp.CreateScalarKeyFrameAnimation()?;
                fade.SetDuration(ms(duration))?;
                fade.InsertKeyFrame(0.78, 1.)?;
                fade.InsertKeyFrame(1., 0.)?;
                node.StartAnimation(h!("Opacity"), &fade)?;
            }
            going(
                &mark.art.content,
                h!("Scale"),
                xyz(small.w / big.w, small.h / big.h, 1.),
                xyz(1., 1., 1.),
            )?;
        }
        let face = &page.content;
        face.SetCenterPoint(zero)?;
        going(face, h!("Offset"), origin, zero)?;
        going(face, h!("Scale"), xyz(scale, scale, 1.), xyz(1., 1., 1.))?;
        let fade = self.comp.CreateScalarKeyFrameAnimation()?;
        fade.SetDuration(ms(duration))?;
        if opening {
            fade.InsertKeyFrame(0., 0.)?;
            fade.InsertKeyFrame(0.19, 0.)?;
            fade.InsertKeyFrame(0.46, 1.)?;
            fade.InsertKeyFrame(1., 1.)?;
        } else {
            fade.InsertKeyFrame(0.39, 0.)?;
            fade.InsertKeyFrame(1., 0.)?;
        }
        face.StartAnimation(h!("Opacity"), &fade)
    }
}

fn projected_centers(
    origin: Vector3,
    scale: f32,
    dx: f32,
    dy: f32,
    small: Box2,
    big: Box2,
) -> (Vector3, Vector3) {
    let x = big.x + big.w * 0.5;
    let y = big.y + big.h * 0.5;
    let cx = origin.X + scale * x;
    let cy = origin.Y + scale * y;
    (
        xyz(cx - big.w * 0.5, cy - big.h * 0.5, 0.),
        xyz(
            dx + small.x + small.w * 0.5 - cx,
            dy + small.y + small.h * 0.5 - cy,
            0.,
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use Detail::*;
    #[test]
    fn details_fit_both_endpoints() {
        for (k, sw, sh, w, h) in [
            (Cover, 324., 42., 416., 700.),
            (Title, 324., 42., 416., 700.),
            (CompactCover, 324., 42., 416., 700.),
            (CompactTitle, 324., 42., 416., 700.),
            (Wifi, 130., 35., 422., 478.),
            (Bluetooth, 130., 35., 422., 478.),
            (Speaker, 130., 35., 422., 478.),
            (Clock, 204., 35., 388., 536.),
            (Usage, 110., 35., 396., 432.),
            (Trace, 110., 35., 396., 432.),
        ] {
            let (a, b) = k.frames();
            let dx = 123.;
            let dy = h - sh;
            let (from, delta) = projected_centers(xyz(dx, dy, 0.), sw / w, dx, dy, a, b);
            assert!((from.X + delta.X + b.w * 0.5 - (dx + a.x + a.w * 0.5)).abs() < 0.001);
            assert!((from.Y + delta.Y + b.h * 0.5 - (dy + a.y + a.h * 0.5)).abs() < 0.001);
            for n in 0..=60 {
                let t = n as f32 / 60.;
                let scale = (1. - t) * sw / w + t;
                let cx = from.X * (1. - t) + b.x * t + b.w * 0.5;
                let cy = from.Y * (1. - t) + b.y * t + b.h * 0.5;
                assert!((cx - (dx * (1. - t) + scale * (b.x + b.w * 0.5))).abs() < 0.001);
                assert!((cy - (dy * (1. - t) + scale * (b.y + b.h * 0.5))).abs() < 0.001);
            }
            for (r, width, height) in [(a, sw, sh), (b, w, h)] {
                assert!(
                    r.x >= 0. && r.x + r.w <= width && r.y >= 0. && r.y + r.h <= height,
                    "{k:?}: {r:?}"
                );
            }
        }
    }
}
