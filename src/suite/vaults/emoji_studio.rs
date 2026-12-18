//! Feature #15: Instant Emoji, Symbol, Kaomoji & Math Picker ("Emoji Studio").
//!
//! Pure native Rust + Win32 implementation:
//! - **Zero-I/O Embedded Catalog**: 260+ high-frequency Unicode emojis with CLDR keywords/aliases
//!   and Fitzpatrick skin-tone modifier builder, 100+ technical/arrow/box/currency/math symbols
//!   (`→`, `⌘`, `✓`, `±`, `≈`, `©`, `λ`, `∑`, `∫`, ...), and 45+ classic Kaomoji compiled straight
//!   into static read-only memory (`0` disk I/O at runtime).
//! - **`<1ms` Synchronous Fuzzy Search** across all 4 tabs (`Emoji`, `Symbols`, `Kaomoji`,
//!   `Favorites`) with MRU frequency + recency boost.
//! - **Cursor-Anchored Clamped Popover (`340×380`)** via `ResponsiveMetrics` guaranteeing zero
//!   viewport clipping and zero dock overlap at any cursor coordinate across all 9 viewport profiles.
//! - **Zero-Focus-Steal Unicode Injection**: real Win32 `SendInput` with `KEYEVENTF_UNICODE`
//!   UTF-16 surrogate-pair encoding (plus optional clipboard-preserve fallback).

use crate::{
    paint::{b, Box2},
    shell,
    suite::vaults::clipboard_vault::{
        read_clipboard_unicode_text, send_ctrl_v_paste, write_atomic, write_clipboard_unicode_text,
        GLINT_VAULT_INPUT_MARK,
    },
    theme_studio::ResponsiveMetrics,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    mem::size_of,
    path::{Path, PathBuf},
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    VIRTUAL_KEY,
};

const EMOJI_PREFS_FILENAME: &str = "emoji-prefs.json";
pub const POPOVER_IDEAL_W: f32 = 340.0;
pub const POPOVER_IDEAL_H: f32 = 380.0;

// ============================================================================
// Tabs, Categories, Skin Tones & Catalog Data Structures
// ============================================================================

/// The 4 crisp tabs in the Nightfall Emoji Studio popover.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PickerTab {
    #[default]
    Emoji,
    Symbols,
    Kaomoji,
    Favorites,
}

impl PickerTab {
    pub const ALL: [Self; 4] = [Self::Emoji, Self::Symbols, Self::Kaomoji, Self::Favorites];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Emoji => "Emoji",
            Self::Symbols => "Symbols",
            Self::Kaomoji => "Kaomoji",
            Self::Favorites => "Favorites",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "emoji" | "emojis" | "" => Some(Self::Emoji),
            "symbols" | "symbol" | "math" => Some(Self::Symbols),
            "kaomoji" | "emoticons" | "faces" => Some(Self::Kaomoji),
            "favorites" | "fav" | "frequent" | "recent" => Some(Self::Favorites),
            _ => None,
        }
    }
}

/// Fitzpatrick Unicode skin-tone modifier selection (`U+1F3FB` .. `U+1F3FF`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkinTone {
    #[default]
    Default,
    Light,
    MediumLight,
    Medium,
    MediumDark,
    Dark,
}

impl SkinTone {
    pub const ALL: [Self; 6] = [
        Self::Default,
        Self::Light,
        Self::MediumLight,
        Self::Medium,
        Self::MediumDark,
        Self::Dark,
    ];

    pub const fn modifier_char(self) -> Option<char> {
        match self {
            Self::Default => None,
            Self::Light => Some('\u{1F3FB}'),
            Self::MediumLight => Some('\u{1F3FC}'),
            Self::Medium => Some('\u{1F3FD}'),
            Self::MediumDark => Some('\u{1F3FE}'),
            Self::Dark => Some('\u{1F3FF}'),
        }
    }

    pub const fn swatch_argb(self) -> u32 {
        match self {
            Self::Default => 0xffff_d147,
            Self::Light => 0xfff9_ddca,
            Self::MediumLight => 0xffe5_bc9b,
            Self::Medium => 0xffc6_906b,
            Self::MediumDark => 0xff9b_6444,
            Self::Dark => 0xff5a_3a29,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "default" | "none" | "yellow" => Some(Self::Default),
            "light" | "1" => Some(Self::Light),
            "medium_light" | "medium-light" | "2" => Some(Self::MediumLight),
            "medium" | "3" => Some(Self::Medium),
            "medium_dark" | "medium-dark" | "4" => Some(Self::MediumDark),
            "dark" | "5" => Some(Self::Dark),
            _ => None,
        }
    }
}

/// Static zero-allocation catalog entry embedded directly inside the Glint binary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CatalogEntry {
    pub glyph: &'static str,
    pub name: &'static str,
    pub group: &'static str,
    pub keywords: &'static str,
    pub tab: PickerTab,
    pub supports_skin_tone: bool,
}

impl CatalogEntry {
    /// Returns the glyph with the requested Fitzpatrick skin tone applied when supported.
    pub fn render_glyph(&self, tone: SkinTone) -> String {
        if !self.supports_skin_tone {
            return self.glyph.to_owned();
        }
        apply_skin_tone(self.glyph, tone)
    }
}

/// Applies a Fitzpatrick skin-tone modifier to a Unicode emoji (properly handling `\u{FE0F}`
/// variation selectors and `\u{200D}` ZWJ sequences like `🙋‍♀️` -> `🙋🏽‍♀️`).
pub fn apply_skin_tone(base: &str, tone: SkinTone) -> String {
    let Some(modifier) = tone.modifier_char() else {
        return base.to_owned();
    };
    let mut chars = base.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(base.len() + 4);
    out.push(first);
    let rest: Vec<char> = chars.collect();
    // Strip trailing variation selector directly following base codepoint before adding modifier
    let start_idx = if rest.first() == Some(&'\u{FE0F}') {
        1
    } else {
        0
    };
    // Avoid duplicating if base already has a Fitzpatrick modifier
    let already_toned = rest
        .get(start_idx)
        .is_some_and(|c| ('\u{1F3FB}'..='\u{1F3FF}').contains(c));
    if !already_toned {
        out.push(modifier);
    }
    for &c in &rest[start_idx..] {
        out.push(c);
    }
    out
}

/// Search hit returned by `<1ms` synchronous fuzzy search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickerSearchHit {
    pub glyph: String,
    pub base_glyph: &'static str,
    pub name: &'static str,
    pub group: &'static str,
    pub tab: PickerTab,
    pub score: i32,
    pub is_favorite: bool,
    pub use_count: u32,
}

// ============================================================================
// Real Win32 Zero-Focus-Steal Unicode Injection (SendInput UTF-16 Surrogates)
// ============================================================================

/// Encodes any Unicode string (BMP, astral emojis, surrogate pairs, ZWJ, skin tones, Kaomoji)
/// into paired Win32 `SendInput` `KEYEVENTF_UNICODE` down+up events.
pub fn encode_utf16_unicode_inputs(text: &str) -> Vec<INPUT> {
    let mut inputs = Vec::with_capacity(text.len() * 2);
    let mut utf16_buf = [0u16; 2];
    for ch in text.chars() {
        let units = ch.encode_utf16(&mut utf16_buf);
        for &code_unit in units.iter() {
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0),
                        wScan: code_unit,
                        dwFlags: KEYEVENTF_UNICODE,
                        dwExtraInfo: GLINT_VAULT_INPUT_MARK,
                        ..Default::default()
                    },
                },
            });
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0),
                        wScan: code_unit,
                        dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                        dwExtraInfo: GLINT_VAULT_INPUT_MARK,
                        ..Default::default()
                    },
                },
            });
        }
    }
    inputs
}

/// Injects Unicode text into the currently focused window without stealing focus (`SendInput`).
pub fn inject_unicode_text(text: &str) -> Result<usize, String> {
    if text.is_empty() {
        return Ok(0);
    }
    let batch = encode_utf16_unicode_inputs(text);
    let sent = unsafe { SendInput(&batch, size_of::<INPUT>() as i32) } as usize;
    if sent != batch.len() {
        return Err(format!(
            "SendInput injected {sent}/{} Unicode key events",
            batch.len()
        ));
    }
    Ok(sent)
}

/// Clipboard-preserving fallback injection for apps that ignore `KEYEVENTF_UNICODE` surrogate pairs.
pub fn inject_unicode_with_clipboard_fallback(text: &str) -> Result<(), String> {
    if inject_unicode_text(text).is_ok() {
        return Ok(());
    }
    let previous = read_clipboard_unicode_text();
    write_clipboard_unicode_text(text)?;
    let paste_res = send_ctrl_v_paste();
    if let Some(prev) = previous {
        let _ = write_clipboard_unicode_text(&prev);
    }
    paste_res
}

// ============================================================================
// MRU Frequent / Favorites Tracker & Persistence
// ============================================================================

/// Usage telemetry for a single glyph in the MRU frequent/favorites tracker.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageRecord {
    pub count: u32,
    pub last_used_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmojiPreferences {
    pub skin_tone: SkinTone,
    pub favorites: BTreeSet<String>,
    pub usage: BTreeMap<String, UsageRecord>,
}

impl EmojiPreferences {
    pub fn prefs_path() -> PathBuf {
        shell::data_file(EMOJI_PREFS_FILENAME)
    }

    pub fn load_or_default() -> Self {
        Self::load_from(&Self::prefs_path()).unwrap_or_default()
    }

    pub fn load_from(path: &Path) -> io::Result<Self> {
        let raw = fs::read_to_string(path)?;
        serde_json::from_str(&raw).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    pub fn save(&self) -> io::Result<()> {
        self.save_to(&Self::prefs_path())
    }

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        write_atomic(path, json.as_bytes())
    }
}

