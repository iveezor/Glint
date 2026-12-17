//! Local Explorer icon flow. All coordinates are physical screen pixels.
//! Homes are the original positions, never the result of the previous pass.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use windows::Win32::Foundation::{POINT, RECT};

// Widen before subtracting. A secondary display may have negative coordinates
// and a slot's right/bottom edge can even be outside the signed POINT range.
#[derive(Clone, Copy)]
struct Axis {
    first: i64,
    step: i64,
    count: i64,
}

impl Axis {
    fn infer(lo: i32, hi: i32, pitch: i32, coords: impl Iterator<Item = i32>) -> Option<Self> {
        let (lo, hi, step) = (i64::from(lo), i64::from(hi), i64::from(pitch));
        // Explorer sometimes puts a little of a slot's padding off the edge.
        let bleed = (step / 6).max(1).min(step - 1);
        let lower = (lo - bleed).max(i64::from(i32::MIN));
        let upper = hi + bleed;
        let mut votes = BTreeMap::<i64, usize>::new();
        for coord in coords {
            let p = i64::from(coord);
            if p < lower || p + step > upper {
                return None;
            }
            *votes.entry((p - lo).rem_euclid(step)).or_default() += 1;
        }
        // Ties prefer the phase nearest the work area edge, then its positive
        // offset. In particular a custom first icon can't move the whole grid.
        let (&phase, _) = votes
            .iter()
            .max_by_key(|&(&r, &n)| (n, Reverse(r.min(step - r)), Reverse(r)))?;
        let first = lower + (lo + phase - lower).rem_euclid(step);
        Some(Self {
            first,
            step,
            count: (upper - first) / step,
        })
    }

    fn nearest(self, p: i32) -> i64 {
        ((i64::from(p) - self.first + self.step / 2).div_euclid(self.step)).clamp(0, self.count - 1)
    }

    // Half-open slot indices whose footprints overlap [lo, hi). A card
    // touching a slot boundary without crossing it leaves that slot usable.
    fn covered(self, lo: i64, hi: i64) -> Range<i64> {
        let start = (lo - self.first).div_euclid(self.step);
        let end = (hi - 1 - self.first).div_euclid(self.step) + 1;
        start.clamp(0, self.count)..end.clamp(0, self.count)
    }
}

struct Grid {
    x: Axis,
    y: Axis,
    len: i64,
    blocked: Vec<(Range<i64>, Range<i64>)>,
    held: HashSet<i64>,
}

impl Grid {
    fn point(&self, rank: i64) -> POINT {
        POINT {
            x: (self.x.first + (rank / self.y.count) * self.x.step) as i32,
            y: (self.y.first + (rank % self.y.count) * self.y.step) as i32,
        }
    }

    fn hold(&mut self, home: POINT) {
        // An off-grid shortcut can cover parts of up to four grid cells.
        let (x, y) = (i64::from(home.x), i64::from(home.y));
        for col in self.x.covered(x, x + self.x.step) {
            for row in self.y.covered(y, y + self.y.step) {
                self.held.insert(col * self.y.count + row);
            }
        }
    }

    // Jump over the blocked part of a column. Don't allocate a bitmap the
    // size of the entire monitor or scan every pixel of unused space.
    fn free(&self, mut rank: i64, forward: bool) -> Option<i64> {
        let rows = self.y.count;
        while (0..self.len).contains(&rank) {
            let (col, row) = (rank / rows, rank % rows);
            if let Some((xs, ys)) = self
                .blocked
                .iter()
                .find(|(xs, ys)| xs.contains(&col) && ys.contains(&row))
            {
                let full = ys.start == 0 && ys.end == rows;
                rank = match (forward, full) {
                    (true, true) => xs.end * rows,
                    (false, true) => xs.start * rows - 1,
                    (true, false) => col * rows + ys.end,
                    (false, false) => col * rows + ys.start - 1,
                };
            } else if self.held.contains(&rank) {
                rank += if forward { 1 } else { -1 };
            } else {
                return Some(rank);
            }
        }
        None
    }
}

fn valid(rect: &RECT) -> bool {
    rect.left < rect.right && rect.top < rect.bottom
}

