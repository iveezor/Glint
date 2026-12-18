//! The compact notice and the detail in Today use the same notification.
//! Never activate the dock on arrival. Never take a menu out from under the mouse.
use super::*;
use notifications::{Access, Notice};
use std::{collections::VecDeque, time::Duration};
use windows::{Foundation::TimeSpan, UI::Composition::*};
use windows_numerics::{Vector2, Vector3};

pub const EXPIRE: usize = 17;
pub const CLEAR: usize = 18;
pub const PENDING: usize = 19;
const HOLD_MS: u32 = 5800;
const PEEK_HOLD_MS: u64 = 4200;
const ARRIVE_MS: i64 = 285;
const RETURN_MS: i64 = 340;
const STACK_MS: i64 = 280;
const MAX_STACK: usize = 3;
// Concept C ("Airy Center-Glint Stack"): compact borderless floating midnight
// glass plates rising above the front pill with crisp 3 DIP air gaps between
// every tier. Each pose is `(scale_x, scale_y, dy_from_media_y, rest_opacity)`
// anchored at `(media.w * 0.5, STACK_CARD_H)` so every bottom edge sits cleanly
// 3 DIP above the tier below it.
const STACK_CARD_H: f32 = 11.5;
const STACK_POSES: [(f32, f32, f32, f32); MAX_STACK] = [
    (0.88, 1.00, -14.5, 0.70), // 30% transparent
    (0.74, 0.91, -29.0, 0.40), // 60% transparent
    (0.60, 0.83, -42.5, 0.15), // 85% transparent
];

pub fn stack_reach(depth: usize) -> f32 {
    if depth == 0 {
        return 0.;
    }
    let idx = depth.min(MAX_STACK) - 1;
    let (_, sy, dy, _) = STACK_POSES[idx];
    (-(dy + STACK_CARD_H * (1. - sy))).ceil() + 3.
}
const MARQUEE_APP_GAP: f32 = 6.;
const MARQUEE_LEFT_FADE: f32 = 14.;
const MARQUEE_RIGHT_FADE: f32 = 16.;
const MARQUEE_RIGHT_PAD: f32 = 42.;
const MARQUEE_GAP: f32 = 36.;
const MARQUEE_SPEED: f32 = 42.;
const MARQUEE_DELAY_MS: i64 = 1000;
const MARQUEE_LOOP_REST_MS: i64 = 750;
const MARQUEE_MAX_TEXT_W: f32 = 1150.;

