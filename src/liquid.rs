//! A single continuous contour rises from the control, pinches free and
//! becomes a rounded card. Identical cubic topology lets Windows Composition
//! interpolate the native paths between poses at the monitor's refresh rate.
use super::*;
use std::time::Instant;
use windows::{
    Graphics::{IGeometrySource2D, IGeometrySource2D_Impl},
    Win32::System::WinRT::Graphics::Direct2D::{
        IGeometrySource2DInterop, IGeometrySource2DInterop_Impl,
    },
};

#[path = "membrane.rs"]
mod membrane;
pub(super) use membrane::Membrane;

type Curve = [Vector2; 3];
#[derive(Clone)]
struct Contour {
    start: Vector2,
    curves: Vec<Curve>,
}

impl Contour {
    fn mirrored(cx: f32, cy: f32, top: f32, right: &[Curve]) -> Self {
        let start = v(0., top);
        let mut all = right.to_vec();
        let reflect = |p: Vector2| v(-p.X, p.Y);
        for i in (0..right.len()).rev() {
            let prev = if i == 0 { start } else { right[i - 1][2] };
            all.push([reflect(right[i][1]), reflect(right[i][0]), reflect(prev)]);
        }
        for pts in &mut all {
            for p in pts {
                p.X += cx;
                p.Y += cy;
            }
        }
        Self {
            start: v(cx, cy + top),
            curves: all,
        }
    }
    fn card(cx: f32, base: f32, w: f32, h: f32, r: f32) -> Self {
        let x = w * 0.5;
        let r = r.min(x).min(h * 0.5);
        let k = r * 0.552_284_8;
        let a = x - r;
        Self::mirrored(
            cx,
            base,
            -h,
            &[
                [v(a * 0.4, -h), v(a * 0.75, -h), v(a, -h)],
                [v(a + k, -h), v(x, -h + r - k), v(x, -h + r)],
                [
                    v(x, -h + r + (h - r * 2.) / 3.),
                    v(x, -r - (h - r * 2.) / 3.),
                    v(x, -r),
                ],
                [v(x, -r + k), v(a + k, 0.), v(a, 0.)],
                [v(a * 0.85, 0.), v(a * 0.66, 0.), v(a * 0.5, 0.)],
                [v(a * 0.34, 0.), v(a * 0.15, 0.), v(0., 0.)],
            ],
        )
    }
    fn bud(cx: f32, y: f32, height: f32, half: f32, neck: f32, seam: f32) -> Self {
        let lo = -seam;
        let hi = -height;
        let d = height - seam;
        let span = half - neck;
        Self::mirrored(
            cx,
            y,
            hi,
            &[
                [
                    v(half * 0.12, hi),
                    v(half * 0.23, hi + 0.003 * d),
                    v(half * 0.34, hi + 0.024 * d),
                ],
                [
                    v(half * 0.72, hi + 0.096 * d),
                    v(half, hi + 0.25 * d),
                    v(half, hi + 0.46 * d),
                ],
                [
                    v(half, hi + 0.479 * d),
                    v(half, hi + 0.491 * d),
                    v(half, hi + 0.51 * d),
                ],
                [
                    v(half, hi + 0.715 * d),
                    v(neck + span * 0.63, hi + 0.808 * d),
                    v(neck + span * 0.32, hi + 0.874 * d),
                ],
                [
                    v(neck + span * 0.11, hi + 0.917 * d),
                    v(neck, hi + 0.956 * d),
                    v(neck, lo + 0.98),
                ],
                [
                    v(neck * 0.67, lo + 0.98),
                    v(neck * 0.33, lo + 0.98),
                    v(0., lo + 0.98),
                ],
            ],
        )
    }
    fn geometry(&self, factory: &ID2D1Factory) -> Result<ID2D1Geometry> {
        unsafe {
            let path = factory.CreatePathGeometry()?;
            let sink = path.Open()?;
            sink.BeginFigure(self.start, D2D1_FIGURE_BEGIN_FILLED);
            for pts in &self.curves {
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: pts[0],
                    point2: pts[1],
                    point3: pts[2],
                });
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close()?;
            path.cast()
        }
    }
    fn path(self) -> Result<CompositionPath> {
        let source: IGeometrySource2D = Outline(self).into();
        CompositionPath::Create(&source)
    }
}

