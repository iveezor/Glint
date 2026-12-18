//! Feature #19: Native Text Expansion & Dynamic Snippet Engine.
//!
//! Pure native Rust + Win32 implementation:
//! - **Volatile 32-Char Ring-Buffer Keyword Trigger Engine**: zero keylog persistence on disk,
//!   wiped on mouse click / focus change, and automatically paused when the focused UI element
//!   is a password field via Win32 UI Automation (`UIA_IsPasswordPropertyId`).
//! - **Dynamic Template Evaluator**: supports `{{date:YYYY-MM-DD}}`, `{{time:HH:MM}}`,
//!   `{{clipboard}}`, `{{cursor}}` (returns exact `VK_LEFT` caret backtrack count), and
//!   interactive fill-in placeholder extraction (`{{client_name}}`, `{{invoice_no}}`).
//! - **Tagged Snippet Packs & Telemetry**: `Work`, `Dev`, `Support`, `Personal` packs, optional
//!   app scoping, atomic JSON persistence under `%LOCALAPPDATA%\Glint\snippets.json`, and
//!   "Time Saved" telemetry tracker.
//! - **Fast Injection**: erases trigger with `VK_BACK`, injects short single-line expansions via
//!   `SendInput` (`KEYEVENTF_UNICODE`) or long/multi-line templates via clipboard-preserve `Ctrl+V`,
//!   and repositions caret to `{{cursor}}` with `VK_LEFT`.

use crate::{
    paint::{b, Box2},
    shell,
    suite::vaults::{
        clipboard_vault::{
            normalize_exe_name, read_clipboard_unicode_text, send_ctrl_v_paste, write_atomic,
            write_clipboard_unicode_text, GLINT_VAULT_INPUT_MARK,
        },
        emoji_studio::{encode_utf16_unicode_inputs, inject_unicode_text},
    },
    theme_studio::ResponsiveMetrics,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs, io,
    mem::size_of,
    path::{Path, PathBuf},
};
use windows::Win32::{
    Foundation::SYSTEMTIME,
    System::{
        Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED},
        SystemInformation::GetLocalTime,
    },
    UI::{
        Accessibility::{CUIAutomation, IUIAutomation, UIA_IsPasswordPropertyId},
        Input::KeyboardAndMouse::{
            MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
            KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC,
            VIRTUAL_KEY, VK_BACK, VK_LEFT,
        },
    },
};

const SNIPPETS_FILENAME: &str = "snippets.json";
/// Fixed volatile ring-buffer capacity (zero persistence, strictly in RAM).
pub const RING_BUFFER_CAPACITY: usize = 32;
/// Threshold above which multi-char/multi-line snippets use clipboard-preserve paste.
pub const CLIPBOARD_PASTE_CHAR_THRESHOLD: usize = 30;
/// Default typing speed assumption (55 WPM = 275 chars/min) for "Time Saved" ROI display.
pub const DEFAULT_TYPING_WPM: f32 = 55.0;

// ============================================================================
// Volatile 32-Char Ring Buffer & Win32 UI Automation Password Field Guard
// ============================================================================

/// Strictly volatile 32-character circular buffer (never persisted, zeroed on clear/focus/password).
#[derive(Clone, Debug)]
pub struct VolatileRingBuffer {
    slots: [char; RING_BUFFER_CAPACITY],
    head: usize,
    len: usize,
}

impl Default for VolatileRingBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl VolatileRingBuffer {
    pub const fn new() -> Self {
        Self {
            slots: ['\0'; RING_BUFFER_CAPACITY],
            head: 0,
            len: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Wipes all volatile slots immediately (called on mouse click, focus switch, or password field).
    pub fn clear(&mut self) {
        self.slots.fill('\0');
        self.head = 0;
        self.len = 0;
    }

    pub fn push(&mut self, ch: char) {
        self.slots[self.head] = ch;
        self.head = (self.head + 1) % RING_BUFFER_CAPACITY;
        if self.len < RING_BUFFER_CAPACITY {
            self.len += 1;
        }
    }

    pub fn backspace(&mut self) {
        if self.len == 0 {
            return;
        }
        self.head = (self.head + RING_BUFFER_CAPACITY - 1) % RING_BUFFER_CAPACITY;
        self.slots[self.head] = '\0';
        self.len -= 1;
    }

    /// Reads the current volatile suffix in chronological order.
    pub fn as_string(&self) -> String {
        let mut out = String::with_capacity(self.len);
        let start = (self.head + RING_BUFFER_CAPACITY - self.len) % RING_BUFFER_CAPACITY;
        for offset in 0..self.len {
            out.push(self.slots[(start + offset) % RING_BUFFER_CAPACITY]);
        }
        out
    }

    /// Checks whether the volatile buffer currently ends with `trigger`, enforcing a clean
    /// word/whitespace boundary immediately before the trigger when `require_boundary` is set.
    pub fn matches_suffix(
        &self,
        trigger: &str,
        case_sensitive: bool,
        require_boundary: bool,
    ) -> bool {
        let t_chars: Vec<char> = trigger.chars().collect();
        let t_len = t_chars.len();
        if t_len == 0 || t_len > self.len {
            return false;
        }
        let start = (self.head + RING_BUFFER_CAPACITY - self.len) % RING_BUFFER_CAPACITY;
        let match_start = self.len - t_len;

        if require_boundary && match_start > 0 {
            let prev = self.slots[(start + match_start - 1) % RING_BUFFER_CAPACITY];
            if prev.is_alphanumeric() {
                return false;
            }
        }

        for (i, &tc) in t_chars.iter().enumerate() {
            let bc = self.slots[(start + match_start + i) % RING_BUFFER_CAPACITY];
            if case_sensitive {
                if bc != tc {
                    return false;
                }
            } else if !bc.eq_ignore_ascii_case(&tc) {
                return false;
            }
        }
        true
    }
}

/// Probes the currently focused Win32 UI Automation element for `UIA_IsPasswordPropertyId`.
///
/// Returns `true` if Windows reports the focused control is a password box (e.g. login input,
/// UAC credential dialog, browser `<input type="password">`) so snippet expansion auto-pauses.
pub fn is_focused_element_password_field() -> bool {
    unsafe {
        let com_init = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let is_pwd = probe_uia_is_password().unwrap_or(false);
        if com_init {
            CoUninitialize();
        }
        is_pwd
    }
}

unsafe fn probe_uia_is_password() -> windows::core::Result<bool> {
    let automation: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_ALL)?;
    let focused = automation.GetFocusedElement()?;
    if let Ok(variant) = focused.GetCurrentPropertyValue(UIA_IsPasswordPropertyId) {
        if let Ok(flag) = bool::try_from(&variant) {
            return Ok(flag);
        }
    }
    Ok(focused
        .CurrentIsPassword()
        .map(|b| b.as_bool())
        .unwrap_or(false))
}

// ============================================================================
// Dynamic Template Evaluator (`{{date:...}}`, `{{time:...}}`, `{{clipboard}}`,
// `{{cursor}}`, & Interactive Fill-In Placeholders)
// ============================================================================

/// Local wall-clock date/time snapshot used by `{{date:...}}` and `{{time:...}}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalDateTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl Default for LocalDateTime {
    fn default() -> Self {
        Self::now_local()
    }
}

