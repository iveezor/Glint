//! The compact notice and the detail in Today use the same notification.
//! Never activate the dock on arrival. Never take a menu out from under the mouse.
use super::*;
use notifications::{Access, Notice};
use std::collections::VecDeque;

pub const EXPIRE: usize = 17;
pub const CLEAR: usize = 18;
pub const PENDING: usize = 19;
const HOLD_MS: u32 = 5800;

// The visible notice counts against the cap. A privacy transition can always
// put it back at the front without evicting another unread message.
fn enqueue(queue: &mut VecDeque<Notice>, current: Option<&Notice>, n: Notice) -> bool {
    if queue.len() + usize::from(current.is_some()) >= notifications::CAPACITY
        || current.is_some_and(|v| v.id == n.id)
        || queue.iter().any(|v| v.id == n.id)
    {
        return false;
    }
    queue.push_back(n);
    true
}

fn pause(queue: &mut VecDeque<Notice>, current: &mut Option<Notice>) {
    queue.retain(|n| n.id.is_some());
    if let Some(n) = current.take().filter(|n| n.id.is_some()) {
        queue.push_front(n);
    }
}

fn expired(queue: &mut VecDeque<Notice>, current: Option<&Notice>) -> bool {
    queue.retain(|n| n.id.is_some());
    current.is_some_and(|n| n.id.is_none())
}
pub fn dismiss_at(a: Box2) -> Box2 {
    b(a.x + a.w - 39., a.y + 5., 32., a.h - 10.)
}
fn mark(c: &Canvas, n: &Notice, a: Box2) {
    if n.logo.w > 0 {
        c.rounded_image(&n.logo, a, a.w * 0.3);
    } else {
        let timer = n.id.is_none();
        let tint = if timer { GOLD } else { BLUE };
        c.fill(a, a.w * 0.5, (tint & 0xffffff) | 0x26_000000);
        c.sym(if timer { "\u{e916}" } else { "\u{ea8f}" }, a, 15, tint);
    }
}
fn compact(c: &Canvas, n: &Notice) {
    let a = b(0., 0., c.w, c.h);
    let timer = n.id.is_none();
    c.reflection(
        a,
        21.,
        (12., 28.),
        (85., 53.),
        if timer { 0x2dffb857 } else { 0x29539eff },
    );
    mark(c, n, b(9., 7., 28., 28.));
    let app_width = c.label_width(&n.app, 14).ceil().clamp(21., 95.) + 2.;
    c.bold(&n.app, b(46., 0., app_width, 41.), 14, WHITE);
    let x = 52. + app_width;
    c.text(&n.title, b(x, 0., c.w - 37. - x, 41.), 13, 0xffd4dae5);
    let end = dismiss_at(a);
    c.fill(inset(end, 5.), 11., 0x11ffffff);
    c.sym("\u{e711}", end, 10, DIM);
}
pub fn detail(c: &Canvas, n: &Notice, a: Box2, h: &mut ui::Hits) {
    mark(c, n, b(a.x + 12., a.y + 10., 29., 29.));
    let x = a.x + 51.;
    let label = n.id.is_some() && !n.body.is_empty();
    let w = (a.w - 87.).max(0.);
    let tag = if label {
        (c.label_width(&n.app, 11).ceil() + 3.).min(92.)
    } else {
        0.
    };
    c.bold(
        if n.body.is_empty() { &n.app } else { &n.title },
        b(x, a.y + 4., (w - tag - 6.).max(0.), 21.),
        14,
        WHITE,
    );
    c.text(
        if n.body.is_empty() { &n.title } else { &n.body },
        b(x, a.y + 23., w, 21.),
        13,
        DIM,
    );
    if n.id.is_some() {
        if label {
            c.right(&n.app, b(x + w - tag, a.y + 4., tag, 21.), 11, FAINT);
        }
        h.push((a, Action::Desktop(Tool::Notifications)));
    }
    let close = b(a.x + a.w - 31., a.y + 9., 28., 31.);
    c.sym("\u{e711}", close, 11, DIM);
    h.push((close, Action::HideNotice));
}
const ARRIVE_MS: i64 = 285;
const RETURN_MS: i64 = 340;
impl View {
    // Fade the greeting into the live track inside the existing clip. A real
    // alert already animating here owns the transition and must stay visible.
    pub fn retire_greeting(&mut self, state: &State) -> Result<()> {
        if !self.scene.motion || self.banner.is_some() || self.outgoing_banner.is_some() {
            return Ok(());
        }
        let old = self.scene.notice_layer(&self.media)?;
        self.scene.paint(&old, |c| ui::media(c, state))?;
        self.scene.label_motion(&old.node, true, 0)?;
        self.scene.label_motion(&old.node, false, RETURN_MS)?;
        self.outgoing_banner = Some(old);
        self.timer(CLEAR, RETURN_MS as u32 + 32);
        self.scene.label_motion(&self.media.content, false, 0)?;
        self.media.content.SetOffset(windows_numerics::Vector3 {
            X: 0.,
            Y: 7.,
            Z: 0.,
        })?;
        self.scene
            .label_motion(&self.media.content, true, RETURN_MS)
    }
    pub fn finish_banner(&mut self) -> Result<()> {
        self.cancel(CLEAR);
        if let Some(layer) = self.outgoing_banner.take() {
            layer.node.Parent()?.Children()?.Remove(&layer.node)?;
        }
        Ok(())
    }
    // Keep at most one retiring notice. A timer for an old label must never
    // remove a new alert, even if it arrives halfway through the return.
    fn retire_banner(&mut self, duration: i64) -> Result<()> {
        self.finish_banner()?;
        if let Some(layer) = self.banner.take() {
            if duration == 0 || !self.scene.motion {
                layer.node.Parent()?.Children()?.Remove(&layer.node)?;
            } else {
                self.scene.label_motion(&layer.node, false, duration)?;
                self.outgoing_banner = Some(layer);
                self.timer(CLEAR, duration as u32 + 32);
            }
        }
        Ok(())
    }
    pub fn clear_banner(&mut self) -> Result<()> {
        self.retire_banner(0)?;
        self.scene.label_motion(&self.media.content, true, 0)
    }
    pub fn show_banner(&mut self, n: &Notice) -> Result<()> {
        let layer = self.scene.notice_layer(&self.media)?;
        let res = (|| -> Result<()> {
            self.scene.paint(&layer, |c| compact(c, n))?;
            // A new notice during the return can reuse the retiring label's
            // remaining fade while the track reverses direction.
            if self.banner.is_some() {
                self.retire_banner(ARRIVE_MS)?;
            } else {
                self.scene
                    .label_motion(&self.media.content, false, ARRIVE_MS)?;
            }
            self.scene.label_motion(&layer.node, true, ARRIVE_MS)
        })();
        if let Err(err) = res {
            if let Ok(parent) = layer.node.Parent() {
                let _ = parent.Children().and_then(|c| c.Remove(&layer.node));
            }
            return Err(err);
        }
        self.banner = Some(layer);
        Ok(())
    }
}
impl App {
    pub fn toggle_notices(&mut self) -> Result<()> {
        if self.s.alerts && self.s.access == Access::Ask {
            if let Some(c) = &self.listener {
                if c.request().is_err() {
                    self.s.access = Access::Blocked;
                }
            }
            return Ok(());
        }
        self.s.alerts = !self.s.alerts;
        if !self.s.demo {
            let _ = shell::save(
                "notifications.txt",
                &[if self.s.alerts { "on" } else { "off" }.into()],
            );
        }
        if let Some(c) = &self.listener {
            c.switch(self.s.alerts);
        }
        if !self.s.alerts {
            self.pending.retain(|n| n.id.is_none());
            if self.pending.is_empty() {
                self.v.cancel(PENDING);
            }
            if self.s.toast.as_ref().is_some_and(|n| n.id.is_some()) {
                self.dismiss_notice()?;
                if self.s.toast.is_none() {
                    self.v.clear_banner()?;
                }
            }
        }
        Ok(())
    }
    fn clear_finished(&mut self) -> Result<()> {
        if std::mem::take(&mut self.s.finished) {
            self.v
                .scene
                .paint(&self.v.media, |c| ui::media(c, &self.s))?;
        }
        Ok(())
    }
    pub fn suspend_notice(&mut self) -> Result<()> {
        self.v.cancel(PENDING);
        self.v.cancel(EXPIRE);
        pause(&mut self.pending, &mut self.s.toast);
        self.v.clear_banner()?;
        self.clear_finished()?;
        if self.s.mode == Mode::Day {
            self.v.draw(&self.s)?;
        }
        Ok(())
    }
    pub fn dismiss_notice(&mut self) -> Result<()> {
        self.s.toast = None;
        if !self.pending.iter().any(|n| n.id.is_none()) {
            self.v.cancel(EXPIRE);
            self.clear_finished()?;
        }
        if !self.pending.is_empty() {
            self.present()?;
            if self.s.toast.is_some() {
                return Ok(());
            }
        }
        if self.v.banner.is_some() {
            self.v.retire_banner(RETURN_MS)?;
            self.v
                .scene
                .label_motion(&self.v.media.content, true, RETURN_MS)?;
        }
        if self.s.mode == Mode::Day {
            self.v.draw(&self.s)?;
        }
        Ok(())
    }
    pub fn receive(&mut self, n: Notice) -> Result<()> {
        let timer = n.id.is_none();
        if self.hidden
            || crate::focus::active(&self.s)
            || (!timer
                && (!self.s.alerts
                    || self.visit.is_some()
                    || (!self.s.demo
                        && (self.s.access != Access::Ready || !notifications::accepting()))))
        {
            if timer {
                self.clear_finished()?;
            }
            return Ok(());
        }
        if !enqueue(&mut self.pending, self.s.toast.as_ref(), n) {
            if timer && !self.pending.iter().any(|n| n.id.is_none()) {
                self.clear_finished()?;
            }
            return Ok(());
        }
        // The only short-lived alerts are Glint's own timer completions.
        // Count from arrival even when a menu or an unread message is in front.
        if timer {
            self.v.timer(EXPIRE, HOLD_MS);
        }
        if self.s.toast.is_none() && self.pending.len() == 1 {
            self.present()?;
        }
        Ok(())
    }
    pub fn present(&mut self) -> Result<()> {
        self.v.cancel(PENDING);
        let Some(front) = self.pending.front() else {
            return Ok(());
        };
        let timer = front.id.is_none();
        if self.s.toast.is_some()
            || self.hidden
            || (!timer && !self.s.alerts)
            || crate::focus::active(&self.s)
        {
            return Ok(());
        }
        if self.v.arrival.is_some()
            || (self.s.welcome && unsafe { !IsWindowVisible(self.v.hwnd).as_bool() })
            || self.v.fly.is_some()
            || self.visit.is_some()
            || self.expose.is_some()
            || self.v.peek.is_some()
            || !matches!(self.s.mode, Mode::Bar | Mode::Day)
            || (self.s.mode == Mode::Day
                && self.s.hot != Action::HideNotice
                && self
                    .v
                    .hits
                    .iter()
                    .any(|(r, action)| *action == self.s.hot && r.y < 430.))
        {
            // The regular dock poll retries when the menu is clear.
            return Ok(());
        }
        if !timer && !self.s.demo && (self.s.access != Access::Ready || !notifications::accepting())
        {
            return Ok(());
        }
        if self.v.tucked {
            self.wake(false)?;
        }
        let Some(n) = self.pending.front_mut() else {
            return Ok(());
        };
        if n.logo.w == 0 && n.id.is_some() {
            if let Some(source) = self
                .s
                .apps
                .iter()
                .find(|a| a.name.eq_ignore_ascii_case(&n.app) && a.image.w > 0)
            {
                n.logo = source.image.clone();
            }
        }
        self.v.show_banner(n)?;
        self.s.toast = self.pending.pop_front();
        if self.s.mode == Mode::Day {
            self.v.draw(&self.s)?;
        }
        Ok(())
    }
    pub fn expire_notice(&mut self) -> Result<()> {
        self.v.cancel(EXPIRE);
        if expired(&mut self.pending, self.s.toast.as_ref()) {
            return self.dismiss_notice();
        }
        self.clear_finished()
    }
    pub fn withdraw(&mut self, id: notifications::Stamp) -> Result<()> {
        // Notification Center removal (including Windows' automatic expiry)
        // is not a click on Glint's close button. Only react to privacy loss.
        if self.s.toast.as_ref().is_some_and(|n| n.id == Some(id))
            && !self.s.demo
            && !notifications::accepting()
        {
            self.suspend_notice()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notifications::Stamp;

    fn app(id: u32) -> Notice {
        Notice {
            id: Some(Stamp(id, 10)),
            ..Notice::timer(false)
        }
    }

    #[test]
    fn visible_message_is_not_overwritten_and_suspension_preserves_order() {
        let mut current = Some(app(1));
        let mut queue = VecDeque::new();
        assert!(!enqueue(&mut queue, current.as_ref(), app(1)));
        assert!(enqueue(&mut queue, current.as_ref(), app(2)));
        assert!(!enqueue(&mut queue, current.as_ref(), app(2)));
        assert!(enqueue(&mut queue, current.as_ref(), app(3)));
        assert!(!expired(&mut queue, current.as_ref()));
        pause(&mut queue, &mut current);
        pause(&mut queue, &mut current);
        assert!(current.is_none());
        for id in 1..=3 {
            assert_eq!(queue.pop_front().unwrap().id, Some(Stamp(id, 10)));
        }
        assert!(queue.is_empty());
    }

    #[test]
    fn completion_expiry_cannot_remove_a_visible_or_waiting_app() {
        let mut queue = VecDeque::from([Notice::timer(false), app(2)]);
        assert!(!expired(&mut queue, Some(&app(1))));
        assert_eq!(queue.len(), 1);
        assert!(expired(&mut queue, Some(&Notice::timer(true))));
        assert_eq!(queue.front().unwrap().id, Some(Stamp(2, 10)));
        let mut current = Some(Notice::timer(true));
        pause(&mut queue, &mut current);
        assert!(current.is_none());
        assert_eq!(queue.len(), 1);
    }

    #[test]
    fn full_queue_preserves_oldest_unread_and_current_during_suspension() {
        let mut queue = VecDeque::new();
        let mut current = Some(app(0));
        for id in 1..notifications::CAPACITY {
            assert!(enqueue(&mut queue, current.as_ref(), app(id as u32)));
        }
        assert!(!enqueue(&mut queue, current.as_ref(), app(99)));
        pause(&mut queue, &mut current);
        assert_eq!(queue.len(), notifications::CAPACITY);
        assert_eq!(queue.front().unwrap().id, Some(Stamp(0, 10)));
        assert!(!enqueue(&mut queue, None, app(100)));
    }
}
