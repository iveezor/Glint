//! Feature #4: Smart Window Tiling, Visual Snap Zones & Context Workspace Profiles.
//!
//! Pure native Rust + Win32/DWM engine providing:
//! - Curated preset layouts (`Halves`, `Coding 58/42 Split`, `Ultrawide Thirds`,
//!   `Focus Center`, `Portrait Vertical Stack`) plus validated custom JSON zone layouts.
//! - Exact `12px` DPI-scaled outer and inner gaps computed from `ResponsiveMetrics`,
//!   guaranteed zero overlap and zero dock collision across every monitor and DPI.
//! - Pixel-exact Win32 window placement via `DwmGetWindowAttribute(DWMWA_EXTENDED_FRAME_BOUNDS)`
//!   invisible drop-shadow compensation + batched `BeginDeferWindowPos`/`DeferWindowPos`/
//!   `EndDeferWindowPos` with mixed-DPI 2nd-pass verification.
//! - Shift-drag & top-edge pill snap zone hit-testing with critically damped spring-animated
//!   Nightfall glass preview bounds.
//! - Context Workspace Profiles (`Coding`, `Design`, `Focus`, `Gaming`) binding layout zones,
//!   audio output, DDC/CI brightness, widget sets, and Gaming Auto-Yield state with atomic JSON
//!   persistence.

use crate::{
    paint::{b, Box2},
    screens::Monitor,
    shell,
    theme_studio::{MaterialFamily, ResponsiveMetrics, ThemeTokens, ViewportClass},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    ffi::c_void,
    fmt, fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicIsize, Ordering},
};
use windows::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS},
    UI::{
        Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK},
        HiDpi::{GetDpiForSystem, GetDpiForWindow},
        Input::KeyboardAndMouse::{GetAsyncKeyState, VK_SHIFT},
        WindowsAndMessaging::{
            BeginDeferWindowPos, DeferWindowPos, EndDeferWindowPos, GetWindowRect, IsIconic,
            IsWindow, IsZoomed, ShowWindow, EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZESTART,
            SWP_NOACTIVATE, SWP_NOZORDER, SW_RESTORE, WINEVENT_OUTOFCONTEXT,
            WINEVENT_SKIPOWNPROCESS,
        },
    },
};

pub const WORKSPACE_PROFILES_SCHEMA_VERSION: u32 = 1;
pub const WORKSPACE_PROFILES_FILENAME: &str = "workspace-profiles.json";
pub const DEFAULT_OUTER_GAP_DIP: f32 = 12.0;
pub const DEFAULT_INNER_GAP_DIP: f32 = 12.0;
pub const DEFAULT_ZONE_RADIUS_DIP: f32 = 20.0;
const MAX_LAYOUT_JSON_BYTES: usize = 128 * 1024;
const MAX_SHADOW_INSET_PX: i32 = 64;

/// Physical-pixel screen rectangle matching Win32 `RECT` semantics (`[left, right) × [top, bottom)`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PixelRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl PixelRect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub const fn from_xywh(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self {
            left: x,
            top: y,
            right: x.saturating_add(w),
            bottom: y.saturating_add(h),
        }
    }

    pub const fn width(self) -> i32 {
        self.right.saturating_sub(self.left)
    }

    pub const fn height(self) -> i32 {
        self.bottom.saturating_sub(self.top)
    }

    pub const fn is_valid(self) -> bool {
        self.right > self.left && self.bottom > self.top
    }

    pub const fn contains_point(self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    pub const fn overlaps(self, other: Self) -> bool {
        self.left < other.right
            && other.left < self.right
            && self.top < other.bottom
            && other.top < self.bottom
    }

    /// Converts a virtual-screen pixel rect into monitor-local DIPs relative to `(origin_x, origin_y)`.
    pub fn to_local_dip(self, origin_x: i32, origin_y: i32, dpi_scale: f32) -> Box2 {
        let s = dpi_scale.max(0.25);
        b(
            (self.left - origin_x) as f32 / s,
            (self.top - origin_y) as f32 / s,
            self.width().max(0) as f32 / s,
            self.height().max(0) as f32 / s,
        )
    }

    /// Converts monitor-local DIPs to virtual-screen physical pixels.
    pub fn from_local_dip(rect: Box2, origin_x: i32, origin_y: i32, dpi_scale: f32) -> Self {
        let s = dpi_scale.max(0.25);
        let left = origin_x + (rect.x * s).round() as i32;
        let top = origin_y + (rect.y * s).round() as i32;
        let right = origin_x + ((rect.x + rect.w) * s).round() as i32;
        let bottom = origin_y + ((rect.y + rect.h) * s).round() as i32;
        Self {
            left,
            top,
            right,
            bottom,
        }
    }
}

impl From<RECT> for PixelRect {
    fn from(r: RECT) -> Self {
        Self {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
}

impl From<PixelRect> for RECT {
    fn from(r: PixelRect) -> Self {
        Self {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
}

/// Invisible Win32 drop-shadow resize borders surrounding a window's visible DWM frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShadowInsets {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ShadowInsets {
    pub const ZERO: Self = Self {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };

    /// Computes invisible shadow insets from `GetWindowRect` (`window_rect`) and
    /// `DwmGetWindowAttribute(DWMWA_EXTENDED_FRAME_BOUNDS)` (`visible_frame`).
    pub fn from_rects(window_rect: PixelRect, visible_frame: PixelRect) -> Self {
        if !window_rect.is_valid() || !visible_frame.is_valid() {
            return Self::ZERO;
        }
        Self {
            left: (visible_frame.left - window_rect.left).clamp(0, MAX_SHADOW_INSET_PX),
            top: (visible_frame.top - window_rect.top).clamp(0, MAX_SHADOW_INSET_PX),
            right: (window_rect.right - visible_frame.right).clamp(0, MAX_SHADOW_INSET_PX),
            bottom: (window_rect.bottom - visible_frame.bottom).clamp(0, MAX_SHADOW_INSET_PX),
        }
    }

    /// Scales shadow insets proportionally when moving a window across mixed-DPI monitors.
    pub fn scale_for_dpi(self, src_dpi: u32, dst_dpi: u32) -> Self {
        let src = src_dpi.max(48) as f32;
        let dst = dst_dpi.max(48) as f32;
        if (src - dst).abs() < f32::EPSILON {
            return self;
        }
        let ratio = dst / src;
        let scale = |v: i32| {
            ((v as f32) * ratio)
                .round()
                .clamp(0.0, MAX_SHADOW_INSET_PX as f32) as i32
        };
        Self {
            left: scale(self.left),
            top: scale(self.top),
            right: scale(self.right),
            bottom: scale(self.bottom),
        }
    }

    /// Expands a desired visible target rect by `insets` so the visible DWM frame lands pixel-exact.
    pub const fn compensate(self, desired_visible: PixelRect) -> PixelRect {
        PixelRect {
            left: desired_visible.left.saturating_sub(self.left),
            top: desired_visible.top.saturating_sub(self.top),
            right: desired_visible.right.saturating_add(self.right),
            bottom: desired_visible.bottom.saturating_add(self.bottom),
        }
    }

    /// Recovers the visible DWM frame from a raw Win32 outer window rect.
    pub const fn visible_frame_of(self, raw_window_rect: PixelRect) -> PixelRect {
        PixelRect {
            left: raw_window_rect.left.saturating_add(self.left),
            top: raw_window_rect.top.saturating_add(self.top),
            right: raw_window_rect.right.saturating_sub(self.right),
            bottom: raw_window_rect.bottom.saturating_sub(self.bottom),
        }
    }
}

/// Queries live Win32 invisible DWM border insets for `hwnd`.
pub fn query_shadow_insets(hwnd: HWND) -> ShadowInsets {
    if hwnd.0.is_null() {
        return ShadowInsets::ZERO;
    }
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return ShadowInsets::ZERO;
        }
        let mut win_rect = RECT::default();
        if GetWindowRect(hwnd, &mut win_rect).is_err() {
            return ShadowInsets::ZERO;
        }
        let mut ext_rect = RECT::default();
        let res = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut ext_rect as *mut RECT).cast::<c_void>(),
            size_of::<RECT>() as u32,
        );
        if res.is_err() {
            return ShadowInsets::ZERO;
        }
        ShadowInsets::from_rects(win_rect.into(), ext_rect.into())
    }
}

/// Queries the visible DWM frame rectangle (falling back to `GetWindowRect`).
pub fn query_visible_frame(hwnd: HWND) -> Option<PixelRect> {
    if hwnd.0.is_null() {
        return None;
    }
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return None;
        }
        let mut ext_rect = RECT::default();
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut ext_rect as *mut RECT).cast::<c_void>(),
            size_of::<RECT>() as u32,
        )
        .is_ok()
        {
            let pr = PixelRect::from(ext_rect);
            if pr.is_valid() {
                return Some(pr);
            }
        }
        let mut win_rect = RECT::default();
        GetWindowRect(hwnd, &mut win_rect)
            .ok()
            .map(|()| PixelRect::from(win_rect))
            .filter(|r| r.is_valid())
    }
}

/// Curated built-in Smart Tiling layout presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutPreset {
    Halves,
    Coding5842,
    UltrawideThirds,
    FocusCenter,
    PortraitVerticalStack,
}

