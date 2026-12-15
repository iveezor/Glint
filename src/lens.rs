//! One lens shared between all cards. Distort the reflection and the two
//! glints at the rim, keeping text, icons and click targets pixel-aligned.
use super::*;

const CX: f32 = 80.;
const CY: f32 = 54.;

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}
fn light_map(rim: bool) -> Picture {
    let (w, h) = (4. * CX, if rim { 24. } else { 4. * CY });
    let mut pic = Picture {
        w: w as u32,
        h: h as u32,
        data: Vec::with_capacity((4. * w * h) as usize),
    };
    for y in 0..pic.h {
        for x in 0..pic.w {
            let u = (x as f32 + 0.5) / (w * 0.5) - 1.;
            let v = (y as f32 + 0.5) / (h * 0.5) - 1.;
            if rim {
                // A soft second reflection bows toward the pointer. The same
                // two-times texture is mirrored for the lower edge.
                let power = smooth(1. - u.abs()).powi(2);
                let depth = (y as f32 + 0.5) / 2.;
                let curve = 0.65 + 3.2 * power;
                let sharp = smooth(1. - (depth - curve).abs() / 1.15);
                let soft = smooth(1. - (depth - curve).abs() / 6.);
                let a = power * (54. * sharp + 24. * soft);
                pic.data
                    .extend_from_slice(&[a as u8, (a * 0.90) as u8, (a * 0.74) as u8, a as u8]);
            } else {
                let d = (u * u + v * v).sqrt();
                let f = smooth(1. - d);
                // Blue-violet caustic with a soft, brighter upper shoulder.
                let shine =
                    smooth(1. - ((u + 0.05).powi(2) * 3.5 + (v + 0.20).powi(2) * 9.).sqrt());
                let a = 51. * f + 20. * shine;
                let tint = (0.5 + u * 0.65 + v * 0.55).clamp(0., 1.);
                let g = a * (0.90 - 0.26 * tint) + 4. * shine;
                let r = a * (0.47 + 0.31 * tint) + 13. * shine;
                pic.data
                    .extend_from_slice(&[a as u8, g as u8, r as u8, a as u8]);
            }
        }
    }
    pic
}
fn map(scene: &Scene, rim: bool) -> Result<CompositionSurfaceBrush> {
    let picture = light_map(rim);
    let temp = scene.texture(
        b(0., 0., picture.w as f32, picture.h as f32),
        0.,
        1. / scene.scale,
        None,
    )?;
    scene.remove(&temp);
    scene.paint(&temp, |c| c.image(&picture, b(0., 0., c.w, c.h)))?;
    let brush = scene.comp.CreateSurfaceBrushWithSurface(&temp.surface)?;
    brush.SetStretch(CompositionStretch::Fill)?;
    Ok(brush)
}

pub struct Lens {
    holder: SpriteVisual,
    clip: CompositionRoundedRectangleGeometry,
    spot: SpriteVisual,

    lower: SpriteVisual,
    outline: ShapeVisual,
    edge: CompositionRoundedRectangleGeometry,
    parent: Option<SpriteVisual>,
    card: Option<Box2>,
    last: (f32, f32),
}
impl Lens {
    pub fn new(scene: &Scene) -> Result<Self> {
        let comp = &scene.comp;
        let holder = comp.CreateSpriteVisual()?;
        let clip = comp.CreateRoundedRectangleGeometry()?;
        holder.SetClip(&comp.CreateGeometricClipWithGeometry(&clip)?)?;
        holder.SetOpacity(0.)?;
        let spot = comp.CreateSpriteVisual()?;
        spot.SetSize(v(2. * CX, 2. * CY))?;
        spot.SetBrush(&map(scene, false)?)?;
        spot.SetCenterPoint(xyz(CX, CY, 0.))?;
        holder.Children()?.InsertAtTop(&spot)?;
        let lower = comp.CreateSpriteVisual()?;
        let upper = comp.CreateSpriteVisual()?;
        let reflection = map(scene, true)?;
        let track = comp.CreateExpressionAnimationWithExpression(h!("tracker.Offset.X"))?;
        track.SetReferenceParameter(h!("tracker"), &spot)?;
        for strip in [&upper, &lower] {
            strip.SetSize(v(2. * CX, 12.))?;
            strip.SetBrush(&reflection)?;
            strip.StartAnimation(h!("Offset.X"), &track)?;
            holder.Children()?.InsertAtTop(strip)?;
        }
        lower.SetScale(xyz(1., -1., 1.))?;
        lower.SetOpacity(0.62)?;
        let height = comp.CreateExpressionAnimationWithExpression(h!("frame.Size.Y"))?;
        height.SetReferenceParameter(h!("frame"), &holder)?;
        lower.StartAnimation(h!("Offset.Y"), &height)?;

        // The stroke lives on the card perimeter. Only its reflection travels.
        let rim = comp.CreateRadialGradientBrush()?;
        rim.SetMappingMode(CompositionMappingMode::Absolute)?;
        rim.SetEllipseRadius(v(99., 79.))?;
        for (t, r, g, b, a) in [
            (0., 239, 251, 255, 228),
            (0.31, 181, 223, 255, 159),
            (0.68, 164, 155, 255, 54),
            (1., 154, 151, 255, 0),
        ] {
            let col = windows::UI::Color {
                R: r,
                G: g,
                B: b,
                A: a,
            };
            rim.ColorStops()?
                .Append(&comp.CreateColorGradientStopWithOffsetAndColor(t, col)?)?;
        }
        let center =
            comp.CreateExpressionAnimationWithExpression(h!("tracker.Offset.XY + middle"))?;
        center.SetVector2Parameter(h!("middle"), v(CX, CY))?;
        center.SetReferenceParameter(h!("tracker"), &spot)?;
        rim.StartAnimation(h!("EllipseCenter"), &center)?;
        let edge = comp.CreateRoundedRectangleGeometry()?;
        edge.SetOffset(v(0.55, 0.55))?;
        let stroke = comp.CreateSpriteShapeWithGeometry(&edge)?;
        stroke.SetStrokeBrush(&rim)?;
        stroke.SetStrokeThickness(1.1)?;
        let outline = comp.CreateShapeVisual()?;
        outline.Shapes()?.Append(&stroke)?;
        holder.Children()?.InsertAtTop(&outline)?;
        Ok(Self {
            holder,
            clip,
            spot,
            lower,
            outline,
            edge,
            parent: None,
            card: None,
            last: (0., 0.),
        })
    }