// Store only immutable coordinates in the WinRT object. The compositor can
// request the path on another thread using its own Direct2D factory.
#[implement(IGeometrySource2D, IGeometrySource2DInterop)]
struct Outline(Contour);
impl IGeometrySource2D_Impl for Outline_Impl {}
impl IGeometrySource2DInterop_Impl for Outline_Impl {
    fn GetGeometry(&self) -> Result<ID2D1Geometry> {
        let f: ID2D1Factory = unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, None)? };
        self.0.geometry(&f)
    }
    fn TryGetGeometryUsingFactory(&self, factory: Ref<'_, ID2D1Factory>) -> Result<ID2D1Geometry> {
        self.0.geometry(factory.ok()?)
    }
}

pub(super) struct Wave {
    pub(super) node: ShapeVisual,
    pub(super) target: SpriteVisual,
    source: SpriteVisual,
    drop: Droplet,
    anchor: Box2,
    size: f32,
    continued: bool,
    start: Instant,
    motion: Timing,
}
impl Wave {
    pub(super) fn recent(&self) -> bool {
        self.motion.open
            && self.start.elapsed().as_millis() < (self.motion.duration * 79 / 100) as u128
    }
    fn rewind(&mut self, scene: &Scene, target: &Layer, source: &Layer) -> Result<bool> {
        if !self.recent() || self.target != target.node || self.source != source.node {
            return Ok(false);
        }
        let Some(skin) = &source.skin else {
            return Ok(false);
        };
        const RATE: f32 = 1.55;
        let mut controls = vec![
            self.node.TryGetAnimationController(h!("Opacity"))?,
            target.node.TryGetAnimationController(h!("Opacity"))?,
            target.node.TryGetAnimationController(h!("Offset"))?,
            target.node.TryGetAnimationController(h!("Scale"))?,
        ];
        if let Some(clip) = &target.mask {
            controls.push(clip.TryGetAnimationController(h!("CornerRadius"))?);
        }
        // Reversing an implicit first key would restore a half-stretched
        // pill if a second press arrived during the previous landing. In
        // that case, finish the remaining return with an explicit rest key.
        // A clock resizing while the head travels uses this path too.
        if self.continued || skin.resized_since(self.start) {
            let back = self
                .motion
                .reverse_from(self.start.elapsed().as_secs_f32() * 1000., RATE);
            self.drop.animate(&scene.comp, &back)?;
            skin.stretch(scene, source, self.anchor, &back, self.size)?;
        } else {
            controls.push(self.drop.head.TryGetAnimationController(h!("Path"))?);
            controls.push(self.drop.rim.TryGetAnimationController(h!("Color"))?);
            skin.motion_controllers(source, &mut controls)?;
        }
        for a in controls {
            a.SetPlaybackRate(-RATE)?;
        }
        self.motion.open = false;
        self.start = Instant::now();
        self.motion.duration = 204;
        Ok(true)
    }
}
struct Timing {
    open: bool,
    duration: i64,
    lead: f32,
    // Fraction of a closing path already covered by an interrupted opening.
    skip: f32,
}
impl Timing {
    fn reverse_from(&self, elapsed_ms: f32, rate: f32) -> Self {
        let active = 1. - self.lead;
        let p = ((elapsed_ms / self.duration as f32 - self.lead) / active).clamp(0., 1.);
        Self {
            open: false,
            duration: (self.duration as f32 * active / rate).round() as i64,
            lead: 0.,
            skip: 1. - p,
        }
    }
    fn key(&self, p: f32) -> f32 {
        if self.open {
            self.lead + p * (1. - self.lead)
        } else {
            1. - p
        }
    }
    fn curve(&self, comp: &Compositor, p: f32) -> Result<CubicBezierEasingFunction> {
        let (a, b) = if self.open && p == ATTACHED[1].time {
            (v(0.33, 0.12), v(0.70, 0.56))
        } else if self.open && p == 0.393 {
            (v(0.32, 0.02), v(0.70, 0.46))
        } else if self.open && p == 0.416 {
            (v(0.32, 0.18), v(0.67, 0.55))
        } else if self.open && p == 0.511 {
            (v(0.33, 0.37), v(0.67, 0.71))
        } else if self.open && p == 0.590 {
            (v(0.33, 0.43), v(0.67, 0.77))
        } else if self.open && p == 0.695 {
            (v(0.33, 0.48), v(0.67, 0.84))
        } else if self.open && p == GROWN {
            (v(0.26, 0.62), v(0.57, 1.))
        } else if !self.open && p == 0.695 {
            (v(0.3, 0.), v(0.68, 0.32))
        } else if p >= GROWN {
            (v(0.25, 0.01), v(0.45, 1.))
        } else {
            (v(0.32, 0.32), v(0.68, 0.68))
        };
        comp.CreateCubicBezierEasingFunction(a, b)
    }
    fn opacity(&self, comp: &Compositor, points: &[(f32, f32)]) -> Result<ScalarKeyFrameAnimation> {
        let a = comp.CreateScalarKeyFrameAnimation()?;
        a.SetDuration(ms(self.duration))?;
        for &(p, value) in points {
            a.InsertKeyFrame(self.key(p), value)?;
        }
        if self.lead > 0. {
            a.InsertKeyFrame(0., 0.)?;
        }
        Ok(a)
    }
}
const ROUND: f32 = 0.368;
const GROWN: f32 = 0.818;
const PINCH: f32 = 0.29;
const TALL: f32 = 22.5;