impl LayoutPreset {
    pub const ALL: [Self; 5] = [
        Self::Halves,
        Self::Coding5842,
        Self::UltrawideThirds,
        Self::FocusCenter,
        Self::PortraitVerticalStack,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Halves => "halves",
            Self::Coding5842 => "coding-58-42",
            Self::UltrawideThirds => "ultrawide-thirds",
            Self::FocusCenter => "focus-center",
            Self::PortraitVerticalStack => "portrait-vertical-stack",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Halves => "Halves",
            Self::Coding5842 => "Coding 58/42 Split",
            Self::UltrawideThirds => "Ultrawide Thirds",
            Self::FocusCenter => "Focus Center",
            Self::PortraitVerticalStack => "Portrait Vertical Stack",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        let needle = id.trim();
        Self::ALL
            .into_iter()
            .find(|p| p.id().eq_ignore_ascii_case(needle))
    }

    /// Selects the highest-ergonomics preset automatically for a given `ViewportClass`.
    pub const fn recommended_for(class: ViewportClass) -> Self {
        match class {
            ViewportClass::Compact => Self::Halves,
            ViewportClass::Standard => Self::Coding5842,
            ViewportClass::Ultrawide => Self::UltrawideThirds,
            ViewportClass::Portrait => Self::PortraitVerticalStack,
        }
    }

    pub fn to_layout(self) -> ZoneLayout {
        let zones = match self {
            Self::Halves => vec![
                NormalizedZone::new("left", "Left Half", 0.0, 0.0, 0.5, 1.0, Some(1)),
                NormalizedZone::new("right", "Right Half", 0.5, 0.0, 0.5, 1.0, Some(2)),
            ],
            Self::Coding5842 => vec![
                NormalizedZone::new("primary", "IDE (58%)", 0.0, 0.0, 0.58, 1.0, Some(1)),
                NormalizedZone::new("top-right", "Browser (42%)", 0.58, 0.0, 0.42, 0.55, Some(2)),
                NormalizedZone::new(
                    "bottom-right",
                    "Terminal (42%)",
                    0.58,
                    0.55,
                    0.42,
                    0.45,
                    Some(3),
                ),
            ],
            Self::UltrawideThirds => vec![
                NormalizedZone::new(
                    "left-third",
                    "Left Third",
                    0.0,
                    0.0,
                    1.0 / 3.0,
                    1.0,
                    Some(1),
                ),
                NormalizedZone::new(
                    "center-third",
                    "Center Third",
                    1.0 / 3.0,
                    0.0,
                    1.0 / 3.0,
                    1.0,
                    Some(2),
                ),
                NormalizedZone::new(
                    "right-third",
                    "Right Third",
                    2.0 / 3.0,
                    0.0,
                    1.0 / 3.0,
                    1.0,
                    Some(3),
                ),
            ],
            Self::FocusCenter => vec![
                NormalizedZone::new("left-rail", "Reference Rail", 0.0, 0.0, 0.22, 1.0, Some(1)),
                NormalizedZone::new("center", "Focus Center", 0.22, 0.0, 0.56, 1.0, Some(2)),
                NormalizedZone::new("right-rail", "Notes Rail", 0.78, 0.0, 0.22, 1.0, Some(3)),
            ],
            Self::PortraitVerticalStack => vec![
                NormalizedZone::new("top", "Top Stack", 0.0, 0.0, 1.0, 0.34, Some(1)),
                NormalizedZone::new("middle", "Middle Stack", 0.0, 0.34, 1.0, 0.34, Some(2)),
                NormalizedZone::new("bottom", "Bottom Stack", 0.0, 0.68, 1.0, 0.32, Some(3)),
            ],
        };
        ZoneLayout {
            id: self.id().to_owned(),
            name: self.display_name().to_owned(),
            preset: Some(self),
            outer_gap_dip: DEFAULT_OUTER_GAP_DIP,
            inner_gap_dip: DEFAULT_INNER_GAP_DIP,
            corner_radius_dip: DEFAULT_ZONE_RADIUS_DIP,
            zones,
        }
    }
}

/// Resolution-independent normalized zone inside `[0.0..=1.0] × [0.0..=1.0]`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NormalizedZone {
    pub id: String,
    pub label: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut_digit: Option<u8>,
}

impl NormalizedZone {
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        shortcut_digit: Option<u8>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            x,
            y,
            w,
            h,
            shortcut_digit,
        }
    }
}

/// Serializable zone grid definition (preset or custom JSON).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ZoneLayout {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<LayoutPreset>,
    #[serde(default = "default_gap")]
    pub outer_gap_dip: f32,
    #[serde(default = "default_gap")]
    pub inner_gap_dip: f32,
    #[serde(default = "default_zone_radius")]
    pub corner_radius_dip: f32,
    pub zones: Vec<NormalizedZone>,
}

fn default_gap() -> f32 {
    DEFAULT_OUTER_GAP_DIP
}

fn default_zone_radius() -> f32 {
    DEFAULT_ZONE_RADIUS_DIP
}

#[derive(Clone, Debug, PartialEq)]
pub enum TilingError {
    PayloadTooLarge(usize),
    InvalidJson(String),
    InvalidField(&'static str),
    EmptyZones,
    DuplicateZoneId(String),
    InvalidZoneBounds(String),
    OverlappingZones(String, String),
    UnknownProfile(String),
    UnknownZone(String),
    Io(String),
}

impl fmt::Display for TilingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PayloadTooLarge(n) => write!(f, "tiling JSON payload too large ({n} bytes)"),
            Self::InvalidJson(e) => write!(f, "invalid tiling JSON: {e}"),
            Self::InvalidField(field) => write!(f, "invalid tiling field `{field}`"),
            Self::EmptyZones => write!(f, "zone layout must define at least one zone"),
            Self::DuplicateZoneId(id) => write!(f, "duplicate zone id `{id}`"),
            Self::InvalidZoneBounds(id) => write!(f, "invalid normalized bounds for zone `{id}`"),
            Self::OverlappingZones(a, b) => write!(f, "zones `{a}` and `{b}` overlap"),
            Self::UnknownProfile(id) => write!(f, "unknown workspace profile `{id}`"),
            Self::UnknownZone(id) => write!(f, "unknown snap zone `{id}`"),
            Self::Io(e) => write!(f, "tiling I/O error: {e}"),
        }
    }
}

impl std::error::Error for TilingError {}

