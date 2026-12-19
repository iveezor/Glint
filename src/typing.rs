//! Single-line entry for the launcher and Today. WM_CHAR delivers UTF-16
//! code units. Clipboard access is confined to an explicit paste command.
use windows::Win32::{
    Foundation::{HGLOBAL, HWND},
    System::{DataExchange::*, Memory::*, Ole::CF_UNICODETEXT},
};
const LIMIT: usize = 120;

pub fn unit(pending: &mut Option<u16>, next: u16) -> Option<char> {
    let first = pending.take();
    match next {
        0xd800..=0xdbff => {
            *pending = Some(next);
            None
        }
        0xdc00..=0xdfff => char::decode_utf16([first?, next]).next()?.ok(),
        _ => char::from_u32(next as u32),
    }
}
pub fn append(text: &mut String, block: &str) -> bool {
    append_bounded(text, block, LIMIT)
}
fn append_bounded(text: &mut String, block: &str, limit: usize) -> bool {
    let room = limit.saturating_sub(text.chars().count());
    let start = text.len();
    text.extend(
        block
            .chars()
            .take_while(|&c| c != '\0')
            .filter_map(|c| match c {
                '\n' | '\t' => Some(' '),
                _ if c.is_control() => None,
                _ => Some(c),
            })
            .take(room),
    );
    text.len() != start
}
pub fn paste(hwnd: HWND, text: &mut String) -> bool {
    paste_bounded(hwnd, text, LIMIT)
}
pub fn paste_long(hwnd: HWND, text: &mut String) -> bool {
    paste_bounded(hwnd, text, 4096)
}
fn paste_bounded(hwnd: HWND, text: &mut String, limit: usize) -> bool {
    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return false;
        }
        let mut changed = false;
        if let Ok(h) = GetClipboardData(CF_UNICODETEXT.0 as u32) {
            let mem = HGLOBAL(h.0);
            let len = (GlobalSize(mem) / 2).min(4 * limit + 4);
            let data = GlobalLock(mem).cast::<u16>();
            if !data.is_null() {
                let slice = std::slice::from_raw_parts(data, len);
                let mut end = slice.iter().position(|&u| u == 0).unwrap_or(len);
                if end > 0 && (0xd800..=0xdbff).contains(&slice[end - 1]) {
                    end -= 1;
                }
                changed = append_bounded(text, &String::from_utf16_lossy(&slice[..end]), limit);
                let _ = GlobalUnlock(mem);
            }
        }
        let _ = CloseClipboard();
        changed
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_script_input_and_partial_pairs() {
        let mut pending = None;
        let sample = "Папка 🌊 你好 שלום";
        let got: String = sample
            .encode_utf16()
            .filter_map(|u| unit(&mut pending, u))
            .collect();
        assert_eq!(got, sample);
        assert_eq!(unit(&mut pending, 0xdc00), None);
        assert_eq!(unit(&mut pending, 0xd811), None);
        assert_eq!(unit(&mut pending, b'A' as u16), Some('A'));
    }
    #[test]
    fn paste_is_single_line_bounded_and_does_not_submit() {
        let mut s = String::new();
        assert!(append(&mut s, "a\r\nb\t📁\0no"));
        assert_eq!(s, "a b 📁");
        assert!(append(&mut s, &"🌍".repeat(300)));
        assert_eq!(s.chars().count(), LIMIT);
        assert!(!append(&mut s, "x"));
    }
}

