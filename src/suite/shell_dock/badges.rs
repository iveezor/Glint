//! Feature #18: Dock App Badges, Native Jump Lists & Live `ITaskbarList3` Progress Underlays.
//!
//! Provides:
//! - Per-`AppUserModelId` unread badge state tracker (`Dot`, `Count`, `Alert`) with
//!   underdamped spring entrance envelope physics and Nightfall pill geometry.
//! - Live `ITaskbarList3` progress underlay state (`NoProgress`, `Indeterminate`, `Normal`,
//!   `Paused`, `Error`) with smooth Glacier/Amber/Coral liquid bar geometry and Win32
//!   `ITaskbarList3` COM bridge.
//! - Real native Windows Jump List reader parsing:
//!   - `%APPDATA%\Microsoft\Windows\Recent\AutomaticDestinations\*.automaticDestinations-ms`
//!     via COM Structured Storage (`StgOpenStorage` / `IStorage` / `IEnumSTATSTG`) +
//!     `DestList` binary header/entry parser + MS-SHLLINK (`.lnk`) stream parser.
//!   - `%APPDATA%\Microsoft\Windows\Recent\*.lnk` via `IShellLinkW` + `IPersistFile`
//!     with pure-Rust MS-SHLLINK fallback.
//!   - Pin/unpin/new-window/quit Jump List actions and responsive Nightfall popover layout.

use crate::{
    paint::{b, Box2},
    shell,
    suite::perf::AdaptiveBudget,
    theme_studio::{ResponsiveMetrics, ThemeTokens},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
use windows::{
    core::{Interface, HSTRING},
    Win32::{
        Foundation::HWND,
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile, IStream,
            StructuredStorage::{IStorage, StgOpenStorage},
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STATSTG, STGM_READ,
            STGM_SHARE_DENY_WRITE, STGTY_STREAM,
        },
        UI::Shell::{
            FOLDERID_Recent, FOLDERID_RoamingAppData, IShellLinkW, ITaskbarList3, ShellLink,
            TaskbarList, SLGP_RAWPATH, TBPFLAG, TBPF_ERROR, TBPF_INDETERMINATE, TBPF_NOPROGRESS,
            TBPF_NORMAL, TBPF_PAUSED,
        },
    },
};

const MAX_SPRING_SUBSTEP_SEC: f32 = 1.0 / 120.0;
const MS_SHLLINK_HEADER_SIZE: usize = 0x4C;
const MS_SHLLINK_CLSID: [u8; 16] = [
    0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];

// ============================================================================
// 1. Per-AppUserModelId Badge State Tracker & Spring Entrance Envelope
// ============================================================================

/// Semantic unread / attention badge attached to a dock icon.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BadgeKind {
    #[default]
    None,
    Dot,
    Count {
        count: u32,
    },
    Alert {
        label: String,
    },
}

impl BadgeKind {
    pub fn is_visible(&self) -> bool {
        match self {
            Self::None => false,
            Self::Dot => true,
            Self::Count { count } => *count > 0,
            Self::Alert { label } => !label.trim().is_empty(),
        }
    }

    pub fn display_text(&self) -> Option<String> {
        match self {
            Self::None | Self::Dot => None,
            Self::Count { count } if *count == 0 => None,
            Self::Count { count } if *count > 99 => Some("99+".to_owned()),
            Self::Count { count } => Some(count.to_string()),
            Self::Alert { label } => {
                let t = label.trim();
                if t.is_empty() {
                    None
                } else {
                    Some(t.chars().take(4).collect())
                }
            }
        }
    }
}

/// Slightly underdamped spring envelope animating badge appearance (`0.0 -> ~1.08 -> 1.0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BadgeSpring {
    pub scale: f32,
    pub velocity: f32,
    pub target: f32,
    pub stiffness: f32,
    pub damping: f32,
}

impl Default for BadgeSpring {
    fn default() -> Self {
        Self {
            scale: 0.0,
            velocity: 0.0,
            target: 0.0,
            stiffness: 340.0,
            damping: 20.0,
        }
    }
}

impl BadgeSpring {
    pub fn trigger_entrance(&mut self) {
        self.target = 1.0;
        if self.scale < 0.05 {
            self.scale = 0.05;
        }
        self.velocity = self.velocity.max(5.5);
    }

    pub fn trigger_pulse(&mut self) {
        self.target = 1.0;
        self.velocity += 3.8;
    }

    pub fn trigger_dismiss(&mut self) {
        self.target = 0.0;
    }

    pub fn snap_to_target(&mut self) {
        self.scale = self.target;
        self.velocity = 0.0;
    }

    pub fn is_settled(&self) -> bool {
        (self.scale - self.target).abs() < 0.002 && self.velocity.abs() < 0.005
    }

    /// Advances the spring safely using fixed substeps so large frame intervals never diverge.
    pub fn advance(&mut self, dt_sec: f32, animate: bool) {
        if !animate || !dt_sec.is_finite() || dt_sec <= 0.0 {
            if !animate {
                self.snap_to_target();
            }
            return;
        }
        let mut remaining = dt_sec.min(0.25);
        while remaining > 1e-5 {
            let step = remaining.min(MAX_SPRING_SUBSTEP_SEC);
            let accel = -self.stiffness * (self.scale - self.target) - self.damping * self.velocity;
            self.velocity += accel * step;
            self.scale = (self.scale + self.velocity * step).clamp(0.0, 1.45);
            remaining -= step;
        }
        if self.is_settled() {
            self.snap_to_target();
        }
    }
}

/// Tracked badge record for one application (`AppUserModelId`).
#[derive(Clone, Debug, PartialEq)]
pub struct AppBadgeState {
    pub app_id: String,
    pub badge: BadgeKind,
    pub spring: BadgeSpring,
    pub flashing: bool,
    pub updated_epoch_ms: u64,
}

/// Computed Nightfall badge capsule geometry anchored at the top-right corner of an icon.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BadgeVisualSpec {
    pub rect: Box2,
    pub corner_radius: f32,
    pub fill_argb: u32,
    pub rim_argb: u32,
    pub text_argb: u32,
    pub font_size: f32,
    pub scale: f32,
    pub is_dot: bool,
}

