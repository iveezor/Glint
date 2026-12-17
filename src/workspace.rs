//! Switch between open windows without leaving the center pill. Use the
//! dock's existing group icons and window snapshot. No captures or enumeration
//! on hover. Refresh titles on demand, never shuffle a list during a click.
use crate::{
    model::{Action, Mode, State, Target},
    paint::*,
    ui,
};
pub const PAGE: usize = 6;
pub fn pages(count: usize) -> i32 {
    count.div_ceil(PAGE).max(1) as i32
}
fn page_span(count: usize, page: i32) -> std::ops::Range<usize> {
    let start = page.clamp(0, pages(count) - 1) as usize * PAGE;
    start..count.min(start + PAGE)
}
pub fn draw(c: &Canvas, s: &State, hits: &mut ui::Hits) {
    let n = s.wins.len();
    let count = pages(n);
    let page = s.page.clamp(0, count - 1);
    c.bold("Workspace", b(58., 11., 220., 39.), 22, WHITE);
    c.text(
        &format!("{n} open window{}", if n == 1 { "" } else { "s" }),
        b(59., 48., 230., 20.),
        13,
        DIM,
    );
    for (x, g, a) in [
        (14., "\u{e72b}", Action::Show(Mode::Day)),
        (321., "\u{e72c}", Action::Workspace),
        (364., "\u{e711}", Action::Show(Mode::Bar)),
    ] {
        let r = b(x, 16., 36., 36.);
        c.sym(
            g,
            r,
            16,
            if a == Action::Workspace {
                0xffa9d8ff
            } else {
                WHITE
            },
        );
        hits.push((r, a));
    }
    if n == 0 {
        c.fill(b(176., 182., 64., 64.), 32., 0x187abcff);
        c.sym("\u{e737}", b(176., 182., 64., 64.), 28, 0xff9edaff);
        c.mid("No windows open", b(14., 258., 388., 30.), 17, WHITE);
        c.mid(
            "Open an app or switch desktops below.",
            b(14., 291., 388., 26.),
            13,
            DIM,
        );
    }
    for (row, j) in page_span(n, page).enumerate() {
        let win = &s.wins[j];
        let y = 81. + 66. * row as f32;
        let r = b(15., y, 386., 60.);
        tile_surface(c, r, 17.);
        let area = b(31., y + 14., 32., 32.);
        let group = s.groups.iter().find(|g| g.wins.contains(&j));
        let mut name = win.exe.as_str();
        if let Some(g) = group {
            let item = g.item(s);
            ui::icon(c, item, area);
            name = &item.name;
        } else {
            c.sym("\u{e737}", area, 22, 0xff9edaff);
        }
        c.bold(
            if win.name.is_empty() { name } else { &win.name },
            b(78., y + 6., 282., 25.),
            14,
            WHITE,
        );
        c.text(
            if name.is_empty() || name == win.name {
                "Open window"
            } else {
                name
            },
            b(78., y + 30., 277., 23.),
            12,
            DIM,
        );
        c.sym("\u{e76c}", b(365., y, 23., 60.), 11, FAINT);
        hits.push((r, Action::Run(Target::Window(j))));
    }
    c.line(26., 480., 390., 480., 0x21ffffff, 1.);
    let task = b(15., 493., 137., 36.);
    c.fill(task, 18., 0x1e91caff);
    c.sym("\u{e7c4}", b(26., 493., 26., 36.), 15, 0xffaddeff);
    c.mid("Task view", b(52., 493., 85., 36.), 14, 0xffc1e4ff);
    hits.push((task, Action::Desktop(crate::desktop::Tool::TaskView)));
    if !s.note.is_empty() {
        c.right(&s.note, b(155., 491., 241., 38.), 12, DIM);
    } else if count > 1 {
        c.right(
            &format!("{} / {count}", page + 1),
            b(183., 493., 115., 36.),
            14,
            DIM,
        );
        for (x, g, d) in [(316., "\u{e76b}", -1), (362., "\u{e76c}", 1)] {
            let r = b(x, 493., 36., 36.);
            c.sym(g, r, 13, WHITE);
            hits.push((r, Action::Page(d)));
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_lost_or_duplicated_windows_across_pages() {
        for n in 0..257 {
            let indices: Vec<_> = (0..pages(n)).flat_map(|p| page_span(n, p)).collect();
            assert_eq!(indices, (0..n).collect::<Vec<_>>());
            assert_eq!(page_span(n, 999).end, n);
            assert_eq!(page_span(n, -1).start, 0);
        }
    }
}
