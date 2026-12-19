//! Feature #8: Glint Pocket — Magnetic File Shelf & Dropzone.
//!
//! Pure native Rust + Win32 implementation:
//! - Zero-copy file path staging shelf (`PocketShelf`) holding lightweight path references,
//!   file sizes, extensions, and thumbnail cache keys until dropped out or archived.
//! - Mouse drag-shake detector (`ShakeDetector`) tracking rapid directional reversals during
//!   active `MK_LBUTTON` drags plus right-edge and center-pill magnetic wake zones.
//! - Native Win32 OLE `CF_HDROP` (`DROPFILES` UTF-16LE buffer + `HGLOBAL` + `DragQueryFileW`)
//!   and `IShellItemImageFactory` shell thumbnail extraction helpers.
//! - 1-click bottom actions: pure-Rust uncompressed (Store, method 0) ZIP archive writer with
//!   IEEE 802.3 CRC-32, `SendToPhone` bridge handoff, `CopyPath`, `QuickOptimize`, and `Clear`.
//! - Responsive `320px` edge-docked `PocketShelfLayout` mathematically clamped across all 9
//!   viewport/DPI profiles with zero dock overlap or clipping.

use crate::{
    paint::{b, Box2, Picture},
    suite::SuiteAction,
    theme_studio::ResponsiveMetrics,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read, Write},
    mem::size_of,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr,
    time::{SystemTime, UNIX_EPOCH},
};
use windows::{
    core::{Interface, HSTRING},
    Win32::{
        Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, SIZE},
        Graphics::Gdi::{
            DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO,
            BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        },
        System::{
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT},
            Ole::{CF_HDROP, CF_UNICODETEXT},
        },
        UI::Shell::{
            DragQueryFileW, IShellItem, IShellItemImageFactory, SHCreateItemFromParsingName,
            DROPFILES, HDROP, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY, SIIGBF_RESIZETOFIT,
            SIIGBF_THUMBNAILONLY,
        },
    },
};

pub const MAX_POCKET_ITEMS: usize = 256;
pub const POCKET_IDEAL_WIDTH_DIP: f32 = 320.0;
pub const POCKET_MIN_HEIGHT_DIP: f32 = 220.0;
pub const POCKET_MAX_HEIGHT_DIP: f32 = 520.0;
pub const WAKE_EDGE_STRIP_DIP: f32 = 18.0;
pub const WAKE_DWELL_MS: u64 = 120;

const ZIP_LOCAL_FILE_HEADER_SIG: u32 = 0x0403_4b50;
const ZIP_CENTRAL_DIR_HEADER_SIG: u32 = 0x0201_4b50;
const ZIP_END_OF_CENTRAL_DIR_SIG: u32 = 0x0605_4b50;
const ZIP_FLAG_UTF8: u16 = 0x0800;
const MAX_ZIP_ARCHIVE_BYTES: u64 = 0xffff_fffe;

// ============================================================================
// Staged File Item & Zero-Copy Shelf
// ============================================================================

/// Lightweight zero-copy reference to a file or directory staged in Glint Pocket.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PocketItem {
    pub id: u64,
    pub path: PathBuf,
    pub file_name: String,
    pub extension: String,
    pub size_bytes: u64,
    pub is_dir: bool,
    pub thumbnail_key: String,
    pub staged_at_ms: u64,
    pub selected: bool,
}

impl PocketItem {
    /// Builds a staged reference by querying only filesystem metadata (never copying file contents).
    pub fn from_path(id: u64, path: PathBuf, staged_at_ms: u64) -> Self {
        let meta = fs::metadata(&path).ok();
        let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
        let size_bytes = if is_dir {
            0
        } else {
            meta.as_ref().map_or(0, |m| m.len())
        };
        let file_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let extension = if is_dir {
            "folder".to_owned()
        } else {
            path.extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default()
        };
        let modified_tag = meta
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        let norm = normalize_path_key(&path);
        let thumbnail_key = format!(
            "thumb:{:016x}:{size_bytes}:{modified_tag}",
            fnv1a64(norm.as_bytes())
        );

        Self {
            id,
            path,
            file_name,
            extension,
            size_bytes,
            is_dir,
            thumbnail_key,
            staged_at_ms,
            selected: true,
        }
    }
}

/// Edge where the magnetic Pocket shelf docks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PocketDockEdge {
    #[default]
    Right,
    Left,
}

/// 1-click bottom actions exposed on the Glint Pocket card.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PocketActionKind {
    Zip,
    SendToPhone,
    CopyPath,
    QuickOptimize,
    Clear,
}

impl PocketActionKind {
    pub const ALL: [Self; 5] = [
        Self::Zip,
        Self::SendToPhone,
        Self::CopyPath,
        Self::QuickOptimize,
        Self::Clear,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Zip => "Zip",
            Self::SendToPhone => "Send to Phone",
            Self::CopyPath => "Copy Path",
            Self::QuickOptimize => "Optimize",
            Self::Clear => "Clear",
        }
    }
}

/// Result produced by executing one of Glint Pocket's 1-click bottom actions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum PocketActionOutcome {
    Zipped {
        archive_path: PathBuf,
        file_count: usize,
        total_bytes: u64,
    },
    PhoneHandoffQueued {
        paths: Vec<PathBuf>,
        total_bytes: u64,
    },
    PathsCopied {
        text: String,
        count: usize,
        copied_to_os_clipboard: bool,
    },
    OptimizeDispatched {
        action: SuiteAction,
        count: usize,
    },
    Cleared {
        removed_count: usize,
    },
}

/// Summary returned after writing a pure-Rust uncompressed ZIP archive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZipWriteSummary {
    pub archive_path: PathBuf,
    pub entry_count: usize,
    pub total_uncompressed_bytes: u64,
    pub archive_size_bytes: u64,
}