impl BadgeVisualSpec {
    /// Computes crisp badge pill geometry scaled by the active spring envelope.
    pub fn compute(
        icon_rect: Box2,
        badge: &BadgeKind,
        spring_scale: f32,
        tokens: &ThemeTokens,
    ) -> Option<Self> {
        if !badge.is_visible() || spring_scale <= 0.01 {
            return None;
        }
        let is_dot = matches!(badge, BadgeKind::Dot);
        let text = badge.display_text();
        let (base_w, base_h) = if is_dot {
            (8.0f32, 8.0f32)
        } else {
            let chars = text.as_ref().map_or(1, |s| s.chars().count()) as f32;
            let h = 15.0;
            let w = (9.0 + chars * 6.2).clamp(h, 30.0);
            (w, h)
        };
        let w = base_w * spring_scale;
        let h = base_h * spring_scale;
        // Anchor neatly on the upper-right shoulder of the icon without burying the glyph.
        let cx = icon_rect.x + icon_rect.w - base_w * 0.28;
        let cy = icon_rect.y + base_h * 0.24;
        let rect = b(cx - w * 0.5, cy - h * 0.5, w, h);
        let fill_argb = match badge {
            BadgeKind::Alert { .. } => tokens.palette.accent_warm,
            _ => tokens.palette.accent_danger,
        };
        Some(Self {
            rect,
            corner_radius: h * 0.5,
            fill_argb,
            rim_argb: 0x66ffffff,
            text_argb: 0xfffefefe,
            font_size: (9.5 * spring_scale).clamp(6.0, 12.0),
            scale: spring_scale,
            is_dot,
        })
    }
}

/// Manages unread badges across all tracked `AppUserModelId` keys.
#[derive(Clone, Debug, Default)]
pub struct BadgeTracker {
    entries: BTreeMap<String, AppBadgeState>,
}

impl BadgeTracker {
    pub const fn const_new() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    pub fn set_badge(&mut self, app_id: &str, badge: BadgeKind, now_ms: u64) {
        let key = normalize_aumid(app_id);
        if key.is_empty() {
            return;
        }
        let visible = badge.is_visible();
        let entry = self
            .entries
            .entry(key.clone())
            .or_insert_with(|| AppBadgeState {
                app_id: key,
                badge: BadgeKind::None,
                spring: BadgeSpring::default(),
                flashing: false,
                updated_epoch_ms: now_ms,
            });
        let was_visible = entry.badge.is_visible();
        let changed = entry.badge != badge;
        entry.badge = badge;
        entry.updated_epoch_ms = now_ms;
        match (was_visible, visible) {
            (false, true) => entry.spring.trigger_entrance(),
            (true, true) if changed => entry.spring.trigger_pulse(),
            (_, false) => entry.spring.trigger_dismiss(),
            _ => {}
        }
    }

    pub fn increment_notification(&mut self, app_id: &str, delta: u32, now_ms: u64) -> u32 {
        let key = normalize_aumid(app_id);
        if key.is_empty() || delta == 0 {
            return 0;
        }
        let next = match self.entries.get(&key).map(|e| &e.badge) {
            Some(BadgeKind::Count { count }) => count.saturating_add(delta),
            _ => delta,
        };
        self.set_badge(&key, BadgeKind::Count { count: next }, now_ms);
        next
    }

    pub fn set_flashing(&mut self, app_id: &str, flashing: bool, now_ms: u64) {
        let key = normalize_aumid(app_id);
        if key.is_empty() {
            return;
        }
        let entry = self
            .entries
            .entry(key.clone())
            .or_insert_with(|| AppBadgeState {
                app_id: key,
                badge: if flashing {
                    BadgeKind::Dot
                } else {
                    BadgeKind::None
                },
                spring: BadgeSpring::default(),
                flashing,
                updated_epoch_ms: now_ms,
            });
        entry.flashing = flashing;
        entry.updated_epoch_ms = now_ms;
        if flashing && !entry.badge.is_visible() {
            entry.badge = BadgeKind::Dot;
            entry.spring.trigger_entrance();
        }
    }

    pub fn clear(&mut self, app_id: &str, now_ms: u64) {
        let key = normalize_aumid(app_id);
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.badge = BadgeKind::None;
            entry.flashing = false;
            entry.updated_epoch_ms = now_ms;
            entry.spring.trigger_dismiss();
        }
    }

    pub fn get(&self, app_id: &str) -> Option<&AppBadgeState> {
        self.entries.get(&normalize_aumid(app_id))
    }

    pub fn active_count(&self) -> usize {
        self.entries
            .values()
            .filter(|e| e.badge.is_visible())
            .count()
    }

    pub fn has_animating(&self) -> bool {
        self.entries.values().any(|e| !e.spring.is_settled())
    }

    /// Advances all active badge spring envelopes and garbage-collects dismissed zero-scale entries.
    pub fn tick(&mut self, dt_sec: f32, budget: &AdaptiveBudget) {
        for entry in self.entries.values_mut() {
            entry.spring.advance(dt_sec, budget.animations_enabled);
        }
        self.entries
            .retain(|_, e| e.badge.is_visible() || e.flashing || !e.spring.is_settled());
    }
}

// ============================================================================
// 2. Live `ITaskbarList3` Progress Underlays
// ============================================================================

/// Taskbar button progress state corresponding 1:1 with Win32 `ITaskbarList3` `TBPFLAG`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TaskbarProgressState {
    #[default]
    NoProgress,
    Indeterminate,
    Normal {
        value: f32,
    },
    Paused {
        value: f32,
    },
    Error {
        value: f32,
    },
}

impl TaskbarProgressState {
    pub fn sanitized(self) -> Self {
        match self {
            Self::NoProgress => Self::NoProgress,
            Self::Indeterminate => Self::Indeterminate,
            Self::Normal { value } => Self::Normal {
                value: sanitize_unit(value),
            },
            Self::Paused { value } => Self::Paused {
                value: sanitize_unit(value),
            },
            Self::Error { value } => Self::Error {
                value: sanitize_unit(value),
            },
        }
    }

    pub fn is_active(self) -> bool {
        !matches!(self, Self::NoProgress)
    }

    pub fn fraction(self) -> Option<f32> {
        match self {
            Self::Normal { value } | Self::Paused { value } | Self::Error { value } => {
                Some(sanitize_unit(value))
            }
            Self::NoProgress | Self::Indeterminate => None,
        }
    }

    pub fn to_win32_flag(self) -> TBPFLAG {
        match self {
            Self::NoProgress => TBPF_NOPROGRESS,
            Self::Indeterminate => TBPF_INDETERMINATE,
            Self::Normal { .. } => TBPF_NORMAL,
            Self::Paused { .. } => TBPF_PAUSED,
            Self::Error { .. } => TBPF_ERROR,
        }
    }

