//! Feature #7: Interactive Widget Engine 2.0.
//!
//! Provides:
//! - Sonoma-style **Smart Auto-Dimming** calculator computing exact foreground window
//!   overlap ratios (including exact multi-window union clipping) and outputting smooth
//!   target opacity & saturation curves that spring back to vivid glass on show-desktop.
//! - **Per-Profile Widget Sets** (`Coding`, `Design`, `Focus`, `Gaming`, `Default`) with
//!   raised widget limits (6 slots Free / unlimited Pro).
//! - **Scrollable 3-Card Widget Stacks** (`WidgetStack`) cycling smoothly inside a single
//!   desktop slot footprint with dot indicators and wheel/action transitions.
//! - **Responsive Grid Snap & Non-Overlapping Placement Engine** driven by
//!   `ResponsiveMetrics` across all 9 resolution/DPI profiles (`720p..4K + Ultrawide + Portrait`).

use crate::{
    paint::{b, Box2},
    shell,
    suite::perf::probe_foreground_window,
    theme_studio::{ResponsiveMetrics, ThemeTokens},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};
use windows::Win32::Foundation::RECT;

/// Maximum active widget slots in the Free tier (matches legacy 6-card cap).
pub const FREE_WIDGET_LIMIT: usize = 6;
/// Maximum stacked cards inside a single desktop widget slot footprint.
pub const MAX_STACK_CARDS: usize = 3;
/// Number of legacy core desktop widgets in `widget_art::NAMES` (`0..24`).
pub const CORE_WIDGET_COUNT: u8 = 24;
/// Persistence filename under `%LOCALAPPDATA%\Glint\`.
pub const WIDGET_ENGINE_CONFIG_FILE: &str = "widgets-v2.json";

/// Commercial license tier governing widget slot capacity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WidgetLicenseTier {
    Free,
    #[default]
    Pro,
}

impl WidgetLicenseTier {
    /// Returns `Some(6)` for Free and `None` (unlimited) for Pro.
    pub const fn max_slots(self) -> Option<usize> {
        match self {
            Self::Free => Some(FREE_WIDGET_LIMIT),
            Self::Pro => None,
        }
    }
}

/// Workspace profile bound to a dedicated desktop widget layout (#4 + #7).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum WidgetProfile {
    #[default]
    Default,
    Coding,
    Design,
    Focus,
    Gaming,
}

impl WidgetProfile {
    pub const ALL: [Self; 5] = [
        Self::Default,
        Self::Coding,
        Self::Design,
        Self::Focus,
        Self::Gaming,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Coding => "coding",
            Self::Design => "design",
            Self::Focus => "focus",
            Self::Gaming => "gaming",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::Coding => "Coding",
            Self::Design => "Design",
            Self::Focus => "Focus",
            Self::Gaming => "Gaming",
        }
    }

    pub fn from_name(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "default" | "standard" => Some(Self::Default),
            "coding" | "dev" | "developer" | "code" => Some(Self::Coding),
            "design" | "creative" | "studio" => Some(Self::Design),
            "focus" | "deep-work" | "deep_work" | "work" => Some(Self::Focus),
            "gaming" | "game" => Some(Self::Gaming),
            _ => None,
        }
    }

    /// Gaming profile yields desktop widgets automatically for 0% GPU/CPU overhead.
    pub const fn yields_widgets(self) -> bool {
        matches!(self, Self::Gaming)
    }
}

/// The 8 net-new flagship Pro interactive desktop widgets (zero overlap with legacy 24).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProWidgetKind {
    WeatherRadar,
    GpuTelemetry,
    GithubPulse,
    CloudAgenda,
    StickyNote,
    NetworkNvme,
    WorldClocksScrubber,
    FocusStreak,
}

impl ProWidgetKind {
    pub const ALL: [Self; 8] = [
        Self::WeatherRadar,
        Self::GpuTelemetry,
        Self::GithubPulse,
        Self::CloudAgenda,
        Self::StickyNote,
        Self::NetworkNvme,
        Self::WorldClocksScrubber,
        Self::FocusStreak,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Self::WeatherRadar => "weather-radar",
            Self::GpuTelemetry => "gpu-telemetry",
            Self::GithubPulse => "github-pulse",
            Self::CloudAgenda => "cloud-agenda",
            Self::StickyNote => "sticky-note",
            Self::NetworkNvme => "network-nvme",
            Self::WorldClocksScrubber => "world-clocks-scrubber",
            Self::FocusStreak => "focus-streak",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::WeatherRadar => "Weather Radar",
            Self::GpuTelemetry => "GPU & VRAM Telemetry",
            Self::GithubPulse => "GitHub CI Pulse",
            Self::CloudAgenda => "Cloud Agenda",
            Self::StickyNote => "Sticky Note",
            Self::NetworkNvme => "Network & NVMe Health",
            Self::WorldClocksScrubber => "World Clocks Scrubber",
            Self::FocusStreak => "Focus Streak",
        }
    }

    pub const fn default_size_class(self) -> WidgetSizeClass {
        match self {
            Self::WeatherRadar => WidgetSizeClass::Medium,
            Self::GpuTelemetry => WidgetSizeClass::Medium,
            Self::GithubPulse => WidgetSizeClass::Tall,
            Self::CloudAgenda => WidgetSizeClass::Tall,
            Self::StickyNote => WidgetSizeClass::Tall,
            Self::NetworkNvme => WidgetSizeClass::Medium,
            Self::WorldClocksScrubber => WidgetSizeClass::Wide,
            Self::FocusStreak => WidgetSizeClass::Small,
        }
    }
}

/// Canonical widget identifier spanning legacy 24 core cards, 8 Pro cards, and Marketplace SDK cards.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum WidgetId {
    Core(u8),
    Pro(ProWidgetKind),
    Community(String),
}

impl WidgetId {
    pub fn is_valid(&self) -> bool {
        match self {
            Self::Core(id) => *id < CORE_WIDGET_COUNT,
            Self::Pro(_) => true,
            Self::Community(slug) => {
                !slug.is_empty()
                    && slug.len() <= 48
                    && slug.bytes().all(|ch| {
                        ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == b'-' || ch == b'_'
                    })
            }
        }
    }

    pub fn default_size_class(&self) -> WidgetSizeClass {
        match self {
            Self::Core(id) => match *id {
                1 | 6 | 7 | 9 | 10 | 16 | 18 | 23 => WidgetSizeClass::Small,
                2 | 22 => WidgetSizeClass::Medium,
                4 => WidgetSizeClass::Large,
                8 | 15 => WidgetSizeClass::Tall,
                _ => WidgetSizeClass::Wide,
            },
            Self::Pro(kind) => kind.default_size_class(),
            Self::Community(_) => WidgetSizeClass::Medium,
        }
    }
}