impl ZoneLayout {
    pub fn validate(&self) -> Result<(), TilingError> {
        if self.id.trim().is_empty() || self.id.len() > 64 {
            return Err(TilingError::InvalidField("id"));
        }
        if self.name.trim().is_empty() || self.name.chars().count() > 64 {
            return Err(TilingError::InvalidField("name"));
        }
        if !self.outer_gap_dip.is_finite() || !(0.0..=64.0).contains(&self.outer_gap_dip) {
            return Err(TilingError::InvalidField("outer_gap_dip"));
        }
        if !self.inner_gap_dip.is_finite() || !(0.0..=64.0).contains(&self.inner_gap_dip) {
            return Err(TilingError::InvalidField("inner_gap_dip"));
        }
        if !self.corner_radius_dip.is_finite() || !(0.0..=48.0).contains(&self.corner_radius_dip) {
            return Err(TilingError::InvalidField("corner_radius_dip"));
        }
        if self.zones.is_empty() || self.zones.len() > 24 {
            return Err(TilingError::EmptyZones);
        }
        let mut ids = HashSet::with_capacity(self.zones.len());
        const EPS: f32 = 0.002;
        for z in &self.zones {
            if z.id.trim().is_empty() || z.id.len() > 48 {
                return Err(TilingError::InvalidField("zone.id"));
            }
            if !ids.insert(z.id.to_ascii_lowercase()) {
                return Err(TilingError::DuplicateZoneId(z.id.clone()));
            }
            let finite = z.x.is_finite() && z.y.is_finite() && z.w.is_finite() && z.h.is_finite();
            if !finite
                || z.x < -EPS
                || z.y < -EPS
                || z.w < 0.05
                || z.h < 0.05
                || z.x + z.w > 1.0 + EPS
                || z.y + z.h > 1.0 + EPS
            {
                return Err(TilingError::InvalidZoneBounds(z.id.clone()));
            }
        }
        for i in 0..self.zones.len() {
            let a = &self.zones[i];
            for b_zone in &self.zones[i + 1..] {
                let ox = (a.x + a.w).min(b_zone.x + b_zone.w) - a.x.max(b_zone.x);
                let oy = (a.y + a.h).min(b_zone.y + b_zone.h) - a.y.max(b_zone.y);
                if ox > EPS && oy > EPS {
                    return Err(TilingError::OverlappingZones(
                        a.id.clone(),
                        b_zone.id.clone(),
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn to_json_pretty(&self) -> Result<String, TilingError> {
        self.validate()?;
        serde_json::to_string_pretty(self).map_err(|e| TilingError::InvalidJson(e.to_string()))
    }

    pub fn from_json(raw: &str) -> Result<Self, TilingError> {
        if raw.len() > MAX_LAYOUT_JSON_BYTES {
            return Err(TilingError::PayloadTooLarge(raw.len()));
        }
        let parsed: Self =
            serde_json::from_str(raw).map_err(|e| TilingError::InvalidJson(e.to_string()))?;
        parsed.validate()?;
        Ok(parsed)
    }
}

/// Physical & logical monitor canvas used to compute pixel-exact tiling rectangles.
#[derive(Clone, Debug, PartialEq)]
pub struct MonitorCanvas {
    pub monitor_id: String,
    /// Full physical monitor rectangle in virtual-screen coordinates.
    pub bounds: PixelRect,
    /// Usable physical tiling area excluding the bottom Glint dock band.
    pub work_area: PixelRect,
    pub dpi: u32,
    pub metrics: ResponsiveMetrics,
}

impl MonitorCanvas {
    /// Builds a monitor canvas directly from `ResponsiveMetrics` and a virtual-screen origin.
    pub fn from_metrics(metrics: ResponsiveMetrics, origin_x: i32, origin_y: i32) -> Self {
        let bounds = PixelRect::from_xywh(
            origin_x,
            origin_y,
            metrics.width_px as i32,
            metrics.height_px as i32,
        );
        let dock_px = (metrics.dock_height * metrics.dpi_scale).ceil() as i32;
        let work_bottom = (bounds.bottom - dock_px).max(bounds.top + 64);
        let work_area = PixelRect::new(bounds.left, bounds.top, bounds.right, work_bottom);
        Self {
            monitor_id: format!("{}x{}@{}", metrics.width_px, metrics.height_px, metrics.dpi),
            bounds,
            work_area,
            dpi: metrics.dpi,
            metrics,
        }
    }

    /// Builds a monitor canvas from a live discovered Win32 `Monitor`.
    pub fn from_monitor(monitor: &Monitor) -> Self {
        let metrics = ResponsiveMetrics::for_monitor(monitor);
        let bounds = PixelRect::from(monitor.bounds);
        let dock_px = (metrics.dock_height * metrics.dpi_scale).ceil() as i32;
        let raw_work = PixelRect::from(monitor.work);
        let work_bottom = raw_work
            .bottom
            .min(bounds.bottom - dock_px)
            .max(bounds.top + 64);
        let work_area = PixelRect::new(raw_work.left, raw_work.top, raw_work.right, work_bottom);
        Self {
            monitor_id: monitor.id.clone(),
            bounds,
            work_area,
            dpi: monitor.dpi,
            metrics,
        }
    }

    pub fn dpi_scale(&self) -> f32 {
        self.metrics.dpi_scale
    }
}

/// Concrete resolved snap zone with both monitor-local DIP geometry and exact physical pixel rect.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedZone {
    pub id: String,
    pub label: String,
    pub shortcut_digit: Option<u8>,
    pub dip_rect: Box2,
    pub pixel_rect: PixelRect,
    pub corner_radius_dip: f32,
    pub dimension_badge: String,
}

/// Resolves normalized zones onto `canvas` with mathematically exact DPI-scaled outer/inner gaps.
///
/// Adjacent zones sharing a normalized edge `t in (0, 1)` are guaranteed to have an exact
/// `inner_gap_px = round(inner_gap_dip * dpi_scale)` pixel gap with zero rounding drift, and all
/// outer edges sit at exact `outer_gap_px = round(outer_gap_dip * dpi_scale)` from `canvas.work_area`.
pub fn resolve_zones(
    layout: &ZoneLayout,
    canvas: &MonitorCanvas,
    tokens: Option<&ThemeTokens>,
) -> Vec<ResolvedZone> {
    let scale = canvas.dpi_scale();
    let outer_px = (layout.outer_gap_dip.clamp(0.0, 64.0) * scale).round() as i32;
    let inner_px = (layout.inner_gap_dip.clamp(0.0, 64.0) * scale).round() as i32;

    let inner_l = canvas.work_area.left + outer_px;
    let inner_t = canvas.work_area.top + outer_px;
    let inner_r = (canvas.work_area.right - outer_px).max(inner_l + 32);
    let inner_b = (canvas.work_area.bottom - outer_px).max(inner_t + 32);
    let inner_w = inner_r - inner_l;
    let inner_h = inner_b - inner_t;

    let span_w = (inner_w + inner_px) as f32;
    let span_h = (inner_h + inner_px) as f32;

    let radius = tokens.map_or(layout.corner_radius_dip, |t| {
        t.scaled_radius(layout.corner_radius_dip)
    });

    layout
        .zones
        .iter()
        .map(|z| {
            let nx0 = z.x.clamp(0.0, 1.0);
            let ny0 = z.y.clamp(0.0, 1.0);
            let nx1 = (z.x + z.w).clamp(nx0, 1.0);
            let ny1 = (z.y + z.h).clamp(ny0, 1.0);

            let left = if nx0 <= 0.0005 {
                inner_l
            } else {
                inner_l + (nx0 * span_w).round() as i32
            };
            let right = if nx1 >= 0.9995 {
                inner_r
            } else {
                (inner_l + (nx1 * span_w).round() as i32 - inner_px).max(left + 16)
            };
            let top = if ny0 <= 0.0005 {
                inner_t
            } else {
                inner_t + (ny0 * span_h).round() as i32
            };
            let bottom = if ny1 >= 0.9995 {
                inner_b
            } else {
                (inner_t + (ny1 * span_h).round() as i32 - inner_px).max(top + 16)
            };

            let pixel_rect = PixelRect::new(left, top, right, bottom);
            let dip_rect = pixel_rect.to_local_dip(canvas.bounds.left, canvas.bounds.top, scale);
            let dimension_badge = format!("{} × {}", pixel_rect.width(), pixel_rect.height());
            ResolvedZone {
                id: z.id.clone(),
                label: z.label.clone(),
                shortcut_digit: z.shortcut_digit,
                dip_rect,
                pixel_rect,
                corner_radius_dip: radius,
                dimension_badge,
            }
        })
        .collect()
}

// ============================================================================
// Batched Win32 Pixel-Exact Window Placement + Mixed-DPI Verification
// ============================================================================

/// Placement request targeting an exact visible DWM frame rectangle on a specific monitor DPI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowPlacementRequest {
    pub hwnd: isize,
    pub target_visible: PixelRect,
    pub target_dpi: u32,
    pub activate: bool,
}

/// Result of placing a single window inside a batched `DeferWindowPos` commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlacementOutcome {
    pub hwnd: isize,
    pub applied_rect: PixelRect,
    pub shadow_insets: ShadowInsets,
    pub dpi_corrected: bool,
    pub succeeded: bool,
}

/// Computes the exact Win32 outer placement rectangle accounting for shadow borders and DPI transition.
pub fn compute_compensated_placement(
    target_visible: PixelRect,
    current_insets: ShadowInsets,
    src_dpi: u32,
    target_dpi: u32,
) -> (PixelRect, ShadowInsets) {
    let scaled = current_insets.scale_for_dpi(src_dpi, target_dpi);
    (scaled.compensate(target_visible), scaled)
}

/// Atomically snaps one or more windows using `BeginDeferWindowPos`/`DeferWindowPos`/`EndDeferWindowPos`
/// with `DWMWA_EXTENDED_FRAME_BOUNDS` invisible shadow compensation and mixed-DPI 2nd-pass correction.
pub fn snap_windows_batched(requests: &[WindowPlacementRequest]) -> Vec<PlacementOutcome> {
    if requests.is_empty() {
        return Vec::new();
    }

    struct Prepared {
        idx: usize,
        hwnd: HWND,
        req: WindowPlacementRequest,
        src_dpi: u32,
        compensated: PixelRect,
        insets: ShadowInsets,
    }

    let mut outcomes: Vec<PlacementOutcome> = requests
        .iter()
        .map(|req| PlacementOutcome {
            hwnd: req.hwnd,
            applied_rect: req.target_visible,
            shadow_insets: ShadowInsets::ZERO,
            dpi_corrected: false,
            succeeded: false,
        })
        .collect();

    let mut prepared = Vec::with_capacity(requests.len());
    unsafe {
        let sys_dpi = GetDpiForSystem().max(96);
        for (idx, req) in requests.iter().enumerate() {
            if req.hwnd == 0 || !req.target_visible.is_valid() {
                continue;
            }
            let hwnd = HWND(req.hwnd as *mut c_void);
            if !IsWindow(Some(hwnd)).as_bool() {
                continue;
            }
            if IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let src_dpi = match GetDpiForWindow(hwnd) {
                0 => sys_dpi,
                d => d,
            };
            let current_insets = query_shadow_insets(hwnd);
            let target_dpi = if req.target_dpi == 0 {
                src_dpi
            } else {
                req.target_dpi
            };
            let (compensated, insets) = compute_compensated_placement(
                req.target_visible,
                current_insets,
                src_dpi,
                target_dpi,
            );
            outcomes[idx].applied_rect = compensated;
            outcomes[idx].shadow_insets = insets;
            prepared.push(Prepared {
                idx,
                hwnd,
                req: *req,
                src_dpi,
                compensated,
                insets,
            });
        }

        if prepared.is_empty() {
            return outcomes;
        }

        // Pass 1: single atomic BeginDeferWindowPos / DeferWindowPos / EndDeferWindowPos batch.
        if let Ok(mut hdwp) = BeginDeferWindowPos(prepared.len() as i32) {
            let mut batch_ok = true;
            for item in &prepared {
                let mut flags = SWP_NOZORDER;
                if !item.req.activate {
                    flags |= SWP_NOACTIVATE;
                }
                match DeferWindowPos(
                    hdwp,
                    item.hwnd,
                    None,
                    item.compensated.left,
                    item.compensated.top,
                    item.compensated.width(),
                    item.compensated.height(),
                    flags,
                ) {
                    Ok(next) => hdwp = next,
                    Err(_) => {
                        batch_ok = false;
                        break;
                    }
                }
            }
            if batch_ok && EndDeferWindowPos(hdwp).is_ok() {
                for item in &prepared {
                    outcomes[item.idx].succeeded = true;
                }
            }
        }

        // Pass 2: verify visible DWM frame after DPI transitions and batch-correct any >=1px delta.
        let mut corrections: Vec<(usize, HWND, PixelRect, ShadowInsets, bool)> = Vec::new();
        for item in &prepared {
            if !outcomes[item.idx].succeeded {
                continue;
            }
            let post_dpi = GetDpiForWindow(item.hwnd);
            let crossed_dpi = post_dpi != 0 && post_dpi != item.src_dpi;
            let Some(actual_vis) = query_visible_frame(item.hwnd) else {
                continue;
            };
            let dl = (actual_vis.left - item.req.target_visible.left).abs();
            let dt = (actual_vis.top - item.req.target_visible.top).abs();
            let dr = (actual_vis.right - item.req.target_visible.right).abs();
            let db = (actual_vis.bottom - item.req.target_visible.bottom).abs();
            if crossed_dpi || dl > 1 || dt > 1 || dr > 1 || db > 1 {
                let updated_insets = query_shadow_insets(item.hwnd);
                let corrected = updated_insets.compensate(item.req.target_visible);
                if corrected != item.compensated {
                    corrections.push((
                        item.idx,
                        item.hwnd,
                        corrected,
                        updated_insets,
                        item.req.activate,
                    ));
                }
            }
        }

        if !corrections.is_empty() {
            if let Ok(mut hdwp) = BeginDeferWindowPos(corrections.len() as i32) {
                let mut ok = true;
                for &(_, hwnd, rect, _, activate) in &corrections {
                    let mut flags = SWP_NOZORDER;
                    if !activate {
                        flags |= SWP_NOACTIVATE;
                    }
                    match DeferWindowPos(
                        hdwp,
                        hwnd,
                        None,
                        rect.left,
                        rect.top,
                        rect.width(),
                        rect.height(),
                        flags,
                    ) {
                        Ok(next) => hdwp = next,
                        Err(_) => {
                            ok = false;
                            break;
                        }
                    }
                }
                if ok && EndDeferWindowPos(hdwp).is_ok() {
                    for &(idx, _, rect, insets, _) in &corrections {
                        outcomes[idx].applied_rect = rect;
                        outcomes[idx].shadow_insets = insets;
                        outcomes[idx].dpi_corrected = true;
                    }
                }
            }
        }
    }

    // A successful DeferWindowPos batch can still be adjusted by the target
    // application's minimum size constraints. Verify the final visible frame.
    for item in prepared {
        let result = &mut outcomes[item.idx];
        result.succeeded &= query_visible_frame(item.hwnd)
            .is_some_and(|actual| placement_matches(actual, item.req.target_visible));
    }
    outcomes
}

fn placement_matches(actual: PixelRect, target: PixelRect) -> bool {
    actual.left.abs_diff(target.left) <= 2
        && actual.top.abs_diff(target.top) <= 2
        && actual.right.abs_diff(target.right) <= 2
        && actual.bottom.abs_diff(target.bottom) <= 2
}

#[test]
fn placement_tolerates_rounding_but_rejects_a_clamped_window() {
    let target = PixelRect::new(-1200, 0, -400, 1024);
    assert!(placement_matches(
        PixelRect::new(-1199, 0, -402, 1024),
        target
    ));
    assert!(!placement_matches(
        PixelRect::new(-1200, 0, -260, 1024),
        target
    ));
}

/// Convenience helper snapping a single window into a resolved zone.
pub fn snap_window_to_zone(hwnd: HWND, zone: &ResolvedZone, target_dpi: u32) -> PlacementOutcome {
    let req = WindowPlacementRequest {
        hwnd: hwnd.0 as isize,
        target_visible: zone.pixel_rect,
        target_dpi,
        activate: false,
    };
    snap_windows_batched(&[req])
        .into_iter()
        .next()
        .unwrap_or(PlacementOutcome {
            hwnd: req.hwnd,
            applied_rect: zone.pixel_rect,
            shadow_insets: ShadowInsets::ZERO,
            dpi_corrected: false,
            succeeded: false,
        })
}

// ============================================================================
// Lightweight Out-Of-Context WinEvent Drag Detector
// ============================================================================

static DRAG_ACTIVE: AtomicBool = AtomicBool::new(false);
static DRAG_HWND: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn move_size_win_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if id_object != 0 {
        return;
    }
    match event {
        EVENT_SYSTEM_MOVESIZESTART => {
            DRAG_HWND.store(hwnd.0 as isize, Ordering::Release);
            DRAG_ACTIVE.store(true, Ordering::Release);
        }
        EVENT_SYSTEM_MOVESIZEEND => {
            DRAG_ACTIVE.store(false, Ordering::Release);
            DRAG_HWND.store(0, Ordering::Release);
        }
        _ => {}
    }
}

/// RAII Win32 `EVENT_SYSTEM_MOVESIZESTART / END` hook detecting window drags with zero DLL injection.
pub struct SnapDragHook {
    hook: HWINEVENTHOOK,
}

impl SnapDragHook {
    pub fn install() -> Option<Self> {
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_MOVESIZESTART,
                EVENT_SYSTEM_MOVESIZEEND,
                None,
                Some(move_size_win_event),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        if hook.is_invalid() {
            None
        } else {
            Some(Self { hook })
        }
    }

    pub fn active_drag_hwnd() -> Option<isize> {
        if DRAG_ACTIVE.load(Ordering::Acquire) {
            let h = DRAG_HWND.load(Ordering::Acquire);
            (h != 0).then_some(h)
        } else {
            None
        }
    }

    pub fn is_shift_held() -> bool {
        unsafe { (GetAsyncKeyState(i32::from(VK_SHIFT.0)) as u16 & 0x8000) != 0 }
    }
}

impl Drop for SnapDragHook {
    fn drop(&mut self) {
        if !self.hook.is_invalid() {
            unsafe {
                let _ = UnhookWinEvent(self.hook);
            }
            self.hook = HWINEVENTHOOK::default();
        }
    }
}

// ============================================================================
// Shift-Drag / Top-Edge Snap Overlay & Spring-Animated Nightfall Preview
// ============================================================================

/// Critically damped 1D spring (zero overshoot, ~160ms settle matching Nightfall motion).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpringScalar {
    pub value: f32,
    pub velocity: f32,
}

impl SpringScalar {
    pub const fn new(value: f32) -> Self {
        Self {
            value,
            velocity: 0.0,
        }
    }