    pub fn from_win32(flag: TBPFLAG, completed: u64, total: u64) -> Self {
        let ratio = if total == 0 {
            0.0
        } else {
            (completed as f64 / total as f64).clamp(0.0, 1.0) as f32
        };
        if flag == TBPF_INDETERMINATE {
            Self::Indeterminate
        } else if flag == TBPF_NORMAL {
            Self::Normal { value: ratio }
        } else if flag == TBPF_PAUSED {
            Self::Paused { value: ratio }
        } else if flag == TBPF_ERROR {
            Self::Error { value: ratio }
        } else {
            Self::NoProgress
        }
    }
}

/// Real Win32 `ITaskbarList3` COM bridge to mirror progress onto a native top-level HWND.
pub fn apply_win32_taskbar_progress(
    hwnd: HWND,
    state: TaskbarProgressState,
) -> windows::core::Result<()> {
    if hwnd.0.is_null() {
        return Ok(());
    }
    let state = state.sanitized();
    unsafe {
        let com_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let res = (|| -> windows::core::Result<()> {
            let taskbar: ITaskbarList3 =
                CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)?;
            taskbar.HrInit()?;
            taskbar.SetProgressState(hwnd, state.to_win32_flag())?;
            if let Some(frac) = state.fraction() {
                let completed = (frac * 10_000.0).round() as u64;
                taskbar.SetProgressValue(hwnd, completed, 10_000)?;
            }
            Ok(())
        })();
        if com_init {
            CoUninitialize();
        }
        res
    }
}

/// Smoothly animated per-app progress underlay state.
#[derive(Clone, Debug, PartialEq)]
pub struct AppProgressUnderlay {
    pub app_id: String,
    pub state: TaskbarProgressState,
    pub displayed_value: f32,
    pub indeterminate_phase: f32,
    pub opacity: f32,
}

/// Rendered Liquid Glass progress bar geometry positioned along the bottom contour of a dock slot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProgressUnderlayGeometry {
    pub track_rect: Box2,
    pub fill_rect: Box2,
    pub corner_radius: f32,
    pub track_argb: u32,
    pub fill_argb: u32,
    pub glow_argb: u32,
    pub opacity: f32,
    pub indeterminate: bool,
}

impl AppProgressUnderlay {
    pub fn advance(&mut self, dt_sec: f32, budget: &AdaptiveBudget) {
        let dt = if dt_sec.is_finite() {
            dt_sec.clamp(0.0, 0.25)
        } else {
            0.0
        };
        let target_opacity = if self.state.is_active() { 1.0 } else { 0.0 };
        if !budget.animations_enabled {
            self.opacity = target_opacity;
            if let Some(v) = self.state.fraction() {
                self.displayed_value = v;
            }
            return;
        }
        let alpha = 1.0 - (-12.0 * dt).exp();
        self.opacity += (target_opacity - self.opacity) * alpha;
        if (self.opacity - target_opacity).abs() < 0.005 {
            self.opacity = target_opacity;
        }
        match self.state {
            TaskbarProgressState::Indeterminate => {
                self.indeterminate_phase = (self.indeterminate_phase + dt * 0.85) % 1.0;
            }
            TaskbarProgressState::Normal { value }
            | TaskbarProgressState::Paused { value }
            | TaskbarProgressState::Error { value } => {
                let smooth = 1.0 - (-10.0 * dt).exp();
                self.displayed_value += (value - self.displayed_value) * smooth;
                if (self.displayed_value - value).abs() < 0.002 {
                    self.displayed_value = value;
                }
            }
            TaskbarProgressState::NoProgress => {}
        }
    }

    /// Computes Glacier / Amber / Coral liquid underlay bar geometry inside the dock icon cell.
    pub fn geometry(
        &self,
        slot_cell: Box2,
        capsule_bottom_y: f32,
        tokens: &ThemeTokens,
    ) -> Option<ProgressUnderlayGeometry> {
        if self.opacity <= 0.01 {
            return None;
        }
        let bar_h = 3.0;
        let pad_x = 3.0;
        let track_w = (slot_cell.w - 2.0 * pad_x).max(8.0);
        let track_x = slot_cell.x + (slot_cell.w - track_w) * 0.5;
        let track_y = (capsule_bottom_y - bar_h - 2.0).max(slot_cell.y);
        let track_rect = b(track_x, track_y, track_w, bar_h);

        let (fill_argb, indeterminate) = match self.state {
            TaskbarProgressState::Normal { .. } => (tokens.palette.accent_primary, false),
            TaskbarProgressState::Paused { .. } => (tokens.palette.accent_warm, false),
            TaskbarProgressState::Error { .. } => (tokens.palette.accent_danger, false),
            TaskbarProgressState::Indeterminate => (tokens.palette.accent_primary, true),
            TaskbarProgressState::NoProgress => (tokens.palette.accent_primary, false),
        };

        let fill_rect = if indeterminate {
            let seg_w = (track_w * 0.38).max(6.0);
            let travel = (track_w - seg_w).max(0.0);
            // Smooth ping-pong phase across the track.
            let tri = if self.indeterminate_phase < 0.5 {
                self.indeterminate_phase * 2.0
            } else {
                (1.0 - self.indeterminate_phase) * 2.0
            };
            b(track_x + travel * tri, track_y, seg_w, bar_h)
        } else {
            let fill_w = (track_w * self.displayed_value.clamp(0.0, 1.0)).max(0.0);
            b(track_x, track_y, fill_w, bar_h)
        };

        let glow_argb = (0x55u32 << 24) | (fill_argb & 0x00ff_ffff);
        Some(ProgressUnderlayGeometry {
            track_rect,
            fill_rect,
            corner_radius: bar_h * 0.5,
            track_argb: 0x26ffffff,
            fill_argb,
            glow_argb,
            opacity: self.opacity,
            indeterminate,
        })
    }
}

/// Manages active `ITaskbarList3` progress underlays across all dock apps.
#[derive(Clone, Debug, Default)]
pub struct ProgressTracker {
    entries: BTreeMap<String, AppProgressUnderlay>,
}

impl ProgressTracker {
    pub const fn const_new() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    pub fn set_progress(&mut self, app_id: &str, state: TaskbarProgressState) {
        let key = normalize_aumid(app_id);
        if key.is_empty() {
            return;
        }
        let clean = state.sanitized();
        let entry = self
            .entries
            .entry(key.clone())
            .or_insert_with(|| AppProgressUnderlay {
                app_id: key,
                state: TaskbarProgressState::NoProgress,
                displayed_value: clean.fraction().unwrap_or(0.0),
                indeterminate_phase: 0.0,
                opacity: 0.0,
            });
        entry.state = clean;
    }