/// Logical DIP size class for desktop widgets and stacks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WidgetSizeClass {
    Small,
    Wide,
    #[default]
    Medium,
    Tall,
    Large,
    Custom {
        w: f32,
        h: f32,
    },
}

impl WidgetSizeClass {
    /// Ideal logical size in DIPs `(width, height)`.
    pub fn ideal_dip(self) -> (f32, f32) {
        match self {
            Self::Small => (172.0, 172.0),
            Self::Wide => (310.0, 154.0),
            Self::Medium => (310.0, 172.0),
            Self::Tall => (310.0, 204.0),
            Self::Large => (310.0, 260.0),
            Self::Custom { w, h } => (
                if w.is_finite() {
                    w.clamp(140.0, 420.0)
                } else {
                    310.0
                },
                if h.is_finite() {
                    h.clamp(120.0, 360.0)
                } else {
                    172.0
                },
            ),
        }
    }
}

/// Serializable logical DIP rectangle with Win32 `RECT` and `paint::Box2` bridges.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LayoutRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl LayoutRect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn from_edges(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            x: left,
            y: top,
            w: (right - left).max(0.0),
            h: (bottom - top).max(0.0),
        }
    }

    pub fn from_win32_rect(r: RECT, dpi_scale: f32) -> Self {
        let scale = dpi_scale.max(0.5);
        Self::from_edges(
            r.left as f32 / scale,
            r.top as f32 / scale,
            r.right as f32 / scale,
            r.bottom as f32 / scale,
        )
    }

    pub fn from_tuple_px(r: (i32, i32, i32, i32), dpi_scale: f32) -> Self {
        let scale = dpi_scale.max(0.5);
        Self::from_edges(
            r.0 as f32 / scale,
            r.1 as f32 / scale,
            r.2 as f32 / scale,
            r.3 as f32 / scale,
        )
    }

    pub fn to_box2(self) -> Box2 {
        b(self.x, self.y, self.w, self.h)
    }

    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn area(self) -> f32 {
        self.w.max(0.0) * self.h.max(0.0)
    }

    pub fn intersection(self, other: Self) -> Option<Self> {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right > left && bottom > top {
            Some(Self::from_edges(left, top, right, bottom))
        } else {
            None
        }
    }

    pub fn intersects_with_gap(self, other: Self, gap: f32) -> bool {
        self.x < other.right() + gap
            && other.x < self.right() + gap
            && self.y < other.bottom() + gap
            && other.y < self.bottom() + gap
    }
}

impl From<Box2> for LayoutRect {
    fn from(v: Box2) -> Self {
        Self {
            x: v.x,
            y: v.y,
            w: v.w,
            h: v.h,
        }
    }
}

// ============================================================================
// Sonoma-Style Smart Auto-Dimming Calculator
// ============================================================================

/// Tuning parameters for Sonoma-style foreground-overlap auto-dimming.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct AutoDimConfig {
    pub enabled: bool,
    /// Minimum card opacity when heavily overlapped (`0.15..=1.0`).
    pub min_opacity: f32,
    /// Full vivid opacity when desktop is unobstructed (`0.5..=1.0`).
    pub max_opacity: f32,
    /// Minimum color saturation multiplier when heavily overlapped (`0.0..=1.0`).
    pub min_saturation: f32,
    /// Full vivid saturation when desktop is unobstructed (`0.5..=1.0`).
    pub max_saturation: f32,
    /// Overlap ratio below which the widget remains fully vivid (`0.0..=0.5`).
    pub dim_threshold: f32,
    /// Overlap ratio at which dimming reaches `min_opacity`/`min_saturation`.
    pub full_dim_overlap: f32,
    /// Exponential smoothing speed in `1/s` for smooth spring-like dimming transitions.
    pub smoothing_rate: f32,
}

impl Default for AutoDimConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            min_opacity: 0.34,
            max_opacity: 1.0,
            min_saturation: 0.22,
            max_saturation: 1.0,
            dim_threshold: 0.04,
            full_dim_overlap: 0.65,
            smoothing_rate: 9.0,
        }
    }
}

impl AutoDimConfig {
    pub fn sanitized(self) -> Self {
        let min_opacity = clamp_finite(self.min_opacity, 0.15, 1.0, 0.34);
        let max_opacity = clamp_finite(self.max_opacity, min_opacity, 1.0, 1.0);
        let min_saturation = clamp_finite(self.min_saturation, 0.0, 1.0, 0.22);
        let max_saturation = clamp_finite(self.max_saturation, min_saturation, 1.0, 1.0);
        let dim_threshold = clamp_finite(self.dim_threshold, 0.0, 0.5, 0.04);
        let full_dim_overlap = clamp_finite(
            self.full_dim_overlap,
            (dim_threshold + 0.05).min(1.0),
            1.0,
            0.65,
        );
        let smoothing_rate = clamp_finite(self.smoothing_rate, 0.5, 40.0, 9.0);
        Self {
            enabled: self.enabled,
            min_opacity,
            max_opacity,
            min_saturation,
            max_saturation,
            dim_threshold,
            full_dim_overlap,
            smoothing_rate,
        }
    }
}

/// Live Sonoma auto-dimming evaluation & smoothed animation state for a desktop widget slot.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct OverlapDimState {
    pub overlap_ratio: f32,
    pub target_opacity: f32,
    pub target_saturation: f32,
    pub current_opacity: f32,
    pub current_saturation: f32,
    pub is_dimmed: bool,
}

impl Default for OverlapDimState {
    fn default() -> Self {
        Self {
            overlap_ratio: 0.0,
            target_opacity: 1.0,
            target_saturation: 1.0,
            current_opacity: 1.0,
            current_saturation: 1.0,
            is_dimmed: false,
        }
    }
}

impl OverlapDimState {
    /// Computes exact overlap ratio `[0.0, 1.0]` between `widget_rect` and a single foreground rect.
    pub fn overlap_ratio_single(widget_rect: LayoutRect, foreground: LayoutRect) -> f32 {
        let widget_area = widget_rect.area();
        if widget_area <= 1e-4 {
            return 0.0;
        }
        widget_rect
            .intersection(foreground)
            .map_or(0.0, |inter| (inter.area() / widget_area).clamp(0.0, 1.0))
    }