    /// Advances the spring toward `target` over `dt_secs` using an exact closed-form
    /// critically damped analytical solution (unconditionally stable for any frame delta!).
    pub fn step(&mut self, target: f32, omega: f32, dt_secs: f32) -> f32 {
        let dt = dt_secs.clamp(0.0, 0.25);
        if dt <= 0.0 || omega <= 0.0 {
            return self.value;
        }
        let disp = self.value - target;
        let exp = (-omega * dt).exp();
        let next_disp = (disp + (self.velocity + omega * disp) * dt) * exp;
        let next_vel = (self.velocity - (self.velocity + omega * disp) * omega * dt) * exp;
        self.value = target + next_disp;
        self.velocity = next_vel;
        if (self.value - target).abs() < 0.05 && self.velocity.abs() < 0.25 {
            self.value = target;
            self.velocity = 0.0;
        }
        self.value
    }
}

/// Critically damped 4-channel rectangle spring for gliding Nightfall snap preview frames.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpringRect {
    pub x: SpringScalar,
    pub y: SpringScalar,
    pub w: SpringScalar,
    pub h: SpringScalar,
}

impl SpringRect {
    pub const fn from_box(rect: Box2) -> Self {
        Self {
            x: SpringScalar::new(rect.x),
            y: SpringScalar::new(rect.y),
            w: SpringScalar::new(rect.w),
            h: SpringScalar::new(rect.h),
        }
    }

    pub fn current(&self) -> Box2 {
        b(
            self.x.value,
            self.y.value,
            self.w.value.max(1.0),
            self.h.value.max(1.0),
        )
    }

    pub fn step(&mut self, target: Box2, omega: f32, dt_secs: f32) -> Box2 {
        b(
            self.x.step(target.x, omega, dt_secs),
            self.y.step(target.y, omega, dt_secs),
            self.w.step(target.w, omega, dt_secs).max(1.0),
            self.h.step(target.h, omega, dt_secs).max(1.0),
        )
    }

