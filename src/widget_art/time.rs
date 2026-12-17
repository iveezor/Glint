//! All geometry is local to the card. No animation loops, network requests
//! or independent clocks are needed for the time and planning widgets.
use crate::{model::*, paint::*};
use std::{f32::consts::TAU, time::Instant};
use windows::Win32::{
    Foundation::SYSTEMTIME,
    System::{
        SystemInformation::GetSystemTime,
        Time::{GetDynamicTimeZoneInformation, DYNAMIC_TIME_ZONE_INFORMATION},
    },
};

const ICE: u32 = 0xffa6d9ff;
const PALE: u32 = 0xffc7d9ee;
const INK: u32 = 0xff112239;
const FULL_DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

pub(super) fn draw(c: &Canvas, s: &State, id: usize) {
    match id {
        0 => digital(c, s),
        1 => analog(c, s.now),
        2 => cities(c, s.now),
        3 => day_progress(c, s.now),
        4 => month(c, s.now),
        5 => this_week(c, s.now),
        6 => year_progress(c, s.now),
        7 => weekend(c, s.now),
        8 => tasks(c, s),
        9 => timer(c, s, 25 * 60),
        10 => timer(c, s, 5 * 60),
        11 => next_task(c, s),
        _ => {}
    }
}

fn tint(c: &Canvas, hue: u32, x: f32, y: f32) {
    c.reflection(
        b(1., 1., c.w - 2., c.h - 2.),
        25.,
        (x, y),
        (c.w * 0.84, c.h * 1.05),
        hue & 0xffffff | 0x24000000,
    );
}
fn disc(x: f32, y: f32, r: f32) -> Box2 {
    b(x - r, y - r, r * 2., r * 2.)
}
fn ray(turn: f32) -> (f32, f32) {
    let (x, y) = (TAU * turn).sin_cos();
    (x, -y)
}
fn hand(c: &Canvas, x: f32, y: f32, turn: f32, length: f32, width: f32, col: u32) {
    let (dx, dy) = ray(turn);
    let (u, v) = (x + dx * length, y + dy * length);
    c.line(x, y, u, v, col, width);
    c.fill(disc(u, v, width * 0.5), width * 0.5, col);
}
fn minutes(t: SYSTEMTIME) -> u16 {
    t.wHour * 60 + t.wMinute
}

fn digital(c: &Canvas, s: &State) {
    let t = s.now;
    let date = format!(
        "{}, {} {}",
        FULL_DAYS[t.wDayOfWeek as usize],
        MONTHS[t.wMonth as usize - 1],
        t.wDay
    );
    // A cool reflection follows the lower-right corner of the glass.
    tint(c, ICE, 309., 146.);
    super::arc(c, (228., 71.), 81., 0.27, 0.207, 1., 0x51a4ceff);
    let clock = s.clock();
    let w = c.label_width(&clock, 74).min(275.);
    c.text(&clock, b((c.w - w) * 0.5, 8., w + 6., 92.), 74, WHITE);
    c.mid(&date, b(17., 103., 276., 29.), 16, PALE);
}

fn analog(c: &Canvas, t: SYSTEMTIME) {
    let face = disc(86., 86., 72.);
    c.fill(disc(86., 89., 73.), 73., 0x41081423);
    c.gradient(face, 72., &[(0., 0xffc9e7ff), (1., 0xff9fcefa)]);
    c.border(face, 72., 0x63ffffff, 1.);
    for i in 0..12 {
        let (dx, dy) = ray(i as f32 / 12.);
        let w = if i % 3 == 0 { 2.5 } else { 1.6 };
        c.line(
            86. + dx * 59.,
            86. + dy * 59.,
            86. + dx * 67.,
            86. + dy * 67.,
            INK,
            w,
        );
    }
    for (i, mark) in ["12", "3", "6", "9"].iter().enumerate() {
        let (dx, dy) = ray(i as f32 / 4.);
        c.mid(mark, b(73. + 48. * dx, 74. + 48. * dy, 26., 24.), 14, INK);
    }
    hand(c, 86., 86., f32::from(minutes(t)) / 720., 36., 5., INK);
    hand(c, 86., 86., f32::from(t.wMinute) / 60., 55., 3., INK);
    c.fill(disc(86., 86., 5.), 5., INK);
    c.fill(disc(86., 86., 2.6), 2.6, 0xff457bc3);
}

