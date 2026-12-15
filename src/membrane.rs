//! A vector backing for each dock pill. Its upper edge and the bottom
//! of a departing drop share a path tangent and the same animation clock.
//! The labels, icons and hit areas never scale with the liquid.
use super::*;
use std::cell::Cell;

const PAD: f32 = 32.0;
const KAPPA: f32 = 0.552_284_8;

#[derive(Clone, Copy, Default, Debug)]
struct Pull {
    crest: f32,
    shoulder: f32,
    edge: f32,
    neck: f32,
    ink: f32,
    tension: f32,
}

impl Pull {
    fn attached(bud: &Bud, size: f32) -> Self {
        let t = bud.lift / TALL;
        Self {
            crest: bud.lift * size,
            neck: bud.neck * size,
            shoulder: bud.shoulder * size,
            edge: t * 3.3 * size,
            ink: t * 2.1 * size,
            tension: t,
        }
    }
    fn scaled(self, size: f32) -> Self {
        Self {
            crest: self.crest * size,
            shoulder: self.shoulder * size,
            edge: self.edge * size,
            ink: self.ink * size,
            ..self
        }
    }
    /// Release the narrow tip quickly, then let the impact travel out along
    /// the glass. Evaluate once at key times. Composition does the per-frame
    /// interpolation, independently of refresh rate or UI thread activity.
    fn rebound(t: f32) -> Self {
        let wave = |delay_ms: f32, amplitude: f32, velocity: f32, tail: f32| {
            let phase = (t - delay_ms).max(0.) * 0.059;
            let (s, c) = phase.sin_cos();
            (-0.255 * phase).exp() * (amplitude * c + velocity * s) + tail * (-1.07 * phase).exp()
        };
        let cut = ((238. - t) / 58.).clamp(0., 1.);
        let rest = cut * cut * (3. - 2. * cut);
        Self {
            crest: wave(0., 10., -3., TALL - 10.),
            shoulder: wave(9., 7., 1.7, 2.95),
            edge: wave(16., 3.3, 0.83, 0.),
            ink: wave(13., 2.1, 0.54, 0.),
            ..Self::default()
        }
        .scaled(rest)
    }
}

#[derive(Clone, Copy)]
struct Bounds {
    width: f32,
    height: f32,
    visible: f32,
    center: f32,
}
impl Bounds {
    fn at(w: f32, h: f32, visible: f32, center: f32) -> Self {
        Self {
            width: w,
            height: h,
            visible,
            center,
        }
    }
    // Use a different reach on the two sides. At an end icon, the
    // near shoulder rolls straight into the short radius of the cap.
    fn side(self, d: f32, p: Pull) -> [Curve; 8] {
        let h = self.height;
        let edge = self.center;
        let span = if d < 0. {
            edge - (self.width - self.visible)
        } else {
            self.width - edge
        };
        let radius: f32 = if h == 42. { 21. } else { 17.5 };
        let base = PAD + h - 0.5;
        let resting = PAD + 0.5;
        let crown = resting - p.crest;
        let outer = span - 0.5;
        let edge_weight = if span < 59. {
            1.
        } else {
            (62. / span).max(0.12)
        };
        let rail = resting - p.edge * edge_weight;
        let neck = p.neck.min(outer * 0.56);
        let r = radius - 0.5;
        let top_r = r.min((outer - neck - 2.5).max(3.));
        let flat = outer - top_r;
        let reach = (self.visible * 0.43).clamp(25., 117.).min(flat);
        let bend = neck + (reach - neck) * 0.49;
        let shoulder = resting - p.shoulder;
        let narrow = (neck * 0.34 + p.tension).clamp(0., 1.);
        let lift = shoulder - crown;
        let at = |x: f32, y: f32| v(edge + d * x, y);
        let v_rad = (h * 0.5 - 0.5 + (resting - rail) * 0.52).min(r + 2.);
        let middle = rail + v_rad;
        let lower = (base - r).max(middle);
        let rb = base - lower;
        let join = (bend - neck) * 0.40;
        let slope = (rail - shoulder) * 0.52;
        [
            [
                at(neck * 0.33, crown),
                at(neck * 0.67, crown),
                at(neck, crown),
            ],
            [
                at(
                    neck + (bend - neck) * 0.30 * (1. - narrow),
                    crown + lift * 0.49 * narrow,
                ),
                at(bend - join, shoulder - slope),
                at(bend, shoulder),
            ],
            [
                at(bend + join, shoulder + slope),
                at(reach - (reach - bend) * 0.39, rail),
                at(reach, rail),
            ],
            [
                at(reach + (flat - reach) / 3., rail),
                at(flat - (flat - reach) / 3., rail),
                at(flat, rail),
            ],
            [
                at(flat + top_r * KAPPA, rail),
                at(outer, middle - v_rad * KAPPA),
                at(outer, middle),
            ],
            [
                at(outer, middle + (lower - middle) / 3.),
                at(outer, lower - (lower - middle) / 3.),
                at(outer, lower),
            ],
            [
                at(outer, lower + rb * KAPPA),
                at(outer - r + r * KAPPA, base),
                at(outer - r, base),
            ],
            [
                at((outer - r) * 0.66, base),
                at((outer - r) * 0.33, base),
                at(0., base),
            ],
        ]
    }
    fn contour(self, p: Pull) -> Contour {
        let start = v(self.center, PAD + 0.5 - p.crest);
        let right = self.side(1., p);
        let left = self.side(-1., p);
        let mut curves = Vec::with_capacity(right.len() * 2);
        curves.extend(right);
        for i in (0..left.len()).rev() {
            let prev = if i == 0 { start } else { left[i - 1][2] };
            curves.push([left[i][1], left[i][0], prev]);
        }
        Contour { start, curves }
    }
}