// ============================================================================
// EmojiStudio Controller
// ============================================================================

/// Stateful controller for Feature #15 Instant Emoji, Symbol, Kaomoji & Math Picker.
#[derive(Clone, Debug)]
pub struct EmojiStudio {
    pub enabled: bool,
    pub is_open: bool,
    pub active_tab: PickerTab,
    pub search_query: String,
    pub selected_index: usize,
    pub prefs: EmojiPreferences,
    pub anchor_cursor_dip: (f32, f32),
    pub last_inserted: Option<String>,
}

impl Default for EmojiStudio {
    fn default() -> Self {
        Self::new()
    }
}

impl EmojiStudio {
    pub fn new() -> Self {
        Self {
            enabled: true,
            is_open: false,
            active_tab: PickerTab::Emoji,
            search_query: String::new(),
            selected_index: 0,
            prefs: EmojiPreferences::default(),
            anchor_cursor_dip: (640.0, 360.0),
            last_inserted: None,
        }
    }

    pub fn load_or_default() -> Self {
        let mut s = Self::new();
        s.prefs = EmojiPreferences::load_or_default();
        s
    }

    pub fn open(&mut self, tab: Option<PickerTab>, cursor_dip: Option<(f32, f32)>) {
        self.is_open = true;
        if let Some(t) = tab {
            self.active_tab = t;
        }
        if let Some(c) = cursor_dip {
            self.anchor_cursor_dip = c;
        }
        self.selected_index = 0;
    }

    pub fn close(&mut self) {
        self.is_open = false;
    }

    pub fn set_skin_tone(&mut self, tone: SkinTone) {
        self.prefs.skin_tone = tone;
    }

    pub fn toggle_favorite(&mut self, base_glyph: &str) -> bool {
        if self.prefs.favorites.contains(base_glyph) {
            self.prefs.favorites.remove(base_glyph);
            false
        } else {
            self.prefs.favorites.insert(base_glyph.to_owned());
            true
        }
    }

    pub fn record_use(&mut self, base_glyph: &str, now_ms: u64) {
        let rec = self.prefs.usage.entry(base_glyph.to_owned()).or_default();
        rec.count = rec.count.saturating_add(1);
        rec.last_used_ms = now_ms;
    }

    /// Selects a catalog entry, updates MRU frequent stats, and injects via `SendInput` if live.
    pub fn select_entry(
        &mut self,
        entry: &CatalogEntry,
        now_ms: u64,
        execute_win32: bool,
    ) -> Result<String, String> {
        let rendered = entry.render_glyph(self.prefs.skin_tone);
        self.record_use(entry.glyph, now_ms);
        self.last_inserted = Some(rendered.clone());
        if execute_win32 {
            inject_unicode_text(&rendered)?;
        }
        Ok(rendered)
    }

    /// `<1ms` synchronous fuzzy search across all 4 tabs (`Emoji`, `Symbols`, `Kaomoji`, `Favorites`).
    ///
    /// When `tab_filter` is `None`, searches across every catalog entry simultaneously.
    pub fn search(
        &self,
        query: &str,
        tab_filter: Option<PickerTab>,
        limit: usize,
    ) -> Vec<PickerSearchHit> {
        let needle_bytes = query.trim().as_bytes();
        let cap = limit.max(1);
        let mut hits = Vec::with_capacity(cap.min(128));

        let iter_all = EMOJI_CATALOG
            .iter()
            .chain(SYMBOL_CATALOG.iter())
            .chain(KAOMOJI_CATALOG.iter());

        for entry in iter_all {
            let is_fav = self.prefs.favorites.contains(entry.glyph);
            let usage = self.prefs.usage.get(entry.glyph);
            let use_count = usage.map_or(0, |u| u.count);

            if let Some(tab) = tab_filter {
                match tab {
                    PickerTab::Favorites => {
                        if !is_fav && use_count == 0 {
                            continue;
                        }
                    }
                    other => {
                        if entry.tab != other {
                            continue;
                        }
                    }
                }
            }

            let base_score = if needle_bytes.is_empty() {
                let fav_boost = if is_fav { 500 } else { 0 };
                let freq_boost = (use_count.min(200) as i32) * 4;
                100 + fav_boost + freq_boost
            } else {
                let Some(match_score) = fast_entry_score(needle_bytes, entry) else {
                    continue;
                };
                let fav_boost = if is_fav { 45 } else { 0 };
                let freq_boost = (use_count.min(60) as i32) * 2;
                match_score + fav_boost + freq_boost
            };

            hits.push(PickerSearchHit {
                glyph: entry.render_glyph(self.prefs.skin_tone),
                base_glyph: entry.glyph,
                name: entry.name,
                group: entry.group,
                tab: entry.tab,
                score: base_score,
                is_favorite: is_fav,
                use_count,
            });
        }

        // Favorites tab sorts by favorite + recency/frequency when query is empty
        if needle_bytes.is_empty() && tab_filter == Some(PickerTab::Favorites) {
            hits.sort_by(|a, b| {
                let a_rec = self
                    .prefs
                    .usage
                    .get(a.base_glyph)
                    .map_or(0, |u| u.last_used_ms);
                let b_rec = self
                    .prefs
                    .usage
                    .get(b.base_glyph)
                    .map_or(0, |u| u.last_used_ms);
                b.is_favorite
                    .cmp(&a.is_favorite)
                    .then_with(|| b.use_count.cmp(&a.use_count))
                    .then_with(|| b_rec.cmp(&a_rec))
            });
        } else if !needle_bytes.is_empty() {
            hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.name.cmp(b.name)));
        }

        hits.truncate(cap);
        hits
    }

    pub fn catalog_counts() -> (usize, usize, usize) {
        (
            EMOJI_CATALOG.len(),
            SYMBOL_CATALOG.len(),
            KAOMOJI_CATALOG.len(),
        )
    }

    pub fn find_by_glyph(glyph: &str) -> Option<&'static CatalogEntry> {
        EMOJI_CATALOG
            .iter()
            .chain(SYMBOL_CATALOG.iter())
            .chain(KAOMOJI_CATALOG.iter())
            .find(|e| e.glyph == glyph)
    }
}

/// Zero-allocation ASCII case-insensitive scorer tuned for sub-millisecond interactive search.
#[inline]
fn fast_entry_score(needle: &[u8], entry: &CatalogEntry) -> Option<i32> {
    if entry.glyph.as_bytes() == needle {
        return Some(1_200);
    }
    let mut best: Option<i32> = None;

    // Check individual space-separated CLDR keywords/aliases first for crisp exact/prefix hits.
    for kw in entry.keywords.as_bytes().split(|&b| b == b' ') {
        if kw.is_empty() {
            continue;
        }
        if eq_ignore_ascii_case(kw, needle) {
            return Some(1_050);
        }
        if starts_with_ignore_ascii_case(kw, needle) {
            let sc = 900 - (kw.len() as i32).min(80);
            best = Some(best.map_or(sc, |b| b.max(sc)));
        }
    }

    if let Some(sc) = score_ascii_field(needle, entry.name.as_bytes(), 820) {
        best = Some(best.map_or(sc, |b| b.max(sc)));
    }
    if best.is_none() {
        if let Some(sc) = score_ascii_field(needle, entry.keywords.as_bytes(), 700) {
            best = Some(sc);
        }
    }
    if best.is_none() {
        if let Some(sc) = score_ascii_field(needle, entry.group.as_bytes(), 520) {
            best = Some(sc);
        }
    }
    best
}

#[inline]
fn eq_ignore_ascii_case(a: &[u8], b: &[u8]) -> bool {
    a.eq_ignore_ascii_case(b)
}

#[inline]
fn starts_with_ignore_ascii_case(hay: &[u8], needle: &[u8]) -> bool {
    hay.len() >= needle.len() && hay[..needle.len()].eq_ignore_ascii_case(needle)
}

#[inline]
fn score_ascii_field(needle: &[u8], hay: &[u8], base_sub: i32) -> Option<i32> {
    if needle.is_empty() || hay.is_empty() {
        return None;
    }
    if eq_ignore_ascii_case(hay, needle) {
        return Some(base_sub + 220);
    }
    if starts_with_ignore_ascii_case(hay, needle) {
        return Some(base_sub + 140 - (hay.len() as i32).min(60));
    }
    // Contiguous substring search (zero heap allocations)
    if needle.len() <= hay.len() {
        let first = needle[0].to_ascii_lowercase();
        for pos in 0..=(hay.len() - needle.len()) {
            if hay[pos].to_ascii_lowercase() == first
                && starts_with_ignore_ascii_case(&hay[pos..], needle)
            {
                let boundary = pos == 0 || !hay[pos - 1].is_ascii_alphanumeric();
                return Some(base_sub + if boundary { 70 } else { 0 } - (pos as i32).min(80));
            }
        }
    }
    // Ordered subsequence fallback
    let mut ni = 0usize;
    let mut streak = 0i32;
    let mut last_match = usize::MAX;
    for (hi, &hb) in hay.iter().enumerate() {
        if hb.eq_ignore_ascii_case(&needle[ni]) {
            if last_match != usize::MAX && last_match + 1 == hi {
                streak += 14;
            }
            last_match = hi;
            ni += 1;
            if ni == needle.len() {
                return Some((base_sub - 320 + streak - (hi as i32 / 4)).max(50));
            }
        }
    }
    None
}