// Reykjavík and Tokyo use fixed offsets. Compute weekday rollover from UTC,
// independent of local daylight saving time and the computer's time zone.
fn city(t: SYSTEMTIME, offset: u16) -> (u16, u16, u16) {
    let hours = t.wHour + offset;
    ((t.wDayOfWeek + hours / 24) % 7, hours % 24, t.wMinute)
}
fn sun(c: &Canvas, x: f32, y: f32, col: u32) {
    c.border(disc(x, y, 5.4), 5.4, col, 1.55);
    for i in 0..8 {
        let (u, v) = ray(i as f32 / 8.);
        c.line(x + u * 8.2, y + v * 8.2, x + u * 11., y + v * 11., col, 1.6);
    }
}
fn cities(c: &Canvas, t: SYSTEMTIME) {
    let utc = unsafe { GetSystemTime() };
    for (i, (name, (weekday, hour, minute))) in [
        ("Local", city(t, 0)),
        ("Reykjavík", city(utc, 0)),
        ("Tokyo", city(utc, 9)),
    ]
    .into_iter()
    .enumerate()
    {
        let y = 35. + i as f32 * 51.;
        if (6..18).contains(&hour) {
            sun(c, 34., y, ICE);
        } else {
            // The two arcs meet at the tips of the crescent.
            super::arc(c, (34., y), 9.7, 0.265, 0.72, 1.6, ICE);
            super::arc(c, (41.1, y - 7.1), 8.5, 0.45, 0.35, 1.6, ICE);
        }
        c.text(name, b(58., y - 19., 101., 38.), 19, WHITE);
        if weekday != t.wDayOfWeek {
            c.mid(DAYS[weekday as usize], b(161., y - 12., 42., 24.), 11, ICE);
        }
        c.right(
            &format!("{hour:02}:{minute:02}"),
            b(204., y - 22., 84., 44.),
            25,
            WHITE,
        );
    }
}

// One small immutable landscape texture shared by both calendar cards.
// It is generated only on their first draw and contains no wallpaper data.
fn landscape(c: &Canvas) {
    use std::sync::OnceLock;
    static RIDGES: OnceLock<Picture> = OnceLock::new();
    let picture = RIDGES.get_or_init(|| {
        const W: usize = 496;
        const H: usize = 256;
        let mut data = vec![0u8; W * H * 4];
        let ridges = [
            [
                0.48, 0.41, 0.36, 0.41, 0.43, 0.56, 0.46, 0.36, 0.31, 0.42, 0.39, 0.32, 0.42,
            ],
            [
                0.41, 0.44, 0.48, 0.40, 0.45, 0.52, 0.57, 0.59, 0.50, 0.41, 0.48, 0.43, 0.45,
            ],
            [
                0.65, 0.60, 0.62, 0.66, 0.64, 0.67, 0.64, 0.59, 0.56, 0.51, 0.53, 0.46, 0.42,
            ],
            [
                0.47, 0.51, 0.56, 0.57, 0.61, 0.65, 0.67, 0.70, 0.78, 0.72, 0.68, 0.66, 0.61,
            ],
        ];
        for x in 0..W {
            let u = x as f32 / W as f32;
            let i = (12. * u) as usize;
            let f = u * 12. - i as f32;
            let cuts: [f32; 4] = std::array::from_fn(|n| {
                let ridge = &ridges[n];
                let seed = n as f32 * 7.;
                ridge[i]
                    + f * (ridge[i + 1] - ridge[i])
                    + 0.008 * (u * 86. + seed).sin()
                    + 0.004 * (u * 190. - seed).sin()
                    + 0.002 * (u * 417. + seed).cos()
            });
            for y in 0..H {
                let v = y as f32 / H as f32;
                let mut rgb = [40. + v * 69., 74. + v * 71., 103. + v * 65.];
                for (j, &limit) in cuts.iter().enumerate() {
                    if v < limit {
                        continue;
                    }
                    let fade = (v - limit) * 30.;
                    rgb = match j {
                        0 => [55. + fade, 86. + fade, 108. + fade],
                        1 => [37. + fade, 70. + fade, 95. + fade],
                        2 => [26. + fade, 54. + fade, 80. + fade],
                        _ => [14. + fade, 36. + fade, 57. + fade],
                    };
                }
                data[(y * W + x) * 4..][..4].copy_from_slice(&[
                    rgb[2] as u8,
                    rgb[1] as u8,
                    rgb[0] as u8,
                    255,
                ]);
            }
        }
        Picture {
            w: W as u32,
            h: H as u32,
            data,
        }
    });
    let face = b(0., 0., c.w, c.h);
    c.cover_image(picture, face, 26.);
    c.gradient(
        face,
        26.,
        &[(0., 0x35091733), (0.5, 0x180e2231), (1., 0xbd07172c)],
    );
}