/// Whole-drop height, half-width and the position and radius of the
/// common neck. The capsule and the drop both read these exact poses.
#[derive(Clone, Copy)]
struct Bud {
    time: f32,
    height: f32,
    half: f32,
    neck: f32,
    lift: f32,
    shoulder: f32,
}
const ATTACHED: [Bud; 5] = [
    Bud {
        time: 0.,
        height: 1.,
        half: 6.,
        neck: 2.,
        lift: 0.,
        shoulder: 0.,
    },
    Bud {
        time: 0.088,
        height: 14.,
        half: 20.5,
        neck: 16.8,
        lift: 4.3,
        shoulder: 2.25,
    },
    Bud {
        time: 0.164,
        height: 32.5,
        half: 23.,
        neck: 14.2,
        lift: 10.7,
        shoulder: 5.8,
    },
    Bud {
        time: 0.231,
        height: 49.,
        half: 24.,
        neck: 8.4,
        lift: 17.5,
        shoulder: 8.55,
    },
    Bud {
        time: PINCH,
        height: 65.,
        half: 24.8,
        neck: 0.52,
        lift: TALL,
        shoulder: 9.95,
    },
];

fn gradient(comp: &Compositor, colors: &[(f32, u32)]) -> Result<CompositionLinearGradientBrush> {
    let ink = comp.CreateLinearGradientBrush()?;
    ink.SetStartPoint(v(0., 0.))?;
    ink.SetEndPoint(v(0., 1.))?;
    for &(p, c) in colors {
        ink.ColorStops()?
            .Append(&comp.CreateColorGradientStopWithOffsetAndColor(p, color(c))?)?;
    }
    Ok(ink)
}