// ============================================================================
// Mouse Drag-Shake Detector & Magnetic Edge/Pill Wake Zones
// ============================================================================

/// Configuration for rapid cursor-shake detection during an active OLE/file drag.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShakeConfig {
    /// Sliding sample window in milliseconds.
    pub window_ms: u64,
    /// Minimum directional travel in DIPs/pixels before a stroke counts.
    pub min_segment_px: f32,
    /// Number of directional reversals required within `window_ms` to wake Pocket.
    pub required_reversals: usize,
    /// Cooldown after firing to prevent double triggers during a single shake.
    pub cooldown_ms: u64,
}

impl Default for ShakeConfig {
    fn default() -> Self {
        Self {
            window_ms: 550,
            min_segment_px: 26.0,
            required_reversals: 3,
            cooldown_ms: 650,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct DragSample {
    x: f32,
    y: f32,
    t_ms: u64,
}

/// Which magnetic wake gesture opened Glint Pocket.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeTrigger {
    DragShake,
    RightEdgeZone,
    LeftEdgeZone,
    CenterPillZone,
    ManualHotkey,
}

/// Tracks cursor velocity reversals during active file drags (`MK_LBUTTON`) and edge/pill dwell.
#[derive(Clone, Debug)]
pub struct ShakeDetector {
    config: ShakeConfig,
    drag_active: bool,
    samples: VecDeque<DragSample>,
    last_trigger_ms: Option<u64>,
    dwell_zone: Option<WakeTrigger>,
    dwell_started_ms: Option<u64>,
}

impl Default for ShakeDetector {
    fn default() -> Self {
        Self::new(ShakeConfig::default())
    }
}

impl ShakeDetector {
    pub fn new(config: ShakeConfig) -> Self {
        Self {
            config,
            drag_active: false,
            samples: VecDeque::with_capacity(64),
            last_trigger_ms: None,
            dwell_zone: None,
            dwell_started_ms: None,
        }
    }

    pub fn config(&self) -> ShakeConfig {
        self.config
    }

    pub fn is_drag_active(&self) -> bool {
        self.drag_active
    }

    /// Marks the start or end of an active left-button file drag (`MK_LBUTTON`).
    pub fn set_drag_active(&mut self, active: bool) {
        if self.drag_active != active {
            self.drag_active = active;
            self.samples.clear();
            self.dwell_zone = None;
            self.dwell_started_ms = None;
        }
    }

    /// Feeds a cursor position sample during a drag. Returns `Some(WakeTrigger)` when either
    /// a rapid directional shake or an edge/center-pill magnetic wake zone triggers.
    pub fn record_sample(
        &mut self,
        x: f32,
        y: f32,
        t_ms: u64,
        metrics: Option<&ResponsiveMetrics>,
    ) -> Option<WakeTrigger> {
        if !self.drag_active || !x.is_finite() || !y.is_finite() {
            return None;
        }

        if let Some(last) = self.last_trigger_ms {
            if t_ms.saturating_sub(last) < self.config.cooldown_ms {
                return None;
            }
        }

        // Check magnetic wake zones first (right screen edge / center dock pill).
        if let Some(m) = metrics {
            if let Some(zone) = hit_wake_zone(x, y, m) {
                if self.dwell_zone == Some(zone) {
                    if let Some(start) = self.dwell_started_ms {
                        if t_ms.saturating_sub(start) >= WAKE_DWELL_MS {
                            self.last_trigger_ms = Some(t_ms);
                            self.dwell_zone = None;
                            self.dwell_started_ms = None;
                            self.samples.clear();
                            return Some(zone);
                        }
                    }
                } else {
                    self.dwell_zone = Some(zone);
                    self.dwell_started_ms = Some(t_ms);
                }
            } else {
                self.dwell_zone = None;
                self.dwell_started_ms = None;
            }
        }

        // Push sample and prune outside sliding window.
        self.samples.push_back(DragSample { x, y, t_ms });
        while let Some(front) = self.samples.front() {
            if t_ms.saturating_sub(front.t_ms) > self.config.window_ms {
                self.samples.pop_front();
            } else {
                break;
            }
        }
        while self.samples.len() > 96 {
            self.samples.pop_front();
        }

        let reversals_x =
            count_axis_reversals(self.samples.iter().map(|s| s.x), self.config.min_segment_px);
        let reversals_y =
            count_axis_reversals(self.samples.iter().map(|s| s.y), self.config.min_segment_px);
        if reversals_x >= self.config.required_reversals
            || reversals_y >= self.config.required_reversals
        {
            self.last_trigger_ms = Some(t_ms);
            self.samples.clear();
            return Some(WakeTrigger::DragShake);
        }

        None
    }
}

fn count_axis_reversals(coords: impl Iterator<Item = f32>, min_segment_px: f32) -> usize {
    let mut anchor: Option<f32> = None;
    let mut extreme: f32 = 0.0;
    let mut dir: i8 = 0; // -1 decreasing, +1 increasing, 0 undecided
    let mut reversals = 0usize;

    for v in coords {
        let Some(a) = anchor else {
            anchor = Some(v);
            extreme = v;
            continue;
        };
        if dir == 0 {
            let delta = v - a;
            if delta.abs() >= min_segment_px {
                dir = if delta > 0.0 { 1 } else { -1 };
                extreme = v;
            }
        } else if dir > 0 {
            if v > extreme {
                extreme = v;
            } else if extreme - v >= min_segment_px {
                reversals += 1;
                dir = -1;
                extreme = v;
            }
        } else if v < extreme {
            extreme = v;
        } else if v - extreme >= min_segment_px {
            reversals += 1;
            dir = 1;
            extreme = v;
        }
    }
    reversals
}

/// Computes the right-edge magnetic trigger strip for a viewport.
pub fn right_edge_wake_zone(metrics: &ResponsiveMetrics) -> Box2 {
    let h = (metrics.usable_overlay_h * 0.62).clamp(120.0, 420.0);
    let y = metrics.safe_margin_top + (metrics.usable_overlay_h - h) * 0.5;
    b(
        (metrics.viewport_w - WAKE_EDGE_STRIP_DIP).max(0.0),
        y.round(),
        WAKE_EDGE_STRIP_DIP,
        h.round(),
    )
}

/// Computes the center dock pill drop wake target for a viewport.
pub fn center_pill_wake_zone(metrics: &ResponsiveMetrics) -> Box2 {
    let dock = metrics.dock_band();
    let w = metrics.dock_center_pill_w.min(dock.w);
    let x = ((metrics.viewport_w - w) * 0.5).clamp(dock.x, (dock.x + dock.w - w).max(dock.x));
    let h = metrics.dock_pill_height.min(dock.h);
    let y = dock.y + (dock.h - h) * 0.5;
    b(x.round(), y.round(), w, h)
}

/// Returns which magnetic wake zone contains `(x, y)` in logical DIPs, if any.
pub fn hit_wake_zone(x: f32, y: f32, metrics: &ResponsiveMetrics) -> Option<WakeTrigger> {
    if right_edge_wake_zone(metrics).has(x, y) {
        return Some(WakeTrigger::RightEdgeZone);
    }
    if center_pill_wake_zone(metrics).has(x, y) {
        return Some(WakeTrigger::CenterPillZone);
    }
    None
}

// ============================================================================
// Responsive Edge-Docked 320px Layout
// ============================================================================

/// Complete Nightfall geometry for the edge-docked Glint Pocket shelf.
#[derive(Clone, Debug, PartialEq)]
pub struct PocketShelfLayout {
    pub edge: PocketDockEdge,
    pub card: Box2,
    pub header: Box2,
    pub drop_area: Box2,
    pub item_rows: Vec<Box2>,
    pub action_bar: Box2,
    pub action_buttons: Vec<(PocketActionKind, Box2)>,
    pub wake_edge_zone: Box2,
    pub wake_pill_zone: Box2,
    pub corner_radius: f32,
}

impl PocketShelfLayout {
    /// Computes an edge-docked `320px` Nightfall Pocket card guaranteed never to clip or overlap
    /// `metrics.dock_band()` across all 9 resolution/DPI profiles.
    pub fn compute(metrics: &ResponsiveMetrics, item_count: usize, edge: PocketDockEdge) -> Self {
        let header_h = 44.0;
        let action_bar_h = 52.0;
        let pad = 12.0;
        let row_h = 48.0;
        let row_gap = 6.0;

        let visible_rows = item_count.clamp(1, 6);
        let ideal_body_h =
            visible_rows as f32 * row_h + visible_rows.saturating_sub(1) as f32 * row_gap + 16.0;
        let ideal_h = (header_h + action_bar_h + pad * 2.0 + ideal_body_h)
            .clamp(POCKET_MIN_HEIGHT_DIP, POCKET_MAX_HEIGHT_DIP);
        let (card_w, card_h) = metrics.clamp_card(POCKET_IDEAL_WIDTH_DIP, ideal_h);

        let min_x = metrics.safe_margin_x;
        let max_x = (metrics.viewport_w - metrics.safe_margin_x - card_w).max(min_x);
        let x = match edge {
            PocketDockEdge::Right => max_x,
            PocketDockEdge::Left => min_x,
        };
        let min_y = metrics.safe_margin_top;
        let max_y =
            (metrics.viewport_h - metrics.dock_height - metrics.safe_margin_bottom - card_h)
                .max(min_y);
        let y = (min_y + (metrics.usable_overlay_h - card_h) * 0.5).clamp(min_y, max_y);

        let card = b(x.round(), y.round(), card_w, card_h);
        let inner_x = card.x + pad;
        let inner_w = (card.w - pad * 2.0).max(80.0);

        let header = b(inner_x, card.y + pad, inner_w, header_h);
        let action_bar = b(
            inner_x,
            (card.y + card.h - pad - action_bar_h).max(header.y + header.h),
            inner_w,
            action_bar_h,
        );

        let drop_y = header.y + header.h + 6.0;
        let drop_h = (action_bar.y - drop_y - 8.0).max(40.0);
        let drop_area = b(inner_x, drop_y, inner_w, drop_h);

        let mut item_rows = Vec::with_capacity(item_count.min(visible_rows));
        let mut cur_y = drop_area.y + 4.0;
        for _ in 0..item_count.min(visible_rows) {
            if cur_y + row_h <= drop_area.y + drop_area.h + 0.5 {
                item_rows.push(b(
                    drop_area.x + 4.0,
                    cur_y,
                    (drop_area.w - 8.0).max(40.0),
                    row_h,
                ));
                cur_y += row_h + row_gap;
            }
        }

        // Lay out 5 equal-width 1-click bottom action pills cleanly inside action_bar.
        let btn_gap = 6.0;
        let btn_count = PocketActionKind::ALL.len();
        let btn_w = ((action_bar.w - btn_gap * (btn_count.saturating_sub(1) as f32))
            / btn_count as f32)
            .max(24.0);
        let btn_h = (action_bar.h - 10.0).max(24.0);
        let btn_y = action_bar.y + (action_bar.h - btn_h) * 0.5;
        let mut action_buttons = Vec::with_capacity(btn_count);
        for (idx, kind) in PocketActionKind::ALL.into_iter().enumerate() {
            let bx = action_bar.x + idx as f32 * (btn_w + btn_gap);
            action_buttons.push((kind, b(bx, btn_y, btn_w, btn_h)));
        }

        Self {
            edge,
            card,
            header,
            drop_area,
            item_rows,
            action_bar,
            action_buttons,
            wake_edge_zone: right_edge_wake_zone(metrics),
            wake_pill_zone: center_pill_wake_zone(metrics),
            corner_radius: 22.0,
        }
    }
}

// ============================================================================
// Glint Pocket Shelf State Machine
// ============================================================================

/// Stateful controller for #8 Glint Pocket.
#[derive(Clone, Debug)]
pub struct PocketShelf {
    items: Vec<PocketItem>,
    next_id: u64,
    visible: bool,
    pinned_open: bool,
    edge: PocketDockEdge,
    last_wake_trigger: Option<WakeTrigger>,
    pub shake: ShakeDetector,
}

impl Default for PocketShelf {
    fn default() -> Self {
        Self::new()
    }
}

impl PocketShelf {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            next_id: 1,
            visible: false,
            pinned_open: false,
            edge: PocketDockEdge::Right,
            last_wake_trigger: None,
            shake: ShakeDetector::default(),
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn is_pinned_open(&self) -> bool {
        self.pinned_open
    }

    pub fn edge(&self) -> PocketDockEdge {
        self.edge
    }

    pub fn set_edge(&mut self, edge: PocketDockEdge) {
        self.edge = edge;
    }

    pub fn set_pinned_open(&mut self, pinned: bool) {
        self.pinned_open = pinned;
        if pinned {
            self.visible = true;
        }
    }

    pub fn last_wake_trigger(&self) -> Option<WakeTrigger> {
        self.last_wake_trigger
    }

    pub fn open(&mut self, trigger: WakeTrigger) {
        self.visible = true;
        self.last_wake_trigger = Some(trigger);
    }

    pub fn close(&mut self) {
        if !self.pinned_open {
            self.visible = false;
        }
    }

    pub fn force_close(&mut self) {
        self.pinned_open = false;
        self.visible = false;
    }

    pub fn items(&self) -> &[PocketItem] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn total_bytes(&self) -> u64 {
        self.items.iter().map(|i| i.size_bytes).sum()
    }

    /// Processes a drag cursor sample; automatically wakes and opens the shelf on shake or edge dwell.
    pub fn on_drag_cursor(
        &mut self,
        x: f32,
        y: f32,
        t_ms: u64,
        metrics: Option<&ResponsiveMetrics>,
    ) -> Option<WakeTrigger> {
        let trigger = self.shake.record_sample(x, y, t_ms, metrics)?;
        self.open(trigger);
        Some(trigger)
    }

    /// Stages 1..N file paths without copying any bytes on disk. Deduplicates by normalized path.
    /// Returns the number of newly staged items.
    pub fn stage_paths<I, P>(&mut self, paths: I, now_ms: u64) -> usize
    where
        I: IntoIterator<Item = P>,
        P: Into<PathBuf>,
    {
        let mut added = 0usize;
        for raw in paths {
            if self.items.len() >= MAX_POCKET_ITEMS {
                break;
            }
            let path = raw.into();
            if path.as_os_str().is_empty() {
                continue;
            }
            let key = normalize_path_key(&path);
            if self
                .items
                .iter()
                .any(|existing| normalize_path_key(&existing.path) == key)
            {
                continue;
            }
            let id = self.next_id;
            self.next_id = self.next_id.saturating_add(1);
            self.items.push(PocketItem::from_path(id, path, now_ms));
            added += 1;
        }
        if added > 0 {
            self.visible = true;
        }
        added
    }

    /// Removes a single staged item by ID.
    pub fn remove_item(&mut self, id: u64) -> bool {
        let before = self.items.len();
        self.items.retain(|i| i.id != id);
        self.items.len() != before
    }

    /// Toggles selection of an item for selective batch actions.
    pub fn toggle_select(&mut self, id: u64) -> Option<bool> {
        let item = self.items.iter_mut().find(|i| i.id == id)?;
        item.selected = !item.selected;
        Some(item.selected)
    }

    /// Returns selected paths, or all staged paths if none are explicitly selected.
    pub fn target_paths(&self) -> Vec<PathBuf> {
        let selected: Vec<PathBuf> = self
            .items
            .iter()
            .filter(|i| i.selected)
            .map(|i| i.path.clone())
            .collect();
        if selected.is_empty() {
            self.items.iter().map(|i| i.path.clone()).collect()
        } else {
            selected
        }
    }

    /// Clears all staged references from the shelf.
    pub fn clear(&mut self) -> usize {
        let n = self.items.len();
        self.items.clear();
        n
    }

    /// Executes a 1-click bottom action (`Zip`, `SendToPhone`, `CopyPath`, `QuickOptimize`, `Clear`).
    pub fn execute_action(
        &mut self,
        kind: PocketActionKind,
        zip_destination: Option<&Path>,
        optimize_preset: Option<&str>,
        execute_win32: bool,
    ) -> Result<PocketActionOutcome, String> {
        match kind {
            PocketActionKind::Clear => {
                let removed_count = self.clear();
                Ok(PocketActionOutcome::Cleared { removed_count })
            }
            PocketActionKind::CopyPath => {
                let paths = self.target_paths();
                if paths.is_empty() {
                    return Err("Glint Pocket is empty".into());
                }
                let text = paths
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("\r\n");
                let copied_to_os_clipboard = if execute_win32 {
                    copy_text_to_win32_clipboard(&text).is_ok()
                } else {
                    false
                };
                Ok(PocketActionOutcome::PathsCopied {
                    text,
                    count: paths.len(),
                    copied_to_os_clipboard,
                })
            }
            PocketActionKind::SendToPhone => {
                let paths = self.target_paths();
                if paths.is_empty() {
                    return Err("Glint Pocket is empty".into());
                }
                let total_bytes = self
                    .items
                    .iter()
                    .filter(|i| paths.contains(&i.path))
                    .map(|i| i.size_bytes)
                    .sum();
                Ok(PocketActionOutcome::PhoneHandoffQueued { paths, total_bytes })
            }
            PocketActionKind::QuickOptimize => {
                let paths = self.target_paths();
                if paths.is_empty() {
                    return Err("Glint Pocket is empty".into());
                }
                let preset = optimize_preset
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("discord_8mb_lossless")
                    .to_owned();
                let string_paths: Vec<String> = paths
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect();
                let count = string_paths.len();
                Ok(PocketActionOutcome::OptimizeDispatched {
                    action: SuiteAction::BatchConvertFiles {
                        paths: string_paths,
                        preset,
                    },
                    count,
                })
            }
            PocketActionKind::Zip => {
                let paths = self.target_paths();
                if paths.is_empty() {
                    return Err("Glint Pocket is empty".into());
                }
                let dest = match zip_destination {
                    Some(p) => p.to_path_buf(),
                    None => default_zip_output_path(&paths),
                };
                let summary = write_store_zip(&paths, &dest).map_err(|e| e.to_string())?;
                Ok(PocketActionOutcome::Zipped {
                    archive_path: summary.archive_path,
                    file_count: summary.entry_count,
                    total_bytes: summary.total_uncompressed_bytes,
                })
            }
        }
    }

    /// Computes responsive layout for the current shelf contents.
    pub fn layout(&self, metrics: &ResponsiveMetrics) -> PocketShelfLayout {
        PocketShelfLayout::compute(metrics, self.items.len(), self.edge)
    }

    pub fn summary(&self) -> String {
        if self.items.is_empty() {
            "Shelf empty · Drag-shake or drop files".to_owned()
        } else {
            format!(
                "{} file(s) staged · {}",
                self.items.len(),
                format_bytes(self.total_bytes())
            )
        }
    }
}

fn default_zip_output_path(paths: &[PathBuf]) -> PathBuf {
    let parent = paths
        .first()
        .and_then(|p| p.parent())
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    parent.join(format!("glint-pocket-{ts}.zip"))
}

// ============================================================================
// Pure-Rust Uncompressed (Store, Method 0) ZIP Archive Writer + IEEE CRC-32
// ============================================================================

/// Standard IEEE 802.3 CRC-32 checksum used by ZIP archives.
pub fn crc32_ieee(data: &[u8]) -> u32 {
    crc32_update(0, data)
}

pub fn crc32_update(crc: u32, data: &[u8]) -> u32 {
    let mut c = !crc;
    for &byte in data {
        c ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (c & 1).wrapping_neg();
            c = (c >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !c
}

struct CentralDirRecord {
    name_bytes: Vec<u8>,
    crc32: u32,
    size: u32,
    dos_time: u16,
    dos_date: u16,
    local_header_offset: u32,
    external_attrs: u32,
}

/// Writes a standards-compliant ZIP archive (Method 0 / Store, UTF-8 names, IEEE CRC-32)
/// with zero external crate dependencies. Supports both files and nested directories.
pub fn write_store_zip(inputs: &[PathBuf], dest_zip: &Path) -> io::Result<ZipWriteSummary> {
    if inputs.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "cannot create empty zip archive",
        ));
    }

    // Collect flattened (archive_entry_name, source_path, is_dir) tuples safely.
    let mut entries: Vec<(String, PathBuf, bool)> = Vec::new();
    let mut used_names = std::collections::HashSet::new();
    for input in inputs {
        if !input.exists() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("path not found: {}", input.display()),
            ));
        }
        let base_name =
            sanitize_zip_segment(input.file_name().and_then(|s| s.to_str()).unwrap_or("item"));
        if input.is_dir() {
            collect_dir_entries(input, &base_name, &mut entries, &mut used_names, 0)?;
        } else {
            let unique = deduplicate_zip_name(&base_name, &mut used_names);
            entries.push((unique, input.clone(), false));
        }
    }

    if let Some(parent) = dest_zip.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let mut out = io::BufWriter::new(File::create(dest_zip)?);
    let mut offset: u64 = 0;
    let mut total_uncompressed: u64 = 0;
    let mut central_records: Vec<CentralDirRecord> = Vec::with_capacity(entries.len());
    let mut copy_buf = vec![0u8; 64 * 1024];

    for (entry_name, src_path, is_dir) in &entries {
        if offset > MAX_ZIP_ARCHIVE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "archive exceeds standard 32-bit ZIP offset limit",
            ));
        }
        let local_offset = offset as u32;
        let name_bytes = entry_name.as_bytes().to_vec();
        if name_bytes.len() > u16::MAX as usize {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "zip entry path exceeds 65535 bytes",
            ));
        }
        let (dos_date, dos_time) = file_dos_timestamp(src_path);

        if *is_dir {
            write_local_header(&mut out, &name_bytes, 0, 0, dos_time, dos_date)?;
            offset += 30 + name_bytes.len() as u64;
            central_records.push(CentralDirRecord {
                name_bytes,
                crc32: 0,
                size: 0,
                dos_time,
                dos_date,
                local_header_offset: local_offset,
                external_attrs: 0x10, // DOS directory attribute
            });
            continue;
        }

        // First pass: compute exact size + CRC-32 in streaming chunks (constant RAM!).
        let mut reader = File::open(src_path)?;
        let mut crc = 0u32;
        let mut file_size = 0u64;
        loop {
            let n = reader.read(&mut copy_buf)?;
            if n == 0 {
                break;
            }
            crc = crc32_update(crc, &copy_buf[..n]);
            file_size = file_size.saturating_add(n as u64);
            if file_size > MAX_ZIP_ARCHIVE_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::FileTooLarge,
                    "individual file exceeds 4 GiB standard ZIP limit",
                ));
            }
        }

        let size32 = file_size as u32;
        write_local_header(&mut out, &name_bytes, crc, size32, dos_time, dos_date)?;
        offset += 30 + name_bytes.len() as u64;

        // Second pass: stream payload bytes directly into ZIP.
        let mut payload_reader = File::open(src_path)?;
        let mut written = 0u64;
        loop {
            let n = payload_reader.read(&mut copy_buf)?;
            if n == 0 {
                break;
            }
            out.write_all(&copy_buf[..n])?;
            written += n as u64;
        }
        if written != file_size {
            return Err(io::Error::other(
                "file size changed while archiving into Glint Pocket ZIP",
            ));
        }
        offset += file_size;
        total_uncompressed = total_uncompressed.saturating_add(file_size);

        central_records.push(CentralDirRecord {
            name_bytes,
            crc32: crc,
            size: size32,
            dos_time,
            dos_date,
            local_header_offset: local_offset,
            external_attrs: 0x20, // DOS archive attribute
        });
    }

    if central_records.len() > u16::MAX as usize || offset > MAX_ZIP_ARCHIVE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            "too many entries or archive offset overflow",
        ));
    }

    let cd_offset = offset as u32;
    let mut cd_size: u64 = 0;
    for rec in &central_records {
        write_central_header(&mut out, rec)?;
        cd_size += 46 + rec.name_bytes.len() as u64;
    }
    if cd_size > MAX_ZIP_ARCHIVE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            "central directory exceeds 32-bit ZIP limit",
        ));
    }

    // End of Central Directory record (22 bytes).
    let count16 = central_records.len() as u16;
    out.write_all(&ZIP_END_OF_CENTRAL_DIR_SIG.to_le_bytes())?;
    out.write_all(&0u16.to_le_bytes())?; // disk number
    out.write_all(&0u16.to_le_bytes())?; // central dir start disk
    out.write_all(&count16.to_le_bytes())?; // entries on this disk
    out.write_all(&count16.to_le_bytes())?; // total entries
    out.write_all(&(cd_size as u32).to_le_bytes())?;
    out.write_all(&cd_offset.to_le_bytes())?;
    out.write_all(&0u16.to_le_bytes())?; // comment len
    out.flush()?;

    let archive_size_bytes = offset + cd_size + 22;
    Ok(ZipWriteSummary {
        archive_path: dest_zip.to_path_buf(),
        entry_count: central_records.len(),
        total_uncompressed_bytes: total_uncompressed,
        archive_size_bytes,
    })
}

