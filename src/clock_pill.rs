//! A fixed-size texture keeps the power readout still. One shared geometry
//! drives both the clipping mask and the solid outline throughout the wipe.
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
        let base = scene.pill(layout.full_date(), 17.5)?;
        let clock = scene.texture(b(0., 0., 122., 35.), 0., 1., Some(&base))?;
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
    pub fn arrange(&mut self, scene: &Scene, layout: Layout, duration: i64) -> Result<()> {
        let to = layout.full_date();
        scene.slide(&mut self.base, to.x, to.y, duration)?;
        let width = layout.date.w;
        let duration = if scene.motion { duration } else { 0 };
        if width == self.width && duration > 0 {
            return Ok(());
        }
        // The compact Orbit wing clips the weekday but retains the time.
        let hide = width < 144.;
        self.width = width;
        let label = xyz(if hide { -22. } else { 0. }, 0., 0.);
        let opacity = if hide { 0. } else { 1. };
        if let Some(skin) = &self.base.skin {
            skin.resize(&scene.comp, width, duration)?;
        }
        if duration == 0 {
            self.clock.node.StopAnimation(h!("Offset"))?;
            self.clock.node.StopAnimation(h!("Opacity"))?;
            self.clock.node.SetOffset(label)?;
            return self.clock.node.SetOpacity(opacity);
        }
        // Leave the first key implicit so an interrupted transition reverses
        // from its presentation value. Both properties share a timing curve.
        let easing = Scene::dock_curve(&scene.comp, duration)?;
        let slide = scene.comp.CreateVector3KeyFrameAnimation()?;
        slide.SetDuration(ms(duration))?;
        slide.InsertKeyFrameWithEasingFunction(1., label, &easing)?;
        self.clock.node.StartAnimation(h!("Offset"), &slide)?;
        let fade = scene.comp.CreateScalarKeyFrameAnimation()?;
        fade.SetDuration(ms(duration))?;
        let ease = if hide {
            scene
                .comp
                .CreateCubicBezierEasingFunction(v(0.18, 0.28), v(0.28, 1.))?
        } else {
            scene
                .comp
                .CreateCubicBezierEasingFunction(v(0.52, 0.), v(0.57, 1.))?
        };
        fade.InsertKeyFrameWithEasingFunction(1., opacity, &ease)?;
        self.clock.node.StartAnimation(h!("Opacity"), &fade)
    }
}