    pub fn snap_to(&mut self, target: Box2) {
        *self = Self::from_box(target);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapTrigger {
    None,
    ShiftDrag,
    TopEdgePill,
    Keyboard,
}

/// Computes the sleek top-center snap trigger pill rectangle in monitor-local DIPs.
pub fn top_edge_pill_rect(metrics: &ResponsiveMetrics) -> Box2 {
    let w = (metrics.viewport_w * 0.20)
        .clamp(180.0, 280.0)
        .min(metrics.usable_overlay_w);
    let h = 28.0;
    let x = ((metrics.viewport_w - w) * 0.5).round();
    let y = 8.0;
    b(x, y, w, h)
}

/// Frame snapshot consumed by the Direct2D/Composition snap overlay renderer.
#[derive(Clone, Debug, PartialEq)]
pub struct SnapOverlayFrame {
    pub active: bool,
    pub trigger: SnapTrigger,
    pub overlay_alpha: f32,
    pub top_pill_rect: Box2,
    pub top_pill_bloom: f32,
    pub hovered_zone_id: Option<String>,
    pub preview_rect: Option<Box2>,
    pub preview_alpha: f32,
    pub preview_corner_radius: f32,
    pub preview_badge: Option<String>,
    pub preview_fill_argb: u32,
    pub preview_rim_argb: u32,
    pub zones: Vec<ResolvedZone>,
}

/// Stateful controller for interactive Shift-drag & top-edge snap zone overlays.
#[derive(Clone, Debug)]
pub struct SnapOverlayController {
    dragging_hwnd: Option<isize>,
    trigger: SnapTrigger,
    overlay_alpha: SpringScalar,
    top_pill_bloom: SpringScalar,
    preview_alpha: SpringScalar,
    preview_spring: Option<SpringRect>,
    hovered_zone_id: Option<String>,
    top_pill_rect: Box2,
    zones: Vec<ResolvedZone>,
    preview_fill_argb: u32,
    preview_rim_argb: u32,
}

impl Default for SnapOverlayController {
    fn default() -> Self {
        let tokens = MaterialFamily::NightfallObsidian.default_tokens();
        Self {
            dragging_hwnd: None,
            trigger: SnapTrigger::None,
            overlay_alpha: SpringScalar::new(0.0),
            top_pill_bloom: SpringScalar::new(0.0),
            preview_alpha: SpringScalar::new(0.0),
            preview_spring: None,
            hovered_zone_id: None,
            top_pill_rect: b(0.0, 8.0, 220.0, 28.0),
            zones: Vec::new(),
            preview_fill_argb: (0x38 << 24) | (tokens.palette.accent_primary & 0x00ff_ffff),
            preview_rim_argb: tokens.optics.prism_tint,
        }
    }
}

impl SnapOverlayController {
    pub fn begin_drag(
        &mut self,
        hwnd: isize,
        canvas: &MonitorCanvas,
        layout: &ZoneLayout,
        tokens: Option<&ThemeTokens>,
    ) {
        self.dragging_hwnd = Some(hwnd);
        self.trigger = SnapTrigger::None;
        self.hovered_zone_id = None;
        self.preview_spring = None;
        self.top_pill_rect = top_edge_pill_rect(&canvas.metrics);
        self.zones = resolve_zones(layout, canvas, tokens);
        if let Some(t) = tokens {
            self.preview_fill_argb = (0x38 << 24) | (t.palette.accent_primary & 0x00ff_ffff);
            self.preview_rim_argb = t.optics.prism_tint;
        }
    }

    pub fn is_dragging(&self) -> bool {
        self.dragging_hwnd.is_some()
    }

    pub fn dragging_hwnd(&self) -> Option<isize> {
        self.dragging_hwnd
    }

    pub fn hit_test_zone(&self, cursor_dip: (f32, f32)) -> Option<&ResolvedZone> {
        let (x, y) = cursor_dip;
        self.zones.iter().find(|z| z.dip_rect.has(x, y))
    }

    /// Updates trigger activation, hit-testing, and spring-animated Nightfall glass preview bounds.
    pub fn update_drag(
        &mut self,
        cursor_dip: (f32, f32),
        shift_held: bool,
        dt_secs: f32,
    ) -> SnapOverlayFrame {
        const OMEGA_RECT: f32 = 24.0;
        const OMEGA_ALPHA: f32 = 20.0;

        let (cx, cy) = cursor_dip;
        let top_hit_band = b(
            (self.top_pill_rect.x - 40.0).max(0.0),
            0.0,
            self.top_pill_rect.w + 80.0,
            self.top_pill_rect.y + self.top_pill_rect.h + 14.0,
        );
        let in_top_edge = self.dragging_hwnd.is_some() && top_hit_band.has(cx, cy);

        if self.dragging_hwnd.is_some() {
            if shift_held {
                self.trigger = SnapTrigger::ShiftDrag;
            } else if in_top_edge {
                self.trigger = SnapTrigger::TopEdgePill;
            } else if self.trigger == SnapTrigger::ShiftDrag {
                // Releasing Shift dismisses Shift-drag mode cleanly.
                self.trigger = SnapTrigger::None;
            }
        } else {
            self.trigger = SnapTrigger::None;
        }

        let overlay_active = self.trigger != SnapTrigger::None;
        let overlay_alpha = self
            .overlay_alpha
            .step(if overlay_active { 1.0 } else { 0.0 }, OMEGA_ALPHA, dt_secs)
            .clamp(0.0, 1.0);
        let top_pill_bloom = self
            .top_pill_bloom
            .step(if in_top_edge { 1.0 } else { 0.0 }, OMEGA_ALPHA, dt_secs)
            .clamp(0.0, 1.0);

        let hovered = if overlay_active {
            self.hit_test_zone(cursor_dip).cloned()
        } else {
            None
        };
        self.hovered_zone_id = hovered.as_ref().map(|z| z.id.clone());

        let (preview_rect, preview_badge, preview_corner_radius) = if let Some(zone) = hovered {
            let spring = self
                .preview_spring
                .get_or_insert_with(|| SpringRect::from_box(zone.dip_rect));
            let animated = spring.step(zone.dip_rect, OMEGA_RECT, dt_secs);
            (
                Some(animated),
                Some(zone.dimension_badge),
                zone.corner_radius_dip,
            )
        } else {
            let existing = self.preview_spring.map(|s| s.current());
            (existing, None, DEFAULT_ZONE_RADIUS_DIP)
        };

        let preview_alpha = self
            .preview_alpha
            .step(
                if self.hovered_zone_id.is_some() {
                    1.0
                } else {
                    0.0
                },
                OMEGA_ALPHA,
                dt_secs,
            )
            .clamp(0.0, 1.0);

        SnapOverlayFrame {
            active: overlay_active,
            trigger: self.trigger,
            overlay_alpha,
            top_pill_rect: self.top_pill_rect,
            top_pill_bloom,
            hovered_zone_id: self.hovered_zone_id.clone(),
            preview_rect,
            preview_alpha,
            preview_corner_radius,
            preview_badge,
            preview_fill_argb: self.preview_fill_argb,
            preview_rim_argb: self.preview_rim_argb,
            zones: self.zones.clone(),
        }
    }

    /// Finishes the active drag; returns the hovered `ResolvedZone` when `commit` is true.
    pub fn end_drag(&mut self, commit: bool) -> Option<ResolvedZone> {
        let chosen = if commit && self.trigger != SnapTrigger::None {
            self.hovered_zone_id
                .as_deref()
                .and_then(|id| self.zones.iter().find(|z| z.id == id))
                .cloned()
        } else {
            None
        };
        self.dragging_hwnd = None;
        self.trigger = SnapTrigger::None;
        self.hovered_zone_id = None;
        self.preview_spring = None;
        self.overlay_alpha = SpringScalar::new(0.0);
        self.preview_alpha = SpringScalar::new(0.0);
        self.top_pill_bloom = SpringScalar::new(0.0);
        chosen
    }
}

// ============================================================================
// Context Workspace Profiles (`Coding`, `Design`, `Focus`, `Gaming`)
// ============================================================================

/// Binds an application executable to a specific layout zone inside a Workspace Profile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZoneWindowAssignment {
    pub zone_id: String,
    pub app_exe: String,
    pub app_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_path: Option<String>,
    #[serde(default)]
    pub monitor_index: usize,
}

/// Complete Context Workspace Profile bundling layout, window assignments, hardware & widget rules.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceProfile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub layout_id: String,
    #[serde(default)]
    pub window_assignments: Vec<ZoneWindowAssignment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor_brightness_pct: Option<u8>,
    #[serde(default)]
    pub widget_set: Vec<String>,
    #[serde(default)]
    pub hide_widgets: bool,
    #[serde(default)]
    pub gaming_auto_yield: bool,
    #[serde(default)]
    pub hdr_preferred: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_family: Option<String>,
}