fn color(argb: u32) -> windows::UI::Color {
    windows::UI::Color {
        A: (argb >> 24) as u8,
        R: (argb >> 16) as u8,
        G: (argb >> 8) as u8,
        B: argb as u8,
    }
}
// The vector keys live only as long as a flying drop. A partially reversed
// clock can reuse the same paths while its other edge is sliding back.
struct Droplet {
    head: CompositionPathGeometry,
    rim: CompositionColorGradientStop,
    keys: Vec<(f32, CompositionPath)>,
}
impl Droplet {
    fn animate(&self, comp: &Compositor, timing: &Timing) -> Result<()> {
        let span = 1. - timing.skip;
        if span <= 0. {
            return Ok(());
        }
        let duration = ms((span * timing.duration as f32).round().max(1.) as i64);
        let anim = comp.CreatePathKeyFrameAnimation()?;
        anim.SetDuration(duration)?;
        let key = |p| {
            let t = timing.key(p) - timing.skip;
            // Skipping the zero key inherits the current presentation value.
            (t > 0. || (t == 0. && timing.skip == 0.)).then_some((t / span).min(1.))
        };
        if timing.lead > 0. {
            anim.InsertKeyFrame(0., &self.keys[0].1)?;
        }
        for (t, path) in &self.keys {
            if let Some(at) = key(*t) {
                anim.InsertKeyFrameWithEasingFunction(at, path, &timing.curve(comp, *t)?)?;
            }
        }
        let shine = comp.CreateColorKeyFrameAnimation()?;
        shine.SetDuration(duration)?;
        let clear = 0x00c9e9ff;
        let bright = 0xbfcee8ff;
        for (t, col) in [(0., clear), (PINCH, clear), (0.308, bright), (1., bright)] {
            if let Some(at) = key(t) {
                shine.InsertKeyFrame(at, color(col))?;
            }
        }
        self.rim.StartAnimation(h!("Color"), &shine)?;
        self.head.StartAnimation(h!("Path"), &anim)
    }
}
fn paint_shape(
    comp: &Compositor,
    node: &ShapeVisual,
    timing: &Timing,
    parts: Vec<(f32, Contour)>,
) -> Result<Droplet> {
    let geo = comp.CreatePathGeometry()?;
    let keys: Vec<_> = parts
        .into_iter()
        .map(|(t, contour)| Ok((t, contour.path()?)))
        .collect::<Result<_>>()?;
    geo.SetPath(&keys[0].1)?;
    let shape = comp.CreateSpriteShapeWithGeometry(&geo)?;
    let ink = gradient(
        comp,
        &[
            (0., 0xffbcdffc),
            (0.047, 0xf56b91b7),
            (0.23, 0xf43b5777),
            (0.64, 0xee17283b),
            (0.89, 0xfa263c54),
            (1., 0xff405572),
        ],
    )?;
    shape.SetFillBrush(&ink)?;
    // The rim follows the free air/glass boundary. Do not draw a closed
    // outline across the fluid neck until the two surfaces have separated.
    let rim = gradient(comp, &[(0., 0xdcf3faff), (0.86, 0xa3c9e9ff)])?;
    let seam = comp.CreateColorGradientStopWithOffsetAndColor(0.99, color(0x00c9e9ff))?;
    rim.ColorStops()?.Append(&seam)?;
    shape.SetStrokeBrush(&rim)?;
    shape.SetStrokeThickness(0.94)?;
    node.Shapes()?.Append(&shape)?;
    let drop = Droplet {
        head: geo,
        rim: seam,
        keys,
    };
    drop.animate(comp, timing)?;
    Ok(drop)
}