    pub fn leave(&mut self, scene: &Scene) -> Result<()> {
        if self.card.take().is_some() {
            scene.alpha(&self.holder, 0., 62)?;
        }
        Ok(())
    }
    pub fn detach(&mut self) {
        self.card = None;
        if let Some(parent) = self.parent.take() {
            let _ = parent.Children().and_then(|kids| kids.Remove(&self.holder));
            let _ = self.holder.StopAnimation(h!("Opacity"));
            let _ = self.holder.SetOpacity(0.);
        }
    }
    pub fn track(
        &mut self,
        scene: &Scene,
        l: &Layer,
        rect: Box2,
        radius: f32,
        pointer: (f32, f32),
        menu: bool,
    ) -> Result<()> {
        let (x, y) = (
            pointer.0 - l.bounds.x - rect.x,
            pointer.1 - l.bounds.y - rect.y,
        );
        let reparent = self.parent.as_ref() != Some(&l.content);
        let change = reparent || self.card != Some(rect);
        if !change && self.last == (x, y) {
            return Ok(());
        }
        let dest = xyz(x - CX, y - CY, 0.);
        // Updating one property feeds both the perimeter and the curved
        // reflections on the next compositor frame, even during a fast sweep.
        self.spot.SetOffset(dest)?;
        if change {
            let entering = reparent || self.card.is_none();
            if reparent {
                self.detach();
                l.content.Children()?.InsertAtBottom(&self.holder)?;
                self.parent = Some(l.content.clone());
                // Preserve the fine warp while reducing the broad pool of light.
                self.spot.SetOpacity(if menu { 0.38 } else { 0.61 })?;
                self.outline.SetOpacity(if menu { 0.54 } else { 0.77 })?;
            }
            if self.card.is_none_or(|a| a.w != rect.w || a.h != rect.h) {
                let r = radius.min(rect.h / 2.).min(rect.w / 2.);
                self.holder.SetSize(v(rect.w, rect.h))?;
                self.clip.SetSize(v(rect.w, rect.h))?;
                self.clip.SetCornerRadius(v(r, r))?;
                self.outline.SetSize(v(rect.w, rect.h))?;
                self.edge.SetSize(v(rect.w - 1.1, rect.h - 1.1))?;
                self.edge.SetCornerRadius(v(r - 0.55, r - 0.55))?;
                self.spot.StopAnimation(h!("Scale"))?;
                let flat = (rect.h / 57.).clamp(0.68, 1.);
                self.lower
                    .SetOpacity(if rect.h > 48. { 0.60 } else { 0.44 })?;
                if scene.motion && entering {
                    scene.motion_on(
                        &self.spot,
                        "Scale",
                        Some(xyz(1.17, flat * 1.15, 1.)),
                        xyz(1., flat, 1.),
                        85,
                        false,
                    )?;
                } else {
                    self.spot.SetScale(xyz(1., flat, 1.))?;
                }
            }
            self.holder.SetOffset(xyz(rect.x, rect.y, 0.))?;
            if entering {
                self.holder.StopAnimation(h!("Opacity"))?;
                self.holder.SetOpacity(if menu { 0.80 } else { 1. })?;
            }
            self.card = Some(rect);
        }
        self.last = (x, y);
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn maps_are_premultiplied_and_fade_before_the_boundary() {
        for rim in [true, false] {
            let image = light_map(rim);
            for (i, p) in image.data.as_chunks::<4>().0.iter().enumerate() {
                assert!(p[..3].iter().all(|&v| v <= p[3]));
                if i % image.w as usize == 0 || (!rim && i < image.w as usize) {
                    assert_eq!(p[3], 0);
                }
            }
            assert!(image.data.as_chunks::<4>().0.iter().any(|px| px[3] > 48));
        }
    }
}
