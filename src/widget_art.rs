//! The picker and the desktop render exactly the same cards in DIPs.
use crate::{model::State, paint::*};
mod live;
mod time;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct StudioCard {
    pub index: usize,
    pub title: String,
    pub lines: Vec<String>,
    pub gauge: Option<f32>,
    pub position: String,
    pub core: Option<usize>,
}

pub const NAMES: [&str; 24] = [
    "Digital clock",
    "Analog clock",
    "World clocks",
    "Day progress",
    "Calendar",
    "This week",
    "Year progress",
    "Weekend",
    "Today",
    "Focus",
    "Five minutes",
    "Next task",
    "Now playing",
    "Volume",
    "Brightness",
    "Audio mixer",
    "Battery",
    "Processor",
    "Memory",
    "Storage",
    "Wi-Fi",
    "Bluetooth",
    "Workspace",
    "Phone link",
];

pub fn size(id: usize) -> (f32, f32) {
    match id {
        1 | 6 | 7 | 9 | 10 | 16 | 18 | 23 => (172., 172.),
        2 | 22 => (310., 172.),
        4 => (310., 270.),
        8 | 15 => (310., 204.),
        12 => (310., 148.),
        _ => (310., 154.),
    }
}

pub fn draw(c: &Canvas, s: &State, id: usize) {
    let (surface, base, glow) = match id {
        0 | 8 | 9 | 21 => (0xff1c2e4b, 0xff102337, 0x388990ce),
        1 | 5 | 13 | 17 => (0xff28304b, 0xff14293f, 0x4abf8f9d),
        2 | 4 | 11 | 22 => (0xff192a40, 0xff0e1c2b, 0x32548ac2),
        6 | 15 => (0xff261f34, 0xff20253b, 0x428a9ad6),
        3 | 7 | 10 | 23 => (0xff28425b, 0xff152941, 0x4287acd3),
        16 | 18 | 19 | 20 => (0xff12384e, 0xff0f2234, 0x365090ba),
        _ => (0xff1b2b40, 0xff0c1c2b, 0x3059a3ef),
    };
    let rect = b(0., 0., c.w, c.h);
    c.gradient(rect, 26., &[(0., surface), (1., base)]);
    c.reflection(
        rect,
        26.,
        (
            c.w * 0.88,
            if matches!(id, 0 | 6 | 14 | 15) {
                c.h
            } else {
                -10.
            },
        ),
        (c.w * 0.72, c.h * 0.92),
        glow,
    );
    if id >= NAMES.len() {
        if let Some(card) = s.widgets.studio.get(id - NAMES.len()) {
            if let Some(core) = card.core.filter(|&i| i < NAMES.len()) {
                let (w, h) = size(core);
                c.preview(rect, w, h, |canvas| draw(canvas, s, core));
            } else {
                c.bold(&card.title, b(18., 11., 223., 27.), 15, 0xff9cdbff);
                c.right(&card.position, b(243., 11., 48., 27.), 12, DIM);
                for (i, line) in card.lines.iter().take(3).enumerate() {
                    let r = b(18., 40. + i as f32 * 31., 274., 31.);
                    if i == 0 {
                        c.bold(line, r, 19, WHITE)
                    } else {
                        c.text(line, r, 14, DIM)
                    }
                }
                if let Some(progress) = card.gauge {
                    c.fill(b(18., 138., 274., 4.), 2., 0x2affffff);
                    c.fill(
                        b(18., 138., 274. * progress.clamp(0., 1.), 4.),
                        2.,
                        0xff75dbc5,
                    );
                }
            }
        }
    } else if id < 12 {
        time::draw(c, s, id);
    } else {
        live::draw(c, s, id);
    }
    c.border(inset(rect, 0.55), 25.45, 0x28ffffff, 1.);
}

// One antialiased stroke between two clock angles. Separate line segments
// leave dark seams at high DPI. Angles are turns clockwise from twelve.
fn arc(c: &Canvas, center: (f32, f32), radius: f32, start: f32, span: f32, width: f32, color: u32) {
    if span <= 0. {
        return;
    }
    if span >= 1. {
        c.border(
            b(
                center.0 - radius,
                center.1 - radius,
                2. * radius,
                2. * radius,
            ),
            radius,
            color,
            width,
        );
        return;
    }
    let n = (span * 120.).ceil().clamp(3., 120.) as usize;
    let mut path = [(0., 0.); 121];
    for (i, p) in path[..=n].iter_mut().enumerate() {
        let (x, y) = (std::f32::consts::TAU * (start + span * i as f32 / n as f32)).sin_cos();
        *p = (center.0 + x * radius, center.1 - y * radius);
    }
    c.sparkline(&path[..=n], 0., color, width, false);
    // Match the round end drawn by the shared path renderer.
    let cap = width * 0.78;
    c.fill(
        b(path[0].0 - cap, path[0].1 - cap, cap * 2., cap * 2.),
        cap,
        color,
    );
}
