//! Quick settings artwork. Sliders are independent composition surfaces,
//! so pointer movement only repaints the active meter.
use crate::{
    audio::Channel,
    model::{Action, State},
    paint::*,
    quick::{BluetoothPhase, Command, Controls, Page},
    radios::{Kind, Switch},
    ui::Hits,
};
use windows::{
    core::{h, Result},
    Foundation::TimeSpan,
    UI::Composition::*,
};
use windows_numerics::{Vector2, Vector3};
use Action::{Control, Open};
use Page::*;
pub const WIDTH: f32 = 422.;
pub const HEIGHT: f32 = 478.;
const W: f32 = WIDTH - 32.;
// Glacier · quick settings 03. Keep warnings and disabled states distinct.
const ICE: u32 = 0xffafdbff;
const AZURE: u32 = 0xff81bbff;
const VOLUME: u32 = 0xff94cbff;
const BRIGHTNESS: u32 = 0xffc6e8ff;
const SHORTCUT: u32 = 0xffa7cdf3;
const MINT: u32 = 0xff95efce;
const WIFI: &str = "\u{e701}";
const BT: &str = "\u{e702}";
const SUN: &str = "\u{e706}";
const SPEAKER: &str = "\u{e767}";
const MIC: &str = "\u{e720}";
const DISPLAY: &str = "\u{e7f8}";
const ARROW: &str = "\u{e76c}";
const OPEN: &str = "\u{e8a7}";
const MIXER: &str = "\u{e9e9}";
const BATTERY: &str = "\u{e83f}";
const GEAR: &str = "\u{e713}";
const MUTE: &str = "\u{e74f}";
const WINDOW_WIFI: &str = "ms-availablenetworks:";
const NIGHT: &str = "ms-settings:nightlight";
const PAIR: &str = "ms-settings:bluetooth";
fn go(page: Page) -> Action {
    Control(Command::Page(page))
}
fn speaker(level: u8, muted: bool) -> &'static str {
    if muted {
        return MUTE;
    }
    match level {
        0 => "\u{e992}",
        1..=33 => "\u{e993}",
        34..=66 => "\u{e994}",
        _ => "\u{e995}",
    }
}
fn wifi(q: &Controls) -> &'static str {
    if q.wireless.connected.is_empty() {
        return WIFI;
    }
    match q.wireless.bars {
        Some(0 | 1) => "\u{e872}",
        Some(2) => "\u{e873}",
        Some(3) => "\u{e874}",
        _ => WIFI,
    }
}
pub fn sound_icon(q: &Controls) -> &'static str {
    q.sound
        .output
        .as_ref()
        .map_or(SPEAKER, |l| speaker(l.level, l.muted))
}
pub fn tray(c: &Canvas, q: &Controls) {
    c.sym("\u{e70e}", b(5., 0., 26., 35.), 13, DIM);
    if q.phone.active() {
        c.fill(b(16., 24., 4., 4.), 2., MINT);
    }
    let radio = |v| if v == Switch::On { WHITE } else { FAINT };
    c.sym(wifi(q), b(38., 0., 26., 35.), 16, radio(q.wireless.wifi));
    c.sym(
        sound_icon(q),
        b(98., 0., 26., 35.),
        16,
        q.sound
            .output
            .as_ref()
            .map_or(FAINT, |l| if l.muted { GOLD } else { WHITE }),
    );
    for x in [32., 66., 96.] {
        c.line(x, 11., x, 24., 0x2effffff, 0.8);
    }
}
/// Compositor-driven Bluetooth tray icon mounted inside `View::status.content`
/// at `b(68., 0., 26., 35.)`. Zero CPU timers or per-frame Direct2D repaints.
pub struct BluetoothBadge {
    wave_halo: SpriteVisual,
    halo_brush: CompositionRadialGradientBrush,
    sonar_a: ShapeVisual,
    sonar_a_shape: CompositionSpriteShape,
    sonar_b: ShapeVisual,
    sonar_b_shape: CompositionSpriteShape,
    glyph_mask: CompositionMaskBrush,
    plain_mask: CompositionSurfaceBrush,
    connected_mask: CompositionSurfaceBrush,
    ocean_brush: CompositionLinearGradientBrush,
    _plain_surface: Layer,
    _connected_surface: Layer,
    _root: ContainerVisual,
    phase: Option<BluetoothPhase>,
    connect_pulse: u64,
    paused: bool,
}
impl BluetoothBadge {
    fn ms(n: i64) -> TimeSpan {
        TimeSpan {
            Duration: n * 10000,
        }
    }
    fn v2(x: f32, y: f32) -> Vector2 {
        Vector2 { X: x, Y: y }
    }
    fn v3(x: f32, y: f32, z: f32) -> Vector3 {
        Vector3 { X: x, Y: y, Z: z }
    }
    fn set_radial_stops(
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
    fn make_sonar(comp: &Compositor) -> Result<(ShapeVisual, CompositionSpriteShape)> {
        let geom = comp.CreateEllipseGeometry()?;
        geom.SetCenter(Self::v2(13., 17.5))?;
        geom.SetRadius(Self::v2(7.5, 7.5))?;
        let shape = comp.CreateSpriteShapeWithGeometry(&geom)?;
        shape.SetStrokeThickness(1.25)?;
        shape.SetStrokeBrush(&comp.CreateColorBrushWithColor(comp_color(0x8886e0ff))?)?;
        let visual = comp.CreateShapeVisual()?;
        visual.SetSize(Self::v2(26., 35.))?;
        visual.SetCenterPoint(Self::v3(13., 17.5, 0.))?;
        visual.SetOpacity(0.)?;
        visual.Shapes()?.Append(&shape)?;
        Ok((visual, shape))
    }
    pub fn new(scene: &Scene, parent: &SpriteVisual) -> Result<Self> {
        let comp = &scene.comp;
        let root = comp.CreateContainerVisual()?;
        root.SetSize(Self::v2(26., 35.))?;
        root.SetOffset(Self::v3(68., 0., 0.))?;

        let plain_surface = scene.detached_surface(b(0., 0., 26., 35.), scene.scale)?;
        scene.paint(&plain_surface, |c| {
            c.sym(BT, b(0., 0., 26., 35.), 16, 0xffffffff);
        })?;
        let plain_mask = scene.surface_brush(&plain_surface)?;

        let connected_surface = scene.detached_surface(b(0., 0., 26., 35.), scene.scale)?;
        scene.paint(&connected_surface, |c| {
            c.sym(BT, b(0., 0., 26., 35.), 16, 0xffffffff);
            c.fill(b(3.2, 16., 3., 3.), 1.5, 0xffffffff);
            c.fill(b(19.8, 16., 3., 3.), 1.5, 0xffffffff);
        })?;
        let connected_mask = scene.surface_brush(&connected_surface)?;

        let halo_brush = comp.CreateRadialGradientBrush()?;
        halo_brush.SetMappingMode(CompositionMappingMode::Absolute)?;
        halo_brush.SetEllipseCenter(Self::v2(13., 17.5))?;
        halo_brush.SetEllipseRadius(Self::v2(8.5, 8.5))?;
        let wave_halo = comp.CreateSpriteVisual()?;
        wave_halo.SetSize(Self::v2(26., 35.))?;
        wave_halo.SetCenterPoint(Self::v3(13., 17.5, 0.))?;
        wave_halo.SetBrush(&halo_brush)?;
        wave_halo.SetOpacity(0.)?;

        let (sonar_a, sonar_a_shape) = Self::make_sonar(comp)?;
        let (sonar_b, sonar_b_shape) = Self::make_sonar(comp)?;

        let ocean_brush = comp.CreateLinearGradientBrush()?;
        ocean_brush.SetMappingMode(CompositionMappingMode::Absolute)?;
        ocean_brush.SetExtendMode(CompositionGradientExtendMode::Wrap)?;
        ocean_brush.SetStartPoint(Self::v2(0., 0.))?;
        ocean_brush.SetEndPoint(Self::v2(26., 26.))?;
        for (pos, argb) in [
            (0., 0xff6ae0ff),
            (0.33, 0xff2f8cff),
            (0.67, 0xff6ef5e0),
            (1., 0xff6ae0ff),
        ] {
            ocean_brush
                .ColorStops()?
                .Append(&comp.CreateColorGradientStopWithOffsetAndColor(pos, comp_color(argb))?)?;
        }

        let glyph_mask = comp.CreateMaskBrush()?;
        glyph_mask.SetMask(&plain_mask)?;
        glyph_mask.SetSource(&comp.CreateColorBrushWithColor(comp_color(FAINT))?)?;
        let glyph_node = comp.CreateSpriteVisual()?;
        glyph_node.SetSize(Self::v2(26., 35.))?;
        glyph_node.SetBrush(&glyph_mask)?;

        let children = root.Children()?;
        children.InsertAtTop(&wave_halo)?;
        children.InsertAtTop(&sonar_a)?;
        children.InsertAtTop(&sonar_b)?;
        children.InsertAtTop(&glyph_node)?;
        parent.Children()?.InsertAtTop(&root)?;

        Ok(Self {
            wave_halo,
            halo_brush,
            sonar_a,
            sonar_a_shape,
            sonar_b,
            sonar_b_shape,
            glyph_mask,
            plain_mask,
            connected_mask,
            ocean_brush,
            _plain_surface: plain_surface,
            _connected_surface: connected_surface,
            _root: root,
            phase: None,
            connect_pulse: 0,
            paused: false,
        })
    }
    fn start_sonar(comp: &Compositor, ring: &ShapeVisual, delay_ms: i64) -> Result<()> {
        let ease =
            comp.CreateCubicBezierEasingFunction(Self::v2(0.18, 0.65), Self::v2(0.32, 1.))?;
        let scale = comp.CreateVector3KeyFrameAnimation()?;
        scale.SetDuration(Self::ms(1600))?;
        if delay_ms > 0 {
            scale.SetDelayTime(Self::ms(delay_ms))?;
        }
        scale.InsertKeyFrame(0., Self::v3(0.42, 0.42, 1.))?;
        scale.InsertKeyFrameWithEasingFunction(1., Self::v3(1.52, 1.52, 1.), &ease)?;
        scale.SetIterationBehavior(AnimationIterationBehavior::Forever)?;

        let alpha = comp.CreateScalarKeyFrameAnimation()?;
        alpha.SetDuration(Self::ms(1600))?;
        if delay_ms > 0 {
            alpha.SetDelayTime(Self::ms(delay_ms))?;
        }
        alpha.InsertKeyFrame(0., 0.)?;
        alpha.InsertKeyFrame(0.10, 0.82)?;
        alpha.InsertKeyFrameWithEasingFunction(1., 0., &ease)?;
        alpha.SetIterationBehavior(AnimationIterationBehavior::Forever)?;

        ring.SetOpacity(0.)?;
        ring.StartAnimation(h!("Scale"), &scale)?;
        ring.StartAnimation(h!("Opacity"), &alpha)
    }
    pub fn sync(
        &mut self,
        scene: &Scene,
        phase: BluetoothPhase,
        connect_pulse: u64,
        paused: bool,
    ) -> Result<()> {
        let effective_paused = paused || !scene.motion;
        if self.phase == Some(phase)
            && self.connect_pulse == connect_pulse
            && self.paused == effective_paused
        {
            return Ok(());
        }
        let burst = self.phase.is_some()
            && phase == BluetoothPhase::Connected
            && connect_pulse > self.connect_pulse
            && !effective_paused;
        self.phase = Some(phase);
        self.connect_pulse = connect_pulse;
        self.paused = effective_paused;

        let comp = &scene.comp;
        for prop in [h!("Opacity"), h!("Scale")] {
            self.wave_halo.StopAnimation(prop)?;
            self.sonar_a.StopAnimation(prop)?;
            self.sonar_b.StopAnimation(prop)?;
        }
        self.ocean_brush.StopAnimation(h!("Offset"))?;

        match phase {
            BluetoothPhase::Off => {
                self.glyph_mask.SetMask(&self.plain_mask)?;
                self.glyph_mask
                    .SetSource(&comp.CreateColorBrushWithColor(comp_color(FAINT))?)?;
                self.wave_halo.SetOpacity(0.)?;
                self.sonar_a.SetOpacity(0.)?;
                self.sonar_b.SetOpacity(0.)?;
            }
            BluetoothPhase::Searching => {
                self.glyph_mask.SetMask(&self.plain_mask)?;
                self.glyph_mask
                    .SetSource(&comp.CreateColorBrushWithColor(comp_color(0xffa6dcff))?)?;
                self.halo_brush.SetEllipseRadius(Self::v2(8.5, 8.5))?;
                Self::set_radial_stops(
                    comp,
                    &self.halo_brush,
                    &[(0., 0x5874d8ff), (0.6, 0x184aa8ff), (1., 0x00000000)],
                )?;
                let ring_brush = comp.CreateColorBrushWithColor(comp_color(0x9086e0ff))?;
                self.sonar_a_shape.SetStrokeBrush(&ring_brush)?;
                self.sonar_b_shape.SetStrokeBrush(&ring_brush)?;
                if effective_paused {
                    self.wave_halo.SetScale(Self::v3(1., 1., 1.))?;
                    self.wave_halo.SetOpacity(0.08)?;
                    self.sonar_a.SetOpacity(0.)?;
                    self.sonar_b.SetOpacity(0.)?;
                } else {
                    // Barely-there whisper halo (max <= 0.12) so dual sonar rings lead.
                    let halo_a = comp.CreateScalarKeyFrameAnimation()?;
                    halo_a.SetDuration(Self::ms(1450))?;
                    halo_a.InsertKeyFrame(0., 0.03)?;
                    halo_a.InsertKeyFrame(0.5, 0.11)?;
                    halo_a.InsertKeyFrame(1., 0.03)?;
                    halo_a.SetIterationBehavior(AnimationIterationBehavior::Forever)?;
                    self.wave_halo.SetScale(Self::v3(1., 1., 1.))?;
                    self.wave_halo.StartAnimation(h!("Opacity"), &halo_a)?;
                    Self::start_sonar(comp, &self.sonar_a, 0)?;
                    Self::start_sonar(comp, &self.sonar_b, 800)?;
                }
            }
            BluetoothPhase::Connected => {
                self.glyph_mask.SetMask(&self.connected_mask)?;
                self.glyph_mask.SetSource(&self.ocean_brush)?;
                self.sonar_b.SetOpacity(0.)?;
                if effective_paused {
                    self.ocean_brush.SetOffset(Self::v2(0., 0.))?;
                } else {
                    let linear = comp.CreateLinearEasingFunction()?;
                    let flow = comp.CreateVector2KeyFrameAnimation()?;
                    flow.SetDuration(Self::ms(7200))?;
                    flow.InsertKeyFrame(0., Self::v2(0., 0.))?;
                    flow.InsertKeyFrameWithEasingFunction(1., Self::v2(26., 26.), &linear)?;
                    flow.SetIterationBehavior(AnimationIterationBehavior::Forever)?;
                    self.ocean_brush.StartAnimation(h!("Offset"), &flow)?;
                }
                if burst {
                    // One-shot aqua-mint connection burst fading completely to 0.0.
                    self.halo_brush.SetEllipseRadius(Self::v2(12.5, 12.5))?;
                    Self::set_radial_stops(
                        comp,
                        &self.halo_brush,
                        &[(0., 0x987ef8ec), (0.55, 0x3042b8ff), (1., 0x00000000)],
                    )?;
                    self.sonar_a_shape
                        .SetStrokeBrush(&comp.CreateColorBrushWithColor(comp_color(0xc87cf5e6))?)?;
                    let ease = comp.CreateCubicBezierEasingFunction(
                        Self::v2(0.18, 0.72),
                        Self::v2(0.28, 1.),
                    )?;

                    let h_scale = comp.CreateVector3KeyFrameAnimation()?;
                    h_scale.SetDuration(Self::ms(720))?;
                    h_scale.InsertKeyFrame(0., Self::v3(0.4, 0.4, 1.))?;
                    h_scale.InsertKeyFrameWithEasingFunction(
                        1.,
                        Self::v3(1.55, 1.55, 1.),
                        &ease,
                    )?;
                    let h_alpha = comp.CreateScalarKeyFrameAnimation()?;
                    h_alpha.SetDuration(Self::ms(720))?;
                    h_alpha.InsertKeyFrame(0., 0.85)?;
                    h_alpha.InsertKeyFrameWithEasingFunction(1., 0., &ease)?;
                    self.wave_halo.StartAnimation(h!("Scale"), &h_scale)?;
                    self.wave_halo.StartAnimation(h!("Opacity"), &h_alpha)?;

                    let r_scale = comp.CreateVector3KeyFrameAnimation()?;
                    r_scale.SetDuration(Self::ms(720))?;
                    r_scale.InsertKeyFrame(0., Self::v3(0.4, 0.4, 1.))?;
                    r_scale.InsertKeyFrameWithEasingFunction(
                        1.,
                        Self::v3(1.56, 1.56, 1.),
                        &ease,
                    )?;
                    let r_alpha = comp.CreateScalarKeyFrameAnimation()?;
                    r_alpha.SetDuration(Self::ms(720))?;
                    r_alpha.InsertKeyFrame(0., 0.92)?;
                    r_alpha.InsertKeyFrameWithEasingFunction(1., 0., &ease)?;
                    self.sonar_a.StartAnimation(h!("Scale"), &r_scale)?;
                    self.sonar_a.StartAnimation(h!("Opacity"), &r_alpha)?;
                } else {
                    // Zero background glow at rest when connected.
                    self.wave_halo.SetOpacity(0.)?;
                    self.sonar_a.SetOpacity(0.)?;
                }
            }
        }
        Ok(())
    }
}
const SOFT: u32 = 0xffc7ced9;
const RULE: u32 = 0x23d3d9e5;
fn symbol_disc(c: &Canvas, a: Box2, g: &str, color: u32, lit: bool) {
    let r = a.w * 0.5;
    let fill = if lit {
        color
    } else {
        (color & 0x00ff_ffff) | 0x1b00_0000
    };
    c.fill(a, r, fill);
    c.sym(
        g,
        a,
        if a.w >= 40. { 21 } else { 17 },
        if lit { 0xff172033 } else { color },
    );
}
fn dot(c: &Canvas, g: &str, x: f32, y: f32, size: f32, color: u32) {
    symbol_disc(c, b(x, y, size, size), g, color, false);
}
pub fn detail(c: &Canvas, q: &Controls, kind: Detail, area: Box2) {
    match kind {
        Detail::Wifi | Detail::Bluetooth => {
            let (radio, g, col) = if kind == Detail::Wifi {
                (Kind::Wifi, wifi(q), ICE)
            } else {
                let bt_col = if q.bluetooth_phase() == BluetoothPhase::Connected {
                    0xff6ee2ff
                } else {
                    AZURE
                };
                (Kind::Bluetooth, BT, bt_col)
            };
            let on = q.wireless.state(radio) == Switch::On;
            symbol_disc(c, area, g, if on { col } else { DIM }, on);
        }
        Detail::Speaker if q.level(Channel::Output).is_some() => c.sym(
            sound_icon(q),
            area,
            19,
            if muted(q, Channel::Output) {
                0xffffb094
            } else {
                WHITE
            },
        ),
        _ => (),
    }
}
fn muted(q: &Controls, channel: Channel) -> bool {
    q.sound.line(channel).is_some_and(|l| l.muted)
}
fn accent(ch: Channel) -> u32 {
    match ch {
        Channel::Mic => MINT,
        Channel::Brightness => BRIGHTNESS,
        _ => VOLUME,
    }
}
fn glyph(q: &Controls, ch: Channel) -> &'static str {
    match ch {
        Channel::Brightness => SUN,
        Channel::Mic => {
            if muted(q, ch) {
                "\u{ec54}"
            } else {
                MIC
            }
        }
        _ => speaker(q.level(ch).unwrap_or(100), muted(q, ch)),
    }
}
#[derive(PartialEq, Clone, Copy)]
pub struct Meter {
    area: Box2,
    pub channel: Channel,
    next: Option<Page>,
}
#[derive(PartialEq)]
struct StripState {
    level: Option<u8>,
    muted: bool,
    ready: bool,
    label: String,
}
impl StripState {
    fn of(spec: Meter, q: &Controls) -> Self {
        let ch = spec.channel;
        let ready = if ch == Channel::Brightness {
            q.light_ready
        } else {
            q.sound_ready
        };
        let label = q.sound.line(ch).map(|l| l.name.clone()).unwrap_or_default();
        Self {
            level: q.level(ch),
            muted: muted(q, ch),
            ready,
            label,
        }
    }
}
pub struct Strip {
    spec: Meter,
    layer: Layer,
    drawn: std::cell::RefCell<Option<StripState>>,
}
impl Strip {
    pub fn sync(
        strips: &mut Vec<Self>,
        specs: Vec<Meter>,
        scene: &Scene,
        parent: &Layer,
        q: &Controls,
    ) -> Result<()> {
        if !strips.iter().map(|x| x.spec).eq(specs.iter().copied()) {
            for old in strips.drain(..) {
                parent.content.Children()?.Remove(&old.layer.node)?;
            }
            for spec in specs {
                let layer = scene.texture(spec.area, 0., 1., Some(parent))?;
                strips.push(Self {
                    spec,
                    layer,
                    drawn: Default::default(),
                });
            }
        }
        for item in strips {
            let state = StripState::of(item.spec, q);
            if item.drawn.borrow().as_ref() != Some(&state) {
                item.draw(scene, q)?;
            }
        }
        Ok(())
    }
    pub fn draw(&self, scene: &Scene, q: &Controls) -> Result<()> {
        scene.paint(&self.layer, |c| self.spec.paint(c, q))?;
        *self.drawn.borrow_mut() = Some(StripState::of(self.spec, q));
        Ok(())
    }
    pub fn channel(&self) -> Channel {
        self.spec.channel
    }
}
impl Meter {
    fn rail(self) -> (f32, f32, f32) {
        let large = self.next.is_some();
        let start = if large { 24. } else { 77. };
        (
            start,
            self.area.w - 23.,
            (self.area.h * if large { 0.698 } else { 0.674 }).round(),
        )
    }
    fn register(self, q: &Controls, h: &mut Hits) {
        let a = self.area;
        if q.level(self.channel).is_none() {
            let target = if self.channel == Channel::Brightness {
                Open(Page::Display.windows())
            } else {
                Open(Page::Sound.windows())
            };
            h.push((a, target));
            return;
        }
        let (x, end, cy) = self.rail();
        // The outer seven DIPs on each side are the thumb's draggable overhang.
        h.push((
            b(a.x + x - 7., a.y + cy - 15., end - x + 14., 30.),
            Control(Command::Slide(self.channel)),
        ));
        if let Some(page) = self.next {
            let left = if self.channel == Channel::Brightness {
                0.
            } else {
                60.
            };
            if left > 0. {
                h.push((
                    b(a.x + 6., a.y + 2., left - 7., cy - 18.),
                    Control(Command::Mute(self.channel)),
                ));
            }
            h.push((b(a.x + left, a.y + 2., a.w - left - 3., cy - 18.), go(page)));
        } else if self.channel != Channel::Brightness {
            h.push((
                b(a.x + 9., a.y + (a.h - 53.) * 0.5, 56., 53.),
                Control(Command::Mute(self.channel)),
            ));
        }
    }
    fn paint(self, c: &Canvas, q: &Controls) {
        let ch = self.channel;
        let mute = muted(q, ch);
        let color = if mute { 0xffffb094 } else { accent(ch) };
        let large = self.next.is_some();
        let line = q.sound.line(ch);
        let label = match ch {
            Channel::Brightness => "Brightness",
            Channel::Output if mute => "Muted",
            Channel::Output if large => "Volume",
            Channel::Mic if mute => "Microphone muted",
            Channel::Mic => "Microphone",
            Channel::Output | Channel::App(_) => line.map_or("Volume", |l| l.name.as_str()),
        };
        let Some(n) = q.level(ch) else {
            dot(c, glyph(q, ch), 13., (c.h - 42.) * 0.5, 42., SOFT);
            c.bold(label, b(68., 9., c.w - 115., 27.), 16, WHITE);
            let info = if ch == Channel::Brightness {
                if q.light_ready {
                    "Open display settings"
                } else {
                    "Checking display…"
                }
            } else if q.sound_ready {
                "No default device · Open sound settings"
            } else {
                "Checking audio…"
            };
            c.text(info, b(68., 36., c.w - 115., 23.), 13, SOFT);
            c.sym(OPEN, b(c.w - 42., 0., 36., c.h), 12, WHITE);
            return;
        };
        let title_y = (c.h * if large { 0.29 } else { 0.321 }).round();
        let (x, percent_x) = if large {
            if ch != Channel::Output {
                c.sym(
                    glyph(q, ch),
                    b(10., title_y - 16., 46., 32.),
                    21,
                    if mute { color } else { WHITE },
                );
            }
            c.sym(ARROW, b(c.w - 34., title_y - 12., 26., 24.), 11, SOFT);
            (62., c.w - 78.)
        } else {
            dot(c, glyph(q, ch), 15., (c.h - 44.) * 0.5, 44., color);
            (76., c.w - 62.)
        };
        c.bold(
            label,
            b(x, title_y - 14., percent_x - x - 4., 28.),
            16,
            WHITE,
        );
        c.mid(
            &format!("{n}%"),
            b(percent_x, title_y - 14., 48., 28.),
            16,
            if mute { SOFT } else { WHITE },
        );
        let (start, end, cy) = self.rail();
        let cx = start + (end - start) * n.min(100) as f32 / 100.;
        let color = if mute { 0xffa8b1c0 } else { accent(ch) };
        let depth = if large { 10. } else { 5. };
        let r = depth * 0.5;
        let rail = b(start - r, cy - r, end - start + depth, depth);
        c.fill(rail, r, 0x30dfe8ff);
        if n > 0 {
            c.fill(b(rail.x, rail.y, cx - start + depth, depth), r, color);
        }
        if large {
            let thumb = b(cx - 2.25, cy - 8., 4.5, 16.);
            c.fill(inset(thumb, -0.6), 2.85, 0x4911131c);
            c.fill(thumb, 2.25, WHITE);
            return;
        }
        let thumb = 7.5;
        let a = b(cx - thumb, cy - thumb, 2. * thumb, 2. * thumb);
        c.fill(inset(a, -1.35), thumb + 1.35, 0xff21252d);
        c.fill(a, thumb, WHITE);
    }
}