    pub fn clear(&mut self, app_id: &str) {
        let key = normalize_aumid(app_id);
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.state = TaskbarProgressState::NoProgress;
        }
    }

    pub fn get(&self, app_id: &str) -> Option<&AppProgressUnderlay> {
        self.entries.get(&normalize_aumid(app_id))
    }

    pub fn active_count(&self) -> usize {
        self.entries
            .values()
            .filter(|e| e.state.is_active())
            .count()
    }

    pub fn tick(&mut self, dt_sec: f32, budget: &AdaptiveBudget) {
        for entry in self.entries.values_mut() {
            entry.advance(dt_sec, budget);
        }
        self.entries
            .retain(|_, e| e.state.is_active() || e.opacity > 0.01);
    }
}

// ============================================================================
// 3. REAL Native Windows Jump List Reader (`AutomaticDestinations` + `.lnk`)
// ============================================================================

/// Computes the exact Windows Shell 64-bit AppID CRC hash used to name
/// `%APPDATA%\Microsoft\Windows\Recent\AutomaticDestinations\<hash>.automaticDestinations-ms`.
///
/// Uses Windows' LSB-first CRC-64 polynomial `0x92C64265D32139A4` over the UTF-16LE bytes of
/// the uppercased AppID / executable path.
pub fn windows_appid_crc64(app_id: &str) -> u64 {
    const POLY: u64 = 0x92C6_4265_D321_39A4;
    let mut crc: u64 = 0xFFFF_FFFF_FFFF_FFFF;
    let upper = app_id.trim().to_ascii_uppercase();
    for unit in upper.encode_utf16() {
        for byte in unit.to_le_bytes() {
            crc ^= u64::from(byte);
            for _ in 0..8 {
                if (crc & 1) != 0 {
                    crc = (crc >> 1) ^ POLY;
                } else {
                    crc >>= 1;
                }
            }
        }
    }
    crc
}

/// Returns the canonical `.automaticDestinations-ms` filename for a given Windows AppID.
pub fn automatic_destinations_filename(app_id: &str) -> String {
    format!(
        "{:016x}.automaticDestinations-ms",
        windows_appid_crc64(app_id)
    )
}

/// Returns `%APPDATA%\Microsoft\Windows\Recent\AutomaticDestinations`.
pub fn automatic_destinations_dir() -> PathBuf {
    let roaming = shell::folder(&FOLDERID_RoamingAppData);
    if !roaming.is_empty() {
        PathBuf::from(roaming)
            .join("Microsoft")
            .join("Windows")
            .join("Recent")
            .join("AutomaticDestinations")
    } else if let Some(appdata) = std::env::var_os("APPDATA") {
        PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Recent")
            .join("AutomaticDestinations")
    } else {
        PathBuf::new()
    }
}

/// Returns `%APPDATA%\Microsoft\Windows\Recent`.
pub fn recent_shortcuts_dir() -> PathBuf {
    let recent = shell::folder(&FOLDERID_Recent);
    if !recent.is_empty() {
        PathBuf::from(recent)
    } else if let Some(appdata) = std::env::var_os("APPDATA") {
        PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Recent")
    } else {
        PathBuf::new()
    }
}

/// Parsed target data extracted from a Windows `.lnk` Shell Link (either via COM `IShellLinkW`
/// or pure-Rust MS-SHLLINK binary parsing).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedShellLink {
    pub target_path: String,
    pub arguments: String,
    pub working_dir: String,
    pub description: String,
}

/// Parses raw MS-SHLLINK (`.lnk`) binary payload in pure Rust (zero COM dependency).
///
/// Handles ShellLinkHeader (`0x4C` bytes), optional LinkTargetIDList skip, LinkInfo
/// (`LocalBasePath` ANSI + Unicode), and StringData (`NAME_STRING`, `RELATIVE_PATH`,
/// `WORKING_DIR`, `COMMAND_LINE_ARGUMENTS`).
pub fn parse_lnk_bytes(bytes: &[u8]) -> Option<ResolvedShellLink> {
    if bytes.len() < MS_SHLLINK_HEADER_SIZE {
        return None;
    }
    let header_size = u32::from_le_bytes(bytes[0..4].try_into().ok()?) as usize;
    if header_size != MS_SHLLINK_HEADER_SIZE || bytes[4..20] != MS_SHLLINK_CLSID {
        return None;
    }
    let link_flags = u32::from_le_bytes(bytes[20..24].try_into().ok()?);
    let has_idlist = (link_flags & (1 << 0)) != 0;
    let has_link_info = (link_flags & (1 << 1)) != 0;
    let has_name = (link_flags & (1 << 2)) != 0;
    let has_relative_path = (link_flags & (1 << 3)) != 0;
    let has_working_dir = (link_flags & (1 << 4)) != 0;
    let has_arguments = (link_flags & (1 << 5)) != 0;
    let is_unicode = (link_flags & (1 << 7)) != 0;

    let mut pos = MS_SHLLINK_HEADER_SIZE;
    let mut out = ResolvedShellLink::default();

    // 1. Optional LinkTargetIDList
    if has_idlist {
        if pos + 2 > bytes.len() {
            return None;
        }
        let idlist_size = u16::from_le_bytes([bytes[pos], bytes[pos + 1]]) as usize;
        pos = pos.checked_add(2 + idlist_size)?;
        if pos > bytes.len() {
            return None;
        }
    }

    // 2. Optional LinkInfo (extracts LocalBasePathUnicode or ANSI LocalBasePath)
    if has_link_info {
        if pos + 4 > bytes.len() {
            return None;
        }
        let li_size = u32::from_le_bytes(bytes[pos..pos + 4].try_into().ok()?) as usize;
        if li_size < 28 || pos + li_size > bytes.len() {
            return None;
        }
        let li = &bytes[pos..pos + li_size];
        let li_header_size = u32::from_le_bytes(li[4..8].try_into().ok()?) as usize;
        let li_flags = u32::from_le_bytes(li[8..12].try_into().ok()?);
        if (li_flags & 1) != 0 {
            // VolumeIDAndLocalBasePath present.
            if li_header_size >= 0x24 && li.len() >= 0x24 {
                let uni_off = u32::from_le_bytes(li[28..32].try_into().ok()?) as usize;
                if uni_off > 0 && uni_off < li.len() {
                    let s = read_utf16le_z(&li[uni_off..]);
                    if !s.is_empty() {
                        out.target_path = s;
                    }
                }
            }
            if out.target_path.is_empty() {
                let ansi_off = u32::from_le_bytes(li[16..20].try_into().ok()?) as usize;
                if ansi_off > 0 && ansi_off < li.len() {
                    let s = read_ascii_z(&li[ansi_off..]);
                    if !s.is_empty() {
                        out.target_path = s;
                    }
                }
            }
        }
        pos += li_size;
    }

    // 3. Optional StringData fields in exact MS-SHLLINK order
    let read_counted = |buf: &[u8], cursor: &mut usize| -> Option<String> {
        if *cursor + 2 > buf.len() {
            return None;
        }
        let count = u16::from_le_bytes([buf[*cursor], buf[*cursor + 1]]) as usize;
        *cursor += 2;
        if is_unicode {
            let byte_len = count.checked_mul(2)?;
            if *cursor + byte_len > buf.len() {
                return None;
            }
            let slice = &buf[*cursor..*cursor + byte_len];
            *cursor += byte_len;
            let units: Vec<u16> = slice
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| u16::from_le_bytes(c))
                .collect();
            Some(String::from_utf16_lossy(&units))
        } else {
            if *cursor + count > buf.len() {
                return None;
            }
            let slice = &buf[*cursor..*cursor + count];
            *cursor += count;
            Some(String::from_utf8_lossy(slice).into_owned())
        }
    };

    if has_name {
        if let Some(s) = read_counted(bytes, &mut pos) {
            out.description = s;
        }
    }
    if has_relative_path {
        if let Some(rel) = read_counted(bytes, &mut pos) {
            if out.target_path.is_empty() {
                out.target_path = rel;
            }
        }
    }
    if has_working_dir {
        if let Some(wd) = read_counted(bytes, &mut pos) {
            out.working_dir = wd;
        }
    }
    if has_arguments {
        if let Some(args) = read_counted(bytes, &mut pos) {
            out.arguments = args;
        }
    }

    if out.target_path.is_empty() && out.description.is_empty() && out.arguments.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Resolves a `.lnk` file on disk using native Win32 COM `IShellLinkW` + `IPersistFile`,
