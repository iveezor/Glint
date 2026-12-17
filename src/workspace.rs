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
fn pull(hover: Option<(Action, f32, f32)>, action: Action) -> Option<(f32, f32)> {
    hover.and_then(|(a, nx, ny)| (a == action).then_some((nx, ny)))
}
fn shift(r: Box2, dx: f32, dy: f32) -> Box2 {
    b(r.x + dx, r.y + dy, r.w, r.h)
}
pub fn draw(c: &Canvas, s: &State, hover: Option<(Action, f32, f32)>, hits: &mut ui::Hits) {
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
        let p = pull(hover, a);
        let draw_r = p.map_or(r, |(nx, ny)| shift(r, nx * 2.2, ny * 1.8));
        c.sym(
            g,
            draw_r,
            16,
            if a == Action::Workspace {
                if p.is_some() {
                    0xffd0ecff
                } else {
                    0xffa9d8ff
                }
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
        let action = Action::Run(Target::Window(j));
        let p = pull(hover, action);
        let (ix, iy) = p.map_or((0., 0.), |(nx, ny)| (nx * 2.8, ny * 2.0));
        let (tx, ty) = p.map_or((0., 0.), |(nx, ny)| (nx * 1.3, ny * 0.9));
        tile_surface(c, r, 17.);
        let area = shift(b(31., y + 14., 32., 32.), ix, iy);
        let group = s.groups.iter().find(|g| g.wins.contains(&j));
        let mut name = win.exe.as_str();
        if let Some(g) = group {
            let item = g.item(s);
            ui::icon(c, item, area);
            name = &item.name;
        } else {
            c.sym(
                "\u{e737}",
                area,
                22,
                if p.is_some() { 0xffc6e8ff } else { 0xff9edaff },
            );
        }
        c.bold(
            if win.name.is_empty() { name } else { &win.name },
            shift(b(78., y + 6., 282., 25.), tx, ty),
            14,
            WHITE,
        );
        c.text(
            if name.is_empty() || name == win.name {
                "Open window"
            } else {
                name
            },
            shift(b(78., y + 30., 277., 23.), tx, ty),
            12,
            if p.is_some() { 0xffc2d2e8 } else { DIM },
        );
        c.sym(
            "\u{e76c}",
            shift(
                b(365., y, 23., 60.),
                p.map_or(0., |(nx, _)| nx * 1.8 + 1.5),
                ty,
            ),
            11,
            if p.is_some() { 0xffc8e4ff } else { FAINT },
        );
        hits.push((r, action));
    }
    c.line(26., 480., 390., 480., 0x21ffffff, 1.);
    let task = b(15., 493., 137., 36.);
    let fp = pull(hover, Action::Expose);
    let (fix, fiy) = fp.map_or((0., 0.), |(nx, ny)| (nx * 2.8, ny * 2.0));
    let (ftx, fty) = fp.map_or((0., 0.), |(nx, ny)| (nx * 1.3, ny * 0.9));
    c.fill(
        task,
        18.,
        if fp.is_some() { 0x2896d0ff } else { 0x1e91caff },
    );
    c.sym(
        "\u{e7c4}",
        shift(b(26., 493., 26., 36.), fix, fiy),
        15,
        if fp.is_some() { 0xffd2eeff } else { 0xffaddeff },
    );
    c.mid(
        "Full view",
        shift(b(52., 493., 85., 36.), ftx, fty),
        14,
        if fp.is_some() { 0xffe0f2ff } else { 0xffc1e4ff },
    );
    hits.push((task, Action::Expose));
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
            let action = Action::Page(d);
            let draw_r = pull(hover, action).map_or(r, |(nx, ny)| shift(r, nx * 2.2, ny * 1.8));
            c.sym(g, draw_r, 13, WHITE);
            hits.push((r, action));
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
