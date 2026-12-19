//! Optional desktop cards. Each owns a small nonactivating window while
//! sharing the dock's compositor, graphics device and DirectWrite factory.
use super::*;
use crate::screens::Monitor;
use std::{collections::BTreeMap, sync::mpsc};

mod desktop;
mod placement;
mod window;
use placement::{fit, scale, Anchor};

pub const ACTIVATE: u32 = WM_APP + 100;
pub const REMOVE: u32 = WM_APP + 101;
pub const REFLOW: u32 = WM_APP + 102;
pub const PREVIEW: u32 = WM_APP + 104;
const FILE: &str = "widget-positions.json";

pub fn local(l: LPARAM) -> (f32, f32) {
    (
        (l.0 as u16) as f32 / 65535.,
        ((l.0 >> 16) as u16) as f32 / 65535.,
    )
}

struct Card {
    hwnd: HWND,
    scene: Scene,
    layer: Layer,
    bounds: RECT,
    zoom: f32,
}
impl Card {
    fn create(
        scene: &Scene,
        s: &State,
        id: usize,
        bounds: RECT,
        dpi: f32,
        zoom: f32,
    ) -> Result<Self> {
        let (w, h) = widget_art::size(id);
        let scale = dpi * zoom;
        let hwnd = unsafe { window::create(bounds, scale)? };
        let result = (|| {
            let scene = unsafe { scene.widget_scene(hwnd, scale)? };
            let layer = scene.layer(b(0., 0., w, h), 0.)?;
            layer
                .node
                .SetCenterPoint(windows_numerics::Vector3::default())?;
            scene.paint(&layer, |c| widget_art::draw(c, s, id))?;
            let grip = scene.texture(b(w - 27., h - 27., 19., 19.), 0., 1., Some(&layer))?;
            scene.paint(&grip, |c| {
                c.line(3., 15., 15., 3., 0xcef2f8ff, 1.55);
                c.line(9., 15., 15., 9., 0xcef2f8ff, 1.55);
            })?;
            grip.node.SetOpacity(0.)?;
            let card = Self {
                hwnd,
                scene,
                layer,
                bounds,
                zoom,
            };
            window::bind(&card, &grip, zoom);
            Ok(card)
        })();
        if result.is_err() {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
        result
    }
    fn place(&mut self, r: RECT) {
        if window::held(self.hwnd) {
            return;
        }
        unsafe {
            let mut actual = RECT::default();
            if GetWindowRect(self.hwnd, &mut actual).is_ok() && actual != r {
                window::apply(
                    self.hwnd,
                    placement::Pose {
                        rect: r,
                        dpi: self.scene.scale / self.zoom,
                        zoom: self.zoom,
                    },
                    true,
                );
            }
        }
        if self.bounds != r {
            window::orient(self.hwnd, r);
        }
        self.bounds = r;
    }
}
impl Drop for Card {
    fn drop(&mut self) {
        let _ = self.scene.detach();
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
        window::unbind(self.hwnd);
    }
}

#[derive(Default)]
pub struct Host {
    stack: window::Stack,
    cards: BTreeMap<usize, Card>,
    anchors: BTreeMap<usize, Anchor>,
    loaded: bool,
    hidden: bool,
    desktop: desktop::Snapshot,
    pending: Option<mpsc::Receiver<desktop::Snapshot>>,
}

impl Host {
    pub fn visible(&self) -> u32 {
        self.cards.keys().fold(0, |mask, &i| mask | (1 << i))
    }
    pub fn rects(&self) -> Vec<RECT> {
        if self.hidden {
            return vec![];
        }
        self.cards
            .values()
            .filter_map(|card| unsafe {
                let mut r = RECT::default();
                (IsWindowVisible(card.hwnd).as_bool() && GetWindowRect(card.hwnd, &mut r).is_ok())
                    .then_some(r)
            })
            .collect()
    }
    pub fn editing(&self) -> bool {
        window::editing()
    }
    pub fn occupied(&mut self, rects: Vec<RECT>) {
        self.desktop.occupied = rects;
    }
    pub fn show(&mut self, show: bool) {
        if self.hidden != show {
            return;
        }
        self.hidden = !show;
        for c in self.cards.values() {
            unsafe {
                window::set_visible(c.hwnd, show);
            }
        }
        if show {
            unsafe {
                window::stack();
            }
        }
    }
    pub fn repaint(&self, s: &State, dirty: u32) {
        if self.hidden || dirty == 0 {
            return;
        }
        for (&id, c) in &self.cards {
            if dirty & (1 << id) != 0 {
                let _ = c
                    .scene
                    .paint(&c.layer, |canvas| widget_art::draw(canvas, s, id));
            }
        }
    }