impl LocalDateTime {
    /// Queries real Win32 `GetLocalTime`.
    pub fn now_local() -> Self {
        let st: SYSTEMTIME = unsafe { GetLocalTime() };
        Self {
            year: st.wYear,
            month: st.wMonth.clamp(1, 12) as u8,
            day: st.wDay.clamp(1, 31) as u8,
            hour: st.wHour.min(23) as u8,
            minute: st.wMinute.min(59) as u8,
            second: st.wSecond.min(59) as u8,
        }
    }

    pub fn month_key(&self) -> String {
        format!("{:04}-{:02}", self.year, self.month)
    }

    /// Formats date tokens (`YYYY`, `YY`, `MMMM`, `MMM`, `MM`, `DD`).
    pub fn format_date(&self, pattern: &str) -> String {
        const MONTHS_LONG: [&str; 12] = [
            "January",
            "February",
            "March",
            "April",
            "May",
            "June",
            "July",
            "August",
            "September",
            "October",
            "November",
            "December",
        ];
        const MONTHS_SHORT: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let pat = if pattern.trim().is_empty() {
            "YYYY-MM-DD"
        } else {
            pattern.trim()
        };
        let m_idx = (self.month.clamp(1, 12) - 1) as usize;
        let mut out = String::with_capacity(pat.len() + 8);
        let bytes = pat.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let rem = &pat[i..];
            if rem.starts_with("YYYY") {
                out.push_str(&format!("{:04}", self.year));
                i += 4;
            } else if rem.starts_with("YY") {
                out.push_str(&format!("{:02}", self.year % 100));
                i += 2;
            } else if rem.starts_with("MMMM") {
                out.push_str(MONTHS_LONG[m_idx]);
                i += 4;
            } else if rem.starts_with("MMM") {
                out.push_str(MONTHS_SHORT[m_idx]);
                i += 3;
            } else if rem.starts_with("MM") {
                out.push_str(&format!("{:02}", self.month));
                i += 2;
            } else if rem.starts_with("DD") {
                out.push_str(&format!("{:02}", self.day));
                i += 2;
            } else if let Some(ch) = rem.chars().next() {
                out.push(ch);
                i += ch.len_utf8();
            } else {
                break;
            }
        }
        out
    }

    /// Formats time tokens (`HH`, `hh`, `MM`, `mm`, `SS`, `ss`, `A`).
    pub fn format_time(&self, pattern: &str) -> String {
        let pat = if pattern.trim().is_empty() {
            "HH:MM"
        } else {
            pattern.trim()
        };
        let hour12 = match self.hour % 12 {
            0 => 12,
            h => h,
        };
        let ampm = if self.hour < 12 { "AM" } else { "PM" };
        let mut out = String::with_capacity(pat.len() + 4);
        let bytes = pat.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let rem = &pat[i..];
            if rem.starts_with("HH") {
                out.push_str(&format!("{:02}", self.hour));
                i += 2;
            } else if rem.starts_with("hh") {
                out.push_str(&format!("{hour12:02}"));
                i += 2;
            } else if rem.starts_with("MM") || rem.starts_with("mm") {
                out.push_str(&format!("{:02}", self.minute));
                i += 2;
            } else if rem.starts_with("SS") || rem.starts_with("ss") {
                out.push_str(&format!("{:02}", self.second));
                i += 2;
            } else if rem.starts_with('A') {
                out.push_str(ampm);
                i += 1;
            } else if let Some(ch) = rem.chars().next() {
                out.push(ch);
                i += ch.len_utf8();
            } else {
                break;
            }
        }
        out
    }
}

/// Evaluation environment supplying current time and clipboard plain text.
#[derive(Clone, Debug, Default)]
pub struct EvalContext {
    pub now: LocalDateTime,
    pub clipboard: String,
}

impl EvalContext {
    pub fn live() -> Self {
        Self {
            now: LocalDateTime::now_local(),
            clipboard: read_clipboard_unicode_text().unwrap_or_default(),
        }
    }
}

/// An interactive fill-in field extracted from `{{client_name}}` or `{{invoice_no|INV-001}}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FillInField {
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<String>,
}