/// falling back gracefully to pure-Rust MS-SHLLINK parsing if COM resolution fails.
pub fn resolve_lnk_file(path: &Path) -> Option<ResolvedShellLink> {
    if let Some(com_res) = resolve_lnk_via_com(path) {
        if !com_res.target_path.is_empty() {
            return Some(com_res);
        }
    }
    let bytes = fs::read(path).ok()?;
    parse_lnk_bytes(&bytes)
}

fn resolve_lnk_via_com(path: &Path) -> Option<ResolvedShellLink> {
    let path_str = path.to_str()?;
    unsafe {
        let com_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let res = (|| -> windows::core::Result<ResolvedShellLink> {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            let persist: IPersistFile = link.cast()?;
            persist.Load(&HSTRING::from(path_str), STGM_READ)?;

            let mut target_buf = [0u16; 1024];
            let _ = link.GetPath(&mut target_buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32);
            let mut args_buf = [0u16; 1024];
            let _ = link.GetArguments(&mut args_buf);
            let mut wd_buf = [0u16; 1024];
            let _ = link.GetWorkingDirectory(&mut wd_buf);
            let mut desc_buf = [0u16; 512];
            let _ = link.GetDescription(&mut desc_buf);

            Ok(ResolvedShellLink {
                target_path: decode_u16_z(&target_buf),
                arguments: decode_u16_z(&args_buf),
                working_dir: decode_u16_z(&wd_buf),
                description: decode_u16_z(&desc_buf),
            })
        })()
        .ok();
        if com_init {
            CoUninitialize();
        }
        res
    }
}

/// One parsed entry from an `.automaticDestinations-ms` `DestList` binary stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DestListEntry {
    pub entry_id: u64,
    pub path: String,
    pub pinned_slot: Option<u32>,
    pub access_time_filetime: u64,
}

/// Parses a Windows Jump List `DestList` binary stream (v1 Win7/8 and v3/v4 Win10/11).
pub fn parse_dest_list_stream(data: &[u8]) -> Vec<DestListEntry> {
    if data.len() < 32 {
        return Vec::new();
    }
    let version = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
    let entry_count = u32::from_le_bytes([data[4], data[5], data[6], data[7]]) as usize;
    if entry_count == 0 || entry_count > 4096 {
        return Vec::new();
    }

    let mut pos = 32usize;
    let mut entries = Vec::with_capacity(entry_count.min(128));
    for _ in 0..entry_count {
        if version <= 1 {
            // Win7/8 v1 entry: 112 fixed bytes + u16 char_count + UTF-16LE string
            if pos + 114 > data.len() {
                break;
            }
            let (Some(entry_id), Some(access_time), Some(pin_raw)) = (
                read_u64_le(data, pos + 88),
                read_u64_le(data, pos + 100),
                read_i32_le(data, pos + 108),
            ) else {
                break;
            };
            let char_len = u16::from_le_bytes([data[pos + 112], data[pos + 113]]) as usize;
            pos += 114;
            let byte_len = char_len.saturating_mul(2);
            if pos + byte_len > data.len() {
                break;
            }
            let path = decode_utf16le_exact(&data[pos..pos + byte_len]);
            pos += byte_len;
            entries.push(DestListEntry {
                entry_id,
                path,
                pinned_slot: (pin_raw >= 0).then_some(pin_raw as u32),
                access_time_filetime: access_time,
            });
        } else {
            // Win10/11 v3/v4 entry: 128 fixed bytes + u16 char_count + UTF-16LE string + 4 trailing bytes
            if pos + 130 > data.len() {
                break;
            }
            let (Some(entry_id), Some(access_time), Some(pin_raw)) = (
                read_u64_le(data, pos + 88),
                read_u64_le(data, pos + 104),
                read_i32_le(data, pos + 112),
            ) else {
                break;
            };
            let char_len = u16::from_le_bytes([data[pos + 128], data[pos + 129]]) as usize;
            pos += 130;
            let byte_len = char_len.saturating_mul(2);
            if pos + byte_len > data.len() {
                break;
            }
            let path = decode_utf16le_exact(&data[pos..pos + byte_len]);
            pos += byte_len;
            // v3/v4 entries include a 4-byte trailing field after the string.
            pos = pos.saturating_add(4).min(data.len());
            entries.push(DestListEntry {
                entry_id,
                path,
                pinned_slot: (pin_raw >= 0).then_some(pin_raw as u32),
                access_time_filetime: access_time,
            });
        }
    }
    entries
}

