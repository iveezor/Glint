//! Retain the drawn base, hover highlight and icon textures across launches.
//! Moving between cells submits transforms, with no panel paint or shell calls.
use crate::{model::*, paint::*, ui};
use windows::core::Result;

struct Tile {
    action: Action,
    image: Layer,
}
pub struct Grid {
    pub frame: Layer,
    pub hits: ui::Hits,
    pub page: i32,
    tiles: Vec<Tile>,
    light: Layer,
    controls: Rollover,
    focus: Option<usize>,
    pushed: bool,
    notice: Option<(Layer, String)>,
}
impl Grid {
    pub fn build(scene: &Scene, s: &State, bounds: Box2, all: bool) -> Result<Self> {
        let frame = scene.layer(bounds, 27.)?;
        scene.remove(&frame);
        let mut hits = vec![];
        scene.paint(&frame, |c| ui::home(c, s, &mut hits, all))?;
        let h = if all { 70. } else { 83. };
        let light = scene.texture(b(0., 0., 99., h), 0., 1., Some(&frame))?;
        scene.paint(&light, |c| {
            c.gradient(
                b(0.6, 0.6, 97.8, h - 1.2),
                15.,
                &[(0., 0x2cffffff), (1., 0x13ffffff)],
            );
            c.border(b(0.6, 0.6, 97.8, h - 1.2), 15., 0x29ffffff, 0.8);
            c.line(15., 0.8, 84., 0.8, 0x25ffffff, 0.75);
        })?;
        light.node.SetOpacity(0.)?;
        let size = if all { 36. } else { 42. };
        let mut tiles = vec![];
        let controls = Rollover::new(scene, &frame)?;
        for &(area, action) in &hits {
            if let Action::Run(Target::App(i)) = action {
                let x = (area.x + (area.w - size) * 0.5).round();
                let icon = scene.texture(
                    b(x, area.y + if all { 8. } else { 10. }, size, size),
                    0.,
                    1.5,
                    Some(&frame),
                )?;
                scene.paint(&icon, |c| ui::icon(c, &s.apps[i], b(0., 0., size, size)))?;
                tiles.push(Tile {
                    action,
                    image: icon,
                });
            }
        }
        Ok(Self {
            frame,
            hits,
            page: if all { s.page } else { -1 },
            tiles,
            controls,
            light,
            focus: None,
            pushed: false,
            notice: None,
        })
    }
    pub fn notice(&mut self, scene: &Scene, text: &str) -> Result<()> {
        if text.is_empty() {
            if let Some((layer, message)) = &mut self.notice {
                if !message.is_empty() {
                    message.clear();
                    layer.node.SetIsVisible(false)?;
                }
            }
            return Ok(());
        }
        if self.notice.is_none() {
            let bnd = self.frame.bounds;
            let layer = scene.texture(
                b(22., bnd.h - 65., bnd.w - 44., 46.),
                0.,
                1.,
                Some(&self.frame),
            )?;
            self.notice = Some((layer, String::new()));
        }
        if let Some((layer, message)) = &mut self.notice {
            if message != text {
                scene.paint(layer, |c| {
                    c.fill(b(0., 0., c.w, c.h), 12., 0xff463627);
                    c.mid(text, b(10., 0., c.w - 20., c.h), 14, WHITE);
                })?;
                layer.node.SetIsVisible(true)?;
                text.clone_into(message);
            }
        }
        Ok(())
    }
    pub fn refresh_icons(&self, scene: &Scene, s: &State, updated: &[usize]) -> Result<()> {
        for tile in &self.tiles {
            if let Action::Run(Target::App(i)) = tile.action {
                if updated.contains(&i) {
                    scene.paint(&tile.image, |c| {
                        ui::icon(c, &s.apps[i], b(0., 0., c.w, c.h))
                    })?;
                }
            }
        }
        Ok(())
    }
    pub fn highlight(&mut self, scene: &Scene, act: Action, down: bool) -> Result<()> {
        let next = self.tiles.iter().position(|tile| tile.action == act);
        let row = (next.is_none())
            .then(|| self.hits.iter().find(|(_, a)| *a == act).map(|h| h.0))
            .flatten();
        self.controls.set(scene, row)?;
        if self.focus == next && self.pushed == down {
            return Ok(());
        }
        if let Some(i) = self.focus {
            if self.focus != next {
                scene.tile(&self.tiles[i].image, 0.)?;
            }
        }
        if let Some(i) = next {
            let card = &self.tiles[i].image;
            let rect = self.hits.iter().find(|x| x.1 == act).unwrap().0;
            let previous = self.light.bounds;
            if self.focus.is_none()
                || (previous.x - rect.x).abs() > 120.
                || (previous.y - rect.y).abs() > 100.
            {
                self.light.bounds = rect;
                self.light.node.StopAnimation(windows::core::h!("Offset"))?;
                self.light.node.SetOffset(windows_numerics::Vector3 {
                    X: rect.x,
                    Y: rect.y,
                    Z: 0.,
                })?;
            } else {
                scene.glide(&mut self.light, rect.x, rect.y, 50)?;
            }
            scene.opacity(&self.light, if down { 0.62 } else { 1. }, 47)?;
            scene.tile(card, if down { -1. } else { 1. })?;
        } else {
            scene.opacity(&self.light, 0., 63)?;
        }
        self.focus = next;
        self.pushed = down;
        Ok(())
    }
}