impl WorkspaceProfile {
    pub fn built_in_defaults() -> Vec<Self> {
        vec![
            Self {
                id: "coding".into(),
                name: "Coding".into(),
                description: "IDE 58% Left, Browser Top-Right, Terminal Bottom-Right + Headphones"
                    .into(),
                layout_id: LayoutPreset::Coding5842.id().into(),
                window_assignments: vec![
                    ZoneWindowAssignment {
                        zone_id: "primary".into(),
                        app_exe: "code".into(),
                        app_label: "Visual Studio Code".into(),
                        launch_path: None,
                        monitor_index: 0,
                    },
                    ZoneWindowAssignment {
                        zone_id: "top-right".into(),
                        app_exe: "chrome".into(),
                        app_label: "Browser".into(),
                        launch_path: None,
                        monitor_index: 0,
                    },
                    ZoneWindowAssignment {
                        zone_id: "bottom-right".into(),
                        app_exe: "windowsterminal".into(),
                        app_label: "Windows Terminal".into(),
                        launch_path: None,
                        monitor_index: 0,
                    },
                ],
                audio_device_id: Some("Headphones".into()),
                monitor_brightness_pct: Some(75),
                widget_set: vec![
                    "github_pulse".into(),
                    "telemetry_pro".into(),
                    "today_tasks".into(),
                ],
                hide_widgets: false,
                gaming_auto_yield: false,
                hdr_preferred: false,
                theme_family: Some(MaterialFamily::NightfallObsidian.id().into()),
            },
            Self {
                id: "design".into(),
                name: "Design".into(),
                description:
                    "Focus Center canvas with side references, color-accurate 90% luminance".into(),
                layout_id: LayoutPreset::FocusCenter.id().into(),
                window_assignments: vec![
                    ZoneWindowAssignment {
                        zone_id: "center".into(),
                        app_exe: "figma".into(),
                        app_label: "Figma".into(),
                        launch_path: None,
                        monitor_index: 0,
                    },
                    ZoneWindowAssignment {
                        zone_id: "left-rail".into(),
                        app_exe: "explorer".into(),
                        app_label: "Assets".into(),
                        launch_path: None,
                        monitor_index: 0,
                    },
                    ZoneWindowAssignment {
                        zone_id: "right-rail".into(),
                        app_exe: "notion".into(),
                        app_label: "Design Spec".into(),
                        launch_path: None,
                        monitor_index: 0,
                    },
                ],
                audio_device_id: Some("Studio Monitors".into()),
                monitor_brightness_pct: Some(90),
                widget_set: vec!["calendar_agenda".into(), "sticky_note".into()],
                hide_widgets: false,
                gaming_auto_yield: false,
                hdr_preferred: true,
                theme_family: Some(MaterialFamily::LiquidGlass.id().into()),
            },
            Self {
                id: "focus".into(),
                name: "Focus".into(),
                description: "Calm centered deep-work zone, dimmed display & streak widgets".into(),
                layout_id: LayoutPreset::FocusCenter.id().into(),
                window_assignments: vec![ZoneWindowAssignment {
                    zone_id: "center".into(),
                    app_exe: "obsidian".into(),
                    app_label: "Notes".into(),
                    launch_path: None,
                    monitor_index: 0,
                }],
                audio_device_id: Some("Headphones".into()),
                monitor_brightness_pct: Some(65),
                widget_set: vec!["focus_streak".into(), "today_tasks".into()],
                hide_widgets: false,
                gaming_auto_yield: false,
                hdr_preferred: false,
                theme_family: Some(MaterialFamily::WarmSlate.id().into()),
            },
            Self {
                id: "gaming".into(),
                name: "Gaming".into(),
                description: "Speakers output, hidden widgets, HDR brightness & 0% GPU Auto-Yield"
                    .into(),
                layout_id: LayoutPreset::Halves.id().into(),
                window_assignments: vec![
                    ZoneWindowAssignment {
                        zone_id: "left".into(),
                        app_exe: "steam".into(),
                        app_label: "Steam".into(),
                        launch_path: None,
                        monitor_index: 0,
                    },
                    ZoneWindowAssignment {
                        zone_id: "right".into(),
                        app_exe: "discord".into(),
                        app_label: "Discord".into(),
                        launch_path: None,
                        monitor_index: 0,
                    },
                ],
                audio_device_id: Some("Speakers".into()),
                monitor_brightness_pct: Some(100),
                widget_set: Vec::new(),
                hide_widgets: true,
                gaming_auto_yield: true,
                hdr_preferred: true,
                theme_family: Some(MaterialFamily::OledPureBlack.id().into()),
            },
        ]
    }
}

/// Persistent JSON container storing active profile, custom layouts, and all Workspace Profiles.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceProfileStore {
    #[serde(default = "default_profile_schema_version")]
    pub schema_version: u32,
    #[serde(default = "default_active_profile_id")]
    pub active_profile_id: String,
    #[serde(default)]
    pub custom_layouts: Vec<ZoneLayout>,
    #[serde(default = "WorkspaceProfile::built_in_defaults")]
    pub profiles: Vec<WorkspaceProfile>,
}

fn default_profile_schema_version() -> u32 {
    WORKSPACE_PROFILES_SCHEMA_VERSION
}

fn default_active_profile_id() -> String {
    "coding".into()
}

impl Default for WorkspaceProfileStore {
    fn default() -> Self {
        Self {
            schema_version: WORKSPACE_PROFILES_SCHEMA_VERSION,
            active_profile_id: default_active_profile_id(),
            custom_layouts: Vec::new(),
            profiles: WorkspaceProfile::built_in_defaults(),
        }
    }
}

impl WorkspaceProfileStore {
    pub fn default_path() -> PathBuf {
        shell::data_file(WORKSPACE_PROFILES_FILENAME)
    }

    pub fn load() -> Self {
        Self::load_from(&Self::default_path()).unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), TilingError> {
        self.save_to(&Self::default_path())
    }

    pub fn load_from(path: &Path) -> Result<Self, TilingError> {
        let raw = fs::read_to_string(path).map_err(|e| TilingError::Io(e.to_string()))?;
        let store: Self =
            serde_json::from_str(&raw).map_err(|e| TilingError::InvalidJson(e.to_string()))?;
        for layout in &store.custom_layouts {
            layout.validate()?;
        }
        Ok(store)
    }

    pub fn save_to(&self, path: &Path) -> Result<(), TilingError> {
        for layout in &self.custom_layouts {
            layout.validate()?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| TilingError::InvalidJson(e.to_string()))?;
        write_atomic(path, json.as_bytes()).map_err(|e| TilingError::Io(e.to_string()))
    }

    pub fn layout_by_id(&self, id: &str) -> Option<ZoneLayout> {
        if let Some(custom) = self
            .custom_layouts
            .iter()
            .find(|l| l.id.eq_ignore_ascii_case(id.trim()))
        {
            return Some(custom.clone());
        }
        LayoutPreset::from_id(id).map(LayoutPreset::to_layout)
    }

    pub fn upsert_custom_layout(&mut self, layout: ZoneLayout) -> Result<(), TilingError> {
        layout.validate()?;
        if let Some(existing) = self
            .custom_layouts
            .iter_mut()
            .find(|l| l.id.eq_ignore_ascii_case(&layout.id))
        {
            *existing = layout;
        } else {
            self.custom_layouts.push(layout);
        }
        Ok(())
    }

    pub fn profile(&self, id: &str) -> Option<&WorkspaceProfile> {
        let needle = id.trim();
        self.profiles
            .iter()
            .find(|p| p.id.eq_ignore_ascii_case(needle) || p.name.eq_ignore_ascii_case(needle))
    }

    pub fn upsert_profile(&mut self, mut profile: WorkspaceProfile) -> Result<(), TilingError> {
        if profile.id.trim().is_empty() || profile.name.trim().is_empty() {
            return Err(TilingError::InvalidField("profile"));
        }
        if let Some(pct) = profile.monitor_brightness_pct {
            profile.monitor_brightness_pct = Some(pct.min(100));
        }
        if let Some(existing) = self
            .profiles
            .iter_mut()
            .find(|p| p.id.eq_ignore_ascii_case(&profile.id))
        {
            *existing = profile;
        } else {
            self.profiles.push(profile);
        }
        Ok(())
    }
}

/// Lightweight open-window descriptor matched against `WorkspaceProfile::window_assignments`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenWindowRef {
    pub hwnd: isize,
    pub exe: String,
    pub title: String,
}

/// Complete deterministic execution plan produced when switching Context Workspace Profiles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileActivationPlan {
    pub profile_id: String,
    pub profile_name: String,
    pub layout_id: String,
    pub placements: Vec<WindowPlacementRequest>,
    pub unmatched_assignments: Vec<ZoneWindowAssignment>,
    pub target_audio_device: Option<String>,
    pub target_brightness_pct: Option<u8>,
    pub widget_set: Vec<String>,
    pub hide_widgets: bool,
    pub gaming_auto_yield: bool,
    pub hdr_preferred: bool,
}

/// High-level Feature #4 controller owned by `WindowMgrEngine`.
#[derive(Clone, Debug)]
pub struct TilingManager {
    pub store: WorkspaceProfileStore,
    pub overlay: SnapOverlayController,
    pub active_layout_id: String,
    pub enabled: bool,
}

impl Default for TilingManager {
    fn default() -> Self {
        Self::new(WorkspaceProfileStore::default())
    }
}

impl TilingManager {
    pub fn new(store: WorkspaceProfileStore) -> Self {
        let active_layout_id = store
            .profile(&store.active_profile_id)
            .map(|p| p.layout_id.clone())
            .unwrap_or_else(|| LayoutPreset::Coding5842.id().to_owned());
        Self {
            store,
            overlay: SnapOverlayController::default(),
            active_layout_id,
            enabled: true,
        }
    }

    pub fn load_or_default() -> Self {
        Self::new(WorkspaceProfileStore::load())
    }

