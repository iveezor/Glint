//! Native 422 × 478 DIP page inside the existing Quick settings pill.
use super::{Phone, Snapshot, Stage, Tap};
use crate::{
    model::{Action, State},
    paint::*,
    quick::{Command, Page},
    ui::Hits,
};
const CYAN: u32 = 0xffa1dbff;
const MINT: u32 = 0xff97f0ce;
const PHONE: &str = "\u{e8ea}";
const DOWN: &str = "\u{e896}";
const UP: &str = "\u{e898}";
const CLOSE: &str = "\u{e711}";

fn tap(act: Tap) -> Action {
    Action::Control(Command::Transfer(act))
}
fn bytes(size: u64) -> String {
    let mut n = size as f64;
    for unit in ["B", "KB", "MB", "GB", "TB"] {
        let limit = if unit == "B" { 1000. } else { 999.5 };
        if n < limit || unit == "TB" {
            return if unit == "B" || n >= 99.95 {
                format!("{n:.0} {unit}")
            } else {
                format!("{n:.1} {unit}")
            };
        }
        n /= 1000.;
    }
    String::new()
}

struct PageArt<'a, 'b> {
    c: &'a Canvas<'b>,
    hits: &'a mut Hits,
}
impl PageArt<'_, '_> {
    fn button(&mut self, rect: Box2, title: &str, action: Action, primary: bool) {
        let c = self.c;
        if primary {
            c.gradient(rect, 15., &[(0., 0xffb6e4ff), (1., 0xff8acbff)]);
        } else {
            tile_surface(c, rect, 15.);
        }
        c.mid(title, rect, 15, if primary { 0xff122438 } else { WHITE });
        self.hits.push((rect, action));
    }
    fn small(&mut self, r: Box2, icon: &str, act: Tap) {
        self.c.sym(icon, r, 14, DIM);
        self.hits.push((r, tap(act)));
    }
    fn idle(&mut self, s: &Snapshot, disabled: bool) {
        let c = self.c;
        let r = b(16., 63., 390., 177.);
        tile_surface(c, r, 23.);
        c.reflection(r, 23., (211., 88.), (185., 136.), 0x415793dc);
        for (x, g, tint) in [(139., "\u{e7f8}", CYAN), (231., PHONE, MINT)] {
            c.fill(b(x, 86., 52., 52.), 18., 0x13ffffff);
            c.border(b(x, 86., 52., 52.), 18., 0x24ffffff, 1.);
            c.sym(g, b(x, 86., 52., 52.), 26, tint);
        }
        for i in 0..3 {
            c.fill(b(199. + i as f32 * 10., 110., 4., 4.), 2., CYAN);
        }
        c.mid("Share files nearby", b(22., 150., 378., 34.), 22, WHITE);
        c.mid(
            "Connect both devices to the same trusted Wi-Fi.",
            b(20., 185., 382., 24.),
            14,
            DIM,
        );
        c.mid(
            "No app or account needed.",
            b(20., 205., 382., 23.),
            14,
            DIM,
        );
        for (y, g, title, sub) in [
            (
                247.,
                DOWN,
                "Receive on this PC",
                "Files go straight to Downloads.",
            ),
            (
                303.,
                UP,
                "Send to your phone",
                "Only files you choose are shared.",
            ),
        ] {
            c.sym(g, b(20., y, 46., 53.), 20, CYAN);
            c.bold(title, b(71., y + 2., 312., 25.), 15, WHITE);
            c.text(sub, b(71., y + 24., 312., 23.), 14, DIM);
        }
        c.mid(
            if s.message.is_empty() {
                "Allow Glint only on networks you trust."
            } else {
                &s.message
            },
            b(17., 364., 388., 35.),
            13,
            if s.message.is_empty() { DIM } else { GOLD },
        );
        self.button(
            b(16., 410., 123., 49.),
            "Network",
            Action::Open(Page::Phone.windows()),
            false,
        );
        if disabled {
            c.mid(
                "Enable Phone Bridge in Studio",
                b(149., 410., 257., 49.),
                14,
                GOLD,
            );
        } else if s.stage == Stage::Starting {
            c.mid("Connecting…", b(149., 410., 257., 49.), 15, CYAN);
        } else {
            self.button(
                b(149., 410., 257., 49.),
                "Show QR code",
                tap(Tap::Start),
                true,
            );
        }
    }
    fn scan(&mut self, s: &Snapshot) {
        let c = self.c;
        c.mid(
            "Scan with your phone’s camera",
            b(16., 59., 390., 32.),
            17,
            WHITE,
        );
        if let Some(q) = &s.qr {
            // Snap the square modules to device pixels, with a four-module
            // quiet zone inside the solid white card, at every monitor scale.
            let n = q.size();
            let scale = c.pixel_scale();
            let k = (211. * scale / (n + 8) as f32).floor().max(1.);
            let x0 = (211. * scale - n as f32 * k * 0.5).round();
            let y0 = (208. * scale - n as f32 * k * 0.5).round();
            c.fill(b(102., 99., 218., 218.), 19., 0xffffffff);
            for y in 0..n {
                let mut i = 0;
                while i < n {
                    if !q.get_module(i, y) {
                        i += 1;
                        continue;
                    }
                    let from = i;
                    while i < n && q.get_module(i, y) {
                        i += 1;
                    }
                    c.fill(
                        b(
                            (x0 + from as f32 * k) / scale,
                            (y0 + y as f32 * k) / scale,
                            (i - from) as f32 * k / scale,
                            k / scale,
                        ),
                        0.,
                        0xff101722,
                    );
                }
            }
        }
        c.mid(
            &format!(
                "{}    ·    {}:{:02}",
                s.network,
                s.seconds / 60,
                s.seconds % 60
            ),
            b(16., 320., 390., 29.),
            14,
            CYAN,
        );
        c.mid(
            "Keep this code private. Check the numbers next.",
            b(14., 347., 394., 23.),
            13,
            DIM,
        );
        c.mid(
            "If the page won’t load, check Wi-Fi and Firewall.",
            b(14., 368., 394., 23.),
            13,
            DIM,
        );
        if s.alternatives {
            self.button(
                b(16., 407., 203., 51.),
                "Switch network",
                tap(Tap::Switch),
                false,
            );
        } else {
            self.button(
                b(16., 407., 203., 51.),
                "Network settings",
                Action::Open(Page::Phone.windows()),
                false,
            );
        }
        self.button(b(228., 407., 178., 51.), "Cancel", tap(Tap::Stop), false);
    }
    fn confirm(&mut self, s: &Snapshot) {
        let c = self.c;
        let r = b(16., 65., 390., 270.);
        tile_surface(c, r, 22.);
        c.reflection(r, 22., (211., 90.), (188., 150.), 0x3663bdff);
        c.sym(PHONE, b(177., 87., 68., 60.), 37, CYAN);
        c.mid(
            &format!("Connect this {}?", s.device),
            b(22., 149., 378., 34.),
            22,
            WHITE,
        );
        c.mid(
            "Only allow if both screens show this code.",
            b(22., 184., 378., 28.),
            15,
            DIM,
        );
        let code = format!("{:06}", s.code);
        c.mid(
            &format!("{}  {}", &code[..3], &code[3..]),
            b(27., 221., 368., 61.),
            38,
            MINT,
        );
        c.mid(&s.network, b(20., 287., 382., 24.), 14, DIM);
        c.mid(
            "Your phone can save files to Downloads.",
            b(16., 350., 390., 29.),
            14,
            DIM,
        );
        self.button(b(16., 403., 183., 54.), "Decline", tap(Tap::Stop), false);
        if s.online {
            self.button(
                b(209., 403., 197., 54.),
                "Allow",
                tap(Tap::Allow(s.code)),
                true,
            );
        } else {
            c.mid("Reconnecting…", b(209., 403., 197., 54.), 14, GOLD);
        }
    }
    fn connected(&mut self, phone: &Phone) {
        let s = &phone.view;
        let c = self.c;
        let r = b(16., 62., 390., 70.);
        tile_surface(c, r, 19.);
        let accent = if s.online { MINT } else { GOLD };
        c.sym(PHONE, b(20., 62., 56., 70.), 26, accent);
        c.bold(s.device, b(76., 71., 192., 27.), 17, WHITE);
        c.text(
            if s.online {
                "Connected locally"
            } else {
                "Reconnecting…"
            },
            b(76., 96., 192., 24.),
            14,
            accent,
        );
        let stop = b(282., 76., 112., 42.);
        c.fill(stop, 14., TILE);
        c.mid("Disconnect", stop, 14, WHITE);
        self.hits.push((stop, tap(Tap::Stop)));

        if let Some(p) = &s.progress {
            let frac = (p.done as f64 / p.size.max(1) as f64) as f32;
            c.sym(
                if p.receiving { DOWN } else { UP },
                b(17., 146., 36., 30.),
                17,
                CYAN,
            );
            c.bold(&p.name, b(57., 145., 294., 31.), 15, WHITE);
            self.small(b(362., 141., 42., 40.), CLOSE, Tap::Cancel(p.id));
            c.fill(b(23., 183., 376., 6.), 3., HOVER);
            if frac > 0. {
                c.fill(b(23., 183., (376. * frac).max(4.), 6.), 3., CYAN);
            }
            let detail = if p.rate > 0 {
                format!(
                    "{} of {}   ·   {}/s",
                    bytes(p.done),
                    bytes(p.size),
                    bytes(p.rate)
                )
            } else {
                format!("{} of {}", bytes(p.done), bytes(p.size))
            };
            c.text(&detail, b(23., 195., 301., 25.), 13, DIM);
            c.right(
                &format!("{:.0}%", frac * 100.),
                b(323., 195., 76., 25.),
                13,
                CYAN,
            );
        } else {
            c.bold(
                &format!("{} received     ·     {} sent", s.received, s.sent),
                b(24., 149., 375., 29.),
                17,
                WHITE,
            );
            c.text(
                if s.text_offer.is_some() {
                    "Review incoming text in Studio › Phone Bridge."
                } else if s.message.is_empty() {
                    "For text, open Studio › Phone Bridge."
                } else {
                    &s.message
                },
                b(24., 178., 375., 30.),
                14,
                DIM,
            );
        }
        c.bold("Shared with phone", b(24., 225., 224., 31.), 15, WHITE);
        if s.offers.len() > 2 {
            self.small(b(291., 221., 34., 37.), "\u{e76b}", Tap::Turn(-1));
            c.mid(
                &format!("{}/{}", phone.offset / 2 + 1, s.offers.len().div_ceil(2)),
                b(324., 221., 44., 37.),
                13,
                DIM,
            );
            self.small(b(369., 221., 34., 37.), "\u{e76c}", Tap::Turn(1));
        }
        let rows = b(16., 262., 390., 111.);
        tile_surface(c, rows, 18.);
        if s.offers.is_empty() {
            c.sym("\u{e8b7}", b(188., 276., 46., 39.), 23, CYAN);
            c.mid(
                "Choose files to make them available here.",
                b(22., 316., 378., 35.),
                14,
                DIM,
            );
        }
        for (i, (id, name, size)) in s.offers.iter().skip(phone.offset).take(2).enumerate() {
            let y = 262. + 55. * i as f32;
            if i != 0 {
                c.line(34., y, 388., y, 0x20ffffff, 1.);
            }
            c.sym("\u{e8a5}", b(22., y, 46., 55.), 19, CYAN);
            c.bold(name, b(68., y + 5., 282., 24.), 14, WHITE);
            c.text(&bytes(*size), b(68., y + 27., 228., 21.), 13, DIM);
            self.small(b(357., y + 5., 43., 45.), CLOSE, Tap::Remove(*id));
        }
        c.mid(
            "Disconnects after 15 minutes of inactivity",
            b(16., 375., 390., 30.),
            13,
            FAINT,
        );
        self.button(
            b(16., 411., 163., 49.),
            "Downloads",
            tap(Tap::Downloads),
            false,
        );
        self.button(
            b(188., 411., 218., 49.),
            "Choose files",
            tap(Tap::Choose),
            true,
        );
    }
}
pub fn draw(c: &Canvas, state: &State, hits: &mut Hits) {
    let phone = &state.quick.phone;
    let s = &phone.view;
    let mut art = PageArt { c, hits };
    match s.stage {
        Stage::Idle | Stage::Starting => art.idle(s, phone.disabled),
        Stage::Scan => art.scan(s),
        Stage::Confirm => art.confirm(s),
        Stage::Paired => art.connected(phone),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn byte_units_advance_before_rounding_to_thousand() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(999), "999 B");
        assert_eq!(bytes(1_000), "1.0 KB");
        assert_eq!(bytes(99_949), "99.9 KB");
        assert_eq!(bytes(99_950), "100 KB");
        assert_eq!(bytes(999_499), "999 KB");
        assert_eq!(bytes(999_500), "1.0 MB");
        assert_eq!(bytes(999_999), "1.0 MB");
        assert_eq!(bytes(1_000_000), "1.0 MB");
    }
}
