use super::{Detail, SuiteUiCmd};
use crate::{
    model::Action,
    paint::{b, Canvas, HOVER},
    theme_studio::ThemeTokens,
    ui::Hits,
};

pub(super) fn capacity(height: f32) -> usize {
    ((height - 207.) / 46.).floor().max(1.) as usize
}

impl Detail {
    pub(crate) fn draw(
        &self,
        c: Option<&Canvas>,
        size: (f32, f32),
        tokens: &ThemeTokens,
        hover: Option<(Action, f32, f32)>,
        hit: &mut Hits,
    ) {
        let (w, h) = size;
        let p = tokens.palette;
        let text = p.ink_primary;
        let dim = p.ink_secondary;
        let accent = p.accent_primary;
        let danger = p.accent_danger;
        let hot = |a| hover.is_some_and(|(cmd, _, _)| cmd == a);
        let width = w - 32.;
        let row_count = capacity(h);
        let start = self.selected / row_count * row_count;
        let pages = self.page.rows.len().div_ceil(row_count).max(1);
        let mut button = |r, label: &str, key| {
            let a = Action::Suite(SuiteUiCmd::DetailKey(key));
            hit.push((r, a));
            if let Some(c) = c {
                c.fill(r, 10., if hot(a) { HOVER } else { p.tile_fill });
                c.mid(label, r, 12, text);
            }
        };
        button(
            b(16., 14., 76., 30.),
            if self.pending.is_some() {
                "Cancel"
            } else {
                "‹  Back"
            },
            27,
        );
        // A second click at the original location must never confirm a
        // disruptive action. Keep approval separate from the selected row.
        if self.pending.is_some() {
            button(b(w - 90., 14., 74., 30.), "Confirm", 13);
        } else {
            button(b(w - 90., 14., 74., 30.), "Refresh", 116);
        }
        if pages > 1 {
            button(b(w - 158., h - 47., 40., 30.), "‹", 33);
            button(b(w - 56., h - 47., 40., 30.), "›", 34);
        }
        if let Some(c) = c {
            c.mid(self.id.meta().title, b(98., 14., w - 194., 30.), 15, text);
            c.text(&self.page.summary, b(20., 51., width - 8., 24.), 13, dim);
            if !self.page.hint.is_empty() {
                let rect = b(16., 81., width, 36.);
                c.fill(rect, 11., p.tile_fill);
                c.border(rect, 11., accent, 0.85);
                let mut tail = self.input.as_str();
                if tail.chars().count() > 145 {
                    tail = &tail[tail.char_indices().rev().nth(144).unwrap().0..];
                }
                while !tail.is_empty() && c.text_width(tail, 13) > width - 32. {
                    tail = &tail[tail.chars().next().unwrap().len_utf8()..];
                }
                let ink = if self.input.is_empty() { dim } else { text };
                c.text(
                    if self.input.is_empty() {
                        &self.page.hint
                    } else {
                        tail
                    },
                    b(28., 81., width - 24., 36.),
                    13,
                    ink,
                );
                let x = 28. + c.text_width(tail, 13);
                c.line(x, 91., x, 107., accent, 1.);
            } else {
                c.text("Choose an action", b(20., 82., width - 8., 30.), 12, accent);
            }
            if pages > 1 {
                c.mid(
                    &format!("{} / {}", start / row_count + 1, pages),
                    b(w - 117., h - 47., 60., 30.),
                    11,
                    dim,
                );
            }
            let feedback = if self.pending.is_some() {
                "Choose Confirm or press Enter. Esc cancels."
            } else if self.message.is_empty() {
                "↑ ↓  Select     Enter  Run     Esc  Back"
            } else {
                &self.message
            };
            c.text(
                feedback,
                b(18., h - 53., width - if pages > 1 { 154. } else { 4. }, 40.),
                12,
                if self.pending.is_some() || (self.error && !self.message.is_empty()) {
                    danger
                } else {
                    dim
                },
            );
        }
        for (i, row) in self
            .page
            .rows
            .iter()
            .enumerate()
            .skip(start)
            .take(row_count)
        {
            let a = Action::Suite(SuiteUiCmd::DetailRow(i));
            let r = b(16., 126. + 46. * (i - start) as f32, width, 42.);
            let confirm = self.pending == Some(i);
            if !confirm {
                hit.push((r, a));
            }
            if let Some(c) = c {
                let color = if confirm { danger } else { accent };
                let selected = self.selected == i;
                c.fill(
                    r,
                    11.,
                    if selected {
                        (color & 0xffffff) | 0x26000000
                    } else if hot(a) {
                        HOVER
                    } else {
                        p.tile_fill
                    },
                );
                if selected {
                    c.border(r, 11., (color & 0xffffff) | 0x90000000, 0.9);
                }
                let space = width - 96.;
                c.bold(&row.title, b(29., r.y + 2., space, 20.), 13, text);
                c.text(&row.detail, b(29., r.y + 20., space, 19.), 11, dim);
                c.mid(
                    if confirm {
                        "Selected"
                    } else if row.confirm {
                        "Review"
                    } else {
                        "›"
                    },
                    b(w - 94., r.y, 70., 42.),
                    if row.confirm { 12 } else { 18 },
                    color,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeated_click_on_review_cannot_confirm() {
        use crate::suite::ui_surface::{collect_hits, SuitePanelTab, SuiteUiSnapshot};
        let mut page = super::super::Page::new("Review", "");
        page.confirm(7, "Shutdown", "Save work first");
        let mut ui = SuiteUiSnapshot {
            detail: Some(Detail {
                id: crate::suite::FeatureId::F21PowerOverlay,
                page,
                input: String::new(),
                selected: 0,
                pending: None,
                error: false,
                message: String::new(),
            }),
            ..Default::default()
        };
        let hits = collect_hits(700., 540., &ui, SuitePanelTab::Overview);
        let (row, _) = hits
            .iter()
            .find(|(_, a)| *a == Action::Suite(SuiteUiCmd::DetailRow(0)))
            .unwrap();
        assert_eq!(ui.detail.as_mut().unwrap().activate(0), None);
        let pending = collect_hits(700., 540., &ui, SuitePanelTab::Overview);
        assert!(!pending.iter().any(|(r, _)| r.has(row.x + 10., row.y + 10.)));
        assert!(pending
            .iter()
            .any(|(_, a)| *a == Action::Suite(SuiteUiCmd::DetailKey(13))));
    }

    #[test]
    fn every_visible_action_has_exactly_one_hit_and_keyboard_selection_pages() {
        use crate::suite::ui_surface::{collect_hits, SuitePanelTab, SuiteUiSnapshot};
        let mut page = super::super::Page::new("Devices", "Filter");
        for key in 0..37 {
            page.row(400 + key, "A", "B")
        }
        for (w, h) in [(360., 360.), (430., 482.), (700., 540.)] {
            let mut ui = SuiteUiSnapshot {
                detail: Some(Detail {
                    id: crate::suite::FeatureId::F03AudioStudio,
                    page: page.clone(),
                    input: "🎵".into(),
                    selected: 0,
                    pending: None,
                    error: false,
                    message: String::new(),
                }),
                ..Default::default()
            };
            let mut seen = Vec::new();
            for i in (0..37).step_by(capacity(h)) {
                ui.detail.as_mut().unwrap().selected = i;
                let hits = collect_hits(w, h, &ui, SuitePanelTab::Overview);
                for (rect, act) in &hits {
                    assert!(
                        rect.x >= 0.
                            && rect.y >= 0.
                            && rect.x + rect.w <= w
                            && rect.y + rect.h <= h
                    );
                    let count = hits
                        .iter()
                        .filter(|(other, _)| {
                            other.has(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5)
                        })
                        .count();
                    assert_eq!(count, 1);
                    if let Action::Suite(SuiteUiCmd::DetailRow(index)) = act {
                        seen.push(*index);
                    }
                }
            }
            assert_eq!(seen, (0..37).collect::<Vec<_>>());
        }
    }

    #[test]
    fn rows_fit_the_smallest_available_panel() {
        for h in [360., 430., 480., 540.] {
            assert!(126. + capacity(h) as f32 * 46. < h - 53.);
        }
    }
}
