//! Retained composition surfaces. Coordinates are DIPs, textures are native pixels.
#[path = "backdrop.rs"]
mod backdrop;
pub use backdrop::{full_blur, Arrival};
#[path = "entrance.rs"]
mod entrance;
pub use entrance::{Entrance, LEAD, SLIDE_MS};
#[path = "entry.rs"]
mod entry;
pub use entry::{field_rect, TaskEntry};
#[path = "preview_plate.rs"]
mod preview_plate;
pub use preview_plate::Plate;
#[path = "clock_pill.rs"]
mod clock_pill;
#[path = "dock_shape.rs"]
mod dock_shape;
#[path = "nightfall.rs"]
mod nightfall;
pub use nightfall::{Detail, PANEL_RADIUS};
#[path = "page_edges.rs"]
mod page_edges;
pub use clock_pill::ClockPill;
pub(crate) use dock_shape::Orbit;
pub use dock_shape::{color as comp_color, Crown};
pub fn nightfall_finish(comp: &Compositor, rim: bool) -> Result<CompositionBrush> {
    nightfall::finish(comp, rim)
}
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};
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

// Motion is shared by the outline, its clip and the adjacent dock
// controls. The opening settles fractionally past full size. A close
// decelerates into the exact resting circle without ever inverting it.
pub const PREVIEW_RADIUS: f32 = 25.;
pub const OPEN_MAIN: i64 = 230;
pub const OPEN_TODAY: i64 = 565;
pub const OPEN_PANEL: i64 = 530;
pub const SWITCH_PAGE: i64 = 132;
pub const CLOSE_PANEL: i64 = 415;
pub const WHITE: u32 = 0xfffafbfd;
pub const DIM: u32 = 0xffbec4d6;
pub const FAINT: u32 = 0xff9ea8b9;
pub const GOLD: u32 = 0xffffba8e;
pub const BLUE: u32 = 0xffa7ccff;
pub const TILE: u32 = 0x16eef3ff;
pub const HOVER: u32 = 0x17f1f6ff;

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
        let mut has_alpha = false;
        let mut has_rgb = false;
        let mut alpha = false;
        for p in self.data.as_chunks::<4>().0 {
            if p[3] != 0 {
                has_alpha = true;
                if p[3] < 250 && p[..3].iter().any(|&v| v > p[3].saturating_add(4)) {
                    alpha = true;
                    break;
                }
            } else if p[0] | p[1] | p[2] != 0 {
                has_rgb = true;
            }
        }
        if !has_alpha && has_rgb {
            for p in self.data.as_chunks_mut::<4>().0 {
                p[3] = 255;
            }
        } else {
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
    pub fn round_hit(self, x: f32, y: f32, r: f32) -> bool {
        if !self.has(x, y) {
            return false;
        }
        let r = r.min(self.w.min(self.h) * 0.5);
        let dx = ((x - self.x - self.w * 0.5).abs() - self.w * 0.5 + r).max(0.);
        let dy = ((y - self.y - self.h * 0.5).abs() - self.h * 0.5 + r).max(0.);
        dx * dx + dy * dy <= r * r
    }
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
    veil: Option<backdrop::Veil>,
    pub comp: Compositor,
    edges: Option<CompositionNineGridBrush>,
    tint: Option<CompositionEffectBrush>,
    active_frost: RefCell<Option<(f32, CompositionEffectBrush)>>,
    dev: CompositionGraphicsDevice,
    _target: DesktopWindowTarget,
    root: ContainerVisual,
    pub contact: Cell<Option<(f32, f32)>>,
    text: IDWriteFactory,
    formats: Formats,
    pub scale: f32,
    pub motion: bool,
}
#[derive(Clone)]
pub struct Layer {
    skin: Option<Rc<dock_shape::Pill>>,
    marks: Vec<nightfall::Mark>,
    join: RefCell<Option<Rc<dock_shape::Pill>>>,
    edge: Option<SpriteVisual>,
    pub content: SpriteVisual,
    density: f32,
    pub node: SpriteVisual,
    mask: Option<CompositionRoundedRectangleGeometry>,
    pub(crate) radius: f32,
    surface: CompositionDrawingSurface,
    pub bounds: Box2,
}
pub fn magnetic_pull(target: Box2, local: (f32, f32)) -> (f32, f32) {
    let hw = (target.w * 0.5).max(1.);
    let hh = (target.h * 0.5).max(1.);
    let nx = ((local.0 - (target.x + hw)) / hw).clamp(-1., 1.);
    let ny = ((local.1 - (target.y + hh)) / hh).clamp(-1., 1.);
    (nx, ny)
}
/// Compositor-only Liquid Prism Warp rollover for unrelated control sizes.
/// Zero surface allocations or Direct2D repaints when tracking cursor motion.
pub struct Rollover {
    comp: Compositor,
    node: SpriteVisual,
    shape: CompositionRoundedRectangleGeometry,
    fill_brush: CompositionRadialGradientBrush,
    border_visual: ShapeVisual,
    border_geom: CompositionRoundedRectangleGeometry,
    rim_brush: CompositionRadialGradientBrush,
    target: Option<Box2>,
    last_cursor: Option<(f32, f32)>,
    quit_tint: bool,
}
impl Rollover {
    const STROKE: f32 = 1.25;
    fn radius_for(a: Box2) -> f32 {
        match a.h {
            169. => 19.,
            87. => 17.5,
            85. => 19.5,
            73. | 65. => 17.5,
            72. | 56. | 49. => 16.5,
            71. | 59. | 55. => 17.5,
            60. => 18.5,
            54. => 12.,
            53. if a.w == 56. => 26.5,
            52. => 15.5,
            46. | 44. if a.w > 60. => 14.,
            44. if a.w == 44. => 22.,
            43. => 16.,
            39. if a.w == 40. => 19.5,
            39. => 15.5,
            34. => 17.,
            22. | 32. if a.w == a.h => a.w * 0.5,
            30. => 9.,
            28. if a.w > 40. => 10.,
            28. | 29. | 36. => a.w.min(a.h) * 0.5,
            _ => (a.h * 0.30).min(12.),
        }
    }
    fn set_stops(
        comp: &Compositor,
        brush: &CompositionRadialGradientBrush,
        stops: &[(f32, u32)],
    ) -> Result<()> {
        let list = brush.ColorStops()?;
        list.Clear()?;
        for &(pos, argb) in stops {
            list.Append(&comp.CreateColorGradientStopWithOffsetAndColor(pos, comp_color(argb))?)?;
        }
        Ok(())
    }
    fn apply_palette(&self) -> Result<()> {
        if self.quit_tint {
            Self::set_stops(
                &self.comp,
                &self.fill_brush,
                &[
                    (0.00, 0x4cff9cac),
                    (0.22, 0x36ff7e98),
                    (0.44, 0x20ff688a),
                    (0.64, 0x0eff6288),
                    (0.80, 0x05ff6288),
                    (0.92, 0x01ff6288),
                    (1.00, 0x00ff6288),
                ],
            )?;
            Self::set_stops(
                &self.comp,
                &self.rim_brush,
                &[
                    (0.00, 0xe6ffb4be),
                    (0.28, 0x92ff889c),
                    (0.56, 0x42ff6c88),
                    (0.80, 0x18ff6288),
                    (1.00, 0x08ff6288),
                ],
            )
        } else {
            Self::set_stops(
                &self.comp,
                &self.fill_brush,
                &[
                    (0.00, 0x3ebcf6ff),
                    (0.20, 0x2c86caff),
                    (0.40, 0x1a72a4f6),
                    (0.60, 0x0c787ce6),
                    (0.76, 0x05787ce6),
                    (0.90, 0x02787ce6),
                    (1.00, 0x00787ce6),
                ],
            )?;
            Self::set_stops(
                &self.comp,
                &self.rim_brush,
                &[
                    (0.00, 0xe0cdfaff),
                    (0.24, 0x90a0d2ff),
                    (0.48, 0x4e88b8ff),
                    (0.70, 0x249e96f5),
                    (0.86, 0x0e848ce8),
                    (1.00, 0x06787ce6),
                ],
            )
        }
    }
    pub fn new(scene: &Scene, parent: &Layer) -> Result<Self> {
        Self::attach(scene, &parent.content.Children()?)
    }
    /// Attach to the pill's clipped body so the rollover stays visible even
    /// while `media.content` fades out underneath a notification banner.
    pub fn new_on_body(scene: &Scene, parent: &Layer) -> Result<Self> {
        Self::attach(scene, &parent.content.Parent()?.Children()?)
    }
    fn attach(scene: &Scene, children: &VisualCollection) -> Result<Self> {
        let comp = scene.comp.clone();
        let shape = comp.CreateRoundedRectangleGeometry()?;
        let node = comp.CreateSpriteVisual()?;
        node.SetClip(&comp.CreateGeometricClipWithGeometry(&shape)?)?;
        let fill_brush = comp.CreateRadialGradientBrush()?;
        fill_brush.SetMappingMode(CompositionMappingMode::Absolute)?;
        node.SetBrush(&fill_brush)?;

        let border_geom = comp.CreateRoundedRectangleGeometry()?;
        let rim_brush = comp.CreateRadialGradientBrush()?;
        rim_brush.SetMappingMode(CompositionMappingMode::Absolute)?;
        let border_shape = comp.CreateSpriteShapeWithGeometry(&border_geom)?;
        border_shape.SetStrokeThickness(Self::STROKE)?;
        border_shape.SetStrokeBrush(&rim_brush)?;
        let border_visual = comp.CreateShapeVisual()?;
        border_visual.Shapes()?.Append(&border_shape)?;
        node.Children()?.InsertAtTop(&border_visual)?;

        node.SetOpacity(0.)?;
        children.InsertAtTop(&node)?;
        let rollover = Self {
            comp,
            node,
            shape,
            fill_brush,
            border_visual,
            border_geom,
            rim_brush,
            target: None,
            last_cursor: None,
            quit_tint: false,
        };
        rollover.apply_palette()?;
        Ok(rollover)
    }
    pub fn set_quit_tint(&mut self, quit: bool) -> Result<()> {
        if self.quit_tint != quit {
            self.quit_tint = quit;
            self.apply_palette()?;
        }
        Ok(())
    }
    pub fn clear(&mut self) -> Result<()> {
        self.target = None;
        self.last_cursor = None;
        self.node.StopAnimation(h!("Opacity"))?;
        self.node.SetOpacity(0.)
    }
    fn center_spotlight(&self, a: Box2) -> Result<()> {
        let cx = a.w * 0.5;
        let cy = a.h * 0.5;
        let r = (a.w.max(a.h) * 0.92).clamp(64., 220.);
        let ry = r * 0.78;
        self.fill_brush.SetEllipseCenter(v(cx, cy))?;
        self.fill_brush.SetEllipseRadius(v(r, ry))?;
        self.fill_brush.SetGradientOriginOffset(v(0., 0.))?;
        self.rim_brush.SetEllipseCenter(v(cx, cy))?;
        self.rim_brush.SetEllipseRadius(v(r * 0.78, r * 0.78))?;
        self.rim_brush.SetGradientOriginOffset(v(0., 0.))?;
        Ok(())
    }
    pub fn track(&mut self, scene: &Scene, local: (f32, f32)) -> Result<()> {
        let Some(a) = self.target else {
            return Ok(());
        };
        if !scene.motion {
            return self.center_spotlight(a);
        }
        let lx = (local.0 - a.x).clamp(0., a.w);
        let ly = (local.1 - a.y).clamp(0., a.h);
        let (vx, vy) = self.last_cursor.map_or((0., 0.), |(px, py)| {
            ((lx - px).clamp(-18., 18.), (ly - py).clamp(-18., 18.))
        });
        self.last_cursor = Some((lx, ly));
        let r = (a.w.max(a.h) * 0.92).clamp(64., 220.);
        let rx = r * (1. + vx.abs() * 0.025);
        let ry = r * (0.78 + vy.abs() * 0.02);
        self.fill_brush.SetEllipseCenter(v(lx, ly))?;
        self.fill_brush.SetEllipseRadius(v(rx, ry))?;
        self.fill_brush.SetGradientOriginOffset(v(
            (-vx * 0.45).clamp(-10., 10.),
            (-vy * 0.45).clamp(-8., 8.),
        ))?;
        self.rim_brush.SetEllipseCenter(v(lx, ly))?;
        self.rim_brush.SetEllipseRadius(v(r * 0.78, r * 0.78))?;
        self.rim_brush
            .SetGradientOriginOffset(v(-vx * 0.25, -vy * 0.25))?;
        Ok(())
    }
    pub fn set(&mut self, scene: &Scene, target: Option<Box2>) -> Result<()> {
        if self.target == target {
            return Ok(());
        }
        self.last_cursor = None;
        if let Some(a) = target {
            let radius = Self::radius_for(a);
            self.shape.SetSize(v(a.w, a.h))?;
            self.shape.SetCornerRadius(v(radius, radius))?;
            self.node.SetSize(v(a.w, a.h))?;
            let half = Self::STROKE * 0.5;
            self.border_visual.SetSize(v(a.w, a.h))?;
            self.border_geom.SetOffset(v(half, half))?;
            self.border_geom.SetSize(v(
                (a.w - Self::STROKE).max(0.),
                (a.h - Self::STROKE).max(0.),
            ))?;
            let inner_r = (radius - half).max(0.);
            self.border_geom.SetCornerRadius(v(inner_r, inner_r))?;
            self.center_spotlight(a)?;
            let to = xyz(a.x, a.y, 0.);
            if scene.motion
                && self.target.is_some_and(|old| {
                    old.w == a.w
                        && old.h == a.h
                        && (old.x - a.x).abs() < a.w + 20.
                        && (old.y - a.y).abs() < a.h + 20.
                })
            {
                scene.motion_on(&self.node, h!("Offset"), None, to, 40, false)?;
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
        let (first, fallback) = if std::env::args_os().any(|a| a == "--gpu") {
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
        let mut scene = Self {
            veil: None,
            edges: None,
            tint: None,
            active_frost: RefCell::new(None),
            comp,
            dev,
            root,
            contact: Cell::new(None),
            text,
            formats: RefCell::new(HashMap::new()),
            scale,
            motion,
            _target: target,
        };
        scene.edges = page_edges::brush(&scene).ok();
        scene.tint = backdrop::panel_light(&scene, hwnd).ok();
        scene.veil = backdrop::Veil::new(&scene, hwnd).ok();
        Ok(scene)
    }
    /// Other native surfaces on this UI thread reuse the dock's graphics
    /// device. They do not need a second D3D context or the dock's veil.
    pub unsafe fn widget_scene(&self, hwnd: HWND, scale: f32) -> Result<Scene> {
        let comp = self.comp.clone();
        let target = comp
            .cast::<ICompositorDesktopInterop>()?
            .CreateDesktopWindowTarget(hwnd, false)?;
        let root = comp.CreateContainerVisual()?;
        root.SetScale(xyz(scale, scale, 1.))?;
        target.SetRoot(&root)?;
        Ok(Self {
            veil: None,
            edges: None,
            tint: None,
            active_frost: RefCell::new(None),
            comp,
            dev: self.dev.clone(),
            _target: target,
            root,
            contact: Cell::new(None),
            text: self.text.clone(),
            formats: RefCell::new(HashMap::new()),
            scale,
            motion: self.motion,
        })
    }
    pub fn shelve(&self, tucked: bool, immediate: bool) -> Result<()> {
        self.backdrop(!tucked, !immediate);
        let pos = xyz(0., if tucked { 80. * self.scale } else { 0. }, 0.);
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
    pub fn pill(&self, area: Box2, r: f32) -> Result<Layer> {
        self.surface(area, r, 1., None, true)
    }
    /// Keep enough texels for an icon at maximum magnification.
    pub fn texture(
        &self,
        area: Box2,
        r: f32,
        factor: f32,
        parent: Option<&Layer>,
    ) -> Result<Layer> {
        self.surface(area, r, factor, parent.map(|l| &l.content), false)
    }
    fn surface(
        &self,
        area: Box2,
        r: f32,
        factor: f32,
        parent: Option<&SpriteVisual>,
        pill: bool,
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
            .then(|| dock_shape::Pill::new(&self.comp, &node, &body, area, r, self.tint.as_ref()))
            .transpose()?
            .map(Rc::new);
        if r > 0. {
            if let Some(skin) = &skin {
                skin.clip_content(&self.comp, &body)?;
            } else {
                let shape = self.comp.CreateRoundedRectangleGeometry()?;
                shape.SetSize(v(w, h))?;
                shape.SetCornerRadius(v(r, r))?;
                body.SetClip(&self.comp.CreateGeometricClipWithGeometry(&shape)?)?;
                mask = Some(shape.clone());
                body.SetBrush(&nightfall::finish(&self.comp, false)?)?;
                if let Some(brush) = &self.tint {
                    let blur = self.comp.CreateSpriteVisual()?;
                    blur.SetSize(v(w, h))?;
                    blur.SetBrush(brush)?;
                    blur.SetClip(&self.comp.CreateGeometricClipWithGeometry(&shape)?)?;
                    blur.SetOpacity(1.)?;
                    node.Children()?.InsertAtBottom(&blur)?;
                }
            }
            let shadow = self.comp.CreateDropShadow()?;
            shadow.SetBlurRadius(if h > 90. { 20. } else { 10. })?;
            shadow.SetOpacity(0.39)?;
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
            parent.Children()?.InsertAtTop(&node)?;
        } else {
            self.root.Children()?.InsertAtTop(&node)?;
        }
        Ok(Layer {
            join: RefCell::new(None),
            marks: Vec::new(),
            edge: None,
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
    /// A minimal single-visual surface not attached to the dock root, sized
    /// for an explicit DPI scale (used by full-screen overlays on any monitor).
    pub fn detached_surface(&self, area: Box2, scale: f32) -> Result<Layer> {
        let density = scale.max(0.5);
        let (w, h) = (area.w.max(1.), area.h.max(1.));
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
        let pixels = self.comp.CreateSurfaceBrushWithSurface(&surface)?;
        pixels.SetStretch(CompositionStretch::Fill)?;
        pixels.SetBitmapInterpolationMode(CompositionBitmapInterpolationMode::Linear)?;
        node.SetBrush(&pixels)?;
        Ok(Layer {
            join: RefCell::new(None),
            marks: Vec::new(),
            edge: None,
            skin: None,
            content: node.clone(),
            density,
            mask: None,
            radius: 0.,
            node,
            surface,
            bounds: area,
        })
    }
    // One effect brush is shared by all simultaneously visible Orbit surfaces.
    // Recreate it only when the requested optical radius actually changes.
    fn themed_frost(
        &self,
        tokens: &crate::theme_studio::ThemeTokens,
    ) -> Option<CompositionEffectBrush> {
        self.tint.as_ref()?;
        if tokens.optics.frost_sigma <= 0.5 {
            return None;
        }
        let sigma = tokens.effective_frost_sigma(self.scale, false, false);
        if let Some((radius, brush)) = self.active_frost.borrow().as_ref() {
            if *radius == sigma {
                return Some(brush.clone());
            }
        }
        let brush = backdrop::frost(self, sigma).ok()?;
        self.active_frost.replace(Some((sigma, brush.clone())));
        Some(brush)
    }

    pub(crate) fn glass_blur(&self) -> Option<&CompositionEffectBrush> {
        self.tint.as_ref()
    }
    pub fn surface_brush(&self, l: &Layer) -> Result<CompositionSurfaceBrush> {
        let brush = self.comp.CreateSurfaceBrushWithSurface(&l.surface)?;
        brush.SetStretch(CompositionStretch::Fill)?;
        brush.SetBitmapInterpolationMode(CompositionBitmapInterpolationMode::Linear)?;
        Ok(brush)
    }
    fn text_format(&self, size: u8, kind: u8, center: bool) -> Option<IDWriteTextFormat> {
        let size = size.max(1);
        let key = (size, kind, center);
        let mut cache = self.formats.borrow_mut();
        if let Some(fmt) = cache.get(&key) {
            return Some(fmt.clone());
        }
        unsafe {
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
                .ok()?;
            let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            if center {
                let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            } else if kind == 3 {
                let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);
            }
            if kind != 2 {
                if let Ok(mark) = self.text.CreateEllipsisTrimmingSign(&fmt) {
                    let _ = fmt.SetTrimming(
                        &DWRITE_TRIMMING {
                            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                            ..Default::default()
                        },
                        &mark,
                    );
                }
            }
            cache.insert(key, fmt.clone());
            Some(fmt)
        }
    }
    pub fn text_width(&self, text: &str, size: i32, bold: bool) -> f32 {
        if text.is_empty() {
            return 0.;
        }
        let size = size.clamp(1, 255) as u8;
        let kind = if bold { 1 } else { 0 };
        let Some(fmt) = self.text_format(size, kind, false) else {
            return 76.;
        };
        Canvas::with_utf16(text, |utf| unsafe {
            let measure = || -> Result<f32> {
                let l = self.text.CreateTextLayout(utf, &fmt, 4096., 42.)?;
                let mut m = DWRITE_TEXT_METRICS::default();
                l.GetMetrics(&mut m)?;
                Ok(m.width)
            };
            measure().unwrap_or(76.)
        })
    }
    pub fn attach(&self, l: &Layer) -> Result<()> {
        self.root.Children()?.InsertAtTop(&l.node)
    }
    // Reflow live app groups without disturbing a panel above the dock.
    pub fn dock_stack(&self, bar: &Layer, icons: &[Layer]) -> Result<()> {
        let children = self.root.Children()?;
        for item in icons.iter().rev().chain(std::iter::once(bar)) {
            children.Remove(&item.node)?;
            children.InsertAtBottom(&item.node)?;
        }
        Ok(())
    }
    pub fn remove(&self, l: &Layer) {
        let _ = self.unbind(l, false);
        let _ = self.root.Children().and_then(|kids| kids.Remove(&l.node));
    }
    /// Replace one page with another on the same shell, without collapsing
    /// the source between keystrokes or snapping the outline back to rest.
    pub fn replace_page(&self, l: &Layer) {
        l.join.take();
        self.remove(l);
    }
    pub fn fade_page(&self, l: &Layer) -> Result<()> {
        // Retain its clip until the incoming page has art on screen. The
        // outgoing page must not close the pill on later removal.
        l.join.take();
        self.opacity(l, 0., 106)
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
                let canvas = Canvas {
                    rt,
                    brush,
                    scene: self,
                    w: l.bounds.w,
                    h: l.bounds.h,
                };
                if l.mask.is_some() {
                    canvas.border(
                        inset(b(0., 0., canvas.w, canvas.h), 0.5),
                        l.radius - 0.5,
                        dock_shape::EDGE,
                        1.,
                    );
                }
                f(&canvas);
                Ok(())
            })();
            inter.EndDraw()?;
            result
        }
    }
    fn animate(
        &self,
        l: &Layer,
        property: &HSTRING,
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
        property: &HSTRING,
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
        node.StartAnimation(property, &anim)
    }
    pub fn slide(&self, l: &mut Layer, x: f32, y: f32, duration: i64) -> Result<()> {
        let same = (x, y) == (l.bounds.x, l.bounds.y);
        if same && self.motion && duration > 0 {
            return Ok(());
        }
        l.bounds.x = x;
        l.bounds.y = y;
        let to = xyz(x, y, 0.);
        if !self.motion || duration == 0 {
            l.node.StopAnimation(h!("Offset"))?;
            return l.node.SetOffset(to);
        }
        let move_to = self.comp.CreateVector3KeyFrameAnimation()?;
        move_to.SetDuration(ms(duration))?;
        let ease = Self::dock_curve(&self.comp, duration)?;
        move_to.InsertKeyFrameWithEasingFunction(1., to, &ease)?;
        l.node.StartAnimation(h!("Offset"), &move_to)
    }
    fn dock_curve(comp: &Compositor, duration: i64) -> Result<CubicBezierEasingFunction> {
        let (a, b) = match duration {
            OPEN_TODAY | OPEN_PANEL => (v(0.24, 0.19), v(0.055, 1.152)),
            OPEN_MAIN => (v(0.23, 0.46), v(0.19, 1.117)),
            CLOSE_PANEL => (v(0.238, 0.), v(0.561, 0.979)),
            _ => (v(0.21, 0.62), v(0.22, 1.)),
        };
        comp.CreateCubicBezierEasingFunction(a, b)
    }
    pub fn glide(&self, l: &mut Layer, x: f32, y: f32, duration: i64) -> Result<()> {
        let same = (x, y) == (l.bounds.x, l.bounds.y);
        if same && self.motion && duration > 0 {
            return Ok(());
        }
        l.bounds.x = x;
        l.bounds.y = y;
        let to = xyz(x, y, 0.);
        if self.motion && duration > 0 {
            self.animate(l, h!("Offset"), None, to, duration, false)
        } else {
            l.node.StopAnimation(h!("Offset"))?;
            l.node.SetOffset(to)
        }
    }
    pub fn magnify(&self, l: &Layer, scale: f32, duration: i64) -> Result<()> {
        let to = xyz(scale, scale, 1.);
        if self.motion && duration > 0 {
            self.animate(l, h!("Scale"), None, to, duration, false)
        } else {
            l.node.StopAnimation(h!("Scale"))?;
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
                h!("Scale"),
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
            l.node.StopAnimation(h!("Scale"))?;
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
        if let Some(edge) = &l.edge {
            for k in [h!("Size"), h!("Offset"), h!("Opacity")] {
                edge.StopAnimation(k)?;
            }
            edge.SetOpacity(0.)?;
            edge.SetOffset(xyz(0., 0., 0.))?;
            edge.SetSize(v(l.bounds.w, l.bounds.h))?;
        }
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
        l.content.StopAnimation(h!("Opacity"))?;
        l.content.SetOpacity(1.)?;
        l.content.StopAnimation(h!("Scale"))?;
        l.content.SetScale(xyz(1., 1., 1.))?;
        l.content.StopAnimation(h!("Offset"))?;
        l.content.SetOffset(xyz(0., 0., 0.))?;
        l.node.SetScale(xyz(1., 1., 1.))?;
        l.node.SetOffset(xyz(l.bounds.x, l.bounds.y, 0.))?;
        l.node.SetOpacity(1.)
    }
    /// A notice is a sibling of the painted track inside the shared pill
    /// clip. Fading or repainting one cannot move the other or its outline.
    pub fn notice_layer(&self, media: &Layer) -> Result<Layer> {
        let host = media.content.Parent()?.cast::<SpriteVisual>()?;
        let a = b(0., 0., media.bounds.w, media.bounds.h);
        let layer = self.surface(a, 0., 1., Some(&host), false)?;
        layer.node.SetOpacity(0.)?;
        layer.node.SetOffset(xyz(0., 7., 0.))?;
        Ok(layer)
    }
    pub fn label_motion(&self, node: &SpriteVisual, visible: bool, duration: i64) -> Result<()> {
        let opacity = if visible { 1. } else { 0. };
        let to = xyz(0., if visible { 0. } else { -7. }, 0.);
        if !self.motion || duration == 0 {
            node.StopAnimation(h!("Opacity"))?;
            node.StopAnimation(h!("Offset"))?;
            node.SetOpacity(opacity)?;
            return node.SetOffset(to);
        }
        // Leave the first key implicit so an early dismissal reverses at the
        // current presentation value. Let outgoing type clear before new text
        // reaches full contrast. The two opacities overlap briefly.
        let fade = self.comp.CreateScalarKeyFrameAnimation()?;
        let slide = self.comp.CreateVector3KeyFrameAnimation()?;
        let (alpha, travel) = if visible {
            ((v(0.43, 0.), v(0.36, 1.)), (v(0.25, 0.15), v(0.21, 1.)))
        } else {
            ((v(0.33, 0.), v(0.49, 1.)), (v(0.42, 0.), v(0.64, 1.)))
        };
        fade.SetDuration(ms(if visible { duration } else { duration * 3 / 5 }))?;
        slide.SetDuration(ms(duration))?;
        let ease = self
            .comp
            .CreateCubicBezierEasingFunction(alpha.0, alpha.1)?;
        fade.InsertKeyFrameWithEasingFunction(1., opacity, &ease)?;
        let ease = self
            .comp
            .CreateCubicBezierEasingFunction(travel.0, travel.1)?;
        slide.InsertKeyFrameWithEasingFunction(1., to, &ease)?;
        node.StartAnimation(h!("Opacity"), &fade)?;
        node.StartAnimation(h!("Offset"), &slide)
    }
    pub fn turn(&self, face: &Layer, back: bool) -> Result<()> {
        if !self.motion {
            return Ok(());
        }
        let dx = if back { -24. } else { 24. };
        self.animate(
            face,
            h!("Offset"),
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
            self.animate(l, h!("Offset"), Some(start), full, ms_total, true)?;
            self.animate(
                l,
                h!("Scale"),
                Some(xyz(k, k, 1.)),
                xyz(1., 1., 1.),
                ms_total,
                true,
            )?;
        } else {
            self.animate(l, h!("Offset"), None, start, ms_total, false)?;
            self.animate(l, h!("Scale"), None, xyz(k, k, 1.), ms_total, false)?;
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
    // Nested cards belong to a button inside an existing panel. Their
    // motion is local and never changes a second control on the dock.
    pub fn reveal(&self, l: &Layer, from: Box2, duration: i64) -> Result<()> {
        self.reset(l)?;
        if self.motion {
            self.shape_motion(l, from, duration, true)?;
            self.fade(l, 0.10, 1., (duration / 2).max(50))?;
        }
        Ok(())
    }
    pub fn collapse(&self, l: &Layer, to: Box2) -> Result<()> {
        if self.unbind(l, true)? {
            if !l.marks.is_empty() || !self.motion {
                return Ok(());
            }
            // Fade the contents back into the mask before the compact label
            // returns. Keep the current opacity on an interrupted opening.
            let fade = self.comp.CreateScalarKeyFrameAnimation()?;
            fade.SetDuration(ms(CLOSE_PANEL * 6 / 10))?;
            let ease = self
                .comp
                .CreateCubicBezierEasingFunction(v(0.16, 0.05), v(0.45, 1.))?;
            fade.InsertKeyFrameWithEasingFunction(1., 0., &ease)?;
            return l.node.StartAnimation(h!("Opacity"), &fade);
        }
        if !self.motion {
            return Ok(());
        }
        self.shape_motion(l, to, 137, false)?;
        self.opacity(l, 0., 108)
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
    rt: ID2D1RenderTarget,
    brush: ID2D1SolidColorBrush,
    scene: &'a Scene,
    pub w: f32,
    pub h: f32,
}
pub fn inset(a: Box2, d: f32) -> Box2 {
    b(a.x + d, a.y + d, a.w - d * 2., a.h - d * 2.)
}
pub fn tile_surface(c: &Canvas, a: Box2, r: f32) {
    let r = r + 1.5;
    c.fill(a, r, TILE);
    c.border(inset(a, 0.35), r - 0.35, 0x04ffffff, 0.7);
}
impl Canvas<'_> {
    /// Fit a live card into the gallery. Preserve the surface atlas offset.
    pub fn preview(&self, target: Box2, w: f32, h: f32, draw: impl FnOnce(&Canvas)) {
        unsafe {
            let mut old = Matrix3x2::default();
            self.rt.GetTransform(&mut old);
            let k = (target.w / w).min(target.h / h);
            let x = target.x + (target.w - w * k) * 0.5;
            let y = target.y + (target.h - h * k) * 0.5;
            self.rt.SetTransform(&Matrix3x2 {
                M11: old.M11 * k,
                M22: old.M22 * k,
                M31: old.M31 + old.M11 * x,
                M32: old.M32 + old.M22 * y,
                ..Default::default()
            });
            draw(&Canvas {
                rt: self.rt.clone(),
                brush: self.brush.clone(),
                scene: self.scene,
                w,
                h,
            });
            self.rt.SetTransform(&old);
        }
    }
    fn brush(&self, color: u32) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&c(color)) };
        &self.brush
    }
    pub fn pixel_scale(&self) -> f32 {
        self.scene.scale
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
        let mut stack = [D2D1_GRADIENT_STOP::default(); 8];
        let overflow;
        let slice = if colors.len() <= stack.len() {
            for (dst, &(position, col)) in stack.iter_mut().zip(colors) {
                *dst = D2D1_GRADIENT_STOP {
                    position,
                    color: c(col),
                };
            }
            &stack[..colors.len()]
        } else {
            overflow = colors
                .iter()
                .map(|&(position, col)| D2D1_GRADIENT_STOP {
                    position,
                    color: c(col),
                })
                .collect::<Vec<_>>();
            &overflow
        };
        unsafe {
            self.rt
                .CreateGradientStopCollection(slice, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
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
    /// Horizontal linear gradient filled into a rounded rectangle (used for
    /// edge-fading specular top glints).
    pub fn h_gradient(&self, a: Box2, r: f32, stops: &[(f32, u32)]) {
        unsafe {
            if let Ok(coll) = self.stops(stops) {
                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: v(a.x, a.y),
                    endPoint: v(a.x + a.w, a.y),
                };
                if let Ok(br) = self.rt.CreateLinearGradientBrush(&props, None, &coll) {
                    self.rt.FillRoundedRectangle(&a.rounded(r), &br);
                }
            }
        }
    }
    /// Top-rounded floating glass plate (rounded top corners, softly squared
    /// bottom corners) filled with a vertical linear gradient and zero border.
    pub fn top_rounded_gradient(&self, a: Box2, top_r: f32, bot_r: f32, stops: &[(f32, u32)]) {
        let rt_r = top_r.clamp(0., (a.w * 0.5).min(a.h));
        let rb_r = bot_r.clamp(0., (a.w * 0.5).min((a.h - rt_r).max(0.)));
        unsafe {
            let Ok(factory) = self.rt.GetFactory() else {
                return;
            };
            let Ok(path) = factory.CreatePathGeometry() else {
                return;
            };
            let Ok(sink) = path.Open() else {
                return;
            };
            let (l, t, r, bot) = (a.x, a.y, a.x + a.w, a.y + a.h);
            sink.BeginFigure(v(l + rt_r, t), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLine(v(r - rt_r, t));
            if rt_r > 0. {
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: v(r, t + rt_r),
                    size: D2D_SIZE_F {
                        width: rt_r,
                        height: rt_r,
                    },
                    rotationAngle: 0.,
                    sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                    arcSize: D2D1_ARC_SIZE_SMALL,
                });
            }
            sink.AddLine(v(r, bot - rb_r));
            if rb_r > 0. {
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: v(r - rb_r, bot),
                    size: D2D_SIZE_F {
                        width: rb_r,
                        height: rb_r,
                    },
                    rotationAngle: 0.,
                    sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                    arcSize: D2D1_ARC_SIZE_SMALL,
                });
            }
            sink.AddLine(v(l + rb_r, bot));
            if rb_r > 0. {
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: v(l, bot - rb_r),
                    size: D2D_SIZE_F {
                        width: rb_r,
                        height: rb_r,
                    },
                    rotationAngle: 0.,
                    sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                    arcSize: D2D1_ARC_SIZE_SMALL,
                });
            }
            sink.AddLine(v(l, t + rt_r));
            if rt_r > 0. {
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: v(l + rt_r, t),
                    size: D2D_SIZE_F {
                        width: rt_r,
                        height: rt_r,
                    },
                    rotationAngle: 0.,
                    sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                    arcSize: D2D1_ARC_SIZE_SMALL,
                });
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            if sink.Close().is_err() {
                return;
            }
            if let Ok(coll) = self.stops(stops) {
                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: v(a.x, a.y),
                    endPoint: v(a.x, a.y + a.h),
                };
                if let Ok(br) = self.rt.CreateLinearGradientBrush(&props, None, &coll) {
                    self.rt.FillGeometry(&path, &br, None);
                }
            }
        }
    }
    /// A radial color accent clipped to a rounded rectangle.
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
    fn format(&self, size: u8, kind: u8, center: bool) -> Option<IDWriteTextFormat> {
        self.scene.text_format(size, kind, center)
    }
    fn with_utf16<R>(text: &str, f: impl FnOnce(&[u16]) -> R) -> R {
        let mut stack = [0u16; 128];
        let mut n = 0;
        for u in text.encode_utf16() {
            if n < stack.len() {
                stack[n] = u;
                n += 1;
            } else {
                let mut heap = Vec::with_capacity(text.len());
                heap.extend_from_slice(&stack);
                heap.push(u);
                heap.extend(text.encode_utf16().skip(stack.len() + 1));
                return f(&heap);
            }
        }
        f(&stack[..n])
    }
    fn write(&self, text: &str, a: Box2, size: u8, col: u32, kind: u8, center: bool) {
        let Some(font) = self.format(size, kind, center) else {
            return;
        };
        Self::with_utf16(text, |utf| unsafe {
            self.rt.DrawText(
                utf,
                &font,
                &a.rect(),
                self.brush(col),
                D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        });
    }
    pub fn text(&self, t: &str, a: Box2, size: u8, col: u32) {
        self.write(t, a, size, col, 0, false)
    }
    pub fn label_width(&self, text: &str, size: u8) -> f32 {
        self.measure_width(text, size, 1)
    }
    pub fn text_width(&self, text: &str, size: u8) -> f32 {
        self.measure_width(text, size, 0)
    }
    fn measure_width(&self, text: &str, size: u8, kind: u8) -> f32 {
        let Some(fmt) = self.format(size, kind, false) else {
            return 76.;
        };
        Self::with_utf16(text, |utf| unsafe {
            let measure = || -> Result<f32> {
                let l = self.scene.text.CreateTextLayout(utf, &fmt, 4096., 42.)?;
                let mut m = DWRITE_TEXT_METRICS::default();
                l.GetMetrics(&mut m)?;
                Ok(m.width)
            };
            measure().unwrap_or(76.)
        })
    }
    pub fn bold(&self, t: &str, a: Box2, size: u8, col: u32) {
        self.write(t, a, size, col, 1, false)
    }
    pub fn right(&self, t: &str, a: Box2, size: u8, col: u32) {
        self.write(t, a, size, col, 3, false)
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
            let mut stack = [v(0., 0.); 26];
            let overflow;
            let path_points: &[Vector2] = if stroke_len <= stack.len() {
                for (dst, &(x, y)) in stack.iter_mut().zip(points) {
                    *dst = v(x, y);
                }
                &stack[..stroke_len]
            } else {
                overflow = points.iter().map(|&(x, y)| v(x, y)).collect::<Vec<_>>();
                &overflow
            };
            unsafe {
                let Ok(factory) = self.rt.GetFactory() else {
                    return;
                };
                if large {
                    if let Ok(area) = factory.CreatePathGeometry() {
                        if let Ok(sink) = area.Open() {
                            sink.BeginFigure(v(points[0].0, base), D2D1_FIGURE_BEGIN_FILLED);
                            sink.AddLines(path_points);
                            sink.AddLine(v(end_x, base));
                            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                            if sink.Close().is_ok() {
                                self.rt.FillGeometry(&area, self.brush(0x2073bdff), None);
                            }
                        }
                    }
                }
                if let Ok(trace) = factory.CreatePathGeometry() {
                    if let Ok(lines) = trace.Open() {
                        lines.BeginFigure(path_points[0], D2D1_FIGURE_BEGIN_HOLLOW);
                        lines.AddLines(&path_points[1..]);
                        lines.EndFigure(D2D1_FIGURE_END_OPEN);
                        if lines.Close().is_ok() {
                            self.rt.DrawGeometry(&trace, self.brush(col), width, None);
                        }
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
    /// Smooth Fritsch–Carlson monotone cubic Hermite sparkline with vertical
    /// glow gradient wash, bloom pass, and glowing live endpoint dot.
    pub fn curve_sparkline(
        &self,
        points: &[(f32, f32)],
        base: f32,
        col: u32,
        width: f32,
        large: bool,
    ) {
        let Some(&(end_x, end_y)) = points.last() else {
            return;
        };
        let rgb = col & 0x00ff_ffff;
        let n = points.len();
        if n >= 2 {
            let mut d_stack = [0f32; 26];
            let mut m_stack = [0f32; 26];
            let mut d_heap;
            let mut m_heap;
            let (d, m): (&mut [f32], &mut [f32]) = if n <= 26 {
                (&mut d_stack[..n - 1], &mut m_stack[..n])
            } else {
                d_heap = vec![0f32; n - 1];
                m_heap = vec![0f32; n];
                (&mut d_heap[..], &mut m_heap[..])
            };
            for (slot, pair) in d.iter_mut().zip(points.windows(2)) {
                let dx = pair[1].0 - pair[0].0;
                *slot = if dx.abs() > 1e-4 {
                    (pair[1].1 - pair[0].1) / dx
                } else {
                    0.
                };
            }
            m[0] = d[0];
            m[n - 1] = d[n - 2];
            for (slot, pair) in m[1..n - 1].iter_mut().zip(d.windows(2)) {
                *slot = if pair[0] * pair[1] <= 0. {
                    0.
                } else {
                    2. / (1. / pair[0] + 1. / pair[1])
                };
            }
            for (i, &di) in d.iter().enumerate() {
                if di.abs() < 1e-5 {
                    m[i] = 0.;
                    m[i + 1] = 0.;
                } else {
                    let a = m[i] / di;
                    let b_ratio = m[i + 1] / di;
                    let r2 = a * a + b_ratio * b_ratio;
                    if r2 > 9. {
                        let tau = 3. / r2.sqrt();
                        m[i] = tau * a * di;
                        m[i + 1] = tau * b_ratio * di;
                    }
                }
            }
            let min_y = points.iter().map(|p| p.1).fold(base, f32::min);
            unsafe {
                let Ok(factory) = self.rt.GetFactory() else {
                    return;
                };
                if let Ok(area) = factory.CreatePathGeometry() {
                    if let Ok(sink) = area.Open() {
                        sink.BeginFigure(v(points[0].0, base), D2D1_FIGURE_BEGIN_FILLED);
                        sink.AddLine(v(points[0].0, points[0].1));
                        for (seg, ms) in points.windows(2).zip(m.windows(2)) {
                            let dx = seg[1].0 - seg[0].0;
                            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                                point1: v(seg[0].0 + dx / 3., seg[0].1 + ms[0] * dx / 3.),
                                point2: v(seg[1].0 - dx / 3., seg[1].1 - ms[1] * dx / 3.),
                                point3: v(seg[1].0, seg[1].1),
                            });
                        }
                        sink.AddLine(v(end_x, base));
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        if sink.Close().is_ok() {
                            let grad_stops: &[(f32, u32)] = if large {
                                &[
                                    (0., rgb | 0x4800_0000),
                                    (0.62, rgb | 0x1800_0000),
                                    (1., rgb),
                                ]
                            } else {
                                &[(0., rgb | 0x4c00_0000), (1., rgb)]
                            };
                            if let Ok(coll) = self.stops(grad_stops) {
                                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                                    startPoint: v(points[0].0, (min_y - 3.).min(base - 1.)),
                                    endPoint: v(points[0].0, base),
                                };
                                if let Ok(br) =
                                    self.rt.CreateLinearGradientBrush(&props, None, &coll)
                                {
                                    self.rt.FillGeometry(&area, &br, None);
                                }
                            }
                        }
                    }
                }
                if let Ok(trace) = factory.CreatePathGeometry() {
                    if let Ok(lines) = trace.Open() {
                        lines.BeginFigure(v(points[0].0, points[0].1), D2D1_FIGURE_BEGIN_HOLLOW);
                        for (seg, ms) in points.windows(2).zip(m.windows(2)) {
                            let dx = seg[1].0 - seg[0].0;
                            lines.AddBezier(&D2D1_BEZIER_SEGMENT {
                                point1: v(seg[0].0 + dx / 3., seg[0].1 + ms[0] * dx / 3.),
                                point2: v(seg[1].0 - dx / 3., seg[1].1 - ms[1] * dx / 3.),
                                point3: v(seg[1].0, seg[1].1),
                            });
                        }
                        lines.EndFigure(D2D1_FIGURE_END_OPEN);
                        if lines.Close().is_ok() {
                            if large {
                                self.rt.DrawGeometry(
                                    &trace,
                                    self.brush(rgb | 0x2800_0000),
                                    width * 2.5,
                                    None,
                                );
                            }
                            self.rt.DrawGeometry(&trace, self.brush(col), width, None);
                        }
                    }
                }
            }
        }
        if large {
            self.reflection(
                b(end_x - 10., end_y - 10., 20., 20.),
                10.,
                (end_x, end_y),
                (10., 10.),
                rgb | 0x7400_0000,
            );
            self.fill(b(end_x - 3.6, end_y - 3.6, 7.2, 7.2), 3.6, col);
            self.fill(b(end_x - 1.7, end_y - 1.7, 3.4, 3.4), 1.7, WHITE);
        } else {
            self.reflection(
                b(end_x - 5.5, end_y - 5.5, 11., 11.),
                5.5,
                (end_x, end_y),
                (5.5, 5.5),
                rgb | 0x6400_0000,
            );
            self.fill(b(end_x - 2.1, end_y - 2.1, 4.2, 4.2), 2.1, col);
            self.fill(b(end_x - 1., end_y - 1., 2., 2.), 1., WHITE);
        }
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
    pub fn triangle(&self, cx: f32, cy: f32, w: f32, h: f32, up: bool, col: u32) {
        let (tip_y, base_y) = if up {
            (cy - h * 0.5, cy + h * 0.5)
        } else {
            (cy + h * 0.5, cy - h * 0.5)
        };
        let pts = [
            v(cx, tip_y),
            v(cx - w * 0.5, base_y),
            v(cx + w * 0.5, base_y),
        ];
        unsafe {
            let Ok(path) = self.rt.GetFactory().and_then(|f| f.CreatePathGeometry()) else {
                return;
            };
            let Ok(sink) = path.Open() else { return };
            sink.BeginFigure(pts[0], D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLines(&pts[1..]);
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            if sink.Close().is_ok() {
                self.rt.FillGeometry(&path, self.brush(col), None);
            }
        }
    }
    pub fn facet(&self, pts: &[(f32, f32)], fill: u32, rim: u32) {
        if pts.len() < 3 {
            return;
        }
        unsafe {
            let Ok(path) = self.rt.GetFactory().and_then(|f| f.CreatePathGeometry()) else {
                return;
            };
            let Ok(sink) = path.Open() else { return };
            sink.BeginFigure(v(pts[0].0, pts[0].1), D2D1_FIGURE_BEGIN_FILLED);
            for &(x, y) in &pts[1..] {
                sink.AddLine(v(x, y));
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            if sink.Close().is_ok() {
                self.rt.FillGeometry(&path, self.brush(fill), None);
                self.rt.DrawGeometry(&path, self.brush(rim), 0.7, None);
            }
        }
    }
    pub fn polyline(&self, pts: &[(f32, f32)], col: u32, width: f32) {
        if pts.len() < 2 {
            return;
        }
        unsafe {
            let Ok(path) = self.rt.GetFactory().and_then(|f| f.CreatePathGeometry()) else {
                return;
            };
            let Ok(sink) = path.Open() else { return };
            sink.BeginFigure(v(pts[0].0, pts[0].1), D2D1_FIGURE_BEGIN_HOLLOW);
            for &(x, y) in &pts[1..] {
                sink.AddLine(v(x, y));
            }
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            if sink.Close().is_ok() {
                self.rt.DrawGeometry(&path, self.brush(col), width, None);
            }
        }
    }
    pub fn image(&self, p: &Picture, a: Box2) {
        self.rounded_image(p, a, 0.)
    }
    pub fn rounded_image(&self, p: &Picture, a: Box2, r: f32) {
        self.image_fit(p, a, r, true);
    }
    pub fn cover_image(&self, p: &Picture, a: Box2, r: f32) {
        self.image_fit(p, a, r, true);
    }
    fn image_fit(&self, p: &Picture, a: Box2, r: f32, crop: bool) {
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
                    let (sx, sy) = (a.w / p.w as f32, a.h / p.h as f32);
                    let (sx, sy) = if crop {
                        (sx.max(sy), sx.max(sy))
                    } else {
                        (sx, sy)
                    };
                    let matrix = Matrix3x2 {
                        M11: sx,
                        M22: sy,
                        M31: a.x + (a.w - sx * p.w as f32) * 0.5,
                        M32: a.y + (a.h - sy * p.h as f32) * 0.5,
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
        self.park_backdrop();
        let _ = self._target.SetRoot(None);
        self._target.Close()
    }
}
impl Drop for Scene {
    fn drop(&mut self) {
        let _ = self.detach();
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