/// Final expanded text and exact `VK_LEFT` caret backtrack distance for `{{cursor}}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvaluatedSnippet {
    pub text: String,
    /// Exact count of `VK_LEFT` keystrokes from end of `text` to land on `{{cursor}}`.
    pub caret_backtrack_left_arrows: usize,
    pub chars_expanded: usize,
}

/// Result of evaluating a snippet template.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TemplateEvalResult {
    Ready(EvaluatedSnippet),
    NeedsFillIn { fields: Vec<FillInField> },
}

/// Extracts all unique interactive fill-in placeholders (`{{client_name}}`, `{{invoice_no|001}}`)
/// in order of first appearance, ignoring built-ins (`date`, `time`, `clipboard`, `cursor`).
pub fn extract_fill_in_placeholders(template: &str) -> Vec<FillInField> {
    let mut fields = Vec::new();
    let mut seen = HashSet::new();
    let mut rest = template;

    while let Some(open) = rest.find("{{") {
        let after_open = &rest[open + 2..];
        let Some(close) = after_open.find("}}") else {
            break;
        };
        let token = after_open[..close].trim();
        rest = &after_open[close + 2..];

        if is_builtin_token(token) || token.is_empty() {
            continue;
        }
        let (key_raw, default_val) = match token.split_once('|') {
            Some((k, d)) => (k.trim(), Some(d.trim().to_owned())),
            None => (token, None),
        };
        if key_raw.is_empty() || !seen.insert(key_raw.to_owned()) {
            continue;
        }
        fields.push(FillInField {
            key: key_raw.to_owned(),
            label: humanize_placeholder_key(key_raw),
            default_value: default_val,
        });
    }
    fields
}

fn is_builtin_token(token: &str) -> bool {
    let lc = token.to_ascii_lowercase();
    lc == "date"
        || lc.starts_with("date:")
        || lc == "time"
        || lc.starts_with("time:")
        || lc == "clipboard"
        || lc == "cursor"
}

fn humanize_placeholder_key(key: &str) -> String {
    key.split(['_', '-'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Evaluates all dynamic tokens in `template` (`{{date:...}}`, `{{time:...}}`, `{{clipboard}}`,
/// `{{cursor}}`, and fill-in placeholders).
///
/// If any fill-in placeholder lacks a supplied value in `fill_ins` (and `use_defaults` is false),
/// returns `TemplateEvalResult::NeedsFillIn` so the Nightfall micro-prompt can collect values.
pub fn evaluate_template(
    template: &str,
    ctx: &EvalContext,
    fill_ins: &BTreeMap<String, String>,
    use_defaults: bool,
) -> TemplateEvalResult {
    let placeholders = extract_fill_in_placeholders(template);
    if !placeholders.is_empty() {
        let missing: Vec<FillInField> = placeholders
            .into_iter()
            .filter(|f| {
                !fill_ins.contains_key(&f.key) && !(use_defaults && f.default_value.is_some())
            })
            .collect();
        if !missing.is_empty() {
            return TemplateEvalResult::NeedsFillIn { fields: missing };
        }
    }

    let mut out = String::with_capacity(template.len() + 32);
    let mut cursor_char_pos: Option<usize> = None;
    let mut rest = template;

    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 2..];
        let Some(close) = after_open.find("}}") else {
            out.push_str("{{");
            rest = after_open;
            break;
        };
        let token = after_open[..close].trim();
        rest = &after_open[close + 2..];

        let lc = token.to_ascii_lowercase();
        if lc == "date" {
            out.push_str(&ctx.now.format_date("YYYY-MM-DD"));
        } else if lc.starts_with("date:") {
            let fmt = &token[5..];
            out.push_str(&ctx.now.format_date(fmt));
        } else if lc == "time" {
            out.push_str(&ctx.now.format_time("HH:MM"));
        } else if lc.starts_with("time:") {
            let fmt = &token[5..];
            out.push_str(&ctx.now.format_time(fmt));
        } else if lc == "clipboard" {
            out.push_str(&ctx.clipboard);
        } else if lc == "cursor" {
            if cursor_char_pos.is_none() {
                cursor_char_pos = Some(count_caret_steps(&out));
            }
        } else {
            let (key, default_val) = match token.split_once('|') {
                Some((k, d)) => (k.trim(), Some(d.trim())),
                None => (token, None),
            };
            if let Some(val) = fill_ins.get(key) {
                out.push_str(val);
            } else if let Some(def) = default_val {
                out.push_str(def);
            }
        }
    }
    out.push_str(rest);

    let total_steps = count_caret_steps(&out);
    let caret_backtrack_left_arrows = cursor_char_pos
        .map(|pos| total_steps.saturating_sub(pos))
        .unwrap_or(0);
    let chars_expanded = out.chars().count();

    TemplateEvalResult::Ready(EvaluatedSnippet {
        text: out,
        caret_backtrack_left_arrows,
        chars_expanded,
    })
}

/// Counts exact arrow-key caret positions (treating `\r\n` as 1 newline caret step).
fn count_caret_steps(s: &str) -> usize {
    let mut steps = 0usize;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' && chars.peek() == Some(&'\n') {
            let _ = chars.next();
        }
        steps += 1;
    }
    steps
}

// ============================================================================
// Snippet Packs, Entries, Telemetry & JSON Persistence
// ============================================================================

/// Curated organization packs for Snippet Studio.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnippetPack {
    #[default]
    Work,
    Dev,
    Support,
    Personal,
    Custom(String),
}

impl SnippetPack {
    pub fn label(&self) -> &str {
        match self {
            Self::Work => "Work",
            Self::Dev => "Dev",
            Self::Support => "Support",
            Self::Personal => "Personal",
            Self::Custom(name) => name.as_str(),
        }
    }
}

