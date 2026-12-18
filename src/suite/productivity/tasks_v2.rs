//! Feature #27: Today Tasks 2.0 — Subtasks, Natural-Language Due Times, Scratchpad & Markdown Sync.
//!
//! Production-grade native Rust implementation:
//! - Pure-Rust **Natural-Language Task Parser**: parses inputs like
//!   `"Ship v0.14 release tomorrow 5pm #glint !high"` into clean title `"Ship v0.14 release"`,
//!   resolved due Unix timestamp, deduplicated `#tags`, `TaskPriority`, and live inline UI chips
//!   (supports `today`, `tonight`, `tomorrow`, weekdays, `YYYY-MM-DD`, `in 30m`, `in 2h`,
//!   `in 1h30m`, `5pm`, `5:30pm`, `17:30`, `#tag`, `!high`/`!med`/`!low`).
//! - Expandable subtasks with completion arc ratio (`completed / total`), deterministic drag-reorder
//!   indices, and due-time reminder trigger emitting `LiveActivityFrame` pill alerts.
//! - **Markdown Scratchpad & Conflict-Safe 2-Way Obsidian / Cloud Brain Vault Sync**: parses and
//!   writes standard `- [ ]` / `- [x]` Markdown task checklists (including indented subtasks) while
//!   preserving every surrounding YAML frontmatter block, heading, code block, and prose paragraph.

use crate::{
    paint::{b, Box2},
    shell,
    suite::{
        bus::LiveActivityFrame,
        productivity::calendar_sync::{
            days_from_civil, rect_inside, rects_disjoint, weekday_from_days, CivilDateTime,
        },
    },
    theme_studio::{ResponsiveMetrics, ViewportClass},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fmt, fs,
    path::{Path, PathBuf},
};

const TASKS_STORE_FILENAME: &str = "today-tasks-v2.json";
pub const DEFAULT_TASK_REMINDER_LEAD_SECS: i64 = 300; // 5 minutes

// ============================================================================
// Errors & Core Types
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TasksError {
    EmptyTitle,
    TaskNotFound(String),
    Io(String),
}

impl fmt::Display for TasksError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyTitle => write!(f, "task title must not be empty"),
            Self::TaskNotFound(id) => write!(f, "task `{id}` not found"),
            Self::Io(e) => write!(f, "tasks I/O error: {e}"),
        }
    }
}

impl std::error::Error for TasksError {}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskPriority {
    Low,
    #[default]
    Normal,
    Medium,
    High,
}