    /// Computes exact union overlap ratio `[0.0, 1.0]` between `widget_rect` and any number of
    /// foreground/occluding windows without double-counting overlapping windows.
    pub fn overlap_ratio_union(widget_rect: LayoutRect, foreground_rects: &[LayoutRect]) -> f32 {
        let widget_area = widget_rect.area();
        if widget_area <= 1e-4 || foreground_rects.is_empty() {
            return 0.0;
        }
        let clipped: Vec<LayoutRect> = foreground_rects
            .iter()
            .filter_map(|&fg| widget_rect.intersection(fg))
            .collect();
        if clipped.is_empty() {
            return 0.0;
        }
        if clipped.len() == 1 {
            return (clipped[0].area() / widget_area).clamp(0.0, 1.0);
        }

        // Exact 2D rectangle union area via vertical strip sweep-line over unique x-edges.
        let mut xs = Vec::with_capacity(clipped.len() * 2);
        for r in &clipped {
            xs.push(r.x);
            xs.push(r.right());
        }
        xs.sort_by(|a, b| a.total_cmp(b));
        xs.dedup_by(|a, b| (*a - *b).abs() <= 1e-4);

        let mut total_covered = 0.0f32;
        let mut y_intervals: Vec<(f32, f32)> = Vec::with_capacity(clipped.len());
        for strip in xs.windows(2) {
            let x0 = strip[0];
            let x1 = strip[1];
            let dx = x1 - x0;
            if dx <= 1e-4 {
                continue;
            }
            let mid_x = (x0 + x1) * 0.5;
            y_intervals.clear();
            for r in &clipped {
                if r.x <= mid_x && mid_x <= r.right() {
                    y_intervals.push((r.y, r.bottom()));
                }
            }
            if y_intervals.is_empty() {
                continue;
            }
            y_intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut covered_y = 0.0f32;
            let mut cur_start = y_intervals[0].0;
            let mut cur_end = y_intervals[0].1;
            for &(y0, y1) in &y_intervals[1..] {
                if y0 <= cur_end {
                    cur_end = cur_end.max(y1);
                } else {
                    covered_y += cur_end - cur_start;
                    cur_start = y0;
                    cur_end = y1;
                }
            }
            covered_y += cur_end - cur_start;
            total_covered += dx * covered_y;
        }
        (total_covered / widget_area).clamp(0.0, 1.0)
    }

    /// Evaluates Sonoma-style target opacity & saturation from foreground rectangles.
    ///
    /// When `showing_desktop` is true (or `foreground_rects` is empty), targets immediately
    /// return to full vivid `max_opacity` / `max_saturation`.
    pub fn evaluate_targets(
        &mut self,
        widget_rect: LayoutRect,
        foreground_rects: &[LayoutRect],
        showing_desktop: bool,
        config: AutoDimConfig,
    ) {
        let cfg = config.sanitized();
        if !cfg.enabled || showing_desktop || foreground_rects.is_empty() {
            self.overlap_ratio = 0.0;
            self.target_opacity = cfg.max_opacity;
            self.target_saturation = cfg.max_saturation;
            self.is_dimmed = false;
            return;
        }
        let ratio = Self::overlap_ratio_union(widget_rect, foreground_rects);
        self.overlap_ratio = ratio;
        if ratio <= cfg.dim_threshold {
            self.target_opacity = cfg.max_opacity;
            self.target_saturation = cfg.max_saturation;
            self.is_dimmed = false;
        } else {
            let span = (cfg.full_dim_overlap - cfg.dim_threshold).max(0.05);
            let t = smoothstep(((ratio - cfg.dim_threshold) / span).clamp(0.0, 1.0));
            self.target_opacity = lerp(cfg.max_opacity, cfg.min_opacity, t);
            self.target_saturation = lerp(cfg.max_saturation, cfg.min_saturation, t);
            self.is_dimmed = true;
        }
    }

    /// Advances `current_opacity` and `current_saturation` smoothly toward targets.
    /// Returns `true` if visual state changed appreciably.
    pub fn step(&mut self, dt_secs: f32, config: AutoDimConfig, reduce_motion: bool) -> bool {
        let cfg = config.sanitized();
        let prev_op = self.current_opacity;
        let prev_sat = self.current_saturation;
        if reduce_motion || !dt_secs.is_finite() || dt_secs <= 0.0 {
            if reduce_motion {
                self.current_opacity = self.target_opacity;
                self.current_saturation = self.target_saturation;
            }
        } else {
            let alpha = 1.0 - (-cfg.smoothing_rate * dt_secs.min(0.25)).exp();
            self.current_opacity = lerp(self.current_opacity, self.target_opacity, alpha);
            self.current_saturation = lerp(self.current_saturation, self.target_saturation, alpha);
            if (self.current_opacity - self.target_opacity).abs() < 0.002 {
                self.current_opacity = self.target_opacity;
            }
            if (self.current_saturation - self.target_saturation).abs() < 0.002 {
                self.current_saturation = self.target_saturation;
            }
        }
        (self.current_opacity - prev_op).abs() > 1e-4
            || (self.current_saturation - prev_sat).abs() > 1e-4
    }
}

/// Queries the live Win32 foreground window rect converted to DIPs (returns `None` on desktop).
pub fn probe_foreground_rect_dip(dpi_scale: f32) -> Option<LayoutRect> {
    let snap = probe_foreground_window()?;
    if snap.is_glint_own_window {
        return None;
    }
    Some(LayoutRect::from_tuple_px(snap.window_rect, dpi_scale))
}

// ============================================================================
// Scrollable 3-Card Widget Stacks
// ============================================================================

/// Visual dot indicator metadata for a stacked widget slot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StackDotIndicator {
    pub index: usize,
    pub active: bool,
    pub opacity: f32,
    pub diameter_dip: f32,
}

/// Up to 3 widgets stacked inside a single desktop slot footprint, cycling smoothly.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WidgetStack {
    /// The presence of a preset in a profile does not opt it into desktop display.
    #[serde(default)]
    pub pinned: bool,
    pub slot_id: String,
    pub cards: Vec<WidgetId>,
    pub active_index: usize,
    pub size_class: WidgetSizeClass,
    #[serde(default)]
    pub smart_rotate: bool,
    /// Optional explicit grid coordinate `(col, row)` snapped on the responsive layout grid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid_cell: Option<(usize, usize)>,
    /// Transient smooth scroll offset (`-1.0..=1.0`, decays to `0.0`).
    #[serde(skip)]
    pub scroll_offset: f32,
}

impl WidgetStack {
    pub fn single(slot_id: impl Into<String>, widget: WidgetId) -> Self {
        let size_class = widget.default_size_class();
        Self {
            slot_id: slot_id.into(),
            cards: vec![widget],
            active_index: 0,
            size_class,
            smart_rotate: false,
            grid_cell: None,
            pinned: false,
            scroll_offset: 0.0,
        }
    }

    pub fn from_cards(
        slot_id: impl Into<String>,
        cards: Vec<WidgetId>,
        size_class: WidgetSizeClass,
    ) -> Result<Self, String> {
        if cards.is_empty() {
            return Err("widget stack requires at least one card".into());
        }
        if cards.len() > MAX_STACK_CARDS {
            return Err(format!(
                "widget stack supports at most {MAX_STACK_CARDS} cards"
            ));
        }
        let mut deduped = Vec::with_capacity(cards.len());
        for card in cards {
            if !card.is_valid() {
                return Err(format!("invalid widget id: {card:?}"));
            }
            if !deduped.contains(&card) {
                deduped.push(card);
            }
        }
        Ok(Self {
            slot_id: slot_id.into(),
            cards: deduped,
            active_index: 0,
            size_class,
            smart_rotate: true,
            grid_cell: None,
            pinned: false,
            scroll_offset: 0.0,
        })
    }

