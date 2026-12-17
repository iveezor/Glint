//! A single retained frame for the whole hover session. Its border, matte
//! and shadow change dimensions independently of the native-DPI page art.
use super::*;

pub struct Plate {
    root: ContainerVisual,
    edge: SpriteVisual,
    body: SpriteVisual,
    outer: CompositionRoundedRectangleGeometry,
    inner: CompositionRoundedRectangleGeometry,
    last: Cell<Box2>,
}
impl Plate {
    pub fn new(scene: &Scene) -> Result<Self> {
        let comp = &scene.comp;
        let create = |color: u32, r: f32| -> Result<_> {
            let node = comp.CreateSpriteVisual()?;
            let shape = comp.CreateRoundedRectangleGeometry()?;
            shape.SetCornerRadius(v(r, r))?;
            node.SetClip(&comp.CreateGeometricClipWithGeometry(&shape)?)?;
            node.SetBrush(&comp.CreateColorBrushWithColor(dock_shape::color(color))?)?;
            Ok((node, shape))
        };
        let (edge, outer) = create(dock_shape::EDGE, PREVIEW_RADIUS)?;
        let (body, inner) = create(dock_shape::INK, PREVIEW_RADIUS - 1.)?;
        body.SetBrush(&nightfall::finish(comp, false)?)?;
        body.SetOffset(xyz(1., 1., 0.))?;
        edge.Children()?.InsertAtTop(&body)?;
        let shadow = comp.CreateDropShadow()?;
        shadow.SetBlurRadius(16.)?;
        shadow.SetOpacity(0.32)?;
        shadow.SetOffset(xyz(0., 3., 0.))?;
        shadow.SetSourcePolicy(CompositionDropShadowSourcePolicy::InheritFromVisualContent)?;
        edge.SetShadow(&shadow)?;
        scene.root.Children()?.InsertAtTop(&edge)?;
        Ok(Self {
            root: scene.root.clone(),
            edge,
            body,
            outer,
            inner,
            last: Cell::default(),
        })
    }
    pub fn frame(&self, a: Box2) -> Result<()> {
        let old = self.last.replace(a);
        if a.x != old.x || a.y != old.y {
            self.edge.SetOffset(xyz(a.x, a.y, 0.))?;
        }
        if a.w != old.w || a.h != old.h {
            let outer = v(a.w.max(0.), a.h.max(0.));
            let inner = v((a.w - 2.).max(0.), (a.h - 2.).max(0.));
            self.outer.SetSize(outer)?;
            self.edge.SetSize(outer)?;
            self.inner.SetSize(inner)?;
            self.body.SetSize(inner)?;
        }
        Ok(())
    }
    pub fn page(&self, scene: &Scene, target: Box2) -> Result<Layer> {
        let layer = scene.surface(target, 0., 1., Some(&self.body), false)?;
        layer.node.SetCenterPoint(xyz(0., 0., 0.))?;
        Ok(layer)
    }
    pub fn position(&self, layer: &Layer, art: Box2, opacity: f32) -> Result<()> {
        let a = self.last.get();
        let k = if layer.bounds.w > 0. {
            art.w / layer.bounds.w
        } else {
            1.
        };
        layer
            .node
            .SetOffset(xyz(art.x - a.x - 1., art.y - a.y - 1., 0.))?;
        layer.node.SetScale(xyz(k, k, 1.))?;
        layer.node.SetOpacity(opacity)
    }
    pub fn discard(&self, layer: &Layer) {
        let _ = self
            .body
            .Children()
            .and_then(|list| list.Remove(&layer.node));
    }
}
impl Drop for Plate {
    fn drop(&mut self) {
        let _ = self
            .root
            .Children()
            .and_then(|list| list.Remove(&self.edge));
    }
}