    pub fn active_layout(&self, class: ViewportClass) -> ZoneLayout {
        self.store
            .layout_by_id(&self.active_layout_id)
            .unwrap_or_else(|| LayoutPreset::recommended_for(class).to_layout())
    }

    pub fn set_active_layout(&mut self, layout_id: &str) -> Result<ZoneLayout, TilingError> {
        let layout = self
            .store
            .layout_by_id(layout_id)
            .ok_or_else(|| TilingError::UnknownZone(layout_id.to_owned()))?;
        self.active_layout_id = layout.id.clone();
        Ok(layout)
    }

    pub fn resolve_zones_for(
        &self,
        canvas: &MonitorCanvas,
        tokens: Option<&ThemeTokens>,
    ) -> Vec<ResolvedZone> {
        let layout = self.active_layout(canvas.metrics.class);
        resolve_zones(&layout, canvas, tokens)
    }

    /// Resolves a zone by ID or 1-based shortcut index (e.g. `"primary"`, `"left"`, `"1"`).
    pub fn find_zone(&self, zone_key: &str, canvas: &MonitorCanvas) -> Option<ResolvedZone> {
        let zones = self.resolve_zones_for(canvas, None);
        let needle = zone_key.trim();
        if let Some(z) = zones
            .iter()
            .find(|z| z.id.eq_ignore_ascii_case(needle) || z.label.eq_ignore_ascii_case(needle))
        {
            return Some(z.clone());
        }
        if let Ok(digit) = needle.parse::<u8>() {
            if let Some(z) = zones.iter().find(|z| z.shortcut_digit == Some(digit)) {
                return Some(z.clone());
            }
            if digit > 0 && (digit as usize) <= zones.len() {
                return Some(zones[(digit - 1) as usize].clone());
            }
        }
        None
    }

    /// Computes a full multi-monitor activation plan for `profile_id` matching open windows.
    pub fn plan_profile_activation(
        &mut self,
        profile_id: &str,
        monitors: &[MonitorCanvas],
        open_windows: &[OpenWindowRef],
    ) -> Result<ProfileActivationPlan, TilingError> {
        let profile = self
            .store
            .profile(profile_id)
            .cloned()
            .ok_or_else(|| TilingError::UnknownProfile(profile_id.to_owned()))?;

        self.store.active_profile_id = profile.id.clone();
        self.active_layout_id = profile.layout_id.clone();

        let fallback_canvas =
            MonitorCanvas::from_metrics(ResponsiveMetrics::for_viewport(1920, 1080, 96), 0, 0);
        let mut placements = Vec::new();
        let mut unmatched_assignments = Vec::new();
        let mut claimed_hwnds: HashSet<isize> = HashSet::new();

        for assign in &profile.window_assignments {
            let canvas = monitors
                .get(assign.monitor_index)
                .or_else(|| monitors.first())
                .unwrap_or(&fallback_canvas);
            let layout = self
                .store
                .layout_by_id(&profile.layout_id)
                .unwrap_or_else(|| LayoutPreset::recommended_for(canvas.metrics.class).to_layout());
            let resolved = resolve_zones(&layout, canvas, None);
            let Some(zone) = resolved
                .iter()
                .find(|z| z.id.eq_ignore_ascii_case(&assign.zone_id))
            else {
                unmatched_assignments.push(assign.clone());
                continue;
            };

            let target_exe = normalize_exe_stem(&assign.app_exe);
            let matched_win = open_windows.iter().find(|w| {
                !claimed_hwnds.contains(&w.hwnd) && normalize_exe_stem(&w.exe) == target_exe
            });
            if let Some(win) = matched_win {
                claimed_hwnds.insert(win.hwnd);
                placements.push(WindowPlacementRequest {
                    hwnd: win.hwnd,
                    target_visible: zone.pixel_rect,
                    target_dpi: canvas.dpi,
                    activate: false,
                });
            } else {
                unmatched_assignments.push(assign.clone());
            }
        }

        Ok(ProfileActivationPlan {
            profile_id: profile.id,
            profile_name: profile.name,
            layout_id: profile.layout_id,
            placements,
            unmatched_assignments,
            target_audio_device: profile.audio_device_id,
            target_brightness_pct: profile.monitor_brightness_pct,
            widget_set: profile.widget_set,
            hide_widgets: profile.hide_widgets,
            gaming_auto_yield: profile.gaming_auto_yield,
            hdr_preferred: profile.hdr_preferred,
        })
    }
}