    pub fn push_card(&mut self, widget: WidgetId) -> Result<(), String> {
        if !widget.is_valid() {
            return Err(format!("invalid widget id: {widget:?}"));
        }
        if self.cards.len() >= MAX_STACK_CARDS {
            return Err(format!(
                "widget stack `{}` already holds the maximum {MAX_STACK_CARDS} cards",
                self.slot_id
            ));
        }
        if self.cards.contains(&widget) {
            return Err(format!("widget {widget:?} already exists in stack"));
        }
        self.cards.push(widget);
        Ok(())
    }

    pub fn remove_card(&mut self, widget: &WidgetId) -> bool {
        let Some(pos) = self.cards.iter().position(|c| c == widget) else {
            return false;
        };
        if self.cards.len() <= 1 {
            return false;
        }
        self.cards.remove(pos);
        if self.active_index >= self.cards.len() {
            self.active_index = self.cards.len() - 1;
        }
        true
    }

    pub fn active_widget(&self) -> Option<&WidgetId> {
        self.cards
            .get(self.active_index)
            .or_else(|| self.cards.first())
    }

    pub fn cycle_next(&mut self) -> Option<&WidgetId> {
        if self.cards.len() <= 1 {
            return self.active_widget();
        }
        self.active_index = (self.active_index + 1) % self.cards.len();
        self.scroll_offset = 1.0;
        self.active_widget()
    }

    pub fn cycle_prev(&mut self) -> Option<&WidgetId> {
        if self.cards.len() <= 1 {
            return self.active_widget();
        }
        self.active_index = (self.active_index + self.cards.len() - 1) % self.cards.len();
        self.scroll_offset = -1.0;
        self.active_widget()
    }

    pub fn select(&mut self, index: usize) -> Option<&WidgetId> {
        if index >= self.cards.len() {
            return None;
        }
        if index != self.active_index {
            self.scroll_offset = if index > self.active_index { 1.0 } else { -1.0 };
            self.active_index = index;
        }
        self.active_widget()
    }

    /// Cycles the stack based on mouse wheel delta (`< 0` next, `> 0` previous).
    pub fn handle_wheel_delta(&mut self, delta: i32) -> Option<&WidgetId> {
        if delta < 0 {
            self.cycle_next()
        } else if delta > 0 {
            self.cycle_prev()
        } else {
            self.active_widget()
        }
    }

    /// Decays transient scroll animation smoothly toward `0.0`.
    pub fn step_scroll(&mut self, dt_secs: f32, reduce_motion: bool) -> bool {
        if self.scroll_offset.abs() < 1e-4 {
            self.scroll_offset = 0.0;
            return false;
        }
        if reduce_motion {
            self.scroll_offset = 0.0;
            return true;
        }
        let decay = (-14.0 * dt_secs.clamp(0.0, 0.25)).exp();
        self.scroll_offset *= decay;
        if self.scroll_offset.abs() < 0.005 {
            self.scroll_offset = 0.0;
        }
        true
    }

    /// Returns dot indicator metadata (empty when stack holds only 1 card).
    pub fn dot_indicators(&self) -> Vec<StackDotIndicator> {
        if self.cards.len() <= 1 {
            return Vec::new();
        }
        (0..self.cards.len())
            .map(|index| {
                let active = index == self.active_index;
                StackDotIndicator {
                    index,
                    active,
                    opacity: if active { 0.96 } else { 0.34 },
                    diameter_dip: if active { 6.0 } else { 4.5 },
                }
            })
            .collect()
    }
}

// ============================================================================
// Responsive Grid Snap & Non-Overlapping Placement Engine
// ============================================================================

/// Resolved non-overlapping placement for one widget stack slot on a viewport.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedWidgetSlot {
    pub slot_id: String,
    pub active_widget: WidgetId,
    pub card_count: usize,
    pub active_index: usize,
    pub grid_col: usize,
    pub grid_row: usize,
    pub rect: LayoutRect,
    pub dim: OverlapDimState,
    pub dots: Vec<StackDotIndicator>,
}

/// Grid geometry derived strictly from `ResponsiveMetrics`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WidgetGridMetrics {
    pub columns: usize,
    pub cell_w: f32,
    pub row_step_h: f32,
    pub gutter: f32,
    pub origin_x: f32,
    pub origin_y: f32,
    pub max_bottom_y: f32,
    pub max_right_x: f32,
}

impl WidgetGridMetrics {
    pub fn from_responsive(metrics: &ResponsiveMetrics) -> Self {
        let gutter = metrics.widget_gutter.max(8.0);
        let columns = metrics.widget_columns.max(1);
        let max_grid_w = metrics.usable_overlay_w.min(1840.0);
        let max_cell_w =
            ((max_grid_w - gutter * columns.saturating_sub(1) as f32) / columns as f32).max(120.0);
        let cell_w = metrics
            .widget_card_w
            .min(max_cell_w)
            .min(metrics.usable_overlay_w)
            .max(120.0_f32.min(metrics.usable_overlay_w));
        let total_grid_w = cell_w * columns as f32 + gutter * columns.saturating_sub(1) as f32;
        let origin_x =
            (metrics.viewport_w - metrics.safe_margin_x - total_grid_w).max(metrics.safe_margin_x);
        let origin_y = metrics.safe_margin_top;
        let max_bottom_y = (metrics.viewport_h - metrics.dock_height - metrics.safe_margin_bottom)
            .max(origin_y + 120.0);
        let max_right_x = (metrics.viewport_w - metrics.safe_margin_x).max(origin_x + cell_w);
        let row_step_h = ((max_bottom_y - origin_y) * 0.28).clamp(132.0, 210.0);
        Self {
            columns,
            cell_w,
            row_step_h,
            gutter,
            origin_x,
            origin_y,
            max_bottom_y,
            max_right_x,
        }
    }

    /// Snaps an arbitrary DIP coordinate `(x, y)` to the nearest valid `(col, row)`.
    pub fn snap_to_cell(&self, x: f32, y: f32) -> (usize, usize) {
        let pitch_x = (self.cell_w + self.gutter).max(1.0);
        let pitch_y = (self.row_step_h + self.gutter).max(1.0);
        let col = (((x - self.origin_x) / pitch_x).round().max(0.0) as usize)
            .min(self.columns.saturating_sub(1));
        let max_rows = (((self.max_bottom_y - self.origin_y) / pitch_y)
            .floor()
            .max(1.0) as usize)
            .saturating_sub(1);
        let row = (((y - self.origin_y) / pitch_y).round().max(0.0) as usize).min(max_rows);
        (col, row)
    }