fn day_position(mins: u16) -> (f32, f32) {
    let (sin, cos) = (std::f32::consts::PI * f32::from(mins) / 1440.).sin_cos();
    (155. - 100. * cos, 109. - 61. * sin)
}
fn day_progress(c: &Canvas, t: SYSTEMTIME) {
    landscape(c);
    let now = minutes(t);
    c.bold("Day progress", b(20., 9., 174., 31.), 17, WHITE);
    c.right(
        &format!("{}%", u32::from(now) * 100 / 1440),
        b(212., 9., 78., 31.),
        16,
        WHITE,
    );
    c.line(20., 109., 290., 109., 0x45d8eaff, 1.);
    for i in 0..=32 {
        let (x, y) = day_position(i * 45);
        c.fill(
            disc(x, y, 1.25),
            1.25,
            if i * 45 <= now { ICE } else { 0x94d3e4ff },
        );
    }
    // This is a midnight-to-midnight civil clock, not a sunrise prediction.
    let (x, y) = day_position(now);
    let glow = if (6..18).contains(&t.wHour) {
        0xffffc994
    } else {
        0xffd2e7ff
    };
    c.reflection(
        b(0., 0., c.w, c.h),
        26.,
        (x, y),
        (30., 30.),
        0x79000000 | (glow & 0xffffff),
    );
    c.fill(disc(x, y, 8.), 8., glow);
    c.text("00:00", b(21., 116., 54., 26.), 13, PALE);
    let left = 1440 - now;
    c.mid(
        &format!("{}h {:02}m left", left / 60, left % 60),
        b(80., 116., 150., 26.),
        13,
        WHITE,
    );
    c.right("24:00", b(235., 116., 54., 26.), 13, PALE);
}

fn lengths(year: u16) -> [u16; 12] {
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ]
}
fn first_column(t: SYSTEMTIME) -> u16 {
    (t.wDayOfWeek + 36 - t.wDay) % 7
}

fn month(c: &Canvas, t: SYSTEMTIME) {
    let m = usize::from(t.wMonth - 1);
    c.bold(
        &format!("{} {}", MONTHS[m], t.wYear),
        b(21., 13., 268., 33.),
        19,
        WHITE,
    );
    for (i, d) in DAYS.iter().enumerate() {
        c.mid(&d[..1], b(15. + i as f32 * 40., 48., 40., 24.), 14, FAINT);
    }
    let len = lengths(t.wYear)[m];
    let first = first_column(t);
    let step = 178. / f32::from((first + len).div_ceil(7));
    for day in 1..=len {
        let index = first + day - 1;
        let x = 35. + 40. * f32::from(index % 7);
        let y = 75. + (f32::from(index / 7) + 0.5) * step;
        let today = day == t.wDay;
        if today {
            c.fill(disc(x, y, 14.), 14., ICE);
        }
        c.mid(
            &day.to_string(),
            b(x - 18., y - 13., 36., 26.),
            15,
            if today { INK } else { WHITE },
        );
    }
}

fn this_week(c: &Canvas, t: SYSTEMTIME) {
    c.bold("This week", b(22., 13., 146., 34.), 19, WHITE);
    c.right(
        MONTHS[usize::from(t.wMonth - 1)],
        b(166., 15., 122., 31.),
        15,
        PALE,
    );
    for (i, day) in week(t).iter().enumerate() {
        let x = 35. + i as f32 * 40.;
        let today = i == usize::from(t.wDayOfWeek);
        if today {
            c.gradient(
                b(x - 17., 56., 34., 72.),
                17.,
                &[(0., 0xffcdeaff), (1., ICE)],
            );
        }
        c.mid(
            &DAYS[i][..1],
            b(x - 19., 64., 38., 25.),
            14,
            if today { INK } else { DIM },
        );
        c.mid(
            &day.to_string(),
            b(x - 19., 93., 38., 28.),
            16,
            if today { INK } else { WHITE },
        );
    }
}