/// A single text expansion snippet rule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetEntry {
    pub id: String,
    pub trigger: String,
    pub title: String,
    pub template: String,
    pub pack: SnippetPack,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub case_sensitive: bool,
    #[serde(default = "default_true")]
    pub require_word_boundary: bool,
    /// Optional exe allowlist (e.g. `["code.exe"]`); empty means active globally.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub app_scope: Vec<String>,
    #[serde(default)]
    pub use_count: u64,
}

fn default_true() -> bool {
    true
}

impl SnippetEntry {
    pub fn applies_to_app(&self, active_app: Option<&str>) -> bool {
        if self.app_scope.is_empty() {
            return true;
        }
        let Some(app) = active_app else {
            return false;
        };
        let norm = normalize_exe_name(app);
        self.app_scope
            .iter()
            .any(|allowed| normalize_exe_name(allowed) == norm)
    }

    pub fn fill_in_fields(&self) -> Vec<FillInField> {
        extract_fill_in_placeholders(&self.template)
    }
}

/// Quantifiable ROI telemetry ("42 minutes saved this month").
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetTelemetry {
    pub total_expansions: u64,
    pub total_chars_saved: u64,
    pub monthly_month_key: String,
    pub monthly_expansions: u64,
    pub monthly_chars_saved: u64,
}

impl SnippetTelemetry {
    pub fn record_expansion(
        &mut self,
        trigger_chars: usize,
        expanded_chars: usize,
        now: &LocalDateTime,
    ) {
        let saved = expanded_chars.saturating_sub(trigger_chars) as u64;
        let month_key = now.month_key();
        if self.monthly_month_key != month_key {
            self.monthly_month_key = month_key;
            self.monthly_expansions = 0;
            self.monthly_chars_saved = 0;
        }
        self.total_expansions = self.total_expansions.saturating_add(1);
        self.total_chars_saved = self.total_chars_saved.saturating_add(saved);
        self.monthly_expansions = self.monthly_expansions.saturating_add(1);
        self.monthly_chars_saved = self.monthly_chars_saved.saturating_add(saved);
    }

    pub fn monthly_seconds_saved(&self, wpm: f32) -> u64 {
        let chars_per_sec = (wpm.max(15.0) * 5.0) / 60.0;
        (self.monthly_chars_saved as f32 / chars_per_sec).round() as u64
    }

    pub fn total_seconds_saved(&self, wpm: f32) -> u64 {
        let chars_per_sec = (wpm.max(15.0) * 5.0) / 60.0;
        (self.total_chars_saved as f32 / chars_per_sec).round() as u64
    }

    pub fn format_monthly_saved(&self) -> String {
        format_duration_saved(self.monthly_seconds_saved(DEFAULT_TYPING_WPM))
    }
}

pub fn format_duration_saved(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s saved")
    } else if secs < 3600 {
        let mins = secs / 60;
        if mins == 1 {
            "1 minute saved".into()
        } else {
            format!("{mins} minutes saved")
        }
    } else {
        let hours = secs / 3600;
        let mins = (secs % 3600) / 60;
        format!("{hours}h {mins}m saved")
    }
}

/// Curated starter snippets across Work, Dev, Support, and Personal packs.
pub fn default_starter_snippets() -> Vec<SnippetEntry> {
    vec![
        SnippetEntry {
            id: "snip-date".into(),
            trigger: ";date".into(),
            title: "ISO Date".into(),
            template: "{{date:YYYY-MM-DD}}".into(),
            pack: SnippetPack::Work,
            enabled: true,
            case_sensitive: false,
            require_word_boundary: true,
            app_scope: Vec::new(),
            use_count: 0,
        },
        SnippetEntry {
            id: "snip-now".into(),
            trigger: ";now".into(),
            title: "Date & Time Stamp".into(),
            template: "{{date:YYYY-MM-DD}} {{time:HH:MM}}".into(),
            pack: SnippetPack::Work,
            enabled: true,
            case_sensitive: false,
            require_word_boundary: true,
            app_scope: Vec::new(),
            use_count: 0,
        },
        SnippetEntry {
            id: "snip-sig".into(),
            trigger: ";sig".into(),
            title: "Email Sign-Off".into(),
            template: "Best regards,\n{{cursor}}".into(),
            pack: SnippetPack::Work,
            enabled: true,
            case_sensitive: false,
            require_word_boundary: true,
            app_scope: Vec::new(),
            use_count: 0,
        },
        SnippetEntry {
            id: "snip-invoice".into(),
            trigger: ";inv".into(),
            title: "Client Invoice Note".into(),
            template: "Hi {{client_name}},\n\nAttached is invoice #{{invoice_no}} dated {{date:YYYY-MM-DD}}. {{cursor}}\n\nThank you!".into(),
            pack: SnippetPack::Support,
            enabled: true,
            case_sensitive: false,
            require_word_boundary: true,
            app_scope: Vec::new(),
            use_count: 0,
        },
        SnippetEntry {
            id: "snip-mdlink".into(),
            trigger: ";link".into(),
            title: "Markdown Link From Clipboard".into(),
            template: "[{{cursor}}]({{clipboard}})".into(),
            pack: SnippetPack::Dev,
            enabled: true,
            case_sensitive: false,
            require_word_boundary: true,
            app_scope: Vec::new(),
            use_count: 0,
        },
        SnippetEntry {
            id: "snip-rusttest".into(),
            trigger: ";rtest".into(),
            title: "Rust Unit Test Boilerplate".into(),
            template: "#[test]\nfn {{test_name}}() {\n    {{cursor}}\n}".into(),
            pack: SnippetPack::Dev,
            enabled: true,
            case_sensitive: false,
            require_word_boundary: true,
            app_scope: vec!["code.exe".into(), "windowsterminal.exe".into()],
            use_count: 0,
        },
        SnippetEntry {
            id: "snip-shrug".into(),
            trigger: ";shrug".into(),
            title: "Classic Shrug".into(),
            template: r"¯\_(ツ)_/¯".into(),
            pack: SnippetPack::Personal,
            enabled: true,
            case_sensitive: false,
            require_word_boundary: true,
            app_scope: Vec::new(),
            use_count: 0,
        },
    ]
}