impl Scene {
    pub(super) fn end_wave(&self, target: Option<&Layer>) {
        let mut wave = self.wave.borrow_mut();
        if wave
            .as_ref()
            .is_some_and(|w| target.is_none_or(|l| l.node == w.target))
        {
            if let Some(w) = wave.take() {
                let _ = self.root.Children().and_then(|kids| kids.Remove(&w.node));
            }
        }
    }
    pub fn trim_wave(&self) {
        let done = self
            .wave
            .borrow()
            .as_ref()
            .is_some_and(|w| w.start.elapsed().as_millis() >= w.motion.duration as u128);
        if done {
            self.end_wave(None);
        }
    }
    pub(super) fn rewind(&self, l: &Layer, source: &Layer) -> bool {
        self.wave
            .borrow_mut()
            .as_mut()
            .is_some_and(|w| w.rewind(self, l, source).unwrap_or(false))
    }
    pub(super) fn wave_recent(&self, l: &Layer) -> bool {
        self.wave
            .borrow()
            .as_ref()
            .is_some_and(|w| w.target == l.node && w.recent())
    }
    // All coordinates here are device-independent. The node, animated
    // silhouette and clock mask inherit the root's per-monitor scale.
    pub(super) fn liquid(
        &self,
        l: &Layer,
        origin: Box2,
        source: &Layer,
        open: bool,
        lead: bool,
    ) -> Result<()> {
        self.end_wave(None);
        let a = l.bounds;
        let cx = origin.x + origin.w * 0.5;
        let y = origin.y + 0.5;
        let target = a.x + a.w * 0.5;
        let bottom = a.y + a.h;
        let comp = &self.comp;
        let timing = Timing {
            open,
            duration: if open {
                if lead {
                    378
                } else if a.h < 85. {
                    233
                } else if a.h < 390. || a.w >= 600. {
                    298
                } else {
                    338
                }
            } else {
                214
            },
            lead: if open && lead { 0.118 } else { 0. },
            skip: 0.,
        };
        let size = (a.h / 85.).min(1.) * (origin.w / 64.).clamp(0.68, 1.);
        // Bound the temporary visual to the patch that changes. In particular,
        // a menu near the right edge should never allocate a screen-wide shape.
        let left = a.x.min(cx - 48.) - 6.;
        let top = a.y.min(y - 90. * size) - 6.;
        let z = (56. * size / a.w).clamp(0.045, 0.35);
        let apex = 1. + (3.6 / a.h.max(a.w)).min(0.018);
        // Sample the inverse corner radius along the growth curve. Using
        // just the endpoints would inflate the corners at half scale and
        // leave a pale crescent between the vector and the live card.
        let expand = [
            (ROUND, 0.),
            (0.393, 0.026),
            (0.416, 0.101),
            (0.451, 0.272),
            (0.511, 0.547),
            (0.590, 0.798),
            (0.695, 0.957),
            (GROWN, 1.),
            (1., 1.),
        ]
        .map(|(t, p)| {
            let k = if t == 1. { 1. } else { z + (apex - z) * p };
            let from = y - 27. * size;
            let r = (28. * size * (1. - p) + l.radius * p).min(k * a.w.min(a.h) * 0.5);
            (t, cx + (target - cx) * p, from + (bottom - from) * p, k, r)
        });
        let node = comp.CreateShapeVisual()?;
        node.SetSize(v(
            (a.x + a.w).max(cx + 48.) + 6. - left,
            (y + 6.).max(bottom + 6.) - top,
        ))?;
        node.SetOffset(xyz(left, top, 0.))?;
        let mut head = Vec::with_capacity(16);
        let detached = Bud {
            time: 0.326,
            height: 75.,
            half: 25.4,
            neck: 0.24,
            lift: 29.,
            shoulder: 0.,
        };
        for bud in ATTACHED.into_iter().chain([detached]) {
            head.push((
                bud.time,
                Contour::bud(
                    cx - left,
                    y - top,
                    bud.height * size,
                    bud.half * size,
                    bud.neck * size,
                    bud.lift * size,
                ),
            ));
        }
        let offset = comp.CreateVector3KeyFrameAnimation()?;
        let scale = comp.CreateVector3KeyFrameAnimation()?;
        let rounding = comp.CreateVector2KeyFrameAnimation()?;
        offset.SetDuration(ms(timing.duration))?;
        scale.SetDuration(ms(timing.duration))?;
        rounding.SetDuration(ms(timing.duration))?;
        for (t, x, base, k, r) in expand {
            // Detach into a round bead first, even for tall and wide cards.
            // Complete the change of aspect ratio before the artwork fades in.
            let h = if t == ROUND {
                56. * size
            } else if t == 0.393 {
                (a.h * k) * 0.6 + 56. * size * 0.4
            } else {
                a.h * k
            };
            let r_head = if t == ROUND { 28. * size } else { r };
            head.push((t, Contour::card(x - left, base - top, a.w * k, h, r_head)));
            let key = timing.key(t);
            let easing = timing.curve(comp, t)?;
            let point = xyz(x - a.w * 0.5, base - a.h, 0.);
            let s = xyz(k, k, 1.);
            let radius = v(r / k, r / k);
            offset.InsertKeyFrameWithEasingFunction(key, point, &easing)?;
            scale.InsertKeyFrameWithEasingFunction(key, s, &easing)?;
            rounding.InsertKeyFrameWithEasingFunction(key, radius, &easing)?;
            if t == ROUND {
                let end = if open { 0. } else { 1. };
                offset.InsertKeyFrame(end, point)?;
                scale.InsertKeyFrame(end, s)?;
                rounding.InsertKeyFrame(end, radius)?;
            }
        }
        let drop = paint_shape(comp, &node, &timing, head)?;
        node.StartAnimation(
            h!("Opacity"),
            &timing.opacity(
                comp,
                &[(0., 0.), (0.055, 1.), (0.468, 1.), (0.564, 0.), (1., 0.)],
            )?,
        )?;
        l.node.StartAnimation(
            h!("Opacity"),
            &timing.opacity(comp, &[(0., 0.), (0.411, 0.), (0.548, 1.), (1., 1.)])?,
        )?;
        l.node.StartAnimation(h!("Scale"), &scale)?;
        l.node.StartAnimation(h!("Offset"), &offset)?;
        if let Some(mask) = &l.mask {
            mask.StartAnimation(h!("CornerRadius"), &rounding)?;
        }
        let continued = if let Some(skin) = &source.skin {
            let in_flight = skin.in_flight();
            skin.stretch(self, source, origin, &timing, size)?;
            in_flight
        } else {
            false
        };
        self.root.Children()?.InsertBelow(&node, &l.node)?;
        *self.wave.borrow_mut() = Some(Wave {
            node,
            target: l.node.clone(),
            source: source.node.clone(),
            drop,
            anchor: origin,
            size,
            continued,
            start: Instant::now(),
            motion: timing,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn head_and_card_share_closed_cubic_topology() {
        for path in [
            Contour::bud(100., 100., 55., 24., 0.45, 12.),
            Contour::card(100., 100., 422., 478., 23.),
        ] {
            assert_eq!(path.curves.len(), 12);
            let end = path.curves.last().unwrap()[2];
            assert_eq!(path.start, end);
            for (i, points) in path.curves.iter().enumerate() {
                let mirrored = path.curves[path.curves.len() - i - 1];
                assert!((points[0].X + mirrored[1].X - 200.).abs() < 0.001);
                assert_eq!(points[0].Y, mirrored[1].Y);
            }
        }
    }
    #[test]
    fn wipe_precedes_the_pinch_and_release_reverses_it() {
        for (open, lead) in [(true, 0.14), (true, 0.), (false, 0.)] {
            let t = Timing {
                open,
                duration: 306,
                lead,
                skip: 0.,
            };
            assert_eq!(t.key(PINCH) < t.key(ROUND), open);
            assert_eq!(t.key(ROUND) < t.key(GROWN), open);
            assert_eq!(t.key(GROWN) < t.key(1.), open);
        }
    }

    #[test]
    fn partial_return_skips_only_the_unseen_part_of_the_motion() {
        for (duration, lead) in [(378, 0.118), (338, 0.), (298, 0.), (233, 0.)] {
            let t = Timing {
                open: true,
                duration,
                lead,
                skip: 0.,
            };
            let elapsed = t.key(PINCH) * duration as f32;
            let back = t.reverse_from(elapsed, 1.55);
            assert!(!back.open);
            assert!((back.key(PINCH) - back.skip).abs() < 0.0001);
            let from_rest = t.reverse_from(0., 1.55);
            assert_eq!(from_rest.skip, 1.);
            let late = t.reverse_from(duration as f32 * 0.79, 1.55);
            assert!((1. - late.skip) * (late.duration as f32) < 204.);
        }
    }
}