fn write_local_header(
    out: &mut impl Write,
    name: &[u8],
    crc32: u32,
    size: u32,
    dos_time: u16,
    dos_date: u16,
) -> io::Result<()> {
    out.write_all(&ZIP_LOCAL_FILE_HEADER_SIG.to_le_bytes())?;
    out.write_all(&20u16.to_le_bytes())?; // version needed (2.0)
    out.write_all(&ZIP_FLAG_UTF8.to_le_bytes())?;
    out.write_all(&0u16.to_le_bytes())?; // compression method = 0 (Store)
    out.write_all(&dos_time.to_le_bytes())?;
    out.write_all(&dos_date.to_le_bytes())?;
    out.write_all(&crc32.to_le_bytes())?;
    out.write_all(&size.to_le_bytes())?; // compressed size
    out.write_all(&size.to_le_bytes())?; // uncompressed size
    out.write_all(&(name.len() as u16).to_le_bytes())?;
    out.write_all(&0u16.to_le_bytes())?; // extra field length
    out.write_all(name)?;
    Ok(())
}

fn write_central_header(out: &mut impl Write, rec: &CentralDirRecord) -> io::Result<()> {
    out.write_all(&ZIP_CENTRAL_DIR_HEADER_SIG.to_le_bytes())?;
    out.write_all(&20u16.to_le_bytes())?; // version made by
    out.write_all(&20u16.to_le_bytes())?; // version needed
    out.write_all(&ZIP_FLAG_UTF8.to_le_bytes())?;
    out.write_all(&0u16.to_le_bytes())?; // method = Store
    out.write_all(&rec.dos_time.to_le_bytes())?;
    out.write_all(&rec.dos_date.to_le_bytes())?;
    out.write_all(&rec.crc32.to_le_bytes())?;
    out.write_all(&rec.size.to_le_bytes())?;
    out.write_all(&rec.size.to_le_bytes())?;
    out.write_all(&(rec.name_bytes.len() as u16).to_le_bytes())?;
    out.write_all(&0u16.to_le_bytes())?; // extra len
    out.write_all(&0u16.to_le_bytes())?; // comment len
    out.write_all(&0u16.to_le_bytes())?; // disk number start
    out.write_all(&0u16.to_le_bytes())?; // internal attrs
    out.write_all(&rec.external_attrs.to_le_bytes())?;
    out.write_all(&rec.local_header_offset.to_le_bytes())?;
    out.write_all(&rec.name_bytes)?;
    Ok(())
}

