//! Each pill owns one outline. A panel changes the dimensions and radius
//! of that same outline, from its existing bottom edge. There is no second
//! box above the control. All page content shares this animated clip.
use super::*;
use windows::{
    Graphics::{IGeometrySource2D, IGeometrySource2D_Impl},
    Win32::System::WinRT::Graphics::Direct2D::{
        IGeometrySource2DInterop, IGeometrySource2DInterop_Impl,
    },
};

const K: f32 = 0.552_284_8;
pub(super) const INK: u32 = 0xff131927;
pub(super) const EDGE: u32 = 0x1cdeeeff;

pub fn color(argb: u32) -> windows::UI::Color {
    windows::UI::Color {
        A: (argb >> 24) as u8,
        R: (argb >> 16) as u8,
        G: (argb >> 8) as u8,
        B: argb as u8,
    }
}

type Curve = [Vector2; 3];
struct Contour {
    start: Vector2,
    curves: Vec<Curve>,
}
fn line(a: Vector2, b: Vector2) -> Curve {
    let p = |t: f32| v(a.X + (b.X - a.X) * t, a.Y + (b.Y - a.Y) * t);
    [p(1. / 3.), p(2. / 3.), b]
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Sheet {
    rect: Box2,
    radius: f32,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Crown {
    pub center: f32,
    pub roundness: f32,
}
impl Picture {
    /// Sample alpha at the upper corners when an icon texture is updated.
    /// Rounded app marks get a shorter, softer contour than square tiles.
    /// A window-count badge occupies the shoulder even on a circular icon.
    pub fn roundness(&self, badge: bool) -> f32 {
        if badge || self.w < 8 || self.h < 8 {
            return 0.;
        }
        let mut solid = 0.;
        for (u, v) in [(7, 12), (11, 12), (15, 10), (19, 8), (12, 17), (8, 21)] {
            for x in [u, 100 - u] {
                let i = ((v * self.h / 100) * self.w + x * self.w / 100) as usize;
                let a = self.data.get(i * 4 + 3).copied().unwrap_or_default();
                solid += f32::from(a) / 255.;
            }
        }
        (1. - solid / 12.).clamp(0., 1.)
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Orbit {
    #[default]
    Independent,
    // Keep the original content visual, hit target and expansion owner.
    Content,
    Wing(f32),
    Rail,
}

#[derive(Clone, Copy, Debug)]
struct Profile {
    w: f32,
    h: f32,
    radius: f32,
    visible: f32,
    icon: Option<Crown>,
    panel: Option<Sheet>,
    orbit: Orbit,
}

impl Profile {
    // A round cap with a horizontal tangent at the apex and both shoulders.
    // Returning the derivative too keeps adjacent Bezier segments tangent.
    fn arch(self, x: f32) -> (f32, f32) {
        if self.orbit == Orbit::Rail && self.panel.is_none() {
            // The plateau and the two shoulders belong to one clipped glass path.
            // A cubic smoothstep meets the straight rail with zero slope.
            let dx = x - self.w * 0.5;
            let limit = (self.w * 0.5 - self.radius - 2.).min(184.);
            let t = ((limit - dx.abs()) / 34.).clamp(0., 1.);
            let (lift, slope) = self.hover_arch(x);
            let weight = t * t * (3. - 2. * t);
            let derivative = -dx.signum() * 6. * t * (1. - t) / 34.;
            return (
                lift - (42. + lift) * weight,
                slope * (1. - weight) - (42. + lift) * derivative,
            );
        }
        self.hover_arch(x)
    }
    fn hover_arch(self, x: f32) -> (f32, f32) {
        let Some(crown) = self.icon.filter(|_| self.panel.is_none()) else {
            return (0., 0.);
        };
        let radius = 30. - 4.5 * crown.roundness;
        let t = ((x - crown.center) / radius).clamp(-1., 1.);
        let k = 1. - t * t;
        let height = 7. - 0.55 * crown.roundness;
        (-height * k * k, 4. * height * t * k / radius)
    }
    // Interpolating two fixed outlines alone would flatten the crown into
    // two smaller humps. Move the crest through the gap and retain just
    // enough lift under each icon while their scale animations settle.
    fn sweep(self, next: Self, a: Crown, b: Crown, t: f32) -> Contour {
        let between = Self {
            icon: Some(Crown {
                center: a.center + (b.center - a.center) * t,
                roundness: a.roundness + (b.roundness - a.roundness) * t,
            }),
            ..self
        };
        // Icon scaling settles a little ahead of the travelling outline.
        let scale = t * (2. - t);
        self.contour(|x| {
            let (y, dy) = between.arch(x);
            let (start, ds) = self.arch(x);
            let (end, de) = next.arch(x);
            let support = 0.9 * (start + (end - start) * scale);
            let slope = 0.9 * (ds + (de - ds) * scale);
            // Smooth maximum with a matching tangent at the join.
            let top = -(y.powi(4) + support.powi(4)).sqrt().sqrt();
            if top < -0.0001 {
                (
                    top,
                    (y.powi(3) * dy + support.powi(3) * slope) / top.powi(3),
                )
            } else {
                (0., 0.)
            }
        })
    }
    // The lower corners travel out together with the upper corners.
    // A compact arch and a full page have the same cubic topology even
    // mid-reversal, so the compositor can always start at the current pose.
    fn side(self, dir: f32, arch: &impl Fn(f32) -> (f32, f32)) -> (Vector2, [Curve; 3]) {
        let (edge, mut r, top, bottom, slope, flare) = if let Some(sheet) = self.panel {
            let a = sheet.rect;
            let edge = if dir < 0. { a.x } else { a.x + a.w };
            let bottom = a.y + a.h;
            let r = sheet.radius.min(a.w * 0.5).min(a.h * 0.5).max(0.);
            (edge, r, a.y, bottom, 0., 0.)
        } else {
            let edge = if dir < 0. {
                self.w - self.visible
            } else {
                self.w
                    + if let Orbit::Wing(extra) = self.orbit {
                        extra
                    } else {
                        0.
                    }
            };
            let (lift, slope) = arch(edge - dir * self.radius);
            let r = self
                .radius
                .min(self.visible * 0.5)
                .min((self.h - lift) * 0.5)
                .max(0.);
            (edge, r, lift, self.h, slope, -lift * 0.115)
        };
        r = r.min((bottom - top) * 0.5).max(0.);
        let x = edge + dir * flare;
        let knot = edge - dir * r;
        let start = v(knot, bottom);
        let lower = v(x, bottom - r);
        let upper = v(x, top + r);
        let lead = dir * (r + flare) * K;
        let base = [v(knot + lead, bottom), v(x, lower.Y + K * r), lower];
        let crown = [
            v(x, upper.Y - r * K),
            v(knot + lead, top + slope * lead),
            v(knot, top),
        ];
        (start, [base, line(lower, upper), crown])
    }
    fn outline(self) -> Contour {
        self.contour(|x| self.arch(x))
    }
    fn contour(self, arch: impl Fn(f32) -> (f32, f32)) -> Contour {
        let (start, l) = self.side(-1., &arch);
        let (other, r) = self.side(1., &arch);
        let left = l[2][2];
        let right = r[2][2];
        let n = ((self.w - 2. * self.radius) / 5.).ceil().max(1.) as usize;
        let mut curves = Vec::with_capacity(7 + n);
        curves.extend(l);
        let dx = (right.X - left.X) / n as f32;
        let mut p = left;
        let mut slope = arch(left.X).1;
        for i in 1..=n {
            let x = if i == n {
                right.X
            } else {
                left.X + dx * i as f32
            };
            let (y, d) = arch(x);
            let q = v(x, self.panel.map_or(y, |s| s.rect.y));
            curves.push([
                v(p.X + dx / 3., p.Y + slope * dx / 3.),
                v(q.X - dx / 3., q.Y - d * dx / 3.),
                q,
            ]);
            p = q;
            slope = d;
        }
        for i in (0..r.len()).rev() {
            let prev = if i == 0 { other } else { r[i - 1][2] };
            curves.push([r[i][1], r[i][0], prev]);
        }
        curves.push(line(other, start));
        Contour { start, curves }
    }
}
impl Contour {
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

pub(super) struct Pill {
    path: RefCell<CompositionPathGeometry>,
    blur_visual: Option<SpriteVisual>,
    blur_enabled: Cell<bool>,
    blur_clip: RefCell<Option<CompositionGeometricClip>>,
    art: ShapeVisual,
    compact: SpriteVisual,
    fill: CompositionSpriteShape,
    glow_visual: SpriteVisual,
    glow_clip: RefCell<CompositionGeometricClip>,
    glow_brush: CompositionRadialGradientBrush,
    rim_visual: ShapeVisual,
    rim_shape: CompositionSpriteShape,
    glow_active: Cell<bool>,
    last_cursor: Cell<Option<(f32, f32)>>,
    prism_stretch: Cell<f32>,
    profile: Cell<Profile>,
    viewport: Cell<Box2>,
}
impl Pill {
    pub(super) fn new(
        comp: &Compositor,
        parent: &SpriteVisual,
        compact: &SpriteVisual,
        area: Box2,
        radius: f32,
        blur_brush: Option<&CompositionEffectBrush>,
    ) -> Result<Self> {
        let path = comp.CreatePathGeometry()?;
        let profile = Profile {
            w: area.w,
            h: area.h,
            radius,
            visible: area.w,
            icon: None,
            panel: None,
            orbit: Orbit::Independent,
        };
        path.SetPath(&profile.outline().path()?)?;

        // True frosted Liquid Glass backdrop visual clipped strictly to the live
        // morphing pill/panel path and inserted BELOW `art` so `fill` tints over
        // 100%-opaque Gaussian-blurred desktop pixels (zero sharp text bleed).
        let (blur_visual, blur_clip) = if let Some(brush) = blur_brush {
            let clip = comp.CreateGeometricClipWithGeometry(&path)?;
            let vis = comp.CreateSpriteVisual()?;
            vis.SetClip(&clip)?;
            vis.SetBrush(brush)?;
            vis.SetOpacity(1.)?;
            (Some(vis), Some(clip))
        } else {
            (None, None)
        };

        let art = comp.CreateShapeVisual()?;
        let fill = comp.CreateSpriteShapeWithGeometry(&path)?;
        fill.SetFillBrush(&nightfall::finish(comp, false)?)?;
        art.Shapes()?.Append(&fill)?;

        let glow_brush = comp.CreateRadialGradientBrush()?;
        glow_brush.SetMappingMode(CompositionMappingMode::Absolute)?;
        let stops = glow_brush.ColorStops()?;
        for (pos, argb) in [
            (0.00, 0x44b8f2ff),
            (0.20, 0x3086caff),
            (0.40, 0x1c72a4f6),
            (0.60, 0x0c787ce6),
            (0.76, 0x04787ce6),
            (0.90, 0x01787ce6),
            (1.00, 0x00787ce6),
        ] {
            stops.Append(&comp.CreateColorGradientStopWithOffsetAndColor(pos, color(argb))?)?;
        }
        let glow_clip = comp.CreateGeometricClipWithGeometry(&path)?;
        let glow_visual = comp.CreateSpriteVisual()?;
        glow_visual.SetClip(&glow_clip)?;
        glow_visual.SetBrush(&glow_brush)?;
        glow_visual.SetOpacity(0.)?;

        let rim_visual = comp.CreateShapeVisual()?;
        let rim_shape = comp.CreateSpriteShapeWithGeometry(&path)?;
        rim_shape.SetStrokeBrush(&nightfall::finish(comp, true)?)?;
        rim_shape.SetStrokeThickness(0.74)?;
        rim_visual.Shapes()?.Append(&rim_shape)?;

        let art_kids = art.Children()?;
        art_kids.InsertAtTop(&glow_visual)?;
        art_kids.InsertAtTop(&rim_visual)?;
        parent.Children()?.InsertAtBottom(&art)?;
        if let Some(vis) = &blur_visual {
            parent.Children()?.InsertAtBottom(vis)?;
        }
        let pill = Self {
            path: RefCell::new(path),
            blur_visual,
            blur_enabled: Cell::new(true),
            blur_clip: RefCell::new(blur_clip),
            art,
            compact: compact.clone(),
            fill,
            glow_visual,
            glow_clip: RefCell::new(glow_clip),
            glow_brush,
            rim_visual,
            rim_shape,
            glow_active: Cell::new(false),
            last_cursor: Cell::new(None),
            prism_stretch: Cell::new(1.0),
            profile: Cell::new(profile),
            viewport: Cell::new(Box2::default()),
        };
        pill.fit(false)?;
        Ok(pill)
    }
    // The path uses pill-local coordinates. These opposing offsets allow
    // negative coordinates above the dock without allocating panel-sized
    // backing textures for each of the six idle pills.
    fn fit(&self, keep_old: bool) -> Result<()> {
        let p = self.profile.get();
        let old = self.viewport.get();
        let mut left = -5f32;
        let mut right = p.w + 5.;
        let mut top = -19f32;
        match p.orbit {
            Orbit::Wing(extra) => right += extra,
            Orbit::Rail => top = -52.,
            _ => {}
        }
        if let Some(sheet) = p.panel {
            let a = sheet.rect;
            // Reserve a little room for elastic settling. Compact surfaces
            // stay small and release this larger viewport immediately on close.
            left = left.min(a.x - 12.);
            right = right.max(a.x + a.w + 12.);
            top = top.min(a.y - 20.);
        }
        if keep_old {
            left = left.min(old.x);
            top = top.min(old.y);
            right = right.max(old.x + old.w);
        }
        let area = b(left, top, right - left, p.h + 3. - top);
        if area != old {
            if let Some(vis) = &self.blur_visual {
                vis.SetOffset(xyz(left, top, 0.))?;
                vis.SetSize(v(area.w, area.h))?;
            }
            if let Some(clip) = self.blur_clip.borrow().as_ref() {
                clip.SetOffset(v(-left, -top))?;
            }
            self.art.SetOffset(xyz(left, top, 0.))?;
            self.art.SetSize(v(area.w, area.h))?;
            self.fill.SetOffset(v(-left, -top))?;
            self.glow_visual.SetSize(v(area.w, area.h))?;
            self.glow_clip.borrow().SetOffset(v(-left, -top))?;
            self.rim_visual.SetSize(v(area.w, area.h))?;
            self.rim_shape.SetOffset(v(-left, -top))?;
            self.viewport.set(area);
        }
        Ok(())
    }
    fn update(&self, comp: &Compositor, next: Profile, duration: i64, resize: bool) -> Result<()> {
        let old = self.profile.replace(next);
        let prev_view = self.viewport.get();
        if old.panel != next.panel || old.orbit != next.orbit {
            self.fit(duration > 0)?;
        }
        let next_view = self.viewport.get();
        let shrank = next_view.w < prev_view.w || next_view.h < prev_view.h;
        let target = next.outline().path()?;
        if duration == 0 {
            if (old.panel.is_some() && next.panel.is_none()) || shrank {
                // An immediate dismissal or shrink can interrupt an opening on
                // the compositor thread. Its last Path value must never land on
                // the smaller visual after the viewport has shrunk.
                let rest = comp.CreatePathGeometry()?;
                rest.SetPath(&target)?;
                let clip = comp.CreateGeometricClipWithGeometry(&rest)?;
                let glow_clip = comp.CreateGeometricClipWithGeometry(&rest)?;
                glow_clip.SetOffset(v(-next_view.x, -next_view.y))?;
                if let Some(vis) = &self.blur_visual {
                    let bclip = comp.CreateGeometricClipWithGeometry(&rest)?;
                    bclip.SetOffset(v(-next_view.x, -next_view.y))?;
                    vis.SetClip(&bclip)?;
                    self.blur_clip.replace(Some(bclip));
                }
                self.fill.SetGeometry(&rest)?;
                self.glow_visual.SetClip(&glow_clip)?;
                self.glow_clip.replace(glow_clip);
                self.rim_shape.SetGeometry(&rest)?;
                self.compact.SetClip(&clip)?;
                self.path.replace(rest);
                return Ok(());
            }
            let path = self.path.borrow();
            path.StopAnimation(h!("Path"))?;
            return path.SetPath(&target);
        }
        // An implicit first frame picks up the actual presentation value on
        // direction changes. There is no animation clock on the UI thread.
        let a = comp.CreatePathKeyFrameAnimation()?;
        a.SetDuration(ms(duration))?;
        if let Some((from, to)) = old.icon.zip(next.icon).filter(|(from, to)| {
            old.orbit != Orbit::Rail
                && next.orbit != Orbit::Rail
                && old.panel.is_none()
                && next.panel.is_none()
                && from.center != to.center
        }) {
            // Keep the first frame implicit even on a rapid reversal.
            // One extra path suffices for a single slot, three for skips.
            let skip = (to.center - from.center).abs() > 33.;
            let travel = comp.CreateCubicBezierEasingFunction(v(0.27, 0.32), v(0.61, 0.76))?;
            for (t, time) in [(0.25, 0.12), (0.5, 0.26), (0.75, 0.45)] {
                if skip || t == 0.5 {
                    let key = old.sweep(next, from, to, t).path()?;
                    a.InsertKeyFrameWithEasingFunction(time, &key, &travel)?;
                }
            }
            let settle = comp.CreateCubicBezierEasingFunction(v(0.17, 0.59), v(0.35, 1.))?;
            a.InsertKeyFrameWithEasingFunction(1., &target, &settle)?;
        } else {
            let ease = if resize || next.panel.is_some() || old.panel.is_some() {
                Scene::dock_curve(comp, duration)?
            } else {
                comp.CreateCubicBezierEasingFunction(v(0.19, 0.83), v(0.20, 1.))?
            };
            a.InsertKeyFrameWithEasingFunction(1., &target, &ease)?;
        }
        self.path.borrow().StartAnimation(h!("Path"), &a)
    }
    pub(super) fn resize(&self, comp: &Compositor, visible: f32, duration: i64) -> Result<()> {
        self.update(
            comp,
            Profile {
                visible,
                ..self.profile.get()
            },
            duration,
            true,
        )
    }
    pub(super) fn clip_content(&self, comp: &Compositor, node: &SpriteVisual) -> Result<()> {
        node.SetClip(&comp.CreateGeometricClipWithGeometry(&*self.path.borrow())?)
    }
    fn label(&self, comp: &Compositor, show: bool, duration: i64) -> Result<()> {
        let target = if show { 1. } else { 0. };
        if duration == 0 {
            self.compact.StopAnimation(h!("Opacity"))?;
            return self.compact.SetOpacity(target);
        }
        let fade = comp.CreateScalarKeyFrameAnimation()?;
        fade.SetDuration(ms(if show {
            duration
        } else {
            (duration / 8).clamp(1, 82)
        }))?;
        let ease = if show {
            fade.InsertKeyFrame(0.78, 0.)?;
            comp.CreateCubicBezierEasingFunction(v(0.36, 0.), v(0.62, 1.))?
        } else {
            comp.CreateCubicBezierEasingFunction(v(0.30, 0.12), v(0.52, 1.))?
        };
        fade.InsertKeyFrameWithEasingFunction(1., target, &ease)?;
        self.compact.StartAnimation(h!("Opacity"), &fade)
    }
    fn open(&self, comp: &Compositor, anchor: Box2, l: &Layer, duration: i64) -> Result<()> {
        let a = l.bounds;
        let rect = b(a.x - anchor.x, a.y - anchor.y, a.w, a.h);
        let sheet = Sheet {
            rect,
            radius: l.radius,
        };
        // Use the owner's path for the content as well. Text and icons are
        // always drawn at their final DPI and never stretched to fit a pill.
        let clip = comp.CreateGeometricClipWithGeometry(&*self.path.borrow())?;
        clip.SetOffset(v(-rect.x, -rect.y))?;
        l.node.SetClip(&clip)?;
        let p = self.profile.get();
        if self.glow_active.replace(false) {
            self.last_cursor.set(None);
            self.glow_visual.StopAnimation(h!("Opacity"))?;
            self.glow_visual.SetOpacity(0.)?;
        }
        if p.panel.is_none() {
            self.label(comp, false, duration)?;
        }
        if p.panel != Some(sheet) {
            self.update(
                comp,
                Profile {
                    panel: Some(sheet),
                    ..p
                },
                duration,
                false,
            )?;
        }
        Ok(())
    }
    fn close(&self, comp: &Compositor, duration: i64) -> Result<()> {
        let p = self.profile.get();
        if p.panel.is_some() {
            self.label(comp, true, duration)?;
            self.update(comp, Profile { panel: None, ..p }, duration, false)?;
        }
        Ok(())
    }
    pub(super) fn track_glow(&self, scene: &Scene, local: (f32, f32)) -> Result<()> {
        let p = self.profile.get();
        if p.panel.is_some() {
            return self.clear_glow(scene);
        }
        let view = self.viewport.get();
        let min_x = (p.w - p.visible).max(0.);
        let lx = local.0.clamp(min_x, p.w);
        let ly = local.1.clamp(-14., p.h);
        if !scene.motion {
            let cx = p.w - p.visible * 0.5 - view.x;
            let cy = p.h * 0.5 - view.y;
            self.glow_brush.SetEllipseCenter(v(cx, cy))?;
            self.glow_brush.SetEllipseRadius(v(114., 66.))?;
            self.glow_brush.SetGradientOriginOffset(v(0., 0.))?;
        } else {
            let (vx, vy) = self.last_cursor.get().map_or((0., 0.), |(px, py)| {
                ((lx - px).clamp(-18., 18.), (ly - py).clamp(-18., 18.))
            });
            self.last_cursor.set(Some((lx, ly)));
            let stretch = self.prism_stretch.get().clamp(0.0, 2.0);
            let rx = 114. * (1. + vx.abs() * 0.025 * stretch);
            let ry = 66. * (1. + vy.abs() * 0.02 * stretch);
            self.glow_brush
                .SetEllipseCenter(v(lx - view.x, ly - view.y))?;
            self.glow_brush.SetEllipseRadius(v(rx, ry))?;
            self.glow_brush.SetGradientOriginOffset(v(
                (-vx * 0.45).clamp(-10., 10.),
                (-vy * 0.45).clamp(-8., 8.),
            ))?;
        }
        if !self.glow_active.replace(true) {
            scene.alpha(&self.glow_visual, 1., 140)?;
        }
        Ok(())
    }
    pub(super) fn apply_theme(
        &self,
        scene: &Scene,
        tokens: &crate::theme_studio::ThemeTokens,
    ) -> Result<()> {
        let comp = &scene.comp;
        let tokens = tokens.clamped();
        let brush = scene.themed_frost(&tokens);
        if let (Some(vis), Some(tint)) = (&self.blur_visual, &brush) {
            vis.SetBrush(tint)?;
        }
        let clamped = tokens.for_backdrop(self.blur_visual.is_some() && brush.is_some());
        self.blur_enabled.set(clamped.optics.frost_sigma > 0.);
        if let Some(vis) = &self.blur_visual {
            vis.SetOpacity(
                if self.blur_enabled.get() && self.profile.get().orbit != Orbit::Content {
                    1.0
                } else {
                    0.0
                },
            )?;
        }
        self.prism_stretch
            .set(clamped.optics.prism_velocity_stretch);
        self.fill
            .SetFillBrush(&crate::theme_studio::surface_brush(comp, &clamped, false)?)?;
        self.rim_shape
            .SetStrokeBrush(&crate::theme_studio::surface_brush(comp, &clamped, true)?)?;
        let stops = self.glow_brush.ColorStops()?;
        stops.Clear()?;
        for (pos, argb) in clamped.prism_glow_stops() {
            stops.Append(&comp.CreateColorGradientStopWithOffsetAndColor(pos, color(argb))?)?;
        }
        Ok(())
    }
    pub(super) fn clear_glow(&self, scene: &Scene) -> Result<()> {
        self.last_cursor.set(None);
        if self.glow_active.replace(false) {
            scene.alpha(&self.glow_visual, 0., 140)?;
        }
        Ok(())
    }
}
impl Layer {
    pub(crate) fn orbit_skin(&self, scene: &Scene, orbit: Orbit, duration: i64) -> Result<()> {
        let Some(skin) = &self.skin else {
            return Ok(());
        };
        let cur = skin.profile.get();
        if cur.orbit == orbit {
            return Ok(());
        }
        let opacity = if orbit == Orbit::Content { 0. } else { 1. };
        skin.art.SetOpacity(opacity)?;
        if let Some(vis) = &skin.blur_visual {
            vis.SetOpacity(if skin.blur_enabled.get() { opacity } else { 0. })?;
        }
        skin.update(
            &scene.comp,
            Profile { orbit, ..cur },
            if scene.motion { duration } else { 0 },
            true,
        )
    }

    pub fn apply_theme(
        &self,
        scene: &Scene,
        tokens: &crate::theme_studio::ThemeTokens,
    ) -> Result<()> {
        if let Some(p) = &self.skin {
            p.apply_theme(scene, tokens)?;
        }
        Ok(())
    }
    pub fn track_glow(&self, scene: &Scene, local: (f32, f32)) -> Result<()> {
        if let Some(p) = &self.skin {
            p.track_glow(scene, local)?;
        }
        Ok(())
    }
    pub fn clear_glow(&self, scene: &Scene) -> Result<()> {
        if let Some(p) = &self.skin {
            p.clear_glow(scene)?;
        }
        Ok(())
    }
    pub fn holding_panel(&self) -> bool {
        self.skin
            .as_ref()
            .is_some_and(|p| p.profile.get().panel.is_some())
    }
    pub fn joined_to(&self, source: &Layer) -> bool {
        self.join
            .borrow()
            .as_ref()
            .zip(source.skin.as_ref())
            .is_some_and(|(a, b)| Rc::ptr_eq(a, b))
    }
    pub fn base_bounds(&self) -> Box2 {
        let mut a = self.bounds;
        if let Some(p) = &self.skin {
            let w = p.profile.get().visible;
            a.x += a.w - w;
            a.w = w;
        }
        a
    }
    pub fn trim(&self) -> Result<bool> {
        if let Some(p) = &self.skin {
            if p.path
                .borrow()
                .TryGetAnimationController(h!("Path"))
                .is_err()
            {
                p.fit(false)?;
                return Ok(true);
            }
            return Ok(false);
        }
        Ok(true)
    }
}
impl Scene {
    pub fn arch(&self, bar: &Layer, x: Option<Crown>, duration: i64) -> Result<()> {
        if let Some(skin) = &bar.skin {
            let p = skin.profile.get();
            if x != p.icon {
                let next = Profile { icon: x, ..p };
                if p.panel.is_some() {
                    skin.profile.set(next);
                } else {
                    skin.update(
                        &self.comp,
                        next,
                        if self.motion { duration } else { 0 },
                        false,
                    )?;
                }
            }
        }
        Ok(())
    }
    pub fn sheet(&self, area: Box2, r: f32) -> Result<Layer> {
        let mut layer = self.texture(area, 0., 1., None)?;
        layer.radius = r;
        self.add_edges(&mut layer)?;
        Ok(layer)
    }
    pub fn bind(&self, l: &Layer, source: &Layer, duration: i64) -> Result<()> {
        let Some(p) = &source.skin else {
            return Err(Error::from(windows::Win32::Foundation::E_INVALIDARG));
        };
        let duration = if self.motion { duration } else { 0 };
        p.open(&self.comp, source.bounds, l, duration)?;
        l.join.replace(Some(p.clone()));
        Ok(())
    }
    pub fn expand(&self, l: &Layer, source: &Layer, duration: i64) -> Result<()> {
        let opening = source.skin.as_ref().and_then(|p| p.profile.get().panel);
        let reversing = opening.is_none()
            && source.skin.as_ref().is_some_and(|p| {
                p.path
                    .borrow()
                    .TryGetAnimationController(h!("Path"))
                    .is_ok()
            });
        let start = if let Some(s) = opening {
            b(
                s.rect.x + source.bounds.x,
                s.rect.y + source.bounds.y,
                s.rect.w,
                s.rect.h,
            )
        } else {
            source.base_bounds()
        };
        self.reset(l)?;
        self.bind(l, source, duration)?;
        if !self.motion {
            return Ok(());
        }
        if !l.marks.is_empty() && opening.is_none() && !reversing {
            return self.travel(l, start, duration, true);
        }
        self.fit_page(l, start, duration, true)?;
        if opening.is_some() || reversing {
            return self.fade(l, 0., 1., 106);
        }
        let fade = self.comp.CreateScalarKeyFrameAnimation()?;
        fade.SetDuration(ms(duration))?;
        fade.InsertKeyFrame(0., 0.)?;
        fade.InsertKeyFrame(0.19, 0.)?;
        let appear = self
            .comp
            .CreateCubicBezierEasingFunction(v(0.20, 0.15), v(0.25, 1.))?;
        fade.InsertKeyFrameWithEasingFunction(0.72, 1., &appear)?;
        fade.InsertKeyFrame(1., 1.)?;
        l.node.StartAnimation(h!("Opacity"), &fade)
    }
    // Artwork follows the same baseline and timing curve as the outline
    // both ways. On reversal let Composition use its presentation value.
    pub fn fit_page(&self, l: &Layer, start: Box2, duration: i64, opening: bool) -> Result<()> {
        let end = l.bounds;
        // The skin does the large change of size. Reveal almost life-sized
        // text and icons through that moving contour, with a short follow-through.
        let scale = (start.w / end.w).min(start.h / end.h).clamp(0.934, 1.);
        let dx = ((start.x + start.w * 0.5) - (end.x + end.w * 0.5)).clamp(-23., 23.);
        let dy = (start.y + start.h - end.y - end.h).clamp(-14., 14.) + (1. - scale) * 83.;
        l.content.SetCenterPoint(xyz(end.w * 0.5, end.h, 0.))?;
        let ease = Self::dock_curve(&self.comp, duration)?;
        if (start.h - end.h).abs() > 32. || (start.w - end.w).abs() > 30. {
            self.move_edges(l, start, duration, opening, &ease)?;
        }
        for (prop, from, to) in [
            (h!("Scale"), xyz(scale, scale, 1.), xyz(1., 1., 1.)),
            (h!("Offset"), xyz(dx, dy, 0.), xyz(0., 0., 0.)),
        ] {
            if from == to {
                continue;
            }
            let a = self.comp.CreateVector3KeyFrameAnimation()?;
            a.SetDuration(ms(duration))?;
            if opening {
                a.InsertKeyFrame(0., from)?;
            }
            a.InsertKeyFrameWithEasingFunction(1., if opening { to } else { from }, &ease)?;
            l.content.StartAnimation(prop, &a)?;
        }
        Ok(())
    }
    pub(super) fn unbind(&self, l: &Layer, animated: bool) -> Result<bool> {
        let Some(pill) = l.join.take() else {
            return Ok(false);
        };
        let duration = if animated && self.motion {
            CLOSE_PANEL
        } else {
            0
        };
        if duration > 0 {
            let p = pill.profile.get();
            if let Some(sheet) = p.panel {
                let dest = b(
                    l.bounds.x - sheet.rect.x + p.w - p.visible,
                    l.bounds.y - sheet.rect.y,
                    p.visible,
                    p.h,
                );
                if l.marks.is_empty() {
                    self.fit_page(l, dest, duration, false)?;
                } else {
                    self.travel(l, dest, duration, false)?;
                }
            }
        }
        pill.close(&self.comp, duration)?;
        Ok(true)
    }
    pub fn raise(&self, l: &Layer) -> Result<()> {
        let children = self.root.Children()?;
        children.Remove(&l.node)?;
        children.InsertAtTop(&l.node)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Layout, Mode};

    fn mix(a: Vector2, b: Vector2, t: f32) -> Vector2 {
        v(a.X + (b.X - a.X) * t, a.Y + (b.Y - a.Y) * t)
    }
    // Sample the actual cubic outline that Windows interpolates. Testing only
    // the final hover size misses clipping during a reversal between slots.
    fn sample(first: &Contour, last: &Contour, f: f32) -> Vec<Vector2> {
        assert_eq!(first.curves.len(), last.curves.len());
        let mut p = mix(first.start, last.start, f);
        let mut points = vec![p];
        for (a, b) in first.curves.iter().zip(&last.curves) {
            let [q, r, s] = std::array::from_fn(|i| mix(a[i], b[i], f));
            for i in 1..=10 {
                let t = i as f32 / 10.;
                let a = mix(p, q, t);
                let b = mix(q, r, t);
                let c = mix(r, s, t);
                points.push(mix(mix(a, b, t), mix(b, c, t), t));
            }
            p = s;
        }
        points
    }
    fn inside(points: &[Vector2], x: f32, y: f32) -> bool {
        let mut inside = false;
        for w in points.windows(2) {
            let (a, b) = (w[0], w[1]);
            if (a.Y > y) != (b.Y > y) && x < (b.X - a.X) * (y - a.Y) / (b.Y - a.Y) + a.X {
                inside = !inside;
            }
        }
        inside
    }
    fn profile(l: Layout, i: Option<usize>) -> Profile {
        let w = l.apps.w;
        Profile {
            w,
            h: l.apps.h,
            visible: w,
            orbit: Orbit::Independent,
            radius: 17.5,
            icon: i.filter(|n| *n < l.cols).map(|n| Crown {
                center: l.icon(n).x - l.apps.x + 16.,
                roundness: 0.,
            }),
            panel: None,
        }
    }

    #[test]
    fn orbit_shoulders_stay_smooth_and_the_tab_survives_hover() {
        let l = Layout::new(1440., 807., Mode::Bar).with_pins(6);
        for i in 0..l.slots {
            let p = Profile {
                orbit: Orbit::Rail,
                ..profile(l, Some(i))
            };
            let cx = p.w / 2.;
            for dx in [-145., 0., 145.] {
                assert_eq!(p.arch(cx + dx), (-42., 0.));
            }
            assert!(p.arch(cx + 184.).0.abs() < 0.001);
            assert_eq!(
                p.outline().curves.len(),
                profile(l, None).outline().curves.len()
            );
        }
    }

    #[test]
    fn hovered_icons_and_badges_fit_through_fast_sweeps() {
        for count in [0, 1, 2, 9, 14, 15, 17, 33] {
            let l = Layout::new(1440., 807., Mode::Bar).with_pins(count);
            let end = l.cols - 1;
            let mut transitions = vec![(None, Some(0)), (Some(0), Some(end)), (Some(end), None)];
            for i in 1..=end {
                transitions.push((Some(i - 1), Some(i)));
            }
            for (prev, next) in transitions {
                for roundness in [0., 0.5, 1.] {
                    let shape = |at| {
                        let mut p = profile(l, at);
                        if let Some(ref mut c) = p.icon {
                            c.roundness = roundness;
                        }
                        p.outline()
                    };
                    let start = shape(prev);
                    let target = shape(next);
                    for n in 0..=6 {
                        let t = n as f32 / 6.;
                        let shape = sample(&start, &target, t);
                        for j in 0..l.cols {
                            let (a, ka) = l.icon_pose(j, prev);
                            let (b, kb) = l.icon_pose(j, next);
                            let k = ka + (kb - ka) * t;
                            let x = a.x + (b.x - a.x) * t + 14. - l.apps.x;
                            let y = a.y + (b.y - a.y) * t + 28. - l.apps.y;
                            // Includes the four corners of a completely square
                            // 24 px icon and the extremes of a multi-window chip.
                            let mut check = vec![(-12., 26.), (12., 26.), (-12., 2.), (12., 2.)];
                            if j > 0 {
                                check.extend([
                                    (3.5, 27.),
                                    (7.5, 27.),
                                    (13., 21.5),
                                    (11.4, 25.4),
                                    (9.6, 26.6),
                                ]);
                            }
                            for (dx, dy) in check {
                                let (u, w) = (x + dx * k, y - dy * k);
                                for (x, y) in [(u - 1., w), (u + 1., w), (u, w - 1.4), (u, w + 1.)]
                                {
                                    assert!(inside(&shape,x,y),
                                    "slot {j} at {x:.1}, {y:.1} too close to edge with {count} apps / {prev:?} to {next:?}, t={t}");
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn traveling_arch_covers_square_icons_and_badges_at_keyframes() {
        let l = Layout::new(1440., 810., Mode::Bar);
        for (start, end) in [(0, 1), (2, 3), (3, 2), (9, 8), (8, 9), (2, 7), (9, 1)] {
            let p = profile(l, Some(start));
            let q = profile(l, Some(end));
            for (t, f) in [(0.25, 0.50), (0.5, 0.81), (0.75, 0.94)] {
                if start.abs_diff(end) == 1 && t != 0.5 {
                    continue;
                }
                let key = p.sweep(q, p.icon.unwrap(), q.icon.unwrap(), t);
                let shape = sample(&key, &key, 1.);
                // f is the progress of the scale easing at the path keyframe.
                for i in [start, end] {
                    let (a, ka) = l.icon_pose(i, Some(start));
                    let (b, kb) = l.icon_pose(i, Some(end));
                    let k = ka + (kb - ka) * f;
                    let x = a.x + (b.x - a.x) * f + 14. - l.apps.x;
                    let y = a.y + (b.y - a.y) * f + 28. - l.apps.y;
                    for (u, h) in [(-12., 26.), (12., 26.), (7.5, 27.), (9.6, 26.6)] {
                        assert!(
                            inside(&shape, x + u * k, y - h * k - 1.),
                            "icon {i}, {start} -> {end}, phase {t}, point {u} {h}"
                        );
                    }
                }
            }
        }
    }
    #[test]
    fn crest_is_rounded_and_travels_between_the_icons() {
        let l = Layout::new(1440., 810., Mode::Bar);
        for (start, end) in [(0, 1), (1, 0), (2, 3), (9, 8), (2, 6), (7, 1)] {
            let p = profile(l, Some(start));
            let q = profile(l, Some(end));
            let a = p.icon.unwrap();
            let b = q.icon.unwrap();
            assert!(p.arch(a.center).0 < p.arch(a.center + 4.).0);
            let middle = p.sweep(q, a, b, 0.5);
            let points = sample(&middle, &middle, 1.);
            let top = points.iter().min_by(|a, b| a.Y.total_cmp(&b.Y)).unwrap();
            assert!((top.X - (a.center + b.center) / 2.).abs() < 1.);
            assert!(top.Y < -6.8 && top.Y > -8.);
        }
    }
    #[test]
    fn shape_stays_in_its_own_slot_and_tracks_the_artwork() {
        let layout = Layout::new(1440., 807., Mode::Bar);
        let mut p = profile(layout, Some(4));
        let x = p.icon.unwrap().center;
        let shoulder = p.arch(x + 14.).0;
        assert_eq!(p.arch(x).0, -7.);
        assert_eq!(p.arch(x + 30.).0, 0.);
        p.icon.as_mut().unwrap().roundness = 1.;
        assert!(p.arch(x + 14.).0 > shoulder + 1.);
        assert_eq!(p.arch(x + 26.).0, 0.);
        let mut icon = Picture {
            w: 32,
            h: 32,
            data: vec![0; 32 * 32 * 4],
        };
        assert_eq!(icon.roundness(false), 1.);
        assert_eq!(icon.roundness(true), 0.);
        icon.data.fill(255);
        assert_eq!(icon.roundness(false), 0.);
    }
    #[test]
    fn hovering_a_lower_row_preserves_the_markers_above() {
        for count in [17, 28, 48, 105] {
            let l = Layout::new(1420., 807., Mode::Bar).with_pins(count);
            for i in l.cols..l.slots {
                let a = l.lifted(i);
                assert!(a.y > l.icon(i - l.cols).y + 40.);
                assert!(a.y + a.h < l.apps.y + l.apps.h);
                assert!(a.x > l.apps.x && a.x + a.w < l.apps.x + l.apps.w);
                assert_eq!(
                    l.icon_pose(i - l.cols, Some(i)),
                    l.icon_pose(i - l.cols, None)
                );
            }
        }
    }
    #[test]
    fn the_pill_itself_grows_and_never_leaves_a_narrow_foot() {
        for (width, visible, h, w, height, offset) in [
            (204., 204., 35., 388., 536., -94.),
            (204., 90., 35., 422., 478., -93.),
            (130., 130., 35., 422., 478., -146.),
            (324., 324., 42., 416., 700., -46.),
            (110., 110., 35., 396., 423., -158.),
            (338., 338., 35., 642., 634., -268.),
            (80., 80., 35., 272., 330., -174.),
        ] {
            let compact = Profile {
                w: width,
                h,
                visible,
                radius: h / 2.,
                orbit: Orbit::Independent,
                icon: None,
                panel: None,
            };
            let origin = compact.outline();
            let open = Profile {
                panel: Some(Sheet {
                    rect: b(offset, h - height, w, height),
                    radius: 22.,
                }),
                ..compact
            }
            .outline();
            for n in 0..=16 {
                let t = n as f32 / 16.;
                let outline = sample(&origin, &open, t);
                let left = (width - visible) * (1. - t) + offset * t;
                let right = width * (1. - t) + (offset + w) * t;
                let x = (left + right) * 0.5;
                let r = compact.radius * (1. - t) + 22. * t;
                let top = (h - height) * t;
                let low = h - r;
                assert!(inside(&outline, x, h - 0.2));
                for u in [left + 0.8, right - 0.8] {
                    assert!(inside(&outline, u, low), "foot at {u} {t} {width}");
                    assert!(inside(&outline, u, top + r), "head at {u} {t} {width}");
                }
                for i in 1..=49 {
                    let y = top + (h - top) * i as f32 / 50.;
                    assert!(inside(&outline, x, y), "gap {width}, {t}, {x}, {y}");
                }
                assert!(outline.iter().all(|p| p.Y <= h + 0.01));
            }
        }
    }

    #[test]
    fn clock_wipe_keeps_battery_and_right_edge_still() {
        let full = Profile {
            w: 204.,
            h: 35.,
            visible: 204.,
            orbit: Orbit::Independent,
            radius: 17.5,
            icon: None,
            panel: None,
        };
        let short = Profile {
            visible: 90.,
            ..full
        };
        for i in 0..=10 {
            let t = i as f32 / 10.;
            let p = sample(&full.outline(), &short.outline(), t);
            assert!(p.iter().all(|p| p.X >= 114. * t - 0.001 && p.X <= 204.001));
            assert!(inside(&p, 195., 17.5));
            assert!(inside(&p, 125., 17.5));
        }
    }
    #[test]
    fn far_icons_have_no_displacement_or_scale_change() {
        let l = Layout::new(1440., 807., Mode::Bar);
        for i in 0..l.slots {
            let p = profile(l, Some(i));
            for j in 0..l.slots {
                if i.abs_diff(j) > 2 {
                    assert_eq!(l.icon_pose(j, Some(i)), l.icon_pose(j, None));
                    assert_eq!(p.arch(l.icon(j).x + 16. - l.apps.x).0, 0.);
                }
            }
        }
    }
}
