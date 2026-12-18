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
        // Feature #18: Dock unread badge pill (placed opposite window count chip to prevent overlap).
        if let Some(badge) = s
            .suite_ui
            .overlay_for(&group.item(s).name)
            .and_then(|o| o.badge_text.as_deref())
        {
            let is_dot = badge == "•";
            let w = if is_dot {
                8.
            } else if badge.len() >= 3 {
                18.
            } else if badge.len() == 2 {
                14.
            } else {
                11.
            };
            let h = if is_dot { 8. } else { 11. };
            // Place unread badge at bottom-left when a top-right window-count chip is present so
            // multi-digit counts (e.g. `12` + `99+`) can never collide horizontally.
            let (bx, by) = if n > 1 { (1., 27. - h) } else { (27. - w, 1.) };
            let chip = b(bx, by, w, h);
            c.fill(chip, h * 0.5, s.suite_ui.tokens.palette.accent_danger);
            c.border(inset(chip, 0.4), (h - 0.8) * 0.5, 0x70ff_ffff, 0.75);
            if !is_dot {
                c.mid(badge, chip, if badge.len() >= 3 { 7 } else { 8 }, WHITE);
            }
        }
    }
}
pub fn running(c: &Canvas, s: &State, layout: Layout) {
    running_at(c, s, layout, |i| i);
}
pub fn running_at(c: &Canvas, s: &State, layout: Layout, slot_for: impl Fn(usize) -> usize) {
    // A single divider is meaningful only while all pins precede live apps.
    let divided = s.groups.iter().enumerate().all(|(i, group)| {
        let pinned = group.catalog().is_some_and(|n| s.dock.contains(&n));
        pinned == (slot_for(i + 1) <= s.dock.len())
    });
    let active = s.active_group();
    for (i, group) in s.groups.iter().enumerate() {
        let index = slot_for(i + 1);
        let slot = layout.icon(index);
        let x = slot.x - layout.apps.x;
        let y = slot.y - layout.apps.y + 5.;
        if divided
            && !s.dock.is_empty()
            && index == s.dock.len() + 1
            && !index.is_multiple_of(layout.cols)
        {
            c.line(x, y + 8., x, y + 27., 0x48ffffff, 0.7);
        }
        if let Some((frac, col)) = s
            .suite_ui
            .overlay_for(&group.item(s).name)
            .and_then(|o| o.progress)
        {
            // Feature #18: Liquid Glass ITaskbarList3 progress underlay bar.
            c.fill(b(x + 4., y + 31.6, 24., 2.4), 1.2, 0x2cff_ffff);
            c.fill(b(x + 4., y + 31.6, (24. * frac).max(3.5), 2.4), 1.2, col);
        } else if !group.wins.is_empty() {
            if active == Some(i) {
                c.reflection(
                    b(x + 2., y + 26., 28., 9.),
                    4.5,
                    (x + 16., y + 32.5),
                    (14., 4.5),
                    0x72c8e8ff,
                );
                c.fill(b(x + 8., y + 30.6, 16., 3.8), 1.9, 0x32d6ecff);
                c.fill(b(x + 9., y + 31.2, 14., 2.6), 1.3, WHITE);
            } else {
                c.fill(b(x + 14.5, y + 31.5, 3., 3.), 1.5, 0x99d8e4f5);
            }
        }
    }
    // Feature #50: Strictly opt-in Prism Companion origami micro-accent.
    if s.suite_ui.prism_pet.is_some() && c.w > 32. {
        let px = c.w - 11.;
        let py = 6.5;
        let accent = s.suite_ui.tokens.palette.accent_primary;
        c.polyline(
            &[
                (px, py - 3.5),
                (px + 3.5, py),
                (px, py + 3.5),
                (px - 3.5, py),
                (px, py - 3.5),
            ],
            accent,
            1.1,
        );
        c.fill(b(px - 1.2, py - 1.2, 2.4, 2.4), 1.2, WHITE);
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
pub fn art(c: &Canvas, s: &State, a: Box2) {
    let radius = if a.w <= 36. {
        a.w * 0.4375
    } else {
        a.w * 0.279
    };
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
    // No invented album cover for players that do not supply a thumbnail.
    c.gradient(a, radius, &[(0., 0xff394d69), (1., 0xff2a3046)]);
    c.sym("\u{e8d6}", a, (a.w * 0.44) as u8, 0xffc5e4ff);
}
pub fn media(c: &Canvas, s: &State) {
    if crate::focus::active(s) {
        return crate::focus::draw(c, s);
    }
    if s.welcome {
        c.mid(&greeting(s), b(12., 0., c.w - 24., 41.), 15, WHITE);
        return;
    }
    let center = b(12., 0., c.w - 24., 41.);
    if s.finished {
        c.mid("Time’s up", center, 15, WHITE);
        return;
    }
    if let Some(time) = s.remaining() {
        c.mid(&format!("{time} remaining"), center, 15, WHITE);
        return;
    }
    // Feature #6: Dynamic Pill Privacy Guard (active Camera / Microphone indicators).
    if s.suite_ui.pill_cam_active || s.suite_ui.pill_mic_active {
        let mut x = 14.;
        if s.suite_ui.pill_cam_active {
            c.fill(b(x, 16.5, 8., 8.), 4., 0xff3ce589);
            x += 12.;
        }
        if s.suite_ui.pill_mic_active {
            let col = if s.suite_ui.pill_mic_muted {
                0xffff6b7a
            } else {
                0xffffba6b
            };
            c.fill(b(x, 16.5, 8., 8.), 4., col);
            x += 12.;
        }
        let label = if s.suite_ui.pill_title.is_empty() {
            "Privacy Guard"
        } else {
            s.suite_ui.pill_title.as_str()
        };
        c.bold(
            label,
            b(x + 2., 0., (c.w - x - 72.).max(60.), 41.),
            13,
            WHITE,
        );
        let chip = b(c.w - 64., 10., 52., 21.);
        c.fill(
            chip,
            10.5,
            if s.suite_ui.pill_mic_muted {
                0x36ff6b7a
            } else {
                0x24ffffff
            },
        );
        c.mid(
            if s.suite_ui.pill_mic_muted {
                "Muted"
            } else {
                "Live"
            },
            chip,
            11,
            if s.suite_ui.pill_mic_muted {
                0xffff9aa4
            } else {
                0xffbfe2ff
            },
        );
        return;
    }
    // Feature #6: Dynamic Pill Live Activities (Named Pipe builds, transfers, meetings).
    if s.suite_ui.pill_layer != crate::suite::overlays::live_activity::PillLayer::Idle
        && !s.suite_ui.pill_title.is_empty()
    {
        let accent = s.suite_ui.pill_accent;
        c.fill(b(13., 16.5, 8., 8.), 4., accent);
        if let Some(p) = s.suite_ui.pill_progress {
            let clamped = p.clamp(0.0, 1.0);
            let pct = (clamped * 100.0).round() as u32;
            let headline = crate::suite::ui_surface::format_live_activity_headline(
                &s.suite_ui.pill_title,
                &s.suite_ui.pill_subtitle,
                Some(pct),
            );
            c.bold(&headline, b(28., 4., (c.w - 80.).max(80.), 22.), 13, WHITE);
            let bar = b(28., 28., (c.w - 82.).max(60.), 4.5);
            c.fill(bar, 2.25, 0x26ffffff);
            c.fill(
                b(bar.x, bar.y, (bar.w * clamped).max(4.5), bar.h),
                2.25,
                accent,
            );
            c.right(&format!("{pct}%"), b(c.w - 50., 0., 38., 41.), 12, DIM);
        } else {
            c.bold(
                &s.suite_ui.pill_title,
                b(28., 0., (c.w - 80.).max(80.), 41.),
                13,
                WHITE,
            );
            if !s.suite_ui.pill_subtitle.is_empty() {
                c.right(
                    &s.suite_ui.pill_subtitle,
                    b(c.w - 78., 0., 66., 41.),
                    11,
                    DIM,
                );
            }
        }
        return;
    }
    if s.song.title.is_empty() {
        let date = s.date();
        let width = c.label_width(&date, 14).ceil().min(c.w - 85.);
        let x = (c.w - 54. - width) * 0.5;
        c.bold("Today", b(x, 0., 48., 41.), 15, WHITE);
        c.text(&date, b(x + 54., 0., width + 5., 41.), 14, DIM);
        // Subtle status dots for Streamer Shield (#42) and Keep-Awake (#22)
        let mut dot_x = c.w - 14.;
        if s.suite_ui.streamer_shield_active {
            c.fill(b(dot_x, 18.5, 5., 5.), 2.5, 0xffa78bfa);
            dot_x -= 9.;
        }
        if s.suite_ui.keep_awake_active {
            c.fill(b(dot_x, 18.5, 5., 5.), 2.5, 0xffffba8e);
        }
        return;
    }
    art(c, s, b(5., 5., 32., 32.));
    c.bold(&s.song.title, b(48., 0., c.w - 98., 41.), 15, WHITE);
    if !s.song.playing {
        c.sym("\u{e769}", b(c.w - 41., 0., 24., 41.), 13, DIM);
        return;
    }
    if s.suite_ui.visualizer_active {
        // Feature #48: Live 6-band FFT micro-spectrum.
        let accent = s.suite_ui.tokens.palette.accent_primary;
        let indices = [1usize, 3, 5, 8, 11, 14];
        for (i, idx) in indices.into_iter().enumerate() {
            let level = s.suite_ui.visualizer_bars[idx].clamp(0.0, 1.0);
            let h = 4.5 + level * 15.5;
            c.fill(
                b(c.w - 41. + i as f32 * 4.4, (42. - h) * 0.5, 2.2, h),
                1.1,
                accent,
            );
        }
    } else {
        for (i, h) in [6., 12., 18., 9., 14., 6.].into_iter().enumerate() {
            c.fill(
                b(c.w - 41. + i as f32 * 4.4, (42. - h) * 0.5, 2.2, h),
                1.1,
                WHITE,
            );
        }
    }
}
pub fn load_color(cpu: u32) -> u32 {
    if cpu >= 85 {
        0xffff7a82
    } else if cpu >= 55 {
        0xffffbe6b
    } else {
        0xff7cc6ff
    }
}
pub fn graph(c: &Canvas, s: &State, a: Box2, col: u32, stroke: f32) {
    let large = a.w > 100.;
    let plot = if large {
        let p = b(a.x, a.y + 4., (a.w - 28.).max(1.), (a.h - 14.).max(1.));
        for y in [0., 0.5] {
            let line_y = p.y + y * p.h;
            c.line(p.x, line_y, p.x + p.w, line_y, 0x18ffffff, 0.75);
        }
        c.right("100%", b(p.x + p.w + 2., p.y - 6., 26., 12.), 10, FAINT);
        c.right(
            "50%",
            b(p.x + p.w + 2., p.y + p.h * 0.5 - 6., 26., 12.),
            10,
            FAINT,
        );
        p
    } else {
        a
    };
    let ceiling = if large {
        100.
    } else {
        (s.stats.peak_cpu() as f32 * 1.25).clamp(25., 100.)
    };
    let first = 26 - s.stats.samples;
    let points: [(f32, f32); 26] = std::array::from_fn(|i: usize| {
        (
            if first >= 25 {
                plot.x + plot.w
            } else {
                plot.x + plot.w * i.saturating_sub(first) as f32 / (25 - first) as f32
            },
            plot.y + plot.h * (1. - (s.stats.history[i] as f32 / ceiling).clamp(0., 1.)),
        )
    });
    c.curve_sparkline(&points[first..], plot.y + plot.h, col, stroke, large);
}
pub fn cpu(c: &Canvas, s: &State) {
    let col = load_color(s.stats.cpu);
    c.sym("\u{e950}", b(9., 0., 21., 35.), 16, col);
    c.mid(
        &format!("{}%", s.stats.cpu),
        b(30., 0., 39., 35.),
        14,
        WHITE,
    );
    graph(c, s, b(68., 7., 31., 19.), col, 1.7);
}
pub fn desk(c: &Canvas) {
    c.sym("\u{e7c4}", b(3., 0., 33., 35.), 17, WHITE);
    c.line(36., 10., 36., 25., 0x32ffffff, 0.8);
    let pane = b(40., 4., 36., 27.);
    c.gradient(pane, 13.5, &[(0., 0xff354b6a), (1., 0xff243449)]);
    c.border(inset(pane, 0.4), 13.1, 0x26d4ecff, 0.8);
    c.sym("\u{e770}", b(39., 1., 38., 32.), 16, WHITE);
}
pub fn panel(c: &Canvas, s: &State, hover: Option<(Action, f32, f32)>, hit: &mut Hits) {
    hit.clear();
    match s.mode {
        Mode::Bar => {}
        Mode::Home | Mode::All => unreachable!("launcher has retained artwork"),
        Mode::Search => search(c, s, hit),
        Mode::Day => day(c, s, hover, hit),
        Mode::Workspace => crate::workspace::draw(c, s, hover, hit),
        Mode::Suite(tab) => crate::suite::ui_surface::draw(c, s, tab, hover, hit),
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
        c.text(
            "Search apps, files, math, units & 50 Glint features",
            a,
            16,
            DIM,
        );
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
        match t {
            Target::Setting(_) => 0xff344e6e,
            Target::SuiteAnswer => 0xff224a72,
            Target::SuiteFeature(_) => 0xff283e5c,
            _ => 0x20ffffff,
        },
    );
    c.sym(
        match t {
            Target::Web => "\u{e721}",
            Target::Window(_) => "\u{e737}",
            Target::Setting(_) => "\u{e713}",
            Target::SuiteAnswer => "\u{e945}",
            Target::SuiteFeature(_) => "\u{e80f}",
            _ => "\u{e8a5}",
        },
        a,
        ((a.h * 0.48) as u8).max(1),
        if matches!(t, Target::SuiteAnswer) {
            0xffbfe4ff
        } else {
            WHITE
        },
    );
}
fn search(c: &Canvas, s: &State, hit: &mut Hits) {
    search_box(c, s, hit, false);
    let footer_y = c.h - 42.;
    let list_x = 12.;
    let list_w = (c.w * 0.586).round().clamp(300., 384.);
    let preview_x = list_x + list_w + 10.;
    let preview_w = (c.w - preview_x - 12.).max(180.);
    let row_pitch = 48.;
    let max_rows = (((footer_y - 68.) / row_pitch).floor() as usize).max(1);
    for (i, &target) in s.results.iter().take(max_rows).enumerate() {
        let y = 64. + i as f32 * row_pitch;
        let a = b(list_x, y, list_w, 44.);
        if matches!(target, Target::SuiteAnswer) {
            c.fill(
                a,
                11.,
                if s.selected == i {
                    0x347cc6ff
                } else {
                    0x1e7cc6ff
                },
            );
            c.border(inset(a, 0.4), 10.6, 0x48a8dcff, 0.85);
        } else if s.selected == i {
            c.fill(a, 11., 0x20ffffff);
        }
        button(c, s, hit, a, Run(target), 11.);
        result_icon(c, s, target, b(list_x + 9., y + 6., 32., 32.));
        let (title, sub) = s.label(target);
        let text_w = if i == s.selected {
            list_w - 120.
        } else {
            list_w - 60.
        };
        c.bold(
            title,
            b(list_x + 50., y + 3., text_w.max(80.), 21.),
            14,
            WHITE,
        );
        c.text(sub, b(list_x + 50., y + 23., text_w.max(80.), 18.), 12, DIM);
        if i == s.selected {
            let chip_label = match target {
                Target::SuiteAnswer => "Copy ↵",
                Target::SuiteFeature(_) => "Run ↵",
                _ => "Open ↵",
            };
            let chip = b(list_x + list_w - 64., y + 10., 56., 24.);
            c.fill(chip, 7., TILE);
            c.mid(chip_label, chip, 11, WHITE);
        }
    }
    c.text(
        "↑ ↓  move      Enter  run / copy      Esc  back",
        b(22., footer_y, c.w - 44., 28.),
        12,
        DIM,
    );
    if let Some(&target) = s.results.get(s.selected) {
        let preview_h = (footer_y - 72.).max(260.);
        c.fill(b(preview_x, 64., preview_w, preview_h), 19., 0x10ffffff);
        result_icon(
            c,
            s,
            target,
            b(preview_x + (preview_w - 62.) * 0.5, 92., 62., 62.),
        );
        let (title, sub) = s.label(target);
        c.mid(
            title,
            b(preview_x + 12., 166., preview_w - 24., 27.),
            16,
            WHITE,
        );
        c.mid(sub, b(preview_x + 12., 192., preview_w - 24., 22.), 13, DIM);
        let pin_label;
        let primary_label = match target {
            Target::SuiteAnswer => "Copy answer",
            Target::SuiteFeature(_) => "Run / Open",
            _ => "Open",
        };
        let mut choices = vec![("\u{e8a7}", primary_label, Run(target))];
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
            choices.push(("\u{e713}", "Manage apps", Open("ms-settings:appsfeatures")));
        } else if matches!(target, Target::SuiteFeature(_)) {
            choices.push((
                "\u{e80f}",
                "Open Glint Suite",
                Suite(crate::suite::ui_surface::SuiteUiCmd::OpenTab(
                    crate::suite::ui_surface::SuitePanelTab::Overview,
                )),
            ));
        }
        for (i, (g, text, act)) in choices.into_iter().enumerate() {
            let a = b(preview_x + 10., 234. + i as f32 * 42., preview_w - 20., 40.);
            button(c, s, hit, a, act, 9.);
            c.sym(g, b(a.x + 7., a.y, 30., 40.), 15, DIM);
            c.bold(text, b(a.x + 43., a.y, a.w - 50., 40.), 13, WHITE);
        }
    }
}

fn pull(hover: Option<(Action, f32, f32)>, act: Action) -> (f32, f32, bool) {
    hover
        .and_then(|(a, nx, ny)| (a == act).then_some((nx, ny, true)))
        .unwrap_or((0., 0., false))
}
#[allow(clippy::too_many_arguments)]
fn tile(
    c: &Canvas,
    s: &State,
    hover: Option<(Action, f32, f32)>,
    hit: &mut Hits,
    a: Box2,
    glyph: &str,
    label: &str,
    value: &str,
    act: Action,
) {
    tile_surface(c, a, 16.);
    button(c, s, hit, a, act, 16.);
    let (nx, ny, hot) = pull(hover, act);
    let y = a.y + (a.h - 65.) * 0.5;
    c.sym(
        glyph,
        b(a.x + 10. + nx * 3., y + 6. + ny * 2.2, 22., 24.),
        15,
        if hot { 0xffd6f0ff } else { 0xffb7dfff },
    );
    c.bold(
        label,
        b(a.x + 36. + nx * 1.5, y + 5. + ny, a.w - 44., 25.),
        13,
        if hot { 0xffdce8fa } else { DIM },
    );
    c.bold(
        value,
        b(a.x + 14. + nx * 1.5, y + 29. + ny, a.w - 26., 30.),
        15,
        WHITE,
    );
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
fn player_idle(
    c: &Canvas,
    s: &State,
    card: Box2,
    hover: Option<(Action, f32, f32)>,
    hit: &mut Hits,
) {
    let compact = s.toast.is_some();
    tile_surface(c, card, 15.5);
    c.gradient(card, 17., &[(0., 0x202d486e), (1., 0x10131c2c)]);
    c.reflection(
        card,
        17.,
        (card.x + card.w * 0.82, card.y + 8.),
        (155., 86.),
        0x2268b2ec,
    );
    c.border(inset(card, 0.45), 16.55, 0x1ee0f0ff, 0.9);

    let (well_sz, well_r, well_y) = if compact {
        (36., 10., card.y + 10.)
    } else {
        (44., 12., card.y + 12.)
    };
    let well = b(card.x + 14., well_y, well_sz, well_sz);
    c.gradient(well, well_r, &[(0., 0xff394d69), (1., 0xff2a3046)]);
    c.border(inset(well, 0.4), well_r - 0.4, 0x32d8eeff, 0.85);
    c.sym("\u{e8d6}", well, if compact { 16 } else { 19 }, 0xffc5e4ff);

    let tx = well.x + well.w + 12.;
    let tw = 235. - tx;
    c.bold(
        "Not playing",
        b(
            tx,
            card.y + if compact { 9. } else { 14. },
            tw,
            if compact { 21. } else { 23. },
        ),
        if compact { 15 } else { 16 },
        0xfff2f6fc,
    );
    c.text(
        "No active audio",
        b(
            tx,
            card.y + if compact { 29. } else { 37. },
            tw,
            if compact { 18. } else { 19. },
        ),
        if compact { 12 } else { 13 },
        DIM,
    );

    let controls_y = card.y + if compact { 6. } else { 11. };
    for (i, glyph) in ["\u{e892}", "\u{e768}", "\u{e893}"].iter().enumerate() {
        let act = Media(i as i8 - 1);
        let a = b(241. + i as f32 * 51., controls_y, 44., 44.);
        let (nx, ny, hot) = pull(hover, act);
        if i == 1 {
            let disc = inset(a, 4.);
            c.gradient(
                disc,
                18.,
                &[
                    (0., if hot { 0x4894d8ff } else { 0x367ec8ff }),
                    (1., if hot { 0x30589ef0 } else { 0x224c8ce0 }),
                ],
            );
            c.border(
                inset(disc, 0.5),
                17.5,
                if hot { 0x80c4ecff } else { 0x48a8dcff },
                1.,
            );
        }
        let col = if i == 1 || hot { WHITE } else { 0xffc6d4e8 };
        let optical = if i == 1 { 1. } else { 0. };
        c.sym(
            glyph,
            b(a.x + optical + nx * 2.6, a.y + ny * 2., a.w, a.h),
            if i == 1 { 19 } else { 17 },
            col,
        );
        button(c, s, hit, a, act, 22.);
    }

    let x = card.x + 17.;
    let width = card.w - 34.;
    let top = card.y + if compact { 56. } else { 66. };
    c.fill(b(x, top, width, 3.), 1.5, 0x24dce8ff);
    if !compact {
        c.fill(b(x, top + 12., 5.5, 5.5), 2.75, 0x689ebce0);
        c.text(
            "Press Play to resume",
            b(x + 12., top + 5., 200., 20.),
            12,
            FAINT,
        );
    }
}

fn track_time(secs: i64) -> String {
    let secs = secs.max(0);
    if secs >= 3600 {
        format!("{}:{:02}:{:02}", secs / 3600, (secs / 60) % 60, secs % 60)
    } else {
        format!("{}:{:02}", secs / 60, secs % 60)
    }
}

// The backdrop and title move independently from the dock into this card.
// Text, icons and the timeline are always rasterized at the display scale.
pub fn player_card(compact: bool) -> Box2 {
    if compact {
        b(17., 130., 382., 71.)
    } else {
        b(17., 73., 382., 100.)
    }
}
pub fn player_title(compact: bool) -> Box2 {
    let card = player_card(compact);
    b(
        card.x + 17.,
        card.y + if compact { 5. } else { 9. },
        201.,
        if compact { 24. } else { 25.5 },
    )
}
pub fn player_backdrop(c: &Canvas, s: &State, r: Box2) {
    if s.song.backdrop.w > 0 {
        c.cover_image(&s.song.backdrop, r, 17.);
    } else {
        c.gradient(r, 17., &[(0., 0xff2a405b), (1., 0xff1e2a3d)]);
        c.reflection(r, 17., (r.w * 0.84, 0.), (180., 94.), 0x316ab0ea);
    }
    c.gradient(
        r,
        17.,
        &[(0., 0x09131e2b), (0.57, 0x22101826), (1., 0x58080f1e)],
    );
    c.border(inset(r, 0.45), 16.55, 0x23e5f3ff, 0.9);
}
fn player(c: &Canvas, s: &State, card: Box2, hover: Option<(Action, f32, f32)>, hit: &mut Hits) {
    let compact = s.toast.is_some();
    let song = &s.song;
    let title = player_title(compact);
    let caption = if !song.artist.is_empty() {
        song.artist.as_str()
    } else if song.playing {
        "Now playing"
    } else {
        "Paused"
    };
    let label = 0xffe0e9f4;
    c.text(
        caption,
        b(title.x, title.y + title.h - 1., title.w, 21.),
        14,
        label,
    );
    let controls_y = card.y + if compact { 6. } else { 11. };
    for (i, glyph) in [
        "\u{e892}",
        if song.playing { "\u{e769}" } else { "\u{e768}" },
        "\u{e893}",
    ]
    .iter()
    .enumerate()
    {
        let act = Media(i as i8 - 1);
        let a = b(241. + i as f32 * 51., controls_y, 44., 44.);
        let (nx, ny, _) = pull(hover, act);
        c.sym(
            glyph,
            b(a.x + nx * 2.6, a.y + ny * 2., a.w, a.h),
            if i == 1 { 21 } else { 18 },
            WHITE,
        );
        button(c, s, hit, a, act, 16.);
    }
    let x = title.x;
    let width = card.w - 34.;
    let top = card.y + if compact { 55. } else { 64. };
    if song.len > 0 {
        let ratio = (song.pos as f32 / song.len as f32).clamp(0., 1.);
        c.fill(b(x, top, width, 3.5), 1.75, 0x45e0edff);
        if ratio > 0. {
            c.fill(b(x, top, (width * ratio).max(3.5), 3.5), 1.75, 0xffd8efff);
        }
        if !compact {
            c.text(
                &track_time(song.pos.clamp(0, song.len)),
                b(x, top + 7., 150., 20.),
                12,
                label,
            );
            c.right(
                &track_time(song.len),
                b(x + width - 150., top + 7., 150., 20.),
                12,
                label,
            );
        }
    } else if !compact {
        c.line(x, top, x + width, top, 0x33e0edff, 1.);
        c.fill(
            b(x, top + 14., 6., 6.),
            3.,
            if song.playing { 0xff9de5ce } else { label },
        );
        c.text(
            if song.playing { "Playing" } else { "Paused" },
            b(x + 14., top + 7., 150., 20.),
            12,
            label,
        );
    }
}

fn day(c: &Canvas, s: &State, hover: Option<(Action, f32, f32)>, hit: &mut Hits) {
    let t = s.now;
    c.bold(&greeting(s), b(21., 12., 270., 30.), 19, WHITE);
    c.text(&s.date(), b(21., 40., 249., 20.), 14, DIM);
    c.mid(&s.clock(), b(296., 13., 101., 46.), 25, WHITE);
    if let Some(n) = &s.toast {
        let info = b(17., 73., 382., 49.);
        tile_surface(c, info, 15.);
        crate::banner::detail(c, n, info, hit);
    }
    let compact = s.toast.is_some();
    let card = player_card(compact);
    if s.song.title.is_empty() {
        player_idle(c, s, card, hover, hit);
    } else {
        player(c, s, card, hover, hit);
    }
    let row = |x: f32, index: f32| {
        if compact {
            b(x, 210. + 74. * index, 187., 65.)
        } else {
            b(x, 183. + 83. * index, 187., 73.)
        }
    };
    let remaining = s.remaining().unwrap_or_default();
    let active = |time| s.timer.is_some_and(|(_, d)| d == time);
    tile(
        c,
        s,
        hover,
        hit,
        row(17., 0.),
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
        hover,
        hit,
        row(212., 0.),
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
        hover,
        hit,
        row(17., 1.),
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
        hover,
        hit,
        row(212., 1.),
        "\u{e737}",
        "Workspace",
        &format!("{} open windows", s.wins.len()),
        Workspace,
    );
    tile(
        c,
        s,
        hover,
        hit,
        row(17., 2.),
        "\u{e73e}",
        "To do",
        &format!("{} remaining", s.tasks.len()),
        FocusEntry,
    );
    tile(
        c,
        s,
        hover,
        hit,
        row(212., 2.),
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
        let act = Done(start + i);
        let (nx, ny, hot) = pull(hover, act);
        c.fill(a, 9., 0x10ffffff);
        button(c, s, hit, a, act, 9.);
        c.border(
            b(a.x + 12. + nx * 2.5, a.y + 9. + ny * 1.8, 12., 12.),
            6.,
            if hot { WHITE } else { DIM },
            1.,
        );
        c.bold(
            task,
            b(a.x + 35. + nx * 1.5, a.y + ny, 308., 30.),
            14,
            WHITE,
        );
    }
    hit.push((field_rect(), Entry));
}
pub fn stat_cards() -> [Box2; 2] {
    [b(16., 62., 364., 104.), b(16., 174., 364., 74.)]
}
pub fn system(c: &Canvas, s: &State, hover: Option<(Action, f32, f32)>, hit: &mut Hits) {
    hit.clear();
    c.bold("System activity", b(22., 12., 212., 40.), 21, WHITE);
    let top_toggle = b(240., 20., 92., 26.);
    let toggle_act = Suite(crate::suite::ui_surface::SuiteUiCmd::ActivityToggleConsumers);
    hit.push((top_toggle, toggle_act));
    let (_, _, thot) = pull(hover, toggle_act);
    c.fill(
        top_toggle,
        13.,
        if s.suite_ui.show_consumers {
            0x327cc6ff
        } else if thot {
            HOVER
        } else {
            TILE
        },
    );
    if s.suite_ui.show_consumers {
        c.border(inset(top_toggle, 0.5), 12.5, 0x70a8dcff, 0.9);
    }
    c.mid(
        if s.suite_ui.show_consumers {
            "Controls ▴"
        } else {
            "Top apps ▾"
        },
        top_toggle,
        11,
        WHITE,
    );
    let close = b(340., 16., 34., 34.);
    hit.push((close, Dismiss));
    let (cnx, cny, chot) = pull(hover, Dismiss);
    c.sym(
        "\u{e711}",
        b(close.x + cnx * 2.4, close.y + cny * 1.8, close.w, close.h),
        14,
        if chot { WHITE } else { DIM },
    );
    let stat = &s.stats;
    let cards = stat_cards();
    tile_surface(c, cards[0], 15.);
    c.bold("CPU", b(31., 69., 90., 20.), 13, DIM);
    c.text(
        &format!("Peak {}%", stat.peak_cpu()),
        b(31., 136., 96., 20.),
        12,
        DIM,
    );
    tile_surface(c, cards[1], 15.);
    c.bold("Memory", b(31., 181., 106., 28.), 14, 0xffe6ecf5);
    c.right(
        &format!("{:.1} / {:.1} GiB  ·  {}%", stat.used, stat.total, stat.mem),
        b(144., 181., 221., 28.),
        14,
        WHITE,
    );
    c.fill(b(31., 219., 334., 8.), 4., 0x24dce8ff);
    let mem_pct = stat.mem.min(100);
    if mem_pct > 0 {
        c.gradient(
            b(31., 219., (3.34 * mem_pct as f32).max(8.), 8.),
            4.,
            &[(0., 0xff86ceff), (1., 0xff5ea8ff)],
        );
    }
    // Feature #28: Activity Monitor Pro grouped top consumers view (polled strictly while open).
    if s.suite_ui.show_consumers {
        let card = b(16., 256., 364., 156.);
        tile_surface(c, card, 15.);
        c.bold(
            "Top Consumers (Grouped)",
            b(28., 263., 210., 22.),
            13,
            WHITE,
        );
        let tm = b(266., 262., 102., 22.);
        hit.push((tm, Open("taskmgr.exe")));
        let (_, _, tmhot) = pull(hover, Open("taskmgr.exe"));
        c.fill(tm, 8., if tmhot { HOVER } else { TILE });
        c.mid("Task Manager", tm, 11, WHITE);
        if s.suite_ui.top_consumers.is_empty() {
            c.mid(
                "Sampling live grouped consumers...",
                b(24., 312., 348., 32.),
                13,
                DIM,
            );
        } else {
            for (idx, row) in s.suite_ui.top_consumers.iter().take(4).enumerate() {
                let ry = 290. + idx as f32 * 29.;
                let rbox = b(24., ry, 348., 25.);
                c.fill(rbox, 8., 0x10ffffff);
                c.bold(&row.name, b(rbox.x + 8., ry + 2., 146., 21.), 12, WHITE);
                c.right(
                    &format!("{:.1}% · {} MiB", row.cpu_pct, row.mem_mb),
                    b(rbox.x + 156., ry + 2., 126., 21.),
                    11,
                    DIM,
                );
                let eco_btn = b(rbox.x + 288., ry + 2., 54., 21.);
                if row.protected {
                    c.mid("Sys", eco_btn, 10, FAINT);
                } else {
                    let eact = Suite(crate::suite::ui_surface::SuiteUiCmd::ActivityEcoProcess(
                        row.pid,
                    ));
                    hit.push((eco_btn, eact));
                    let (_, _, ehot) = pull(hover, eact);
                    c.fill(
                        eco_btn,
                        7.,
                        if row.eco_mode {
                            0x385ce6a0
                        } else if ehot {
                            HOVER
                        } else {
                            TILE
                        },
                    );
                    c.mid(
                        if row.eco_mode { "Eco ✓" } else { "Eco" },
                        eco_btn,
                        10,
                        if row.eco_mode { 0xff8ef5be } else { WHITE },
                    );
                }
            }
        }
        return;
    }
    let glint = b(16., 256., 364., 46.);
    tile_surface(c, glint, 15.);
    c.bold("Glint", b(31., 256., 50., 46.), 13, WHITE);
    let glint_w = c.label_width("Glint", 13);
    c.text(
        &format!("· {:.1} MiB working set", stat.own),
        b(31. + glint_w + 5., 256., 175., 46.),
        12,
        DIM,
    );
    if s.key_available {
        let win_on = crate::winkey::ENABLED.load(std::sync::atomic::Ordering::Relaxed);
        let badge = b(232., 265., 138., 28.);
        hit.push((badge, WinKey));
        let (wnx, wny, whot) = pull(hover, WinKey);
        let keycap = b(236. + wnx * 2.4, 269. + wny * 1.8, 36., 20.);
        c.fill(keycap, 6., if win_on { 0x2a7cc6ff } else { 0x16ffffff });
        c.border(
            inset(keycap, 0.5),
            5.5,
            if win_on {
                if whot {
                    0xb4d0f4ff
                } else {
                    0x70a6dcff
                }
            } else {
                0x30ffffff
            },
            1.,
        );
        c.mid("Win", keycap, 11, if win_on { 0xffeaf6ff } else { DIM });
        c.bold(
            "+ Open Glint",
            b(278. + wnx * 1.3, 265. + wny * 0.9, 90., 28.),
            12,
            if win_on { WHITE } else { DIM },
        );
    } else {
        c.right(
            if s.shortcut {
                "Ctrl + Alt + Space"
            } else {
                "Click Start icon"
            },
            b(238., 256., 130., 46.),
            11,
            DIM,
        );
    }
    let lift = b(16., 312., 364., 44.);
    tile_surface(c, lift, 12.5);
    hit.push((lift, Lift));
    let (lnx, lny, lhot) = pull(hover, Lift);
    let lift_label = if s.lifted {
        "Return dock to bottom"
    } else {
        "Lift dock above other controls"
    };
    let text_w = c.label_width(lift_label, 14).min(300.);
    let total_w = 18. + text_w;
    let start_x = lift.x + (lift.w - total_w) * 0.5;
    c.triangle(
        start_x + 4.5 + lnx * 3.,
        lift.y + lift.h * 0.5 + lny * 2.2,
        9.,
        5.5,
        !s.lifted,
        if lhot { 0xffd6f0ff } else { 0xffe8f0fc },
    );
    c.bold(
        lift_label,
        b(start_x + 18. + lnx * 1.5, lift.y + lny, text_w + 8., lift.h),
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
            136.,
        ),
        ("Task Manager", Open("taskmgr.exe"), 132.),
        ("Quit", Exit, 80.),
    ];
    let mut x = 16.;
    for (txt, act, w) in row {
        let a = b(x, 366., w, 46.);
        let (rnx, rny, rhot) = pull(hover, act);
        let tw = c.label_width(txt, 13);
        let (icon_w, gap) = if act == Exit { (14., 5.) } else { (15., 6.) };
        let total = icon_w + gap + tw;
        let sx = (a.x + (a.w - total) * 0.5).max(a.x + 8.);
        let ix = sx + rnx * 2.6;
        let iy = a.y + (a.h - 14.) * 0.5 + rny * 1.8;
        let lx = sx + icon_w + gap + rnx * 1.3;
        let lw = (a.x + a.w - 6. - lx).max(tw + 4.);
        if act == Exit {
            c.fill(a, 14., 0x24e05868);
            c.border(inset(a, 0.5), 13.5, 0x38ff8c96, 1.);
            let col = if rhot { 0xffffd4da } else { 0xffffa6b0 };
            c.sym("\u{e7e8}", b(ix, a.y + rny * 1.8, icon_w, a.h), 13, col);
            c.bold(txt, b(lx, a.y + rny * 0.9, lw, a.h), 13, col);
        } else {
            tile_surface(c, a, 12.5);
            let icol = if rhot { 0xffd6f0ff } else { 0xffd0dcf0 };
            if act == Motion {
                let rgb = icol & 0x00ff_ffff;
                c.border(b(ix + 0.5, iy + 4.5, 9., 9.), 4.5, rgb | 0x4200_0000, 1.05);
                c.border(
                    b(ix + 2.5, iy + 2.5, 9.5, 9.5),
                    4.75,
                    rgb | 0x8000_0000,
                    1.1,
                );
                c.border(b(ix + 4.5, iy + 0.5, 10., 10.), 5., icol, 1.25);
            } else {
                c.border(b(ix, iy + 1., 14., 12.), 2.5, icol, 1.25);
                let my = iy + 7.2;
                c.polyline(
                    &[
                        (ix + 2.2, my),
                        (ix + 4.8, my),
                        (ix + 6.3, my - 3.2),
                        (ix + 8.1, my + 2.8),
                        (ix + 9.6, my - 1.2),
                        (ix + 11.8, my),
                    ],
                    icol,
                    1.2,
                );
            }
            c.bold(txt, b(lx, a.y + rny * 0.9, lw, a.h), 13, WHITE);
        }
        hit.push((a, act));
        x += w + 8.;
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