    /// Computes exact clamped card dimensions for a slot inside this viewport.
    pub fn clamp_slot_size(
        &self,
        size: WidgetSizeClass,
        metrics: &ResponsiveMetrics,
    ) -> (f32, f32) {
        let (ideal_w, ideal_h) = size.ideal_dip();
        let w = ideal_w
            .min(self.cell_w)
            .min(metrics.usable_overlay_w)
            .max(120.0_f32.min(metrics.usable_overlay_w));
        let max_h = (self.max_bottom_y - self.origin_y).max(100.0);
        let h = ideal_h
            .min(max_h)
            .min(metrics.usable_overlay_h)
            .max(96.0_f32.min(max_h));
        (w.floor(), h.floor())
    }
}

/// Per-profile widget layout set.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProfileWidgetSet {
    pub profile: WidgetProfile,
    pub stacks: Vec<WidgetStack>,
}

impl ProfileWidgetSet {
    pub fn preset(profile: WidgetProfile) -> Self {
        let stacks = match profile {
            WidgetProfile::Default => vec![
                WidgetStack::from_cards(
                    "slot-weather-clock",
                    vec![
                        WidgetId::Pro(ProWidgetKind::WeatherRadar),
                        WidgetId::Pro(ProWidgetKind::WorldClocksScrubber),
                    ],
                    WidgetSizeClass::Medium,
                )
                .unwrap_or_else(|_| {
                    WidgetStack::single(
                        "slot-weather-clock",
                        WidgetId::Pro(ProWidgetKind::WeatherRadar),
                    )
                }),
                WidgetStack::single("slot-agenda", WidgetId::Pro(ProWidgetKind::CloudAgenda)),
                WidgetStack::single("slot-sticky", WidgetId::Pro(ProWidgetKind::StickyNote)),
                WidgetStack::single("slot-focus", WidgetId::Pro(ProWidgetKind::FocusStreak)),
            ],
            WidgetProfile::Coding => vec![
                WidgetStack::from_cards(
                    "slot-dev-pulse",
                    vec![
                        WidgetId::Pro(ProWidgetKind::GithubPulse),
                        WidgetId::Pro(ProWidgetKind::GpuTelemetry),
                        WidgetId::Pro(ProWidgetKind::NetworkNvme),
                    ],
                    WidgetSizeClass::Tall,
                )
                .unwrap_or_else(|_| {
                    WidgetStack::single("slot-dev-pulse", WidgetId::Pro(ProWidgetKind::GithubPulse))
                }),
                WidgetStack::single("slot-gpu", WidgetId::Pro(ProWidgetKind::GpuTelemetry)),
                WidgetStack::single("slot-net-nvme", WidgetId::Pro(ProWidgetKind::NetworkNvme)),
                WidgetStack::single("slot-dev-notes", WidgetId::Pro(ProWidgetKind::StickyNote)),
            ],
            WidgetProfile::Design => vec![
                WidgetStack::single(
                    "slot-design-weather",
                    WidgetId::Pro(ProWidgetKind::WeatherRadar),
                ),
                WidgetStack::single(
                    "slot-design-clocks",
                    WidgetId::Pro(ProWidgetKind::WorldClocksScrubber),
                ),
                WidgetStack::single(
                    "slot-design-notes",
                    WidgetId::Pro(ProWidgetKind::StickyNote),
                ),
            ],
            WidgetProfile::Focus => vec![
                WidgetStack::single("slot-focus-ring", WidgetId::Pro(ProWidgetKind::FocusStreak)),
                WidgetStack::single(
                    "slot-focus-agenda",
                    WidgetId::Pro(ProWidgetKind::CloudAgenda),
                ),
                WidgetStack::single("slot-focus-notes", WidgetId::Pro(ProWidgetKind::StickyNote)),
            ],
            WidgetProfile::Gaming => Vec::new(),
        };
        Self { profile, stacks }
    }
}

/// Serializable state persisted to `%LOCALAPPDATA%\Glint\widgets-v2.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WidgetEngineSnapshot {
    pub license_tier: WidgetLicenseTier,
    pub active_profile: WidgetProfile,
    pub auto_dim: AutoDimConfig,
    pub profiles: BTreeMap<WidgetProfile, ProfileWidgetSet>,
}

/// Stateful controller for Feature #7 Interactive Widget Engine 2.0.
pub struct WidgetEngine2 {
    license_tier: WidgetLicenseTier,
    active_profile: WidgetProfile,
    auto_dim: AutoDimConfig,
    profiles: BTreeMap<WidgetProfile, ProfileWidgetSet>,
    dim_states: BTreeMap<String, OverlapDimState>,
    theme_tokens: ThemeTokens,
    gaming_yielded: bool,
}

impl Default for WidgetEngine2 {
    fn default() -> Self {
        Self::new(WidgetLicenseTier::Pro)
    }
}

impl WidgetEngine2 {
    pub fn new(license_tier: WidgetLicenseTier) -> Self {
        let mut profiles = BTreeMap::new();
        for profile in WidgetProfile::ALL {
            profiles.insert(profile, ProfileWidgetSet::preset(profile));
        }
        Self {
            license_tier,
            active_profile: WidgetProfile::Default,
            auto_dim: AutoDimConfig::default(),
            profiles,
            dim_states: BTreeMap::new(),
            theme_tokens: ThemeTokens::default(),
            gaming_yielded: false,
        }
    }

    pub fn license_tier(&self) -> WidgetLicenseTier {
        self.license_tier
    }

    pub fn set_license_tier(&mut self, tier: WidgetLicenseTier) {
        self.license_tier = tier;
    }

    pub fn active_profile(&self) -> WidgetProfile {
        self.active_profile
    }

    pub fn switch_profile(&mut self, profile: WidgetProfile) {
        self.active_profile = profile;
        self.profiles
            .entry(profile)
            .or_insert_with(|| ProfileWidgetSet::preset(profile));
    }

    pub fn set_gaming_yielded(&mut self, yielded: bool) {
        self.gaming_yielded = yielded;
    }

    pub fn is_yielded(&self) -> bool {
        self.gaming_yielded || self.active_profile.yields_widgets()
    }

    pub fn auto_dim_config(&self) -> AutoDimConfig {
        self.auto_dim
    }

    pub fn set_auto_dim_config(&mut self, config: AutoDimConfig) {
        self.auto_dim = config.sanitized();
    }

    pub fn theme_tokens(&self) -> ThemeTokens {
        self.theme_tokens
    }

    pub fn set_theme_tokens(&mut self, tokens: ThemeTokens) {
        self.theme_tokens = tokens.clamped();
    }

    pub fn active_stacks(&self) -> &[WidgetStack] {
        self.profiles
            .get(&self.active_profile)
            .map_or(&[], |set| set.stacks.as_slice())
    }

