//! Retained composition surfaces. Coordinates are DIPs, textures are native pixels.
#[path = "clock_pill.rs"]
mod clock_pill;
#[path = "lens.rs"]
mod lens;
#[path = "liquid.rs"]
mod liquid;
pub use clock_pill::ClockPill;
pub use lens::Lens;
use std::{cell::RefCell, collections::HashMap, rc::Rc};
use windows::{
    core::*,
    Foundation::{Size, TimeSpan},
    Graphics::DirectX::*,
    Win32::{
        Foundation::{HMODULE, HWND, POINT},
        Graphics::{
            Direct2D::{Common::*, *},
            Direct3D::*,
            Direct3D11::*,
            DirectWrite::*,
            Dxgi::{Common::*, IDXGIDevice},
        },
        System::WinRT::Composition::*,
    },
    UI::Composition::{Desktop::DesktopWindowTarget, *},
};
use windows_numerics::{Matrix3x2, Vector2, Vector3};

pub const WHITE: u32 = 0xfffafafa;
pub const DIM: u32 = 0xffc4d1e0;
pub const FAINT: u32 = 0xffa4b5c8;
pub const GOLD: u32 = 0xffffc267;
pub const BLUE: u32 = 0xff73bdff;
pub const TILE: u32 = 0x12ffffff;
pub const HOVER: u32 = 0x25ffffff;

#[derive(Clone, Default, PartialEq)]
pub struct Picture {
    pub data: Vec<u8>,
    pub w: u32,
    pub h: u32,
}
impl Picture {
    /// Use a DPI-sized, prefiltered texture, never upscaling a small original.
    /// Windows image providers may return straight or premultiplied alpha.
    pub fn icon_ready(mut self, target: usize) -> Self {
        if self.w == 0
            || self.h == 0
            || self.w > 512
            || self.h > 512
            || self.data.len() != self.w as usize * self.h as usize * 4
        {
            return Self::default();
        }
        let mut alpha = false;
        for p in self.data.as_chunks::<4>().0 {
            if p[3] != 0 && p[3] < 250 && p[..3].iter().any(|&v| v > p[3].saturating_add(4)) {
                alpha = true;
                break;
            }
        }
        for p in self.data.as_chunks_mut::<4>().0 {
            let a = p[3];
            for v in &mut p[..3] {
                *v = if alpha {
                    ((*v as u16 * a as u16 + 127) / 255) as u8
                } else {
                    (*v).min(a)
                };
            }
        }
        // Some AppsFolder providers put a small icon inside a large, almost
        // transparent plate. Ignore the plate to find the actual artwork. Leave
        // deliberately narrow shapes and normal built-in margins alone.
        if self.w == self.h {
            let n = self.w as usize;
            let (mut left, mut top, mut right, mut bottom) = (n, n, 0, 0);
            for (i, pixel) in self.data.as_chunks::<4>().0.iter().enumerate() {
                if pixel[3] >= 96 {
                    left = left.min(i % n);
                    top = top.min(i / n);
                    right = right.max(i % n + 1);
                    bottom = bottom.max(i / n + 1);
                }
            }
            if right == 0 && self.data.as_chunks::<4>().0.iter().all(|p| p[3] == 0) {
                return Self::default();
            }
            let extent = right.saturating_sub(left).max(bottom.saturating_sub(top));
            if extent >= 12 && extent * 3 < n * 2 {
                let side = extent + 2 * (extent / 26).max(1);
                let x = (left + right)
                    .saturating_sub(side)
                    .div_ceil(2)
                    .min(n - side);
                let y = (top + bottom)
                    .saturating_sub(side)
                    .div_ceil(2)
                    .min(n - side);
                let mut cropped = Vec::with_capacity(side * side * 4);
                for row in y..y + side {
                    let a = (row * n + x) * 4;
                    cropped.extend_from_slice(&self.data[a..a + side * 4]);
                }
                self.data = cropped;
                self.w = side as u32;
                self.h = self.w;
            }
        }
        let target = target.clamp(64, 256);
        if self.w as usize <= target || self.w != self.h {
            return self;
        }
        let n = self.w as usize;
        let mut out = vec![0; target * target * 4];
        // The common 256 -> 128 case is an exact 2x2 coverage average.
        if n == target * 2 {
            let pixels = self.data.as_chunks::<4>().0;
            for (y, row) in out.chunks_exact_mut(4 * target).enumerate() {
                for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let i = 2 * (y * n + x);
                    for (ch, byte) in pixel.iter_mut().enumerate() {
                        *byte = ((pixels[i][ch] as u16
                            + pixels[i + 1][ch] as u16
                            + pixels[i + n][ch] as u16
                            + pixels[i + n + 1][ch] as u16
                            + 2)
                            / 4) as u8;
                    }
                }
            }
        } else {
            // Premultiplied area filter for non-integral ratios.
            let spans: Vec<_> = (0..target)
                .map(|i| {
                    let lo = i * n;
                    let hi = lo + n;
                    (lo / target..=(hi - 1) / target)
                        .map(|j| (j, (hi.min((j + 1) * target) - lo.max(j * target)) as u32))
                        .collect::<Vec<_>>()
                })
                .collect();
            let divisor = (n * n) as u32;
            for (y, rows) in spans.iter().enumerate() {
                for (x, cols) in spans.iter().enumerate() {
                    let mut sum = [divisor / 2; 4];
                    for &(r, wy) in rows {
                        for &(col, wx) in cols {
                            let pixel = &self.data[(r * n + col) * 4..][..4];
                            for ch in 0..4 {
                                sum[ch] += u32::from(pixel[ch]) * wy * wx;
                            }
                        }
                    }
                    for ch in 0..4 {
                        out[(y * target + x) * 4 + ch] = (sum[ch] / divisor) as u8;
                    }
                }
            }
        }
        Self {
            w: target as u32,
            h: target as u32,
            data: out,
        }
    }
}
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Box2 {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}
pub fn b(x: f32, y: f32, w: f32, h: f32) -> Box2 {
    Box2 { x, y, w, h }
}
impl Box2 {
    pub fn has(self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }

