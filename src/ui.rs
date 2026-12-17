//! Shared artwork and hit regions for the dock, launcher, and widgets.
use crate::{
    model::*,
    paint::*,
    shell::{Item, Window},
};
use Action::*;
pub type Hits = Vec<(Box2, Action)>;
fn button(c: &Canvas, s: &State, h: &mut Hits, a: Box2, act: Action, r: f32) {
    h.push((a, act));
    if s.hot == act && s.mode == Mode::Search {
        c.fill(a, r, HOVER);
    }
}
pub fn icon(c: &Canvas, it: &Item, a: Box2) {
    if it.image.w > 0 {
        c.image(&it.image, a)
    } else {
        let k = it.name.bytes().fold(0usize, |sum, n| sum + n as usize) % 5;
        c.gradient(
            a,
            a.w * 0.24,
            &[
                (
                    0.,
                    [0xff90baff, 0xffffaa86, 0xffae9bfd, 0xff68e9c3, 0xfff790b7][k],
                ),
                (
                    1.,
                    [0xff1665ce, 0xffd04420, 0xff5223ac, 0xff148767, 0xff993355][k],
                ),
            ],
        );
        c.mid(
            &it.name.chars().take(1).collect::<String>(),
            a,
            ((a.h * 0.62) as u8).max(1),
            WHITE,
        );
    }
}
pub fn app_icon(c: &Canvas, s: &State, i: usize) {
    let a = b(2., 2., 24., 24.);
    if i == 0 {
        for row in 0..2 {
            for col in 0..2 {
                let x = 2.5 + col as f32 * 12.2;
                let y = 2.5 + row as f32 * 12.2;
                c.gradient(
                    b(x, y, 10.8, 10.8),
                    0.7,
                    &[(0., 0xff42c8ff), (1., 0xff098cec)],
                );
            }
        }
    } else if let Some(group) = s.group(i) {
        icon(c, group.item(s), a);
        let n = group.wins.len();
        if n > 1 {
            let label = if n > 99 { "99+".into() } else { n.to_string() };
            let w = if n > 99 {
                19.
            } else if n > 9 {
                15.
            } else {
                11.
            };
            let chip = b(27. - w, 1., w, 11.);
            c.fill(chip, 5.5, 0xff131825);
            c.border(
                b(chip.x + 0.5, chip.y + 0.5, w - 1., 10.),
                5.,
                0xff99cbff,
                0.85,
            );
            c.mid(&label, chip, if n > 99 { 7 } else { 8 }, WHITE);
        }
    }
}
pub fn running(c: &Canvas, s: &State, layout: Layout) {
    for (i, group) in s.groups.iter().enumerate() {
        let slot = layout.icon(i + 1);
        let x = slot.x - layout.apps.x;
        let y = slot.y - layout.apps.y + 5.;
        if i == s.dock.len() && (i + 1) % layout.cols != 0 {
            c.line(x, y + 8., x, y + 27., 0x48ffffff, 0.7);
        }
        if !group.wins.is_empty() {
            c.fill(b(x + 11., y + 32., 10., 2.), 1., 0xcde1e7f2);
        }
    }
}
pub fn clock_face(c: &Canvas, s: &State) {
    let t = s.now;
    c.mid(
        &format!("{} {}", t.wDay, DAYS[t.wDayOfWeek as usize]),
        b(9., 0., 50., 34.),
        13,
        DIM,
    );
    c.mid(&s.clock(), b(60., 0., 51., 34.), 15, WHITE);
    c.fill(b(119., 10., 1., 15.), 0., 0x38ffffff);
}
pub fn date(c: &Canvas, s: &State) {
    // The rounded compositor clip and its rim change width separately from
    // the native-resolution clock and battery textures.
    let power = if s.demo { 82 } else { s.stats.battery };
    let x = c.w - 40.;
    if power <= 100 {
        c.mid(&format!("{power}%"), b(x - 41., 0., 41., 34.), 13, WHITE);
        battery_cell(c, x + 14., 17., power, s.demo || s.stats.ac);
    } else {
        c.sym("\u{e770}", b(c.w - 84., 0., 84., 34.), 15, WHITE);
    }
}
pub fn battery_cell(c: &Canvas, cx: f32, cy: f32, power: u8, ac: bool) {
    let tint = if ac {
        0xffb5f3c5
    } else if power < 15 {
        0xffff7957
    } else {
        WHITE
    };
    c.border(b(cx - 11., cy - 6., 22., 12.), 3., 0xffdedde1, 1.);
    if power > 0 {
        c.fill(
            b(cx - 9., cy - 4., 18. * power.min(100) as f32 / 100., 8.),
            1.5,
            tint,
        );
    }
    c.fill(b(cx + 13., cy - 3., 2., 6.), 1., DIM);
    if ac {
        c.bolt(cx, cy, 0xff102217, 0xffc3f6d9);
    }
}
fn art(c: &Canvas, s: &State, a: Box2) {
    let radius = if a.w <= 36. { a.w * 0.5 } else { a.w * 0.23 };
    if s.song.art.w > 0 {
        c.rounded_image(&s.song.art, a, radius);
        c.border(
            b(a.x + 0.4, a.y + 0.4, a.w - 0.8, a.h - 0.8),
            radius - 0.4,
            0x40ffffff,
            0.8,
        );
        return;
    }
    c.gradient(
        a,
        radius,
        &[(0., 0xfffdd69b), (0.43, 0xffdd784a), (1., 0xff56213e)],
    );
    let r = a.w * 0.21;
    c.fill(
        b(a.x + a.w * 0.5 - r, a.y + a.h * 0.5 - r, r * 2., r * 2.),
        r,
        0xffffe4ab,
    );
    for (n, h) in [0.38, 0.5, 0.72, 0.51, 0.21, 0.3, 0.72].iter().enumerate() {
        let x = a.x + 0.192 * a.w + n as f32 * a.w * 0.092;
        c.fill(
            b(
                x,
                a.y + a.h * (0.807 - h * 0.42),
                a.w * 0.065,
                h * 0.42 * a.h,
            ),
            a.w * 0.03,
            0xff532940,
        );
    }
}
pub fn media(c: &Canvas, s: &State) {
    if s.welcome {
        c.mid(&greeting(s), b(12., 0., c.w - 24., 41.), 15, WHITE);
        return;
    }
    art(c, s, b(5., 5., 32., 32.));
    let timer = s.remaining();
    let title = if s.finished {
        "Time’s up"
    } else if let Some(ref time) = timer {
        time
    } else if !s.song.title.is_empty() {
        &s.song.title
    } else {
        "Today"
    };
    c.bold(title, b(48., 0., 226., 41.), 15, WHITE);
    if s.song.title.is_empty() && timer.is_none() && !s.finished {
        c.text(&s.date(), b(102., 0., 180., 41.), 14, DIM);
    }
    if timer.is_some() && !s.finished {
        c.text("remaining", b(104., 0., 147., 41.), 14, DIM);
    }
    for (i, height) in [6., 12., 18., 9., 14., 6.].iter().enumerate() {
        let h = if s.song.playing {
            *height
        } else {
            if i == 2 || i == 4 {
                8.
            } else {
                4.
            }
        };
        c.fill(
            b(c.w - 41. + i as f32 * 4.4, (42. - h) * 0.5, 2.2, h),
            1.1,
            WHITE,
        );
    }
}
fn graph(c: &Canvas, s: &State, a: Box2, col: u32, stroke: f32) {
    let large = a.w > 100.;
    if large {
        for y in [0., 0.5, 1.] {
            let y = a.y + y * a.h;
            c.line(a.x, y, a.x + a.w, y, 0x16ffffff, 0.75);
        }
    }
    let first = 26 - s.stats.samples;
    let points: [(f32, f32); 26] = std::array::from_fn(|i: usize| {
        (
            if first >= 25 {
                a.x + a.w
            } else {
                a.x + a.w * i.saturating_sub(first) as f32 / (25 - first) as f32
            },
            a.y + a.h * (1. - s.stats.history[i] as f32 / 100.),
        )
    });
    c.sparkline(&points[first..], a.y + a.h, col, stroke, large);
}
pub fn cpu(c: &Canvas, s: &State) {
    c.sym("\u{e950}", b(9., 0., 21., 35.), 16, BLUE);
    c.mid(
        &format!("{}%", s.stats.cpu),
        b(30., 0., 39., 35.),
        14,
        WHITE,
    );
    graph(c, s, b(71., 8., 27., 15.), 0xffece6d7, 1.7);
}
pub fn desk(c: &Canvas) {
    c.sym("\u{e7c4}", b(3., 0., 33., 35.), 17, WHITE);
    c.line(36., 10., 36., 25., 0x32ffffff, 0.8);
    c.fill(b(40., 4., 36., 27.), 13.5, 0xff33465d);
    c.sym("\u{e770}", b(39., 1., 38., 32.), 16, WHITE);
}
pub fn panel(c: &Canvas, s: &State, hit: &mut Hits) {
    hit.clear();
    match s.mode {
        Mode::Bar => {}
        Mode::Home | Mode::All => unreachable!("launcher has retained artwork"),
        Mode::Search => search(c, s, hit),
        Mode::Day => day(c, s, hit),
    }
    if !s.note.is_empty() {
        c.fill(b(24., c.h - 65., c.w - 48., 45.), 13., 0xff4d3520);
        c.mid(&s.note, b(32., c.h - 65., c.w - 64., 45.), 14, WHITE);
    }
}
fn search_box(c: &Canvas, s: &State, hit: &mut Hits, home: bool) {
    let field = b(13., 11., c.w - 26., 43.);
    c.fill(field, 17., 0xff111419);
    c.border(inset(field, 0.45), 16.5, 0x24bccbdd, 0.9);
    c.sym("\u{e721}", b(20., 11., 33., 43.), 17, DIM);
    let a = b(60., 8., c.w - 138., 50.);
    if home || s.query.is_empty() {
        c.text("Search apps, recent files and settings", a, 17, DIM);
    } else {
        c.bold(&format!("{}│", s.query), a, 18, WHITE);
    }
    let esc = b(c.w - 56., 19., 36., 25.);
    c.fill(esc, 7., TILE);
    button(c, s, hit, esc, Back, 7.);
    c.mid("esc", esc, 12, DIM);
}
pub fn home(c: &Canvas, s: &State, hit: &mut Hits, all: bool) {
    hit.clear();
    search_box(c, s, hit, true);
    c.bold(
        if all { "All apps" } else { "Pinned" },
        b(26., 61., 130., 31.),
        14,
        DIM,
    );
    let toggle = b(c.w - 108., 60., 88., 31.);
    button(
        c,
        s,
        hit,
        toggle,
        Show(if all { Mode::Home } else { Mode::All }),
        8.,
    );
    c.mid(
        if all {
            "‹   Pinned"
        } else {
            "All apps   ›"
        },
        toggle,
        13,
        DIM,
    );
    let items = if all {
        s.ordered
            .iter()
            .skip(s.page.max(0) as usize * 36)
            .take(36)
            .copied()
            .collect()
    } else {
        s.pins()
    };
    for (i, &id) in items.iter().enumerate() {
        let item = &s.apps[id];
        let x = 18. + (i % 6) as f32 * 101.;
        let y = 97. + (i / 6) as f32 * if all { 72. } else { 89. };
        let a = b(x, y, 99., if all { 70. } else { 83. });
        let act = Run(Target::App(id));
        button(c, s, hit, a, act, 13.);
        // Artwork is in individual composition layers. Labels stay sharp and still.
        c.mid(
            &item.name,
            b(x + 3., y + if all { 45. } else { 53. }, 93., 21.),
            13,
            WHITE,
        );
    }
    if all {
        let pages = s.ordered.len().div_ceil(36).max(1);
        c.mid(
            &format!("{}  /  {}", s.page.max(0) + 1, pages),
            b(271., 532., 100., 34.),
            13,
            DIM,
        );
        for (x, a, g) in [(210., Page(-1), "\u{e76b}"), (388., Page(1), "\u{e76c}")] {
            let rect = b(x, 532., 44., 34.);
            button(c, s, hit, rect, a, 9.);
            c.sym(g, rect, 15, WHITE);
        }
    } else {
        let is_lnk = |p: &str| {
            std::path::Path::new(p)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
        };
        c.bold(
            if s.demo || s.files.first().is_none_or(|f| !is_lnk(&f.path)) {
                "Quick access"
            } else {
                "Recent"
            },
            b(26., 369., 180., 33.),
            14,
            DIM,
        );
        for (i, it) in s.files.iter().take(6).enumerate() {
            let x = 19. + (i % 2) as f32 * 304.;
            let y = 404. + (i / 2) as f32 * 53.;
            button(c, s, hit, b(x, y, 299., 51.), Run(Target::File(i)), 10.);
            let a = b(x + 9., y + 10., 32., 32.);
            let recent = is_lnk(&it.path);
            if it.image.w > 0 {
                icon(c, it, a);
            } else {
                c.fill(
                    b(a.x + 3., a.y + 1., 26., 30.),
                    5.,
                    [0xff238aba, 0xff7958cd, 0xff2e986f, 0xffd76345][i % 4],
                );
                c.sym(if recent { "\u{e8a5}" } else { "\u{e8b7}" }, a, 16, WHITE);
            }
            c.bold(&it.name, b(x + 52., y + 3., 230., 24.), 14, WHITE);
            c.text(
                if recent { "Opened recently" } else { "Folder" },
                b(x + 52., y + 25., 200., 20.),
                12,
                DIM,
            );
        }
    }
    let y = c.h - 67.;
    tile_surface(c, b(16., y, c.w - 32., 51.), 15.);
    button(
        c,
        s,
        hit,
        b(25., y + 5., 207., 41.),
        Open("ms-settings:yourinfo"),
        12.,
    );
    c.fill(b(32., y + 10., 31., 31.), 15.5, GOLD);
    let account = if s.name.is_empty() { "Guest" } else { &s.name };
    c.mid(
        &account.chars().take(1).collect::<String>().to_uppercase(),
        b(32., y + 9., 31., 31.),
        15,
        0xff38261b,
    );
    c.bold(account, b(74., y, 154., 51.), 14, WHITE);
    let files = b(237., y + 7., 106., 37.);
    c.fill(files, 11., 0x12ffffff);
    button(
        c,
        s,
        hit,
        files,
        Desktop(crate::desktop::Tool::Explorer),
        11.,
    );
    c.sym("\u{e8b7}", b(files.x + 7., files.y, 27., 37.), 17, GOLD);
    c.bold("Explorer", b(files.x + 37., files.y, 64., 37.), 14, WHITE);
    for (i, (glyph, act)) in [
        ("\u{e787}", Show(Mode::Day)),
        ("\u{e950}", Activity),
        (
            "\u{e9e9}",
            Control(crate::quick::Command::Page(crate::quick::Page::Main)),
        ),
        ("\u{e713}", Open("ms-settings:")),
        ("\u{e80f}", Desktop(crate::desktop::Tool::Board)),
        ("\u{e7e8}", Desktop(crate::desktop::Tool::Power)),
    ]
    .into_iter()
    .enumerate()
    {
        let a = b(c.w - 288. + i as f32 * 45., y + 5., 41., 41.);
        button(c, s, hit, a, act, 11.);
        c.sym(glyph, a, 16, WHITE);
    }
}
fn result_icon(c: &Canvas, s: &State, t: Target, a: Box2) {
    if let Target::App(i) = t {
        icon(c, &s.apps[i], a);
        return;
    }
    c.fill(
        a,
        a.w * 0.32,
        if matches!(t, Target::Setting(_)) {
            0xff344e6e
        } else {
            0x20ffffff
        },
    );
    c.sym(
        match t {
            Target::Web => "\u{e721}",
            Target::Window(_) => "\u{e737}",
            Target::Setting(_) => "\u{e713}",
            _ => "\u{e8a5}",
        },
        a,
        ((a.h * 0.48) as u8).max(1),
        WHITE,
    );
}
fn search(c: &Canvas, s: &State, hit: &mut Hits) {
    search_box(c, s, hit, false);
    for (i, &target) in s.results.iter().enumerate() {
        let y = 62. + i as f32 * 45.;
        let a = b(10., y, 427., 44.);
        if s.selected == i {
            c.fill(a, 11., 0x20ffffff);
        }
        button(c, s, hit, a, Run(target), 11.);
        result_icon(c, s, target, b(19., y + 6., 32., 32.));
        let (title, sub) = s.label(target);
        c.bold(title, b(62., y + 2., 289., 21.), 14, WHITE);
        c.text(sub, b(62., y + 22., 290., 18.), 12, DIM);
        if i == s.selected {
            c.fill(b(369., y + 10., 56., 24.), 7., TILE);
            c.mid("Open ↵", b(369., y + 10., 56., 24.), 11, WHITE);
        }
    }
    c.text(
        "↑ ↓  move      Enter  open      Esc  back",
        b(24., 382., 402., 28.),
        12,
        DIM,
    );
    if let Some(&target) = s.results.get(s.selected) {
        let preview = c.w - 456.;
        c.fill(b(445., 62., preview, 330.), 19., 0x10ffffff);
        result_icon(c, s, target, b(414. + preview * 0.5, 85., 62., 62.));
        let (title, sub) = s.label(target);
        c.mid(title, b(459., 157., preview - 28., 27.), 17, WHITE);
        c.mid(sub, b(459., 182., preview - 28., 22.), 13, DIM);
        let pin_label;
        let mut choices = vec![("\u{e8a7}", "Open", Run(target))];
        if let Target::App(i) = target {
            pin_label = s.pin_label(i);
            choices.push((
                if s.dock.contains(&i) {
                    "\u{e77a}"
                } else {
                    "\u{e718}"
                },
                &pin_label,
                Pin(i),
            ));
            if let Some(j) = s.wins.iter().position(|w| s.apps[i].matches(w)) {
                choices.push(("\u{e737}", "Switch to window", Run(Target::Window(j))));
            }
            choices.push((
                "\u{e713}",
                "Manage installed apps",
                Open("ms-settings:appsfeatures"),
            ));
        }
        for (i, (g, text, act)) in choices.into_iter().enumerate() {
            let a = b(454., 216. + i as f32 * 41., preview - 18., 40.);
            button(c, s, hit, a, act, 9.);
            c.sym(g, b(a.x + 7., a.y, 32., 40.), 15, DIM);
            c.bold(text, b(a.x + 47., a.y, a.w - 56., 40.), 14, WHITE);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn tile(
    c: &Canvas,
    s: &State,
    hit: &mut Hits,
    a: Box2,
    glyph: &str,
    label: &str,
    value: &str,
    act: Action,
) {
    tile_surface(c, a, 16.);
    button(c, s, hit, a, act, 16.);
    c.sym(glyph, b(a.x + 10., a.y + 6., 22., 24.), 15, 0xffb7dfff);
    c.bold(label, b(a.x + 36., a.y + 5., a.w - 44., 25.), 13, DIM);
    c.bold(value, b(a.x + 14., a.y + 29., a.w - 26., 30.), 15, WHITE);
}
pub(crate) fn greeting(s: &State) -> String {
    let hour = s.now.wHour;
    let part = if hour < 12 {
        "morning"
    } else if hour < 18 {
        "afternoon"
    } else {
        "evening"
    };
    if s.name.is_empty() {
        format!("Good {part}")
    } else {
        format!("Good {part}, {}", s.name)
    }
}
fn day(c: &Canvas, s: &State, hit: &mut Hits) {
    let t = s.now;
    c.bold(&greeting(s), b(21., 12., 270., 30.), 19, WHITE);
    c.text(&s.date(), b(21., 40., 249., 20.), 14, DIM);
    c.mid(&s.clock(), b(296., 13., 101., 46.), 25, WHITE);
    let info = b(17., 73., 382., 49.);
    tile_surface(c, info, 15.);
    if let Some(n) = &s.toast {
        crate::banner::detail(c, n, info, hit);
    } else {
        button(c, s, hit, info, Activity, 15.);
        c.sym("\u{e950}", b(27., 75., 30., 44.), 21, BLUE);
        c.bold(
            if s.finished {
                "Time’s up"
            } else {
                "System activity"
            },
            b(68., 76., 236., 22.),
            14,
            WHITE,
        );
        c.text(
            &format!(
                "{}% CPU   ·   {:.1} of {:.1} GiB in use",
                s.stats.cpu, s.stats.used, s.stats.total
            ),
            b(68., 96., 252., 20.),
            13,
            DIM,
        );
        graph(c, s, b(327., 84., 51., 22.), BLUE, 1.6);
    }
    art(c, s, b(18., 135., 61., 61.));
    let playing = !s.song.title.is_empty();
    c.bold(
        if playing {
            &s.song.title
        } else {
            "Now playing"
        },
        b(90., 132., 163., 24.),
        16,
        WHITE,
    );
    c.text(
        if playing {
            &s.song.artist
        } else {
            "No active session"
        },
        b(90., 155., 158., 21.),
        13,
        DIM,
    );
    let duration = |n: i64| {
        let n = n.max(0);
        format!("{}:{:02}", n / 60, n % 60)
    };
    c.text(&duration(s.song.pos), b(90., 178., 38., 18.), 11, DIM);
    c.text(&duration(s.song.len), b(211., 178., 42., 18.), 11, DIM);
    c.fill(b(132., 185., 74., 5.), 2.5, HOVER);
    let pct = (s.song.pos.max(0) as f32 / s.song.len.max(1) as f32).clamp(0., 1.);
    if pct > 0. {
        c.fill(b(132., 185., 74. * pct, 5.), 2.5, WHITE);
    }
    for (i, g) in [
        "\u{e892}",
        if s.song.playing {
            "\u{e769}"
        } else {
            "\u{e768}"
        },
        "\u{e893}",
    ]
    .iter()
    .enumerate()
    {
        let a = b(254. + i as f32 * 48., 144., 43., 43.);
        if playing {
            button(c, s, hit, a, Media(i as i8 - 1), 18.);
        }
        c.sym(g, a, 21, if playing { WHITE } else { FAINT });
    }
    let remaining = s.remaining().unwrap_or_default();
    let active = |time| s.timer.is_some_and(|(_, d)| d == time);
    tile(
        c,
        s,
        hit,
        b(17., 210., 187., 65.),
        "\u{e916}",
        "Timer",
        if active(300) {
            &remaining
        } else {
            "Start 5 minutes"
        },
        Focus(300),
    );
    tile(
        c,
        s,
        hit,
        b(212., 210., 187., 65.),
        "\u{ea8f}",
        "Focus",
        if active(1500) {
            &remaining
        } else {
            "Start 25 minutes"
        },
        Focus(1500),
    );
    let label = s
        .files
        .first()
        .map_or("Quick access", |it| it.name.as_str());
    tile(
        c,
        s,
        hit,
        b(17., 283., 187., 65.),
        "\u{e8b7}",
        "Recent",
        label,
        if s.files.is_empty() {
            Show(Mode::Home)
        } else {
            Run(Target::File(0))
        },
    );
    tile(
        c,
        s,
        hit,
        b(212., 283., 187., 65.),
        "\u{e737}",
        "Workspace",
        &format!("{} open windows", s.wins.len()),
        Desktop(crate::desktop::Tool::TaskView),
    );
    tile(
        c,
        s,
        hit,
        b(17., 356., 187., 65.),
        "\u{e73e}",
        "To do",
        &format!("{} remaining", s.tasks.len()),
        FocusEntry,
    );
    tile(
        c,
        s,
        hit,
        b(212., 356., 187., 65.),
        "\u{e713}",
        "Personalize",
        "Taskbar settings",
        Open("ms-settings:taskbar"),
    );
    tile_surface(c, b(17., 430., 382., 252.), 17.);
    if s.tasks.len() > 3 {
        c.mid(
            &format!("{} / {}", s.task_page() + 1, s.tasks.len().div_ceil(3)),
            b(289., 437., 66., 26.),
            12,
            DIM,
        );
        for (x, code, delta) in [(258., "\u{e76b}", -1), (356., "\u{e76c}", 1)] {
            let a = b(x, 435., 32., 30.);
            c.sym(code, a, 12, WHITE);
            button(c, s, hit, a, Page(delta), 9.);
        }
    }
    c.sym("\u{e787}", b(28., 440., 19., 22.), 13, BLUE);
    c.bold("Today", b(54., 437., 240., 26.), 14, WHITE);
    button(
        c,
        s,
        hit,
        b(29., 465., 358., 54.),
        Desktop(crate::desktop::Tool::Month),
        12.,
    );
    let days = week(t);
    for i in 0..7 {
        let x = 30. + i as f32 * 51.;
        let current = i == t.wDayOfWeek as usize;
        if current {
            c.fill(b(x + 3., 466., 43., 52.), 13., 0x22ffffff);
            c.fill(b(x + 11., 486., 27., 27.), 13.5, GOLD);
        }
        c.mid(DAYS[i], b(x, 467., 49., 19.), 12, DIM);
        c.mid(
            &days[i].to_string(),
            b(x, 485., 49., 27.),
            15,
            if current { 0xff392719 } else { WHITE },
        );
    }
    if s.tasks.is_empty() {
        c.mid("Nothing planned yet", b(38., 548., 340., 28.), 16, WHITE);
        c.mid(
            "Add a task below. Click it when done.",
            b(38., 575., 340., 23.),
            13,
            DIM,
        );
    }
    let start = s.task_page() * 3;
    for (i, task) in s.tasks.iter().skip(start).take(3).enumerate() {
        let a = b(30., 525. + i as f32 * 34., 356., 30.);
        c.fill(a, 9., 0x10ffffff);
        button(c, s, hit, a, Done(start + i), 9.);
        c.border(b(a.x + 12., a.y + 9., 12., 12.), 6., DIM, 1.);
        c.bold(task, b(a.x + 35., a.y, 308., 30.), 14, WHITE);
    }
    hit.push((field_rect(), Entry));
}
pub fn stat_cards() -> [Box2; 2] {
    [b(16., 62., 364., 94.), b(16., 164., 364., 74.)]
}
pub fn system(c: &Canvas, s: &State, hit: &mut Hits) {
    hit.clear();
    c.bold("System activity", b(22., 12., 255., 40.), 21, WHITE);
    let x = b(340., 16., 34., 34.);
    hit.push((x, Dismiss));
    c.sym("\u{e711}", x, 14, DIM);
    let stat = &s.stats;
    tile_surface(c, stat_cards()[0], 15.);
    c.bold("CPU", b(31., 70., 93., 21.), 14, DIM);
    c.bold(&format!("{}%", stat.cpu), b(31., 89., 100., 52.), 32, WHITE);
    graph(c, s, b(143., 80., 218., 51.), BLUE, 2.);
    tile_surface(c, stat_cards()[1], 15.);
    c.bold("Memory", b(31., 171., 106., 28.), 14, DIM);
    c.mid(
        &format!(
            "{:.1} / {:.1} GiB    ·    {}%",
            stat.used, stat.total, stat.mem
        ),
        b(150., 171., 215., 28.),
        14,
        WHITE,
    );
    c.fill(b(31., 211., 332., 6.), 3., HOVER);
    let mem_pct = stat.mem.min(100);
    if mem_pct > 0 {
        c.fill(b(31., 211., (3.32 * mem_pct as f32).max(6.), 6.), 3., GOLD);
    }
    c.bold(
        &format!("Glint    ·    {:.1} MiB working set", stat.own),
        b(23., 244., 350., 28.),
        14,
        WHITE,
    );
    c.text(
        if crate::winkey::ENABLED.load(std::sync::atomic::Ordering::Relaxed) {
            "Windows key   ·   Open Glint"
        } else if s.shortcut {
            "Ctrl + Alt + Space   •   Open launcher"
        } else {
            "Select the Windows icon to open the launcher"
        },
        b(23., 273., 357., 22.),
        13,
        DIM,
    );
    let lift = b(16., 306., 364., 41.);
    tile_surface(c, lift, 12.);
    hit.push((lift, Lift));
    c.sym(
        if s.lifted { "\u{e70d}" } else { "\u{e70e}" },
        b(25., 306., 32., 41.),
        14,
        DIM,
    );
    c.bold(
        if s.lifted {
            "Return dock to bottom"
        } else {
            "Lift dock above other controls"
        },
        b(62., 306., 300., 41.),
        14,
        WHITE,
    );
    let row = [
        (
            if s.motion {
                "Reduce motion"
            } else {
                "Enable motion"
            },
            Motion,
            135.,
        ),
        ("Task Manager", Open("taskmgr.exe"), 124.),
        ("Quit", Exit, 86.),
    ];
    let mut x = 16.;
    for (txt, act, w) in row {
        let a = b(x, 356., w, 44.);
        tile_surface(c, a, 13.);
        hit.push((a, act));
        c.mid(txt, a, 13, WHITE);
        x += w + 9.;
    }
}
// Match the DWM thumbnail positions to the painted hit areas, including a
// partially filled last page.
pub fn preview_width(count: usize, page: usize) -> f32 {
    if count == 0 {
        return 164.;
    }
    let shown = count.saturating_sub(page * 5).min(5);
    let w = 12. + shown as f32 * 234.;
    if count > 5 {
        w.max(312.)
    } else {
        w
    }
}
pub fn preview_inset(count: usize, page: usize) -> f32 {
    let used = count.saturating_sub(page * 5).min(5);
    (preview_width(count, page) - 12. - used as f32 * 234.) * 0.5
}
pub fn preview_card(
    c: &Canvas,
    s: &State,
    hit: &mut Hits,
    app: &Item,
    windows: &[Window],
    i: usize,
    live: bool,
) {
    hit.clear();
    let w = &windows[i];
    let x = 0.;
    let area = b(x, 6., 232., 176.);
    button(c, s, hit, area, Preview(i), 15.);
    let hot = s.hot == Preview(i) || s.hot == CloseWin(i);
    if hot {
        c.fill(area, 13., 0x17ffffff);
    }
    icon(c, app, b(x + 11., 14., 22., 22.));
    let title = if windows.len() > 1 {
        format!("{}  ·  {}", i + 1, w.name)
    } else {
        w.name.clone()
    };
    c.bold(&title, b(x + 39., 10., 153., 30.), 13, WHITE);
    let close = b(x + 197., 10., 28., 28.);
    button(c, s, hit, close, CloseWin(i), 8.);
    if hot || windows.len() > 1 {
        if s.hot == CloseWin(i) {
            c.fill(close, 8., 0xffbe3d4a);
        }
        c.sym("\u{e711}", close, 12, if hot { WHITE } else { FAINT });
    }
    c.fill(b(x + 8., 44., 216., 130.), 9., 0xff121419);
    if !live {
        c.mid(&app.name, b(x + 9., 76., 214., 63.), 14, DIM);
    }
}
pub fn preview_footer(c: &Canvas, s: &State, hit: &mut Hits, count: usize, page: usize) {
    hit.clear();
    let mid = c.w / 2.;
    let pages = count.div_ceil(5);
    c.mid(
        &format!("{} windows    ·    {} / {}", count, page + 1, pages),
        b(mid - 99., 0., 198., 31.),
        13,
        WHITE,
    );
    for (d, x, glyph) in [(-1, mid - 142., "\u{e76b}"), (1, mid + 101., "\u{e76c}")] {
        let a = b(x, 0., 41., 31.);
        tile_surface(c, a, 12.);
        if s.hot == PreviewPage(d) {
            c.fill(a, 12., HOVER);
        }
        button(c, s, hit, a, PreviewPage(d), 12.);
        c.sym(glyph, a, 13, WHITE);
    }
}