    pub fn active_slot_count(&self) -> usize {
        self.active_stacks().len()
    }

    /// Adds a new desktop widget slot to the active profile, enforcing Free/Pro slot limits.
    pub fn add_slot(&mut self, stack: WidgetStack) -> Result<(), String> {
        if stack.slot_id.trim().is_empty() {
            return Err("slot_id must be non-empty".into());
        }
        if stack.cards.is_empty() || stack.cards.len() > MAX_STACK_CARDS {
            return Err(format!("stack must contain 1..={MAX_STACK_CARDS} cards"));
        }
        if !stack.cards.iter().all(WidgetId::is_valid) {
            return Err("stack contains an invalid widget id".into());
        }
        let limit = self.license_tier.max_slots();
        let set = self
            .profiles
            .entry(self.active_profile)
            .or_insert_with(|| ProfileWidgetSet::preset(self.active_profile));
        if set.stacks.iter().any(|s| s.slot_id == stack.slot_id) {
            return Err(format!("duplicate slot_id `{}`", stack.slot_id));
        }
        if let Some(max) = limit {
            if set.stacks.len() >= max {
                return Err(format!(
                    "Free tier allows at most {max} active desktop widget slots (upgrade to Pro for unlimited slots)"
                ));
            }
        }
        set.stacks.push(stack);
        Ok(())
    }

    pub fn remove_slot(&mut self, slot_id: &str) -> bool {
        let Some(set) = self.profiles.get_mut(&self.active_profile) else {
            return false;
        };
        let before = set.stacks.len();
        set.stacks.retain(|s| s.slot_id != slot_id);
        let removed = set.stacks.len() != before;
        if removed {
            self.dim_states.remove(slot_id);
        }
        removed
    }

    pub fn pin_stack(&mut self, index: usize, pinned: bool) -> Result<(), String> {
        let stack = self
            .profiles
            .get_mut(&self.active_profile)
            .and_then(|set| set.stacks.get_mut(index))
            .ok_or("Widget stack changed")?;
        stack.pinned = pinned;
        Ok(())
    }

    pub fn forget_community_card(&mut self, id: &str) {
        for set in self.profiles.values_mut() {
            set.stacks.retain_mut(|stack| {
                stack
                    .cards
                    .retain(|w| !matches!(w,WidgetId::Community(name) if name==id));
                stack.active_index = stack.active_index.min(stack.cards.len().saturating_sub(1));
                !stack.cards.is_empty()
            });
        }
    }

    /// Stacks a second or third widget into an existing slot (`MAX_STACK_CARDS = 3`).
    pub fn stack_widget_into_slot(
        &mut self,
        slot_id: &str,
        widget: WidgetId,
    ) -> Result<usize, String> {
        let set = self
            .profiles
            .get_mut(&self.active_profile)
            .ok_or_else(|| "active profile missing".to_owned())?;
        let slot = set
            .stacks
            .iter_mut()
            .find(|s| s.slot_id == slot_id)
            .ok_or_else(|| format!("widget slot `{slot_id}` not found"))?;
        slot.push_card(widget)?;
        Ok(slot.cards.len())
    }

    /// Cycles the stack at index `slot_index` to its next card.
    pub fn cycle_stack_at(&mut self, slot_index: usize) -> Result<(String, WidgetId), String> {
        let set = self
            .profiles
            .get_mut(&self.active_profile)
            .ok_or_else(|| "active profile missing".to_owned())?;
        let slot = set
            .stacks
            .get_mut(slot_index)
            .ok_or_else(|| format!("widget stack slot {slot_index} out of range"))?;
        let active = slot
            .cycle_next()
            .cloned()
            .ok_or_else(|| "empty widget stack".to_owned())?;
        Ok((slot.slot_id.clone(), active))
    }

    /// Computes non-overlapping, dock-safe, responsive placements for all active slots
    /// across any monitor resolution and DPI (`720p..4K + Ultrawide + Portrait`).
    pub fn layout_for_viewport(
        &self,
        metrics: &ResponsiveMetrics,
        blocked_rects: &[LayoutRect],
    ) -> Vec<PlacedWidgetSlot> {
        if self.is_yielded() {
            return Vec::new();
        }
        let stacks = self.active_stacks();
        if stacks.is_empty() {
            return Vec::new();
        }
        let grid = WidgetGridMetrics::from_responsive(metrics);
        let mut placed: Vec<PlacedWidgetSlot> = Vec::with_capacity(stacks.len());
        let mut occupied: Vec<LayoutRect> = blocked_rects.to_vec();

        // Column-cursor heights track the next free y in each column (upper-right column first!).
        let mut col_next_y = vec![grid.origin_y; grid.columns];
        let col_order: Vec<usize> = (0..grid.columns).rev().collect();

        for stack in stacks {
            let Some(active_widget) = stack.active_widget().cloned() else {
                continue;
            };
            let (card_w, card_h) = grid.clamp_slot_size(stack.size_class, metrics);

            // Build candidate columns: pinned grid column first, then right-to-left scan.
            let mut candidate_cols = Vec::with_capacity(grid.columns + 1);
            if let Some((pinned_col, _)) = stack.grid_cell {
                candidate_cols.push(pinned_col.min(grid.columns - 1));
            }
            for &c in &col_order {
                if !candidate_cols.contains(&c) {
                    candidate_cols.push(c);
                }
            }

            let mut chosen: Option<(usize, usize, LayoutRect)> = None;
            'col_search: for &col in &candidate_cols {
                let col_x = (grid.origin_x + col as f32 * (grid.cell_w + grid.gutter)).clamp(
                    metrics.safe_margin_x,
                    (grid.max_right_x - card_w).max(metrics.safe_margin_x),
                );

                let start_y = if let Some((pc, pr)) = stack.grid_cell {
                    if pc.min(grid.columns - 1) == col {
                        (grid.origin_y + pr as f32 * (grid.row_step_h + grid.gutter))
                            .max(col_next_y[col])
                    } else {
                        col_next_y[col]
                    }
                } else {
                    col_next_y[col]
                };

                let mut y = start_y;
                while y + card_h <= grid.max_bottom_y + 0.5 {
                    let cand = LayoutRect::new(col_x.round(), y.round(), card_w, card_h);
                    let in_safe = metrics.is_non_overlapping(cand.to_box2());
                    let clear_of_others = occupied
                        .iter()
                        .all(|&occ| !cand.intersects_with_gap(occ, grid.gutter * 0.5));
                    if in_safe && clear_of_others {
                        let row = ((y - grid.origin_y) / (grid.row_step_h + grid.gutter))
                            .floor()
                            .max(0.0) as usize;
                        chosen = Some((col, row, cand));
                        break 'col_search;
                    }
                    // Jump cleanly past the lowest conflicting obstacle in this column.
                    let next_y = occupied
                        .iter()
                        .filter(|occ| cand.intersects_with_gap(**occ, grid.gutter * 0.5))
                        .map(|occ| occ.bottom() + grid.gutter)
                        .fold(y + 16.0, f32::max);
                    y = next_y;
                }
            }

            // Fallback fine search across all columns if pinned/cursor skipped an open gap above.
            if chosen.is_none() {
                'fallback: for &col in &col_order {
                    let col_x = (grid.origin_x + col as f32 * (grid.cell_w + grid.gutter)).clamp(
                        metrics.safe_margin_x,
                        (grid.max_right_x - card_w).max(metrics.safe_margin_x),
                    );
                    let mut y = grid.origin_y;
                    while y + card_h <= grid.max_bottom_y + 0.5 {
                        let cand = LayoutRect::new(col_x.round(), y.round(), card_w, card_h);
                        let in_safe = metrics.is_non_overlapping(cand.to_box2());
                        let clear_of_others = occupied
                            .iter()
                            .all(|&occ| !cand.intersects_with_gap(occ, 2.0));
                        if in_safe && clear_of_others {
                            let row = ((y - grid.origin_y) / (grid.row_step_h + grid.gutter))
                                .floor()
                                .max(0.0) as usize;
                            chosen = Some((col, row, cand));
                            break 'fallback;
                        }
                        y += 16.0;
                    }
                }
            }