    pub fn sync(&mut self, dock: HWND, scene: &Scene, s: &State, enabled: u32) {
        self.arrange(dock, scene, s, enabled, false, false);
    }
    pub fn reflow(&mut self, dock: HWND, scene: &Scene, s: &State, enabled: u32) {
        self.arrange(dock, scene, s, enabled, true, false);
    }
    pub fn avoid_icons(&mut self, dock: HWND, scene: &Scene, s: &State, enabled: u32) {
        if !self.editing() {
            self.arrange(dock, scene, s, enabled, true, true);
        }
    }

    fn arrange(
        &mut self,
        dock: HWND,
        scene: &Scene,
        s: &State,
        enabled: u32,
        reflow: bool,
        avoid: bool,
    ) {
        let mut ids: Vec<usize> = (0..crate::widgets::TOTAL_IDS)
            .filter(|&i| enabled & (1 << i) != 0)
            .take(6)
            .collect();
        self.cards.retain(|id, _| ids.contains(id));
        if ids.is_empty() {
            self.stack.install(dock, &self.cards, 0);
            self.pending = None;
            self.desktop = Default::default();
            return;
        }
        if !self.loaded && !s.demo {
            self.loaded = true;
            self.anchors = serde_json::from_str(&shell::load(FILE).join("\n")).unwrap_or_default();
            self.anchors.retain(|&id, _| id < crate::widgets::TOTAL_IDS);
        }
        let fallback;
        let monitors = if s.quick.monitors.is_empty() {
            fallback = screens::discover();
            &fallback
        } else {
            &s.quick.monitors
        };
        let Some(preferred) = monitors.get(s.quick.current).or(monitors.first()) else {
            return;
        };
        window::screens(monitors);
        if self.editing() {
            return;
        }
        let moved = if avoid { None } else { window::moved() };
        let mut dragged = None;
        if let Some((h, zoom)) = moved {
            if let Some((&id, card)) = self.cards.iter().find(|(_, c)| c.hwnd == h) {
                let mut r = card.bounds;
                if unsafe { GetWindowRect(h, &mut r) }.is_ok() {
                    if let Some(m) = monitors
                        .iter()
                        .find(|m| m.contains((r.left + r.right) / 2, (r.top + r.bottom) / 2))
                    {
                        let mut a = Anchor::new(m, r);
                        a.zoom = zoom;
                        dragged = Some((id, a));
                    }
                }
            }
        }
        // Finish the read-only Explorer request without blocking animation.
        // Automatic positions can move to vacant space. Explicit placements
        // are never overridden when the result arrives.
        let mut fresh = false;
        if let Some(rx) = self.pending.as_ref().filter(|_| !avoid) {
            match rx.try_recv() {
                Ok(snapshot) => {
                    self.desktop = snapshot;
                    self.pending = None;
                    fresh = true;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.pending = None;
                    fresh = true;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let new = ids.iter().any(|id| !self.cards.contains_key(id));
        if !avoid
            && !s.demo
            && !fresh
            && self.pending.is_none()
            && (new || (reflow && moved.is_none()))
        {
            self.pending = desktop::request(dock);
        }
        let moving = dragged.as_ref().map(|(i, _)| *i);
        // Existing placements win over the new card. A dragged card yields
        // to its neighbours, and only that card gets a new saved anchor.
        ids.sort_by_key(|i| {
            (
                moving == Some(*i),
                !self.cards.contains_key(i),
                !self.anchors.contains_key(i),
            )
        });
        let mut others = Vec::with_capacity(ids.len());
        let mut persist = false;
        for id in ids {
            let drag = dragged.as_ref().filter(|(i, _)| *i == id).map(|(_, a)| a);
            let saved = drag.or_else(|| self.anchors.get(&id));
            let anchored = saved.and_then(|a| monitors.iter().find(|m| m.id == a.monitor));
            let current = self.cards.get(&id);
            let previous = current.and_then(|c| {
                monitors
                    .iter()
                    .find(|m| m.contains(c.bounds.left, c.bounds.top))
            });
            let m = anchored.or(previous).unwrap_or(preferred);
            let keep = current
                .filter(|c| (!reflow || moved.is_some() || window::held(c.hwnd)) && saved.is_none())
                .map(|c| Anchor::new(m, c.bounds));
            let a = saved.filter(|_| anchored.is_some()).or(keep.as_ref());
            let size = widget_art::size(id);
            let requested = saved.map_or(1., |anchor| anchor.zoom);
            let place = |m: &Monitor, a: Option<&Anchor>| {
                let zoom = placement::clamp_zoom(m, size, requested);
                let scaled = (size.0 * zoom, size.1 * zoom);
                fit(m, scaled, a, &others, &self.desktop.occupied, avoid).map(|r| (r, zoom))
            };
            let Some((m, (r, zoom))) = place(m, a).map(|r| (m, r)).or_else(|| {
                monitors
                    .iter()
                    .filter(|d| d.id != m.id)
                    .find_map(|d| place(d, None).map(|r| (d, r)))
            }) else {
                self.cards.remove(&id);
                continue;
            };
            if current.is_none_or(|c| c.scene.scale != scale(m) * zoom || c.zoom != zoom) {
                let Ok(card) = Card::create(scene, s, id, r, scale(m), zoom) else {
                    if let Some(old) = self.cards.get_mut(&id) {
                        old.place(old.bounds);
                        others.push(old.bounds);
                    }
                    continue;
                };
                if !self.hidden {
                    unsafe {
                        window::set_visible(card.hwnd, true);
                    }
                }
                self.cards.insert(id, card);
            } else if let Some(card) = self.cards.get_mut(&id) {
                card.place(r);
            }
            others.push(r);
            if drag.is_some() {
                let mut a = Anchor::new(m, r);
                a.zoom = zoom;
                self.anchors.insert(id, a);
                persist = true;
            }
        }
        if persist && !s.demo {
            if let Ok(line) = serde_json::to_string(&self.anchors) {
                let _ = shell::save(FILE, &[line]);
            }
        }
        self.stack.install(dock, &self.cards, self.desktop.root);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn normalized_pointer_coordinates_round_trip() {
        for (x, y) in [(0, 0), (12, 90), (160, 80), (320, 160)] {
            let (u, v) = local(window::pack(x, y, 320, 160));
            assert!((u * 320. - x as f32).abs() < 0.01 && (v * 160. - y as f32).abs() < 0.01);
        }
    }
    #[test]
    #[ignore = "Windows Composition test with hidden windows only"]
    fn hidden_render() -> Result<()> {
        unsafe {
            RoInitialize(RO_INIT_SINGLETHREADED)?;
            let _queue = CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as _,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?;
            let dock = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
                w!("STATIC"),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                None,
                None,
            )?;
            let scene = Scene::new(dock, 1., false)?;
            let s = State::new(true, false);
            for id in 0..24 {
                let (w, h) = widget_art::size(id);
                let scale = if id % 2 == 0 { 1.25 } else { 2. };
                let card = Card::create(
                    &scene,
                    &s,
                    id,
                    RECT {
                        right: (w * scale).round() as i32,
                        bottom: (h * scale).round() as i32,
                        ..Default::default()
                    },
                    scale,
                    1.,
                )?;
                assert!(!IsWindowVisible(card.hwnd).as_bool());
                assert!(GetWindow(card.hwnd, GW_OWNER).is_err());
                let flags = GetWindowLongW(card.hwnd, GWL_EXSTYLE) as u32;
                assert_eq!(flags & WS_EX_TOPMOST.0, 0);
                assert_ne!(flags & WS_EX_TOOLWINDOW.0, 0);
                assert_ne!(flags & WS_EX_NOACTIVATE.0, 0);
                let rect = RECT {
                    right: (w * scale * 1.4).round() as i32,
                    bottom: (h * scale * 1.4).round() as i32,
                    ..Default::default()
                };
                assert!(window::apply(
                    card.hwnd,
                    placement::Pose {
                        rect,
                        dpi: scale,
                        zoom: 1.4
                    },
                    true
                ));
                let mut area = RECT::default();
                GetClientRect(card.hwnd, &mut area)?;
                assert_eq!(area, rect);
                assert!(window::apply(
                    card.hwnd,
                    placement::Pose {
                        rect: card.bounds,
                        dpi: scale,
                        zoom: 1.
                    },
                    true
                ));
                assert!(!IsWindowVisible(card.hwnd).as_bool());
            }
            scene.detach()?;
            DestroyWindow(dock)?;
        }
        Ok(())
    }
}