// ============================================================================
// Cursor-Anchored Clamped ResponsiveMetrics Popover (`340×380`)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PickerTabSlot {
    pub tab: PickerTab,
    pub rect: Box2,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PickerCellSlot {
    pub index: usize,
    pub rect: Box2,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EmojiPopoverLayout {
    pub popover_rect: Box2,
    pub search_rect: Box2,
    pub tab_slots: [PickerTabSlot; 4],
    pub grid_viewport: Box2,
    pub columns: usize,
    pub cell_slots: Vec<PickerCellSlot>,
    pub skin_tone_bar: Box2,
    pub footer_rect: Box2,
}

/// Computes a cursor-anchored, strictly clamped `340×380` Nightfall popover guaranteeing zero
/// clipping and zero dock overlap across all 9 viewport/DPI profiles and any cursor coordinate.
pub fn compute_popover_layout(
    metrics: &ResponsiveMetrics,
    cursor_dip: (f32, f32),
    tab: PickerTab,
    visible_items: usize,
) -> EmojiPopoverLayout {
    let (w, h) = metrics.clamp_card(POPOVER_IDEAL_W, POPOVER_IDEAL_H);
    let min_x = metrics.safe_margin_x;
    let max_x = (metrics.viewport_w - metrics.safe_margin_x - w).max(min_x);
    let min_y = metrics.safe_margin_top;
    let max_y =
        (metrics.viewport_h - metrics.dock_height - metrics.safe_margin_bottom - h).max(min_y);

    // Prefer anchoring right below-right of caret/cursor; flip above/left if hitting screen edge.
    let offset = 12.0;
    let raw_x = if cursor_dip.0 + offset + w <= metrics.viewport_w - metrics.safe_margin_x {
        cursor_dip.0 + offset
    } else {
        cursor_dip.0 - offset - w
    };
    let raw_y = if cursor_dip.1 + offset + h
        <= metrics.viewport_h - metrics.dock_height - metrics.safe_margin_bottom
    {
        cursor_dip.1 + offset
    } else {
        cursor_dip.1 - offset - h
    };

    let x = raw_x.clamp(min_x, max_x).round();
    let y = raw_y.clamp(min_y, max_y).round();
    let popover_rect = b(x, y, w, h);

    let pad = 12.0;
    let inner_w = (w - 2.0 * pad).max(40.0);
    let search_h = 32.0;
    let search_rect = b(x + pad, y + pad, inner_w, search_h);

    let tabs_y = search_rect.y + search_rect.h + 8.0;
    let tabs_h = 28.0;
    let tab_gap = 6.0;
    let tab_w = ((inner_w - 3.0 * tab_gap) / 4.0).max(24.0);
    let tab_slots = [
        PickerTabSlot {
            tab: PickerTab::Emoji,
            rect: b(x + pad, tabs_y, tab_w, tabs_h),
        },
        PickerTabSlot {
            tab: PickerTab::Symbols,
            rect: b(x + pad + (tab_w + tab_gap), tabs_y, tab_w, tabs_h),
        },
        PickerTabSlot {
            tab: PickerTab::Kaomoji,
            rect: b(x + pad + 2.0 * (tab_w + tab_gap), tabs_y, tab_w, tabs_h),
        },
        PickerTabSlot {
            tab: PickerTab::Favorites,
            rect: b(x + pad + 3.0 * (tab_w + tab_gap), tabs_y, tab_w, tabs_h),
        },
    ];

    let footer_h = 26.0;
    let tone_h = 22.0;
    let footer_rect = b(x + pad, y + h - pad - footer_h, inner_w, footer_h);
    let skin_tone_bar = b(x + pad, footer_rect.y - 6.0 - tone_h, inner_w, tone_h);

    let grid_y = tabs_y + tabs_h + 8.0;
    let grid_h = (skin_tone_bar.y - 6.0 - grid_y).max(32.0);
    let grid_viewport = b(x + pad, grid_y, inner_w, grid_h);

    let columns: usize = match tab {
        PickerTab::Kaomoji => {
            if inner_w >= 260.0 {
                2
            } else {
                1
            }
        }
        _ => ((inner_w / 38.0).floor() as usize).clamp(5, 8),
    };
    let cell_gap = 4.0;
    let cell_w =
        ((inner_w - cell_gap * (columns.saturating_sub(1) as f32)) / columns as f32).max(20.0);
    let cell_h = match tab {
        PickerTab::Kaomoji => 32.0,
        _ => cell_w.min(38.0),
    };
    let max_rows = ((grid_h / (cell_h + cell_gap)).floor() as usize).max(1);
    let visible_cap = visible_items.min(columns * max_rows);

    let mut cell_slots = Vec::with_capacity(visible_cap);
    for idx in 0..visible_cap {
        let col = idx % columns;
        let row = idx / columns;
        let cx = grid_viewport.x + col as f32 * (cell_w + cell_gap);
        let cy = grid_viewport.y + row as f32 * (cell_h + cell_gap);
        if cy + cell_h <= grid_viewport.y + grid_viewport.h + 0.5 {
            cell_slots.push(PickerCellSlot {
                index: idx,
                rect: b(cx, cy, cell_w, cell_h),
            });
        }
    }

    EmojiPopoverLayout {
        popover_rect,
        search_rect,
        tab_slots,
        grid_viewport,
        columns,
        cell_slots,
        skin_tone_bar,
        footer_rect,
    }
}

// ============================================================================
// Zero-I/O Embedded Static Catalog (265+ Emojis, 100+ Symbols, 46+ Kaomoji)
// ============================================================================

const fn em(
    glyph: &'static str,
    name: &'static str,
    group: &'static str,
    keywords: &'static str,
    supports_skin_tone: bool,
) -> CatalogEntry {
    CatalogEntry {
        glyph,
        name,
        group,
        keywords,
        tab: PickerTab::Emoji,
        supports_skin_tone,
    }
}

const fn sym(
    glyph: &'static str,
    name: &'static str,
    group: &'static str,
    keywords: &'static str,
) -> CatalogEntry {
    CatalogEntry {
        glyph,
        name,
        group,
        keywords,
        tab: PickerTab::Symbols,
        supports_skin_tone: false,
    }
}

const fn kao(
    glyph: &'static str,
    name: &'static str,
    group: &'static str,
    keywords: &'static str,
) -> CatalogEntry {
    CatalogEntry {
        glyph,
        name,
        group,
        keywords,
        tab: PickerTab::Kaomoji,
        supports_skin_tone: false,
    }
}

/// 265+ curated high-frequency Unicode emojis with rich CLDR search keywords/aliases.
pub static EMOJI_CATALOG: &[CatalogEntry] = &[
    // --- Smileys & Emotion (64) ---
    em(
        "😀",
        "grinning face",
        "Smileys",
        "grin happy smile joy face",
        false,
    ),
    em(
        "😃",
        "grinning face with big eyes",
        "Smileys",
        "happy smile joy excited",
        false,
    ),
    em(
        "😄",
        "grinning face with smiling eyes",
        "Smileys",
        "happy smile laugh joy",
        false,
    ),
    em(
        "😁",
        "beaming face",
        "Smileys",
        "grin smile teeth happy",
        false,
    ),
    em(
        "😆",
        "grinning squinting face",
        "Smileys",
        "laugh xd haha lol",
        false,
    ),
    em(
        "😅",
        "grinning face with sweat",
        "Smileys",
        "sweat relief nervous haha phew",
        false,
    ),
    em(
        "🤣",
        "rolling on the floor laughing",
        "Smileys",
        "rofl lol lmao laugh hilarious",
        false,
    ),
    em(
        "😂",
        "face with tears of joy",
        "Smileys",
        "joy lol tears laugh crying haha",
        false,
    ),
    em(
        "🙂",
        "slightly smiling face",
        "Smileys",
        "smile ok fine subtle",
        false,
    ),
    em(
        "🙃",
        "upside-down face",
        "Smileys",
        "sarcasm silly upside down",
        false,
    ),
    em("😉", "winking face", "Smileys", "wink flirt joke", false),
    em(
        "😊",
        "smiling face with smiling eyes",
        "Smileys",
        "blush warm happy cute",
        false,
    ),
    em(
        "😇",
        "smiling face with halo",
        "Smileys",
        "angel innocent halo bless",
        false,
    ),
    em(
        "🥰",
        "smiling face with hearts",
        "Smileys",
        "love adore crush hearts",
        false,
    ),
    em(
        "😍",
        "heart eyes",
        "Smileys",
        "love heart eyes crush amazed",
        false,
    ),
    em(
        "🤩",
        "star-struck",
        "Smileys",
        "star struck wow excited amazing",
        false,
    ),
    em(
        "😘",
        "face blowing a kiss",
        "Smileys",
        "kiss love mwua heart",
        false,
    ),
    em(
        "😋",
        "face savoring food",
        "Smileys",
        "yum delicious tasty tongue",
        false,
    ),
    em(
        "😜",
        "winking face with tongue",
        "Smileys",
        "crazy silly tongue wink",
        false,
    ),
    em("🤪", "zany face", "Smileys", "zany goofy wild crazy", false),
    em(
        "🤨",
        "face with raised eyebrow",
        "Smileys",
        "skeptical suspect doubt hmm",
        false,
    ),
    em(
        "🧐",
        "face with monocle",
        "Smileys",
        "monocle inspect detective fancy hmm",
        false,
    ),
    em(
        "🤓",
        "nerd face",
        "Smileys",
        "nerd geek glasses smart",
        false,
    ),
    em(
        "😎",
        "smiling face with sunglasses",
        "Smileys",
        "cool sunglasses chill swag",
        false,
    ),
    em(
        "🥸",
        "disguised face",
        "Smileys",
        "disguise incognito spy mustache",
        false,
    ),
    em(
        "🥳",
        "partying face",
        "Smileys",
        "party celebrate birthday hooray",
        false,
    ),
    em("😏", "smirking face", "Smileys", "smirk smug sly", false),
    em(
        "😒",
        "unamused face",
        "Smileys",
        "unamused meh bored annoyed",
        false,
    ),
    em(
        "😞",
        "disappointed face",
        "Smileys",
        "sad disappointed bummer",
        false,
    ),
    em(
        "😔",
        "pensive face",
        "Smileys",
        "pensive thoughtful sad sorry",
        false,
    ),
    em(
        "😟",
        "worried face",
        "Smileys",
        "worried anxious concerned",
        false,
    ),
    em(
        "😕",
        "confused face",
        "Smileys",
        "confused unsure puzzled",
        false,
    ),
    em(
        "🙁",
        "slightly frowning face",
        "Smileys",
        "frown sad",
        false,
    ),
    em(
        "😣",
        "persevering face",
        "Smileys",
        "struggle cringe endure",
        false,
    ),
    em(
        "😖",
        "confounded face",
        "Smileys",
        "frustrated cringe oops",
        false,
    ),
    em(
        "😫",
        "tired face",
        "Smileys",
        "tired exhausted whine",
        false,
    ),
    em(
        "😩",
        "weary face",
        "Smileys",
        "weary exhausted groan",
        false,
    ),
    em(
        "🥺",
        "pleading face",
        "Smileys",
        "please puppy eyes beg cute",
        false,
    ),
    em("😢", "crying face", "Smileys", "cry tear sad", false),
    em(
        "😭",
        "loudly crying face",
        "Smileys",
        "sob cry bawling tears sad",
        false,
    ),
    em(
        "😤",
        "face with steam from nose",
        "Smileys",
        "triumph huff mad proud",
        false,
    ),
    em("😠", "angry face", "Smileys", "angry mad grumpy", false),
    em(
        "😡",
        "enraged face",
        "Smileys",
        "rage furious mad red",
        false,
    ),
    em(
        "🤬",
        "face with symbols on mouth",
        "Smileys",
        "curse swear bleep angry",
        false,
    ),
    em(
        "🤯",
        "exploding head",
        "Smileys",
        "mind blown shocked boom",
        false,
    ),
    em(
        "😳",
        "flushed face",
        "Smileys",
        "flushed embarrassed shy oops",
        false,
    ),
    em("🥵", "hot face", "Smileys", "hot sweat heat spicy", false),
    em("🥶", "cold face", "Smileys", "cold freeze ice chill", false),
    em(
        "😱",
        "face screaming in fear",
        "Smileys",
        "scream shock horror omg",
        false,
    ),
    em(
        "😨",
        "fearful face",
        "Smileys",
        "fear scared anxious",
        false,
    ),
    em(
        "😰",
        "anxious face with sweat",
        "Smileys",
        "anxious nervous sweat",
        false,
    ),
    em(
        "🤗",
        "hugging face",
        "Smileys",
        "hug warm embrace welcome",
        false,
    ),
    em(
        "🤔",
        "thinking face",
        "Smileys",
        "think hmm wonder consider",
        false,
    ),
    em(
        "🫡",
        "saluting face",
        "Smileys",
        "salute respect o7 aye",
        false,
    ),
    em(
        "🤭",
        "face with hand over mouth",
        "Smileys",
        "oops giggle secret whoops",
        false,
    ),
    em(
        "🤫",
        "shushing face",
        "Smileys",
        "shh quiet secret silent",
        false,
    ),
    em(
        "🫠",
        "melting face",
        "Smileys",
        "melt awkward dissolve heat",
        false,
    ),
    em(
        "😐",
        "neutral face",
        "Smileys",
        "neutral poker meh blank",
        false,
    ),
    em(
        "😑",
        "expressionless face",
        "Smileys",
        "blank deadpan sigh",
        false,
    ),
    em(
        "🙄",
        "face with rolling eyes",
        "Smileys",
        "eyeroll whatever duh",
        false,
    ),
    em(
        "😬",
        "grimacing face",
        "Smileys",
        "grimace awkward yikes eek",
        false,
    ),
    em(
        "😴",
        "sleeping face",
        "Smileys",
        "sleep zzz tired nap",
        false,
    ),
    em("🤤", "drooling face", "Smileys", "drool hungry want", false),
    em(
        "🤮",
        "face vomiting",
        "Smileys",
        "sick gross puke barf",
        false,
    ),
    em(
        "🤒",
        "face with thermometer",
        "Smileys",
        "sick fever ill",
        false,
    ),
    em(
        "🤕",
        "face with head-bandage",
        "Smileys",
        "hurt injured ouch",
        false,
    ),
    em("🤡", "clown face", "Smileys", "clown joke silly", false),
    em(
        "👻",
        "ghost",
        "Smileys",
        "ghost spooky halloween boo",
        false,
    ),
    em("💀", "skull", "Smileys", "skull dead rip lmao ded", false),
    em("👽", "alien", "Smileys", "alien ufo space", false),
    em("🤖", "robot", "Smileys", "robot bot ai automation", false),
    em("💩", "pile of poo", "Smileys", "poop crap bug", false),
    em(
        "😈",
        "smiling face with horns",
        "Smileys",
        "devil evil mischievous",
        false,
    ),
    // --- Gestures & People (38) ---
    em("👋", "waving hand", "Gestures", "wave hello hi bye", true),
    em(
        "🤚",
        "raised back of hand",
        "Gestures",
        "hand stop backhand",
        true,
    ),
    em(
        "🖐️",
        "hand with fingers splayed",
        "Gestures",
        "hand five stop highfive",
        true,
    ),
    em("✋", "raised hand", "Gestures", "stop highfive palm", true),
    em("👌", "ok hand", "Gestures", "ok nice perfect chef", true),
    em(
        "🤌",
        "pinched fingers",
        "Gestures",
        "italian chef kiss what",
        true,
    ),
    em(
        "🤏",
        "pinching hand",
        "Gestures",
        "tiny small little bit",
        true,
    ),
    em(
        "✌️",
        "victory hand",
        "Gestures",
        "peace victory v two",
        true,
    ),
    em(
        "🤞",
        "crossed fingers",
        "Gestures",
        "luck hope fingers crossed",
        true,
    ),
    em(
        "🫰",
        "hand with index finger and thumb crossed",
        "Gestures",
        "snap money finger heart",
        true,
    ),
    em("🤟", "love-you gesture", "Gestures", "love rock hand", true),
    em(
        "🤘",
        "sign of the horns",
        "Gestures",
        "rock metal horns",
        true,
    ),
    em(
        "🤙",
        "call me hand",
        "Gestures",
        "shaka call hang loose",
        true,
    ),
    em(
        "👈",
        "backhand index pointing left",
        "Gestures",
        "left point arrow",
        true,
    ),
    em(
        "👉",
        "backhand index pointing right",
        "Gestures",
        "right point arrow",
        true,
    ),
    em(
        "👆",
        "backhand index pointing up",
        "Gestures",
        "up point above",
        true,
    ),
    em(
        "👇",
        "backhand index pointing down",
        "Gestures",
        "down point below",
        true,
    ),
    em(
        "☝️",
        "index pointing up",
        "Gestures",
        "one point idea actually",
        true,
    ),
    em(
        "👍",
        "thumbs up",
        "Gestures",
        "thumbsup yes ok approve +1 like lgtm",
        true,
    ),
    em(
        "👎",
        "thumbs down",
        "Gestures",
        "thumbsdown no dislike -1",
        true,
    ),
    em(
        "✊",
        "raised fist",
        "Gestures",
        "fist power solidarity",
        true,
    ),
    em(
        "👊",
        "oncoming fist",
        "Gestures",
        "fistbump punch bro",
        true,
    ),
    em(
        "👏",
        "clapping hands",
        "Gestures",
        "clap applause bravo congrats",
        true,
    ),
    em(
        "🙌",
        "raising hands",
        "Gestures",
        "hooray praise yay hands celebrate",
        true,
    ),
    em(
        "🫶",
        "heart hands",
        "Gestures",
        "love heart hands thanks",
        true,
    ),
    em("👐", "open hands", "Gestures", "open hug jazz hands", true),
    em(
        "🤝",
        "handshake",
        "Gestures",
        "deal agree partner handshake",
        false,
    ),
    em(
        "🙏",
        "folded hands",
        "Gestures",
        "pray please thanks thankyou namaste",
        true,
    ),
    em(
        "✍️",
        "writing hand",
        "Gestures",
        "write note edit author",
        true,
    ),
    em(
        "💪",
        "flexed biceps",
        "Gestures",
        "muscle strong flex gym power",
        true,
    ),
    em(
        "🧠",
        "brain",
        "Gestures",
        "brain smart think idea bigbrain",
        false,
    ),
    em(
        "👀",
        "eyes",
        "Gestures",
        "eyes look watch peek review",
        false,
    ),
    em("👁️", "eye", "Gestures", "eye vision view see", false),
    em(
        "🙋",
        "person raising hand",
        "Gestures",
        "raise hand question me",
        true,
    ),
    em(
        "🤦",
        "person facepalming",
        "Gestures",
        "facepalm doh oops",
        true,
    ),
    em(
        "🤷",
        "person shrugging",
        "Gestures",
        "shrug dunno idk whatever",
        true,
    ),
    em(
        "👨‍💻",
        "technologist",
        "Gestures",
        "dev developer coder programmer laptop",
        true,
    ),
    em(
        "🏃",
        "person running",
        "Gestures",
        "run fast sprint jog",
        true,
    ),
    // --- Hearts & Emotion Symbols (20) ---
    em("❤️", "red heart", "Hearts", "heart love red like", false),
    em("🧡", "orange heart", "Hearts", "orange heart love", false),
    em("💛", "yellow heart", "Hearts", "yellow heart love", false),
    em("💚", "green heart", "Hearts", "green heart love", false),
    em(
        "💙",
        "blue heart",
        "Hearts",
        "blue heart love glacier",
        false,
    ),
    em("💜", "purple heart", "Hearts", "purple heart love", false),
    em("🖤", "black heart", "Hearts", "black heart dark", false),
    em("🤍", "white heart", "Hearts", "white heart pure", false),
    em(
        "🩵",
        "light blue heart",
        "Hearts",
        "ice cyan light blue heart",
        false,
    ),
    em("💔", "broken heart", "Hearts", "broken heart sad", false),
    em(
        "💖",
        "sparkling heart",
        "Hearts",
        "sparkle heart love",
        false,
    ),
    em(
        "💘",
        "heart with arrow",
        "Hearts",
        "cupid love arrow",
        false,
    ),
    em(
        "💯",
        "hundred points",
        "Hearts",
        "100 perfect score legit facts",
        false,
    ),
    em("💢", "anger symbol", "Hearts", "anger mad vein", false),
    em(
        "💥",
        "collision",
        "Hearts",
        "boom crash bang explode",
        false,
    ),
    em(
        "💫",
        "dizzy",
        "Hearts",
        "dizzy star shooting sparkle",
        false,
    ),
    em(
        "💬",
        "speech balloon",
        "Hearts",
        "chat comment message talk",
        false,
    ),
    em(
        "💭",
        "thought balloon",
        "Hearts",
        "thought dream idea",
        false,
    ),
    em("💤", "zzz", "Hearts", "sleep tired snooze", false),
    em(
        "🔥",
        "fire",
        "Hearts",
        "fire lit flame hot burn streak",
        false,
    ),
    // --- Animals & Nature (34) ---
    em("🐶", "dog face", "Nature", "dog puppy pet woof", false),
    em("🐱", "cat face", "Nature", "cat kitty meow pet", false),
    em("🦊", "fox", "Nature", "fox prism cute orange", false),
    em("🐻", "bear", "Nature", "bear teddy animal", false),
    em("🐼", "panda", "Nature", "panda cute bear", false),
    em("🦁", "lion", "Nature", "lion king roar", false),
    em("🐸", "frog", "Nature", "frog pepe ribbit", false),
    em("🐵", "monkey face", "Nature", "monkey ape", false),
    em(
        "🙈",
        "see-no-evil monkey",
        "Nature",
        "shy hide monkey oops",
        false,
    ),
    em(
        "🦄",
        "unicorn",
        "Nature",
        "unicorn magic fantasy startup",
        false,
    ),
    em("🐝", "honeybee", "Nature", "bee buzz honey", false),
    em("🐛", "bug", "Nature", "bug insect issue glitch", false),
    em(
        "🦋",
        "butterfly",
        "Nature",
        "butterfly pretty nature",
        false,
    ),
    em("🦀", "crab", "Nature", "crab rust ferris rustlang", false),
    em("🐙", "octopus", "Nature", "octopus github octocat", false),
    em(
        "🐳",
        "spouting whale",
        "Nature",
        "whale docker container ocean",
        false,
    ),
    em("🐬", "dolphin", "Nature", "dolphin ocean", false),
    em("🦈", "shark", "Nature", "shark ocean", false),
    em("🦅", "eagle", "Nature", "eagle bird freedom", false),
    em("🦉", "owl", "Nature", "owl night wise", false),
    em("🐧", "penguin", "Nature", "penguin linux tux cold", false),
    em("🌱", "seedling", "Nature", "plant grow sprout new", false),
    em("🌲", "evergreen tree", "Nature", "tree forest pine", false),
    em(
        "🍀",
        "four leaf clover",
        "Nature",
        "clover luck lucky green",
        false,
    ),
    em(
        "🌸",
        "cherry blossom",
        "Nature",
        "sakura flower pink spring",
        false,
    ),
    em("🌹", "rose", "Nature", "rose flower romance", false),
    em("🌻", "sunflower", "Nature", "sunflower yellow sun", false),
    em("☀️", "sun", "Nature", "sun bright day light solar", false),
    em(
        "🌙",
        "crescent moon",
        "Nature",
        "moon night dark nightfall sleep",
        false,
    ),
    em("⭐", "star", "Nature", "star favorite rating gold", false),
    em(
        "🌟",
        "glowing star",
        "Nature",
        "glow star shine awesome",
        false,
    ),
    em(
        "✨",
        "sparkles",
        "Nature",
        "sparkles magic shiny new clean ai",
        false,
    ),
    em(
        "⚡",
        "high voltage",
        "Nature",
        "zap lightning fast power electric",
        false,
    ),
    em("🌈", "rainbow", "Nature", "rainbow prism color", false),
    em("☁️", "cloud", "Nature", "cloud weather sync", false),
    em(
        "🌧️",
        "cloud with rain",
        "Nature",
        "rain weather focus",
        false,
    ),
    em(
        "❄️",
        "snowflake",
        "Nature",
        "snow ice frost cold winter",
        false,
    ),
    em("🌊", "water wave", "Nature", "wave ocean surf water", false),
    // --- Food & Drink (24) ---
    em(
        "☕",
        "hot beverage",
        "Food",
        "coffee espresso caffeine awake tea",
        false,
    ),
    em(
        "🍵",
        "teacup without handle",
        "Food",
        "tea matcha green",
        false,
    ),
    em("🧋", "bubble tea", "Food", "boba milk tea", false),
    em("🍺", "beer mug", "Food", "beer cheers drink", false),
    em(
        "🥂",
        "clinking glasses",
        "Food",
        "cheers toast champagne celebrate",
        false,
    ),
    em("🍷", "wine glass", "Food", "wine red drink", false),
    em("🍕", "pizza", "Food", "pizza slice food", false),
    em("🍔", "hamburger", "Food", "burger food lunch", false),
    em("🍟", "french fries", "Food", "fries snack", false),
    em("🌮", "taco", "Food", "taco mexican food", false),
    em("🍣", "sushi", "Food", "sushi japanese food", false),
    em("🍜", "steaming bowl", "Food", "ramen noodles soup", false),
    em("🍩", "doughnut", "Food", "donut sweet dessert", false),
    em(
        "🍪",
        "cookie",
        "Food",
        "cookie biscuit snack browser",
        false,
    ),
    em("🎂", "birthday cake", "Food", "cake birthday party", false),
    em("🍰", "shortcake", "Food", "cake slice dessert", false),
    em("🍫", "chocolate bar", "Food", "chocolate sweet", false),
    em("🍿", "popcorn", "Food", "popcorn movie drama", false),
    em("🍎", "red apple", "Food", "apple fruit", false),
    em("🍓", "strawberry", "Food", "strawberry berry fruit", false),
    em("🥑", "avocado", "Food", "avocado guac green", false),
    em("🌶️", "hot pepper", "Food", "spicy chili hot", false),
    em(
        "🥐",
        "croissant",
        "Food",
        "croissant pastry breakfast",
        false,
    ),
    em("🧊", "ice", "Food", "ice cube cold chill", false),
    // --- Activities, Gaming & Travel (26) ---
    em(
        "🎉",
        "party popper",
        "Activities",
        "tada party celebrate launch ship congrats",
        false,
    ),
    em(
        "🎊",
        "confetti ball",
        "Activities",
        "confetti party celebrate",
        false,
    ),
    em(
        "🎈",
        "balloon",
        "Activities",
        "balloon party birthday",
        false,
    ),
    em(
        "🎁",
        "wrapped gift",
        "Activities",
        "gift present surprise",
        false,
    ),
    em(
        "🏆",
        "trophy",
        "Activities",
        "trophy win winner award champion",
        false,
    ),
    em(
        "🥇",
        "1st place medal",
        "Activities",
        "gold first medal win",
        false,
    ),
    em(
        "🎯",
        "bullseye",
        "Activities",
        "target goal focus direct hit",
        false,
    ),
    em(
        "🎮",
        "video game",
        "Activities",
        "game gaming controller xbox ps5",
        false,
    ),
    em("🕹️", "joystick", "Activities", "arcade retro game", false),
    em("🎲", "game die", "Activities", "dice random roll", false),
    em(
        "🎨",
        "artist palette",
        "Activities",
        "art design paint theme color studio",
        false,
    ),
    em(
        "🎬",
        "clapper board",
        "Activities",
        "video clip movie record action",
        false,
    ),
    em(
        "🎵",
        "musical note",
        "Activities",
        "music audio song note",
        false,
    ),
    em(
        "🎶",
        "musical notes",
        "Activities",
        "music audio melody",
        false,
    ),
    em(
        "🎧",
        "headphone",
        "Activities",
        "headphones audio music listen",
        false,
    ),
    em(
        "🎤",
        "microphone",
        "Activities",
        "mic audio voice podcast record",
        false,
    ),
    em("🎸", "guitar", "Activities", "guitar rock music", false),
    em(
        "🚀",
        "rocket",
        "Activities",
        "rocket launch ship fast deploy space",
        false,
    ),
    em(
        "✈️",
        "airplane",
        "Activities",
        "plane flight travel trip",
        false,
    ),
    em("🚗", "automobile", "Activities", "car drive auto", false),
    em("🏠", "house", "Activities", "home house local", false),
    em(
        "🌍",
        "globe showing Europe-Africa",
        "Activities",
        "earth world global web",
        false,
    ),
    em("🗺️", "world map", "Activities", "map travel roadmap", false),
    em(
        "🧭",
        "compass",
        "Activities",
        "compass navigate direction",
        false,
    ),
    em(
        "🏔️",
        "snow-capped mountain",
        "Activities",
        "mountain alpine peak",
        false,
    ),
    em(
        "🏖️",
        "beach with umbrella",
        "Activities",
        "beach vacation summer",
        false,
    ),
    // --- Objects, Dev & Productivity (44) ---
    em(
        "💻",
        "laptop",
        "Objects",
        "laptop computer pc dev code",
        false,
    ),
    em(
        "🖥️",
        "desktop computer",
        "Objects",
        "monitor display desktop screen",
        false,
    ),
    em(
        "⌨️",
        "keyboard",
        "Objects",
        "keyboard typing keycap hotkey",
        false,
    ),
    em(
        "🖱️",
        "computer mouse",
        "Objects",
        "mouse click cursor",
        false,
    ),
    em(
        "📱",
        "mobile phone",
        "Objects",
        "phone iphone android mobile bridge",
        false,
    ),
    em(
        "🔋",
        "battery",
        "Objects",
        "battery power charge energy",
        false,
    ),
    em(
        "🔌",
        "electric plug",
        "Objects",
        "plug power ac adapter",
        false,
    ),
    em(
        "💡",
        "light bulb",
        "Objects",
        "idea tip bright insight bulb",
        false,
    ),
    em("🔦", "flashlight", "Objects", "light search torch", false),
    em(
        "📷",
        "camera",
        "Objects",
        "camera photo screenshot capture",
        false,
    ),
    em(
        "📹",
        "video camera",
        "Objects",
        "video webcam cam stream",
        false,
    ),
    em(
        "🔍",
        "magnifying glass tilted left",
        "Objects",
        "search find lookup zoom palette",
        false,
    ),
    em(
        "🔎",
        "magnifying glass tilted right",
        "Objects",
        "search inspect magnify",
        false,
    ),
    em(
        "🔒",
        "locked",
        "Objects",
        "lock private secure encrypted password",
        false,
    ),
    em("🔓", "unlocked", "Objects", "unlock open access", false),
    em(
        "🔑",
        "key",
        "Objects",
        "key secret token auth license",
        false,
    ),
    em(
        "🛡️",
        "shield",
        "Objects",
        "shield privacy guard security protect",
        false,
    ),
    em("🔨", "hammer", "Objects", "hammer build fix tool", false),
    em(
        "🔧",
        "wrench",
        "Objects",
        "wrench settings config fix tool",
        false,
    ),
    em(
        "🛠️",
        "hammer and wrench",
        "Objects",
        "tools devops engineering build",
        false,
    ),
    em(
        "⚙️",
        "gear",
        "Objects",
        "settings gear config options",
        false,
    ),
    em(
        "🧪",
        "test tube",
        "Objects",
        "test lab experiment science",
        false,
    ),
    em("🧬", "dna", "Objects", "dna core architecture", false),
    em(
        "📦",
        "package",
        "Objects",
        "package crate box release build shipping",
        false,
    ),
    em(
        "📁",
        "file folder",
        "Objects",
        "folder directory files explorer",
        false,
    ),
    em(
        "📂",
        "open file folder",
        "Objects",
        "open folder directory",
        false,
    ),
    em(
        "📄",
        "page facing up",
        "Objects",
        "file document doc page",
        false,
    ),
    em(
        "📝",
        "memo",
        "Objects",
        "note memo snippet write markdown",
        false,
    ),
    em(
        "📋",
        "clipboard",
        "Objects",
        "clipboard paste copy vault",
        false,
    ),
    em(
        "📌",
        "pushpin",
        "Objects",
        "pin pinned sticky bookmark",
        false,
    ),
    em(
        "📎",
        "paperclip",
        "Objects",
        "attach attachment link file",
        false,
    ),
    em("🔗", "link", "Objects", "link url chain web", false),
    em("✂️", "scissors", "Objects", "cut snip capture trim", false),
    em(
        "🗑️",
        "wastebasket",
        "Objects",
        "trash delete bin remove",
        false,
    ),
    em(
        "📅",
        "calendar",
        "Objects",
        "calendar date schedule event",
        false,
    ),
    em(
        "⏰",
        "alarm clock",
        "Objects",
        "alarm timer clock wake",
        false,
    ),
    em(
        "⏱️",
        "stopwatch",
        "Objects",
        "stopwatch latency benchmark speed fast",
        false,
    ),
    em(
        "⏳",
        "hourglass not done",
        "Objects",
        "hourglass wait loading timer focus",
        false,
    ),
    em(
        "🔔",
        "bell",
        "Objects",
        "bell notification alert ping",
        false,
    ),
    em(
        "🔕",
        "bell with slash",
        "Objects",
        "mute dnd silent quiet notifications",
        false,
    ),
    em(
        "🔊",
        "speaker high volume",
        "Objects",
        "volume audio sound loud",
        false,
    ),
    em("🔇", "muted speaker", "Objects", "mute audio silent", false),
    em("📧", "e-mail", "Objects", "email mail message inbox", false),
    em(
        "💎",
        "gem stone",
        "Objects",
        "gem diamond jewel pro crystal",
        false,
    ),
    em(
        "🪄",
        "magic wand",
        "Objects",
        "magic wand auto wizard",
        false,
    ),
    em(
        "🧲",
        "magnet",
        "Objects",
        "magnet pocket shelf attract",
        false,
    ),
    em(
        "📊",
        "bar chart",
        "Objects",
        "chart stats analytics telemetry",
        false,
    ),
    em(
        "📈",
        "chart increasing",
        "Objects",
        "growth chart stonks up",
        false,
    ),
    em(
        "📉",
        "chart decreasing",
        "Objects",
        "down chart drop",
        false,
    ),
    em(
        "💰",
        "money bag",
        "Objects",
        "money cash price revenue",
        false,
    ),
    em("💳", "credit card", "Objects", "card payment buy", false),
    // --- Status & Signs (24) ---
    em(
        "✅",
        "check mark button",
        "Status",
        "check done ok yes pass green",
        false,
    ),
    em(
        "❌",
        "cross mark",
        "Status",
        "x cross fail error wrong no cancel",
        false,
    ),
    em(
        "⚠️",
        "warning",
        "Status",
        "warn warning caution alert",
        false,
    ),
    em(
        "🚫",
        "prohibited",
        "Status",
        "block ban forbid no deny",
        false,
    ),
    em("⛔", "no entry", "Status", "stop blocked error", false),
    em("ℹ️", "information", "Status", "info help about", false),
    em(
        "❓",
        "red question mark",
        "Status",
        "question help why what",
        false,
    ),
    em(
        "❗",
        "red exclamation mark",
        "Status",
        "important alert bang",
        false,
    ),
    em("➕", "plus", "Status", "plus add new", false),
    em("➖", "minus", "Status", "minus subtract remove", false),
    em(
        "♻️",
        "recycling symbol",
        "Status",
        "recycle refresh loop",
        false,
    ),
    em(
        "🔄",
        "counterclockwise arrows",
        "Status",
        "sync reload refresh update",
        false,
    ),
    em("🆕", "new button", "Status", "new fresh badge", false),
    em("🆓", "free button", "Status", "free zero cost", false),
    em("🔝", "top arrow", "Status", "top up peak", false),
    em("🔜", "soon arrow", "Status", "soon upcoming", false),
    em(
        "🟢",
        "green circle",
        "Status",
        "green online active ok dot",
        false,
    ),
    em(
        "🟡",
        "yellow circle",
        "Status",
        "yellow idle pending dot",
        false,
    ),
    em("🟠", "orange circle", "Status", "orange warning dot", false),
    em(
        "🔴",
        "red circle",
        "Status",
        "red live recording error dot",
        false,
    ),
    em("🔵", "blue circle", "Status", "blue info dot", false),
    em("🟣", "purple circle", "Status", "purple shield dot", false),
    em("⚪", "white circle", "Status", "white circle dot", false),
    em(
        "🏁",
        "chequered flag",
        "Status",
        "finish flag done race",
        false,
    ),
];

/// 100+ technical, arrow, keyboard, box-drawing, currency, and math/Greek Unicode symbols.
pub static SYMBOL_CATALOG: &[CatalogEntry] = &[
    // --- Arrows (20) ---
    sym("→", "rightwards arrow", "Arrows", "arrow right -> next to"),
    sym("←", "leftwards arrow", "Arrows", "arrow left <- back prev"),
    sym("↑", "upwards arrow", "Arrows", "arrow up north"),
    sym("↓", "downwards arrow", "Arrows", "arrow down south"),
    sym(
        "↔",
        "left right arrow",
        "Arrows",
        "arrow both <-> horizontal sync",
    ),
    sym("↕", "up down arrow", "Arrows", "arrow vertical resize"),
    sym(
        "⇒",
        "rightwards double arrow",
        "Arrows",
        "implies => fat arrow right",
    ),
    sym(
        "⇐",
        "leftwards double arrow",
        "Arrows",
        "implied <= double left",
    ),
    sym(
        "⇔",
        "left right double arrow",
        "Arrows",
        "iff <=> equivalent",
    ),
    sym(
        "↗",
        "north east arrow",
        "Arrows",
        "external link arrow ne diagonal",
    ),
    sym("↘", "south east arrow", "Arrows", "arrow se diagonal"),
    sym("↙", "south west arrow", "Arrows", "arrow sw diagonal"),
    sym("↖", "north west arrow", "Arrows", "arrow nw diagonal"),
    sym(
        "↩",
        "leftwards arrow with hook",
        "Arrows",
        "return enter undo back",
    ),
    sym(
        "↪",
        "rightwards arrow with hook",
        "Arrows",
        "forward redo indent",
    ),
    sym(
        "↻",
        "clockwise open circle arrow",
        "Arrows",
        "refresh reload rotate clockwise",
    ),
    sym(
        "↺",
        "anticlockwise open circle arrow",
        "Arrows",
        "undo rotate ccw",
    ),
    sym("⇥", "rightwards arrow to bar", "Arrows", "tab indent"),
    sym("⇤", "leftwards arrow to bar", "Arrows", "backtab outdent"),
    sym(
        "⟶",
        "long rightwards arrow",
        "Arrows",
        "long arrow --> maps",
    ),
    // --- Keyboard & UI Symbols (16) ---
    sym(
        "⌘",
        "place of interest sign",
        "Keyboard",
        "cmd command meta apple key",
    ),
    sym("⌥", "option key", "Keyboard", "opt option alt key"),
    sym("⌃", "up arrowhead", "Keyboard", "ctrl control caret key"),
    sym("⇧", "upwards white arrow", "Keyboard", "shift key"),
    sym("⏎", "return symbol", "Keyboard", "enter return key"),
    sym("⌫", "erase to the left", "Keyboard", "backspace delete key"),
    sym(
        "⌦",
        "erase to the right",
        "Keyboard",
        "del forward delete key",
    ),
    sym(
        "⎋",
        "broken circle with northwest arrow",
        "Keyboard",
        "esc escape key",
    ),
    sym(
        "⇪",
        "upwards white arrow from bar",
        "Keyboard",
        "capslock caps key",
    ),
    sym("␣", "open box", "Keyboard", "space spacebar key"),
    sym("⊞", "squared plus", "Keyboard", "win windows super key"),
    sym("⏻", "power symbol", "Keyboard", "power shutdown sleep"),
    sym("✓", "check mark", "UI", "check tick ok yes"),
    sym("✔", "heavy check mark", "UI", "check bold tick done"),
    sym("✗", "ballot x", "UI", "cross x no fail"),
    sym("✘", "heavy ballot x", "UI", "cross bold x fail"),
    // --- Math & Logic (34) ---
    sym(
        "±",
        "plus-minus sign",
        "Math",
        "plusminus +- tolerance \\pm",
    ),
    sym(
        "×",
        "multiplication sign",
        "Math",
        "multiply times x cross \\times",
    ),
    sym("÷", "division sign", "Math", "divide div \\div"),
    sym("≠", "not equal to", "Math", "neq != not equal \\neq"),
    sym("≈", "almost equal to", "Math", "approx ~= roughly \\approx"),
    sym("≡", "identical to", "Math", "equiv === congruent \\equiv"),
    sym(
        "≤",
        "less-than or equal to",
        "Math",
        "leq <= less equal \\leq",
    ),
    sym(
        "≥",
        "greater-than or equal to",
        "Math",
        "geq >= greater equal \\geq",
    ),
    sym("∞", "infinity", "Math", "infinity inf forever \\infty"),
    sym("√", "square root", "Math", "sqrt root radical \\sqrt"),
    sym("∛", "cube root", "Math", "cbrt cube root"),
    sym("∑", "n-ary summation", "Math", "sum sigma total \\sum"),
    sym("∏", "n-ary product", "Math", "prod product pi \\prod"),
    sym("∫", "integral", "Math", "integral int calculus \\int"),
    sym(
        "∂",
        "partial differential",
        "Math",
        "partial deriv \\partial",
    ),
    sym("∇", "nabla", "Math", "nabla grad gradient del \\nabla"),
    sym("∆", "increment", "Math", "delta change diff \\Delta"),
    sym("∈", "element of", "Math", "in element member set \\in"),
    sym(
        "∉",
        "not an element of",
        "Math",
        "notin not member set \\notin",
    ),
    sym("⊂", "subset of", "Math", "subset set \\subset"),
    sym("⊃", "superset of", "Math", "superset set \\supset"),
    sym("∪", "union", "Math", "union cup set \\cup"),
    sym("∩", "intersection", "Math", "intersection cap set \\cap"),
    sym("∧", "logical and", "Math", "and wedge logic \\land"),
    sym("∨", "logical or", "Math", "or vee logic \\lor"),
    sym("¬", "not sign", "Math", "not neg logic \\neg"),
    sym("∀", "for all", "Math", "forall universal logic \\forall"),
    sym(
        "∃",
        "there exists",
        "Math",
        "exists existential logic \\exists",
    ),
    sym("∴", "therefore", "Math", "therefore proof \\therefore"),
    sym("∵", "because", "Math", "because since proof \\because"),
    sym(
        "∝",
        "proportional to",
        "Math",
        "proportional propto \\propto",
    ),
    sym("∠", "angle", "Math", "angle geometry \\angle"),
    sym(
        "⊥",
        "up tack",
        "Math",
        "perp perpendicular orthogonal \\perp",
    ),
    sym("∥", "parallel to", "Math", "parallel norm \\parallel"),
    // --- Greek Letters (14) ---
    sym("α", "greek small letter alpha", "Greek", "alpha \\alpha"),
    sym("β", "greek small letter beta", "Greek", "beta \\beta"),
    sym("γ", "greek small letter gamma", "Greek", "gamma \\gamma"),
    sym("δ", "greek small letter delta", "Greek", "delta \\delta"),
    sym(
        "ε",
        "greek small letter epsilon",
        "Greek",
        "epsilon eps \\epsilon",
    ),
    sym(
        "θ",
        "greek small letter theta",
        "Greek",
        "theta angle \\theta",
    ),
    sym(
        "λ",
        "greek small letter lambda",
        "Greek",
        "lambda fn closure \\lambda",
    ),
    sym("μ", "greek small letter mu", "Greek", "mu micro \\mu"),
    sym("π", "greek small letter pi", "Greek", "pi circle 3.14 \\pi"),
    sym(
        "σ",
        "greek small letter sigma",
        "Greek",
        "sigma std blur \\sigma",
    ),
    sym("τ", "greek small letter tau", "Greek", "tau 2pi \\tau"),
    sym(
        "φ",
        "greek small letter phi",
        "Greek",
        "phi golden ratio \\phi",
    ),
    sym(
        "ω",
        "greek small letter omega",
        "Greek",
        "omega freq \\omega",
    ),
    sym(
        "Ω",
        "greek capital letter omega",
        "Greek",
        "ohm omega big \\Omega",
    ),
    // --- Punctuation, Legal & Currency (16) ---
    sym("©", "copyright sign", "Legal", "copyright c legal"),
    sym("®", "registered sign", "Legal", "registered r trademark"),
    sym("™", "trade mark sign", "Legal", "tm trademark brand"),
    sym(
        "§",
        "section sign",
        "Punctuation",
        "section legal paragraph",
    ),
    sym("¶", "pilcrow sign", "Punctuation", "paragraph pilcrow"),
    sym("•", "bullet", "Punctuation", "bullet dot list"),
    sym(
        "·",
        "middle dot",
        "Punctuation",
        "middot interpunct separator",
    ),
    sym(
        "…",
        "horizontal ellipsis",
        "Punctuation",
        "ellipsis dots ...",
    ),
    sym("—", "em dash", "Punctuation", "emdash dash long ---"),
    sym("–", "en dash", "Punctuation", "endash dash range --"),
    sym(
        "°",
        "degree sign",
        "Punctuation",
        "degree temp angle celsius",
    ),
    sym("€", "euro sign", "Currency", "euro eur currency money"),
    sym("£", "pound sign", "Currency", "pound gbp currency money"),
    sym("¥", "yen sign", "Currency", "yen jpy cny currency money"),
    sym(
        "₹",
        "indian rupee sign",
        "Currency",
        "rupee inr currency money",
    ),
    sym(
        "₿",
        "bitcoin sign",
        "Currency",
        "bitcoin btc crypto currency",
    ),
    // --- Box Drawing & Blocks (12) ---
    sym(
        "─",
        "box drawings light horizontal",
        "Box",
        "box line horizontal hbar",
    ),
    sym(
        "│",
        "box drawings light vertical",
        "Box",
        "box line vertical vbar pipe",
    ),
    sym(
        "┌",
        "box drawings light down and right",
        "Box",
        "box corner top left",
    ),
    sym(
        "┐",
        "box drawings light down and left",
        "Box",
        "box corner top right",
    ),
    sym(
        "└",
        "box drawings light up and right",
        "Box",
        "box corner bottom left",
    ),
    sym(
        "┘",
        "box drawings light up and left",
        "Box",
        "box corner bottom right",
    ),
    sym(
        "├",
        "box drawings light vertical and right",
        "Box",
        "box tee tree branch",
    ),
    sym(
        "┼",
        "box drawings light vertical and horizontal",
        "Box",
        "box cross grid",
    ),
    sym(
        "═",
        "box drawings double horizontal",
        "Box",
        "box double horizontal",
    ),
    sym(
        "║",
        "box drawings double vertical",
        "Box",
        "box double vertical",
    ),
    sym("░", "light shade", "Blocks", "shade light block dither"),
    sym("█", "full block", "Blocks", "block solid full bar"),
];

/// 46 classic Kaomoji emoticons with instant keyword/mood lookup.
pub static KAOMOJI_CATALOG: &[CatalogEntry] = &[
    kao(
        r"¯\_(ツ)_/¯",
        "shrug",
        "Classic",
        "shrug dunno idk whatever",
    ),
    kao(
        "(╯°□°)╯︵ ┻━┻",
        "table flip",
        "Classic",
        "tableflip flip angry rage table",
    ),
    kao(
        "┬─┬ノ( º _ ºノ)",
        "put table back",
        "Classic",
        "unflip calm table polite",
    ),
    kao(
        "┻━┻ ︵ヽ(`Д´)ﾉ︵ ┻━┻",
        "double table flip",
        "Classic",
        "double flip rage table",
    ),
    kao(
        "(づ｡◕‿‿◕｡)づ",
        "big hug",
        "Affection",
        "hug cuddle embrace love",
    ),
    kao("(っ´▽`)っ", "warm hug", "Affection", "hug cute happy"),
    kao(
        "ಠ_ಠ",
        "look of disapproval",
        "Reaction",
        "disapprove stare judge serious",
    ),
    kao("ಠ益ಠ", "angry glare", "Reaction", "angry glare furious"),
    kao(
        "(¬_¬)",
        "side eye",
        "Reaction",
        "sideeye skeptical unimpressed",
    ),
    kao(
        "(☞ﾟヮﾟ)☞",
        "finger guns right",
        "Playful",
        "fingerguns ayy nice cool",
    ),
    kao(
        "☜(ﾟヮﾟ☜)",
        "finger guns left",
        "Playful",
        "fingerguns back you",
    ),
    kao(
        "(•_•) ( •_•)>⌐■-■ (⌐■_■)",
        "deal with it",
        "Playful",
        "deal sunglasses cool swag",
    ),
    kao("(⌐■_■)", "cool shades", "Playful", "cool sunglasses chill"),
    kao(
        "(ノ°∀°)ノ⌒･*:.｡. .｡.:*･゜ﾟ･*☆",
        "magic throw",
        "Sparkle",
        "magic sparkle throw stars",
    ),
    kao(
        "✧*｡٩(ˊᗜˋ*)و✧*｡",
        "sparkle celebrate",
        "Happy",
        "celebrate hooray yay sparkle win",
    ),
    kao("ヽ(´▽`)/", "cheer", "Happy", "cheer happy hooray yay"),
    kao(
        "(*^▽^*)",
        "bright smile",
        "Happy",
        "happy smile cute joyful",
    ),
    kao(
        "(ﾉ◕ヮ◕)ﾉ*:･ﾟ✧",
        "magic sparkles",
        "Sparkle",
        "sparkles magic excited",
    ),
    kao("(｡◕‿◕｡)", "sweet smile", "Cute", "cute sweet gentle smile"),
    kao("(◕‿◕✿)", "flower cute", "Cute", "flower cute kawaii"),
    kao("(≧◡≦)", "delighted", "Happy", "happy delighted blush"),
    kao("(´• ω •`)", "soft cute", "Cute", "cute soft shy"),
    kao("(╥﹏╥)", "crying hard", "Sad", "cry sob tears sad"),
    kao("(T_T)", "tears", "Sad", "cry sad tears"),
    kao("(；′⌒`)", "pout sad", "Sad", "sad pout sorry"),
    kao("(っ- ‸ – ς)", "tired sigh", "Sad", "tired sigh exhausted"),
    kao("(-_-)zzz", "sleeping", "Mood", "sleep zzz nap tired"),
    kao(
        "(°ロ°) !",
        "shocked",
        "Reaction",
        "shock omg surprised what",
    ),
    kao("(⊙_⊙)", "wide eyed", "Reaction", "stare surprised stunned"),
    kao("(・・ ) ?", "confused", "Reaction", "confused huh question"),
    kao(
        "(￣ω￣;)",
        "sweat awkward",
        "Reaction",
        "awkward sweat nervous",
    ),
    kao("(´･_･`)", "worried", "Mood", "worried hmm unsure"),
    kao(
        "(ง'̀-'́)ง",
        "ready to fight",
        "Action",
        "fight battle determined go",
    ),
    kao(
        "ᕦ(ò_óˇ)ᕤ",
        "flex strong",
        "Action",
        "flex strong muscle power",
    ),
    kao(
        "ε=ε=ε=┌(;*´Д`)ﾉ",
        "running away",
        "Action",
        "run flee sprint fast",
    ),
    kao("ʕ•ᴥ•ʔ", "bear", "Animals", "bear cute animal"),
    kao("(=^･ω･^=)", "cat", "Animals", "cat kitty meow neko"),
    kao("(^・ω・^ )", "kitty", "Animals", "cat cute animal"),
    kao("▽・ᴥ・▽", "dog", "Animals", "dog puppy woof"),
    kao(
        "(\\/) (°,,°) (\\/)",
        "zoidberg crab",
        "Animals",
        "crab rust zoidberg",
    ),
    kao("♥‿♥", "heart eyes", "Affection", "love adore heart"),
    kao("(´▽`ʃ♡ƪ)", "heart shy", "Affection", "love cute heart"),
    kao("(*￣3￣)╭", "blowing kiss", "Affection", "kiss love"),
    kao("m(_ _)m", "deep bow", "Polite", "bow sorry thanks respect"),
    kao("( ^_^)／", "wave hi", "Polite", "hi hello wave greet"),
    kao(
        "( ^_^)／□☆□＼(^_^ )",
        "cheers toast",
        "Happy",
        "cheers toast drink celebrate",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn catalog_meets_minimum_breadth_and_skin_tone_modifier_works() {
        let (emojis, symbols, kaomoji) = EmojiStudio::catalog_counts();
        assert!(emojis >= 250, "expected 250+ emojis, got {emojis}");
        assert!(symbols >= 80, "expected 80+ symbols, got {symbols}");
        assert!(kaomoji >= 40, "expected 40+ kaomoji, got {kaomoji}");

        // Skin tone builder on simple emoji
        assert_eq!(apply_skin_tone("👍", SkinTone::Medium), "👍🏽");
        // Variation selector stripped cleanly before Fitzpatrick modifier
        assert_eq!(apply_skin_tone("✌️", SkinTone::Light), "✌🏻");
        // ZWJ sequence keeps tail intact
        assert_eq!(apply_skin_tone("👨‍💻", SkinTone::MediumDark), "👨🏾‍💻");
        // Default returns base untouched
        assert_eq!(apply_skin_tone("👍", SkinTone::Default), "👍");
    }

    #[test]
    fn utf16_surrogate_pair_encoding_handles_astral_emojis_and_bmp() {
        // 🔥 = U+1F525 -> UTF-16 surrogate pair [0xD83D, 0xDD25] -> 4 INPUT events (2 down + 2 up)
        let fire_inputs = encode_utf16_unicode_inputs("🔥");
        assert_eq!(fire_inputs.len(), 4);
        unsafe {
            assert_eq!(fire_inputs[0].Anonymous.ki.wScan, 0xD83D);
            assert_eq!(fire_inputs[0].Anonymous.ki.dwFlags, KEYEVENTF_UNICODE);
            assert_eq!(
                fire_inputs[0].Anonymous.ki.dwExtraInfo,
                GLINT_VAULT_INPUT_MARK
            );
            assert_eq!(fire_inputs[1].Anonymous.ki.wScan, 0xD83D);
            assert_eq!(
                fire_inputs[1].Anonymous.ki.dwFlags,
                KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
            );
            assert_eq!(fire_inputs[2].Anonymous.ki.wScan, 0xDD25);
            assert_eq!(fire_inputs[3].Anonymous.ki.wScan, 0xDD25);
        }

        // BMP symbol λ (U+03BB) -> single UTF-16 code unit -> 2 INPUT events
        let lambda_inputs = encode_utf16_unicode_inputs("λ");
        assert_eq!(lambda_inputs.len(), 2);
        unsafe {
            assert_eq!(lambda_inputs[0].Anonymous.ki.wScan, 0x03BB);
        }

        // Skin-toned emoji 👍🏽 = 2 astral codepoints -> 4 UTF-16 units -> 8 INPUT events
        let toned_inputs = encode_utf16_unicode_inputs("👍🏽");
        assert_eq!(toned_inputs.len(), 8);
    }

    #[test]
    fn synchronous_fuzzy_search_is_sub_millisecond_and_accurate() {
        let mut studio = EmojiStudio::new();
        studio.set_skin_tone(SkinTone::Medium);

        // Warm check across all 4 tabs
        let fire = studio.search("fire", Some(PickerTab::Emoji), 10);
        assert_eq!(fire[0].base_glyph, "🔥");

        let lambda = studio.search("lambda", Some(PickerTab::Symbols), 10);
        assert_eq!(lambda[0].base_glyph, "λ");

        let cmd = studio.search("command", Some(PickerTab::Symbols), 10);
        assert_eq!(cmd[0].base_glyph, "⌘");

        let shrug = studio.search("shrug", Some(PickerTab::Kaomoji), 10);
        assert_eq!(shrug[0].base_glyph, r"¯\_(ツ)_/¯");

        // Favorites / MRU tracking
        let entry = EmojiStudio::find_by_glyph("👍").unwrap();
        let inserted = studio.select_entry(entry, 5_000, false).unwrap();
        assert_eq!(inserted, "👍🏽");
        assert!(studio.toggle_favorite("👍"));

        let favs = studio.search("", Some(PickerTab::Favorites), 10);
        assert_eq!(favs.len(), 1);
        assert_eq!(favs[0].glyph, "👍🏽");
        assert!(favs[0].is_favorite);
        assert_eq!(favs[0].use_count, 1);

        // Latency benchmark: average search across full 400+ catalog must be < 1ms
        let queries = [
            "fire", "arrow", "lambda", "shrug", "rocket", "check", "crab", "sum",
        ];
        let start = Instant::now();
        let rounds = 25;
        for _ in 0..rounds {
            for q in queries {
                let res = studio.search(q, None, 24);
                assert!(!res.is_empty(), "query `{q}` returned empty");
            }
        }
        let elapsed_us = start.elapsed().as_micros();
        let avg_us = elapsed_us / (rounds * queries.len() as u128);
        assert!(
            avg_us < 1_000,
            "emoji search exceeded <1ms budget: avg {avg_us}us"
        );
    }

    #[test]
    fn preferences_json_persistence_round_trip() {
        let mut prefs = EmojiPreferences {
            skin_tone: SkinTone::MediumLight,
            ..Default::default()
        };
        prefs.favorites.insert("🔥".into());
        prefs.usage.insert(
            "🚀".into(),
            UsageRecord {
                count: 14,
                last_used_ms: 123_456,
            },
        );
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let path = std::env::temp_dir().join(format!(
            "glint-emoji-prefs-{}-{:016x}.json",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));
        prefs.save_to(&path).unwrap();
        let loaded = EmojiPreferences::load_from(&path).unwrap();
        assert_eq!(loaded, prefs);
        let _ = fs::remove_file(&path);
    }
}