/// One destination item displayed inside an app's Nightfall Jump List.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JumpListDestination {
    pub title: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub arguments: String,
    pub pinned: bool,
    pub last_used_epoch_ms: u64,
}

/// Interactive action emitted from a dock icon's right-click Nightfall Jump List.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JumpListAction {
    OpenDestination {
        path: String,
        arguments: String,
    },
    PinDestination {
        app_id: String,
        title: String,
        path: String,
    },
    UnpinDestination {
        app_id: String,
        path: String,
    },
    NewWindow {
        app_id: String,
    },
    NewPrivateWindow {
        app_id: String,
    },
    TogglePinToDock {
        app_id: String,
        currently_pinned: bool,
    },
    QuitApp {
        app_id: String,
    },
}

/// Built-in system/app task entry in a Jump List (`New Window`, `Pin to Dock`, `Quit`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JumpListTaskItem {
    pub label: String,
    pub action: JumpListAction,
}

/// Complete structured Jump List menu for a dock icon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JumpListMenu {
    pub app_id: String,
    pub app_name: String,
    pub is_pinned_to_dock: bool,
    pub is_running: bool,
    pub pinned_destinations: Vec<JumpListDestination>,
    pub recent_destinations: Vec<JumpListDestination>,
    pub tasks: Vec<JumpListTaskItem>,
}

/// Reads an `.automaticDestinations-ms` OLE Compound Document using Win32 COM Structured Storage
/// (`StgOpenStorage` + `IStorage` + `IEnumSTATSTG`) and returns all pinned & recent destinations.
pub fn read_automatic_destinations_file(path: &Path) -> Vec<JumpListDestination> {
    let Some(path_str) = path.to_str() else {
        return Vec::new();
    };
    unsafe {
        let com_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let items = read_automatic_destinations_com(path_str).unwrap_or_default();
        if com_init {
            CoUninitialize();
        }
        items
    }
}

unsafe fn read_automatic_destinations_com(
    path_str: &str,
) -> windows::core::Result<Vec<JumpListDestination>> {
    let storage: IStorage = StgOpenStorage(
        &HSTRING::from(path_str),
        None,
        STGM_READ | STGM_SHARE_DENY_WRITE,
        None,
        0,
    )?;

    let mut dest_list_bytes: Option<Vec<u8>> = None;
    let mut link_streams: BTreeMap<u64, ResolvedShellLink> = BTreeMap::new();

    let enumerator = storage.EnumElements(None, None, None)?;
    loop {
        let mut stats = [STATSTG::default()];
        let mut fetched = 0u32;
        if enumerator.Next(&mut stats, Some(&mut fetched)).is_err() || fetched == 0 {
            break;
        }
        let stat = &stats[0];
        let name = if !stat.pwcsName.is_null() {
            let s = stat.pwcsName.to_string().unwrap_or_default();
            CoTaskMemFree(Some(stat.pwcsName.0.cast()));
            s
        } else {
            String::new()
        };

        if stat.r#type == STGTY_STREAM.0 as u32 && !name.is_empty() {
            let max_bytes = stat.cbSize.min(1024 * 1024) as usize;
            if let Ok(stream) = storage.OpenStream(
                &HSTRING::from(name.as_str()),
                None,
                STGM_READ | STGM_SHARE_DENY_WRITE,
                0,
            ) {
                if let Some(raw) = read_all_istream(&stream, max_bytes) {
                    if name.eq_ignore_ascii_case("DestList") {
                        dest_list_bytes = Some(raw);
                    } else if let Ok(id) = u64::from_str_radix(&name, 16) {
                        if let Some(parsed) = parse_lnk_bytes(&raw) {
                            link_streams.insert(id, parsed);
                        }
                    }
                }
            }
        }
    }

    let mut results = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();
    if let Some(dl_raw) = dest_list_bytes {
        for entry in parse_dest_list_stream(&dl_raw) {
            seen_ids.insert(entry.entry_id);
            let link = link_streams.get(&entry.entry_id);
            let target = if !entry.path.is_empty() {
                entry.path.clone()
            } else {
                link.map(|l| l.target_path.clone()).unwrap_or_default()
            };
            if target.is_empty() {
                continue;
            }
            let title = derive_destination_title(&target, link.map(|l| l.description.as_str()));
            results.push(JumpListDestination {
                title,
                path: target,
                arguments: link.map(|l| l.arguments.clone()).unwrap_or_default(),
                pinned: entry.pinned_slot.is_some(),
                last_used_epoch_ms: filetime_to_epoch_ms(entry.access_time_filetime),
            });
        }
    }

    // Fallback: include any valid hex `.lnk` streams that weren't indexed by `DestList`.
    for (id, link) in link_streams {
        if seen_ids.contains(&id) || link.target_path.is_empty() {
            continue;
        }
        let title = derive_destination_title(&link.target_path, Some(&link.description));
        results.push(JumpListDestination {
            title,
            path: link.target_path,
            arguments: link.arguments,
            pinned: false,
            last_used_epoch_ms: 0,
        });
    }

    Ok(results)
}

unsafe fn read_all_istream(stream: &IStream, capacity_hint: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(capacity_hint.min(64 * 1024));
    let mut chunk = [0u8; 4096];
    loop {
        let mut read = 0u32;
        let hr = stream.Read(
            chunk.as_mut_ptr().cast(),
            chunk.len() as u32,
            Some(&mut read),
        );
        if hr.is_err() || read == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..read as usize]);
        if out.len() >= 1024 * 1024 {
            break;
        }
    }
    Some(out)
}

/// Scans a Recent `.lnk` directory (`%APPDATA%\Microsoft\Windows\Recent` or test dir) and resolves
/// recent destinations newest-first.
pub fn scan_recent_lnk_dir(dir: &Path, limit: usize) -> Vec<JumpListDestination> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<(u64, PathBuf)> = rd
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if !path.extension()?.eq_ignore_ascii_case("lnk") {
                return None;
            }
            let modified_ms = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_millis() as u64);
            Some((modified_ms, path))
        })
        .collect();
    files.sort_by_key(|a| std::cmp::Reverse(a.0));

    let mut out = Vec::new();
    for (modified_ms, lnk_path) in files.into_iter().take(limit.max(1) * 2) {
        if out.len() >= limit {
            break;
        }
        let Some(resolved) = resolve_lnk_file(&lnk_path) else {
            continue;
        };
        if resolved.target_path.is_empty() {
            continue;
        }
        let fallback_title = lnk_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&resolved.target_path);
        let title = derive_destination_title(&resolved.target_path, Some(fallback_title));
        out.push(JumpListDestination {
            title,
            path: resolved.target_path,
            arguments: resolved.arguments,
            pinned: false,
            last_used_epoch_ms: modified_ms,
        });
    }
    out
}

