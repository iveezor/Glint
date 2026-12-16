//! Keep letters and icons out of the moving edge of a pill. One small sheet
//! of premultiplied ink is shared by all pages. Its three soft edges keep a
//! constant thickness while the compositor moves and resizes the artwork.
use super::*;

const W: u32 = 76;
const H: u32 = 76;
const SIDE: f32 = 36.;
const TOP: f32 = 72.;

fn edge_tile() -> Picture {
    let mut data = Vec::with_capacity((W * H * 4) as usize);
    let ink = dock_shape::color(dock_shape::INK);
    for y in 0..H {
        for x in 0..W {
            let side = x.min(W - x - 1) as f32 / SIDE;
            let t = ((side.min(y as f32 / TOP) - 0.11) / 0.87).clamp(0., 1.);
            let alpha = 1. - t * t * (3. - 2. * t);
            data.extend([ink.B, ink.G, ink.R, 255].map(|c| (c as f32 * alpha).round() as u8));
        }
    }
    Picture { w: W, h: H, data }
}
pub(super) fn brush(scene: &Scene) -> Result<CompositionNineGridBrush> {
    let a = b(0., 0., W as f32, H as f32);
    let tile = scene.texture(a, 0., 1. / scene.scale, None)?;
    scene.remove(&tile);
    let pixels = edge_tile();
    scene.paint(&tile, |c| c.image(&pixels, a))?;
    let image = scene.comp.CreateSurfaceBrushWithSurface(&tile.surface)?;
    // Nine-grid uses the source's alignment as well as its insets. Uniform
    // stretching would center a square tile halfway down a tall sheet.
    image.SetStretch(CompositionStretch::Fill)?;
    image.SetHorizontalAlignmentRatio(0.)?;
    image.SetVerticalAlignmentRatio(0.)?;
    let edge = scene.comp.CreateNineGridBrush()?;
    edge.SetSource(&image)?;
    edge.SetInsetsWithValues(SIDE, TOP, SIDE, 0.)?;
    edge.SetIsCenterHollow(true)?;
    Ok(edge)
}
impl Scene {
    pub(super) fn add_edges(&self, l: &mut Layer) -> Result<()> {
        if let Some(brush) = &self.edges {
            let node = self.comp.CreateSpriteVisual()?;
            node.SetBrush(brush)?;
            node.SetOpacity(0.)?;
            node.SetSize(v(l.bounds.w, l.bounds.h))?;
            l.node.Children()?.InsertAtTop(&node)?;
            l.edge = Some(node);
        }
        Ok(())
    }
    pub(super) fn move_edges(
        &self,
        l: &Layer,
        compact: Box2,
        duration: i64,
        open: bool,
        ease: &CubicBezierEasingFunction,
    ) -> Result<()> {
        let Some(edge) = &l.edge else { return Ok(()) };
        let full = l.bounds;
        // The shared geometric clip still owns the outline and hit target.
        // Leave the bottom alone, so the dock baseline remains continuous.
        let size = self.comp.CreateVector2KeyFrameAnimation()?;
        let offset = self.comp.CreateVector3KeyFrameAnimation()?;
        let alpha = self.comp.CreateScalarKeyFrameAnimation()?;
        for a in [
            size.cast::<KeyFrameAnimation>()?,
            offset.cast()?,
            alpha.cast()?,
        ] {
            a.SetDuration(ms(duration))?;
        }
        let extent = v(compact.w, compact.h);
        let delta = xyz(compact.x - full.x, compact.y - full.y, 0.);
        let end = v(full.w, full.h);
        if open {
            size.InsertKeyFrame(0., extent)?;
            offset.InsertKeyFrame(0., delta)?;
            alpha.InsertKeyFrame(0., 1.)?;
            alpha.InsertKeyFrame(0.48, 1.)?;
            alpha.InsertKeyFrame(0.77, 0.)?;
        } else {
            // Let a fast reversal take over from the current position.
            alpha.InsertKeyFrame(0.20, 1.)?;
            alpha.InsertKeyFrame(0.68, 1.)?;
        }
        alpha.InsertKeyFrame(1., 0.)?;
        size.InsertKeyFrameWithEasingFunction(1., if open { end } else { extent }, ease)?;
        offset.InsertKeyFrameWithEasingFunction(
            1.,
            if open { xyz(0., 0., 0.) } else { delta },
            ease,
        )?;
        edge.StartAnimation(h!("Offset"), &offset)?;
        edge.StartAnimation(h!("Size"), &size)?;
        edge.StartAnimation(h!("Opacity"), &alpha)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn soft_top_and_sides_leave_the_baseline_clear() {
        let tile = edge_tile();
        let a = |x: u32, y: u32| tile.data[((y * W + x) * 4 + 3) as usize];
        for y in 0..H {
            assert_eq!(a(0, y), 255);
            for x in 0..W / 2 {
                assert_eq!(a(x, y), a(W - x - 1, y));
                assert!(a(x, y) >= a(x + 1, y));
                if y > 0 {
                    assert!(a(x, y) <= a(x, y - 1));
                }
            }
        }
        assert_eq!(a(W / 2, 0), 255);
        assert_eq!(a(W / 2, H - 1), 0);
        assert!(tile
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[..3].iter().all(|&c| c <= p[3])));
    }
}
