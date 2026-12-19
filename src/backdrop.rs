//! A narrow, compositor-owned strip behind the dock. Its window participates
//! in neither activation nor hit testing, even where the backdrop is opaque.
use super::*;
use windows::{
    Foundation::{IPropertyValue, PropertyValue},
    Graphics::Effects::*,
    Win32::{
        Foundation::{E_INVALIDARG, E_NOTIMPL, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Dwm::*,
        System::{LibraryLoader::GetModuleHandleW, WinRT::Graphics::Direct2D::*},
        UI::WindowsAndMessaging::*,
    },
};

const HEIGHT: f32 = 158.;
// Weakened by 30% for an airier bottom bar backdrop while preserving legibility
// over text. The upper edge starts with a flat, zero-alpha stop.
const MASK: &[(f32, u32)] = &[
    (0., 0x00ffffff),
    (0.08, 0x00ffffff),
    (0.21, 0x06ffffff),
    (0.36, 0x1dffffff),
    (0.53, 0x5affffff),
    (0.69, 0x9cffffff),
    (0.83, 0xb0ffffff),
    (1., 0xb3ffffff),
];
const TINT: &[(f32, u32)] = &[
    (0., 0x00080b13),
    (0.2, 0x01080b13),
    (0.38, 0x0b080b13),
    (0.56, 0x25080b13),
    (0.72, 0x47080b13),
    (0.88, 0x62080b13),
    (1., 0x6d080b13),
];

#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct Gaussian {
    input: IGraphicsEffectSource,
    sigma: f32,
    speed: bool,
}
impl IGraphicsEffectSource_Impl for Gaussian_Impl {}
impl IGraphicsEffect_Impl for Gaussian_Impl {
    fn Name(&self) -> Result<HSTRING> {
        Ok("GlintBlur".into())
    }
    fn SetName(&self, _: &HSTRING) -> Result<()> {
        Err(Error::from(E_NOTIMPL))
    }
}
impl IGraphicsEffectD2D1Interop_Impl for Gaussian_Impl {
    fn GetEffectId(&self) -> Result<GUID> {
        Ok(CLSID_D2D1GaussianBlur)
    }
    fn GetNamedPropertyMapping(
        &self,
        _: &PCWSTR,
        _: *mut u32,
        _: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING,
    ) -> Result<()> {
        Err(Error::from(E_INVALIDARG))
    }
    fn GetPropertyCount(&self) -> Result<u32> {
        Ok(3)
    }
    fn GetProperty(&self, index: u32) -> Result<IPropertyValue> {
        let mode = if self.speed {
            D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED
        } else {
            D2D1_GAUSSIANBLUR_OPTIMIZATION_BALANCED
        };
        match index {
            0 => PropertyValue::CreateSingle(self.sigma)?,
            1 => PropertyValue::CreateUInt32(mode.0 as u32)?,
            2 => PropertyValue::CreateUInt32(D2D1_BORDER_MODE_HARD.0 as u32)?,
            _ => return Err(Error::from(E_INVALIDARG)),
        }
        .cast()
    }
    fn GetSource(&self, index: u32) -> Result<IGraphicsEffectSource> {
        if index == 0 {
            Ok(self.input.clone())
        } else {
            Err(Error::from(E_INVALIDARG))
        }
    }
    fn GetSourceCount(&self) -> Result<u32> {
        Ok(1)
    }
}
fn gradient(scene: &Scene, stops: &[(f32, u32)]) -> Result<CompositionSurfaceBrush> {
    // A tiny texture is shared across the entire width. It is never repainted
    // in response to pointer motion, animation frames or new windows.
    let strip = scene.texture(b(0., 0., 4., HEIGHT), 0., 1., None)?;
    scene.remove(&strip);
    scene.paint(&strip, |c| c.gradient(b(0., 0., c.w, c.h), 0., stops))?;
    let brush = scene.comp.CreateSurfaceBrushWithSurface(&strip.surface)?;
    brush.SetStretch(CompositionStretch::Fill)?;
    Ok(brush)
}
fn gaussian(
    scene: &Scene,
    source: &CompositionBrush,
    sigma: f32,
    speed: bool,
) -> Result<CompositionEffectBrush> {
    let comp = &scene.comp;
    let input = CompositionEffectSourceParameter::Create(h!("Desktop"))?;
    let effect: IGraphicsEffect = Gaussian {
        input: input.cast()?,
        sigma,
        speed,
    }
    .into();
    let ink = comp.CreateEffectFactory(&effect)?.CreateBrush()?;
    ink.SetSourceParameter(h!("Desktop"), source)?;
    Ok(ink)
}
// Live GPU-blurred frosted desktop sample behind every Glint pill, panel,
// flyout, and stacked notification card ("liquid-glass like, not too much":
// 7.5 DIP sigma blurs text completely while preserving faint shapes & color).
pub(super) unsafe fn panel_light(scene: &Scene, dock: HWND) -> Result<CompositionEffectBrush> {
    DwmSetWindowAttribute(
        dock,
        DWMWA_USE_HOSTBACKDROPBRUSH,
        (&1u32 as *const u32).cast(),
        4,
    )?;
    frost(scene, (7.5 * scene.scale).clamp(5.5, 16.))
}
pub(super) fn frost(scene: &Scene, sigma: f32) -> Result<CompositionEffectBrush> {
    let host = scene
        .comp
        .CreateHostBackdropBrush()?
        .cast::<CompositionBrush>()?;
    gaussian(scene, &host, sigma, false)
}
fn blur(scene: &Scene, source: &CompositionBrush) -> Result<CompositionMaskBrush> {
    let comp = &scene.comp;
    let ink = gaussian(scene, source, (6.3 * scene.scale).clamp(3.5, 17.), false)?;
    let blend = comp.CreateMaskBrush()?;
    blend.SetSource(&ink)?;
    blend.SetMask(&gradient(scene, MASK)?)?;
    Ok(blend)
}
/// Full-screen GPU-composited desktop blur + tint for modal overlays.
/// Allocates zero Direct2D bitmaps and falls back cleanly if transparency is off.
pub unsafe fn full_blur(
    scene: &Scene,
    hwnd: HWND,
    sigma: f32,
    tint: u32,
    fallback_tint: u32,
) -> Result<ContainerVisual> {
    let comp = &scene.comp;
    let root = comp.CreateContainerVisual()?;
    root.SetRelativeSizeAdjustment(v(1., 1.))?;
    let host = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_HOSTBACKDROPBRUSH,
        (&1u32 as *const u32).cast(),
        4,
    )
    .and_then(|_| comp.CreateHostBackdropBrush())
    .and_then(|b| b.cast::<CompositionBrush>());
    let blurred = if let Ok(src) = host {
        if let Ok(brush) = gaussian(scene, &src, sigma.clamp(6., 32.), true) {
            let plate = comp.CreateSpriteVisual()?;
            plate.SetRelativeSizeAdjustment(v(1., 1.))?;
            plate.SetBrush(&brush)?;
            root.Children()?.InsertAtTop(&plate)?;
            true
        } else {
            false
        }
    } else {
        false
    };
    let shade = comp.CreateSpriteVisual()?;
    shade.SetRelativeSizeAdjustment(v(1., 1.))?;
    shade.SetBrush(
        &comp.CreateColorBrushWithColor(dock_shape::color(if blurred {
            tint
        } else {
            fallback_tint
        }))?,
    )?;
    root.Children()?.InsertAtTop(&shade)?;
    Ok(root)
}
fn band(
    scene: &Scene,
    source: Option<&CompositionBrush>,
    size: Vector2,
) -> Result<ContainerVisual> {
    let root = scene.comp.CreateContainerVisual()?;
    root.SetSize(size)?;
    if let Some(src) = source {
        let body = scene.comp.CreateSpriteVisual()?;
        body.SetRelativeSizeAdjustment(v(1., 1.))?;
        body.SetBrush(&blur(scene, src)?)?;
        root.Children()?.InsertAtTop(&body)?;
    }
    let ink = scene.comp.CreateSpriteVisual()?;
    ink.SetRelativeSizeAdjustment(v(1., 1.))?;
    ink.SetBrush(&gradient(scene, TINT)?)?;
    root.Children()?.InsertAtTop(&ink)?;
    Ok(root)
}
unsafe extern "system" fn pass_through(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_CLOSE => LRESULT(0),
        _ => DefWindowProcW(h, m, w, l),
    }
}
struct Pane(HWND);
impl Drop for Pane {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}
// A one-shot, click-through underlay. The setup canvas hands off just its
// soft 160 × 90 field, so DWM can reveal the user's actual desktop beneath
// the real dock. No wallpaper snapshot, browser window fade or polling.
pub struct Arrival {
    target: DesktopWindowTarget,
    _pane: Pane,
}
impl Drop for Arrival {
    fn drop(&mut self) {
        let _ = self.target.SetRoot(None);
        let _ = self.target.Close();
    }
}
impl Arrival {
    pub fn begin(scene: &Scene, dock: HWND, frame: RECT, sky: &Picture) -> Result<Self> {
        if (sky.w, sky.h, sky.data.len()) != (160, 90, 160 * 90 * 4) {
            return Err(Error::from(E_INVALIDARG));
        }
        let w = frame.right - frame.left;
        let h = frame.bottom - frame.top;
        if w <= 0 || h <= 0 {
            return Err(Error::from(E_INVALIDARG));
        }
        let layer = scene.texture(b(0., 0., 160., 90.), 0., 1. / scene.scale, None)?;
        scene.remove(&layer);
        scene.paint(&layer, |c| c.image(sky, layer.bounds))?;
        layer.node.SetCenterPoint(xyz(0., 0., 0.))?;
        layer
            .node
            .SetScale(xyz(w as f32 / 160., h as f32 / 90., 1.))?;
        let pane = unsafe { Pane::new(w!("Glint.Setup.Fade"), frame.left, frame.top, w, h)? };
        let target = unsafe {
            scene
                .comp
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(pane.0, false)?
        };
        let result = Self {
            target,
            _pane: pane,
        };
        result.target.SetRoot(&layer.node)?;
        let fade = scene.comp.CreateScalarKeyFrameAnimation()?;
        let ease = scene
            .comp
            .CreateCubicBezierEasingFunction(v(0.22, 0.07), v(0.16, 1.))?;
        fade.SetDuration(ms(448))?;
        fade.InsertKeyFrame(0., 1.)?;
        fade.InsertKeyFrame(0.085, 1.)?;
        fade.InsertKeyFrameWithEasingFunction(1., 0., &ease)?;
        layer.node.StartAnimation(h!("Opacity"), &fade)?;
        unsafe {
            SetWindowPos(
                result._pane.0,
                Some(dock),
                frame.left,
                frame.top,
                w,
                h,
                SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
            )?;
        }
        Ok(result)
    }
}
pub(super) struct Veil {
    dock: HWND,
    pane: Pane,
    target: DesktopWindowTarget,
    root: ContainerVisual,
    height: i32,
}
impl Drop for Veil {
    fn drop(&mut self) {
        let _ = self.target.SetRoot(None);
        let _ = self.target.Close();
    }
}
impl Pane {
    unsafe fn new(class: PCWSTR, x: i32, y: i32, width: i32, height: i32) -> Result<Self> {
        let module = GetModuleHandleW(None)?;
        let wc = WNDCLASSW {
            lpfnWndProc: Some(pass_through),
            hInstance: module.into(),
            lpszClassName: class,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let ex = WS_EX_TRANSPARENT
            | WS_EX_NOACTIVATE
            | WS_EX_TOOLWINDOW
            | WS_EX_LAYERED
            | WS_EX_NOREDIRECTIONBITMAP;
        let pane = Pane(CreateWindowExW(
            ex,
            class,
            PCWSTR::null(),
            WS_POPUP,
            x,
            y,
            width,
            height,
            None,
            None,
            Some(module.into()),
            None,
        )?);
        SetLayeredWindowAttributes(pane.0, Default::default(), 255, LWA_ALPHA)?;
        for flag in [DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_EXCLUDED_FROM_PEEK] {
            let _ = DwmSetWindowAttribute(pane.0, flag, (&1u32 as *const u32).cast(), 4);
        }
        Ok(pane)
    }
}
impl Veil {
    pub(super) unsafe fn new(scene: &Scene, dock: HWND) -> Result<Self> {
        let mut r = RECT::default();
        GetWindowRect(dock, &mut r)?;
        let width = (r.right - r.left).max(1);
        let height = (HEIGHT * scene.scale).ceil() as i32;
        let pane = Pane::new(
            w!("Glint.Dock.Background"),
            r.left,
            r.bottom - height,
            width,
            height,
        )?;
        let target = scene
            .comp
            .cast::<ICompositorDesktopInterop>()?
            .CreateDesktopWindowTarget(pane.0, false)?;
        let host = DwmSetWindowAttribute(
            pane.0,
            DWMWA_USE_HOSTBACKDROPBRUSH,
            (&1u32 as *const u32).cast(),
            4,
        )
        .and_then(|_| scene.comp.CreateHostBackdropBrush())
        .and_then(|b| b.cast::<CompositionBrush>());
        let size = v(width as f32, height as f32);
        let root = host
            .and_then(|src| band(scene, Some(&src), size))
            .or_else(|_| band(scene, None, size))?;
        root.SetOpacity(0.)?;
        target.SetRoot(&root)?;
        Ok(Self {
            dock,
            pane,
            target,
            root,
            height,
        })
    }
    pub(super) fn park(&self) {
        unsafe {
            let _ = ShowWindow(self.pane.0, SW_HIDE);
        }
    }
    pub(super) fn show(&self, comp: &Compositor, on: bool, animate: bool) -> Result<()> {
        if on {
            unsafe {
                let mut r = RECT::default();
                GetWindowRect(self.dock, &mut r)?;
                let w = (r.right - r.left).max(1);
                self.root.SetSize(v(w as f32, self.height as f32))?;
                SetWindowPos(
                    self.pane.0,
                    Some(self.dock),
                    r.left,
                    r.bottom - self.height,
                    w,
                    self.height,
                    SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
                )?;
            }
        }
        let alpha = if on { 1. } else { 0. };
        if !animate {
            self.root.StopAnimation(h!("Opacity"))?;
            self.root.SetOpacity(alpha)?;
            if !on {
                self.park();
            }
            return Ok(());
        }
        let a = comp.CreateScalarKeyFrameAnimation()?;
        a.SetDuration(ms(if on { 162 } else { 122 }))?;
        let ease = comp.CreateCubicBezierEasingFunction(v(0.19, 0.65), v(0.30, 1.))?;
        a.InsertKeyFrameWithEasingFunction(1., alpha, &ease)?;
        self.root.StartAnimation(h!("Opacity"), &a)
    }
}
impl Scene {
    pub fn backdrop(&self, on: bool, animate: bool) {
        if let Some(f) = &self.veil {
            if f.show(&self.comp, on, animate && self.motion).is_err() {
                f.park();
            }
        }
    }
    pub fn park_backdrop(&self) {
        if let Some(f) = &self.veil {
            f.park();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gradient_is_continuous_and_stronger_at_the_bottom() {
        for g in [MASK, TINT] {
            assert_eq!(g[0].1 >> 24, 0);
            for s in g.windows(2) {
                assert!(s[0].0 < s[1].0 && s[0].1 >> 24 <= s[1].1 >> 24);
            }
            assert_eq!(g.last().unwrap().0, 1.);
        }
    }
}
