//! Local calendar arithmetic. The calendar never modifies the system clock
//! and does not require network or calendar-account access.
use crate::{
    desktop::Tool,
    model::{Action, Mode, State, DAYS, MONTHS},
    paint::*,
    ui::Hits,
};
use windows::Win32::Foundation::SYSTEMTIME;

pub const WIDTH: f32 = 388.;
pub const HEIGHT: f32 = 536.;
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Date {
    pub year: i32,
    pub month: i32,
    pub day: i32,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Change {
    Month(i32),
    Days(i32),
    Pick(Date),
    Today,
}

impl From<SYSTEMTIME> for Date {
    fn from(t: SYSTEMTIME) -> Self {
        Self {
            year: i32::from(t.wYear),
            month: i32::from(t.wMonth),
            day: i32::from(t.wDay),
        }
    }
}
impl Date {
    fn length(self) -> i32 {
        match self.month {
            2 if self.year % 400 == 0 || (self.year % 4 == 0 && self.year % 100 != 0) => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        }
    }
    fn month(self, by: i32) -> Self {
        let n = (self.year * 12 + self.month - 1 + by).clamp(1601 * 12, 9999 * 12 + 11);
        let mut next = Self {
            year: n / 12,
            month: n % 12 + 1,
            day: self.day,
        };
        next.day = next.day.min(next.length());
        next
    }
    // Gregorian ordinal. January 1 of year 1 was a Monday.
    fn serial(self) -> i32 {
        let y = self.year - 1;
        y * 365 + y / 4 - y / 100
            + y / 400
            + (1..self.month)
                .map(|month| Self { month, ..self }.length())
                .sum::<i32>()
            + self.day
    }
    fn shift(self, by: i32) -> Self {
        let mut d = self;
        for _ in 0..by.unsigned_abs() {
            if by > 0 {
                if d.day == d.length() {
                    if d.year == 9999 && d.month == 12 {
                        break;
                    }
                    d = d.month(1);
                    d.day = 1;
                } else {
                    d.day += 1
                }
            } else if d.day == 1 {
                if d.year == 1601 && d.month == 1 {
                    break;
                }
                d = d.month(-1);
                d.day = d.length();
            } else {
                d.day -= 1
            }
        }
        d
    }
    pub fn change(&mut self, change: Change, now: SYSTEMTIME) {
        *self = match change {
            Change::Days(n) => self.shift(n),
            Change::Month(n) => self.month(n),
            Change::Pick(d) => d,
            Change::Today => now.into(),
        }
    }
    fn is_today(self, visible: Date, today: Date) -> bool {
        self == today && self.year == visible.year && self.month == visible.month
    }
    fn month_name(self) -> &'static str {
        MONTHS[(self.month - 1) as usize]
    }
    fn cells(self) -> [Option<Date>; 42] {
        let start = Self { day: 1, ..self };
        let first = start.serial() % 7;
        std::array::from_fn(|i| {
            let by = i as i32 - first;
            let d = start.shift(by);
            (d.serial() == start.serial() + by).then_some(d)
        })
    }
}
pub fn draw(c: &Canvas, s: &State, h: &mut Hits) {
    let date = s.calendar;
    let today = Date::from(s.now);
    let delta = date.serial() - today.serial();
    let sub = match delta {
        0 => "Today".to_string(),
        1 => "Tomorrow".to_string(),
        -1 => "Yesterday".to_string(),
        2.. => format!("In {delta} days"),
        _ => format!("{} days ago", -delta),
    };
    c.text(
        &format!(
            "{}, {} {}",
            DAYS[usize::from(s.now.wDayOfWeek)],
            today.month_name(),
            today.day
        ),
        b(134., 15., 170., 39.),
        14,
        DIM,
    );
    for (x, g, action) in [
        (309., "\u{e713}", Action::Open("ms-settings:dateandtime")),
        (346., "\u{e711}", Action::Dismiss),
    ] {
        let a = b(x, 14., 32., 36.);
        c.sym(g, a, 15, WHITE);
        h.push((a, action));
    }
    let panel = b(14., 63., 360., 334.);
    tile_surface(c, panel, 19.);
    c.bold(
        &format!("{} {}", date.month_name(), date.year),
        b(30., 71., 177., 39.),
        18,
        WHITE,
    );
    let today_button = b(211., 77., 69., 28.);
    c.fill(today_button, 14., 0x2474caff);
    c.mid("Today", today_button, 13, 0xffc5ebff);
    h.push((today_button, Action::Date(Change::Today)));
    for (x, step, g) in [(288., -1, "\u{e76b}"), (329., 1, "\u{e76c}")] {
        let r = b(x, 74., 34., 34.);
        c.sym(g, r, 14, WHITE);
        h.push((r, Action::Date(Change::Month(step))));
    }
    for (i, d) in DAYS.iter().enumerate() {
        c.mid(d, b(26. + 48. * i as f32, 114., 48., 25.), 12, FAINT);
    }
    for (j, day) in date.cells().iter().enumerate() {
        let Some(d) = *day else { continue };
        let r = b(
            30. + 48. * (j % 7) as f32,
            143. + 41. * (j / 7) as f32,
            40.,
            39.,
        );
        let disk = b(r.x + 3., r.y + 2.5, 34., 34.);
        let col = if d.is_today(date, today) {
            c.fill(disk, 17., 0xff97ccff);
            0xff0b2948
        } else if !s.browsing_month && d == date {
            c.border(disk, 17., 0xff8bd4ff, 1.3);
            0xffabe1ff
        } else if d.month != date.month {
            0xff91a8c3
        } else {
            WHITE
        };
        c.mid(&d.day.to_string(), r, 14, col);
        h.push((r, Action::Date(Change::Pick(d))));
    }
    if s.browsing_month {
        c.text("Choose a day", b(23., 403., 266., 33.), 14, DIM);
        c.right(
            &format!("{} days", date.length()),
            b(266., 403., 97., 33.),
            13,
            FAINT,
        );
    } else {
        c.bold(
            &format!(
                "{}  {} {}",
                DAYS[(date.serial() % 7) as usize],
                date.month_name(),
                date.day
            ),
            b(23., 403., 221., 33.),
            14,
            WHITE,
        );
        c.right(&sub, b(244., 403., 119., 33.), 13, DIM);
    }
    let row = b(14., 445., 360., 75.);
    tile_surface(c, row, 18.);
    for (i, (g, name, col, a)) in [
        (
            "\u{ea8f}",
            "Notifications",
            0xffb1dcff,
            Action::Desktop(Tool::Notifications),
        ),
        ("\u{e823}", "Focus", 0xffffcc88, Action::Focus(1500)),
        (
            "\u{e8fd}",
            "Today view",
            0xffa0efcd,
            Action::Show(Mode::Day),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let x = row.x + i as f32 * 120.;
        let r = b(x + 2., row.y + 2., 116., 71.);
        if i > 0 {
            c.line(x, 461., x, 505., 0x32ffffff, 0.8);
        }
        c.sym(g, b(x, 452., 120., 30.), 20, col);
        let title = if i == 1 && s.timer.is_some_and(|(_, n)| n == 1500) {
            "Stop focus"
        } else {
            name
        };
        c.mid(title, b(x, 482., 120., 26.), 13, WHITE);
        h.push((r, a));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn d(year: i32, month: i32, day: i32) -> Date {
        Date { year, month, day }
    }
    #[test]
    fn browsing_months_never_moves_today() {
        let today = d(2026, 12, 17);
        for step in -13..=13 {
            let view = today.month(step);
            let active: Vec<_> = view
                .cells()
                .into_iter()
                .flatten()
                .filter(|x| x.is_today(view, today))
                .collect();
            assert_eq!(active, if step == 0 { vec![today] } else { vec![] });
        }
        assert!(!d(2027, 1, 1).is_today(today, d(2027, 1, 1)));
    }
    #[test]
    fn leap_years_and_month_ends() {
        assert_eq!(d(2024, 1, 31).month(1), d(2024, 2, 29));
        assert_eq!(d(2024, 2, 29).month(12), d(2025, 2, 28));
        assert_eq!(d(2100, 3, 1).shift(-1), d(2100, 2, 28));
        assert_eq!(d(2000, 3, 1).shift(-1), d(2000, 2, 29));
        assert_eq!(d(2026, 12, 31).shift(1), d(2027, 1, 1));
        assert_eq!(d(2027, 1, 1).shift(-7), d(2026, 12, 25));
        assert_eq!(d(2026, 12, 15).serial() % 7, 2);
    }
    #[test]
    fn every_month_is_a_contiguous_sunday_first_grid() {
        for y in 1999..2102 {
            for m in 1..=12 {
                let d = d(y, m, 1);
                let cells = d.cells();
                assert_eq!(cells[0].unwrap().serial() % 7, 0);
                assert_eq!(
                    cells.iter().flatten().filter(|a| a.month == m).count(),
                    d.length() as usize
                );
                assert_eq!(cells[41].unwrap().serial() - cells[0].unwrap().serial(), 41);
            }
        }
        assert!(d(1601, 1, 1).cells()[0].is_none());
        assert!(d(9999, 12, 31).cells()[41].is_none());
    }
}
