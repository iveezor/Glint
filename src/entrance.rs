//! Setup handoff. The live controls ride two clipped tracks beneath the
//! center pill. Only three offsets animate, even with many rows of apps.
use super::*;
use crate::model::Layout;

pub const LEAD: f32 = 12.;
pub const SLIDE_MS: u32 = 580;

#[derive(Clone, Copy)]
struct Travel {
    left_clip: f32,
    right_clip: f32,
    start: f32,
}

fn travel(l: Layout, width: f32) -> [Travel; 2] {
    // The cuts sit behind the solid part of each rounded cap. Leave room for
    // shadows too. A tall app grid needs a cut at the rim above the pill.
    let left = l.media.x + l.media.h * 0.5;
    let right = l.media.x + l.media.w
        - if l.apps.h > l.media.h {
            0.
        } else {
            l.media.h * 0.5
        };
    [
        Travel {
            left_clip: 0.,
            right_clip: width - left,
            start: left + 12. - l.date.x,
        },
        Travel {
            left_clip: right,
            right_clip: 0.,
            start: right - 12. - (l.desk.x + l.desk.w),
        },
    ]
}

struct Wing {
    root: VisualCollection,
    mask: ContainerVisual,
    track: ContainerVisual,
    items: Vec<SpriteVisual>,
}
impl Wing {
    fn new<'a>(
        scene: &Scene,
        center: &Layer,
        size: Vector2,
        path: Travel,
        layers: impl Iterator<Item = &'a Layer>,
    ) -> Result<Self> {
        let comp = &scene.comp;
        let mask = comp.CreateContainerVisual()?;
        mask.SetSize(size)?;
        mask.SetClip(&comp.CreateInsetClipWithInsets(path.left_clip, 0., path.right_clip, 0.)?)?;
        let track = comp.CreateContainerVisual()?;
        track.SetOffset(xyz(path.start, 0., 0.))?;
        mask.Children()?.InsertAtTop(&track)?;
        let root = scene.root.Children()?;
        root.InsertBelow(&mask, &center.node)?;
        let mut wing = Self {
            root,
            mask,
            track,
            items: Vec::new(),
        };
        let children = wing.track.Children()?;
        for layer in layers {
            wing.root.Remove(&layer.node)?;
            wing.items.push(layer.node.clone());
            children.InsertAtTop(&layer.node)?;
        }
        Ok(wing)
    }
}
impl Drop for Wing {
    fn drop(&mut self) {
        // Restore the real visuals even on early input, reflow or a failed
        // composition call. Restore the strip below its icons in one commit.
        if let Ok(kids) = self.track.Children() {
            let _ = kids.RemoveAll();
        }
        for item in self.items.iter().rev() {
            let _ = self.root.InsertAtBottom(item);
        }
        let _ = self.root.Remove(&self.mask);
    }
}

pub struct Entrance {
    root: ContainerVisual,
    wings: [Wing; 2],
    _sky: Option<Arrival>,
}
impl Entrance {
    #[cfg(test)]
    pub fn has_sky(&self) -> bool {
        self._sky.is_some()
    }
    pub fn start(view: &crate::View, sky: Option<Arrival>) -> Result<Self> {
        let scene = &view.scene;
        let comp = &scene.comp;
        let width = view.screen.width();
        let [left, right] = travel(view.layout, width);
        let size = v(width, view.layout.media.y + view.layout.media.h + 16.);
        let wings = [
            Wing::new(
                scene,
                &view.media,
                size,
                left,
                [&view.date.base, &view.status].into_iter(),
            )?,
            Wing::new(
                scene,
                &view.media,
                size,
                right,
                [&view.apps, &view.cpu, &view.desk]
                    .into_iter()
                    .chain(&view.icons),
            )?,
        ];
        let entrance = Self {
            root: scene.root.clone(),
            wings,
            _sky: sky,
        };
        let rest = xyz(0., 0., 0.);
        // Same easing and time origin on both sides. The leading pills reach
        // the edges together regardless of the number of pinned apps.
        let ease = comp.CreateCubicBezierEasingFunction(v(0.20, 0.29), v(0.24, 1.))?;
        let slide = comp.CreateVector3KeyFrameAnimation()?;
        slide.SetDuration(ms(SLIDE_MS.into()))?;
        slide.InsertKeyFrameWithEasingFunction(1., rest, &ease)?;
        for wing in &entrance.wings {
            wing.track.StartAnimation(h!("Offset"), &slide)?;
        }
        // Match the canvas's last downward velocity (8 / (0.86 * 0.88)).
        // The root's offset is measured in device pixels before its DPI scale.
        let down = comp.CreateVector3KeyFrameAnimation()?;
        down.SetDuration(ms(225))?;
        down.InsertKeyFrame(0., xyz(0., -LEAD * scene.scale, 0.))?;
        let ease = comp.CreateCubicBezierEasingFunction(v(0.24, 0.57), v(0.32, 1.))?;
        down.InsertKeyFrameWithEasingFunction(1., rest, &ease)?;
        entrance.root.StartAnimation(h!("Offset"), &down)?;
        Ok(entrance)
    }
}
impl Drop for Entrance {
    fn drop(&mut self) {
        let _ = self.root.StopAnimation(h!("Offset"));
        let _ = self.root.SetOffset(xyz(0., 0., 0.));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Mode;
    #[test]
    fn sides_start_behind_the_caps_and_finish_clear_of_the_masks() {
        for width in [1420., 1440., 1536.5, 1920., 3440.] {
            for count in [0, 3, 11, 19, 42, 85] {
                let l = Layout::new(width, 807., Mode::Bar).with_pins(count);
                let [left, right] = travel(l, width);
                let a = width - left.right_clip;
                let b = right.left_clip;
                assert!(a > l.media.x && a < b && b <= l.media.x + l.media.w);
                assert!(l.date.x + left.start >= a + 11.9);
                assert!(l.desk.x + l.desk.w + right.start <= b - 11.9);
                assert!(l.status.x + l.status.w < a && l.apps.x > b);
                assert!(left.start > 0. && right.start < 0.);
                if l.apps.h > l.media.h {
                    assert_eq!(b, l.media.x + l.media.w);
                }
            }
        }
    }
}