// ============================================================================
// Injection Plan & Real Win32 SendInput / Clipboard-Preserve Dispatcher
// ============================================================================

/// How an evaluated snippet is injected into the focused window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InjectionStrategy {
    /// Direct `KEYEVENTF_UNICODE` `SendInput` (short single-line snippets `<= 30` chars).
    DirectUnicodeSendInput,
    /// Clipboard-preserve + `Ctrl+V` (long or multi-line snippets for zero dropped chars).
    ClipboardPreservePaste,
}

/// Concrete expansion action returned by [`SnippetEngine`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExpansionOutcome {
    NoMatch,
    /// Expansion automatically paused and ring buffer wiped because a password field is focused.
    PausedPasswordField,
    /// Snippet requires interactive Nightfall micro-prompt fill-in before injecting.
    NeedsFillIn {
        snippet_id: String,
        trigger: String,
        title: String,
        fields: Vec<FillInField>,
    },
    /// Snippet evaluated and ready (or already injected if `execute_win32 == true`).
    Expanded {
        snippet_id: String,
        trigger: String,
        backspaces: usize,
        evaluated: EvaluatedSnippet,
        strategy: InjectionStrategy,
    },
}

/// Chooses the optimal injection strategy (direct Unicode vs clipboard-preserve paste).
pub fn choose_injection_strategy(text: &str) -> InjectionStrategy {
    if text.chars().count() > CLIPBOARD_PASTE_CHAR_THRESHOLD || text.contains('\n') {
        InjectionStrategy::ClipboardPreservePaste
    } else {
        InjectionStrategy::DirectUnicodeSendInput
    }
}

/// Builds Win32 `SendInput` key events for `count` presses of a virtual key (e.g. `VK_BACK` / `VK_LEFT`).
pub fn build_repeated_vk_inputs(vk: VIRTUAL_KEY, count: usize) -> Vec<INPUT> {
    let mut out = Vec::with_capacity(count * 2);
    let scan = unsafe { MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC) } as u16;
    let ext = if matches!(vk, VK_LEFT) {
        KEYEVENTF_EXTENDEDKEY
    } else {
        KEYBD_EVENT_FLAGS(0)
    };
    for _ in 0..count {
        out.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: scan,
                    dwFlags: ext,
                    dwExtraInfo: GLINT_VAULT_INPUT_MARK,
                    ..Default::default()
                },
            },
        });
        out.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: scan,
                    dwFlags: ext | KEYEVENTF_KEYUP,
                    dwExtraInfo: GLINT_VAULT_INPUT_MARK,
                    ..Default::default()
                },
            },
        });
    }
    out
}

/// Executes live Win32 snippet replacement: backspaces trigger -> injects text -> repositions caret.
pub fn execute_snippet_injection(
    backspaces: usize,
    evaluated: &EvaluatedSnippet,
    strategy: InjectionStrategy,
) -> Result<(), String> {
    // 1. Erase typed trigger keyword
    if backspaces > 0 {
        let bs = build_repeated_vk_inputs(VK_BACK, backspaces);
        let sent = unsafe { SendInput(&bs, size_of::<INPUT>() as i32) } as usize;
        if sent != bs.len() {
            return Err(format!("backspace SendInput sent {sent}/{}", bs.len()));
        }
    }

    // 2. Inject expanded text via direct Unicode SendInput or clipboard-preserve Ctrl+V
    match strategy {
        InjectionStrategy::DirectUnicodeSendInput => {
            let _ = inject_unicode_text(&evaluated.text)?;
        }
        InjectionStrategy::ClipboardPreservePaste => {
            let previous = read_clipboard_unicode_text();
            write_clipboard_unicode_text(&evaluated.text)?;
            let paste_res = send_ctrl_v_paste();
            if let Some(prev) = previous {
                // Brief yield so target app consumes clipboard before restore
                std::thread::sleep(std::time::Duration::from_millis(25));
                let _ = write_clipboard_unicode_text(&prev);
            }
            paste_res?;
        }
    }

    // 3. Reposition caret back to {{cursor}} using exact VK_LEFT count
    if evaluated.caret_backtrack_left_arrows > 0 {
        let arrows = build_repeated_vk_inputs(VK_LEFT, evaluated.caret_backtrack_left_arrows);
        let sent = unsafe { SendInput(&arrows, size_of::<INPUT>() as i32) } as usize;
        if sent != arrows.len() {
            return Err(format!("cursor backtrack sent {sent}/{}", arrows.len()));
        }
    }

    // Keep encode_utf16_unicode_inputs reachable cleanly for direct inspection
    let _ = encode_utf16_unicode_inputs;
    Ok(())
}

// ============================================================================
// SnippetEngine Controller & JSON Persistence
// ============================================================================

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct SnippetDiskFile {
    schema_version: u32,
    snippets: Vec<SnippetEntry>,
    telemetry: SnippetTelemetry,
}

/// Stateful controller for Feature #19 Native Text Expansion & Dynamic Snippet Engine.
#[derive(Clone, Debug)]
pub struct SnippetEngine {
    pub enabled: bool,
    pub is_drawer_open: bool,
    pub active_pack_filter: Option<SnippetPack>,
    pub snippets: Vec<SnippetEntry>,
    pub telemetry: SnippetTelemetry,
    pub password_paused: bool,
    pub pending_fill_in: Option<PendingFillInPrompt>,
    ring: VolatileRingBuffer,
}