fn collect_dir_entries(
    dir: &Path,
    prefix: &str,
    out: &mut Vec<(String, PathBuf, bool)>,
    used: &mut std::collections::HashSet<String>,
    depth: usize,
) -> io::Result<()> {
    if depth > 32 {
        return Ok(());
    }
    let dir_name = format!("{}/", prefix.trim_end_matches('/'));
    if used.insert(dir_name.to_ascii_lowercase()) {
        out.push((dir_name.clone(), dir.to_path_buf(), true));
    }
    let mut children: Vec<PathBuf> = fs::read_dir(dir)?.flatten().map(|e| e.path()).collect();
    children.sort();
    for child in children {
        // Avoid following directory symlinks/junctions into loops.
        let Ok(meta) = fs::symlink_metadata(&child) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let seg = sanitize_zip_segment(
            child
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("entry"),
        );
        let rel = format!("{dir_name}{seg}");
        if meta.is_dir() {
            collect_dir_entries(&child, &rel, out, used, depth + 1)?;
        } else if meta.is_file() {
            let unique = deduplicate_zip_name(&rel, used);
            out.push((unique, child, false));
        }
    }
    Ok(())
}

fn sanitize_zip_segment(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|&c| c != '/' && c != '\\' && c != '\0' && !c.is_control())
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "file".to_owned()
    } else {
        cleaned
    }
}

