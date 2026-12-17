//! Widget anchors are monitor-local DIPs. All hit-testing uses signed pixels.
use super::*;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(super) struct Anchor {
    pub monitor: String,
    x: f32,
    y: f32,
    #[serde(default = "natural")]
    pub zoom: f32,
}

fn natural() -> f32 {
    1.
}
const MIN_ZOOM: f32 = 0.7;
const MAX_ZOOM: f32 = 2.;

pub(super) fn scale(m: &Monitor) -> f32 {
    m.dpi.clamp(48, 768) as f32 / 96.
}

impl Anchor {
    pub fn new(m: &Monitor, r: RECT) -> Self {
        Self {
            monitor: m.id.clone(),
            x: (r.left - m.work.left) as f32 / scale(m),
            y: (r.top - m.work.top) as f32 / scale(m),
            zoom: 1.,
        }
    }
}

pub(super) fn intersects(a: RECT, b: RECT, gap: i32) -> bool {
    a.left < b.right + gap
        && b.left < a.right + gap
        && a.top < b.bottom + gap
        && b.top < a.bottom + gap
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Pose {
    pub rect: RECT,
    pub zoom: f32,
    pub dpi: f32,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct Edge(pub i32, pub i32);

impl Edge {
    pub fn at(r: RECT, p: POINT, dpi: f32, zoom: f32) -> Self {
        let grab = (7. * dpi).round().max(5.) as i32;
        let corner = (22. * dpi * zoom).round().max((grab * 2) as f32) as i32;
        let side = |a: i32, b: i32, margin: i32| {
            if a < margin {
                -1
            } else if b <= margin {
                1
            } else {
                0
            }
        };
        let region = |margin| {
            Self(
                side(p.x - r.left, r.right - p.x, margin),
                side(p.y - r.top, r.bottom - p.y, margin),
            )
        };
        let c = region(corner);
        if c.0 != 0 && c.1 != 0 {
            c
        } else {
            region(grab)
        }
    }
}

fn usable(m: &Monitor) -> RECT {
    let px = |d: f32| (d * scale(m)).round() as i32;
    RECT {
        left: m.work.left + px(12.),
        right: m.work.right - px(12.),
        top: m.work.top + px(12.),
        bottom: m.work.bottom - px(74.),
    }
}
pub(super) fn clamp_zoom(m: &Monitor, base: (f32, f32), zoom: f32) -> f32 {
    let r = usable(m);
    let x = (r.right - r.left) as f32 / (base.0 * scale(m));
    let y = (r.bottom - r.top) as f32 / (base.1 * scale(m));
    zoom.clamp(MIN_ZOOM, MAX_ZOOM.min(x).min(y).max(MIN_ZOOM))
}

fn clear(r: RECT, others: &[RECT], dpi: f32) -> bool {
    others
        .iter()
        .all(|&o| !intersects(r, o, (12. * dpi).round() as i32))
}

// Project corner motion onto the card diagonal. Sides keep their opposite
// edge still. Limit growth at the first screen edge or neighbouring card.
pub(super) fn resize(
    start: Pose,
    base: (f32, f32),
    edge: Edge,
    delta: (i32, i32),
    m: &Monitor,
    others: &[RECT],
) -> Pose {
    let old = start.rect;
    let w = base.0 * start.dpi;
    let h = base.1 * start.dpi;
    let vx = w * edge.0 as f32;
    let vy = h * edge.1 as f32;
    let change = (delta.0 as f32 * vx + delta.1 as f32 * vy) / (vx * vx + vy * vy).max(1.);
    let bounds = usable(m);
    let at = |zoom: f32| {
        let axis = |a: i32, b: i32, dir: i32, len: i32| match dir {
            -1 => b - len,
            1 => a,
            _ => a + (b - a - len) / 2,
        };
        let (width, height) = ((w * zoom).round() as i32, (h * zoom).round() as i32);
        let left = axis(old.left, old.right, edge.0, width);
        let top = axis(old.top, old.bottom, edge.1, height);
        let rect = RECT {
            left,
            top,
            right: left + width,
            bottom: top + height,
        };
        Pose {
            rect,
            zoom,
            ..start
        }
    };
    let fits = |r: RECT| {
        r.left >= bounds.left
            && r.right <= bounds.right
            && r.top >= bounds.top
            && r.bottom <= bounds.bottom
            && clear(r, others, start.dpi)
    };
    let mut hi = clamp_zoom(m, base, start.zoom + change);
    let desired = at(hi);
    if fits(desired.rect) {
        return desired;
    }
    let mut lo = start;
    for _ in 0..12 {
        let mid = at((lo.zoom + hi) * 0.5);
        if fits(mid.rect) {
            lo = mid;
        } else {
            hi = mid.zoom;
        }
    }
    lo
}

// No allocation or shell query in this path. A move across displays keeps
// the same normalized grip point under the pointer when pixel density changes.
pub(super) fn translate(
    start: Pose,
    base: (f32, f32),
    grab: POINT,
    cur: POINT,
    m: &Monitor,
    others: &[RECT],
) -> Option<Pose> {
    let bounds = usable(m);
    let dpi = scale(m);
    let zoom = clamp_zoom(m, base, start.zoom);
    let (w, h) = (
        (base.0 * dpi * zoom).round() as i32,
        (base.1 * dpi * zoom).round() as i32,
    );
    let right = bounds.right - w;
    let bottom = bounds.bottom - h;
    if right < bounds.left || bottom < bounds.top {
        return None;
    }
    let ratio = dpi * zoom / (start.dpi * start.zoom);
    let x = (cur.x - ((grab.x - start.rect.left) as f32 * ratio).round() as i32)
        .clamp(bounds.left, right);
    let y = (cur.y - ((grab.y - start.rect.top) as f32 * ratio).round() as i32)
        .clamp(bounds.top, bottom);
    let at = |left, top| Pose {
        rect: RECT {
            left,
            top,
            right: left + w,
            bottom: top + h,
        },
        zoom,
        dpi,
    };
    let target = at(x, y);
    if clear(target.rect, others, dpi) {
        return Some(target);
    }
    let gap = (12. * dpi).round() as i32;
    let mut nearest = None;
    let mut best = i64::MAX;
    for u in [x, bounds.left, right].into_iter().chain(
        others
            .iter()
            .flat_map(|o| [o.right + gap, o.left - gap - w]),
    ) {
        if !(bounds.left..=right).contains(&u) {
            continue;
        }
        for v in [y, bounds.top, bottom].into_iter().chain(
            others
                .iter()
                .flat_map(|o| [o.bottom + gap, o.top - gap - h]),
        ) {
            if !(bounds.top..=bottom).contains(&v) {
                continue;
            }
            let d = i64::from(x - u).pow(2) + i64::from(y - v).pow(2);
            let p = at(u, v);
            if d < best && clear(p.rect, others, dpi) {
                best = d;
                nearest = Some(p);
            }
        }
    }
    nearest
}

// Prefer the upper-right corner on a fresh desktop. Keep room for the dock,
// and prefer a new position for the card over covering a desktop shortcut.
// User placements take priority over automatic icon avoidance.
pub(super) fn fit(
    m: &Monitor,
    size: (f32, f32),
    anchor: Option<&Anchor>,
    others: &[RECT],
    icons: &[RECT],
    avoid: bool,
) -> Option<RECT> {
    let px = |v: f32| (v * scale(m)).round() as i32;
    let (w, h) = (px(size.0), px(size.1));
    let bounds = m.work;
    let gap = px(12.);
    let right = bounds.right - w - gap;
    let left = bounds.left + gap;
    let top = bounds.top + gap;
    let bottom = bounds.bottom - h - px(74.);
    if w <= 0 || h <= 0 || right < left || bottom < top {
        return None;
    }
    let at = |x: i32, y: i32| RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    };
    let clear = |r| others.iter().all(|&o| !intersects(r, o, gap));
    let free = |r| icons.iter().all(|&o| !intersects(r, o, 2));
    let (x, y) = anchor.map_or((right, top), |a| {
        (
            bounds.left.saturating_add(px(a.x)).clamp(left, right),
            bounds.top.saturating_add(px(a.y)).clamp(top, bottom),
        )
    });
    let initial = at(x, y);
    if clear(initial) && ((anchor.is_some() && !avoid) || free(initial)) {
        return Some(initial);
    }
    // Include exact card edges to avoid wasting a row on rounding. Search
    // is bounded by the monitor area and happens only while arranging.
    let step = px(28.).max(1) as usize;
    let mut xs: Vec<_> = (left..=right).rev().step_by(step).collect();
    let mut ys: Vec<_> = (top..=bottom).step_by(step).collect();
    xs.extend([left, x]);
    ys.extend([bottom, y]);
    for r in others {
        xs.extend([r.left - w - gap, r.right + gap]);
        ys.extend([r.top - h - gap, r.bottom + gap]);
    }
    let mut best = None;
    let mut score = (true, i64::MAX);
    for &u in xs.iter().filter(|&&u| (left..=right).contains(&u)) {
        for &v in ys.iter().filter(|&&v| (top..=bottom).contains(&v)) {
            let r = at(u, v);
            if !clear(r) {
                continue;
            }
            let d = i64::from(u - x).pow(2) + i64::from(v - y).pow(2);
            if !score.0 && d >= score.1 {
                continue;
            }
            let rank = (!free(r), d);
            if rank < score {
                best = Some(r);
                score = rank;
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    fn monitor(left: i32, top: i32, dpi: u32) -> Monitor {
        let r = RECT {
            left,
            top,
            right: left + 1920,
            bottom: top + 1080,
        };
        Monitor {
            id: "test".into(),
            name: String::new(),
            work: r,
            bounds: r,
            dpi,
            hz: 60,
            primary: true,
        }
    }
    #[test]
    fn saved_dips_follow_signed_monitors_across_scales() {
        let m = monitor(0, 0, 96);
        let a = Anchor::new(
            &m,
            RECT {
                left: 40,
                top: 100,
                ..Default::default()
            },
        );
        let other = monitor(-1920, -400, 144);
        let r = fit(&other, (300., 180.), Some(&a), &[], &[], false).unwrap();
        assert_eq!((r.left, r.top, r.right, r.bottom), (-1860, -250, -1410, 20));
        let persisted = serde_json::to_string(&a).unwrap();
        let loaded: Anchor = serde_json::from_str(&persisted).unwrap();
        assert_eq!(
            fit(&other, (300., 180.), Some(&loaded), &[], &[], false),
            Some(r)
        );
    }
    #[test]
    fn fresh_cards_avoid_icons_and_siblings() {
        let m = monitor(-1920, 0, 120);
        let icon = RECT {
            left: -100,
            top: 0,
            right: 0,
            bottom: 104,
        };
        let mut cards = vec![];
        for _ in 0..6 {
            let r = fit(&m, (288., 144.), None, &cards, &[icon], false).unwrap();
            assert!(!intersects(r, icon, 0));
            assert!(cards.iter().all(|o| !intersects(*o, r, 0)));
            cards.push(r);
        }
        assert_eq!(fit(&m, (2300., 190.), None, &[], &[], false), None);
        assert_eq!(fit(&m, (200., 100.), None, &[m.work], &[], false), None);
        let restored = Anchor::new(&m, cards[3]);
        assert_eq!(
            fit(&m, (288., 144.), Some(&restored), &[], &[cards[3]], false),
            Some(cards[3])
        );
        let fallback = fit(&m, (288., 144.), Some(&restored), &[], &[cards[3]], true).unwrap();
        assert!(!intersects(fallback, cards[3], 0));
    }
    #[test]
    fn old_positions_default_to_one_and_new_sizes_round_trip() {
        let mut a: Anchor = serde_json::from_str(r#"{"monitor":"old","x":14,"y":57}"#).unwrap();
        assert_eq!(a.zoom, 1.);
        a.zoom = 1.625;
        let data = serde_json::to_string(&a).unwrap();
        let decoded: Anchor = serde_json::from_str(&data).unwrap();
        assert_eq!(decoded.zoom, 1.625);
    }
    #[test]
    fn handles_keep_the_opposite_anchor_and_aspect_at_each_scale() {
        for dpi in [96, 120, 144, 192] {
            let m = monitor(-1920, -100, dpi);
            let k = scale(&m);
            let size = (310., 148.);
            let rect = RECT {
                left: -1200,
                top: 235,
                right: -1200 + (size.0 * k).round() as i32,
                bottom: 235 + (size.1 * k).round() as i32,
            };
            let start = Pose {
                rect,
                zoom: 1.,
                dpi: k,
            };
            for x in -1..=1 {
                for y in -1..=1 {
                    let edge = Edge(x, y);
                    if edge == Edge::default() {
                        continue;
                    }
                    let point = |a: i32, b: i32, side| match side {
                        -1 => a + 2,
                        1 => b - 2,
                        _ => (a + b) / 2,
                    };
                    assert_eq!(
                        Edge::at(
                            rect,
                            POINT {
                                x: point(rect.left, rect.right, x),
                                y: point(rect.top, rect.bottom, y)
                            },
                            k,
                            1.
                        ),
                        edge
                    );
                    for n in [-2000, -14, 0, 60, 4000] {
                        let p = resize(start, size, edge, (x * n, y * n), &m, &[]);
                        let r = p.rect;
                        let bounds = usable(&m);
                        assert!(
                            r.left >= bounds.left
                                && r.right <= bounds.right
                                && r.top >= bounds.top
                                && r.bottom <= bounds.bottom
                        );
                        assert!((MIN_ZOOM..=MAX_ZOOM).contains(&p.zoom));
                        assert!(((r.right - r.left) as f32 - 310. * p.zoom * k).abs() <= 0.51);
                        assert!(((r.bottom - r.top) as f32 - 148. * p.zoom * k).abs() <= 0.51);
                        if x < 0 {
                            assert_eq!(r.right, rect.right);
                        }
                        if x > 0 {
                            assert_eq!(r.left, rect.left);
                        }
                        if y < 0 {
                            assert_eq!(r.bottom, rect.bottom);
                        }
                        if y > 0 {
                            assert_eq!(r.top, rect.top);
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn resize_stops_before_neighbour_and_drag_respects_other_display() {
        let m = monitor(0, 0, 96);
        let start = Pose {
            rect: RECT {
                left: 200,
                top: 240,
                right: 510,
                bottom: 388,
            },
            zoom: 1.,
            dpi: 1.,
        };
        let other = RECT {
            left: 560,
            top: 200,
            right: 820,
            bottom: 420,
        };
        let p = resize(start, (310., 148.), Edge(1, 0), (520, 0), &m, &[other]);
        assert_eq!(p.rect.right, other.left - 12);
        let held = POINT { x: 250, y: 280 };
        let moved = translate(
            start,
            (310., 148.),
            held,
            POINT { x: 500, y: 290 },
            &m,
            &[other],
        )
        .unwrap();
        assert!(!intersects(moved.rect, other, 12));
        let alt = monitor(-1920, -320, 144);
        let second = translate(
            start,
            (310., 148.),
            held,
            POINT { x: -920, y: -80 },
            &alt,
            &[],
        )
        .unwrap();
        assert_eq!((second.rect.left, second.rect.top), (-995, -140));
        assert_eq!(second.rect.right - second.rect.left, 465);
    }
}