/// Active Nightfall fill-in prompt waiting for user input on placeholders like `{{client_name}}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingFillInPrompt {
    pub snippet_id: String,
    pub trigger: String,
    pub title: String,
    pub fields: Vec<FillInField>,
    pub erase_trigger_on_commit: bool,
}

impl Default for SnippetEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl SnippetEngine {
    pub fn new() -> Self {
        Self {
            enabled: true,
            is_drawer_open: false,
            active_pack_filter: None,
            snippets: default_starter_snippets(),
            telemetry: SnippetTelemetry::default(),
            password_paused: false,
            pending_fill_in: None,
            ring: VolatileRingBuffer::new(),
        }
    }

    pub fn snippets_path() -> PathBuf {
        shell::data_file(SNIPPETS_FILENAME)
    }

    pub fn load_or_default() -> Self {
        Self::load_from(&Self::snippets_path()).unwrap_or_else(|_| Self::new())
    }

    pub fn load_from(path: &Path) -> io::Result<Self> {
        let raw = fs::read_to_string(path)?;
        let disk: SnippetDiskFile = serde_json::from_str(&raw)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let mut engine = Self::new();
        engine.snippets = disk.snippets;
        engine.telemetry = disk.telemetry;
        Ok(engine)
    }

    pub fn save(&self) -> io::Result<()> {
        self.save_to(&Self::snippets_path())
    }

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        let disk = SnippetDiskFile {
            schema_version: 1,
            snippets: self.snippets.clone(),
            telemetry: self.telemetry.clone(),
        };
        let json = serde_json::to_string_pretty(&disk)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        write_atomic(path, json.as_bytes())
    }

    /// Clears the volatile 32-char ring buffer (must be called on mouse click or focus change!).
    pub fn on_focus_or_click_reset(&mut self) {
        self.ring.clear();
        self.password_paused = false;
    }

    pub fn on_backspace(&mut self) {
        self.ring.backspace();
    }

    pub fn ring_len(&self) -> usize {
        self.ring.len()
    }

    pub fn upsert_snippet(&mut self, entry: SnippetEntry) {
        if let Some(existing) = self.snippets.iter_mut().find(|s| s.id == entry.id) {
            *existing = entry;
        } else {
            self.snippets.push(entry);
        }
    }

    pub fn remove_snippet(&mut self, id: &str) -> bool {
        let before = self.snippets.len();
        self.snippets.retain(|s| s.id != id);
        self.snippets.len() != before
    }

    /// Processes one typed character through the volatile 32-char ring buffer, honoring
    /// password-field auto-pause (`UIA_IsPasswordPropertyId`) and per-app scope.
    pub fn on_typed_char(
        &mut self,
        ch: char,
        active_app: Option<&str>,
        is_password_field: bool,
        ctx: &EvalContext,
        execute_win32: bool,
    ) -> ExpansionOutcome {
        if !self.enabled {
            return ExpansionOutcome::NoMatch;
        }
        if is_password_field {
            self.ring.clear();
            self.password_paused = true;
            return ExpansionOutcome::PausedPasswordField;
        }
        self.password_paused = false;

        if ch.is_control() {
            if ch == '\x08' {
                self.ring.backspace();
            } else {
                self.ring.clear();
            }
            return ExpansionOutcome::NoMatch;
        }

        self.ring.push(ch);

        // Match longest matching enabled trigger first to avoid prefix shadowing
        let matched_idx = self
            .snippets
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                s.enabled
                    && s.applies_to_app(active_app)
                    && self.ring.matches_suffix(
                        &s.trigger,
                        s.case_sensitive,
                        s.require_word_boundary,
                    )
            })
            .max_by_key(|(_, s)| s.trigger.chars().count())
            .map(|(i, _)| i);

        let Some(idx) = matched_idx else {
            return ExpansionOutcome::NoMatch;
        };

        self.ring.clear();
        self.expand_by_index(idx, ctx, &BTreeMap::new(), true, execute_win32)
    }

    /// Directly expands a snippet by trigger string (e.g. from `SuiteAction::ExpandSnippet`).
    pub fn expand_trigger(
        &mut self,
        trigger: &str,
        ctx: &EvalContext,
        fill_ins: &BTreeMap<String, String>,
        execute_win32: bool,
    ) -> ExpansionOutcome {
        if !self.enabled {
            return ExpansionOutcome::NoMatch;
        }
        let needle = trigger.trim();
        let Some(idx) = self.snippets.iter().position(|s| {
            s.enabled
                && (if s.case_sensitive {
                    s.trigger == needle
                } else {
                    s.trigger.eq_ignore_ascii_case(needle)
                })
        }) else {
            return ExpansionOutcome::NoMatch;
        };
        self.expand_by_index(idx, ctx, fill_ins, false, execute_win32)
    }

    /// Completes an active interactive fill-in prompt after the user submits field values.
    pub fn commit_fill_in(
        &mut self,
        values: &BTreeMap<String, String>,
        ctx: &EvalContext,
        execute_win32: bool,
    ) -> ExpansionOutcome {
        let Some(pending) = self.pending_fill_in.take() else {
            return ExpansionOutcome::NoMatch;
        };
        let Some(idx) = self
            .snippets
            .iter()
            .position(|s| s.id == pending.snippet_id)
        else {
            return ExpansionOutcome::NoMatch;
        };
        self.expand_by_index(
            idx,
            ctx,
            values,
            pending.erase_trigger_on_commit,
            execute_win32,
        )
    }

    /// Searches snippets by trigger, title, template, or pack.
    pub fn search(&self, query: &str, pack: Option<&SnippetPack>) -> Vec<&SnippetEntry> {
        let q = query.trim().to_ascii_lowercase();
        self.snippets
            .iter()
            .filter(|s| {
                if let Some(p) = pack {
                    if &s.pack != p {
                        return false;
                    }
                }
                if q.is_empty() {
                    return true;
                }
                s.trigger.to_ascii_lowercase().contains(&q)
                    || s.title.to_ascii_lowercase().contains(&q)
                    || s.template.to_ascii_lowercase().contains(&q)
                    || s.pack.label().to_ascii_lowercase().contains(&q)
            })
            .collect()
    }

    fn expand_by_index(
        &mut self,
        idx: usize,
        ctx: &EvalContext,
        fill_ins: &BTreeMap<String, String>,
        erase_trigger: bool,
        execute_win32: bool,
    ) -> ExpansionOutcome {
        let snippet = self.snippets[idx].clone();
        match evaluate_template(&snippet.template, ctx, fill_ins, false) {
            TemplateEvalResult::NeedsFillIn { fields } => {
                self.pending_fill_in = Some(PendingFillInPrompt {
                    snippet_id: snippet.id.clone(),
                    trigger: snippet.trigger.clone(),
                    title: snippet.title.clone(),
                    fields: fields.clone(),
                    erase_trigger_on_commit: erase_trigger,
                });
                ExpansionOutcome::NeedsFillIn {
                    snippet_id: snippet.id,
                    trigger: snippet.trigger,
                    title: snippet.title,
                    fields,
                }
            }
            TemplateEvalResult::Ready(evaluated) => {
                let backspaces = if erase_trigger {
                    snippet.trigger.chars().count()
                } else {
                    0
                };
                let strategy = choose_injection_strategy(&evaluated.text);
                if execute_win32 {
                    let _ = execute_snippet_injection(backspaces, &evaluated, strategy);
                }
                self.snippets[idx].use_count = self.snippets[idx].use_count.saturating_add(1);
                self.telemetry.record_expansion(
                    snippet.trigger.chars().count(),
                    evaluated.chars_expanded,
                    &ctx.now,
                );
                ExpansionOutcome::Expanded {
                    snippet_id: snippet.id,
                    trigger: snippet.trigger,
                    backspaces,
                    evaluated,
                    strategy,
                }
            }
        }
    }
}