// The clock is the one backing that can resize as a drop forms. Sampling
// its existing cubic at the same key times keeps the battery edge fixed.
#[derive(Clone, Copy)]
struct Wipe {
    from: f32,
    to: f32,
    start: Instant,
    duration: i64,
}
impl Wipe {
    fn at(self, now: Instant, ms: f32) -> f32 {
        if self.duration == 0 {
            return self.to;
        }
        let x = ((now.saturating_duration_since(self.start).as_secs_f32() * 1000. + ms)
            / self.duration as f32)
            .clamp(0., 1.);
        if x >= 1. {
            return self.to;
        }
        let bez = |a: f32, b: f32, t: f32| t * (3. * (1. - t) * ((1. - t) * a + t * b) + t * t);
        let (mut lo, mut hi) = (0., 1.);
        for _ in 0..12 {
            let t = (lo + hi) * 0.5;
            if bez(0.30, 0.22, t) < x {
                lo = t;
            } else {
                hi = t;
            }
        }
        self.from + (self.to - self.from) * bez(0.06, 1., (lo + hi) * 0.5)
    }
}

pub(in crate::paint) struct Membrane {
    path: CompositionPathGeometry,
    width: Cell<Wipe>,
    size: (f32, f32),
    inset_ink: bool,
}
impl Membrane {
    pub(in crate::paint) fn new(
        comp: &Compositor,
        parent: &SpriteVisual,
        a: Box2,
        inset_ink: bool,
    ) -> Result<Self> {
        let path = comp.CreatePathGeometry()?;
        let initial = Bounds::at(a.w, a.h, a.w, a.w * 0.5).contour(Pull::default());
        path.SetPath(&initial.path()?)?;
        let holder = comp.CreateSpriteVisual()?;
        holder.SetOffset(xyz(0., -PAD, 0.))?;
        holder.SetSize(v(a.w, a.h + PAD))?;
        // The real backdrop and the optical rim follow the same path.
        if let Ok(brush) = comp.CreateHostBackdropBrush() {
            let bg = comp.CreateSpriteVisual()?;
            bg.SetSize(v(a.w, a.h + PAD))?;
            bg.SetClip(&comp.CreateGeometricClipWithGeometry(&path)?)?;
            bg.SetBrush(&brush)?;
            holder.Children()?.InsertAtTop(&bg)?;
        }
        let art = comp.CreateShapeVisual()?;
        art.SetSize(v(a.w, a.h + PAD))?;
        let surface = comp.CreateSpriteShapeWithGeometry(&path)?;
        let fill = gradient(
            comp,
            &[
                (0., 0xe54b607a),
                (0.16, 0xdf1b293c),
                (0.65, 0xda0c1320),
                (0.91, 0xd11d2737),
                (1., 0xd7404f62),
            ],
        )?;
        let rim = gradient(
            comp,
            &[
                (0., 0x9fe3f5ff),
                (0.17, 0x73bfdbfa),
                (0.58, 0x49b7cce7),
                (1., 0x56cbdef7),
            ],
        )?;
        surface.SetFillBrush(&fill)?;
        surface.SetStrokeBrush(&rim)?;
        surface.SetStrokeThickness(0.96)?;
        art.Shapes()?.Append(&surface)?;
        holder.Children()?.InsertAtTop(&art)?;
        parent.Children()?.InsertAtBottom(&holder)?;
        Ok(Self {
            path,
            size: (a.w, a.h),
            inset_ink,
            width: Cell::new(Wipe {
                from: a.w,
                to: a.w,
                start: Instant::now(),
                duration: 0,
            }),
        })
    }
    /// Clip the labels to the very same path as the backdrop. A second,
    /// separately animated rounded mask would drift on rapid reversals.
    pub(in crate::paint) fn clip_content(
        &self,
        comp: &Compositor,
        body: &SpriteVisual,
    ) -> Result<()> {
        let clip = comp.CreateGeometricClipWithGeometry(&self.path)?;
        clip.SetOffset(v(0., -PAD))?;
        body.SetClip(&clip)
    }
    pub(in crate::paint) fn resize(&self, comp: &Compositor, w: f32, duration: i64) -> Result<()> {
        let now = Instant::now();
        let from = self.width.get().at(now, 0.);
        self.width.set(Wipe {
            from,
            to: w,
            duration,
            start: now,
        });
        let (full, h) = self.size;
        let target = Bounds::at(full, h, w, full - 0.5 * w)
            .contour(Pull::default())
            .path()?;
        if duration == 0 {
            self.path.StopAnimation(h!("Path"))?;
            return self.path.SetPath(&target);
        }
        let anim = comp.CreatePathKeyFrameAnimation()?;
        anim.SetDuration(ms(duration))?;
        let curve = comp.CreateCubicBezierEasingFunction(v(0.30, 0.06), v(0.22, 1.))?;
        anim.InsertKeyFrameWithEasingFunction(1., &target, &curve)?;
        self.path.StartAnimation(h!("Path"), &anim)
    }
    pub(super) fn in_flight(&self) -> bool {
        self.path.TryGetAnimationController(h!("Path")).is_ok()
    }
    pub(super) fn resized_since(&self, start: Instant) -> bool {
        self.width.get().start > start
    }
    pub(super) fn motion_controllers(
        &self,
        layer: &Layer,
        items: &mut Vec<AnimationController>,
    ) -> Result<()> {
        items.push(self.path.TryGetAnimationController(h!("Path"))?);
        if self.inset_ink {
            items.push(layer.content.TryGetAnimationController(h!("Offset"))?);
        }
        Ok(())
    }
    pub(super) fn stretch(
        &self,
        scene: &Scene,
        layer: &Layer,
        origin: Box2,
        timing: &Timing,
        size: f32,
    ) -> Result<()> {
        let comp = &scene.comp;
        let (w, h) = self.size;
        let cx = origin.x + origin.w * 0.5 - layer.bounds.x;
        let wipe = self.width.get();
        let morph = comp.CreatePathKeyFrameAnimation()?;
        let move_ink = comp.CreateVector3KeyFrameAnimation()?;
        // A closing drop reaches its source late in the transition. Give
        // the glass its own settling time after the card has been removed.
        let extension = if timing.open { 0. } else { 0.52 };
        let now = Instant::now();
        let rest = 1. + extension - timing.skip;
        // On a very early cancellation the width wipe can outlast the
        // shortened return. Keep the backing alive until both are home.
        let wipe_left = (wipe.duration as f32
            - now.saturating_duration_since(wipe.start).as_secs_f32() * 1000.)
            .max(0.)
            / timing.duration as f32;
        let span = rest.max(wipe_left);
        let duration = (span * timing.duration as f32).round() as i64;
        morph.SetDuration(ms(duration))?;
        move_ink.SetDuration(ms(duration))?;
        let add = |at: f32, p: Pull, curve: &CubicBezierEasingFunction| -> Result<()> {
            let time = at - timing.skip;
            if time <= 0. {
                // Inherit the exact pose currently on screen.
                return Ok(());
            }
            let visible = if time >= span - 0.00001 {
                wipe.to
            } else {
                wipe.at(now, time * timing.duration as f32)
            };
            let b = Bounds::at(w, h, visible, cx.clamp(w - visible + 18., w - 18.));
            let t = (time / span).min(1.);
            morph.InsertKeyFrameWithEasingFunction(t, &b.contour(p).path()?, curve)?;
            if self.inset_ink {
                move_ink.InsertKeyFrameWithEasingFunction(t, xyz(0., -p.ink, 0.), curve)?;
            }
            Ok(())
        };
        let still = Pull::default();
        let damp = comp.CreateCubicBezierEasingFunction(v(0.35, 0.), v(0.61, 1.))?;
        let snap = comp.CreateCubicBezierEasingFunction(v(0.22, 0.02), v(0.49, 1.))?;
        let linear = comp.CreateCubicBezierEasingFunction(v(0.33, 0.33), v(0.67, 0.67))?;
        let spring = |at, crest, shoulder, edge, ink, curve: &CubicBezierEasingFunction| {
            add(
                at,
                Pull {
                    crest,
                    shoulder,
                    edge,
                    ink,
                    ..still
                }
                .scaled(size * ((1. - timing.skip) / PINCH).min(1.)),
                curve,
            )
        };
        for bud in &ATTACHED {
            add(
                timing.key(bud.time),
                Pull::attached(bud, size),
                &timing.curve(comp, bud.time)?,
            )?;
        }
        if timing.open {
            // Use more samples for the fast release, then fewer as it settles.
            for t in [
                9., 18., 28., 39., 48., 61., 78., 95., 109., 126., 149., 166., 183., 202.,
            ] {
                let p = PINCH + (1. - PINCH) * t / 238.;
                add(timing.key(p), Pull::rebound(t).scaled(size), &linear)?;
            }
            add(1., still, &damp)?;
        } else {
            if wipe_left > 0. {
                for t in [0.082, 0.175, 0.26, 0.34, 0.42] {
                    add(t, still, &linear)?;
                }
            }
            add(0.53, still, &damp)?;
            spring(0.62, 1.9, 1.1, 0.46, 0.45, &linear)?;
            spring(0.666, 10.5, 5.5, 1.3, 1., &linear)?;
            spring(1.123, -2.75, -1.25, -0.62, -0.4, &snap)?;
            spring(1.315, 1.3, 0.72, 0.32, 0.2, &damp)?;
            add(1. + extension, still, &damp)?;
            if span > rest {
                add(span + timing.skip, still, &damp)?;
            }
        }
        self.path.StartAnimation(h!("Path"), &morph)?;
        if self.inset_ink {
            layer.content.StartAnimation(h!("Offset"), &move_ink)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stretch_preserves_the_base_and_the_join_at_both_ends() {
        for (width, height, visible, x, size) in [
            (98., 35., 98., 49., 1.),
            (324., 42., 324., 162., 1.),
            (204., 35., 90., 159., 1.),
            (48., 35., 48., 24., 0.75),
            (338., 35., 338., 25., 0.68),
            (338., 73., 338., 313., 0.68),
        ] {
            let b = Bounds::at(width, height, visible, x);
            for bud in &ATTACHED {
                let pull = Pull::attached(bud, size);
                let source = b.contour(pull);
                let drop = Contour::bud(
                    x,
                    PAD + 0.5,
                    bud.height * size,
                    bud.half * size,
                    pull.neck,
                    pull.crest,
                );
                assert_eq!(source.curves.len(), 16);
                assert_eq!(source.start, source.curves[15][2]);
                assert_eq!(source.curves[7][2], v(x, PAD + height - 0.5));
                let contact = source.curves[0][2];
                assert!((contact.X - drop.curves[4][2].X).abs() < 0.001);
                assert!((contact.Y + 0.98 - drop.curves[4][2].Y).abs() < 0.001);
                if bud.time > 0. {
                    assert_eq!(contact.X, source.curves[1][0].X);
                    assert_eq!(contact.X, drop.curves[4][1].X);
                }
                for point in source.curves.iter().flatten() {
                    assert!((width - visible..=width).contains(&point.X));
                    assert!((0. ..=PAD + height).contains(&point.Y));
                }
            }
        }
    }

    #[test]
    fn release_travels_outwards_and_loses_energy() {
        let pinch = Pull::attached(ATTACHED.last().unwrap(), 1.);
        let initial = Pull::rebound(0.);
        assert_eq!(pinch.crest, initial.crest);
        assert!((pinch.shoulder - initial.shoulder).abs() < 0.001);
        assert_eq!(pinch.edge, initial.edge);
        let after = Pull::rebound(18.);
        assert!(after.crest < after.shoulder && after.edge > 3.);
        let waves = [45., 95., 150., 203., 238.].map(|t| Pull::rebound(t).crest);
        assert!(waves[0] < -4. && waves[1] > 2. && waves[2] < -0.9 && waves[3] > 0.);
        assert!(waves.windows(2).all(|p| p[0].abs() > p[1].abs()));
        let last = Pull::rebound(238.);
        assert_eq!([last.crest, last.shoulder, last.edge, last.ink], [0.; 4]);
    }

    #[test]
    fn clock_resize_matches_both_ends_of_the_wipe() {
        let start = Instant::now();
        let shrink = Wipe {
            from: 204.,
            to: 90.,
            start,
            duration: 198,
        };
        let expand = Wipe {
            from: 90.,
            to: 204.,
            start,
            duration: 231,
        };
        assert!((shrink.at(start, 0.) - 204.).abs() < 0.01);
        assert!(shrink.at(start, 99.) < 147.);
        assert_eq!(shrink.at(start, 198.), 90.);
        assert_eq!(expand.at(start, 231.), 204.);
        for i in 1..=231 {
            assert!(shrink.at(start, i as f32) <= shrink.at(start, (i - 1) as f32));
            assert!(expand.at(start, i as f32) >= expand.at(start, (i - 1) as f32));
        }
    }
}