    fn rect(self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.x + self.w,
            bottom: self.y + self.h,
        }
    }
    fn rounded(self, r: f32) -> D2D1_ROUNDED_RECT {
        D2D1_ROUNDED_RECT {
            rect: self.rect(),
            radiusX: r,
            radiusY: r,
        }
    }
}
fn c(col: u32) -> D2D1_COLOR_F {
    let f = |n: u32| ((col >> n) & 255) as f32 / 255.;
    D2D1_COLOR_F {
        r: f(16),
        g: f(8),
        b: f(0),
        a: f(24),
    }
}
fn v(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}
fn xyz(x: f32, y: f32, z: f32) -> Vector3 {
    Vector3 { X: x, Y: y, Z: z }
}
/// Return a uniform scale and the visible local portion at the start or
/// end of an expansion. A card that unfolds downward keeps its top in place.
fn crop_at(a: Box2, source: Box2) -> (f32, Vector2, Vector2) {
    let k = (source.w / a.w).max(source.h / a.h);
    let size = v((source.w / k).min(a.w), (source.h / k).min(a.h));
    let offset = v(
        (a.w - size.X) * 0.5,
        if (a.y - source.y).abs() < 1. && source.h < a.h {
            0.
        } else {
            a.h - size.Y
        },
    );
    (k, offset, size)
}

