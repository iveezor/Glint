//! Today keeps a tiny editable surface above its static dashboard. The text
//! and the hit map share one DirectWrite layout, even when the draft scrolls.
use super::*;
use crate::typing::Field;
const PAD: f32 = 13.;
pub fn field_rect() -> Box2 {
    b(30., 635., 356., 34.)
}
pub struct TaskEntry {
    layer: Layer,
    caret: SpriteVisual,
    format: IDWriteTextFormat,
    layout: Option<IDWriteTextLayout>,
    metrics: DWRITE_TEXT_METRICS,
    utf16_len: usize,
    highlight: Vec<DWRITE_HIT_TEST_METRICS>,
    offset: f32,
    drawn: Option<(Field, bool)>,
}
impl TaskEntry {
    pub fn new(scene: &Scene, parent: &Layer) -> Result<Self> {
        let layer = scene.texture(field_rect(), 0., 1., Some(parent))?;
        let caret = scene.comp.CreateSpriteVisual()?;
        caret.SetSize(v(1.5, 17.))?;
        caret.SetBrush(
            &scene
                .comp
                .CreateColorBrushWithColor(dock_shape::color(BLUE))?,
        )?;
        layer.content.Children()?.InsertAtTop(&caret)?;
        let format = unsafe {
            let f = scene.text.CreateTextFormat(
                w!("Segoe UI Variable Text"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                14.,
                w!("en-US"),
            )?;
            f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            f
        };
        Ok(Self {
            layer,
            format,
            caret,
            layout: None,
            metrics: DWRITE_TEXT_METRICS::default(),
            utf16_len: 0,
            highlight: Vec::new(),
            offset: 0.,
            drawn: None,
        })
    }
    pub fn set_visible(&self, visible: bool) -> Result<()> {
        self.layer.node.SetIsVisible(visible)
    }
    pub fn at(&self, local_x: f32) -> u32 {
        let Some(layout) = &self.layout else { return 0 };
        let mut where_ = DWRITE_HIT_TEST_METRICS::default();
        let (mut after, mut inside) = (BOOL::default(), BOOL::default());
        unsafe {
            if layout
                .HitTestPoint(
                    local_x - field_rect().x - PAD + self.offset,
                    17.,
                    &mut after,
                    &mut inside,
                    &mut where_,
                )
                .is_err()
            {
                return u32::MAX;
            }
        }
        where_.textPosition + if after.as_bool() { where_.length } else { 0 }
    }
    pub fn render(&mut self, scene: &Scene, value: &Field) -> Result<()> {
        if self
            .drawn
            .as_ref()
            .is_some_and(|(f, motion)| f == value && *motion == scene.motion)
        {
            return Ok(());
        }
        let rect = field_rect();
        let width = rect.w - 2. * PAD;
        let mut x = 0.;
        let (start, len) = value.selection();
        self.highlight.clear();
        if value.text.is_empty() {
            self.layout = None;
            self.metrics = DWRITE_TEXT_METRICS::default();
            self.utf16_len = 0;
            self.offset = 0.;
        } else {
            let text_changed = self
                .drawn
                .as_ref()
                .is_none_or(|(prev, _)| prev.text != value.text)
                || self.layout.is_none();
            unsafe {
                if text_changed {
                    let txt: Vec<u16> = value.text.encode_utf16().collect();
                    let l = scene
                        .text
                        .CreateTextLayout(&txt, &self.format, 8192., rect.h)?;
                    l.GetMetrics(&mut self.metrics)?;
                    self.utf16_len = txt.len();
                    self.layout = Some(l);
                }
                if let Some(l) = &self.layout {
                    l.HitTestTextPosition(
                        value.caret(),
                        false,
                        &mut x,
                        &mut 0.,
                        &mut DWRITE_HIT_TEST_METRICS::default(),
                    )?;
                    if value.focused && len != 0 {
                        self.highlight
                            .resize(self.utf16_len + 1, DWRITE_HIT_TEST_METRICS::default());
                        let mut count = 0;
                        l.HitTestTextRange(
                            start,
                            len,
                            0.,
                            0.,
                            Some(&mut self.highlight),
                            &mut count,
                        )?;
                        self.highlight.truncate(count as usize);
                    }
                    self.offset = if value.focused {
                        self.offset.max(x - width).min(x).clamp(
                            0.,
                            (self.metrics.widthIncludingTrailingWhitespace - width).max(0.),
                        )
                    } else {
                        0.
                    };
                }
            }
        }
        let layout = self.layout.as_ref();
        let highlight = &self.highlight;
        let offset = self.offset;
        scene.paint(&self.layer, |c| {
            let r = b(0., 0., rect.w, rect.h);
            c.fill(r, 10., 0x10ffffff);
            if value.focused {
                c.border(inset(r, 0.65), 9.4, 0x9973bdff, 1.2);
            }
            let body = b(PAD, 0., width, rect.h);
            if let Some(l) = layout {
                let left = PAD - offset;
                unsafe {
                    c.rt.PushAxisAlignedClip(&body.rect(), D2D1_ANTIALIAS_MODE_ALIASED);
                    for range in highlight {
                        c.fill(
                            b(left + range.left, range.top, range.width, range.height),
                            1.,
                            0x6657a5ff,
                        );
                    }
                    c.rt.DrawTextLayout(
                        v(left, 0.),
                        l,
                        c.brush(WHITE),
                        D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                    );
                    c.rt.PopAxisAlignedClip();
                }
            } else {
                c.text(
                    "Add to today, then press Enter",
                    b(
                        PAD + if value.focused { 3. } else { 0. },
                        0.,
                        width - 3.,
                        rect.h,
                    ),
                    14,
                    DIM,
                );
            }
        })?;
        let visible = value.focused && len == 0;
        self.caret.SetIsVisible(visible)?;
        self.caret.StopAnimation(h!("Opacity"))?;
        if visible {
            self.caret.SetOffset(xyz(PAD + x - self.offset, 8.5, 0.))?;
            self.caret.SetOpacity(1.)?;
            if scene.motion {
                let blink = scene.comp.CreateScalarKeyFrameAnimation()?;
                blink.SetDuration(ms(1080))?;
                for (t, k) in [(0., 1.), (0.48, 1.), (0.57, 0.), (0.91, 0.), (1., 1.)] {
                    blink.InsertKeyFrame(t, k)?;
                }
                blink.SetIterationBehavior(AnimationIterationBehavior::Forever)?;
                self.caret.StartAnimation(h!("Opacity"), &blink)?;
            }
        }
        self.drawn = Some((value.clone(), scene.motion));
        Ok(())
    }
}