fn normalize_exe_stem(raw: &str) -> String {
    raw.trim()
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .trim_end_matches(".exe")
        .to_owned()
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let Some(parent) = path.parent() else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid path"));
    };
    fs::create_dir_all(parent)?;
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(|_| io::Error::other("randomness unavailable"))?;
    let stem = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("profiles");
    let tmp = parent.join(format!(
        "{stem}.{}.{:016x}.tmp",
        std::process::id(),
        u64::from_le_bytes(nonce)
    ));
    fs::write(&tmp, bytes)?;
    if fs::rename(&tmp, path).is_ok() {
        return Ok(());
    }
    let res = fs::write(path, bytes);
    let _ = fs::remove_file(&tmp);
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_NINE_VIEWPORTS: [(&str, u32, u32, u32); 9] = [
        ("1280x720@100%", 1280, 720, 96),
        ("1366x768@100%", 1366, 768, 96),
        ("1920x1080@100%", 1920, 1080, 96),
        ("1920x1080@125%", 1920, 1080, 120),
        ("2560x1440@150%", 2560, 1440, 144),
        ("3440x1440 Ultrawide", 3440, 1440, 96),
        ("3840x2160@200%", 3840, 2160, 192),
        ("1080x1920 Portrait@100%", 1080, 1920, 96),
        ("1080x1920 Portrait@150%", 1080, 1920, 144),
    ];

    #[test]
    fn dwm_shadow_compensation_math_is_pixel_exact_across_mixed_dpis() {
        // Typical Windows 11 96-DPI window with 7px left/right/bottom invisible resize borders.
        let win_rect = PixelRect::new(93, 100, 1007, 707);
        let vis_frame = PixelRect::new(100, 100, 1000, 700);
        let insets = ShadowInsets::from_rects(win_rect, vis_frame);
        assert_eq!(
            insets,
            ShadowInsets {
                left: 7,
                top: 0,
                right: 7,
                bottom: 7,
            }
        );

        let desired = PixelRect::new(12, 12, 954, 1004);
        let compensated = insets.compensate(desired);
        assert_eq!(compensated, PixelRect::new(5, 12, 961, 1011));
        assert_eq!(insets.visible_frame_of(compensated), desired);

        // Moving from 96 DPI (100%) to 144 DPI (150%) scales 7px shadows to 11px.
        let (mixed_rect, mixed_insets) = compute_compensated_placement(desired, insets, 96, 144);
        assert_eq!(mixed_insets.left, 11);
        assert_eq!(mixed_insets.right, 11);
        assert_eq!(mixed_insets.bottom, 11);
        assert_eq!(mixed_insets.top, 0);
        assert_eq!(mixed_insets.visible_frame_of(mixed_rect), desired);
    }

    #[test]
    fn all_presets_satisfy_exact_12px_dpi_gaps_and_zero_overlap_across_all_9_viewports() {
        for (label, w, h, dpi) in ALL_NINE_VIEWPORTS {
            let metrics = ResponsiveMetrics::for_viewport(w, h, dpi);
            let canvas = MonitorCanvas::from_metrics(metrics, -1920, 120);
            let expected_gap_px = (12.0 * metrics.dpi_scale).round() as i32;

            for preset in LayoutPreset::ALL {
                let layout = preset.to_layout();
                layout
                    .validate()
                    .unwrap_or_else(|e| panic!("{preset:?} invalid: {e}"));
                let zones = resolve_zones(&layout, &canvas, None);
                assert_eq!(zones.len(), layout.zones.len(), "{label} {preset:?}");

                for (i, z) in zones.iter().enumerate() {
                    assert!(z.pixel_rect.is_valid(), "{label} {preset:?} zone {}", z.id);
                    assert!(
                        z.pixel_rect.left >= canvas.work_area.left + expected_gap_px
                            && z.pixel_rect.top >= canvas.work_area.top + expected_gap_px
                            && z.pixel_rect.right <= canvas.work_area.right - expected_gap_px
                            && z.pixel_rect.bottom <= canvas.work_area.bottom - expected_gap_px,
                        "{label} {preset:?} zone {} violated outer gap: {:?} vs work {:?}",
                        z.id,
                        z.pixel_rect,
                        canvas.work_area
                    );
                    assert!(
                        metrics.is_non_overlapping(z.dip_rect),
                        "{label} {preset:?} zone {} overlapped dock or viewport: {:?}",
                        z.id,
                        z.dip_rect
                    );
                    for other in &zones[i + 1..] {
                        assert!(
                            !z.pixel_rect.overlaps(other.pixel_rect),
                            "{label} {preset:?} zones {} and {} overlapped",
                            z.id,
                            other.id
                        );
                    }
                }

                // Verify exact inner gap pixel accuracy on adjacent edges!
                match preset {
                    LayoutPreset::Halves => {
                        assert_eq!(
                            zones[1].pixel_rect.left - zones[0].pixel_rect.right,
                            expected_gap_px,
                            "{label} Halves inner gap"
                        );
                        assert_eq!(
                            zones[0].pixel_rect.left - canvas.work_area.left,
                            expected_gap_px
                        );
                        assert_eq!(
                            canvas.work_area.right - zones[1].pixel_rect.right,
                            expected_gap_px
                        );
                    }
                    LayoutPreset::Coding5842 => {
                        assert_eq!(
                            zones[1].pixel_rect.left - zones[0].pixel_rect.right,
                            expected_gap_px,
                            "{label} Coding5842 horizontal inner gap"
                        );
                        assert_eq!(
                            zones[2].pixel_rect.top - zones[1].pixel_rect.bottom,
                            expected_gap_px,
                            "{label} Coding5842 vertical inner gap"
                        );
                    }
                    LayoutPreset::UltrawideThirds => {
                        assert_eq!(
                            zones[1].pixel_rect.left - zones[0].pixel_rect.right,
                            expected_gap_px,
                            "{label} Thirds gap 0-1"
                        );
                        assert_eq!(
                            zones[2].pixel_rect.left - zones[1].pixel_rect.right,
                            expected_gap_px,
                            "{label} Thirds gap 1-2"
                        );
                    }
                    LayoutPreset::FocusCenter => {
                        assert_eq!(
                            zones[1].pixel_rect.left - zones[0].pixel_rect.right,
                            expected_gap_px
                        );
                        assert_eq!(
                            zones[2].pixel_rect.left - zones[1].pixel_rect.right,
                            expected_gap_px
                        );
                    }
                    LayoutPreset::PortraitVerticalStack => {
                        assert_eq!(
                            zones[1].pixel_rect.top - zones[0].pixel_rect.bottom,
                            expected_gap_px
                        );
                        assert_eq!(
                            zones[2].pixel_rect.top - zones[1].pixel_rect.bottom,
                            expected_gap_px
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn custom_json_layout_validates_and_rejects_overlaps() {
        let custom = ZoneLayout {
            id: "quad-grid".into(),
            name: "Quad Grid".into(),
            preset: None,
            outer_gap_dip: 12.0,
            inner_gap_dip: 12.0,
            corner_radius_dip: 20.0,
            zones: vec![
                NormalizedZone::new("tl", "Top Left", 0.0, 0.0, 0.5, 0.5, Some(1)),
                NormalizedZone::new("tr", "Top Right", 0.5, 0.0, 0.5, 0.5, Some(2)),
                NormalizedZone::new("bl", "Bottom Left", 0.0, 0.5, 0.5, 0.5, Some(3)),
                NormalizedZone::new("br", "Bottom Right", 0.5, 0.5, 0.5, 0.5, Some(4)),
            ],
        };
        let json = custom.to_json_pretty().unwrap();
        let parsed = ZoneLayout::from_json(&json).unwrap();
        assert_eq!(parsed, custom);

        let mut bad = custom;
        bad.zones[1].x = 0.4; // overlaps tl
        assert!(matches!(
            bad.validate(),
            Err(TilingError::OverlappingZones(_, _))
        ));
    }

    #[test]
    fn shift_drag_top_edge_and_spring_preview_glide_smoothly_without_overshoot() {
        let metrics = ResponsiveMetrics::for_viewport(1920, 1080, 96);
        let canvas = MonitorCanvas::from_metrics(metrics, 0, 0);
        let layout = LayoutPreset::Coding5842.to_layout();
        let mut ctrl = SnapOverlayController::default();

        ctrl.begin_drag(0x1234, &canvas, &layout, None);
        // Without Shift and outside top edge, overlay remains hidden.
        let idle = ctrl.update_drag((400.0, 400.0), false, 0.016);
        assert!(!idle.active);
        assert!(idle.hovered_zone_id.is_none());

        // Holding Shift activates overlay and highlights IDE zone.
        let shift_frame = ctrl.update_drag((400.0, 400.0), true, 0.016);
        assert!(shift_frame.active);
        assert_eq!(shift_frame.trigger, SnapTrigger::ShiftDrag);
        assert_eq!(shift_frame.hovered_zone_id.as_deref(), Some("primary"));
        assert!(shift_frame.preview_rect.is_some());
        let first_x = shift_frame.preview_rect.unwrap().x;

        // Gliding cursor to top-right browser zone springs smoothly without overshooting target.
        let target_right = shift_frame.zones[1].dip_rect;
        let mut last_x = first_x;
        for _ in 0..30 {
            let f = ctrl.update_drag((target_right.x + 80.0, target_right.y + 80.0), true, 0.016);
            let cur_x = f.preview_rect.unwrap().x;
            assert!(
                cur_x >= last_x - 0.01,
                "spring went backwards: {cur_x} < {last_x}"
            );
            assert!(
                cur_x <= target_right.x + 0.1,
                "spring overshot: {cur_x} > {}",
                target_right.x
            );
            last_x = cur_x;
        }
        assert!((last_x - target_right.x).abs() < 1.0);

        // Top-edge pill activates without Shift.
        let pill = top_edge_pill_rect(&metrics);
        let _ = ctrl.update_drag((400.0, 400.0), false, 0.016);
        let top_frame = ctrl.update_drag((pill.x + pill.w * 0.5, pill.y + 4.0), false, 0.016);
        assert!(top_frame.active);
        assert_eq!(top_frame.trigger, SnapTrigger::TopEdgePill);
        assert!(top_frame.top_pill_bloom > 0.0);

        let snapped =
            ctrl.update_drag((target_right.x + 80.0, target_right.y + 80.0), false, 0.016);
        assert_eq!(snapped.hovered_zone_id.as_deref(), Some("top-right"));
        let committed = ctrl.end_drag(true).unwrap();
        assert_eq!(committed.id, "top-right");
    }

    #[test]
    fn workspace_profiles_plan_and_persist_atomically_as_json() {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let path = std::env::temp_dir().join(format!(
            "glint-workspace-profiles-{}-{:016x}.json",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));

        let mut mgr = TilingManager::default();
        assert_eq!(mgr.store.profiles.len(), 4);
        assert!(mgr.store.profile("coding").is_some());
        assert!(mgr.store.profile("design").is_some());
        assert!(mgr.store.profile("focus").is_some());
        assert!(mgr.store.profile("gaming").is_some());

        let canvas =
            MonitorCanvas::from_metrics(ResponsiveMetrics::for_viewport(2560, 1440, 144), 0, 0);
        let open = vec![
            OpenWindowRef {
                hwnd: 101,
                exe: "Code.exe".into(),
                title: "Glint — VS Code".into(),
            },
            OpenWindowRef {
                hwnd: 102,
                exe: "chrome.exe".into(),
                title: "Docs".into(),
            },
            OpenWindowRef {
                hwnd: 103,
                exe: "WindowsTerminal.exe".into(),
                title: "PowerShell".into(),
            },
        ];

        let plan = mgr
            .plan_profile_activation("coding", std::slice::from_ref(&canvas), &open)
            .unwrap();
        assert_eq!(plan.placements.len(), 3);
        assert!(plan.unmatched_assignments.is_empty());
        assert_eq!(plan.target_audio_device.as_deref(), Some("Headphones"));
        assert_eq!(plan.target_brightness_pct, Some(75));
        assert!(!plan.gaming_auto_yield);
        assert!(!plan.hide_widgets);

        let gaming = mgr
            .plan_profile_activation("gaming", &[canvas], &open)
            .unwrap();
        assert!(gaming.gaming_auto_yield);
        assert!(gaming.hide_widgets);
        assert_eq!(gaming.target_audio_device.as_deref(), Some("Speakers"));
        assert_eq!(gaming.target_brightness_pct, Some(100));

        // Round-trip save/load including custom layout.
        let custom = ZoneLayout {
            id: "ultrawide-dev".into(),
            name: "Ultrawide Dev".into(),
            preset: None,
            outer_gap_dip: 12.0,
            inner_gap_dip: 12.0,
            corner_radius_dip: 20.0,
            zones: vec![
                NormalizedZone::new("code", "Code", 0.0, 0.0, 0.5, 1.0, Some(1)),
                NormalizedZone::new("docs", "Docs", 0.5, 0.0, 0.5, 1.0, Some(2)),
            ],
        };
        mgr.store.upsert_custom_layout(custom.clone()).unwrap();
        mgr.store.save_to(&path).unwrap();

        let reloaded = WorkspaceProfileStore::load_from(&path).unwrap();
        assert_eq!(reloaded, mgr.store);
        assert_eq!(reloaded.layout_by_id("ultrawide-dev"), Some(custom));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn batched_placement_executes_safely_on_hidden_win32_window() {
        use windows::{core::w, Win32::UI::WindowsAndMessaging::*};
        unsafe {
            let h = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("Glint tiling test"),
                WS_POPUP,
                40,
                40,
                200,
                150,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let target = PixelRect::new(120, 80, 620, 480);
            let outcomes = snap_windows_batched(&[WindowPlacementRequest {
                hwnd: h.0 as isize,
                target_visible: target,
                target_dpi: 96,
                activate: false,
            }]);
            assert_eq!(outcomes.len(), 1);
            assert!(outcomes[0].succeeded);
            let mut actual = RECT::default();
            GetWindowRect(h, &mut actual).unwrap();
            assert_eq!(PixelRect::from(actual), outcomes[0].applied_rect);
            let _ = DestroyWindow(h);
        }
    }
}
