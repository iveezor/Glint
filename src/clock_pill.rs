//! A fixed-size texture keeps the power readout still. One shared geometry
//! drives both the clipping mask and the silver outline throughout the wipe.
use super::*;
use crate::{
    model::{Layout, State},
    ui,
};
pub struct ClockPill {
    pub base: Layer,
    clock: Layer,
    width: f32,
}
impl ClockPill {
    pub fn new(scene: &Scene, layout: Layout) -> Result<Self> {
        let base = scene.pill(layout.full_date(), 17.5, false)?;
        let clock = scene.texture(b(0., 0., 122., 35.), 0., 1., Some(&base))?;
        if let Some(mask) = &base.mask {
            let rim = scene.comp.CreateShapeVisual()?;
            rim.SetSize(v(204., 35.))?;
            let edge = scene.comp.CreateSpriteShapeWithGeometry(mask)?;
            edge.SetStrokeThickness(1.7)?;
            edge.SetStrokeBrush(&scene.comp.CreateColorBrushWithColor(windows::UI::Color {
                A: 72,
                R: 232,
                G: 244,
                B: 255,
            })?)?;
            rim.Shapes()?.Append(&edge)?;
            base.content.Children()?.InsertAtTop(&rim)?;
        }
        Ok(Self {
            base,
            clock,
            width: 204.,
        })
    }
    pub fn paint(&self, scene: &Scene, s: &State) -> Result<()> {
        scene.paint(&self.base, |c| ui::date(c, s))?;
        scene.paint(&self.clock, |c| ui::clock_face(c, s))
    }
    pub fn arrange(&mut self, scene: &Scene, layout: Layout) -> Result<()> {
        let to = layout.full_date();
        scene.slide(&mut self.base, to.x, to.y)?;
        let width = layout.date.w;
        if width == self.width {
            return Ok(());
        }
        let hide = width < to.w;
        self.width = width;
        let left = to.w - width;
        let mask = self.base.mask.as_ref();
        let offset = v(left, 0.);
        let size = v(width, to.h);
        let label = xyz(if hide { -22. } else { 0. }, 0., 0.);
        let opacity = if hide { 0. } else { 1. };
        let duration = if !scene.motion {
            0
        } else if hide {
            198
        } else {
            231
        };
        if let Some(skin) = &self.base.skin {
            skin.resize(&scene.comp, width, duration)?;
        }
        if !scene.motion {
            if let Some(mask) = mask {
                mask.StopAnimation(h!("Offset"))?;
                mask.StopAnimation(h!("Size"))?;
                mask.SetOffset(offset)?;
                mask.SetSize(size)?;
            }
            self.clock.node.StopAnimation(h!("Offset"))?;
            self.clock.node.StopAnimation(h!("Opacity"))?;
            self.clock.node.SetOffset(label)?;
            return self.clock.node.SetOpacity(opacity);
        }
        // Leave the first key implicit so an interrupted transition reverses
        // from its presentation value. Both properties share a timing curve.
        let easing = scene
            .comp
            .CreateCubicBezierEasingFunction(v(0.30, 0.06), v(0.22, 1.))?;
        if let Some(mask) = mask {
            for (key, end) in [(h!("Offset"), offset), (h!("Size"), size)] {
                let anim = scene.comp.CreateVector2KeyFrameAnimation()?;
                anim.SetDuration(ms(duration))?;
                anim.InsertKeyFrameWithEasingFunction(1., end, &easing)?;
                mask.StartAnimation(key, &anim)?;
            }
        }
        let slide = scene.comp.CreateVector3KeyFrameAnimation()?;
        slide.SetDuration(ms(duration))?;
        slide.InsertKeyFrameWithEasingFunction(1., label, &easing)?;
        self.clock.node.StartAnimation(h!("Offset"), &slide)?;
        let fade = scene.comp.CreateScalarKeyFrameAnimation()?;
        fade.SetDuration(ms(if hide { 169 } else { 187 }))?;
        let ease = if hide {
            scene
                .comp
                .CreateCubicBezierEasingFunction(v(0.65, 0.), v(0.84, 0.05))?
        } else {
            scene
                .comp
                .CreateCubicBezierEasingFunction(v(0.20, 0.44), v(0.42, 1.))?
        };
        fade.InsertKeyFrameWithEasingFunction(1., opacity, &ease)?;
        self.clock.node.StartAnimation(h!("Opacity"), &fade)
    }
}
