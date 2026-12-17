//! Offline Windows desktop placement study. No shell calls, file I/O or UI.
//! All rectangles are half-open. One invocation handles one physical monitor.
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Point(pub i32, pub i32);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rect(pub Point, pub Point);

impl Rect {
    fn valid(self) -> bool {
        let Self(Point(x, y), Point(r, b)) = self;
        x < r && y < b
    }
    fn contains(self, other: Self) -> bool {
        let Self(Point(x, y), Point(r, b)) = self;
        let Self(Point(u, v), Point(right, bottom)) = other;
        x <= u && y <= v && r >= right && b >= bottom
    }
    fn overlaps(self, other: Self) -> bool {
        let Self(Point(x, y), Point(r, b)) = self;
        let Self(Point(u, v), Point(right, bottom)) = other;
        x < right && r > u && y < bottom && b > v
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Monitor {
    pub id: u64,
    pub work_px: Rect,
    pub dpi: u32,
    // Both values come from the current icon view, mapped to screen pixels.
    pub first_px: Point,
    pub spacing_px: Point,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Icons {
    Hidden,
    Automatic,
    Manual,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Shortcut {
    pub id: u64,
    pub at_px: Point,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Move {
    pub id: u64,
    pub from_px: Point,
    pub to_px: Point,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Plan {
    pub monitor: Monitor,
    pub cards_px: Vec<Rect>,
    pub moves: Vec<Move>,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Blocked {
    Metrics,
    InvalidCard(usize),
    OverlappingCards(usize),
    BadShortcut(u64),
    Automatic,
    Overflow(Vec<u64>),
    DisplayChanged,
    Hidden,
}

impl Monitor {
    fn footprint(self, p: Point) -> Option<Rect> {
        let Point(w, h) = self.spacing_px;
        let r = Rect(p, Point(p.0.checked_add(w)?, p.1.checked_add(h)?));
        (r.valid() && self.work_px.contains(r)).then_some(r)
    }

    fn grid(self) -> Result<(i64, i64), Blocked> {
        if self.dpi == 0 || !self.work_px.valid() || self.footprint(self.first_px).is_none() {
            return Err(Blocked::Metrics);
        }
        let Point(w, h) = self.spacing_px;
        let Point(right, bottom) = self.work_px.1;
        let cols = (i64::from(right) - i64::from(self.first_px.0)) / i64::from(w);
        let rows = (i64::from(bottom) - i64::from(self.first_px.1)) / i64::from(h);
        Ok((rows, rows.checked_mul(cols).ok_or(Blocked::Metrics)?))
    }

    // Only widget offsets are scaled. Scaling the signed desktop origin or
    // already measured Explorer spacing would move the grid on mixed DPI.
    fn to_screen(self, dip: Point) -> Option<Point> {
        let axis = |v: i32, origin: i32| {
            if v < 0 {
                return None;
            }
            let offset = (i64::from(v) * i64::from(self.dpi) + 48) / 96;
            i32::try_from(i64::from(origin) + offset).ok()
        };
        let Point(left, top) = self.work_px.0;
        Some(Point(axis(dip.0, left)?, axis(dip.1, top)?))
    }

    fn cell(self, index: i64, rows: i64) -> Point {
        let Point(x, y) = self.first_px;
        let Point(w, h) = self.spacing_px;
        Point(
            (i64::from(x) + (index / rows) * i64::from(w)) as i32,
            (i64::from(y) + (index % rows) * i64::from(h)) as i32,
        )
    }

    fn snapshot(self, items: &[Shortcut]) -> Result<Vec<Rect>, Blocked> {
        let mut seen = BTreeSet::new();
        items
            .iter()
            .map(|s| {
                self.footprint(s.at_px)
                    .filter(|_| seen.insert(s.id))
                    .ok_or(Blocked::BadShortcut(s.id))
            })
            .collect()
    }
}

// The card coordinates are local to this monitor's work area in DIPs.
// Preserve every noncolliding manual anchor, including off-grid positions.
pub fn plan(
    m: Monitor,
    cards_dip: &[Rect],
    icons: Icons,
    items: &[Shortcut],
) -> Result<Plan, Blocked> {
    let (rows, count) = m.grid()?;
    let mut out = Plan {
        monitor: m,
        cards_px: vec![],
        moves: vec![],
    };
    for (i, dip) in cards_dip.iter().enumerate() {
        let r = Rect(
            m.to_screen(dip.0).ok_or(Blocked::InvalidCard(i))?,
            m.to_screen(dip.1).ok_or(Blocked::InvalidCard(i))?,
        );
        if !r.valid() || !m.work_px.contains(r) {
            return Err(Blocked::InvalidCard(i));
        }
        if out.cards_px.iter().any(|a| a.overlaps(r)) {
            return Err(Blocked::OverlappingCards(i));
        }
        out.cards_px.push(r);
    }
    if icons == Icons::Hidden {
        return Ok(out);
    }
    let mut occupied = out.cards_px.clone();
    let mut pending = vec![];
    let Point(dx, dy) = m.spacing_px;
    for (item, bounds) in items.iter().zip(m.snapshot(items)?) {
        if out.cards_px.iter().any(|a| a.overlaps(bounds)) {
            let Point(x, y) = item.at_px;
            let col = (i64::from(x) - i64::from(m.first_px.0)).max(0) / i64::from(dx);
            let row = (i64::from(y) - i64::from(m.first_px.1)).max(0) / i64::from(dy);
            pending.push((col * rows + row, item.at_px, item.id));
        } else {
            occupied.push(bounds);
        }
    }
    if pending.is_empty() {
        return Ok(out);
    }
    if icons == Icons::Automatic {
        return Err(Blocked::Automatic);
    }
    pending.sort_unstable();
    // Start at the first displaced icon, descend each column, wrap once.
    // Distinct grid cells cannot overlap, so each candidate is visited once.
    let first = pending[0].0;
    let mut free = (first..count)
        .chain(0..first)
        .map(|i| m.cell(i, rows))
        .filter(|p| {
            m.footprint(*p)
                .is_some_and(|b| !occupied.iter().any(|a| a.overlaps(b)))
        });
    for (i, &(_, from_px, id)) in pending.iter().enumerate() {
        let Some(to_px) = free.next() else {
            return Err(Blocked::Overflow(
                pending[i..].iter().map(|p| p.2).collect(),
            ));
        };
        out.moves.push(Move { id, from_px, to_px });
    }
    Ok(out)
}

impl Plan {
    // Reconcile with a fresh snapshot after removal of all cards. Never
    // undo a user's later move or overwrite a newly occupied position.
    pub fn restore(
        &self,
        m: Monitor,
        icons: Icons,
        items: &[Shortcut],
    ) -> Result<Vec<Move>, Blocked> {
        if self.monitor != m {
            return Err(Blocked::DisplayChanged);
        }
        match icons {
            Icons::Hidden => return Err(Blocked::Hidden),
            Icons::Automatic => return Err(Blocked::Automatic),
            Icons::Manual => {}
        }
        let mut occupied = m.snapshot(items)?;
        let mut undo = vec![];
        for change in &self.moves {
            let Some(i) = items
                .iter()
                .position(|s| s.id == change.id && s.at_px == change.to_px)
            else {
                continue;
            };
            let old = m
                .footprint(change.from_px)
                .ok_or(Blocked::BadShortcut(change.id))?;
            if occupied
                .iter()
                .enumerate()
                .any(|(j, b)| j != i && b.overlaps(old))
            {
                continue;
            }
            occupied[i] = old;
            undo.push(Move {
                id: change.id,
                from_px: change.to_px,
                to_px: change.from_px,
            });
        }
        Ok(undo)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Icons::*;
    const WORK: Monitor = Monitor {
        id: 1,
        work_px: Rect(Point(0, 0), Point(320, 320)),
        dpi: 96,
        first_px: Point(0, 0),
        spacing_px: Point(80, 80),
    };
    fn item(id: u64, x: i32, y: i32) -> Shortcut {
        Shortcut {
            id,
            at_px: Point(x, y),
        }
    }
    fn card(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect(Point(x, y), Point(x + w, y + h))
    }
    fn apply(items: &[Shortcut], changes: &[Move]) -> Vec<Shortcut> {
        items
            .iter()
            .copied()
            .map(|mut s| {
                if let Some(change) = changes.iter().find(|a| a.id == s.id) {
                    assert_eq!(s.at_px, change.from_px);
                    s.at_px = change.to_px;
                }
                s
            })
            .collect()
    }

    #[test]
    fn only_collisions_move_column_first_across_two_cards() {
        let cards = [card(4, 3, 68, 150), card(163, 160, 72, 80)];
        let mut icons = [
            item(9, 0, 80),
            item(5, 160, 160),
            item(3, 0, 0),
            item(1, 4, 168),
        ];
        let p = plan(WORK, &cards, Manual, &icons).unwrap();
        // Off-grid ID 1 blocks the last two rows of columns zero and one.
        assert_eq!(
            p.moves.iter().map(|v| (v.id, v.to_px)).collect::<Vec<_>>(),
            [(3, Point(80, 0)), (9, Point(80, 80)), (5, Point(160, 0))]
        );
        icons.reverse();
        assert_eq!(plan(WORK, &cards, Manual, &icons).unwrap(), p);
        let after = apply(&icons, &p.moves);
        assert_eq!(
            apply(&after, &p.restore(WORK, Manual, &after).unwrap()),
            icons
        );
        assert!(plan(WORK, &cards, Manual, &after).unwrap().moves.is_empty());
    }

    #[test]
    fn hidden_icons_do_not_change_or_move_cards() {
        let cards = [card(7, 9, 196, 77)];
        let items = [item(1, 0, 0)];
        let hidden = plan(WORK, &cards, Hidden, &items).unwrap();
        let shown = plan(WORK, &cards, Manual, &items).unwrap();
        assert!(hidden.moves.is_empty());
        assert_eq!(hidden.cards_px, shown.cards_px);
        assert_eq!(shown.moves.len(), 1);
        assert_eq!(shown.restore(WORK, Hidden, &items), Err(Blocked::Hidden));
        assert_eq!(
            plan(WORK, &cards, Automatic, &items),
            Err(Blocked::Automatic)
        );
        assert!(plan(WORK, &cards, Automatic, &[item(2, 240, 0)])
            .unwrap()
            .moves
            .is_empty());
    }

    #[test]
    fn negative_origins_and_mixed_dpi_scale_only_local_widget_offsets() {
        for (id, dpi, pitch) in [(1, 96, 80), (2, 120, 100), (3, 144, 120), (4, 192, 160)] {
            let m = Monitor {
                id,
                dpi,
                work_px: Rect(Point(-1920, -480), Point(0, 720)),
                first_px: Point(-1908, -476),
                spacing_px: Point(pitch, pitch),
            };
            let p = plan(m, &[card(16, 8, 60, 64)], Manual, &[item(1, -1908, -476)]).unwrap();
            assert_eq!(
                p.cards_px[0].0,
                Point(-1920 + 16 * dpi as i32 / 96, -480 + 8 * dpi as i32 / 96)
            );
            assert_eq!(p.moves[0].to_px, Point(-1908, -476 + pitch));
            assert_eq!(p.restore(WORK, Manual, &[]), Err(Blocked::DisplayChanged));
        }
    }

    #[test]
    fn later_manual_moves_deletions_and_new_arrivals_survive_undo() {
        let before = [
            item(1, 0, 0),
            item(2, 0, 80),
            item(3, 0, 160),
            item(4, 0, 240),
        ];
        let p = plan(WORK, &[card(0, 0, 80, 320)], Manual, &before).unwrap();
        let mut after = apply(&before, &p.moves);
        after[0].at_px = Point(160, 0);
        after.remove(1);
        after.push(item(22, 0, 160));
        let undo = p.restore(WORK, Manual, &after).unwrap();
        assert_eq!(
            undo,
            [Move {
                id: 4,
                from_px: Point(80, 240),
                to_px: Point(0, 240)
            }]
        );
    }

    #[test]
    fn wrap_once_and_reject_overflow_without_a_partial_plan() {
        let last = [item(42, 240, 240)];
        let p = plan(WORK, &[card(240, 240, 80, 80)], Manual, &last).unwrap();
        assert_eq!(p.moves[0].to_px, Point(0, 0));
        let full: Vec<_> = (0..16)
            .map(|i| Shortcut {
                id: i as u64,
                at_px: WORK.cell(i, 4),
            })
            .collect();
        assert_eq!(
            plan(WORK, &[card(0, 0, 80, 80)], Manual, &full),
            Err(Blocked::Overflow(vec![0]))
        );
    }

    #[test]
    fn malformed_input_is_rejected_before_any_move() {
        let items = [item(5, 0, 0)];
        for bad in [
            card(-1, 0, 20, 10),
            card(10, 10, 0, 10),
            card(300, 0, 40, 40),
        ] {
            assert_eq!(
                plan(WORK, &[bad], Manual, &items),
                Err(Blocked::InvalidCard(0))
            );
        }
        assert_eq!(
            plan(
                WORK,
                &[card(0, 0, 90, 90), card(85, 10, 100, 60)],
                Manual,
                &items
            ),
            Err(Blocked::OverlappingCards(1))
        );
        assert_eq!(
            plan(WORK, &[], Manual, &[items[0], items[0]]),
            Err(Blocked::BadShortcut(5))
        );
        assert_eq!(
            plan(
                Monitor {
                    spacing_px: Point(0, 80),
                    ..WORK
                },
                &[],
                Manual,
                &items
            ),
            Err(Blocked::Metrics)
        );
        assert_eq!(
            plan(WORK, &[], Manual, &[item(8, i32::MAX, 0)]),
            Err(Blocked::BadShortcut(8))
        );
    }

    #[test]
    fn every_aligned_rectangle_preserves_unaffected_icons() {
        let all: Vec<_> = (0..16)
            .map(|i| Shortcut {
                id: i as u64,
                at_px: WORK.cell(i, 4),
            })
            .collect();
        for x in 0..4 {
            for y in 0..4 {
                for w in 1..=4 - x {
                    for h in 1..=4 - y {
                        let r = card(80 * x, 80 * y, 80 * w, 80 * h);
                        for n in 0..=16 {
                            let before = &all[..n];
                            let result = plan(WORK, &[r], Manual, before);
                            if n + (w * h) as usize > 16 {
                                assert!(matches!(result, Err(Blocked::Overflow(_))));
                                continue;
                            }
                            let p = result.unwrap();
                            let after = apply(before, &p.moves);
                            let mut positions = BTreeSet::new();
                            for (original, new) in before.iter().zip(&after) {
                                assert!(positions.insert(new.at_px));
                                assert!(!r.overlaps(WORK.footprint(new.at_px).unwrap()));
                                assert_eq!(
                                    original != new,
                                    r.overlaps(WORK.footprint(original.at_px).unwrap())
                                );
                            }
                            assert_eq!(
                                apply(&after, &p.restore(WORK, Manual, &after).unwrap()),
                                before
                            );
                        }
                    }
                }
            }
        }
    }
}