fn deduplicate_zip_name(candidate: &str, used: &mut std::collections::HashSet<String>) -> String {
    if used.insert(candidate.to_ascii_lowercase()) {
        return candidate.to_owned();
    }
    let (prefix, ext) = match candidate.rsplit_once('.') {
        Some((stem, e)) if !stem.ends_with('/') => (stem, Some(e)),
        _ => (candidate, None),
    };
    for n in 2..10_000 {
        let next = match ext {
            Some(e) => format!("{prefix}_{n}.{e}"),
            None => format!("{prefix}_{n}"),
        };
        if used.insert(next.to_ascii_lowercase()) {
            return next;
        }
    }
    format!("{candidate}_dup")
}

fn file_dos_timestamp(path: &Path) -> (u16, u16) {
    let secs = fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    unix_secs_to_dos_date_time(secs)
}

fn unix_secs_to_dos_date_time(secs: u64) -> (u16, u16) {
    // Civil date from Unix days (Howard Hinnant algorithm), clamped to DOS 1980..2107.
    let days = (secs / 86_400) as i64;
    let rem = (secs % 86_400) as u32;
    let hour = (rem / 3600) as u16;
    let minute = ((rem % 3600) / 60) as u16;
    let second = ((rem % 60) / 2) as u16;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u16;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u16;
    if month <= 2 {
        year += 1;
    }

    let dos_year = (year.clamp(1980, 2107) - 1980) as u16;
    let dos_date = (dos_year << 9) | ((month & 0x0f) << 5) | (day & 0x1f);
    let dos_time = ((hour & 0x1f) << 11) | ((minute & 0x3f) << 5) | (second & 0x1f);
    (dos_date, dos_time)
}