fn year_progress(c: &Canvas, t: SYSTEMTIME) {
    let months = lengths(t.wYear);
    let m = usize::from(t.wMonth - 1);
    let days: u16 = months.iter().sum();
    let passed = months[..m].iter().sum::<u16>() + t.wDay - 1;
    let elapsed = u32::from(passed) * 1440 + u32::from(minutes(t));
    let percent = elapsed * 100 / (u32::from(days) * 1440);
    c.text(&t.wYear.to_string(), b(19., 9., 133., 27.), 16, DIM);
    c.text(&format!("{percent}%"), b(16., 30., 145., 58.), 44, ICE);
    for i in 0..34 {
        let lit = elapsed * 34 > i * u32::from(days) * 1440;
        c.fill(
            b(19. + i as f32 * 4., 95., 2.3, 24.),
            1.15,
            if lit { ICE } else { 0x32e4daff },
        );
    }
    let left = days - passed - 1;
    let label = match left {
        0 => "Last day".to_owned(),
        1 => "1 day left".to_owned(),
        _ => format!("{left} days left"),
    };
    c.text(&label, b(19., 126., 138., 26.), 14, PALE);
}

fn weekend(c: &Canvas, t: SYSTEMTIME) {
    landscape(c);
    let mut zone = DYNAMIC_TIME_ZONE_INFORMATION::default();
    unsafe { GetDynamicTimeZoneInformation(&mut zone) };
    let israel = zone
        .TimeZoneKeyName
        .iter()
        .copied()
        .take_while(|v| *v != 0)
        .eq("Israel Standard Time".encode_utf16());
    let start = if israel { 5 } else { 6 };
    let end = (start + 1) % 7;
    let today = t.wDayOfWeek;
    c.bold("Weekend", b(18., 10., 138., 30.), 17, WHITE);
    if today == start || today == end {
        c.bold("Today", b(17., 83., 138., 43.), 30, ICE);
        c.text(
            &format!("{} – {}", DAYS[start as usize], DAYS[end as usize]),
            b(19., 126., 138., 26.),
            14,
            PALE,
        );
    } else {
        let days = (start + 7 - today) % 7;
        c.bold(&days.to_string(), b(15., 65., 40., 64.), 52, ICE);
        c.text(
            if days == 1 { "day" } else { "days" },
            b(56., 89., 89., 38.),
            23,
            WHITE,
        );
        c.text(
            &format!("Until {}", FULL_DAYS[start as usize]),
            b(19., 126., 145., 26.),
            14,
            PALE,
        );
    }
}

fn clear_day(c: &Canvas, y: f32) {
    c.fill(disc(155., y, 19.), 19., 0x22a6d9ff);
    c.sym("\u{e73e}", disc(155., y, 19.), 17, ICE);
    c.mid("No open tasks", b(17., y + 25., 276., 26.), 16, WHITE);
}
fn tasks(c: &Canvas, s: &State) {
    c.bold("Today", b(21., 12., 146., 36.), 21, WHITE);
    if s.tasks.len() > 3 {
        c.right(
            &format!("+{} more", s.tasks.len() - 3),
            b(137., 15., 112., 31.),
            13,
            PALE,
        );
    }
    let add = disc(277., 31., 13.);
    c.border(add, 13., 0x58d8e2f0, 1.2);
    c.sym("\u{e710}", add, 12, WHITE);
    if s.tasks.is_empty() {
        return clear_day(c, 105.);
    }
    for (i, task) in s.tasks.iter().take(3).enumerate() {
        let y = 55. + i as f32 * 44.;
        c.border(disc(31., y + 22., 9.), 9., 0x9ad6e6f6, 1.45);
        c.text(task, b(53., y, 235., 44.), 16, WHITE);
    }
}
// Keep free-form tasks intact. Only promote an actual leading HH:MM token.
fn task_parts(task: &str) -> Option<(&str, &str)> {
    let (clock, body) = task.split_once(char::is_whitespace)?;
    let (h, m) = clock.split_once(':')?;
    let body = body.trim();
    (h.len() <= 2
        && m.len() == 2
        && !body.is_empty()
        && h.parse::<u8>().ok()? < 24
        && m.parse::<u8>().ok()? < 60)
        .then_some((clock, body))
}
fn next_task(c: &Canvas, s: &State) {
    c.fill(b(19., 21., 5., 112.), 2.5, 0xff81beff);
    c.sym("\u{e823}", b(39., 16., 21., 25.), 15, PALE);
    c.bold("Up next", b(65., 16., 166., 25.), 15, PALE);
    let Some(task) = s.tasks.first() else {
        return clear_day(c, 73.);
    };
    c.border(disc(269., 77., 11.), 11., 0xacc9def2, 1.7);
    if let Some((time, body)) = task_parts(task) {
        c.bold(time, b(40., 45., 204., 46.), 33, ICE);
        c.text(body, b(41., 98., 248., 32.), 18, WHITE);
    } else {
        c.bold(task, b(40., 49., 204., 43.), 21, WHITE);
        c.text("Mark complete", b(41., 98., 237., 31.), 14, PALE);
    }
}

