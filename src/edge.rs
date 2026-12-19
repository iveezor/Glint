//! Passive edge sensing. There is no invisible window over the underlying app.
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Edge {
    since: Option<(bool, Instant)>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Change {
    Show,
    Hide,
    Wait,
}

#[derive(Clone, Copy)]
pub struct Pointer {
    pub in_span: bool,
    pub bottom: f32,
    pub lift: f32,
    pub pressed: bool,
}
impl Edge {
    pub fn reset(&mut self) {
        self.since = None;
    }

    pub fn check(&mut self, now: Instant, tucked: bool, p: Pointer) -> Change {
        // The retention zone includes the spaces between pills and the path
        // up to a raised dock. The reveal zone is much shallower.
        let near = p.in_span && (-2.0..=p.lift + 64.).contains(&p.bottom);
        let trigger = p.in_span && (-2.0..=12.).contains(&p.bottom);
        if p.pressed || (if tucked { !trigger } else { near }) {
            self.reset();
            return Change::Wait;
        }
        let since = match self.since {
            Some((was_tucked, since)) if was_tucked == tucked => since,
            _ => {
                self.since = Some((tucked, now));
                now
            }
        };
        let delay = Duration::from_millis(if tucked { 36 } else { 410 });
        if now.saturating_duration_since(since) < delay {
            return Change::Wait;
        }
        self.reset();
        if tucked {
            Change::Show
        } else {
            Change::Hide
        }
    }
}
#[cfg(test)]
mod tests {
    use super::{Change::*, *};
    const AT_EDGE: Pointer = Pointer {
        in_span: true,
        bottom: 7.,
        lift: 0.,
        pressed: false,
    };
    #[test]
    fn requires_intent_and_never_interrupts_a_drag() {
        let mut e = Edge::default();
        let t = Instant::now();
        let step = |n| t + Duration::from_millis(n);
        assert_eq!(e.check(t, true, AT_EDGE), Wait);
        assert_eq!(
            e.check(
                step(20),
                true,
                Pointer {
                    bottom: 16.,
                    ..AT_EDGE
                }
            ),
            Wait
        );
        assert_eq!(e.check(step(50), true, AT_EDGE), Wait);
        assert_eq!(
            e.check(
                step(150),
                true,
                Pointer {
                    pressed: true,
                    ..AT_EDGE
                }
            ),
            Wait
        );
        assert_eq!(e.check(step(230), true, AT_EDGE), Wait);
        assert_eq!(e.check(step(280), true, AT_EDGE), Show);
    }
    #[test]
    fn preserves_bridge_and_restarts_grace_on_return() {
        let mut e = Edge::default();
        let t = Instant::now();
        let step = |n| t + Duration::from_millis(n);
        let away = Pointer {
            in_span: false,
            ..AT_EDGE
        };
        assert_eq!(e.check(t, false, away), Wait);
        assert_eq!(
            e.check(
                step(400),
                false,
                Pointer {
                    bottom: 116.,
                    lift: 78.,
                    ..AT_EDGE
                }
            ),
            Wait
        );
        assert_eq!(e.check(step(500), false, away), Wait);
        assert_eq!(e.check(step(800), false, away), Wait);
        assert_eq!(e.check(step(920), false, away), Hide);
        assert_eq!(e.check(step(990), true, away), Wait);
    }
    #[test]
    fn today_stays_visible_even_at_the_top_of_a_wrapped_rail() {
        for pins in [6, 25, 50] {
            let l = crate::model::Layout::new(1440., 807., crate::model::Mode::Bar).with_pins(pins);
            let mut e = Edge::default();
            let t = Instant::now();
            let p = Pointer {
                bottom: 818. - l.media.y,
                lift: l.hover_lift(),
                ..AT_EDGE
            };
            assert_eq!(e.check(t, false, p), Wait);
            assert_eq!(e.check(t + Duration::from_secs(1), false, p), Wait);
        }
    }

    #[test]
    fn tucked_state_change_resets_dwell_timer() {
        let mut e = Edge::default();
        let t = Instant::now();
        let step = |n| t + Duration::from_millis(n);
        let away = Pointer {
            in_span: false,
            ..AT_EDGE
        };
        assert_eq!(e.check(t, false, away), Wait);
        // Flipping tucked mid-dwell must restart the timer rather than firing immediately.
        assert_eq!(e.check(step(100), true, AT_EDGE), Wait);
        assert_eq!(e.check(step(120), true, AT_EDGE), Wait);
        assert_eq!(e.check(step(140), true, AT_EDGE), Show);
        // Backward timestamp must never panic.
        assert_eq!(e.check(t, false, away), Wait);
    }
}