// ============================================================================
// Responsive Layouts: Snippet Studio Drawer & Caret Fill-In Micro-Prompt
// ============================================================================

#[derive(Clone, Debug, PartialEq)]
pub struct FillInPromptLayout {
    pub prompt_rect: Box2,
    pub field_rects: Vec<Box2>,
    pub commit_button: Box2,
}

/// Computes a clamped Nightfall micro-prompt right above the caret for `{{field}}` fill-ins.
pub fn compute_fill_in_layout(
    metrics: &ResponsiveMetrics,
    caret_dip: (f32, f32),
    field_count: usize,
) -> FillInPromptLayout {
    let rows = field_count.clamp(1, 6);
    let ideal_w = 320.0;
    let ideal_h = (64.0 + rows as f32 * 44.0).min(metrics.usable_overlay_h);
    let (w, h) = metrics.clamp_card(ideal_w, ideal_h);

    let min_x = metrics.safe_margin_x;
    let max_x = (metrics.viewport_w - metrics.safe_margin_x - w).max(min_x);
    let min_y = metrics.safe_margin_top;
    let max_y =
        (metrics.viewport_h - metrics.dock_height - metrics.safe_margin_bottom - h).max(min_y);

    // Pop cleanly above caret; drop below caret if near top edge
    let raw_x = (caret_dip.0 - w * 0.5).clamp(min_x, max_x);
    let raw_y = if caret_dip.1 - 12.0 - h >= min_y {
        caret_dip.1 - 12.0 - h
    } else {
        caret_dip.1 + 18.0
    }
    .clamp(min_y, max_y);

    let prompt_rect = b(raw_x.round(), raw_y.round(), w, h);
    let pad = 12.0;
    let inner_w = (w - 2.0 * pad).max(40.0);
    let header_h = 24.0;
    let btn_h = 28.0;
    let commit_button = b(
        prompt_rect.x + w - pad - 96.0_f32.min(inner_w),
        prompt_rect.y + h - pad - btn_h,
        96.0_f32.min(inner_w),
        btn_h,
    );

    let avail_fields_h = (commit_button.y - 8.0 - (prompt_rect.y + pad + header_h)).max(24.0);
    let row_h = (avail_fields_h / rows as f32).clamp(16.0, 38.0);
    let mut field_rects = Vec::with_capacity(rows);
    for i in 0..rows {
        field_rects.push(b(
            prompt_rect.x + pad,
            prompt_rect.y + pad + header_h + i as f32 * row_h,
            inner_w,
            (row_h - 6.0).max(12.0),
        ));
    }

    FillInPromptLayout {
        prompt_rect,
        field_rects,
        commit_button,
    }
}