fn timer(c: &Canvas, s: &State, total: u64) {
    let active = s.timer.filter(|(_, duration)| *duration == total);
    let left = active.map_or(total as f32, |(end, _)| {
        end.saturating_duration_since(Instant::now()).as_secs_f32()
    });
    let seconds = left.ceil().min(total as f32) as u64;
    let value = format!("{:02}:{:02}", seconds / 60, seconds % 60);
    let fraction = (left / total as f32).clamp(0., 1.);
    let glyph = if active.is_some() {
        "\u{e71a}"
    } else if s.timer.is_some() {
        "\u{e8ab}"
    } else {
        "\u{e768}"
    };
    if total == 1500 {
        c.border(disc(86., 86., 67.), 67., 0x23ffffff, 7.);
        super::arc(c, (86., 86.), 67., 0., fraction, 7., ICE);
        c.mid("Focus", b(33., 40., 106., 22.), 14, PALE);
        c.mid(&value, b(27., 58., 118., 43.), 32, WHITE);
        c.fill(disc(86., 120., 14.), 14., 0x24ffffff);
        c.border(disc(86., 120., 14.), 14., 0x51ffffff, 1.);
        c.sym(glyph, disc(86., 120., 14.), 12, WHITE);
    } else {
        c.sym("\u{e916}", b(16., 18., 22., 27.), 16, PALE);
        c.bold("Timer", b(44., 18., 103., 27.), 16, PALE);
        c.bold(&value, b(14., 53., 104., 52.), 33, ICE);
        c.fill(disc(137., 80., 17.), 17., ICE);
        c.sym(glyph, disc(137., 80., 17.), 14, INK);
        for i in 0..31 {
            let h = if i % 5 == 0 { 14. } else { 7. };
            let col = if (i as f32) < fraction * 31. {
                ICE
            } else {
                0x2affffff
            };
            c.fill(b(19. + i as f32 * 4.4, 131. - h * 0.5, 1.8, h), 0.9, col);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn widget_day_arc_runs_midnight_to_midnight() {
        let mut prev = 0.;
        for m in 0..=1440 {
            let (x, y) = day_position(m);
            assert!(x >= prev && (54.9..=255.1).contains(&x));
            assert!((47.9..=109.1).contains(&y));
            prev = x;
        }
        assert!((day_position(720).0 - 155.).abs() < 0.01);
    }
    #[test]
    fn widget_up_next_does_not_invent_a_time() {
        assert_eq!(
            task_parts("14:30   Review notes"),
            Some(("14:30", "Review notes"))
        );
        for s in [
            "Review notes",
            "24:15 Review",
            "07:63 Review",
            "02:00",
            "14:30:40 Review",
        ] {
            assert_eq!(task_parts(s), None);
        }
    }
    #[test]
    fn widget_clocks_cross_the_week_boundary() {
        let utc = SYSTEMTIME {
            wDayOfWeek: 6,
            wHour: 15,
            wMinute: 59,
            ..Default::default()
        };
        assert_eq!(city(utc, 0), (6, 15, 59));
        assert_eq!(city(utc, 9), (0, 0, 59));
    }
    #[test]
    fn widget_month_grid_handles_all_start_days_and_leap_centuries() {
        assert_eq!(lengths(2000)[1], 29);
        assert_eq!(lengths(2100)[1], 28);
        for first in 0..7 {
            for day in 1..=31 {
                let t = SYSTEMTIME {
                    wDayOfWeek: (first + day - 1) % 7,
                    wDay: day,
                    ..Default::default()
                };
                assert_eq!(first_column(t), first);
                assert!(first_column(t) + day <= 42);
            }
        }
    }
}