struct Painter<'a, 'b> {
    c: &'a Canvas<'b>,
    q: &'a Controls,
    hover: Option<(Action, f32, f32)>,
    hits: &'a mut Hits,
    meters: &'a mut Vec<Meter>,
}
impl Painter<'_, '_> {
    fn pull(&self, act: Action) -> (f32, f32, bool) {
        self.hover
            .and_then(|(a, nx, ny)| (a == act).then_some((nx, ny, true)))
            .unwrap_or((0., 0., false))
    }
    fn icon(&mut self, g: &str, x: f32, act: Action) {
        let a = b(x, 13., 36., 36.);
        let (nx, ny, _) = self.pull(act);
        self.c
            .sym(g, b(a.x + nx * 2.4, a.y + ny * 1.8, a.w, a.h), 17, WHITE);
        self.hits.push((a, act));
    }
    fn meter(&mut self, ch: Channel, y: f32, h: f32, next: Option<Page>) {
        let area = b(16., y, W, h);
        tile_surface(self.c, area, 16.);
        let m = Meter {
            area,
            channel: ch,
            next,
        };
        m.register(self.q, self.hits);
        self.meters.push(m);
    }
    fn header(&mut self) {
        let q = self.q;
        let start = if let Some(page) = q.back() {
            self.icon("\u{e72b}", 12., go(page));
            54.
        } else {
            23.
        };
        self.c.bold(
            q.page.title(),
            b(start, 10., 323. - start, 42.),
            if q.page == Main { 23 } else { 21 },
            WHITE,
        );
        if q.page != Phone && !q.reading && q.changing.is_none() {
            self.icon(
                "\u{e72c}",
                336.,
                Control(if q.page == Networks {
                    Command::Networks
                } else {
                    Command::Refresh
                }),
            );
        }
        self.icon("\u{e711}", 374., Action::Dismiss);
    }
    fn rows(&mut self, y: f32, links: &[(&str, &str, &str, Action)]) {
        let c = self.c;
        let h = if links.len() == 1 { 55. } else { 59. };
        tile_surface(c, b(16., y, W, h * links.len() as f32), 16.);
        for (i, &(g, title, sub, action)) in links.iter().enumerate() {
            let top = y + i as f32 * h;
            if i > 0 {
                c.line(28., top, WIDTH - 28., top, RULE, 0.75);
            }
            let a = b(16., top, W, h);
            let (nx, ny, hot) = self.pull(action);
            c.sym(
                g,
                b(25. + nx * 2.8, top + ny * 2., 46., h),
                20,
                if hot { 0xffd6f0ff } else { WHITE },
            );
            let dy = if sub.is_empty() { 0. } else { -10. };
            c.bold(
                title,
                b(80. + nx * 1.3, top + dy + ny * 0.9, 285., h),
                15,
                WHITE,
            );
            if !sub.is_empty() {
                c.text(
                    sub,
                    b(80. + nx * 1.3, top + h * 0.5 + ny * 0.9, 286., 23.),
                    13,
                    SOFT,
                );
            }
            c.sym(
                if matches!(action, Open(_)) {
                    OPEN
                } else {
                    ARROW
                },
                b(363. + nx * 1.6, top + ny * 0.9, 35., h),
                13,
                WHITE,
            );
            self.hits.push((a, action));
        }
    }
    fn row(&mut self, y: f32, g: &str, title: &str, sub: &str, action: Action) {
        self.rows(y, &[(g, title, sub, action)]);
    }
    fn chips(&mut self, y: f32, items: &[(&str, &str, Action)]) {
        let n = items.len() as f32;
        let w = (W + 9.) / n - 9.;
        for (i, &(g, title, action)) in items.iter().enumerate() {
            let r = b(16. + i as f32 * (w + 9.), y, w, 72.);
            let (nx, ny, hot) = self.pull(action);
            tile_surface(self.c, r, 15.);
            self.c.sym(
                g,
                b(r.x + nx * 2.8, r.y + 8. + ny * 2., w, 30.),
                20,
                if hot { 0xffd6f0ff } else { SHORTCUT },
            );
            self.c.mid(
                title,
                b(r.x + 3. + nx * 1.3, r.y + 38. + ny * 0.9, w - 6., 25.),
                14,
                WHITE,
            );
            self.hits.push((r, action));
        }
    }
    fn wireless_card(&mut self, kind: Kind, compact: bool) {
        let q = self.q;
        let c = self.c;
        let w = &q.wireless;
        let wifi_kind = kind == Kind::Wifi;
        let (name, page, g, col) = if wifi_kind {
            ("Wi-Fi", Wifi, wifi(q), ICE)
        } else {
            ("Bluetooth", Bluetooth, BT, AZURE)
        };
        let r = if compact {
            b(if wifi_kind { 16. } else { 216. }, 62., 190., 85.)
        } else {
            b(16., 62., W, 85.)
        };
        let state = w.state(kind);
        let active = state == Switch::On;
        let pending = q.changing == Some(kind);
        let color = if active { col } else { DIM };
        let status = if pending {
            "Updating…".into()
        } else if active && wifi_kind && !w.connected.is_empty() {
            w.connected.clone()
        } else if active && wifi_kind {
            "Not connected".into()
        } else if active && q.devices_ready {
            if let Some(list) = &w.devices {
                if list.is_empty() {
                    if compact {
                        "On".into()
                    } else {
                        "No connected devices".into()
                    }
                } else {
                    format!("{} connected", list.len())
                }
            } else {
                "On".into()
            }
        } else {
            state.text().into()
        };
        if active {
            let tint = (col & 0x00ff_ffff) | 0x2100_0000;
            c.fill(r, 19.5, tint);
            c.border(inset(r, 0.35), 19.15, 0x0dffffff, 0.7);
        } else {
            tile_surface(c, r, 18.);
        }
        if compact {
            let act = go(page);
            let (nx, ny, _) = self.pull(act);
            c.bold(
                name,
                b(r.x + 67. + nx * 1.3, r.y + 16. + ny * 0.9, 100., 30.),
                16,
                WHITE,
            );
            c.text(
                &status,
                b(r.x + 67. + nx * 1.3, r.y + 40. + ny * 0.9, 97., 27.),
                14,
                SOFT,
            );
            c.sym(
                ARROW,
                b(r.x + 164. + nx * 1.6, r.y + ny * 0.9, 21., r.h),
                12,
                WHITE,
            );
            self.hits.push((r, act));
        } else {
            dot(c, g, 31., 81.5, 46., color);
            c.bold(&status, b(91., 77., 218., 29.), 17, WHITE);
            let info = if !active && state.available() {
                format!("Turn on {name}")
            } else if !state.available() {
                "Check Windows settings".into()
            } else if wifi_kind && !w.connected.is_empty() {
                let label = if w.internet {
                    "Internet access"
                } else {
                    "Local or limited access"
                };
                if let Some(n) = w.bars {
                    format!("{label}   ·   {n}/5 signal")
                } else {
                    label.into()
                }
            } else if wifi_kind {
                "Wi-Fi is on".into()
            } else {
                "Bluetooth is on".into()
            };
            c.text(&info, b(91., 103., 222., 24.), 13, SOFT);
            if state.available() {
                let a = b(319., 90., 71., 29.);
                c.fill(a, 14.5, if active { col } else { 0xff525967 });
                let cx = if active { 375. } else { 334. };
                c.fill(
                    b(cx - 10., 94.5, 20., 20.),
                    10.,
                    if active { 0xff172236 } else { WHITE },
                );
                c.mid(
                    if active { "On" } else { "Off" },
                    b(if active { 322. } else { 345. }, 90., 41., 29.),
                    13,
                    if active { 0xff172236 } else { WHITE },
                );
                if !pending && q.changing.is_none() {
                    self.hits
                        .push((b(314., 75., 86., 59.), Control(Command::Radio(kind))));
                }
            } else {
                c.sym(OPEN, b(340., 76., 48., 56.), 17, WHITE);
                self.hits.push((r, Open(page.windows())));
            }
        }
    }
    fn home(&mut self) {
        self.wireless_card(Kind::Wifi, true);
        self.wireless_card(Kind::Bluetooth, true);
        self.meter(Channel::Output, 157., 76., Some(Sound));
        self.meter(Channel::Brightness, 243., 76., Some(Display));
        self.chips(
            329.,
            &[
                (MIXER, "Mixer", go(Mixer)),
                (DISPLAY, "Displays", go(Display)),
                ("\u{e8ea}", "Phone", go(Phone)),
                (
                    "\u{ea8f}",
                    "Alerts",
                    Action::Desktop(crate::desktop::Tool::Notifications),
                ),
            ],
        );
        if self.q.phone.active() {
            self.c.fill(b(288., 340., 7., 7.), 3.5, MINT);
        }
    }
    fn wifi_page(&mut self) {
        self.wireless_card(Kind::Wifi, false);
        let networks = if self.q.wireless.wifi == Switch::Off {
            (
                WIFI,
                "Wi-Fi is off",
                "Turn it on above or open Windows Wi-Fi",
                Open(Wifi.windows()),
            )
        } else {
            (
                WIFI,
                "Available networks",
                "Find and connect to a network",
                Control(Command::Networks),
            )
        };
        self.rows(
            158.,
            &[
                networks,
                (
                    "\u{e8fd}",
                    "Known networks",
                    "Manage saved connections",
                    Open("ms-settings:network-wifisettings"),
                ),
            ],
        );
        self.chips(
            286.,
            &[
                (
                    "\u{e88a}",
                    "Hotspot",
                    Open("ms-settings:network-mobilehotspot"),
                ),
                ("\u{e705}", "VPN", Open("ms-settings:network-vpn")),
                (
                    "\u{e709}",
                    "Airplane mode",
                    Open("ms-settings:network-airplanemode"),
                ),
            ],
        );
        self.c.text(
            "Windows may ask for location access to list networks.",
            b(23., 369., 383., 34.),
            13,
            SOFT,
        );
    }
    fn nearby(&mut self) {
        let q = self.q;
        let c = self.c;
        if q.networks.is_empty() {
            c.sym(WIFI, b(16., 105., W, 72.), 39, ICE);
            let title = if q.reading {
                "Checking networks…"
            } else if q.denied {
                "Windows couldn’t list networks"
            } else {
                "No networks found"
            };
            c.mid(title, b(16., 184., W, 34.), 17, WHITE);
            c.mid(
                if q.denied {
                    "Check location access in Windows."
                } else {
                    "Make sure Wi-Fi is on and try again."
                },
                b(16., 221., W, 26.),
                13,
                SOFT,
            );
            if q.denied {
                self.row(
                    274.,
                    "\u{e81d}",
                    "Location privacy",
                    "Review Windows permissions",
                    Open("ms-settings:privacy-location"),
                );
            }
        }
        let count = q.networks.len().saturating_sub(q.index * 5).min(5);
        if count > 0 {
            tile_surface(c, b(16., 62., W, count as f32 * 55.), 16.);
        }
        for (i, n) in q.networks.iter().enumerate().skip(q.index * 5).take(5) {
            let y = 65. + (i % 5) as f32 * 55.;
            let r = b(16., y, W, 49.);
            if i % 5 != 0 {
                c.line(28., y - 3., WIDTH - 28., y - 3., RULE, 0.75);
            }
            let selected = n.connected;
            c.sym(
                WIFI,
                b(26., y, 32., 49.),
                16,
                if selected { ICE } else { DIM },
            );
            c.bold(&n.name, b(65., y + 3., 225., 23.), 14, WHITE);
            let status = if selected {
                "Connected"
            } else if n.saved() {
                "Saved"
            } else if n.secure {
                "Secured"
            } else {
                "Open"
            };
            c.text(
                &format!("{status}   ·   {}%", n.quality),
                b(65., y + 24., 230., 20.),
                12,
                if selected { ICE } else { DIM },
            );
            let connecting = q.joining.as_ref().is_some_and(|(s, _)| s.name == n.name);
            if selected {
                c.sym("\u{e73e}", b(333., y, 65., 49.), 16, MINT);
            } else {
                c.mid(
                    if connecting {
                        "Connecting…"
                    } else if n.saved() {
                        "Connect"
                    } else {
                        "Windows ↗"
                    },
                    b(295., y, 106., 49.),
                    12,
                    ICE,
                );
                if !q.reading && q.joining.is_none() {
                    self.hits.push((
                        r,
                        if n.saved() {
                            Control(Command::Connect(i))
                        } else {
                            Open(WINDOW_WIFI)
                        },
                    ));
                }
            }
        }
        self.row(
            347.,
            WIFI,
            "Open Windows Wi-Fi",
            "Join other networks or enter a password",
            Open(WINDOW_WIFI),
        );
    }
    fn bluetooth(&mut self) {
        self.wireless_card(Kind::Bluetooth, false);
        self.row(
            157.,
            "\u{e710}",
            "Pair or manage devices",
            "Open Bluetooth devices in Windows",
            Open(PAIR),
        );
        let q = self.q;
        let c = self.c;
        c.bold("Connected devices", b(22., 222., 370., 26.), 14, WHITE);
        let list = q.wireless.devices.as_deref().unwrap_or_default();
        if list.is_empty() {
            c.sym(BT, b(16., 265., W, 53.), 30, AZURE);
            c.mid(
                if q.wireless.bluetooth != Switch::On {
                    "Turn on Bluetooth to see devices"
                } else if !q.devices_ready {
                    "Checking devices…"
                } else if q.wireless.devices.is_none() {
                    "See connected devices in Windows"
                } else {
                    "No devices connected"
                },
                b(16., 321., W, 31.),
                14,
                SOFT,
            );
        }
        let count = list.len().saturating_sub(q.index * 4).min(4);
        if count > 0 {
            tile_surface(c, b(16., 253., W, count as f32 * 39.), 14.);
        }
        for (i, name) in list.iter().enumerate().skip(q.index * 4).take(4) {
            let a = b(16., 253. + (i % 4) as f32 * 39., W, 36.);
            if i % 4 != 0 {
                c.line(28., a.y - 1.5, WIDTH - 28., a.y - 1.5, RULE, 0.75);
            }
            c.fill(b(32., a.y + 15., 6., 6.), 3., MINT);
            c.text(name, b(51., a.y, 311., 36.), 14, WHITE);
            c.sym(OPEN, b(366., a.y, 33., 36.), 12, SOFT);
            self.hits.push((a, Open(PAIR)));
        }
    }