            if let Some((col, row, rect)) = chosen {
                col_next_y[col] = col_next_y[col].max(rect.bottom() + grid.gutter);
                occupied.push(rect);
                let dim = self
                    .dim_states
                    .get(&stack.slot_id)
                    .copied()
                    .unwrap_or_default();
                placed.push(PlacedWidgetSlot {
                    slot_id: stack.slot_id.clone(),
                    active_widget,
                    card_count: stack.cards.len(),
                    active_index: stack.active_index,
                    grid_col: col,
                    grid_row: row,
                    rect,
                    dim,
                    dots: stack.dot_indicators(),
                });
            }
        }
        placed
    }

    /// Evaluates Sonoma smart auto-dimming against foreground windows and steps animations.
    pub fn update_auto_dim(
        &mut self,
        placed: &[PlacedWidgetSlot],
        foreground_rects: &[LayoutRect],
        showing_desktop: bool,
        dt_secs: f32,
        reduce_motion: bool,
    ) -> bool {
        let mut changed = false;
        let cfg = self.auto_dim;
        for slot in placed {
            let state = self.dim_states.entry(slot.slot_id.clone()).or_default();
            state.evaluate_targets(slot.rect, foreground_rects, showing_desktop, cfg);
            if state.step(dt_secs, cfg, reduce_motion) {
                changed = true;
            }
        }
        if let Some(set) = self.profiles.get_mut(&self.active_profile) {
            for stack in &mut set.stacks {
                if stack.step_scroll(dt_secs, reduce_motion) {
                    changed = true;
                }
            }
        }
        changed
    }

    pub fn dim_state_for(&self, slot_id: &str) -> OverlapDimState {
        self.dim_states.get(slot_id).copied().unwrap_or_default()
    }

    pub fn snapshot(&self) -> WidgetEngineSnapshot {
        WidgetEngineSnapshot {
            license_tier: self.license_tier,
            active_profile: self.active_profile,
            auto_dim: self.auto_dim,
            profiles: self.profiles.clone(),
        }
    }

    pub fn default_config_path() -> PathBuf {
        shell::data_file(WIDGET_ENGINE_CONFIG_FILE)
    }

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        let json = serde_json::to_string_pretty(&self.snapshot())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        write_atomic_bytes(path, json.as_bytes())
    }

    pub fn load_from(path: &Path) -> io::Result<Self> {
        let raw = fs::read_to_string(path)?;
        let snap: WidgetEngineSnapshot = serde_json::from_str(&raw)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let mut engine = Self::new(snap.license_tier);
        engine.active_profile = snap.active_profile;
        engine.auto_dim = snap.auto_dim.sanitized();
        for (profile, set) in snap.profiles {
            engine.profiles.insert(profile, set);
        }
        Ok(engine)
    }
}

pub(crate) fn write_atomic_bytes(path: &Path, data: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing parent directory"))?;
    fs::create_dir_all(parent)?;
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(|_| io::Error::other("randomness unavailable"))?;
    let stem = path.file_name().and_then(|n| n.to_str()).unwrap_or("glint");
    let tmp = parent.join(format!(
        "{stem}.{}.{:016x}.tmp",
        std::process::id(),
        u64::from_le_bytes(nonce)
    ));
    fs::write(&tmp, data)?;
    if fs::rename(&tmp, path).is_ok() {
        return Ok(());
    }
    let res = fs::write(path, data);
    let _ = fs::remove_file(&tmp);
    res
}