/// Manages Jump List reading, user pin/unpin overrides, and responsive popover layout.
#[derive(Clone, Debug, Default)]
pub struct JumpListStore {
    /// Per-app user-pinned destination overrides (`app_id -> Vec<JumpListDestination>`).
    user_pins: BTreeMap<String, Vec<JumpListDestination>>,
    /// Cached menu per app for fast repeat opens.
    cached_menus: BTreeMap<String, JumpListMenu>,
}

impl JumpListStore {
    pub const fn const_new() -> Self {
        Self {
            user_pins: BTreeMap::new(),
            cached_menus: BTreeMap::new(),
        }
    }

    pub fn pin_destination(&mut self, app_id: &str, title: &str, path: &str) {
        let key = normalize_aumid(app_id);
        if key.is_empty() || path.trim().is_empty() {
            return;
        }
        let list = self.user_pins.entry(key).or_default();
        if !list.iter().any(|d| d.path.eq_ignore_ascii_case(path)) {
            list.push(JumpListDestination {
                title: if title.trim().is_empty() {
                    derive_destination_title(path, None)
                } else {
                    title.trim().to_owned()
                },
                path: path.trim().to_owned(),
                arguments: String::new(),
                pinned: true,
                last_used_epoch_ms: 0,
            });
        }
    }

    pub fn unpin_destination(&mut self, app_id: &str, path: &str) -> bool {
        let key = normalize_aumid(app_id);
        if let Some(list) = self.user_pins.get_mut(&key) {
            let before = list.len();
            list.retain(|d| !d.path.eq_ignore_ascii_case(path));
            return list.len() != before;
        }
        false
    }

    pub fn pinned_for(&self, app_id: &str) -> &[JumpListDestination] {
        self.user_pins
            .get(&normalize_aumid(app_id))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Builds a complete Nightfall `JumpListMenu` for `app_id`, reading native Windows
    /// AutomaticDestinations + Recent `.lnk` entries + user pins + standard dock actions.
    pub fn build_menu(
        &mut self,
        app_id: &str,
        app_name: &str,
        is_pinned_to_dock: bool,
        is_running: bool,
        auto_dest_dir: Option<&Path>,
        recent_dir: Option<&Path>,
    ) -> JumpListMenu {
        let key = normalize_aumid(app_id);
        let auto_dir = auto_dest_dir
            .map(PathBuf::from)
            .unwrap_or_else(automatic_destinations_dir);
        let auto_file = auto_dir.join(automatic_destinations_filename(app_id));

        let mut pinned: Vec<JumpListDestination> = self.pinned_for(&key).to_vec();
        let mut recent: Vec<JumpListDestination> = Vec::new();

        if auto_file.exists() {
            for item in read_automatic_destinations_file(&auto_file) {
                if item.pinned {
                    if !pinned
                        .iter()
                        .any(|p| p.path.eq_ignore_ascii_case(&item.path))
                    {
                        pinned.push(item);
                    }
                } else if !pinned
                    .iter()
                    .any(|p| p.path.eq_ignore_ascii_case(&item.path))
                    && !recent
                        .iter()
                        .any(|r| r.path.eq_ignore_ascii_case(&item.path))
                {
                    recent.push(item);
                }
            }
        }

        // Supplement with matching Recent `.lnk` items when AutomaticDestinations has few entries.
        if recent.len() < 6 {
            let rdir = recent_dir
                .map(PathBuf::from)
                .unwrap_or_else(recent_shortcuts_dir);
            for item in scan_recent_lnk_dir(&rdir, 12) {
                if recent.len() >= 8 {
                    break;
                }
                if destination_matches_app(&key, app_name, &item.path)
                    && !pinned
                        .iter()
                        .any(|p| p.path.eq_ignore_ascii_case(&item.path))
                    && !recent
                        .iter()
                        .any(|r| r.path.eq_ignore_ascii_case(&item.path))
                {
                    recent.push(item);
                }
            }
        }

        recent.sort_by_key(|a| std::cmp::Reverse(a.last_used_epoch_ms));
        recent.truncate(8);
        pinned.truncate(8);

        let mut tasks = vec![JumpListTaskItem {
            label: "New Window".to_owned(),
            action: JumpListAction::NewWindow {
                app_id: key.clone(),
            },
        }];
        if is_browser_app(&key, app_name) {
            tasks.push(JumpListTaskItem {
                label: "New Private Window".to_owned(),
                action: JumpListAction::NewPrivateWindow {
                    app_id: key.clone(),
                },
            });
        }
        tasks.push(JumpListTaskItem {
            label: if is_pinned_to_dock {
                "Unpin from Dock".to_owned()
            } else {
                "Pin to Dock".to_owned()
            },
            action: JumpListAction::TogglePinToDock {
                app_id: key.clone(),
                currently_pinned: is_pinned_to_dock,
            },
        });
        if is_running {
            tasks.push(JumpListTaskItem {
                label: "Quit All Windows".to_owned(),
                action: JumpListAction::QuitApp {
                    app_id: key.clone(),
                },
            });
        }

        let menu = JumpListMenu {
            app_id: key.clone(),
            app_name: app_name.to_owned(),
            is_pinned_to_dock,
            is_running,
            pinned_destinations: pinned,
            recent_destinations: recent,
            tasks,
        };
        self.cached_menus.insert(key, menu.clone());
        menu
    }

    pub fn cached_menu(&self, app_id: &str) -> Option<&JumpListMenu> {
        self.cached_menus.get(&normalize_aumid(app_id))
    }
}

/// Positioned row inside a rendered Nightfall Jump List popover.
#[derive(Clone, Debug, PartialEq)]
pub struct JumpListRowRect {
    pub label: String,
    pub rect: Box2,
    pub action: JumpListAction,
}

/// Responsive Nightfall Jump List popover layout anchored above a dock icon.
#[derive(Clone, Debug, PartialEq)]
pub struct JumpListPopoverLayout {
    pub panel: Box2,
    pub header: Box2,
    pub rows: Vec<JumpListRowRect>,
}

impl JumpListPopoverLayout {
    pub fn compute(metrics: &ResponsiveMetrics, anchor_center_x: f32, menu: &JumpListMenu) -> Self {
        let header_h = 34.0;
        let row_h = 30.0;
        let pad = 12.0;
        let section_gap = 8.0;

        let total_rows =
            menu.pinned_destinations.len() + menu.recent_destinations.len() + menu.tasks.len();
        let sections = usize::from(!menu.pinned_destinations.is_empty())
            + usize::from(!menu.recent_destinations.is_empty())
            + usize::from(!menu.tasks.is_empty());
        let ideal_h = (pad * 2.0
            + header_h
            + total_rows as f32 * row_h
            + sections.saturating_sub(1) as f32 * section_gap)
            .clamp(112.0, metrics.popup_card_max_h);
        let ideal_w = (metrics.popup_card_w * 0.84).clamp(240.0, 316.0);
        let panel = metrics.dock_anchored_panel(ideal_w, ideal_h, anchor_center_x);
        let header = b(
            panel.x + pad,
            panel.y + pad,
            (panel.w - 2.0 * pad).max(40.0),
            header_h,
        );

        let mut rows = Vec::with_capacity(total_rows);
        let mut y = header.y + header.h + 4.0;
        let max_y = panel.y + panel.h - pad;
        let row_w = (panel.w - 2.0 * pad).max(40.0);

        let push_row = |rows: &mut Vec<JumpListRowRect>,
                        y: &mut f32,
                        label: String,
                        action: JumpListAction| {
            if *y + row_h <= max_y + 0.5 {
                rows.push(JumpListRowRect {
                    label,
                    rect: b(panel.x + pad, *y, row_w, row_h),
                    action,
                });
                *y += row_h;
            }
        };

        for dest in &menu.pinned_destinations {
            push_row(
                &mut rows,
                &mut y,
                dest.title.clone(),
                JumpListAction::OpenDestination {
                    path: dest.path.clone(),
                    arguments: dest.arguments.clone(),
                },
            );
        }
        if !menu.pinned_destinations.is_empty() && !menu.recent_destinations.is_empty() {
            y += section_gap;
        }
        for dest in &menu.recent_destinations {
            push_row(
                &mut rows,
                &mut y,
                dest.title.clone(),
                JumpListAction::OpenDestination {
                    path: dest.path.clone(),
                    arguments: dest.arguments.clone(),
                },
            );
        }
        if (!menu.pinned_destinations.is_empty() || !menu.recent_destinations.is_empty())
            && !menu.tasks.is_empty()
        {
            y += section_gap;
        }
        for task in &menu.tasks {
            push_row(&mut rows, &mut y, task.label.clone(), task.action.clone());
        }

        Self {
            panel,
            header,
            rows,
        }
    }
}

/// Unified manager combining Badges, `ITaskbarList3` Progress Underlays, and Native Jump Lists.
#[derive(Clone, Debug, Default)]
pub struct BadgeJumpListManager {
    pub enabled: bool,
    pub badges: BadgeTracker,
    pub progress: ProgressTracker,
    pub jump_lists: JumpListStore,
}

impl BadgeJumpListManager {
    pub const fn const_new() -> Self {
        Self {
            enabled: true,
            badges: BadgeTracker::const_new(),
            progress: ProgressTracker::const_new(),
            jump_lists: JumpListStore::const_new(),
        }
    }