fn v2(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}
fn v3(x: f32, y: f32, z: f32) -> Vector3 {
    Vector3 { X: x, Y: y, Z: z }
}
fn ts_ms(n: i64) -> TimeSpan {
    TimeSpan {
        Duration: n * 10_000,
    }
}
fn smoothstep(t: f32) -> f32 {
    let u = t.clamp(0., 1.);
    u * u * (3. - 2. * u)
}
fn marquee_mask_alpha(x: f32, width: f32, left_pad: f32, right_fade: f32) -> f32 {
    if width <= 0. {
        return 0.;
    }
    let left = if left_pad > 0. {
        smoothstep(x / left_pad)
    } else {
        1.
    };
    let right = if right_fade > 0. {
        smoothstep((width - x) / right_fade)
    } else {
        1.
    };
    left.min(right)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StackShift {
    PushBack,
    PopForward,
    Steady,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct TitleSpan {
    static_w: f32,
    title_x: f32,
    vp_x: f32,
    vp_w: f32,
}

fn title_span(pill_w: f32, app_label_w: f32) -> TitleSpan {
    let app_width = app_label_w.ceil().clamp(21., 95.) + 2.;
    // Bold app text ends at `44 + app_width` (`app_width` carries +2px pad).
    // Leave a 6px blank buffer before the 14px left dissolve begins so moving
    // glyphs never touch the app name, while resting text starts at full opacity.
    let static_x = 56. + app_width;
    let vp_x = 44. + app_width + MARQUEE_APP_GAP;
    let title_x = vp_x + MARQUEE_LEFT_FADE;
    let right_edge = (pill_w - MARQUEE_RIGHT_PAD).max(title_x + 16.);
    let static_w = (right_edge - static_x).max(16.);
    let vp_w = (right_edge - vp_x).max(32.);
    TitleSpan {
        static_w,
        title_x,
        vp_x,
        vp_w,
    }
}

fn needs_marquee(text_w: f32, span: TitleSpan) -> bool {
    text_w > span.static_w + 1.
}

fn is_duplicate(queue: &VecDeque<Notice>, current: Option<&Notice>, n: &Notice) -> bool {
    current.is_some_and(|v| v.id == n.id) || queue.iter().any(|v| v.id == n.id)
}

// Push a newly arriving notification directly to the front while preserving
// the previous front at index 0 of the LIFO receding stack (capped at CAPACITY).
fn push_front_active(
    queue: &mut VecDeque<Notice>,
    current: &mut Option<Notice>,
    n: Notice,
) -> bool {
    if is_duplicate(queue, current.as_ref(), &n) {
        return false;
    }
    if let Some(old) = current.replace(n) {
        while queue.len() >= notifications::CAPACITY.saturating_sub(1) {
            queue.pop_back();
        }
        queue.push_front(old);
    }
    true
}

// Enqueue while presentation is deferred (menu/flyout/Exposé open), preserving
// LIFO recency so the newest alert surfaces first with older ones stacked behind.
fn enqueue_lifo(queue: &mut VecDeque<Notice>, current: Option<&Notice>, n: Notice) -> bool {
    if is_duplicate(queue, current, &n) {
        return false;
    }
    let limit = notifications::CAPACITY.saturating_sub(usize::from(current.is_some()));
    if limit == 0 {
        return false;
    }
    while queue.len() >= limit {
        queue.pop_back();
    }
    queue.push_front(n);
    true
}

fn pause(queue: &mut VecDeque<Notice>, current: &mut Option<Notice>) {
    queue.retain(|n| n.id.is_some());
    if let Some(n) = current.take().filter(|n| n.id.is_some()) {
        while queue.len() >= notifications::CAPACITY {
            queue.pop_back();
        }
        queue.push_front(n);
    }
}

fn expired(queue: &mut VecDeque<Notice>, current: Option<&Notice>) -> bool {
    queue.retain(|n| n.id.is_some());
    current.is_some_and(|n| n.id.is_none())
}

pub fn dismiss_at(a: Box2) -> Box2 {
    b(a.x + a.w - 39., a.y + 5., 32., a.h - 10.)
}

fn mark(c: &Canvas, n: &Notice, a: Box2) {
    if n.logo.w > 0 {
        c.rounded_image(&n.logo, a, a.w * 0.3);
    } else {
        let timer = n.id.is_none();
        let tint = if timer { GOLD } else { BLUE };
        c.fill(a, a.w * 0.5, (tint & 0xffffff) | 0x26_000000);
        c.sym(if timer { "\u{e916}" } else { "\u{ea8f}" }, a, 15, tint);
    }
}

fn compact(c: &Canvas, n: &Notice, draw_title: bool) {
    let a = b(0., 0., c.w, c.h);
    let timer = n.id.is_none();
    c.reflection(
        a,
        21.,
        (12., 28.),
        (85., 53.),
        if timer { 0x2dffb857 } else { 0x295ba4ff },
    );
    mark(c, n, b(8., 6., 30., 30.));
    let app_width = c.label_width(&n.app, 14).ceil().clamp(21., 95.) + 2.;
    c.bold(&n.app, b(46., 0., app_width, 41.), 14, WHITE);
    if draw_title {
        let x = 56. + app_width;
        c.text(
            &n.title,
            b(x, 0., (c.w - MARQUEE_RIGHT_PAD - x).max(0.), 41.),
            13,
            0xffd4dae5,
        );
    }
    let end = dismiss_at(a);
    c.fill(inset(end, 5.), 11., 0x11ffffff);
    c.sym("\u{e711}", end, 10, DIM);
}

fn paint_stack_card(c: &Canvas, n: &Notice, slot: usize) {
    let a = b(0., 0., c.w, c.h);
    let timer = n.id.is_none();
    let top_r = match slot {
        0 => 9.5,
        1 => 9.0,
        _ => 8.5,
    };
    // Translucent midnight glass over live 7.5 DIP HostBackdrop Gaussian blur;
    // overall depth fade (30% / 60% / 85% transparent) is driven by node opacity.
    let body_stops: &[(f32, u32)] = &[(0.00, 0x94161f30), (0.58, 0x84101725), (1.00, 0x5c0b101b)];
    let (bloom_col, glint_peak, glint_mid, glint_soft) = if timer {
        (0x0cffbe66, 0x32ffe2b2, 0x16f0bc68, 0x06d09c50)
    } else {
        (0x0c78b8ff, 0x32c2dfff, 0x1680b8ec, 0x066098cc)
    };
    c.top_rounded_gradient(a, top_r, 2.0, body_stops);
    // Whisper-soft ambient crown sheen (toned down so the front alert owns focus).
    c.reflection(
        a,
        top_r,
        (c.w * 0.5, 0.5),
        (c.w * 0.28, c.h * 0.85),
        bloom_col,
    );
    // Subtle center-only top crown glint fading asymptotically to 0% before the
    // rounded ends (no harsh glare, no side/corner outlines).
    let glint_pad = (top_r + 12.).min(c.w * 0.24);
    let glint_w = (c.w - glint_pad * 2.).max(12.);
    let zero = glint_peak & 0x00ff_ffff;
    c.h_gradient(
        b(glint_pad, 0.25, glint_w, 1.0),
        0.5,
        &[
            (0.00, zero),
            (0.18, glint_soft),
            (0.36, glint_mid),
            (0.50, glint_peak),
            (0.64, glint_mid),
            (0.82, glint_soft),
            (1.00, zero),
        ],
    );
}

pub fn detail(c: &Canvas, n: &Notice, pending_count: usize, a: Box2, h: &mut ui::Hits) {
    mark(c, n, b(a.x + 11., a.y + 9., 30., 30.));
    let x = a.x + 50.;
    let clear_label = if pending_count > 0 {
        format!("Clear all ({})", pending_count + 1)
    } else {
        "Clear all".to_string()
    };
    let clear_w = if pending_count > 0 { 74. } else { 58. };
    let close = b(a.x + a.w - 30., a.y + 9., 26., 31.);
    let clear = b(close.x - clear_w - 4., a.y + 12., clear_w, 25.);
    let has_body = n.id.is_some() && !n.body.is_empty();
    let w = (clear.x - x - 8.).max(0.);
    if has_body {
        // Place unbold app name directly beside the icon, followed immediately
        // by the bold conversation/group title so regular vs bold separates them.
        let app_max = (w - 58.).clamp(24., 98.);
        let app_w = c.text_width(&n.app, 14).ceil().clamp(24., app_max);
        let gap = 6.;
        c.text(&n.app, b(x, a.y + 4., app_w + 1., 21.), 14, DIM);
        c.bold(
            &n.title,
            b(x + app_w + gap, a.y + 4., (w - app_w - gap).max(0.), 21.),
            14,
            WHITE,
        );
        c.text(&n.body, b(x, a.y + 23., w, 21.), 13, DIM);
    } else {
        c.bold(&n.app, b(x, a.y + 4., w, 21.), 14, WHITE);
        c.text(&n.title, b(x, a.y + 23., w, 21.), 13, DIM);
    }
    if n.id.is_some() {
        h.push((a, Action::Desktop(Tool::Notifications)));
    }
    c.fill(clear, 8., 0x16ffffff);
    c.border(inset(clear, 0.4), 7.6, 0x1ed8e8ff, 0.7);
    c.mid(&clear_label, clear, 11, DIM);
    h.push((clear, Action::ClearAllNotices));
    c.sym("\u{e711}", close, 11, DIM);
    h.push((close, Action::HideNotice));
}

/// GPU-composited seamless horizontal marquee with smoothstep alpha-faded
/// proportional edges and an exact 1-second initial dwell before panning.
/// Zero CPU wakeups while running.
pub(crate) struct Marquee {
    _strip: Layer,
    _mask: Layer,
    source: CompositionSurfaceBrush,
    period: f32,
    running: bool,
}

impl Marquee {
    fn new(
        scene: &Scene,
        host: &Layer,
        title: &str,
        text_w: f32,
        span: TitleSpan,
        start_now: bool,
    ) -> Result<Self> {
        let comp = &scene.comp;
        let h = host.bounds.h;
        let left_pad = (span.title_x - span.vp_x).max(0.);
        let eff_w = text_w.ceil().min(MARQUEE_MAX_TEXT_W);
        let period = eff_w + MARQUEE_GAP;
        let strip_w = (left_pad + period + eff_w + 16.).ceil().min(2400.);
        let strip = scene.detached_surface(b(0., 0., strip_w, h), scene.scale)?;
        scene.paint(&strip, |c| {
            c.text(title, b(left_pad, 0., eff_w + 4., 41.), 13, 0xffd4dae5);
            c.text(
                title,
                b(left_pad + period, 0., eff_w + 4., 41.),
                13,
                0xffd4dae5,
            );
        })?;

        let source: CompositionSurfaceBrush = strip.node.Brush()?.cast()?;
        source.SetStretch(CompositionStretch::None)?;
        source.SetHorizontalAlignmentRatio(0.)?;
        source.SetVerticalAlignmentRatio(0.)?;
        source.SetCenterPoint(v2(0., 0.))?;
        let inv = 1. / scene.scale.max(0.5);
        source.SetScale(v2(inv, inv))?;
        source.SetOffset(v2(0., 0.))?;
        source.SetBitmapInterpolationMode(CompositionBitmapInterpolationMode::Linear)?;

        // `CompositionMaskBrush.Mask` only accepts `CompositionSurfaceBrush` (or
        // `CompositionNineGridBrush`) on Windows Composition — rasterize the
        // smoothstep horizontal alpha ramp onto a tiny 1-DIP-scale `vp_w × 2` surface.
        let mask_w = span.vp_w.ceil().max(4.);
        let mask_layer = scene.detached_surface(b(0., 0., mask_w, 2.), 1.)?;
        scene.paint(&mask_layer, |c| {
            let l_end = left_pad.ceil().min(mask_w);
            let r_start = (mask_w - MARQUEE_RIGHT_FADE).floor().max(l_end);
            let mut x = 0;
            while (x as f32) < l_end {
                let a = (marquee_mask_alpha(x as f32 + 0.5, mask_w, left_pad, MARQUEE_RIGHT_FADE)
                    * 255.)
                    .round() as u32;
                if a > 0 {
                    c.fill(b(x as f32, 0., 1., 2.), 0., (a << 24) | 0x00ff_ffff);
                }
                x += 1;
            }
            if r_start > l_end {
                c.fill(b(l_end, 0., r_start - l_end, 2.), 0., 0xffff_ffff);
            }
            let mut rx = r_start as i32;
            while (rx as f32) < mask_w {
                let a = (marquee_mask_alpha(rx as f32 + 0.5, mask_w, left_pad, MARQUEE_RIGHT_FADE)
                    * 255.)
                    .round() as u32;
                if a > 0 {
                    c.fill(b(rx as f32, 0., 1., 2.), 0., (a << 24) | 0x00ff_ffff);
                }
                rx += 1;
            }
        })?;
        let mask_brush: CompositionSurfaceBrush = mask_layer.node.Brush()?.cast()?;
        mask_brush.SetStretch(CompositionStretch::Fill)?;
        mask_brush.SetBitmapInterpolationMode(CompositionBitmapInterpolationMode::Linear)?;

        let masked = comp.CreateMaskBrush()?;
        masked.SetSource(&source)?;
        masked.SetMask(&mask_brush)?;

        let node = comp.CreateSpriteVisual()?;
        node.SetSize(v2(span.vp_w, h))?;
        node.SetOffset(v3(span.vp_x, 0., 0.))?;
        node.SetBrush(&masked)?;
        host.node.Children()?.InsertAtTop(&node)?;

        let mut marquee = Self {
            _strip: strip,
            _mask: mask_layer,
            source,
            period,
            running: false,
        };
        if start_now {
            marquee.start(scene);
        }
        Ok(marquee)
    }

    fn start(&mut self, scene: &Scene) {
        if !scene.motion || self.period <= 0. {
            self.pause();
            return;
        }
        let pan_ms = ((self.period / MARQUEE_SPEED) * 1000.).round().max(800.) as i64;
        let total_ms = MARQUEE_LOOP_REST_MS + pan_ms;
        let rest_frac = (MARQUEE_LOOP_REST_MS as f32 / total_ms as f32).clamp(0.02, 0.45);
        let ok = (|| -> Result<()> {
            let comp = &scene.comp;
            let linear = comp.CreateLinearEasingFunction()?;
            let anim = comp.CreateVector2KeyFrameAnimation()?;
            anim.SetDuration(ts_ms(total_ms))?;
            anim.SetDelayTime(ts_ms(MARQUEE_DELAY_MS - MARQUEE_LOOP_REST_MS))?;
            anim.SetIterationBehavior(AnimationIterationBehavior::Forever)?;
            anim.InsertKeyFrame(0., v2(0., 0.))?;
            anim.InsertKeyFrameWithEasingFunction(rest_frac, v2(0., 0.), &linear)?;
            anim.InsertKeyFrameWithEasingFunction(1., v2(-self.period, 0.), &linear)?;
            self.source.StartAnimation(h!("Offset"), &anim)
        })();
        self.running = ok.is_ok();
    }

    fn pause(&mut self) {
        let _ = self.source.StopAnimation(h!("Offset"));
        let _ = self.source.SetOffset(v2(0., 0.));
        self.running = false;
    }

    fn resume(&mut self, scene: &Scene) {
        if !self.running {
            self.start(scene);
        }
    }
}

fn animate_stack_pose(
    scene: &Scene,
    card: &mut Layer,
    pos: (f32, f32),
    scale: (f32, f32),
    opacity: f32,
    animate: bool,
) -> Result<()> {
    card.bounds.x = pos.0;
    card.bounds.y = pos.1;
    let to_pos = v3(pos.0, pos.1, 0.);
    let to_scale = v3(scale.0, scale.1, 1.);
    if !animate || !scene.motion {
        for prop in [h!("Offset"), h!("Scale"), h!("Opacity")] {
            card.node.StopAnimation(prop)?;
        }
        card.node.SetOffset(to_pos)?;
        card.node.SetScale(to_scale)?;
        return card.node.SetOpacity(opacity);
    }
    let comp = &scene.comp;
    let ease = comp.CreateCubicBezierEasingFunction(v2(0.19, 0.83), v2(0.20, 1.))?;

    let pos = comp.CreateVector3KeyFrameAnimation()?;
    pos.SetDuration(ts_ms(STACK_MS))?;
    pos.InsertKeyFrameWithEasingFunction(1., to_pos, &ease)?;
    card.node.StartAnimation(h!("Offset"), &pos)?;

    let sc = comp.CreateVector3KeyFrameAnimation()?;
    sc.SetDuration(ts_ms(STACK_MS))?;
    sc.InsertKeyFrameWithEasingFunction(1., to_scale, &ease)?;
    card.node.StartAnimation(h!("Scale"), &sc)?;

    let op = comp.CreateScalarKeyFrameAnimation()?;
    op.SetDuration(ts_ms(STACK_MS))?;
    op.InsertKeyFrameWithEasingFunction(1., opacity, &ease)?;
    card.node.StartAnimation(h!("Opacity"), &op)
}

impl View {
    // Fade the greeting into the live track inside the existing clip. A real
    // alert already animating here owns the transition and must stay visible.
    pub fn retire_greeting(&mut self, state: &State) -> Result<()> {
        if !self.scene.motion || self.banner.is_some() || self.outgoing_banner.is_some() {
            return Ok(());
        }
        let old = self.scene.notice_layer(&self.media)?;
        self.scene.paint(&old, |c| ui::media(c, state))?;
        self.scene.label_motion(&old.node, true, 0)?;
        self.scene.label_motion(&old.node, false, RETURN_MS)?;
        self.outgoing_banner = Some(old);
        self.timer(CLEAR, RETURN_MS as u32 + 32);
        self.scene.label_motion(&self.media.content, false, 0)?;
        self.media.content.SetOffset(v3(0., 7., 0.))?;
        self.scene
            .label_motion(&self.media.content, true, RETURN_MS)
    }

    pub fn finish_banner(&mut self) -> Result<()> {
        self.cancel(CLEAR);
        if let Some(layer) = self.outgoing_banner.take() {
            layer.node.Parent()?.Children()?.Remove(&layer.node)?;
        }
        if let Some(card) = self.outgoing_stack.take() {
            self.scene.remove(&card);
        }
        Ok(())
    }

    // Keep at most one retiring notice. A timer for an old label must never
    // remove a new alert, even if it arrives halfway through the return.
    fn retire_banner(&mut self, duration: i64) -> Result<()> {
        self.finish_banner()?;
        if let Some(mut m) = self.marquee.take() {
            if duration == 0 || !self.scene.motion {
                m.pause();
            }
        }
        if let Some(layer) = self.banner.take() {
            if duration == 0 || !self.scene.motion {
                layer.node.Parent()?.Children()?.Remove(&layer.node)?;
            } else {
                self.scene.label_motion(&layer.node, false, duration)?;
                self.outgoing_banner = Some(layer);
                self.timer(CLEAR, duration as u32 + 32);
            }
        }
        Ok(())
    }

    pub fn clear_banner(&mut self) -> Result<()> {
        self.retire_banner(0)?;
        self.clear_notice_stack();
        self.scene.label_motion(&self.media.content, true, 0)
    }

    pub fn show_banner(&mut self, n: &Notice) -> Result<()> {
        self.show_banner_inner(n, false)
    }

    fn show_banner_inner(&mut self, n: &Notice, from_above: bool) -> Result<()> {
        let layer = self.scene.notice_layer(&self.media)?;
        if from_above {
            layer.node.SetOffset(v3(0., -6., 0.))?;
        }
        let span = title_span(layer.bounds.w, self.scene.text_width(&n.app, 14, true));
        let text_w = self.scene.text_width(&n.title, 13, false);
        let scroll = needs_marquee(text_w, span);
        let start_now = self.scene.motion && !self.tucked && self.panel.is_none();
        let mut next_marquee = None;
        let res = (|| -> Result<()> {
            let mut draw_title = !scroll;
            if scroll {
                match Marquee::new(&self.scene, &layer, &n.title, text_w, span, start_now) {
                    Ok(m) => next_marquee = Some(m),
                    Err(_) => draw_title = true,
                }
            }
            self.scene.paint(&layer, |c| compact(c, n, draw_title))?;
            // A new notice during the return can reuse the retiring label's
            // remaining fade while the track reverses direction.
            if self.banner.is_some() {
                self.retire_banner(ARRIVE_MS)?;
            } else {
                self.scene
                    .label_motion(&self.media.content, false, ARRIVE_MS)?;
            }
            self.scene.label_motion(&layer.node, true, ARRIVE_MS)
        })();
        if let Err(err) = res {
            if let Ok(parent) = layer.node.Parent() {
                let _ = parent.Children().and_then(|c| c.Remove(&layer.node));
            }
            return Err(err);
        }
        self.banner = Some(layer);
        self.marquee = next_marquee;
        Ok(())
    }

    pub(crate) fn pause_marquee(&mut self) {
        if let Some(m) = &mut self.marquee {
            m.pause();
        }
    }

    pub(crate) fn resume_marquee(&mut self) {
        if self.tucked || self.panel.is_some() {
            return;
        }
        if let Some(m) = &mut self.marquee {
            m.resume(&self.scene);
        }
    }

    pub(crate) fn notice_stack_depth(&self) -> usize {
        self.notice_stack.len()
    }

    fn clear_notice_stack(&mut self) {
        if let Some(card) = self.outgoing_stack.take() {
            self.scene.remove(&card);
        }
        for card in self.notice_stack.drain(..) {
            self.scene.remove(&card);
        }
    }

    fn retire_stack_card(
        &mut self,
        mut card: Layer,
        x: f32,
        y: f32,
        scale_x: f32,
        scale_y: f32,
        animate: bool,
    ) -> Result<()> {
        if let Some(old) = self.outgoing_stack.take() {
            self.scene.remove(&old);
        }
        if !animate || !self.scene.motion {
            self.scene.remove(&card);
            return Ok(());
        }
        animate_stack_pose(&self.scene, &mut card, (x, y), (scale_x, scale_y), 0., true)?;
        self.outgoing_stack = Some(card);
        self.timer(CLEAR, STACK_MS.max(ARRIVE_MS) as u32 + 36);
        Ok(())
    }

    fn spawn_stack_card(
        &self,
        media: Box2,
        scale_x: f32,
        scale_y: f32,
        dy: f32,
        opacity: f32,
    ) -> Result<Layer> {
        // Borderless Concept C glass plate backed by live HostBackdrop Gaussian blur
        // clipped cleanly to the card's rounded contour so desktop text behind each
        // receding notification card blurs softly with zero outer side outlines.
        let mut card = self.scene.detached_surface(
            b(media.x, media.y + dy, media.w, STACK_CARD_H),
            self.scene.scale,
        )?;
        if let Some(blur_brush) = self.scene.glass_blur() {
            let paint_brush = card.node.Brush()?;
            let clip_shape = self.scene.comp.CreateRoundedRectangleGeometry()?;
            clip_shape.SetSize(v2(media.w, STACK_CARD_H))?;
            clip_shape.SetCornerRadius(v2(5.75, 5.75))?;
            card.node.SetClip(
                &self
                    .scene
                    .comp
                    .CreateGeometricClipWithGeometry(&clip_shape)?,
            )?;
            card.node.SetBrush(blur_brush)?;
            let paint_vis = self.scene.comp.CreateSpriteVisual()?;
            paint_vis.SetRelativeSizeAdjustment(v2(1., 1.))?;
            paint_vis.SetBrush(&paint_brush)?;
            card.node.Children()?.InsertAtTop(&paint_vis)?;
        }
        self.media
            .node
            .Parent()?
            .Children()?
            .InsertBelow(&card.node, &self.media.node)?;
        card.node
            .SetCenterPoint(v3(media.w * 0.5, STACK_CARD_H, 0.))?;
        card.node.SetScale(v3(scale_x, scale_y, 1.))?;
        card.node.SetOpacity(opacity)?;
        card.bounds.x = media.x;
        card.bounds.y = media.y + dy;
        Ok(card)
    }

    fn order_notice_stack(&self) -> Result<()> {
        if self.notice_stack.is_empty() {
            return Ok(());
        }
        let kids = self.media.node.Parent()?.Children()?;
        let mut above = self.media.node.clone();
        for card in &self.notice_stack {
            let _ = kids.Remove(&card.node);
            kids.InsertBelow(&card.node, &above)?;
            above = card.node.clone();
        }
        Ok(())
    }

    fn sync_notice_stack_inner(
        &mut self,
        pending: &VecDeque<Notice>,
        media: Box2,
        animate: bool,
        shift: StackShift,
    ) -> Result<()> {
        let want = if self.banner.is_some() {
            pending.len().min(MAX_STACK)
        } else {
            0
        };
        let visible = self.panel.is_none();
        if want == 0 {
            if shift == StackShift::PopForward
                && animate
                && visible
                && self.scene.motion
                && self.notice_stack.len() == 1
            {
                let promoted = self.notice_stack.remove(0);
                self.retire_stack_card(promoted, media.x, media.y - 2., 0.94, 0.65, true)?;
            } else {
                self.clear_notice_stack();
            }
            return Ok(());
        }
        // Rebuild stack cleanly if pill dimensions changed (e.g. layout/DPI reset).
        let resized = self
            .notice_stack
            .iter()
            .any(|c| (c.bounds.w - media.w).abs() > 0.5 || (c.bounds.h - STACK_CARD_H).abs() > 0.5);
        if resized {
            self.clear_notice_stack();
        }

        match shift {
            StackShift::PushBack if animate && !resized && self.scene.motion => {
                // Insert the displaced alert tucked just behind the front pill's
                // top crown so every card rises fluidly into its spaced glass tier.
                let card = self.spawn_stack_card(media, 0.94, 0.65, -2., 0.)?;
                self.notice_stack.insert(0, card);
                if self.notice_stack.len() > want {
                    let evicted: Vec<_> = self.notice_stack.drain(want..).collect();
                    let mut iter = evicted.into_iter();
                    if let Some(first) = iter.next() {
                        self.retire_stack_card(first, media.x, media.y - 54., 0.48, 0.72, visible)?;
                    }
                    for old in iter {
                        self.scene.remove(&old);
                    }
                }
            }
            StackShift::PopForward if animate && !resized && self.scene.motion => {
                // Slot 0 promoted to the front pill; glide it smoothly down into
                // the front pill while remaining spaced tiers step forward.
                if !self.notice_stack.is_empty() {
                    let promoted = self.notice_stack.remove(0);
                    self.retire_stack_card(promoted, media.x, media.y - 2., 0.94, 0.65, visible)?;
                }
                if self.notice_stack.len() > want {
                    for old in self.notice_stack.drain(want..) {
                        self.scene.remove(&old);
                    }
                }
                while self.notice_stack.len() < want {
                    let card = self.spawn_stack_card(media, 0.48, 0.72, -54., 0.)?;
                    self.notice_stack.push(card);
                }
            }
            _ => {
                if self.notice_stack.len() > want {
                    for old in self.notice_stack.drain(want..) {
                        self.scene.remove(&old);
                    }
                }
                while self.notice_stack.len() < want {
                    let slot = self.notice_stack.len();
                    let (sx, sy, dy, op) = STACK_POSES[slot];
                    let (init_sx, init_sy, init_dy, init_op) = if animate && self.scene.motion {
                        (sx - 0.06, sy * 0.85, dy - 7., 0.)
                    } else {
                        (sx, sy, dy, if visible { op } else { 0. })
                    };
                    let card = self.spawn_stack_card(media, init_sx, init_sy, init_dy, init_op)?;
                    self.notice_stack.push(card);
                }
            }
        }

        for (i, card) in self.notice_stack.iter().enumerate() {
            if let Some(notice) = pending.get(i) {
                self.scene.paint(card, |c| paint_stack_card(c, notice, i))?;
            }
        }
        self.order_notice_stack()?;
        if let Some(out) = &self.outgoing_stack {
            let kids = self.media.node.Parent()?.Children()?;
            let _ = kids.Remove(&out.node);
            let anchor = match shift {
                StackShift::PopForward => &self.media.node,
                _ => self
                    .notice_stack
                    .last()
                    .map_or(&self.media.node, |c| &c.node),
            };
            kids.InsertBelow(&out.node, anchor)?;
        }

        for (i, card) in self.notice_stack.iter_mut().enumerate() {
            let (sx, sy, dy, op) = STACK_POSES[i];
            animate_stack_pose(
                &self.scene,
                card,
                (media.x, media.y + dy),
                (sx, sy),
                if visible { op } else { 0. },
                animate,
            )?;
        }
        Ok(())
    }

    pub(crate) fn sync_notice_stack(
        &mut self,
        pending: &VecDeque<Notice>,
        l: &Layout,
        animate: bool,
    ) -> Result<()> {
        self.sync_notice_stack_inner(pending, l.media, animate, StackShift::Steady)
    }

    pub(crate) fn place_notice_stack(&mut self, media: Box2, duration: i64) -> Result<()> {
        for (i, card) in self.notice_stack.iter_mut().enumerate() {
            let (_, _, dy, _) = STACK_POSES[i.min(MAX_STACK - 1)];
            self.scene.slide(card, media.x, media.y + dy, duration)?;
        }
        Ok(())
    }

    pub(crate) fn show_notice_stack(&mut self, visible: bool, duration: i64) -> Result<()> {
        for (i, card) in self.notice_stack.iter().enumerate() {
            let (_, _, _, op) = STACK_POSES[i.min(MAX_STACK - 1)];
            let target = if visible { op } else { 0. };
            if duration == 0 || !self.scene.motion {
                card.node.StopAnimation(h!("Opacity"))?;
                card.node.SetOpacity(target)?;
            } else {
                self.scene.opacity(card, target, duration)?;
            }
        }
        Ok(())
    }
}

fn resolve_logo(s: &State, n: &mut Notice) {
    if n.id.is_some() {
        // Prefer the full-color installed app icon (matching the dock, e.g. WhatsApp's
        // vibrant full-bleed icon) over UWP GetLogo's tiny padded outline badge.
        if let Some(source) = s
            .apps
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(&n.app) && a.image.w > 0)
        {
            n.logo = source.image.clone();
        } else if n.logo.w > 0 {
            n.logo = n.logo.clone().icon_ready(64);
        }
    }
}

impl App {
    fn can_present_notice(&self) -> bool {
        if self.hidden || crate::focus::active(&self.s) {
            return false;
        }
        if self.v.arrival.is_some()
            || (self.s.welcome && unsafe { !IsWindowVisible(self.v.hwnd).as_bool() })
            || self.v.fly.is_some()
            || self.visit.is_some()
            || self.expose.is_some()
            || self.v.peek.is_some()
            || !matches!(self.s.mode, Mode::Bar | Mode::Day)
            || (self.s.mode == Mode::Day
                && !matches!(self.s.hot, Action::HideNotice | Action::ClearAllNotices)
                && self
                    .v
                    .hits
                    .iter()
                    .any(|(r, action)| *action == self.s.hot && r.y < 430.))
        {
            return false;
        }
        true
    }

    pub fn toggle_notices(&mut self) -> Result<()> {
        if self.s.alerts && self.s.access == Access::Ask {
            if let Some(c) = &self.listener {
                if c.request().is_err() {
                    self.s.access = Access::Blocked;
                }
            }
            return Ok(());
        }
        self.s.alerts = !self.s.alerts;
        if !self.s.demo {
            let _ = shell::save(
                "notifications.txt",
                &[if self.s.alerts { "on" } else { "off" }.into()],
            );
        }
        if let Some(c) = &self.listener {
            c.switch(self.s.alerts);
        }
        if !self.s.alerts {
            self.pending.retain(|n| n.id.is_none());
            self.s.pending_notices = self.pending.len();
            if self.pending.is_empty() {
                self.v.cancel(PENDING);
            }
            if self.s.toast.as_ref().is_some_and(|n| n.id.is_some()) {
                self.dismiss_notice()?;
                if self.s.toast.is_none() {
                    self.v.clear_banner()?;
                }
            } else {
                self.v.sync_notice_stack_inner(
                    &self.pending,
                    self.v.layout.media,
                    true,
                    StackShift::Steady,
                )?;
                self.v.region(false);
            }
        }
        Ok(())
    }

    fn clear_finished(&mut self) -> Result<()> {
        if std::mem::take(&mut self.s.finished) {
            self.v
                .scene
                .paint(&self.v.media, |c| ui::media(c, &self.s))?;
        }
        Ok(())
    }

    pub fn suspend_notice(&mut self) -> Result<()> {
        self.v.cancel(PENDING);
        self.v.cancel(EXPIRE);
        self.notice_peek_until = None;
        pause(&mut self.pending, &mut self.s.toast);
        self.s.pending_notices = self.pending.len();
        self.v.clear_banner()?;
        self.v.region(false);
        self.clear_finished()?;
        if self.s.mode == Mode::Day {
            self.v.draw(&self.s)?;
        }
        Ok(())
    }

    pub fn clear_all_notices(&mut self) -> Result<()> {
        self.v.cancel(PENDING);
        self.v.cancel(EXPIRE);
        self.notice_peek_until = None;
        self.pending.clear();
        self.s.toast = None;
        self.s.pending_notices = 0;
        self.clear_finished()?;
        if self.v.banner.is_some() {
            self.v.retire_banner(RETURN_MS)?;
            self.v
                .scene
                .label_motion(&self.v.media.content, true, RETURN_MS)?;
        }
        self.v.clear_notice_stack();
        self.v.region(false);
        if self.s.mode == Mode::Day {
            self.v.draw(&self.s)?;
        }
        Ok(())
    }

    pub fn dismiss_notice(&mut self) -> Result<()> {
        self.s.toast = None;
        self.s.pending_notices = self.pending.len();
        if !self.pending.iter().any(|n| n.id.is_none()) {
            self.v.cancel(EXPIRE);
            self.clear_finished()?;
        }
        if !self.pending.is_empty() {
            self.present_shifted(StackShift::PopForward)?;
            if self.s.toast.is_some() {
                return Ok(());
            }
        }
        if self.pending.is_empty() {
            self.notice_peek_until = None;
        }
        if self.v.banner.is_some() {
            self.v.retire_banner(RETURN_MS)?;
            self.v
                .scene
                .label_motion(&self.v.media.content, true, RETURN_MS)?;
        }
        self.v.sync_notice_stack_inner(
            &self.pending,
            self.v.layout.media,
            true,
            StackShift::PopForward,
        )?;
        self.v.region(false);
        if self.s.mode == Mode::Day {
            self.v.draw(&self.s)?;
        }
        Ok(())
    }

    pub fn receive(&mut self, mut n: Notice) -> Result<()> {
        let timer = n.id.is_none();
        if !timer && !self.s.demo && self.suite.gaming_yield.should_hold_notification() {
            self.suite.gaming_yield.record_held_notification();
            self.s.suite_ui.held_notifications = self.suite.gaming_yield.held_notification_count();
            return Ok(());
        }
        if !timer && self.suite.overlays.privacy_shield.is_shield_active() {
            let redacted = self.suite.redact_notification(&n.app, &n.title, &n.body);
            n.title = redacted.title;
            n.body = redacted.body;
        }
        if self.hidden
            || crate::focus::active(&self.s)
            || (!timer
                && (!self.s.alerts
                    || self.visit.is_some()
                    || (!self.s.demo
                        && (self.s.access != Access::Ready || !notifications::accepting()))))
        {
            if timer {
                self.clear_finished()?;
            }
            return Ok(());
        }
        if is_duplicate(&self.pending, self.s.toast.as_ref(), &n) {
            if timer && !self.pending.iter().any(|x| x.id.is_none()) {
                self.clear_finished()?;
            }
            return Ok(());
        }
        if !timer
            && !n.app.is_empty()
            && self
                .suite
                .config
                .is_enabled(crate::suite::FeatureId::F18DockBadges)
        {
            let now_ms = crate::suite::vaults::clipboard_vault::now_epoch_ms();
            self.suite
                .shell_dock
                .badges
                .badges
                .increment_notification(&n.app, 1, now_ms);
            self.sync_app_overlays_and_repaint()?;
        }
        resolve_logo(&self.s, &mut n);
        // The only short-lived alerts are Glint's own timer completions.
        // Count from arrival even when a menu or an unread message is in front.
        if timer {
            self.v.timer(EXPIRE, HOLD_MS);
        }
        if self.s.toast.is_some() && self.can_present_notice() {
            if self.v.tucked {
                self.wake(false)?;
            }
            if !push_front_active(&mut self.pending, &mut self.s.toast, n) {
                return Ok(());
            }
            self.s.pending_notices = self.pending.len();
            self.notice_peek_until = Some(Instant::now() + Duration::from_millis(PEEK_HOLD_MS));
            if let Some(front) = self.s.toast.as_ref() {
                self.v.show_banner_inner(front, false)?;
            }
            self.v.sync_notice_stack_inner(
                &self.pending,
                self.v.layout.media,
                true,
                StackShift::PushBack,
            )?;
            self.v.region(false);
            if self.s.mode == Mode::Day {
                self.v.draw(&self.s)?;
            }
            return Ok(());
        }
        if !enqueue_lifo(&mut self.pending, self.s.toast.as_ref(), n) {
            if timer && !self.pending.iter().any(|x| x.id.is_none()) {
                self.clear_finished()?;
            }
            return Ok(());
        }
        self.s.pending_notices = self.pending.len();
        if self.s.toast.is_none() {
            self.present()?;
        } else {
            let layout = self.v.layout;
            let animate = self.v.panel.is_none() && self.expose.is_none();
            self.v.sync_notice_stack(&self.pending, &layout, animate)?;
            self.v.region(false);
        }
        Ok(())
    }

    pub fn present(&mut self) -> Result<()> {
        self.present_shifted(StackShift::Steady)
    }

    fn present_shifted(&mut self, shift: StackShift) -> Result<()> {
        self.v.cancel(PENDING);
        let Some(front) = self.pending.front() else {
            return Ok(());
        };
        let timer = front.id.is_none();
        if self.s.toast.is_some()
            || self.hidden
            || (!timer && !self.s.alerts)
            || crate::focus::active(&self.s)
        {
            return Ok(());
        }
        if !self.can_present_notice() {
            // The regular dock poll retries when the menu is clear.
            return Ok(());
        }
        if !timer && !self.s.demo && (self.s.access != Access::Ready || !notifications::accepting())
        {
            return Ok(());
        }
        if self.v.tucked {
            self.wake(false)?;
        }
        let Some(n) = self.pending.front_mut() else {
            return Ok(());
        };
        resolve_logo(&self.s, n);
        self.v
            .show_banner_inner(n, shift == StackShift::PopForward)?;
        self.s.toast = self.pending.pop_front();
        self.s.pending_notices = self.pending.len();
        self.notice_peek_until = Some(Instant::now() + Duration::from_millis(PEEK_HOLD_MS));
        self.v
            .sync_notice_stack_inner(&self.pending, self.v.layout.media, true, shift)?;
        self.v.region(false);
        if self.s.mode == Mode::Day {
            self.v.draw(&self.s)?;
        }
        Ok(())
    }

    pub fn expire_notice(&mut self) -> Result<()> {
        self.v.cancel(EXPIRE);
        if expired(&mut self.pending, self.s.toast.as_ref()) {
            return self.dismiss_notice();
        }
        self.clear_finished()
    }

    pub fn withdraw(&mut self, id: notifications::Stamp) -> Result<()> {
        // Notification Center removal (including Windows' automatic expiry)
        // is not a click on Glint's close button. Only react to privacy loss.
        if self.s.toast.as_ref().is_some_and(|n| n.id == Some(id))
            && !self.s.demo
            && !notifications::accepting()
        {
            self.suspend_notice()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notifications::Stamp;

    fn app(id: u32) -> Notice {
        Notice {
            id: Some(Stamp(id, 10)),
            ..Notice::timer(false)
        }
    }

    #[test]
    fn lifo_stack_pushes_newest_to_front_caps_visible_at_four_and_advances_on_dismiss() {
        let mut current: Option<Notice> = None;
        let mut queue = VecDeque::new();
        for id in 1..=5 {
            assert!(push_front_active(&mut queue, &mut current, app(id)));
        }
        // Duplicate rejected whether at front or buried in queue.
        assert!(!push_front_active(&mut queue, &mut current, app(5)));
        assert!(!push_front_active(&mut queue, &mut current, app(2)));

        // Newest (5) is front; 4, 3, 2 form the 3 visible receding stack cards; 1 is retained offstage.
        assert_eq!(current.as_ref().unwrap().id, Some(Stamp(5, 10)));
        assert_eq!(queue.len(), 4);
        assert_eq!(queue.len().min(MAX_STACK), 3);
        let visible_stack: Vec<_> = queue.iter().take(MAX_STACK).map(|n| n.id).collect();
        assert_eq!(
            visible_stack,
            vec![Some(Stamp(4, 10)), Some(Stamp(3, 10)), Some(Stamp(2, 10))]
        );

        // Dismissing front promotes 4 -> front, and retained 1 enters the 3rd receding slot.
        current = queue.pop_front();
        assert_eq!(current.as_ref().unwrap().id, Some(Stamp(4, 10)));
        let after_dismiss: Vec<_> = queue.iter().take(MAX_STACK).map(|n| n.id).collect();
        assert_eq!(
            after_dismiss,
            vec![Some(Stamp(3, 10)), Some(Stamp(2, 10)), Some(Stamp(1, 10))]
        );
    }

    #[test]
    fn suspension_and_deferred_lifo_enqueue_preserve_stack_order() {
        let mut current = Some(app(1));
        let mut queue = VecDeque::new();
        assert!(!enqueue_lifo(&mut queue, current.as_ref(), app(1)));
        assert!(enqueue_lifo(&mut queue, current.as_ref(), app(2)));
        assert!(!enqueue_lifo(&mut queue, current.as_ref(), app(2)));
        assert!(enqueue_lifo(&mut queue, current.as_ref(), app(3)));
        // Deferred LIFO puts 3 ahead of 2 behind current (1).
        assert_eq!(queue.front().unwrap().id, Some(Stamp(3, 10)));
        assert!(!expired(&mut queue, current.as_ref()));

        pause(&mut queue, &mut current);
        pause(&mut queue, &mut current);
        assert!(current.is_none());
        let restored: Vec<_> = queue.drain(..).map(|n| n.id).collect();
        assert_eq!(
            restored,
            vec![Some(Stamp(1, 10)), Some(Stamp(3, 10)), Some(Stamp(2, 10))]
        );
    }

    #[test]
    fn completion_expiry_cannot_remove_a_visible_or_waiting_app() {
        let mut queue = VecDeque::from([Notice::timer(false), app(2)]);
        assert!(!expired(&mut queue, Some(&app(1))));
        assert_eq!(queue.len(), 1);
        assert!(expired(&mut queue, Some(&Notice::timer(true))));
        assert_eq!(queue.front().unwrap().id, Some(Stamp(2, 10)));
        let mut current = Some(Notice::timer(true));
        pause(&mut queue, &mut current);
        assert!(current.is_none());
        assert_eq!(queue.len(), 1);
    }

    #[test]
    fn full_queue_respects_capacity_and_evicts_oldest_on_overflow() {
        let mut queue = VecDeque::new();
        let mut current = Some(app(0));
        for id in 1..notifications::CAPACITY {
            assert!(push_front_active(&mut queue, &mut current, app(id as u32)));
        }
        assert_eq!(queue.len() + 1, notifications::CAPACITY);
        assert_eq!(
            current.as_ref().unwrap().id,
            Some(Stamp((notifications::CAPACITY - 1) as u32, 10))
        );
        // Pushing one more evicts the oldest back item (0) while preserving newest at front.
        assert!(push_front_active(&mut queue, &mut current, app(99)));
        assert_eq!(queue.len() + 1, notifications::CAPACITY);
        assert_eq!(current.as_ref().unwrap().id, Some(Stamp(99, 10)));
        assert!(queue.iter().all(|n| n.id != Some(Stamp(0, 10))));
        pause(&mut queue, &mut current);
        assert_eq!(queue.len(), notifications::CAPACITY);
        assert_eq!(queue.front().unwrap().id, Some(Stamp(99, 10)));
    }

    #[test]
    fn marquee_viewport_smoothstep_mask_and_stack_poses_stay_bounded() {
        let span = title_span(324., 94.); // long app name e.g. "Snipping Tool"
                                          // Marquee viewport starts with explicit blank clearance after the app label,
                                          // and resting text starts cleanly past the 14px left dissolve so it is 100% opaque.
        assert!(span.vp_x >= 44. + 96. + MARQUEE_APP_GAP - 0.01);
        assert!((span.title_x - span.vp_x - MARQUEE_LEFT_FADE).abs() < 0.01);
        assert!(span.vp_x + span.vp_w <= 324. - MARQUEE_RIGHT_PAD + 0.01);
        assert!(!needs_marquee(span.static_w - 4., span));
        assert!(!needs_marquee(span.static_w + 0.5, span));
        assert!(needs_marquee(span.static_w + 2., span));
        assert!(needs_marquee(420., span));

        // Smoothstep horizontal alpha mask feathers cleanly at both ends and stays 1.0 in the body.
        let w = span.vp_w.ceil();
        let lp = span.title_x - span.vp_x;
        assert_eq!(marquee_mask_alpha(0., w, lp, MARQUEE_RIGHT_FADE), 0.);
        assert_eq!(marquee_mask_alpha(w, w, lp, MARQUEE_RIGHT_FADE), 0.);
        assert_eq!(marquee_mask_alpha(lp, w, lp, MARQUEE_RIGHT_FADE), 1.);
        assert_eq!(marquee_mask_alpha(w * 0.5, w, lp, MARQUEE_RIGHT_FADE), 1.);
        assert_eq!(
            marquee_mask_alpha(w - MARQUEE_RIGHT_FADE, w, lp, MARQUEE_RIGHT_FADE),
            1.
        );
        let mut prev = 0.;
        for i in 1..=14 {
            let v = marquee_mask_alpha(i as f32, w, lp, MARQUEE_RIGHT_FADE);
            assert!((prev..=1.).contains(&v));
            prev = v;
        }
        let mut prev_r = 1.;
        for i in 1..=16 {
            let x = w - MARQUEE_RIGHT_FADE + i as f32;
            let v = marquee_mask_alpha(x, w, lp, MARQUEE_RIGHT_FADE);
            assert!((0.0..=prev_r).contains(&v));
            prev_r = v;
        }

        // Concept C airy floating cards narrow monotonically, fade through exact
        // 30% / 60% / 85% transparency (0.70 / 0.40 / 0.15 opacity), and keep
        // crisp >= 2.5 DIP transparent air gaps between every tier.
        let expected_op = [0.70f32, 0.40, 0.15];
        let mut prev_top = 0.0f32;
        for (idx, &(sx, sy, dy, op)) in STACK_POSES.iter().enumerate() {
            assert!((op - expected_op[idx]).abs() < 0.001);
            assert!((0.55..0.95).contains(&sx));
            assert!((0.75..=1.0).contains(&sy));
            let bottom = dy + STACK_CARD_H;
            let top = dy + STACK_CARD_H * (1. - sy);
            assert!(
                prev_top - bottom >= 2.5,
                "slot {idx} air gap too small: prev_top={prev_top}, bottom={bottom}"
            );
            prev_top = top;
        }
        for pair in STACK_POSES.windows(2) {
            assert!(pair[0].0 > pair[1].0);
            assert!(pair[0].2 > pair[1].2);
        }
        assert_eq!(stack_reach(0), 0.);
        assert!(stack_reach(3) >= 40. && stack_reach(3) <= 48.);
    }
}