/// A single-line draft. Byte offsets are kept on UTF-8 boundaries. DirectWrite
/// supplies the corresponding UTF-16 position for mouse and caret geometry.
#[derive(Clone, Default, PartialEq)]
pub struct Field {
    pub text: String,
    pub focused: bool,
    pos: usize,
    anchor: usize,
}
impl Field {
    pub fn caret(&self) -> u32 {
        self.text[..self.pos].encode_utf16().count() as u32
    }
    pub fn selection(&self) -> (u32, u32) {
        let end = self.text[..self.anchor].encode_utf16().count() as u32;
        let pos = self.caret();
        (end.min(pos), end.abs_diff(pos))
    }
    fn set(&mut self, pos: usize, extend: bool) {
        self.pos = pos;
        if !extend {
            self.anchor = pos;
        }
        self.focused = true;
    }
    pub fn seek(&mut self, utf16: u32, extend: bool) {
        let mut consumed = 0;
        let mut byte = 0;
        for c in self.text.chars() {
            consumed += c.len_utf16() as u32;
            if consumed > utf16 {
                break;
            }
            byte += c.len_utf8();
        }
        self.set(byte, extend);
    }
    fn range(&self) -> std::ops::Range<usize> {
        self.pos.min(self.anchor)..self.pos.max(self.anchor)
    }
    fn erase(&mut self) {
        let span = self.range();
        self.set(span.start, false);
        self.text.replace_range(span, "");
    }
    pub fn insert(&mut self, block: &str) {
        let mut clean = String::new();
        if !append(&mut clean, block) {
            return;
        }
        self.erase();
        let room = LIMIT.saturating_sub(self.text.chars().count());
        let cut = clean
            .char_indices()
            .nth(room)
            .map_or(clean.len(), |(idx, _)| idx);
        let addition = &clean[..cut];
        self.text.insert_str(self.pos, addition);
        self.set(self.pos + addition.len(), false);
    }
    fn prev(&self) -> usize {
        self.text[..self.pos]
            .char_indices()
            .next_back()
            .map_or(0, |t| t.0)
    }
    fn next(&self) -> usize {
        self.pos
            + self.text[self.pos..]
                .chars()
                .next()
                .map_or(0, char::len_utf8)
    }
    pub fn backspace(&mut self) {
        if self.anchor == self.pos {
            self.anchor = self.prev();
        }
        self.erase();
    }
    pub fn navigate(&mut self, key: u16, shift: bool, ctrl: bool) -> bool {
        use windows::Win32::UI::Input::KeyboardAndMouse::*;
        let selection = self.range();
        match VIRTUAL_KEY(key) {
            VK_A if ctrl => {
                self.anchor = 0;
                self.set(self.text.len(), true);
            }
            VK_BACK if ctrl => {
                if selection.is_empty() {
                    self.anchor = self.text[..self.pos]
                        .trim_end()
                        .trim_end_matches(|c: char| !c.is_whitespace())
                        .len();
                }
                self.erase();
            }
            VK_DELETE => {
                if selection.is_empty() {
                    self.anchor = self.next();
                }
                self.erase();
            }
            VK_HOME => self.set(0, shift),
            VK_END => self.set(self.text.len(), shift),
            VK_LEFT | VK_RIGHT => {
                let fwd = key == VK_RIGHT.0;
                let pos = if !shift && !selection.is_empty() {
                    if fwd {
                        selection.end
                    } else {
                        selection.start
                    }
                } else if ctrl && fwd {
                    let rest = &self.text[self.pos..];
                    let rest = rest
                        .trim_start_matches(|c: char| !c.is_whitespace())
                        .trim_start();
                    self.text.len() - rest.len()
                } else if ctrl {
                    self.text[..self.pos]
                        .trim_end()
                        .trim_end_matches(|c: char| !c.is_whitespace())
                        .len()
                } else if fwd {
                    self.next()
                } else {
                    self.prev()
                };
                self.set(pos, shift);
            }
            _ => return false,
        }
        true
    }
    pub fn submit(&mut self) -> String {
        let value = self.text.trim().to_owned();
        self.text.clear();
        self.set(0, false);
        value
    }
}
#[cfg(test)]
mod field_tests {
    use super::*;
    #[test]
    fn click_selection_paste_and_clear_use_the_same_offsets() {
        let mut edit = Field::default();
        edit.insert("A🌊שלום");
        edit.seek(3, false);
        edit.insert("!");
        assert_eq!(edit.text, "A🌊!שלום");
        edit.navigate(37, true, false);
        edit.navigate(37, true, false);
        assert_eq!(edit.selection(), (1, 3));
        edit.insert("B\n");
        assert_eq!(edit.text, "AB שלום");
        edit.navigate(36, false, false);
        edit.navigate(46, false, false);
        assert_eq!(edit.text, "B שלום");
        edit.navigate(65, false, true);
        edit.insert("   a new task    ");
        assert_eq!(edit.submit(), "a new task");
        assert!(edit.text.is_empty() && edit.focused);
        assert_eq!(edit.caret(), 0);
    }
    #[test]
    fn cursor_never_leaves_the_draft_or_splits_a_surrogate() {
        let mut edit = Field::default();
        edit.insert(&"🚀".repeat(145));
        assert_eq!(edit.caret(), 240);
        edit.seek(1, false);
        edit.backspace();
        assert_eq!(edit.caret(), 0);
        edit.navigate(35, false, false);
        edit.backspace();
        assert_eq!(edit.caret(), 238);
    }
}