impl TaskPriority {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Normal => "Normal",
            Self::Medium => "Medium",
            Self::High => "High",
        }
    }

    pub const fn token(self) -> Option<&'static str> {
        match self {
            Self::Low => Some("!low"),
            Self::Normal => None,
            Self::Medium => Some("!med"),
            Self::High => Some("!high"),
        }
    }

    pub const fn accent_argb(self) -> u32 {
        match self {
            Self::High => 0xffff_6b7a,   // Coral danger/urgent
            Self::Medium => 0xffff_ba8e, // Warm amber
            Self::Normal => 0xffa7_ccff, // Glacier blue
            Self::Low => 0xff9e_a8b9,    // Muted slate
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubTask {
    pub id: String,
    pub title: String,
    pub completed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskItem {
    pub id: String,
    pub title: String,
    pub completed: bool,
    pub priority: TaskPriority,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_epoch_s: Option<i64>,
    #[serde(default)]
    pub expanded: bool,
    #[serde(default)]
    pub subtasks: Vec<SubTask>,
    pub order_index: usize,
    pub created_epoch_s: i64,
    pub updated_epoch_s: i64,
    #[serde(default)]
    pub reminded: bool,
}

impl TaskItem {
    /// Returns `(completed_subtasks, total_subtasks)`.
    pub fn subtask_counts(&self) -> (usize, usize) {
        let done = self.subtasks.iter().filter(|s| s.completed).count();
        (done, self.subtasks.len())
    }

    /// Radial completion arc ratio in `0.0..=1.0` (`completed / total` when subtasks exist).
    pub fn completion_arc_ratio(&self) -> f32 {
        if self.subtasks.is_empty() {
            if self.completed {
                1.0
            } else {
                0.0
            }
        } else {
            let (done, total) = self.subtask_counts();
            (done as f32 / total as f32).clamp(0.0, 1.0)
        }
    }

    pub fn add_subtask(&mut self, id: impl Into<String>, title: impl Into<String>, now_s: i64) {
        let clean = title.into().trim().to_owned();
        if clean.is_empty() {
            return;
        }
        self.subtasks.push(SubTask {
            id: id.into(),
            title: clean,
            completed: false,
        });
        self.updated_epoch_s = now_s;
    }

    pub fn toggle_subtask(&mut self, subtask_id: &str, now_s: i64) -> bool {
        let Some(sub) = self.subtasks.iter_mut().find(|s| s.id == subtask_id) else {
            return false;
        };
        sub.completed = !sub.completed;
        self.updated_epoch_s = now_s;
        true
    }

    pub fn reorder_subtask(&mut self, from: usize, to: usize, now_s: i64) -> bool {
        if from >= self.subtasks.len() || to >= self.subtasks.len() {
            return false;
        }
        if from == to {
            return true;
        }
        let item = self.subtasks.remove(from);
        self.subtasks.insert(to, item);
        self.updated_epoch_s = now_s;
        true
    }
}

// ============================================================================
// Pure-Rust Natural-Language Task Parser
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChipKind {
    Due,
    Tag,
    Priority,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedChip {
    pub kind: ChipKind,
    pub label: String,
    pub accent_argb: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedTaskInput {
    pub title: String,
    pub due_epoch_s: Option<i64>,
    pub tags: Vec<String>,
    pub priority: TaskPriority,
    pub chips: Vec<ParsedChip>,
}

/// Parses natural-language task strings such as:
/// `"Ship v0.14 release tomorrow 5pm #glint !high"` ->
/// `title: "Ship v0.14 release"`, `due_epoch_s: Some(...)`, `tags: ["glint"]`, `priority: High`.
pub fn parse_natural_task(input: &str, reference_epoch_s: i64) -> ParsedTaskInput {
    let raw_tokens: Vec<&str> = input.split_whitespace().collect();
    let mut consumed = vec![false; raw_tokens.len()];

    let mut tags: Vec<String> = Vec::new();
    let mut seen_tags: HashSet<String> = HashSet::new();
    let mut priority = TaskPriority::Normal;
    let mut rel_offset_secs: Option<i64> = None;
    let mut explicit_day: Option<(i32, u8, u8)> = None;
    let mut explicit_day_label: Option<String> = None;
    let mut explicit_time: Option<(u8, u8)> = None;
    let mut tonight_hint = false;

    let ref_dt = CivilDateTime::from_epoch_seconds(reference_epoch_s);
    let ref_days = days_from_civil(ref_dt.year, ref_dt.month, ref_dt.day);

    let mut i = 0usize;
    while i < raw_tokens.len() {
        let tok = raw_tokens[i];
        let trimmed = tok.trim_matches(|c: char| matches!(c, ',' | ';'));
        let lower = trimmed.to_ascii_lowercase();

        // 1. Priority markers (`!high`, `!med`, `!low`, `!p1`, `!p2`, `!p3`)
        if let Some(p) = parse_priority_token(&lower) {
            priority = p;
            consumed[i] = true;
            i += 1;
            continue;
        }

        // 2. `#tag`
        if let Some(tag_raw) = trimmed.strip_prefix('#') {
            let clean_tag: String = tag_raw
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect::<String>()
                .to_ascii_lowercase();
            if !clean_tag.is_empty() {
                if seen_tags.insert(clean_tag.clone()) {
                    tags.push(clean_tag);
                }
                consumed[i] = true;
                i += 1;
                continue;
            }
        }

        // 3. Relative durations: `in 30m`, `in 2h`, `in 1h30m`, `in 3d`, `in 30 min`
        if lower == "in" && i + 1 < raw_tokens.len() {
            let next_clean = raw_tokens[i + 1]
                .trim_matches(|c: char| matches!(c, ',' | ';'))
                .to_ascii_lowercase();
            if let Some(secs) = parse_relative_duration(&next_clean) {
                rel_offset_secs = Some(secs);
                consumed[i] = true;
                consumed[i + 1] = true;
                i += 2;
                continue;
            }
            // Two-token duration: `in 30 mins` / `in 2 hours`
            if i + 2 < raw_tokens.len() {
                if let Ok(n) = next_clean.parse::<i64>() {
                    let unit = raw_tokens[i + 2]
                        .trim_matches(|c: char| matches!(c, ',' | ';'))
                        .to_ascii_lowercase();
                    if let Some(mult) = unit_multiplier_secs(&unit) {
                        rel_offset_secs = Some(n.saturating_mul(mult));
                        consumed[i] = true;
                        consumed[i + 1] = true;
                        consumed[i + 2] = true;
                        i += 3;
                        continue;
                    }
                }
            }
        }

        // 4. Day keywords (`today`, `tonight`, `tomorrow`, `tmr`, weekday, ISO `YYYY-MM-DD`)
        if lower == "today" {
            explicit_day = Some((ref_dt.year, ref_dt.month, ref_dt.day));
            explicit_day_label = Some("Today".into());
            consumed[i] = true;
            consume_preceding_preposition(&raw_tokens, &mut consumed, i);
            i += 1;
            continue;
        }
        if lower == "tonight" {
            explicit_day = Some((ref_dt.year, ref_dt.month, ref_dt.day));
            explicit_day_label = Some("Tonight".into());
            tonight_hint = true;
            consumed[i] = true;
            consume_preceding_preposition(&raw_tokens, &mut consumed, i);
            i += 1;
            continue;
        }
        if lower == "tomorrow" || lower == "tmr" || lower == "tmrw" {
            let (y, m, d) =
                crate::suite::productivity::calendar_sync::civil_from_days(ref_days + 1);
            explicit_day = Some((y, m, d));
            explicit_day_label = Some("Tomorrow".into());
            consumed[i] = true;
            consume_preceding_preposition(&raw_tokens, &mut consumed, i);
            i += 1;
            continue;
        }
        if let Some((wd, wd_label)) = parse_weekday_token(&lower) {
            let cur_wd = weekday_from_days(ref_days);
            let mut diff = (i64::from(wd) - i64::from(cur_wd)).rem_euclid(7);
            if diff == 0 {
                diff = 7;
            }
            let (y, m, d) =
                crate::suite::productivity::calendar_sync::civil_from_days(ref_days + diff);
            explicit_day = Some((y, m, d));
            explicit_day_label = Some(wd_label.into());
            consumed[i] = true;
            consume_preceding_preposition(&raw_tokens, &mut consumed, i);
            i += 1;
            continue;
        }
        if let Some((y, m, d)) = parse_iso_date(&lower) {
            explicit_day = Some((y, m, d));
            explicit_day_label = Some(format!("{y:04}-{m:02}-{d:02}"));
            consumed[i] = true;
            consume_preceding_preposition(&raw_tokens, &mut consumed, i);
            i += 1;
            continue;
        }

        // 5. Clock times (`5pm`, `5:30pm`, `17:30`, `9am`)
        if let Some((h, m)) = parse_clock_time(&lower) {
            explicit_time = Some((h, m));
            consumed[i] = true;
            consume_preceding_preposition(&raw_tokens, &mut consumed, i);
            i += 1;
            continue;
        }

        i += 1;
    }

    // Resolve final due timestamp.
    let (due_epoch_s, due_chip_label) = if let Some(offset) = rel_offset_secs {
        let due = reference_epoch_s.saturating_add(offset);
        let dt = CivilDateTime::from_epoch_seconds(due);
        (
            Some(due),
            Some(format!("Due {:02}:{:02}", dt.hour, dt.minute)),
        )
    } else if let Some((y, m, d)) = explicit_day {
        let (hh, mm) = explicit_time.unwrap_or(if tonight_hint {
            (20, 0)
        } else if explicit_day_label.as_deref() == Some("Today") {
            (18, 0)
        } else {
            (9, 0)
        });
        let due = CivilDateTime::new(y, m, d, hh, mm, 0).to_epoch_seconds();
        let day_lbl = explicit_day_label.unwrap_or_else(|| format!("{y:04}-{m:02}-{d:02}"));
        (due, Some(format!("{day_lbl} {hh:02}:{mm:02}")))
    } else if let Some((hh, mm)) = explicit_time {
        let today_ts =
            CivilDateTime::new(ref_dt.year, ref_dt.month, ref_dt.day, hh, mm, 0).to_epoch_seconds();
        let (due, day_lbl) = match today_ts {
            Some(ts) if ts > reference_epoch_s => (Some(ts), "Today"),
            Some(_) => {
                let (ny, nm, nd) =
                    crate::suite::productivity::calendar_sync::civil_from_days(ref_days + 1);
                (
                    CivilDateTime::new(ny, nm, nd, hh, mm, 0).to_epoch_seconds(),
                    "Tomorrow",
                )
            }
            None => (None, "Today"),
        };
        (due, due.map(|_| format!("{day_lbl} {hh:02}:{mm:02}")))
    } else {
        (None, None)
    };

    let title = raw_tokens
        .iter()
        .enumerate()
        .filter_map(|(idx, &tok)| (!consumed[idx]).then_some(tok))
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_owned();

    let mut chips = Vec::new();
    if let Some(lbl) = due_chip_label {
        chips.push(ParsedChip {
            kind: ChipKind::Due,
            label: lbl,
            accent_argb: 0xff7c_c6ff,
        });
    }
    for t in &tags {
        chips.push(ParsedChip {
            kind: ChipKind::Tag,
            label: format!("#{t}"),
            accent_argb: 0xff6e_e7b7,
        });
    }
    if priority != TaskPriority::Normal {
        chips.push(ParsedChip {
            kind: ChipKind::Priority,
            label: priority.label().to_owned(),
            accent_argb: priority.accent_argb(),
        });
    }

    ParsedTaskInput {
        title,
        due_epoch_s,
        tags,
        priority,
        chips,
    }
}

fn consume_preceding_preposition(tokens: &[&str], consumed: &mut [bool], idx: usize) {
    if idx > 0 && !consumed[idx - 1] {
        let prev = tokens[idx - 1].to_ascii_lowercase();
        if matches!(prev.as_str(), "at" | "by" | "on" | "due") {
            consumed[idx - 1] = true;
        }
    }
}

fn parse_priority_token(lower: &str) -> Option<TaskPriority> {
    match lower {
        "!high" | "!h" | "!p1" | "!urgent" => Some(TaskPriority::High),
        "!med" | "!medium" | "!m" | "!p2" => Some(TaskPriority::Medium),
        "!low" | "!l" | "!p3" => Some(TaskPriority::Low),
        _ => None,
    }
}

fn unit_multiplier_secs(unit: &str) -> Option<i64> {
    match unit {
        "s" | "sec" | "secs" | "second" | "seconds" => Some(1),
        "m" | "min" | "mins" | "minute" | "minutes" => Some(60),
        "h" | "hr" | "hrs" | "hour" | "hours" => Some(3600),
        "d" | "day" | "days" => Some(86_400),
        _ => None,
    }
}

/// Parses compact relative durations such as `30m`, `2h`, `1h30m`, `45min`, `3d`.
fn parse_relative_duration(s: &str) -> Option<i64> {
    if s.is_empty() {
        return None;
    }
    let mut total = 0i64;
    let mut num = 0i64;
    let mut has_num = false;
    let mut matched_any = false;
    let bytes = s.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            num = num
                .saturating_mul(10)
                .saturating_add(i64::from(bytes[i] - b'0'));
            has_num = true;
            i += 1;
            continue;
        }
        if !has_num {
            return None;
        }
        let unit_start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
            i += 1;
        }
        let unit = &s[unit_start..i];
        let mult = unit_multiplier_secs(unit)?;
        total = total.saturating_add(num.saturating_mul(mult));
        num = 0;
        has_num = false;
        matched_any = true;
    }
    if matched_any && !has_num && total > 0 {
        Some(total)
    } else {
        None
    }
}

fn parse_weekday_token(lower: &str) -> Option<(u8, &'static str)> {
    match lower {
        "sun" | "sunday" => Some((0, "Sun")),
        "mon" | "monday" => Some((1, "Mon")),
        "tue" | "tues" | "tuesday" => Some((2, "Tue")),
        "wed" | "wednesday" => Some((3, "Wed")),
        "thu" | "thur" | "thurs" | "thursday" => Some((4, "Thu")),
        "fri" | "friday" => Some((5, "Fri")),
        "sat" | "saturday" => Some((6, "Sat")),
        _ => None,
    }
}

fn parse_iso_date(s: &str) -> Option<(i32, u8, u8)> {
    if s.len() != 10 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let y: i32 = s.get(0..4)?.parse().ok()?;
    let m: u8 = s.get(5..7)?.parse().ok()?;
    let d: u8 = s.get(8..10)?.parse().ok()?;
    if CivilDateTime::new(y, m, d, 0, 0, 0).is_valid() {
        Some((y, m, d))
    } else {
        None
    }
}

/// Parses 12-hour (`5pm`, `5:30pm`, `12am`) or 24-hour (`17:30`, `09:05`) clock times.
fn parse_clock_time(lower: &str) -> Option<(u8, u8)> {
    if let Some(body) = lower
        .strip_suffix("am")
        .or_else(|| lower.strip_suffix("pm"))
    {
        let is_pm = lower.ends_with("pm");
        if body.is_empty() {
            return None;
        }
        let (h_raw, min) = if let Some((hs, ms)) = body.split_once(':') {
            (hs.parse::<u8>().ok()?, ms.parse::<u8>().ok()?)
        } else {
            (body.parse::<u8>().ok()?, 0u8)
        };
        if !(1..=12).contains(&h_raw) || min > 59 {
            return None;
        }
        let hour = match (h_raw, is_pm) {
            (12, false) => 0,
            (12, true) => 12,
            (h, true) => h + 12,
            (h, false) => h,
        };
        return Some((hour, min));
    }
    // 24-hour HH:MM
    if let Some((hs, ms)) = lower.split_once(':') {
        if hs.len() <= 2 && ms.len() == 2 {
            let hour = hs.parse::<u8>().ok()?;
            let min = ms.parse::<u8>().ok()?;
            if hour <= 23 && min <= 59 {
                return Some((hour, min));
            }
        }
    }
    None
}

// ============================================================================
// Markdown Scratchpad & Conflict-Safe 2-Way Obsidian / Vault Sync
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedMarkdownTask {
    pub line_index: usize,
    pub indent: String,
    pub bullet: char,
    pub completed: bool,
    pub title: String,
    pub tags: Vec<String>,
    pub priority: TaskPriority,
    pub due_epoch_s: Option<i64>,
    pub is_subtask: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncConflictPolicy {
    /// If either side checked off a task, keep it completed; otherwise prefer newer local edits.
    #[default]
    Completed,
    Local,
    Disk,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkdownSyncReport {
    pub imported_from_disk: usize,
    pub updated_from_disk: usize,
    pub updated_on_disk: usize,
    pub appended_to_disk: usize,
    pub preserved_non_task_lines: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkdownScratchpad {
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_vault_path: Option<PathBuf>,
    pub last_synced_epoch_s: i64,
    pub conflict_policy: SyncConflictPolicy,
}

/// Parses all standard Markdown checkboxes (`- [ ]` / `- [x]` / `* [X]`) outside fenced code blocks.
pub fn parse_markdown_tasks(md: &str) -> Vec<ParsedMarkdownTask> {
    let mut out = Vec::new();
    let mut in_fence = false;
    let mut in_frontmatter = false;

    for (idx, line) in md.lines().enumerate() {
        let trimmed = line.trim();
        if idx == 0 && trimmed == "---" {
            in_frontmatter = true;
            continue;
        }
        if in_frontmatter {
            if trimmed == "---" {
                in_frontmatter = false;
            }
            continue;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if let Some(parsed) = parse_single_md_task_line(idx, line) {
            out.push(parsed);
        }
    }
    out
}

fn parse_single_md_task_line(line_index: usize, line: &str) -> Option<ParsedMarkdownTask> {
    let indent_len = line
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    let indent = line[..indent_len].to_owned();
    let rest = &line[indent_len..];
    let first = rest.chars().next()?;
    if first != '-' && first != '*' {
        return None;
    }
    let after_bullet = rest[1..].strip_prefix(' ')?;
    let (completed, body) = if let Some(b) = after_bullet.strip_prefix("[ ] ") {
        (false, b)
    } else if let Some(b) = after_bullet
        .strip_prefix("[x] ")
        .or_else(|| after_bullet.strip_prefix("[X] "))
    {
        (true, b)
    } else if after_bullet == "[ ]" {
        (false, "")
    } else if after_bullet == "[x]" || after_bullet == "[X]" {
        (true, "")
    } else {
        return None;
    };

    let (clean_title, tags, priority, due_epoch_s) = parse_md_task_metadata(body);
    if clean_title.is_empty() {
        return None;
    }
    let is_subtask = indent.contains('\t') || indent.len() >= 2;
    Some(ParsedMarkdownTask {
        line_index,
        indent,
        bullet: first,
        completed,
        title: clean_title,
        tags,
        priority,
        due_epoch_s,
        is_subtask,
    })
}

fn parse_md_task_metadata(body: &str) -> (String, Vec<String>, TaskPriority, Option<i64>) {
    // Strip optional `@due(YYYY-MM-DD HH:MM)` before parsing tags and priority.
    let mut working = body.to_owned();
    let mut due_epoch_s = None;
    if let Some(start) = working.find("@due(") {
        if let Some(rel_end) = working[start + 5..].find(')') {
            let end = start + 5 + rel_end;
            let inner = working[start + 5..end].trim();
            due_epoch_s = parse_due_annotation(inner);
            working.replace_range(start..=end, "");
        }
    }

    let mut title_parts = Vec::new();
    let mut tags = Vec::new();
    let mut seen_tags = HashSet::new();
    let mut priority = TaskPriority::Normal;

    for tok in working.split_whitespace() {
        let lower = tok.to_ascii_lowercase();
        if let Some(p) = parse_priority_token(&lower) {
            priority = p;
        } else if let Some(tag) = tok.strip_prefix('#') {
            let clean: String = tag
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect::<String>()
                .to_ascii_lowercase();
            if !clean.is_empty() {
                if seen_tags.insert(clean.clone()) {
                    tags.push(clean);
                }
            } else {
                title_parts.push(tok);
            }
        } else {
            title_parts.push(tok);
        }
    }

    (title_parts.join(" "), tags, priority, due_epoch_s)
}

fn parse_due_annotation(s: &str) -> Option<i64> {
    let mut parts = s.split_whitespace();
    let date_s = parts.next()?;
    let (y, m, d) = parse_iso_date(date_s)?;
    let (hh, mm) = parts.next().and_then(parse_clock_time).unwrap_or((9, 0));
    CivilDateTime::new(y, m, d, hh, mm, 0).to_epoch_seconds()
}

fn format_md_task_line(indent: &str, bullet: char, task: &TaskItem) -> String {
    let mark = if task.completed { 'x' } else { ' ' };
    let mut line = format!("{indent}{bullet} [{mark}] {}", task.title);
    for tag in &task.tags {
        line.push_str(&format!(" #{tag}"));
    }
    if let Some(tok) = task.priority.token() {
        line.push(' ');
        line.push_str(tok);
    }
    if let Some(due) = task.due_epoch_s {
        let dt = CivilDateTime::from_epoch_seconds(due);
        line.push_str(&format!(
            " @due({:04}-{:02}-{:02} {:02}:{:02})",
            dt.year, dt.month, dt.day, dt.hour, dt.minute
        ));
    }
    line
}

fn format_md_subtask_line(indent: &str, bullet: char, sub: &SubTask) -> String {
    let mark = if sub.completed { 'x' } else { ' ' };
    format!("{indent}{bullet} [{mark}] {}", sub.title)
}

fn norm_key(title: &str) -> String {
    title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

/// Performs a conflict-safe 2-way merge between a Markdown document (e.g. Obsidian / Cloud Brain
/// daily note) and Glint's in-memory `TaskItem` list.
///
/// Guarantees:
/// - Every surrounding YAML frontmatter line, `# Heading`, prose paragraph, blank line, and
///   fenced code block is preserved verbatim!
/// - Existing task & subtask checkboxes are updated cleanly in place.
/// - New disk tasks are imported into `local_tasks`.
/// - New local tasks are appended neatly into the existing task section (or `## Tasks`).
pub fn sync_two_way_markdown(
    disk_md: &str,
    local_tasks: &mut Vec<TaskItem>,
    last_synced_epoch_s: i64,
    now_epoch_s: i64,
    policy: SyncConflictPolicy,
    next_id_seq: &mut u64,
) -> (String, MarkdownSyncReport) {
    let mut report = MarkdownSyncReport::default();
    let mut lines: Vec<String> = disk_md.lines().map(ToOwned::to_owned).collect();
    let had_trailing_newline = disk_md.ends_with('\n') || disk_md.is_empty();
    let parsed = parse_markdown_tasks(disk_md);

    // Map normalized top-level task title -> index in `local_tasks`.
    let mut local_by_key: HashMap<String, usize> = HashMap::new();
    for (idx, t) in local_tasks.iter().enumerate() {
        local_by_key.entry(norm_key(&t.title)).or_insert(idx);
    }

    let mut seen_local_indices: HashSet<usize> = HashSet::new();
    let mut current_parent_local_idx: Option<usize> = None;
    let mut last_task_line_idx: Option<usize> = None;

    // Group parsed tasks so we can update lines in place safely.
    for item in &parsed {
        last_task_line_idx = Some(item.line_index);
        if item.is_subtask {
            if let Some(parent_idx) = current_parent_local_idx {
                let parent = &mut local_tasks[parent_idx];
                let skey = norm_key(&item.title);
                if let Some(existing_sub) = parent
                    .subtasks
                    .iter_mut()
                    .find(|s| norm_key(&s.title) == skey)
                {
                    let resolved = resolve_checkbox_conflict(
                        existing_sub.completed,
                        item.completed,
                        parent.updated_epoch_s > last_synced_epoch_s,
                        policy,
                    );
                    if resolved != existing_sub.completed {
                        existing_sub.completed = resolved;
                        parent.updated_epoch_s = now_epoch_s;
                        report.updated_from_disk += 1;
                    }
                    if resolved != item.completed {
                        lines[item.line_index] =
                            format_md_subtask_line(&item.indent, item.bullet, existing_sub);
                        report.updated_on_disk += 1;
                    }
                } else {
                    *next_id_seq += 1;
                    parent.subtasks.push(SubTask {
                        id: format!("sub-md-{}", *next_id_seq),
                        title: item.title.clone(),
                        completed: item.completed,
                    });
                    parent.updated_epoch_s = now_epoch_s;
                    report.imported_from_disk += 1;
                }
            }
            continue;
        }

        let key = norm_key(&item.title);
        if let Some(&lidx) = local_by_key.get(&key) {
            seen_local_indices.insert(lidx);
            current_parent_local_idx = Some(lidx);
            let local = &mut local_tasks[lidx];
            let local_modified = local.updated_epoch_s > last_synced_epoch_s;
            let resolved =
                resolve_checkbox_conflict(local.completed, item.completed, local_modified, policy);
            if resolved != local.completed {
                local.completed = resolved;
                local.updated_epoch_s = now_epoch_s;
                report.updated_from_disk += 1;
            }
            if local.due_epoch_s.is_none() && item.due_epoch_s.is_some() {
                local.due_epoch_s = item.due_epoch_s;
            }
            if local.priority == TaskPriority::Normal && item.priority != TaskPriority::Normal {
                local.priority = item.priority;
            }
            for t in &item.tags {
                if !local.tags.contains(t) {
                    local.tags.push(t.clone());
                }
            }
            let updated_line = format_md_task_line(&item.indent, item.bullet, local);
            if lines[item.line_index] != updated_line
                && (resolved != item.completed || local_modified)
            {
                lines[item.line_index] = updated_line;
                report.updated_on_disk += 1;
            }
        } else {
            // New task created externally on disk -> import into local list!
            *next_id_seq += 1;
            let new_idx = local_tasks.len();
            local_tasks.push(TaskItem {
                id: format!("task-md-{}", *next_id_seq),
                title: item.title.clone(),
                completed: item.completed,
                priority: item.priority,
                tags: item.tags.clone(),
                due_epoch_s: item.due_epoch_s,
                expanded: false,
                subtasks: Vec::new(),
                order_index: new_idx,
                created_epoch_s: now_epoch_s,
                updated_epoch_s: now_epoch_s,
                reminded: false,
            });
            local_by_key.insert(key, new_idx);
            seen_local_indices.insert(new_idx);
            current_parent_local_idx = Some(new_idx);
            report.imported_from_disk += 1;
        }
    }

    // Count preserved non-task lines verbatim.
    let task_line_indices: HashSet<usize> = parsed.iter().map(|p| p.line_index).collect();
    report.preserved_non_task_lines = lines.len().saturating_sub(task_line_indices.len());

    // Append new local tasks that were not yet present in the Markdown document.
    let mut to_append: Vec<String> = Vec::new();
    for (idx, task) in local_tasks.iter().enumerate() {
        if !seen_local_indices.contains(&idx) {
            to_append.push(format_md_task_line("", '-', task));
            for sub in &task.subtasks {
                to_append.push(format_md_subtask_line("  ", '-', sub));
            }
            report.appended_to_disk += 1;
        }
    }

    if !to_append.is_empty() {
        if let Some(after_idx) = last_task_line_idx {
            let insert_pos = (after_idx + 1).min(lines.len());
            lines.splice(insert_pos..insert_pos, to_append);
        } else if let Some(heading_idx) = find_tasks_heading(&lines) {
            let insert_pos = (heading_idx + 1).min(lines.len());
            lines.splice(insert_pos..insert_pos, to_append);
        } else {
            if !lines.is_empty() && !lines.last().is_some_and(|l| l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push("## Tasks".into());
            lines.extend(to_append);
        }
    }

    let mut out = lines.join("\n");
    if had_trailing_newline && !out.is_empty() {
        out.push('\n');
    }
    (out, report)
}

fn resolve_checkbox_conflict(
    local_done: bool,
    disk_done: bool,
    local_modified: bool,
    policy: SyncConflictPolicy,
) -> bool {
    if local_done == disk_done {
        return local_done;
    }
    match policy {
        SyncConflictPolicy::Completed => local_done || disk_done,
        SyncConflictPolicy::Local => {
            if local_modified {
                local_done
            } else {
                disk_done
            }
        }
        SyncConflictPolicy::Disk => disk_done,
    }
}

fn find_tasks_heading(lines: &[String]) -> Option<usize> {
    lines.iter().position(|line| {
        let lower = line.trim().to_ascii_lowercase();
        lower == "## tasks"
            || lower == "# tasks"
            || lower == "## today"
            || lower == "## today tasks"
            || lower == "### tasks"
    })
}

// ============================================================================
// Today Tasks 2.0 Manager
// ============================================================================

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodayTasksSnapshot {
    pub schema_version: u32,
    pub tasks: Vec<TaskItem>,
    pub scratchpad: MarkdownScratchpad,
}

#[derive(Clone, Debug)]
pub struct TodayTasksManager {
    pub enabled: bool,
    pub reminder_lead_secs: i64,
    tasks: Vec<TaskItem>,
    pub scratchpad: MarkdownScratchpad,
    id_seq: u64,
}

impl Default for TodayTasksManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TodayTasksManager {
    pub fn new() -> Self {
        Self {
            enabled: true,
            reminder_lead_secs: DEFAULT_TASK_REMINDER_LEAD_SECS,
            tasks: Vec::new(),
            scratchpad: MarkdownScratchpad::default(),
            id_seq: 0,
        }
    }

    pub fn default_path() -> PathBuf {
        shell::data_file(TASKS_STORE_FILENAME)
    }

    pub fn tasks(&self) -> &[TaskItem] {
        &self.tasks
    }

    pub fn task_mut(&mut self, task_id: &str) -> Option<&mut TaskItem> {
        self.tasks.iter_mut().find(|t| t.id == task_id)
    }

    /// Parses natural-language input and creates a new `TaskItem`.
    pub fn quick_add(
        &mut self,
        input: &str,
        now_epoch_s: i64,
    ) -> Result<(TaskItem, ParsedTaskInput), TasksError> {
        let parsed = parse_natural_task(input, now_epoch_s);
        if parsed.title.trim().is_empty() {
            return Err(TasksError::EmptyTitle);
        }
        self.id_seq += 1;
        let item = TaskItem {
            id: format!("task-{now_epoch_s}-{}", self.id_seq),
            title: parsed.title.clone(),
            completed: false,
            priority: parsed.priority,
            tags: parsed.tags.clone(),
            due_epoch_s: parsed.due_epoch_s,
            expanded: false,
            subtasks: Vec::new(),
            order_index: self.tasks.len(),
            created_epoch_s: now_epoch_s,
            updated_epoch_s: now_epoch_s,
            reminded: false,
        };
        self.tasks.push(item.clone());
        Ok((item, parsed))
    }

    pub fn toggle_completed(
        &mut self,
        task_id: &str,
        now_epoch_s: i64,
    ) -> Result<bool, TasksError> {
        let task = self
            .tasks
            .iter_mut()
            .find(|t| t.id == task_id)
            .ok_or_else(|| TasksError::TaskNotFound(task_id.to_owned()))?;
        task.completed = !task.completed;
        task.updated_epoch_s = now_epoch_s;
        Ok(task.completed)
    }

    pub fn add_subtask(
        &mut self,
        task_id: &str,
        title: &str,
        now_epoch_s: i64,
    ) -> Result<String, TasksError> {
        self.id_seq += 1;
        let sub_id = format!("sub-{now_epoch_s}-{}", self.id_seq);
        let task = self
            .tasks
            .iter_mut()
            .find(|t| t.id == task_id)
            .ok_or_else(|| TasksError::TaskNotFound(task_id.to_owned()))?;
        task.add_subtask(sub_id.clone(), title, now_epoch_s);
        Ok(sub_id)
    }

    /// Drag-reorders a task from `from_index` to `to_index` and normalizes `order_index` densely.
    pub fn reorder_task(&mut self, from_index: usize, to_index: usize, now_epoch_s: i64) -> bool {
        if from_index >= self.tasks.len() || to_index >= self.tasks.len() {
            return false;
        }
        if from_index != to_index {
            let item = self.tasks.remove(from_index);
            self.tasks.insert(to_index, item);
            self.tasks[to_index].updated_epoch_s = now_epoch_s;
        }
        for (idx, t) in self.tasks.iter_mut().enumerate() {
            t.order_index = idx;
        }
        true
    }

    pub fn remove_task(&mut self, task_id: &str) -> bool {
        let before = self.tasks.len();
        self.tasks.retain(|t| t.id != task_id);
        for (idx, t) in self.tasks.iter_mut().enumerate() {
            t.order_index = idx;
        }
        self.tasks.len() != before
    }

    /// Checks incomplete tasks for imminent or just-due reminders and emits `LiveActivityFrame` pill alerts.
    pub fn collect_due_reminders(&mut self, now_epoch_s: i64) -> Vec<LiveActivityFrame> {
        if !self.enabled {
            return Vec::new();
        }
        let lead = self.reminder_lead_secs.max(60);
        let mut alerts = Vec::new();
        for task in &mut self.tasks {
            if task.completed || task.reminded {
                continue;
            }
            let Some(due) = task.due_epoch_s else {
                continue;
            };
            let delta = due - now_epoch_s;
            if delta <= lead && delta >= -3600 {
                task.reminded = true;
                let title = if delta <= 0 {
                    format!("Due now · {}", task.title)
                } else {
                    let mins = (delta + 59) / 60;
                    format!("Due in {mins}m · {}", task.title)
                };
                let subtitle = if task.tags.is_empty() {
                    Some(format!("Priority: {}", task.priority.label()))
                } else {
                    Some(
                        task.tags
                            .iter()
                            .map(|t| format!("#{t}"))
                            .collect::<Vec<_>>()
                            .join(" "),
                    )
                };
                alerts.push(
                    LiveActivityFrame {
                        id: format!("task-due:{}", task.id),
                        title,
                        subtitle,
                        progress: Some(task.completion_arc_ratio()),
                        accent_argb: Some(task.priority.accent_argb()),
                        priority: match task.priority {
                            TaskPriority::High => 88,
                            TaskPriority::Medium => 80,
                            _ => 74,
                        },
                        expires_in_secs: Some(300),
                    }
                    .sanitized(),
                );
            }
        }
        alerts
    }

    /// Syncs local tasks 2-way with an Obsidian / Cloud Brain Markdown file on disk atomically.
    pub fn sync_with_markdown_file(
        &mut self,
        path: &Path,
        now_epoch_s: i64,
    ) -> Result<MarkdownSyncReport, TasksError> {
        let existing = if path.exists() {
            fs::read_to_string(path).map_err(|e| TasksError::Io(e.to_string()))?
        } else {
            self.scratchpad.content.clone()
        };
        let (merged_md, report) = sync_two_way_markdown(
            &existing,
            &mut self.tasks,
            self.scratchpad.last_synced_epoch_s,
            now_epoch_s,
            self.scratchpad.conflict_policy,
            &mut self.id_seq,
        );
        write_atomic_bytes(path, merged_md.as_bytes())?;
        self.scratchpad.content = merged_md;
        self.scratchpad.linked_vault_path = Some(path.to_path_buf());
        self.scratchpad.last_synced_epoch_s = now_epoch_s;
        Ok(report)
    }

    pub fn save_to(&self, path: &Path) -> Result<(), TasksError> {
        let snap = TodayTasksSnapshot {
            schema_version: 1,
            tasks: self.tasks.clone(),
            scratchpad: self.scratchpad.clone(),
        };
        let json = serde_json::to_vec_pretty(&snap).map_err(|e| TasksError::Io(e.to_string()))?;
        write_atomic_bytes(path, &json)
    }

    pub fn load_from(path: &Path) -> Result<Self, TasksError> {
        let raw = fs::read(path).map_err(|e| TasksError::Io(e.to_string()))?;
        let snap: TodayTasksSnapshot =
            serde_json::from_slice(&raw).map_err(|e| TasksError::Io(e.to_string()))?;
        Ok(Self {
            enabled: true,
            reminder_lead_secs: DEFAULT_TASK_REMINDER_LEAD_SECS,
            id_seq: snap.tasks.len() as u64,
            tasks: snap.tasks,
            scratchpad: snap.scratchpad,
        })
    }
}

fn write_atomic_bytes(path: &Path, data: &[u8]) -> Result<(), TasksError> {
    let parent = path
        .parent()
        .ok_or_else(|| TasksError::Io("invalid path".into()))?;
    fs::create_dir_all(parent).map_err(|e| TasksError::Io(e.to_string()))?;
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(|_| TasksError::Io("CSPRNG unavailable".into()))?;
    let stem = path.file_name().and_then(|s| s.to_str()).unwrap_or("tasks");
    let tmp = parent.join(format!(
        "{stem}.{}.{:016x}.tmp",
        std::process::id(),
        u64::from_le_bytes(nonce)
    ));
    fs::write(&tmp, data).map_err(|e| TasksError::Io(e.to_string()))?;
    if fs::rename(&tmp, path).is_ok() {
        return Ok(());
    }
    let res = fs::write(path, data).map_err(|e| TasksError::Io(e.to_string()));
    let _ = fs::remove_file(&tmp);
    res
}

// ============================================================================
// Responsive Today Tasks 2.0 Layout (Zero Overlap Across All 9 Viewports)
// ============================================================================

#[derive(Clone, Debug, PartialEq)]
pub struct TodayTasksLayout {
    pub panel: Box2,
    pub quick_add_bar: Box2,
    pub chip_strip: Box2,
    pub task_list: Box2,
    pub scratchpad_pane: Box2,
    pub split_view: bool,
}

impl TodayTasksLayout {
    pub fn compute(metrics: &ResponsiveMetrics) -> Self {
        let split_view = matches!(
            metrics.class,
            ViewportClass::Standard | ViewportClass::Ultrawide
        ) && metrics.usable_overlay_w >= 680.0;
        let (ideal_w, ideal_h) = if split_view {
            (680.0, 500.0)
        } else if metrics.class == ViewportClass::Portrait {
            (metrics.usable_overlay_w.min(460.0), 580.0)
        } else {
            (420.0, 500.0)
        };
        let panel = metrics.dock_anchored_panel(ideal_w, ideal_h, metrics.viewport_w * 0.5);
        let pad = 14.0;
        let gap = 8.0;
        let inner_w = (panel.w - 2.0 * pad).max(160.0);

        let quick_add_bar = b(panel.x + pad, panel.y + pad, inner_w, 36.0);
        let chip_strip = b(
            panel.x + pad,
            quick_add_bar.y + quick_add_bar.h + 6.0,
            inner_w,
            24.0,
        );
        let body_y = chip_strip.y + chip_strip.h + gap;
        let body_h = (panel.y + panel.h - pad - body_y).max(80.0);

        let (task_list, scratchpad_pane) = if split_view {
            let left_w = ((inner_w - gap) * 0.55).floor();
            let right_w = (inner_w - gap - left_w).max(120.0);
            (
                b(panel.x + pad, body_y, left_w, body_h),
                b(panel.x + pad + left_w + gap, body_y, right_w, body_h),
            )
        } else {
            let top_h = ((body_h - gap) * 0.58).floor().max(40.0);
            let bot_h = (body_h - gap - top_h).max(32.0);
            (
                b(panel.x + pad, body_y, inner_w, top_h),
                b(panel.x + pad, body_y + top_h + gap, inner_w, bot_h),
            )
        };

        Self {
            panel,
            quick_add_bar,
            chip_strip,
            task_list,
            scratchpad_pane,
            split_view,
        }
    }

    pub fn satisfies_invariants(&self, metrics: &ResponsiveMetrics) -> bool {
        metrics.is_non_overlapping(self.panel)
            && rect_inside(self.quick_add_bar, self.panel)
            && rect_inside(self.chip_strip, self.panel)
            && rect_inside(self.task_list, self.panel)
            && rect_inside(self.scratchpad_pane, self.panel)
            && rects_disjoint(self.quick_add_bar, self.chip_strip)
            && rects_disjoint(self.chip_strip, self.task_list)
            && rects_disjoint(self.task_list, self.scratchpad_pane)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_language_task_parser_extracts_title_due_tags_and_priority() {
        // Reference: 2026-04-10 10:00:00 UTC
        let now = CivilDateTime::new(2026, 4, 10, 10, 0, 0)
            .to_epoch_seconds()
            .unwrap();

        let p1 = parse_natural_task("Ship v0.14 release tomorrow 5pm #glint !high", now);
        assert_eq!(p1.title, "Ship v0.14 release");
        assert_eq!(p1.tags, vec!["glint"]);
        assert_eq!(p1.priority, TaskPriority::High);
        let expected_p1 = CivilDateTime::new(2026, 4, 11, 17, 0, 0)
            .to_epoch_seconds()
            .unwrap();
        assert_eq!(p1.due_epoch_s, Some(expected_p1));
        assert_eq!(p1.chips.len(), 3);

        // Relative durations
        let p2 = parse_natural_task("Review PR in 30m #rust !med", now);
        assert_eq!(p2.title, "Review PR");
        assert_eq!(p2.due_epoch_s, Some(now + 1800));
        assert_eq!(p2.priority, TaskPriority::Medium);

        let p3 = parse_natural_task("Run benchmarks in 2h #perf !low", now);
        assert_eq!(p3.title, "Run benchmarks");
        assert_eq!(p3.due_epoch_s, Some(now + 7200));
        assert_eq!(p3.priority, TaskPriority::Low);

        // 24-hour time + today
        let p4 = parse_natural_task("Sync notes today at 17:30 #obsidian #notes", now);
        assert_eq!(p4.title, "Sync notes");
        assert_eq!(p4.tags, vec!["obsidian", "notes"]);
        assert_eq!(
            p4.due_epoch_s,
            CivilDateTime::new(2026, 4, 10, 17, 30, 0).to_epoch_seconds()
        );
    }

    #[test]
    fn subtasks_completion_arc_reorder_and_due_reminder_pills() {
        let now = CivilDateTime::new(2026, 4, 10, 16, 56, 0)
            .to_epoch_seconds()
            .unwrap();
        let mut mgr = TodayTasksManager::new();
        let (t1, _) = mgr
            .quick_add("Ship v0.14 release today 17:00 #glint !high", now)
            .unwrap();
        let (t2, _) = mgr.quick_add("Update changelog !low", now).unwrap();

        let s1 = mgr.add_subtask(&t1.id, "Run clippy", now).unwrap();
        let s2 = mgr.add_subtask(&t1.id, "Tag release", now).unwrap();
        let _s3 = mgr.add_subtask(&t1.id, "Upload MSI", now).unwrap();

        assert_eq!(mgr.tasks()[0].completion_arc_ratio(), 0.0);
        assert!(mgr.task_mut(&t1.id).unwrap().toggle_subtask(&s1, now));
        assert!((mgr.tasks()[0].completion_arc_ratio() - (1.0 / 3.0)).abs() < 1e-4);
        assert!(mgr.task_mut(&t1.id).unwrap().toggle_subtask(&s2, now));
        assert!((mgr.tasks()[0].completion_arc_ratio() - (2.0 / 3.0)).abs() < 1e-4);

        // Drag reorder t2 -> index 0
        assert!(mgr.reorder_task(1, 0, now));
        assert_eq!(mgr.tasks()[0].id, t2.id);
        assert_eq!(mgr.tasks()[0].order_index, 0);
        assert_eq!(mgr.tasks()[1].order_index, 1);

        // Due reminder fires once within 5 minutes before 17:00 (4m away).
        let alerts = mgr.collect_due_reminders(now);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].title, "Due in 4m · Ship v0.14 release");
        // Second call does not duplicate reminder.
        assert!(mgr.collect_due_reminders(now + 10).is_empty());
    }

    #[test]
    fn two_way_markdown_sync_preserves_frontmatter_headings_and_prose() {
        let initial_vault_md = "\
---
title: Daily Vault
tags: [obsidian, glint]
---

# Daily Notes

Remember to keep latency under 5ms across all panels.

```rust
// - [ ] This inside a fenced code block must NEVER be parsed as a task!
let x = 42;
```

## Tasks
- [ ] Draft release blog #writing
  - [ ] Capture Nightfall screenshots
- [x] Verify installer signature #security

## Scratchpad Prose
Freeform thoughts stay completely intact after 2-way sync.
";
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let md_path = std::env::temp_dir().join(format!(
            "glint-obsidian-sync-{}-{:016x}.md",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));
        fs::write(&md_path, initial_vault_md).unwrap();

        let now = 1_780_000_000;
        let mut mgr = TodayTasksManager::new();
        let (local_only, _) = mgr
            .quick_add("Polish smart home cards #glint !high", now)
            .unwrap();
        let _ = mgr
            .add_subtask(&local_only.id, "Test Govee UDP", now)
            .unwrap();

        let report = mgr.sync_with_markdown_file(&md_path, now).unwrap();
        assert_eq!(report.imported_from_disk, 3); // 2 parent tasks + 1 subtask from disk
        assert_eq!(report.appended_to_disk, 1); // local_only appended to disk

        let synced_text = fs::read_to_string(&md_path).unwrap();
        // Verify frontmatter, prose, fenced code block, and headings are 100% preserved!
        assert!(synced_text.contains("tags: [obsidian, glint]"));
        assert!(synced_text.contains("Remember to keep latency under 5ms across all panels."));
        assert!(synced_text
            .contains("// - [ ] This inside a fenced code block must NEVER be parsed as a task!"));
        assert!(synced_text.contains("Freeform thoughts stay completely intact after 2-way sync."));
        // Verify local task + subtask were written into the Tasks section!
        assert!(synced_text.contains("- [ ] Polish smart home cards #glint !high"));
        assert!(synced_text.contains("  - [ ] Test Govee UDP"));

        // Now complete "Draft release blog" locally and re-sync -> checkbox flips to [x] in place!
        let blog_id = mgr
            .tasks()
            .iter()
            .find(|t| t.title == "Draft release blog")
            .unwrap()
            .id
            .clone();
        mgr.toggle_completed(&blog_id, now + 60).unwrap();
        let report2 = mgr.sync_with_markdown_file(&md_path, now + 60).unwrap();
        assert!(report2.updated_on_disk >= 1);
        let synced2 = fs::read_to_string(&md_path).unwrap();
        assert!(synced2.contains("- [x] Draft release blog #writing"));
        assert!(synced2.contains("Freeform thoughts stay completely intact after 2-way sync."));

        let _ = fs::remove_file(&md_path);
    }
}