// ============================================================================
// Native Win32 OLE CF_HDROP, Clipboard & IShellItemImageFactory Helpers
// ============================================================================

/// Encodes file paths into the exact Win32 `CF_HDROP` (`DROPFILES` + double-null UTF-16LE) payload.
pub fn build_cf_hdrop_bytes(paths: &[PathBuf]) -> Vec<u8> {
    let header_size = size_of::<DROPFILES>();
    let mut wide_units: Vec<u16> = Vec::new();
    for path in paths {
        if path.as_os_str().is_empty() {
            continue;
        }
        wide_units.extend(OsStr::new(path.as_os_str()).encode_wide());
        wide_units.push(0);
    }
    wide_units.push(0); // Double-null terminator required by CF_HDROP.

    let mut out = Vec::with_capacity(header_size + wide_units.len() * 2);
    let header = DROPFILES {
        pFiles: header_size as u32,
        pt: Default::default(),
        fNC: false.into(),
        fWide: true.into(),
    };
    let header_bytes = unsafe {
        std::slice::from_raw_parts((&header as *const DROPFILES).cast::<u8>(), header_size)
    };
    out.extend_from_slice(header_bytes);
    for u in wide_units {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out
}

/// Parses a raw Win32 `CF_HDROP` (`DROPFILES`) byte payload back into file paths.
pub fn parse_cf_hdrop_bytes(bytes: &[u8]) -> Result<Vec<PathBuf>, String> {
    let header_size = size_of::<DROPFILES>();
    if bytes.len() < header_size {
        return Err("CF_HDROP buffer smaller than DROPFILES header".into());
    }
    let header: DROPFILES = unsafe { ptr::read_unaligned(bytes.as_ptr().cast::<DROPFILES>()) };
    let offset = header.pFiles as usize;
    if offset < header_size || offset > bytes.len() {
        return Err("CF_HDROP pFiles offset out of range".into());
    }
    let payload = &bytes[offset..];
    let mut paths = Vec::new();
    if header.fWide.as_bool() {
        let mut units = Vec::with_capacity(payload.len() / 2);
        for &chunk in payload.as_chunks::<2>().0 {
            units.push(u16::from_le_bytes(chunk));
        }
        let mut start = 0usize;
        while start < units.len() {
            let Some(rel_end) = units[start..].iter().position(|&u| u == 0) else {
                break;
            };
            if rel_end == 0 {
                break;
            }
            let s = String::from_utf16_lossy(&units[start..start + rel_end]);
            paths.push(PathBuf::from(s));
            start += rel_end + 1;
        }
    } else {
        let mut start = 0usize;
        while start < payload.len() {
            let Some(rel_end) = payload[start..].iter().position(|&b| b == 0) else {
                break;
            };
            if rel_end == 0 {
                break;
            }
            let s = String::from_utf8_lossy(&payload[start..start + rel_end]).into_owned();
            paths.push(PathBuf::from(s));
            start += rel_end + 1;
        }
    }
    Ok(paths)
}

/// Extracts dropped file paths directly from a live Win32 `HDROP` handle via `DragQueryFileW`.
pub fn extract_paths_from_hdrop(hdrop: HDROP) -> Vec<PathBuf> {
    if hdrop.0.is_null() {
        return Vec::new();
    }
    let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) }.min(MAX_POCKET_ITEMS as u32);
    let mut out = Vec::with_capacity(count as usize);
    for idx in 0..count {
        let needed = unsafe { DragQueryFileW(hdrop, idx, None) };
        if needed == 0 || needed > 32_767 {
            continue;
        }
        let mut buf = vec![0u16; needed as usize + 1];
        let written = unsafe { DragQueryFileW(hdrop, idx, Some(&mut buf)) };
        if written > 0 {
            out.push(PathBuf::from(String::from_utf16_lossy(
                &buf[..written as usize],
            )));
        }
    }
    out
}