    fn sound(&mut self) {
        self.meter(Channel::Output, 62., 83., None);
        self.meter(Channel::Mic, 154., 83., None);
        self.rows(
            250.,
            &[
                (
                    MIXER,
                    "Volume mixer",
                    "Adjust volume for individual apps",
                    go(Mixer),
                ),
                (
                    DISPLAY,
                    "Choose devices",
                    "Select your input and output in Windows",
                    Open("ms-settings:sound"),
                ),
            ],
        );
        let prompt = if muted(self.q, Channel::Mic) {
            "Microphone muted   ·   Select its icon to unmute"
        } else {
            "Select the speaker or microphone icon to mute."
        };
        self.c.text(prompt, b(23., 374., 380., 35.), 13, SOFT);
    }
    fn mixer(&mut self) {
        if self.q.sound.apps.is_empty() {
            self.c.sym(MIXER, b(16., 136., W, 57.), 35, VOLUME);
            self.c.mid(
                if self.q.mixer_ready {
                    "No audio sessions on this output"
                } else {
                    "Checking apps…"
                },
                b(16., 204., W, 32.),
                16,
                WHITE,
            );
            self.row(
                315.,
                SPEAKER,
                "Windows volume mixer",
                "Manage all playback devices",
                Open("ms-settings:apps-volume"),
            );
        }
        for i in (self.q.index * 4..self.q.sound.apps.len()).take(4) {
            self.meter(Channel::App(i), 62. + (i % 4) as f32 * 87., 77., None);
        }
    }
    fn display(&mut self) {
        let q = self.q;
        let c = self.c;
        let active = q.pin.is_empty();
        let follow = b(16., 62., W, 56.);
        tile_surface(c, follow, 15.);
        dot(c, "\u{e962}", 27., 73., 34., if active { ICE } else { DIM });
        c.bold("Follow the pointer", b(71., 68., 280., 23.), 14, WHITE);
        c.text(
            "Go to a screen’s lower edge or press Win",
            b(71., 90., 286., 21.),
            12,
            SOFT,
        );
        c.sym(
            if active { "\u{e73e}" } else { "\u{e739}" },
            b(358., 62., 40., 56.),
            16,
            if active { ICE } else { DIM },
        );
        self.hits.push((follow, Control(Command::Follow)));
        c.bold("Pin Glint to a display", b(23., 126., 310., 26.), 14, WHITE);
        for (i, m) in q.monitors.iter().enumerate().skip(q.index * 2).take(2) {
            let y = 158. + (i % 2) as f32 * 58.;
            let a = b(16., y, W, 52.);
            let selected = m.id == q.pin;
            tile_surface(c, a, 14.);
            if selected {
                c.fill(a, 14., 0x365caeff);
            }
            c.border(b(29., y + 14., 28., 19.), 4., ICE, 1.2);
            c.line(37., y + 36., 49., y + 36., ICE, 1.2);
            c.mid(&(i + 1).to_string(), b(29., y + 13., 28., 20.), 11, ICE);
            let mut label = if m.name.is_empty() || m.name.starts_with("Generic") {
                format!("Display {}", i + 1)
            } else {
                m.name.clone()
            };
            if m.primary {
                label.push_str("   ·   Main");
            }
            c.bold(&label, b(70., y + 4., 277., 23.), 14, WHITE);
            c.text(&m.detail(), b(70., y + 25., 279., 21.), 12, SOFT);
            if selected {
                c.sym("\u{e73e}", b(352., y, 50., 52.), 15, ICE);
            } else if i == q.current {
                c.mid("Here", b(349., y, 53., 52.), 12, ICE);
            }
            self.hits.push((a, Control(Command::Pin(i))));
        }
        let disconnected = !active && !q.monitors.iter().any(|m| m.id == q.pin);
        if q.monitors.len() < 2 || disconnected {
            let caption = if q.monitors.is_empty() {
                "No displays found"
            } else if disconnected {
                "Pinned display disconnected. Using the main screen."
            } else {
                "Connect another display to move Glint between screens."
            };
            let y = if q.monitors.len() < 2 { 216. } else { 244. };
            c.text(caption, b(23., y, 378., 24.), 13, SOFT);
        }
        self.row(
            270.,
            DISPLAY,
            "Display settings",
            "Scale, resolution and multiple displays",
            Open("ms-settings:display"),
        );
        self.chips(
            334.,
            &[
                ("\u{ebc6}", "Project", Open("DisplaySwitch.exe")),
                (
                    "\u{e916}",
                    "Refresh rate",
                    Open("ms-settings:display-advanced"),
                ),
                ("\u{e708}", "Night light", Open(NIGHT)),
            ],
        );
    }
    fn power(&mut self, level: u8, ac: bool) {
        let c = self.c;
        tile_surface(c, b(16., 62., W, 96.), 16.);
        let color = if ac { MINT } else { GOLD };
        dot(c, BATTERY, 29., 83., 40., color);
        let text = if level <= 100 {
            format!("{level}%")
        } else {
            "Power".into()
        };
        c.bold(&text, b(82., 74., 91., 40.), 24, WHITE);
        c.text(
            if level > 100 {
                if ac {
                    "Plugged in"
                } else {
                    "Desktop power"
                }
            } else if ac {
                "Plugged in"
            } else {
                "On battery"
            },
            b(171., 77., 200., 36.),
            14,
            color,
        );
        if level <= 100 {
            c.fill(b(82., 124., 296., 6.), 3., 0x2affffff);
            if level > 0 {
                c.fill(
                    b(82., 124., (296. * level as f32 / 100.).max(6.), 6.),
                    3.,
                    color,
                );
            }
        }
        self.rows(
            169.,
            &[
                (
                    BATTERY,
                    "Battery usage",
                    "See power use by app",
                    Open("ms-settings:batterysaver-usagedetails"),
                ),
                (
                    DISPLAY,
                    "Screen and sleep",
                    "Set display timeouts in Windows",
                    Open("ms-settings:powersleep"),
                ),
                (
                    "\u{e708}",
                    "Night light",
                    "Schedule warmer colors after sunset",
                    Open(NIGHT),
                ),
            ],
        );
        self.c.text(
            "Power preferences are managed by Windows.",
            b(23., 361., 376., 41.),
            13,
            SOFT,
        );
    }
    fn footer(&mut self, level: u8, ac: bool) {
        let c = self.c;
        let q = self.q;
        c.line(20., 416., WIDTH - 20., 416., RULE, 0.8);
        if !q.message.is_empty() {
            c.text(q.message, b(24., 421., 377., 46.), 13, GOLD);
            return;
        }
        if q.page == Main {
            let a = b(16., 423., 128., 43.);
            let (pnx, pny, _) = self.pull(go(Power));
            if level <= 100 {
                crate::ui::battery_cell(c, 39. + pnx * 2.5, 444. + pny * 1.8, level, ac);
                c.bold(
                    &format!("{level}%"),
                    b(62. + pnx * 1.3, 423. + pny * 0.9, 58., 43.),
                    15,
                    WHITE,
                );
            } else {
                c.sym(
                    BATTERY,
                    b(19. + pnx * 2.5, 423. + pny * 1.8, 38., 43.),
                    20,
                    WHITE,
                );
                c.bold(
                    "Power",
                    b(62. + pnx * 1.3, 423. + pny * 0.9, 73., 43.),
                    15,
                    WHITE,
                );
            }
            self.hits.push((a, go(Power)));
            let tools = b(151., 423., 112., 43.);
            let tools_act = Action::Desktop(crate::desktop::Tool::Board);
            let (tnx, tny, thot) = self.pull(tools_act);
            c.sym(
                "\u{e80f}",
                b(151. + tnx * 2.5, 423. + tny * 1.8, 30., 43.),
                17,
                if thot { WHITE } else { DIM },
            );
            c.bold(
                "Tools",
                b(188. + tnx * 1.3, 423. + tny * 0.9, 71., 43.),
                14,
                WHITE,
            );
            self.hits.push((tools, tools_act));
            let r = b(267., 423., 139., 43.);
            let (snx, sny, _) = self.pull(Open("ms-settings:"));
            c.sym(
                GEAR,
                b(268. + snx * 2.5, 423. + sny * 1.8, 32., 43.),
                19,
                WHITE,
            );
            c.bold(
                "All settings",
                b(308. + snx * 1.3, 423. + sny * 0.9, 95., 43.),
                15,
                WHITE,
            );
            self.hits.push((r, Open("ms-settings:")));
        } else {
            c.line(211., 435., 211., 455., RULE, 0.85);
            let a = b(16., 425., 190., 39.);
            c.sym(GEAR, b(27., 425., 36., 39.), 17, WHITE);
            c.bold("Windows settings", b(70., 425., 134., 39.), 14, WHITE);
            self.hits.push((a, Open(q.page.windows())));
            if q.pages() > 1 {
                let x = 262.;
                for (delta, g) in [(-1, "\u{e76b}"), (1, ARROW)] {
                    let r = b(if delta < 0 { x } else { 368. }, 425., 36., 39.);
                    c.sym(g, r, 13, WHITE);
                    self.hits.push((r, Control(Command::Move(delta))));
                }
                c.mid(
                    &format!("{} / {}", q.index + 1, q.pages()),
                    b(298., 425., 70., 39.),
                    13,
                    SOFT,
                );
            } else {
                let a = b(220., 425., 186., 39.);
                c.sym(MIXER, b(238., 425., 32., 39.), 17, WHITE);
                c.mid("Quick settings", b(268., 425., 119., 39.), 14, WHITE);
                self.hits.push((a, go(Main)));
            }
        }
    }
}
pub fn draw(
    c: &Canvas,
    s: &State,
    hover: Option<(Action, f32, f32)>,
    hits: &mut Hits,
    meters: &mut Vec<Meter>,
) {
    let mut p = Painter {
        c,
        q: &s.quick,
        hover,
        hits,
        meters,
    };
    let (level, ac) = if s.demo {
        (82, true)
    } else {
        (s.stats.battery, s.stats.ac)
    };
    p.header();
    match s.quick.page {
        Main => p.home(),
        Wifi => p.wifi_page(),
        Networks => p.nearby(),
        Bluetooth => p.bluetooth(),
        Sound => p.sound(),
        Mixer => p.mixer(),
        Display => p.display(),
        Power => p.power(level, ac),
        Phone => return crate::phone::panel::draw(c, s, hits),
    }
    p.footer(level, ac);
}