/// Plan a complete layout in Explorer's original enumeration order. No
/// partial arrangement is returned for an inconsistent or full desktop.
pub(super) fn plan(
    work: RECT,
    pitch: POINT,
    homes: &[POINT],
    cards: &[RECT],
) -> Option<Vec<POINT>> {
    if !valid(&work) || pitch.x <= 0 || pitch.y <= 0 || !cards.iter().all(valid) {
        return None;
    }
    if homes.is_empty() {
        return Some(Vec::new());
    }
    let x = Axis::infer(work.left, work.right, pitch.x, homes.iter().map(|p| p.x))?;
    let y = Axis::infer(work.top, work.bottom, pitch.y, homes.iter().map(|p| p.y))?;
    let mut grid = Grid {
        x,
        y,
        len: x.count.checked_mul(y.count)?,
        blocked: Vec::new(),
        held: HashSet::new(),
    };
    if grid.len == 0 {
        return None;
    }
    let mut obstacles = Vec::new();
    for card in cards {
        let left = i64::from(card.left.max(work.left));
        let top = i64::from(card.top.max(work.top));
        let right = i64::from(card.right.min(work.right));
        let bottom = i64::from(card.bottom.min(work.bottom));
        if left < right && top < bottom {
            obstacles.push((left, top, right, bottom));
            grid.blocked
                .push((x.covered(left, right), y.covered(top, bottom)));
        }
    }

    // A one-pitch spatial hash detects duplicate or overlapping snapshots
    // without an O(n²) pairwise check, including across the virtual origin.
    let mut seen = HashMap::<(i64, i64), (i64, i64)>::with_capacity(homes.len());
    let mut ordered = Vec::with_capacity(homes.len());
    let mut any_hit = false;
    for (index, &p) in homes.iter().enumerate() {
        let (px, py) = (i64::from(p.x), i64::from(p.y));
        let (cx, cy) = (px.div_euclid(x.step), py.div_euclid(y.step));
        for a in cx - 1..=cx + 1 {
            for b in cy - 1..=cy + 1 {
                if let Some(&(u, v)) = seen.get(&(a, b)) {
                    if (u - px).abs() < x.step && (v - py).abs() < y.step {
                        return None;
                    }
                }
            }
        }
        seen.insert((cx, cy), (px, py));
        let hit = obstacles
            .iter()
            .any(|&(l, t, r, b)| px < r && py < b && px + x.step > l && py + y.step > t);
        any_hit |= hit;
        let rank = x.nearest(p.x) * y.count + y.nearest(p.y);
        ordered.push((rank, p.x, p.y, index, hit));
    }
    let mut targets = homes.to_vec();
    if !any_hit {
        return Some(targets);
    }

    // Only the suffix of a packed run after a collision participates in the
    // cascade. A hole ends a run. Unrelated custom placements stay anchored.
    ordered.sort_unstable();
    let mut cascade = None;
    let mut moving = Vec::new();
    for (rank, px, py, index, hit) in ordered {
        let slot = grid.point(rank);
        let aligned = slot.x == px && slot.y == py;
        if hit || (aligned && cascade == Some(rank)) {
            moving.push((rank, index));
            if aligned {
                cascade = Some(rank + 1);
            }
        } else {
            grid.hold(homes[index]);
        }
    }

    // The reverse pass bounds each destination so there is always space for
    // every later icon. At the bottom of the last column this permits a
    // backward spill into the nearest holes, without reversing icon order.
    let mut limit = grid.len;
    for (preferred, _) in moving.iter_mut().rev() {
        limit = grid.free(limit - 1, false)?;
        *preferred = (*preferred).min(limit);
    }
    let mut next = 0;
    for (preferred, index) in moving {
        let destination = grid.free(preferred.max(next), true)?;
        targets[index] = grid.point(destination);
        next = destination + 1;
    }
    Some(targets)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: i32, y: i32) -> POINT {
        POINT { x, y }
    }

    fn r(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    fn layout(homes: &[POINT], cards: &[RECT]) -> Vec<POINT> {
        plan(r(0, 0, 40, 40), p(10, 10), homes, cards).unwrap()
    }

    #[test]
    fn dense_grid_flows_down_around_a_card_then_into_the_next_column() {
        let homes = [p(0, 0), p(0, 10), p(0, 20), p(0, 30), p(10, 0), p(10, 10)];
        let cards = [r(0, 10, 20, 30)];
        assert_eq!(
            layout(&homes, &cards),
            [p(0, 0), p(0, 30), p(10, 0), p(10, 30), p(20, 0), p(20, 10)]
        );
    }

    #[test]
    fn holes_stop_the_cascade_and_a_custom_home_holds_every_cell_it_spans() {
        // This off-grid icon straddles columns zero and one, rows two and three.
        let homes = [p(5, 24), p(0, 0), p(0, 10), p(20, 0)];
        assert_eq!(
            layout(&homes, &[r(0, 0, 10, 10)]),
            [p(5, 24), p(0, 10), p(10, 0), p(20, 0)]
        );
        let sparse = [p(0, 0), p(0, 20), p(0, 30), p(10, 0)];
        assert_eq!(
            layout(&sparse, &[r(0, 0, 10, 20)]),
            [p(10, 10), p(0, 20), p(0, 30), p(10, 0)]
        );
    }

    #[test]
    fn clipped_custom_home_uses_real_footprint_and_restores_exactly() {
        let homes = [p(18, 14), p(0, 0), p(0, 10), p(0, 20)];
        // A tiny overlap hits the actual icon but misses its nearest grid slot.
        assert_eq!(
            layout(&homes, &[r(18, 14, 19, 15)]),
            [p(20, 10), p(0, 0), p(0, 10), p(0, 20)]
        );
        assert_eq!(layout(&homes, &[r(28, 14, 38, 24)]), homes);
        assert_eq!(layout(&homes, &[]), homes);
    }

    #[test]
    fn dominant_grid_phase_survives_a_leading_outlier_and_different_dpi_axes() {
        let homes = [p(49, 50), p(2, 3), p(2, 27), p(20, 3)];
        let result = plan(r(0, 0, 90, 96), p(18, 24), &homes, &[r(2, 3, 20, 27)]);
        assert_eq!(result.unwrap(), [p(49, 50), p(2, 27), p(2, 51), p(20, 3)]);
    }

    #[test]
    fn negative_monitor_and_small_edge_bleed_keep_the_original_phase() {
        let work = r(-1920, -1080, -1866, -1008);
        let homes = [p(-1922, -1083), p(-1922, -1059), p(-1922, -1035)];
        let cards = [r(-2000, -1100, -1904, -1059), r(10, 10, 50, 50)];
        assert_eq!(
            plan(work, p(18, 24), &homes, &cards).unwrap(),
            [p(-1922, -1059), p(-1922, -1035), p(-1904, -1083)]
        );
        assert_eq!(plan(work, p(18, 24), &homes, &cards[1..]).unwrap(), homes);
    }

    #[test]
    fn last_column_can_use_earlier_holes_without_reversing_a_run() {
        let homes = [p(0, 0), p(30, 10), p(30, 20), p(30, 30)];
        assert_eq!(
            layout(&homes, &[r(30, 10, 40, 30)]),
            [p(0, 0), p(20, 30), p(30, 0), p(30, 30)]
        );
    }

    #[test]
    fn explorer_enumeration_order_and_overlapping_card_order_do_not_matter() {
        let homes = [p(0, 10), p(20, 20), p(0, 0), p(10, 30), p(20, 10)];
        let cards = [r(0, 10, 20, 25), r(10, 15, 29, 30)];
        let expected = layout(&homes, &cards);
        let mut reversed = homes;
        reversed.reverse();
        let mut actual = layout(&reversed, &[cards[1], cards[0], cards[0]]);
        actual.reverse();
        assert_eq!(actual, expected);
        assert_eq!(layout(&actual, &cards), expected);
    }

    #[test]
    fn invalid_or_ambiguous_snapshots_never_yield_partial_plans() {
        let work = r(0, 0, 40, 40);
        let pitch = p(10, 10);
        assert_eq!(plan(work, pitch, &[], &[work]), Some(vec![]));
        assert!(plan(work, pitch, &[p(0, 0)], &[work]).is_none());
        assert!(plan(work, p(0, 1), &[p(0, 0)], &[]).is_none());
        assert!(plan(work, p(1, -1), &[], &[]).is_none());
        assert!(plan(r(10, 10, 10, 20), pitch, &[], &[]).is_none());
        assert!(plan(work, pitch, &[], &[r(1, 1, 0, 1)]).is_none());
        assert!(plan(work, pitch, &[p(0, 0), p(0, 0)], &[]).is_none());
        assert!(plan(work, pitch, &[p(1, 1), p(10, 10)], &[]).is_none());
        assert!(plan(work, pitch, &[p(-10, 0)], &[]).is_none());
        assert!(plan(work, pitch, &[p(40, 0)], &[]).is_none());
    }

    #[test]
    fn wide_coordinates_do_not_overflow_or_materialize_unused_slots() {
        let work = r(i32::MIN, 0, i32::MAX, 1);
        let homes = [p(i32::MIN, 0)];
        let cards = [r(i32::MIN, 0, i32::MAX - 1, 1)];
        assert_eq!(
            plan(work, p(1, 1), &homes, &cards).unwrap(),
            [p(i32::MAX - 1, 0)]
        );
    }

    #[test]
    fn exhaustive_two_by_three_grid_checks_capacity_and_no_collisions() {
        let work = r(0, 0, 20, 30);
        let pitch = p(10, 10);
        let slot = |n| p((n / 3) * 10, (n % 3) * 10);
        for occupied in 0u32..64 {
            let homes: Vec<_> = (0..6)
                .filter(|&n| occupied & (1 << n) != 0)
                .map(slot)
                .collect();
            for blocked in 0u32..64 {
                let cards: Vec<_> = (0..6)
                    .filter(|&n| blocked & (1 << n) != 0)
                    .map(slot)
                    .map(|h| r(h.x, h.y, h.x + 10, h.y + 10))
                    .collect();
                let result = plan(work, pitch, &homes, &cards);
                assert_eq!(result.is_some(), homes.len() + cards.len() <= 6);
                if let Some(points) = result {
                    assert_eq!(points.len(), homes.len());
                    if occupied & blocked == 0 {
                        assert_eq!(points, homes);
                    }
                    let mut used = blocked;
                    for pos in points {
                        let n = (0..6).find(|&n| slot(n) == pos).unwrap();
                        assert_eq!(used & (1 << n), 0);
                        used |= 1 << n;
                    }
                }
            }
        }
    }
}