/// Allocates a Win32 `GMEM_MOVEABLE` `HGLOBAL` containing a valid `CF_HDROP` payload for
/// OLE drag-out (`DoDragDrop`) or clipboard placement. Caller owns the returned handle.
pub fn alloc_cf_hdrop_hglobal(paths: &[PathBuf]) -> windows::core::Result<HGLOBAL> {
    let raw = build_cf_hdrop_bytes(paths);
    unsafe {
        let hglobal = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, raw.len())?;
        let dst = GlobalLock(hglobal);
        if dst.is_null() {
            let _ = GlobalFree(Some(hglobal));
            return Err(windows::core::Error::from_thread());
        }
        ptr::copy_nonoverlapping(raw.as_ptr(), dst.cast::<u8>(), raw.len());
        let _ = GlobalUnlock(hglobal);
        Ok(hglobal)
    }
}

/// Places staged files onto the Win32 clipboard in native `CF_HDROP` format so they can be
/// pasted directly into File Explorer, Discord, Slack, or Figma.
pub fn copy_files_to_win32_clipboard_hdrop(paths: &[PathBuf]) -> Result<(), String> {
    copy_files_with_owner(paths, None)
}

pub(crate) fn copy_files_with_owner(paths: &[PathBuf], owner: Option<HWND>) -> Result<(), String> {
    if paths.is_empty() {
        return Err("no paths to copy".into());
    }
    let hglobal = alloc_cf_hdrop_hglobal(paths).map_err(|e| e.to_string())?;
    unsafe {
        if OpenClipboard(owner).is_err() {
            let _ = GlobalFree(Some(hglobal));
            return Err("OpenClipboard failed".into());
        }
        if EmptyClipboard().is_err() {
            let _ = CloseClipboard();
            let _ = GlobalFree(Some(hglobal));
            return Err("Could not replace the clipboard.".into());
        }
        let res = SetClipboardData(u32::from(CF_HDROP.0), Some(HANDLE(hglobal.0)));
        let _ = CloseClipboard();
        if res.is_err() {
            let _ = GlobalFree(Some(hglobal));
            return Err("SetClipboardData(CF_HDROP) failed".into());
        }
    }
    Ok(())
}