fn clamp_finite(val: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if val.is_finite() {
        val.clamp(min, max)
    } else {
        fallback.clamp(min, max)
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sonoma_auto_dimming_exact_overlap_curve_and_multi_window_union() {
        let widget = LayoutRect::new(100.0, 100.0, 200.0, 100.0); // area = 20,000
        let cfg = AutoDimConfig::default();
        let mut dim = OverlapDimState::default();

        // No overlap -> vivid 1.0 opacity and saturation.
        let disjoint = LayoutRect::new(500.0, 500.0, 300.0, 300.0);
        dim.evaluate_targets(widget, &[disjoint], false, cfg);
        assert_eq!(dim.overlap_ratio, 0.0);
        assert!(!dim.is_dimmed);
        assert_eq!(dim.target_opacity, 1.0);
        assert_eq!(dim.target_saturation, 1.0);

        // Partial 25% overlap -> intermediate smooth dimming.
        let quarter = LayoutRect::new(100.0, 100.0, 50.0, 100.0);
        dim.evaluate_targets(widget, &[quarter], false, cfg);
        assert!((dim.overlap_ratio - 0.25).abs() < 1e-4);
        assert!(dim.is_dimmed);
        assert!(dim.target_opacity < 1.0 && dim.target_opacity > cfg.min_opacity);
        assert!(dim.target_saturation < 1.0 && dim.target_saturation > cfg.min_saturation);

        // Heavy overlap (>= 65%) -> clamped cleanly at min_opacity & min_saturation.
        let heavy = LayoutRect::new(80.0, 80.0, 220.0, 120.0);
        dim.evaluate_targets(widget, &[heavy], false, cfg);
        assert!((dim.overlap_ratio - 1.0).abs() < 1e-4);
        assert!((dim.target_opacity - cfg.min_opacity).abs() < 1e-4);
        assert!((dim.target_saturation - cfg.min_saturation).abs() < 1e-4);

        // Two overlapping foreground windows must NOT double-count their shared region!
        let left_half = LayoutRect::new(100.0, 100.0, 120.0, 100.0); // 60%
        let overlapping_band = LayoutRect::new(160.0, 100.0, 100.0, 100.0); // covers x=160..260 -> union x=100..260 = 160px = 80%
        let union_ratio =
            OverlapDimState::overlap_ratio_union(widget, &[left_half, overlapping_band]);
        assert!(
            (union_ratio - 0.80).abs() < 1e-3,
            "expected 0.80 exact union overlap, got {union_ratio}"
        );

        // Smooth animation step converges smoothly without overshoot.
        for _ in 0..40 {
            dim.step(0.032, cfg, false);
        }
        assert!((dim.current_opacity - cfg.min_opacity).abs() < 0.02);

        // Show desktop springs back to vivid 1.0 immediately under reduce_motion.
        dim.evaluate_targets(widget, &[heavy], true, cfg);
        dim.step(0.016, cfg, true);
        assert!(!dim.is_dimmed);
        assert_eq!(dim.current_opacity, 1.0);
        assert_eq!(dim.current_saturation, 1.0);
    }

    #[test]
    fn widget_stack_cycles_three_cards_with_dot_indicators_and_caps_at_three() {
        let mut stack = WidgetStack::single("main", WidgetId::Pro(ProWidgetKind::WeatherRadar));
        assert!(stack.dot_indicators().is_empty());

        stack
            .push_card(WidgetId::Pro(ProWidgetKind::GpuTelemetry))
            .unwrap();
        stack
            .push_card(WidgetId::Pro(ProWidgetKind::GithubPulse))
            .unwrap();
        // 4th card rejected cleanly.
        assert!(stack
            .push_card(WidgetId::Pro(ProWidgetKind::StickyNote))
            .is_err());

        let dots = stack.dot_indicators();
        assert_eq!(dots.len(), 3);
        assert!(dots[0].active && !dots[1].active && !dots[2].active);

        assert_eq!(
            stack.cycle_next(),
            Some(&WidgetId::Pro(ProWidgetKind::GpuTelemetry))
        );
        assert_eq!(stack.active_index, 1);
        assert!(stack.scroll_offset > 0.0);

        assert_eq!(
            stack.handle_wheel_delta(-120),
            Some(&WidgetId::Pro(ProWidgetKind::GithubPulse))
        );
        assert_eq!(
            stack.handle_wheel_delta(-120),
            Some(&WidgetId::Pro(ProWidgetKind::WeatherRadar))
        );
        assert_eq!(
            stack.cycle_prev(),
            Some(&WidgetId::Pro(ProWidgetKind::GithubPulse))
        );

        for _ in 0..40 {
            stack.step_scroll(0.016, false);
        }
        assert_eq!(stack.scroll_offset, 0.0);
    }

    #[test]
    fn profiles_and_license_limits_enforce_free_vs_pro_and_gaming_yield() {
        let mut free_engine = WidgetEngine2::new(WidgetLicenseTier::Free);
        free_engine.switch_profile(WidgetProfile::Default);
        // Default preset starts with 4 slots -> adding 2 more succeeds, 7th fails.
        free_engine
            .add_slot(WidgetStack::single(
                "extra-5",
                WidgetId::Pro(ProWidgetKind::GpuTelemetry),
            ))
            .unwrap();
        free_engine
            .add_slot(WidgetStack::single(
                "extra-6",
                WidgetId::Pro(ProWidgetKind::NetworkNvme),
            ))
            .unwrap();
        assert!(free_engine
            .add_slot(WidgetStack::single("extra-7", WidgetId::Core(0)))
            .is_err());

        // Pro tier allows > 6 slots effortlessly.
        let mut pro_engine = WidgetEngine2::new(WidgetLicenseTier::Pro);
        for i in 0..8 {
            pro_engine
                .add_slot(WidgetStack::single(format!("pro-{i}"), WidgetId::Core(i)))
                .unwrap();
        }
        assert_eq!(pro_engine.active_slot_count(), 12);

        // Gaming profile yields all widgets.
        pro_engine.switch_profile(WidgetProfile::Gaming);
        assert!(pro_engine.is_yielded());
        let metrics = ResponsiveMetrics::for_viewport(1920, 1080, 96);
        assert!(pro_engine.layout_for_viewport(&metrics, &[]).is_empty());

        // Coding profile restores Coding widget set.
        pro_engine.switch_profile(WidgetProfile::Coding);
        assert!(!pro_engine.is_yielded());
        let placed = pro_engine.layout_for_viewport(&metrics, &[]);
        assert_eq!(placed.len(), 4);
    }

    #[test]
    fn responsive_widget_grid_guarantees_zero_overlap_across_all_9_viewport_profiles() {
        let profiles = [
            ("1280x720@100%", 1280u32, 720u32, 96u32),
            ("1366x768@100%", 1366, 768, 96),
            ("1920x1080@100%", 1920, 1080, 96),
            ("1920x1080@125%", 1920, 1080, 120),
            ("2560x1440@150%", 2560, 1440, 144),
            ("3440x1440 Ultrawide", 3440, 1440, 96),
            ("3840x2160@200%", 3840, 2160, 192),
            ("1080x1920 Portrait@100%", 1080, 1920, 96),
            ("1080x1920 Portrait@150%", 1080, 1920, 144),
        ];

        let mut engine = WidgetEngine2::new(WidgetLicenseTier::Pro);
        engine.switch_profile(WidgetProfile::Coding);
        engine
            .add_slot(WidgetStack::single(
                "slot-extra-weather",
                WidgetId::Pro(ProWidgetKind::WeatherRadar),
            ))
            .unwrap();
        engine
            .add_slot(WidgetStack::single(
                "slot-extra-focus",
                WidgetId::Pro(ProWidgetKind::FocusStreak),
            ))
            .unwrap();

        for (label, w, h, dpi) in profiles {
            let m = ResponsiveMetrics::for_viewport(w, h, dpi);
            let placed = engine.layout_for_viewport(&m, &[]);
            assert!(!placed.is_empty(), "{label} must place widgets");
            for (i, a) in placed.iter().enumerate() {
                assert!(
                    m.is_non_overlapping(a.rect.to_box2()),
                    "{label} slot `{}` clipped or overlapped dock: {:?}",
                    a.slot_id,
                    a.rect
                );
                for b in &placed[i + 1..] {
                    assert!(
                        a.rect.intersection(b.rect).is_none(),
                        "{label} slots `{}` and `{}` overlapped: {:?} vs {:?}",
                        a.slot_id,
                        b.slot_id,
                        a.rect,
                        b.rect
                    );
                }
            }
            let grid = WidgetGridMetrics::from_responsive(&m);
            let snapped = grid.snap_to_cell(grid.origin_x + 40.0, grid.origin_y + 40.0);
            assert!(snapped.0 < grid.columns, "{label} invalid snap col");
        }
    }
}