fn ms(n: i64) -> TimeSpan {
    TimeSpan {
        Duration: n * 10000,
    }
}
type Formats = RefCell<HashMap<(u8, u8, bool), IDWriteTextFormat>>;
pub struct Scene {
    pub comp: Compositor,
    dev: CompositionGraphicsDevice,
    _target: DesktopWindowTarget,
    root: ContainerVisual,
    wave: RefCell<Option<liquid::Wave>>,
    text: IDWriteFactory,
    formats: Formats,
    pub scale: f32,
    pub motion: bool,
}
#[derive(Clone)]
pub struct Layer {
    skin: Option<Rc<liquid::Membrane>>,
    pub content: SpriteVisual,
    density: f32,
    pub node: SpriteVisual,
    mask: Option<CompositionRoundedRectangleGeometry>,
    radius: f32,
    surface: CompositionDrawingSurface,
    pub bounds: Box2,
}
/// Compositor-only rollover for unrelated control sizes. No surface allocation
/// or Direct2D repaint when crossing from one button to the next.
pub struct Rollover {
    node: SpriteVisual,
    shape: CompositionRoundedRectangleGeometry,
    target: Option<Box2>,
}
impl Rollover {
    pub fn new(scene: &Scene, parent: &Layer) -> Result<Self> {
        let shape = scene.comp.CreateRoundedRectangleGeometry()?;
        let node = scene.comp.CreateSpriteVisual()?;
        node.SetClip(&scene.comp.CreateGeometricClipWithGeometry(&shape)?)?;
        node.SetBrush(&scene.comp.CreateColorBrushWithColor(windows::UI::Color {
            R: 255,
            G: 255,
            B: 255,
            A: 24,
        })?)?;
        node.SetOpacity(0.)?;
        parent.content.Children()?.InsertAtTop(&node)?;
        Ok(Self {
            node,
            shape,
            target: None,
        })
    }
    pub fn set(&mut self, scene: &Scene, target: Option<Box2>) -> Result<()> {
        if self.target == target {
            return Ok(());
        }
        if let Some(a) = target {
            let radius = match a.h {
                85. => 17.,
                65. => 16.,
                72. | 55. | 52. | 49. => 15.,
                53. if a.w == 56. => 26.5,
                43. => 18.,
                _ => (a.h * 0.30).min(12.),
            };
            self.shape.SetSize(v(a.w, a.h))?;
            self.shape.SetCornerRadius(v(radius, radius))?;
            self.node.SetSize(v(a.w, a.h))?;
            let to = xyz(a.x, a.y, 0.);
            if scene.motion
                && self.target.is_some_and(|old| {
                    old.w == a.w
                        && old.h == a.h
                        && (old.x - a.x).abs() < a.w + 20.
                        && (old.y - a.y).abs() < a.h + 20.
                })
            {
                scene.motion_on(&self.node, "Offset", None, to, 40, false)?;
            } else {
                self.node.StopAnimation(h!("Offset"))?;
                self.node.SetOffset(to)?;
            }
        }
        let alpha = if target.is_some() { 1. } else { 0. };
        self.target = target;
        scene.alpha(&self.node, alpha, 86)
    }
}
impl Scene {
    pub unsafe fn new(hwnd: HWND, scale: f32, motion: bool) -> Result<Self> {
        let comp = Compositor::new()?;
        let target = comp
            .cast::<ICompositorDesktopInterop>()?
            .CreateDesktopWindowTarget(hwnd, false)?;
        let root = comp.CreateContainerVisual()?;
        root.SetScale(xyz(scale, scale, 1.))?;
        target.SetRoot(&root)?;
        let mut d3 = None;
        let make = |driver, out: &mut Option<ID3D11Device>| {
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(out),
                None,
                None,
            )
        };
        // Only rasterize dirty surfaces. DWM animates retained textures in either mode.
        let (first, fallback) = if std::env::args().any(|a| a == "--gpu") {
            (D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP)
        } else {
            (D3D_DRIVER_TYPE_WARP, D3D_DRIVER_TYPE_HARDWARE)
        };
        make(first, &mut d3).or_else(|_| make(fallback, &mut d3))?;
        let dx: IDXGIDevice = d3.unwrap().cast()?;
        let d2 = D2D1CreateDevice(&dx, None)?;
        let dev = comp
            .cast::<ICompositorInterop>()?
            .CreateGraphicsDevice(&d2)?;
        let text = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        Ok(Self {
            comp,
            dev,
            root,
            wave: RefCell::new(None),
            text,
            formats: RefCell::new(HashMap::new()),
            scale,
            motion,
            _target: target,
        })
    }
    pub fn shelve(&self, tucked: bool, immediate: bool) -> Result<()> {
        let pos = xyz(0., if tucked { 60. * self.scale } else { 0. }, 0.);
        let alpha = if tucked { 0. } else { 1. };
        if immediate || !self.motion {
            self.root.StopAnimation(h!("Offset"))?;
            self.root.StopAnimation(h!("Opacity"))?;
            self.root.SetOffset(pos)?;
            return self.root.SetOpacity(alpha);
        }
        let ease = if tucked {
            self.comp
                .CreateCubicBezierEasingFunction(v(0.38, 0.), v(0.72, 1.))?
        } else {
            self.comp
                .CreateCubicBezierEasingFunction(v(0.17, 0.84), v(0.24, 1.035))?
        };
        let slide = self.comp.CreateVector3KeyFrameAnimation()?;
        slide.SetDuration(ms(if tucked { 148 } else { 182 }))?;
        slide.InsertKeyFrameWithEasingFunction(1., pos, &ease)?;
        let fade = self.comp.CreateScalarKeyFrameAnimation()?;
        fade.SetDuration(ms(if tucked { 132 } else { 97 }))?;
        fade.InsertKeyFrame(1., alpha)?;
        self.root.StartAnimation(h!("Offset"), &slide)?;
        self.root.StartAnimation(h!("Opacity"), &fade)
    }
    pub fn layer(&self, area: Box2, r: f32) -> Result<Layer> {
        self.texture(area, r, 1., None)
    }
    /// A dock backing has its own path. The content surface stays rectangular.
    pub fn pill(&self, area: Box2, r: f32, inset_ink: bool) -> Result<Layer> {
        self.surface(area, r, 1., None, Some(inset_ink))
    }
    /// Keep enough texels for an icon at maximum magnification.
    pub fn texture(
        &self,
        area: Box2,
        r: f32,
        factor: f32,
        parent: Option<&Layer>,
    ) -> Result<Layer> {
        self.surface(area, r, factor, parent, None)
    }
    fn surface(
        &self,
        area: Box2,
        r: f32,
        factor: f32,
        parent: Option<&Layer>,
        pill: Option<bool>,
    ) -> Result<Layer> {
        let density = self.scale * factor;
        let (w, h) = (area.w, area.h);
        let size = Size {
            Width: (w * density).round().max(1.),
            Height: (h * density).round().max(1.),
        };
        let surface = self.dev.CreateDrawingSurface(
            size,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            DirectXAlphaMode::Premultiplied,
        )?;
        let node = self.comp.CreateSpriteVisual()?;
        node.SetSize(v(w, h))?;
        node.SetOffset(xyz(area.x, area.y, 0.))?;
        node.SetCenterPoint(xyz(w * 0.5, h, 0.))?;
        let body = self.comp.CreateSpriteVisual()?;
        body.SetSize(v(w, h))?;
        let mut mask = None;
        let skin = pill
            .and_then(|follow| liquid::Membrane::new(&self.comp, &node, area, follow).ok())
            .map(Rc::new);
        if r > 0. {
            if let Some(skin) = &skin {
                skin.clip_content(&self.comp, &body)?;
            } else {
                let shape = self.comp.CreateRoundedRectangleGeometry()?;
                shape.SetSize(v(w, h))?;
                shape.SetCornerRadius(v(r, r))?;
                body.SetClip(&self.comp.CreateGeometricClipWithGeometry(&shape)?)?;
                mask = Some(shape);
                if let Ok(bg) = self.comp.CreateHostBackdropBrush() {
                    body.SetBrush(&bg)?;
                }
            }
            let shadow = self.comp.CreateDropShadow()?;
            shadow.SetBlurRadius(if h > 90. { 24. } else { 9. })?;
            shadow.SetOpacity(0.52)?;
            shadow.SetOffset(xyz(0., 3., 0.))?;
            shadow.SetSourcePolicy(CompositionDropShadowSourcePolicy::InheritFromVisualContent)?;
            node.SetShadow(&shadow)?;
        }
        let ink = self.comp.CreateSpriteVisual()?;
        ink.SetSize(v(w, h))?;
        let pixels = self.comp.CreateSurfaceBrushWithSurface(&surface)?;
        pixels.SetStretch(CompositionStretch::Fill)?;
        pixels.SetBitmapInterpolationMode(CompositionBitmapInterpolationMode::Linear)?;
        ink.SetBrush(&pixels)?;
        body.Children()?.InsertAtTop(&ink)?;
        node.Children()?.InsertAtTop(&body)?;
        if let Some(parent) = parent {
            parent.content.Children()?.InsertAtTop(&node)?;
        } else {
            self.root.Children()?.InsertAtTop(&node)?;
        }
        Ok(Layer {
            skin,
            content: ink,
            density,
            mask,
            radius: r,
            node,
            surface,
            bounds: area,
        })
    }
    pub fn attach(&self, l: &Layer) -> Result<()> {
        self.root.Children()?.InsertAtTop(&l.node)
    }
    // Reflow live app groups without disturbing a panel or its in-flight wave.
    pub fn dock_stack(&self, bar: &Layer, icons: &[Layer]) -> Result<()> {
        let children = self.root.Children()?;
        for item in icons.iter().rev().chain(std::iter::once(bar)) {
            children.Remove(&item.node)?;
            children.InsertAtBottom(&item.node)?;
        }
        Ok(())
    }
    pub fn remove(&self, l: &Layer) {
        self.end_wave(Some(l));
        let _ = self.root.Children().and_then(|kids| kids.Remove(&l.node));
    }
    pub fn paint(&self, l: &Layer, f: impl FnOnce(&Canvas)) -> Result<()> {
        unsafe {
            let inter = l.surface.cast::<ICompositionDrawingSurfaceInterop>()?;
            let mut p = POINT::default();
            let dc: ID2D1DeviceContext = inter.BeginDraw(None, &mut p)?;
            let result = (|| {
                dc.SetDpi(96., 96.);
                dc.SetTransform(&Matrix3x2 {
                    M11: l.density,
                    M12: 0.,
                    M21: 0.,
                    M22: l.density,
                    M31: p.x as f32,
                    M32: p.y as f32,
                });
                dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                dc.Clear(Some(&c(0)));
                let brush = dc.CreateSolidColorBrush(&c(WHITE), None)?;
                let rt: ID2D1RenderTarget = dc.cast()?;
                f(&Canvas {
                    rt,
                    brush,
                    scene: self,
                    elastic: l.skin.is_some(),
                    w: l.bounds.w,
                    h: l.bounds.h,
                });
                Ok(())
            })();
            inter.EndDraw()?;
            result
        }
    }
    fn animate(
        &self,
        l: &Layer,
        property: &str,
        from: Option<Vector3>,
        to: Vector3,
        duration: i64,
        bounce: bool,
    ) -> Result<()> {
        self.motion_on(&l.node, property, from, to, duration, bounce)
    }
    fn motion_on(
        &self,
        node: &SpriteVisual,
        property: &str,
        from: Option<Vector3>,
        to: Vector3,
        duration: i64,
        bounce: bool,
    ) -> Result<()> {
        let anim = self.comp.CreateVector3KeyFrameAnimation()?;
        anim.SetDuration(ms(duration))?;
        if let Some(start) = from {
            anim.InsertKeyFrame(0., start)?;
        }
        let curve = self.comp.CreateCubicBezierEasingFunction(
            v(0.19, 0.83),
            v(0.20, if bounce { 1.095 } else { 1. }),
        )?;
        anim.InsertKeyFrameWithEasingFunction(1., to, &curve)?;
        node.StartAnimation(&HSTRING::from(property), &anim)
    }
    pub fn slide(&self, l: &mut Layer, x: f32, y: f32) -> Result<()> {
        self.glide(l, x, y, 178)
    }
    pub fn glide(&self, l: &mut Layer, x: f32, y: f32, duration: i64) -> Result<()> {
        if (x, y) == (l.bounds.x, l.bounds.y) {
            return Ok(());
        }
        l.bounds.x = x;
        l.bounds.y = y;
        let to = xyz(x, y, 0.);
        if self.motion {
            self.animate(l, "Offset", None, to, duration, false)
        } else {
            l.node.SetOffset(to)
        }
    }
    pub fn lift(&self, l: &Layer, amount: f32) -> Result<()> {
        let s = 1. + 0.51 * amount;
        let to = xyz(s, s, 1.);
        if self.motion {
            self.animate(
                l,
                "Scale",
                None,
                to,
                if amount > 0. { 146 } else { 126 },
                amount > 0.,
            )
        } else {
            l.node.SetScale(to)
        }
    }
    pub fn tile(&self, l: &Layer, emphasis: f32) -> Result<()> {
        let scale = if emphasis < 0. {
            0.93
        } else {
            1. + emphasis * 0.17
        };
        let target = xyz(scale, scale, 1.);
        if self.motion {
            self.animate(
                l,
                "Scale",
                None,
                target,
                if emphasis < 0. {
                    68
                } else if emphasis > 0. {
                    156
                } else {
                    134
                },
                emphasis > 0.,
            )
        } else {
            l.node.SetScale(target)
        }
    }
    pub fn opacity(&self, l: &Layer, opacity: f32, duration: i64) -> Result<()> {
        self.alpha(&l.node, opacity, duration)
    }
    fn alpha(&self, node: &SpriteVisual, opacity: f32, duration: i64) -> Result<()> {
        if !self.motion {
            node.StopAnimation(h!("Opacity"))?;
            return node.SetOpacity(opacity);
        }
        let a = self.comp.CreateScalarKeyFrameAnimation()?;
        a.SetDuration(ms(duration))?;
        a.InsertKeyFrame(1., opacity)?;
        node.StartAnimation(h!("Opacity"), &a)
    }
    pub fn reset(&self, l: &Layer) -> Result<()> {
        for k in [h!("Scale"), h!("Offset"), h!("Opacity")] {
            l.node.StopAnimation(k)?;
        }
        if let Some(mask) = &l.mask {
            mask.StopAnimation(h!("CornerRadius"))?;
            mask.SetCornerRadius(v(l.radius, l.radius))?;
            mask.StopAnimation(h!("Offset"))?;
            mask.StopAnimation(h!("Size"))?;
            mask.SetOffset(v(0., 0.))?;
            mask.SetSize(v(l.bounds.w, l.bounds.h))?;
        }
        l.node.SetScale(xyz(1., 1., 1.))?;
        l.node.SetOffset(xyz(l.bounds.x, l.bounds.y, 0.))?;
        l.node.SetOpacity(1.)
    }
    /// Slide only the page artwork. The glass body, its shadow and the
    /// enclosing droplet all keep independent compositor properties.
    pub fn turn(&self, face: &Layer, back: bool) -> Result<()> {
        if !self.motion {
            return Ok(());
        }
        let dx = if back { -24. } else { 24. };
        self.animate(
            face,
            "Offset",
            Some(xyz(dx, 0., 0.)),
            xyz(0., 0., 0.),
            174,
            false,
        )?;
        self.fade(face, 0.38, 1., 110)
    }
    /// Expand a rounded window onto uniformly scaled content. The content
    /// stays isotropic even for very thin origins such as the media capsule.
    /// The clip and the scale run together on the Windows compositor.
    fn shape_motion(&self, l: &Layer, origin: Box2, ms_total: i64, opening: bool) -> Result<()> {
        let a = l.bounds;
        let (k, offset, size) = crop_at(a, origin);
        let top = (origin.y - a.y).abs() < 1. && origin.h < a.h;
        let start = xyz(
            origin.x + (origin.w - a.w) * 0.5,
            if top {
                origin.y - a.h * (1. - k)
            } else {
                origin.y + origin.h - a.h
            },
            0.,
        );
        let full = xyz(a.x, a.y, 0.);
        if opening {
            self.animate(l, "Offset", Some(start), full, ms_total, true)?;
            self.animate(
                l,
                "Scale",
                Some(xyz(k, k, 1.)),
                xyz(1., 1., 1.),
                ms_total,
                true,
            )?;
        } else {
            self.animate(l, "Offset", None, start, ms_total, false)?;
            self.animate(l, "Scale", None, xyz(k, k, 1.), ms_total, false)?;
        }
        if let Some(mask) = &l.mask {
            let ease = self
                .comp
                .CreateCubicBezierEasingFunction(v(0.18, 0.85), v(0.19, 1.))?;
            for (name, cropped, target) in [
                (h!("Offset"), offset, v(0., 0.)),
                (h!("Size"), size, v(a.w, a.h)),
            ] {
                let anim = self.comp.CreateVector2KeyFrameAnimation()?;
                anim.SetDuration(ms(if opening { ms_total * 3 / 5 } else { ms_total }))?;
                let to = if opening {
                    anim.InsertKeyFrame(0., cropped)?;
                    target
                } else {
                    cropped
                };
                anim.InsertKeyFrameWithEasingFunction(1., to, &ease)?;
                mask.StartAnimation(name, &anim)?;
            }
        }
        Ok(())
    }
    pub fn reveal(
        &self,
        l: &Layer,
        from: Box2,
        duration: i64,
        source: Option<&Layer>,
    ) -> Result<()> {
        self.reset(l)?;
        if self.motion {
            if let Some(source) =
                source.filter(|s| s.skin.is_some() && l.bounds.y + l.bounds.h <= from.y - 2.)
            {
                if self
                    .liquid(l, from, source, true, l.bounds.h == 700.)
                    .is_ok()
                {
                    return Ok(());
                }
                self.reset(l)?;
            }
            self.shape_motion(l, from, duration, true)?;
            self.fade(l, 0.08, 1., (duration * 7 / 16).max(50))?;
        }
        Ok(())
    }
    pub fn collapse(&self, l: &Layer, to: Box2, source: Option<&Layer>) -> Result<()> {
        if !self.motion {
            return Ok(());
        }
        if source.is_some_and(|s| self.rewind(l, s)) {
            return Ok(());
        }
        let early = self.wave_recent(l);
        self.end_wave(Some(l));
        if let Some(source) =
            source.filter(|s| s.skin.is_some() && l.bounds.y + l.bounds.h <= to.y - 2.)
        {
            if !early && self.liquid(l, to, source, false, false).is_ok() {
                return Ok(());
            }
        }
        self.shape_motion(l, to, 152, false)?;
        self.opacity(l, 0., 126)
    }
    pub fn fade(&self, l: &Layer, start: f32, end: f32, d: i64) -> Result<()> {
        let a = self.comp.CreateScalarKeyFrameAnimation()?;
        a.SetDuration(ms(d))?;
        a.InsertKeyFrame(0., start)?;
        a.InsertKeyFrame(1., end)?;
        l.node.StartAnimation(h!("Opacity"), &a)
    }
}
pub struct Canvas<'a> {
    elastic: bool,
    rt: ID2D1RenderTarget,
    brush: ID2D1SolidColorBrush,
    scene: &'a Scene,
    pub w: f32,
    pub h: f32,
}
pub fn inset(a: Box2, d: f32) -> Box2 {
    b(a.x + d, a.y + d, a.w - d * 2., a.h - d * 2.)
}
pub fn blue_glass(c: &Canvas, r: f32, main: bool) {
    let a = b(0., 0., c.w, c.h);
    c.gradient(
        a,
        r,
        &[
            (0., 0xeb7090b8),
            (0.017, 0xe6324a6d),
            (0.27, 0xe0173152),
            (0.60, 0xe10d2037),
            (0.87, 0xe0142741),
            (0.99, 0xdf243f5e),
            (1., 0xf3476487),
        ],
    );
    c.reflection(a, r, (11., 2.), (294., 288.), 0x526c99d3);
    if main {
        c.reflection(a, r, (c.w - 42., 41.), (313., 314.), 0x691678e5);
        c.reflection(a, r, (c.w - 21., c.h - 12.), (182., 173.), 0x391e96ff);
    }
    c.reflection(a, r, (77., c.h + 8.), (159., 108.), 0x374c70ac);
    c.border(inset(a, 0.55), r - 0.55, 0x86d5ebff, 1.);
    c.line(r, 0.68, c.w - r, 0.68, 0x91f4fcff, 0.9);
}
pub fn tile_glass(c: &Canvas, a: Box2, r: f32) {
    c.gradient(
        a,
        r,
        &[
            (0., 0x48e1f1ff),
            (0.055, 0x2fdbeeff),
            (0.49, 0x17cee2ff),
            (0.88, 0x0ed5ecff),
            (1., 0x25b7dcff),
        ],
    );
    c.border(inset(a, 0.45), r - 0.45, 0x46cbe8ff, 0.9);
    c.line(
        a.x + r,
        a.y + 0.55,
        a.x + a.w - r,
        a.y + 0.55,
        0x42ebf6ff,
        0.8,
    );
}