/// Copies UTF-16 text (`CF_UNICODETEXT`) to the Win32 clipboard cleanly.
pub fn copy_text_to_win32_clipboard(text: &str) -> Result<(), String> {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let byte_len = wide.len() * 2;
    unsafe {
        let hglobal =
            GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, byte_len).map_err(|e| e.to_string())?;
        let dst = GlobalLock(hglobal);
        if dst.is_null() {
            let _ = GlobalFree(Some(hglobal));
            return Err("GlobalLock failed".into());
        }
        ptr::copy_nonoverlapping(wide.as_ptr().cast::<u8>(), dst.cast::<u8>(), byte_len);
        let _ = GlobalUnlock(hglobal);

        if OpenClipboard(None).is_err() {
            let _ = GlobalFree(Some(hglobal));
            return Err("OpenClipboard failed".into());
        }
        let _ = EmptyClipboard();
        let res = SetClipboardData(u32::from(CF_UNICODETEXT.0), Some(HANDLE(hglobal.0)));
        let _ = CloseClipboard();
        if res.is_err() {
            let _ = GlobalFree(Some(hglobal));
            return Err("SetClipboardData(CF_UNICODETEXT) failed".into());
        }
    }
    Ok(())
}

/// Extracts a shell preview thumbnail (or crisp shell icon fallback) via `IShellItemImageFactory`.
pub fn extract_shell_thumbnail(path: &Path, size_px: i32) -> Option<Picture> {
    let target = size_px.clamp(32, 256);
    let _com = super::ComGuard::init_sta();
    unsafe {
        let item: IShellItem =
            SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None).ok()?;
        let factory: IShellItemImageFactory = item.cast().ok()?;
        let sz = SIZE {
            cx: target,
            cy: target,
        };
        let bmp = factory
            .GetImage(
                sz,
                SIIGBF_THUMBNAILONLY | SIIGBF_RESIZETOFIT | SIIGBF_BIGGERSIZEOK,
            )
            .or_else(|_| factory.GetImage(sz, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK))
            .ok()?;

        let mut bm = BITMAP::default();
        GetObjectW(
            bmp.into(),
            size_of::<BITMAP>() as i32,
            Some((&mut bm as *mut BITMAP).cast()),
        );
        let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
        let mut picture = None;
        if w > 0 && h > 0 && w <= 512 && h <= 512 {
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut data = vec![0u8; (w * h * 4) as usize];
            let dc = GetDC(None);
            if !dc.is_invalid() {
                let lines = GetDIBits(
                    dc,
                    bmp,
                    0,
                    h as u32,
                    Some(data.as_mut_ptr().cast()),
                    &mut info,
                    DIB_RGB_COLORS,
                );
                ReleaseDC(None, dc);
                if lines > 0 {
                    picture = Some(Picture {
                        data,
                        w: w as u32,
                        h: h as u32,
                    });
                }
            }
        }
        let _ = DeleteObject(bmp.into());
        picture
    }
}

// ============================================================================
// Helpers
// ============================================================================

fn normalize_path_key(path: &Path) -> String {
    path.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Concise human-readable byte size formatting (`1.4 MB`, `24.6 KB`, `512 B`).
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}