/// Computes the centered Snippet Studio drawer layout via `ResponsiveMetrics`.
pub fn compute_snippet_studio_layout(metrics: &ResponsiveMetrics) -> Box2 {
    metrics.centered_overlay(metrics.studio_panel_w, metrics.studio_panel_h)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_ctx() -> EvalContext {
        EvalContext {
            now: LocalDateTime {
                year: 2026,
                month: 12,
                day: 18,
                hour: 9,
                minute: 5,
                second: 42,
            },
            clipboard: "https://getglint.app".into(),
        }
    }

    #[test]
    fn dynamic_template_evaluates_date_time_clipboard_cursor_and_fill_ins() {
        let ctx = sample_ctx();

        // 1. {{date:YYYY-MM-DD}}, {{time:HH:MM}}, {{clipboard}}, {{cursor}}
        let tpl = "Logged {{date:YYYY-MM-DD}} at {{time:HH:MM}} — [{{cursor}}]({{clipboard}})";
        match evaluate_template(tpl, &ctx, &BTreeMap::new(), false) {
            TemplateEvalResult::Ready(eval) => {
                assert_eq!(
                    eval.text,
                    "Logged 2026-12-18 at 09:05 — [](https://getglint.app)"
                );
                // After {{cursor}} sits `](https://getglint.app)` -> 23 chars
                assert_eq!(
                    eval.caret_backtrack_left_arrows,
                    "](https://getglint.app)".chars().count()
                );
            }
            other => panic!("expected Ready, got {other:?}"),
        }

        // 2. Interactive fill-in placeholder extraction
        let inv_tpl =
            "Hello {{client_name}}, invoice #{{invoice_no}} due {{date:MMMM DD, YYYY}}.{{cursor}}";
        let fields = extract_fill_in_placeholders(inv_tpl);
        assert_eq!(fields.len(), 2);
        assert_eq!(fields[0].key, "client_name");
        assert_eq!(fields[0].label, "Client Name");
        assert_eq!(fields[1].key, "invoice_no");
        assert_eq!(fields[1].label, "Invoice No");

        // Missing values request fill-in modal
        assert!(matches!(
            evaluate_template(inv_tpl, &ctx, &BTreeMap::new(), false),
            TemplateEvalResult::NeedsFillIn { ref fields } if fields.len() == 2
        ));

        // Supplied values evaluate cleanly
        let mut vals = BTreeMap::new();
        vals.insert("client_name".into(), "Ada Lovelace".into());
        vals.insert("invoice_no".into(), "INV-2048".into());
        match evaluate_template(inv_tpl, &ctx, &vals, false) {
            TemplateEvalResult::Ready(eval) => {
                assert_eq!(
                    eval.text,
                    "Hello Ada Lovelace, invoice #INV-2048 due December 18, 2026."
                );
                assert_eq!(eval.caret_backtrack_left_arrows, 0);
            }
            other => panic!("expected Ready, got {other:?}"),
        }
    }

    #[test]
    fn volatile_ring_buffer_expands_triggers_and_auto_pauses_in_password_fields() {
        let mut engine = SnippetEngine::new();
        let ctx = sample_ctx();

        // Typing `;date` expands cleanly
        let mut outcome = ExpansionOutcome::NoMatch;
        for ch in ";date".chars() {
            outcome = engine.on_typed_char(ch, Some("notepad.exe"), false, &ctx, false);
        }
        match outcome {
            ExpansionOutcome::Expanded {
                trigger,
                backspaces,
                evaluated,
                strategy,
                ..
            } => {
                assert_eq!(trigger, ";date");
                assert_eq!(backspaces, 5);
                assert_eq!(evaluated.text, "2026-12-18");
                assert_eq!(strategy, InjectionStrategy::DirectUnicodeSendInput);
            }
            other => panic!("expected Expanded, got {other:?}"),
        }
        assert_eq!(engine.ring_len(), 0);
        assert_eq!(engine.telemetry.total_expansions, 1);
        assert_eq!(engine.telemetry.total_chars_saved, 5); // 10 - 5

        // Typing inside a password field immediately wipes buffer and pauses expansion!
        let _ = engine.on_typed_char(';', Some("chrome.exe"), false, &ctx, false);
        assert_eq!(engine.ring_len(), 1);
        let pwd_out = engine.on_typed_char('d', Some("chrome.exe"), true, &ctx, false);
        assert_eq!(pwd_out, ExpansionOutcome::PausedPasswordField);
        assert!(engine.password_paused);
        assert_eq!(engine.ring_len(), 0);

        // App-scoped snippet `;rtest` only fires in code.exe / windowsterminal.exe
        for ch in ";rtest".chars() {
            let res = engine.on_typed_char(ch, Some("notepad.exe"), false, &ctx, false);
            assert_eq!(res, ExpansionOutcome::NoMatch);
        }
        engine.on_focus_or_click_reset();
        let mut dev_out = ExpansionOutcome::NoMatch;
        for ch in ";rtest".chars() {
            dev_out = engine.on_typed_char(ch, Some("Code.exe"), false, &ctx, false);
        }
        assert!(matches!(
            dev_out,
            ExpansionOutcome::NeedsFillIn { ref trigger, .. } if trigger == ";rtest"
        ));

        // Commit fill-in prompt -> multi-line chooses ClipboardPreservePaste + exact {{cursor}} backtrack
        let mut vals = BTreeMap::new();
        vals.insert("test_name".into(), "parses_ok".into());
        match engine.commit_fill_in(&vals, &ctx, false) {
            ExpansionOutcome::Expanded {
                evaluated,
                strategy,
                backspaces,
                ..
            } => {
                assert_eq!(backspaces, 6);
                assert_eq!(strategy, InjectionStrategy::ClipboardPreservePaste);
                assert_eq!(evaluated.text, "#[test]\nfn parses_ok() {\n    \n}");
                assert_eq!(evaluated.caret_backtrack_left_arrows, 2); // "\n}"
            }
            other => panic!("expected Expanded after fill-in commit, got {other:?}"),
        }
    }

    #[test]
    fn snippet_json_persistence_and_telemetry_round_trip() {
        let mut engine = SnippetEngine::new();
        let ctx = sample_ctx();
        let _ = engine.expand_trigger(";date", &ctx, &BTreeMap::new(), false);
        assert!(engine.telemetry.format_monthly_saved().contains("saved"));

        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let path = std::env::temp_dir().join(format!(
            "glint-snippets-{}-{:016x}.json",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));
        engine.save_to(&path).unwrap();
        let loaded = SnippetEngine::load_from(&path).unwrap();
        assert_eq!(loaded.snippets.len(), engine.snippets.len());
        assert_eq!(loaded.telemetry, engine.telemetry);
        let _ = fs::remove_file(&path);
    }
}