impl Canvas<'_> {
    fn brush(&self, color: u32) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&c(color)) };
        &self.brush
    }
    pub fn fill(&self, a: Box2, r: f32, col: u32) {
        unsafe { self.rt.FillRoundedRectangle(&a.rounded(r), self.brush(col)) }
    }
    pub fn border(&self, a: Box2, r: f32, col: u32, sz: f32) {
        unsafe {
            self.rt
                .DrawRoundedRectangle(&a.rounded(r), self.brush(col), sz, None)
        }
    }
    pub fn line(&self, x: f32, y: f32, u: f32, t: f32, col: u32, sz: f32) {
        unsafe {
            self.rt
                .DrawLine(v(x, y), v(u, t), self.brush(col), sz, None)
        }
    }
    fn stops(&self, colors: &[(f32, u32)]) -> Result<ID2D1GradientStopCollection> {
        let stops: Vec<_> = colors
            .iter()
            .map(|&(position, col)| D2D1_GRADIENT_STOP {
                position,
                color: c(col),
            })
            .collect();
        unsafe {
            self.rt
                .CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
        }
    }
    pub fn gradient(&self, a: Box2, r: f32, stops: &[(f32, u32)]) {
        unsafe {
            if let Ok(coll) = self.stops(stops) {
                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: v(a.x, a.y),
                    endPoint: v(a.x, a.y + a.h),
                };
                if let Ok(br) = self.rt.CreateLinearGradientBrush(&props, None, &coll) {
                    self.rt.FillRoundedRectangle(&a.rounded(r), &br);
                }
            }
        }
    }
    /// A soft reflection, clipped to the rounded glass casting it.
    pub fn reflection(&self, a: Box2, r: f32, at: (f32, f32), extent: (f32, f32), col: u32) {
        let fade = col & 0x00ff_ffff;
        let Ok(coll) = self.stops(&[(0., col), (0.54, fade | ((col >> 26) << 24)), (1., fade)])
        else {
            return;
        };
        let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
            center: v(at.0, at.1),
            gradientOriginOffset: v(0., 0.),
            radiusX: extent.0,
            radiusY: extent.1,
        };
        unsafe {
            if let Ok(br) = self.rt.CreateRadialGradientBrush(&props, None, &coll) {
                self.rt.FillRoundedRectangle(&a.rounded(r), &br);
            }
        }
    }
    pub fn capsule(&self, r: f32) {
        if self.elastic {
            return;
        }
        self.gradient(
            b(0., 0., self.w, self.h),
            r,
            &[
                (0., 0xdd475466),
                (0.14, 0xdb1b2535),
                (0.66, 0xd50c1220),
                (0.91, 0xc81c2432),
                (1., 0xcf3d4856),
            ],
        );
    }
    pub fn glass(&self, r: f32) {
        if self.elastic {
            return;
        }
        let a = b(0., 0., self.w, self.h);
        if self.h > 90. {
            self.gradient(
                a,
                r,
                &[
                    (0., 0xde475d7b),
                    (0.023, 0xe726354c),
                    (0.32, 0xe1122136),
                    (0.73, 0xe10c1627),
                    (0.98, 0xda1b2d46),
                    (1., 0xe53b506d),
                ],
            );
            self.reflection(a, r, (23., 0.), (self.w * 0.64, self.h * 0.47), 0x366394c5);
            self.reflection(
                a,
                r,
                (self.w, self.h),
                (self.w * 0.58, self.h * 0.35),
                0x332d72af,
            );
        } else {
            self.capsule(r);
        }
        self.border(
            inset(a, 0.5),
            r - 0.5,
            if self.h > 90. { 0x73cbe6ff } else { 0x51daedff },
            0.91,
        );
        self.line(r, 0.63, self.w - r, 0.63, 0x48ffffff, 0.8);
    }
    fn write(&self, text: &str, a: Box2, size: u8, col: u32, kind: u8, center: bool) {
        unsafe {
            let key = (size, kind, center);
            let mut cache = self.scene.formats.borrow_mut();
            let font = cache.entry(key).or_insert_with(|| {
                let family = if kind == 2 {
                    w!("Segoe Fluent Icons")
                } else {
                    w!("Segoe UI Variable Text")
                };
                let weight = if kind == 1 {
                    DWRITE_FONT_WEIGHT_SEMI_BOLD
                } else {
                    DWRITE_FONT_WEIGHT_NORMAL
                };
                let fmt = self
                    .scene
                    .text
                    .CreateTextFormat(
                        family,
                        None,
                        weight,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        size as f32,
                        w!("en-US"),
                    )
                    .unwrap();
                let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                if center {
                    let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                }
                if kind != 2 {
                    if let Ok(mark) = self.scene.text.CreateEllipsisTrimmingSign(&fmt) {
                        let _ = fmt.SetTrimming(
                            &DWRITE_TRIMMING {
                                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                                ..Default::default()
                            },
                            &mark,
                        );
                    }
                }
                fmt
            });
            let utf: Vec<u16> = text.encode_utf16().collect();
            self.rt.DrawText(
                &utf,
                &*font,
                &a.rect(),
                self.brush(col),
                D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }
    pub fn text(&self, t: &str, a: Box2, size: u8, col: u32) {
        self.write(t, a, size, col, 0, false)
    }
    pub fn bold(&self, t: &str, a: Box2, size: u8, col: u32) {
        self.write(t, a, size, col, 1, false)
    }
    pub fn mid(&self, t: &str, a: Box2, size: u8, col: u32) {
        self.write(t, a, size, col, 1, true)
    }
    pub fn sym(&self, t: &str, a: Box2, size: u8, col: u32) {
        self.write(t, a, size, col, 2, true)
    }
    /// Join the samples in one antialiased stroke. Independent one-pixel
    /// line segments leave visible seams on the small dock chart.
    pub fn sparkline(&self, points: &[(f32, f32)], base: f32, col: u32, width: f32, large: bool) {
        let Some(&(end_x, end_y)) = points.last() else {
            return;
        };
        let stroke_len = points.len();
        if stroke_len >= 2 {
            let path_points: Vec<_> = points.iter().map(|&(x, y)| v(x, y)).collect();
            unsafe {
                let Ok(path) = self.rt.GetFactory().and_then(|f| f.CreatePathGeometry()) else {
                    return;
                };
                let Ok(sink) = path.Open() else { return };
                sink.BeginFigure(path_points[0], D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddLines(&path_points[1..]);
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                if large {
                    sink.BeginFigure(v(points[0].0, base), D2D1_FIGURE_BEGIN_FILLED);
                    sink.AddLines(&path_points);
                    sink.AddLine(v(end_x, base));
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                }
                if sink.Close().is_ok() {
                    if large {
                        self.rt.FillGeometry(&path, self.brush(0x2073bdff), None);
                    } else {
                        self.rt.DrawGeometry(&path, self.brush(col), width, None);
                    }
                }
                if large {
                    let Ok(trace) = self.rt.GetFactory().and_then(|f| f.CreatePathGeometry())
                    else {
                        return;
                    };
                    let Ok(lines) = trace.Open() else { return };
                    lines.BeginFigure(path_points[0], D2D1_FIGURE_BEGIN_HOLLOW);
                    lines.AddLines(&path_points[1..]);
                    lines.EndFigure(D2D1_FIGURE_END_OPEN);
                    if lines.Close().is_ok() {
                        self.rt.DrawGeometry(&trace, self.brush(col), width, None);
                    }
                }
            }
        }
        let r = if large { 2.8 } else { width * 0.78 };
        if large {
            self.fill(b(end_x - 5., end_y - 5., 10., 10.), 5., 0x3173bdff);
        }
        self.fill(b(end_x - r, end_y - r, r * 2., r * 2.), r, col);
    }
    pub fn bolt(&self, cx: f32, cy: f32, fill: u32, edge: u32) {
        let pts = [
            (0.25, -3.65),
            (-2.78, 0.66),
            (-0.35, 0.66),
            (-0.97, 3.65),
            (2.78, -0.95),
            (0.49, -0.95),
            (1.18, -3.65),
        ]
        .map(|(x, y)| v(cx + x, cy + y));
        unsafe {
            let Ok(path) = self.rt.GetFactory().and_then(|f| f.CreatePathGeometry()) else {
                return;
            };
            let Ok(sink) = path.Open() else { return };
            sink.BeginFigure(pts[0], D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLines(&pts[1..]);
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            if sink.Close().is_ok() {
                self.rt.DrawGeometry(&path, self.brush(edge), 0.52, None);
                self.rt.FillGeometry(&path, self.brush(fill), None);
            }
        }
    }
    pub fn image(&self, p: &Picture, a: Box2) {
        self.rounded_image(p, a, 0.)
    }
    pub fn rounded_image(&self, p: &Picture, a: Box2, r: f32) {
        if p.w == 0 || p.h == 0 || p.data.len() != p.w as usize * p.h as usize * 4 {
            return;
        }
        unsafe {
            let props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.,
                dpiY: 96.,
            };
            if let Ok(bitmap) = self.rt.CreateBitmap(
                D2D_SIZE_U {
                    width: p.w,
                    height: p.h,
                },
                Some(p.data.as_ptr().cast()),
                p.w * 4,
                &props,
            ) {
                if r > 0. {
                    let matrix = Matrix3x2 {
                        M11: a.w / p.w as f32,
                        M22: a.h / p.h as f32,
                        M31: a.x,
                        M32: a.y,
                        ..Default::default()
                    };
                    if let Ok(brush) = self.rt.CreateBitmapBrush(&bitmap, None, None) {
                        brush.SetTransform(&matrix);
                        self.rt.FillRoundedRectangle(&a.rounded(r), &brush);
                        return;
                    }
                }
                self.rt.DrawBitmap(
                    &bitmap,
                    Some(&a.rect()),
                    1.,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            }
        }
    }
}
impl Scene {
    pub fn detach(&self) -> Result<()> {
        self._target.SetRoot(None)?;
        self._target.Close()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expanding_clip_matches_source() {
        for (source, panel) in [
            (b(558., 765., 324., 42.), b(262., 173., 642., 634.)),
            (b(1229., 772., 110., 35.), b(1032., 340., 396., 423.)),
            (b(501., 107., 382., 49.), b(494., 107., 396., 423.)),
            (b(960., 767., 32., 40.), b(840., 406., 272., 352.)),
        ] {
            let (scale, offset, size) = crop_at(panel, source);
            assert!((size.X * scale - source.w).abs() < 0.001);
            assert!((size.Y * scale - source.h).abs() < 0.001);
            assert!((offset.X + size.X / 2. - panel.w / 2.).abs() < 0.001);
            if panel.y == source.y {
                assert_eq!(offset.Y, 0.);
            } else {
                assert!((offset.Y + size.Y - panel.h).abs() < 0.001);
            }
        }
    }
    #[test]
    fn icon_filter_retains_premultiplied_color_and_alpha() {
        let mut icon = Picture {
            w: 256,
            h: 256,
            data: [24, 160, 252, 128].repeat(256 * 256),
        };
        icon.data[0..4].copy_from_slice(&[255, 255, 255, 0]);
        let icon = icon.icon_ready(128);
        assert_eq!((icon.w, icon.h), (128, 128));
        assert_eq!(&icon.data[4..8], &[12, 80, 126, 128]);
        assert!(icon
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[..3].iter().all(|&v| v <= p[3])));
    }
    #[test]
    fn shell_plate_is_removed_only_around_small_artwork() {
        let mut icon = Picture {
            w: 256,
            h: 256,
            data: vec![0; 256 * 256 * 4],
        };
        for y in 80..176 {
            for x in 80..176 {
                icon.data[4 * (y * 256 + x) + 3] = 255;
            }
        }
        let icon = icon.icon_ready(128);
        assert_eq!(icon.w, 102);
        assert_eq!(icon.h, 102);
        assert_eq!(icon.data.len(), 102 * 102 * 4);
        assert_eq!(icon.data[4 * (51 * 102 + 51) + 3], 255);
        assert_eq!(icon.data[3], 0);
        assert_eq!(
            Picture {
                w: 32,
                h: 32,
                data: vec![0; 32 * 32 * 4]
            }
            .icon_ready(128)
            .w,
            0
        );
    }
}