    pub fn tick(&mut self, dt_sec: f32, budget: &AdaptiveBudget) {
        self.badges.tick(dt_sec, budget);
        self.progress.tick(dt_sec, budget);
    }
}

// ============================================================================
// Helpers
// ============================================================================

pub fn normalize_aumid(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

fn sanitize_unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn decode_u16_z(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn read_u64_le(buf: &[u8], offset: usize) -> Option<u64> {
    let slice = buf.get(offset..offset.checked_add(8)?)?;
    Some(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn read_i32_le(buf: &[u8], offset: usize) -> Option<i32> {
    let slice = buf.get(offset..offset.checked_add(4)?)?;
    Some(i32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_ascii_z(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

fn read_utf16le_z(buf: &[u8]) -> String {
    let mut units = Vec::new();
    for &pair in buf.as_chunks::<2>().0 {
        let u = u16::from_le_bytes(pair);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    String::from_utf16_lossy(&units)
}

fn decode_utf16le_exact(buf: &[u8]) -> String {
    let units: Vec<u16> = buf
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&p| u16::from_le_bytes(p))
        .take_while(|&u| u != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

fn filetime_to_epoch_ms(ft: u64) -> u64 {
    // Windows FILETIME epoch (1601-01-01) to Unix epoch (1970-01-01) in 100ns ticks.
    const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
    ft.saturating_sub(EPOCH_DIFF_100NS) / 10_000
}

fn derive_destination_title(path: &str, hint: Option<&str>) -> String {
    if let Some(h) = hint.map(str::trim).filter(|s| !s.is_empty()) {
        return h.to_owned();
    }
    Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(path)
        .to_owned()
}

fn is_browser_app(app_id: &str, app_name: &str) -> bool {
    let combined = format!(
        "{} {}",
        app_id.to_ascii_lowercase(),
        app_name.to_ascii_lowercase()
    );
    [
        "chrome", "edge", "firefox", "brave", "opera", "vivaldi", "arc", "zen",
    ]
    .iter()
    .any(|k| combined.contains(k))
}

fn destination_matches_app(app_id: &str, app_name: &str, path: &str) -> bool {
    let ext = Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let app = format!(
        "{} {}",
        app_id.to_ascii_lowercase(),
        app_name.to_ascii_lowercase()
    );
    if app.contains("explorer") {
        return Path::new(path).is_dir() || ext.is_empty();
    }
    if app.contains("code") || app.contains("studio") || app.contains("cursor") {
        return matches!(
            ext.as_str(),
            "rs" | "ts"
                | "tsx"
                | "js"
                | "py"
                | "json"
                | "toml"
                | "md"
                | "lua"
                | "luau"
                | "code-workspace"
                | ""
        );
    }
    if app.contains("word") || app.contains("notepad") {
        return matches!(ext.as_str(), "doc" | "docx" | "txt" | "md" | "rtf");
    }
    if app.contains("photo") || app.contains("paint") || app.contains("figma") {
        return matches!(
            ext.as_str(),
            "png" | "jpg" | "jpeg" | "webp" | "svg" | "psd"
        );
    }
    true
}
