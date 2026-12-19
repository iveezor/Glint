//! Feature #31: Smart Dock Auto-Folders & Pop-Out Stacks.
//!
//! Provides:
//! - Pinned Folder Stacks (`Downloads`, `Desktop`, `Screenshots`, `Projects`, or any path)
//!   and Smart App Group Stacks (`Creative`, `Dev`, `Games`, or custom curated groups).
//! - Live directory enumeration with `NewestFirst`, `NameAsc`, and `SizeDesc` sorting.
//! - Responsive `Grid` (4x3 adaptive) and `List` (bottom-nearest newest) pop-out geometry
//!   strictly anchored above the dock icon with zero dock overlap or viewport clipping.
//! - Drag-out validated path list + Win32 `CF_HDROP` (`DROPFILES`) payload encoder.
//! - Safe drop-to-move / drop-to-copy batch helper with collision-free naming.
//! - Real Win32 `ReadDirectoryChangesW` background folder watcher (with overlapped I/O &
//!   clean `CancelIoEx` shutdown) + fast synchronous `FolderDeltaFingerprint` polling.

use crate::{
    paint::{b, Box2},
    shell,
    theme_studio::{ResponsiveMetrics, ViewportClass},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{btree_map::Entry, BTreeMap},
    fs, io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc,
    },
    thread::{self, JoinHandle},
    time::UNIX_EPOCH,
};
use windows::{
    core::HSTRING,
    Win32::{
        Foundation::{CloseHandle, ERROR_IO_PENDING, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0},
        Storage::FileSystem::{
            CreateFileW, ReadDirectoryChangesW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED,
            FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_CREATION, FILE_NOTIFY_CHANGE_DIR_NAME,
            FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        },
        System::{
            Threading::{CreateEventW, SetEvent, WaitForMultipleObjects, INFINITE},
            IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
        },
        UI::Shell::{FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Pictures},
    },
};

const MAX_ENUMERATED_ITEMS: usize = 256;

/// Visual presentation mode of an opened dock stack pop-out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StackViewMode {
    /// 4x3 large thumbnail grid (adapting cleanly on compact/portrait viewports).
    #[default]
    Grid,
    /// Vertical file list with newest item anchored at the bottom nearest the cursor/icon.
    List,
}

/// Sort order for folder stack items.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StackSortOrder {
    #[default]
    NewestFirst,
    NameAsc,
    SizeDesc,
}

/// Curated Smart App Group preset categories.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmartGroupPreset {
    Creative,
    Dev,
    Games,
    Custom,
}

/// Semantic file/entry category for Nightfall badge/icon tinting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StackItemKind {
    Folder,
    Image,
    Document,
    Code,
    Archive,
    Media,
    App,
    Other,
}

impl StackItemKind {
    pub fn from_path(path: &Path, is_dir: bool) -> Self {
        if is_dir {
            return Self::Folder;
        }
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "bmp" | "ico" | "psd" | "avif" => {
                Self::Image
            }
            "pdf" | "doc" | "docx" | "txt" | "md" | "rtf" | "xlsx" | "pptx" | "csv" => {
                Self::Document
            }
            "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "lua" | "luau" | "toml" | "json"
            | "yaml" | "yml" | "c" | "cpp" | "h" | "cs" | "go" | "html" | "css" => Self::Code,
            "zip" | "7z" | "rar" | "tar" | "gz" | "zst" | "xz" => Self::Archive,
            "mp4" | "mkv" | "mov" | "webm" | "mp3" | "wav" | "flac" | "ogg" => Self::Media,
            "exe" | "lnk" | "msi" | "appx" => Self::App,
            _ => Self::Other,
        }
    }
}

/// One entry inside a Folder Stack or Smart App Group Stack.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StackEntry {
    pub name: String,
    pub path: PathBuf,
    pub kind: StackItemKind,
    pub is_dir: bool,
    pub size_bytes: u64,
    pub modified_epoch_ms: u64,
}

/// App entry stored inside a Smart App Group stack.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmartAppRef {
    pub app_id: String,
    pub display_name: String,
    pub launch_target: String,
}

/// Distinguishes a live OS folder stack from a curated Smart App Group stack.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum StackSource {
    Folder {
        path: PathBuf,
    },
    AppGroup {
        preset: SmartGroupPreset,
        apps: Vec<SmartAppRef>,
    },
}

/// Lightweight deterministic fingerprint for incremental directory change polling.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderDeltaFingerprint {
    pub dir_modified_ms: u64,
    pub entry_count: usize,
    pub content_hash: u64,
}

/// Complete configuration + cached contents of one pinned dock stack.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockStack {
    pub id: String,
    pub title: String,
    pub source: StackSource,
    pub view_mode: StackViewMode,
    pub sort_order: StackSortOrder,
    pub show_hidden: bool,
    #[serde(default)]
    pub entries: Vec<StackEntry>,
    #[serde(default)]
    pub fingerprint: FolderDeltaFingerprint,
}

impl DockStack {
    pub fn folder(id: impl Into<String>, title: impl Into<String>, path: PathBuf) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            source: StackSource::Folder { path },
            view_mode: StackViewMode::Grid,
            sort_order: StackSortOrder::NewestFirst,
            show_hidden: false,
            entries: Vec::new(),
            fingerprint: FolderDeltaFingerprint::default(),
        }
    }

    pub fn app_group(
        id: impl Into<String>,
        title: impl Into<String>,
        preset: SmartGroupPreset,
        apps: Vec<SmartAppRef>,
    ) -> Self {
        let mut stack = Self {
            id: id.into(),
            title: title.into(),
            source: StackSource::AppGroup { preset, apps },
            view_mode: StackViewMode::Grid,
            sort_order: StackSortOrder::NameAsc,
            show_hidden: false,
            entries: Vec::new(),
            fingerprint: FolderDeltaFingerprint::default(),
        };
        stack.refresh();
        stack
    }

    /// Creates built-in Windows known-folder stacks (`downloads`, `desktop`, `screenshots`, `documents`).
    pub fn known_folder_path(slug: &str) -> Option<PathBuf> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "downloads" => known_dir(&FOLDERID_Downloads),
            "desktop" => known_dir(&FOLDERID_Desktop),
            "documents" => known_dir(&FOLDERID_Documents),
            "screenshots" => known_dir(&FOLDERID_Pictures).map(|p| {
                let ss = p.join("Screenshots");
                if ss.exists() {
                    ss
                } else {
                    p
                }
            }),
            _ => None,
        }
    }

    /// Refreshes entries from disk (or app group list) and returns `true` if contents changed.
    pub fn refresh(&mut self) -> bool {
        match &self.source {
            StackSource::Folder { path } => {
                let (entries, fp) = enumerate_folder(path, self.sort_order, self.show_hidden);
                let changed = fp != self.fingerprint || entries != self.entries;
                self.entries = entries;
                self.fingerprint = fp;
                changed
            }
            StackSource::AppGroup { apps, .. } => {
                let mut entries: Vec<StackEntry> = apps
                    .iter()
                    .map(|a| StackEntry {
                        name: a.display_name.clone(),
                        path: PathBuf::from(&a.launch_target),
                        kind: StackItemKind::App,
                        is_dir: false,
                        size_bytes: 0,
                        modified_epoch_ms: 0,
                    })
                    .collect();
                if self.sort_order == StackSortOrder::NameAsc {
                    entries.sort_by_key(|a| a.name.to_lowercase());
                }
                let changed = entries != self.entries;
                self.entries = entries;
                changed
            }
        }
    }

    /// Fast incremental delta check: refreshes entries ONLY if directory mtime or entry digest changed.
    pub fn poll_delta(&mut self) -> bool {
        let StackSource::Folder { path } = &self.source else {
            return false;
        };
        let next_fp = compute_folder_fingerprint(path, self.show_hidden);
        if next_fp != self.fingerprint {
            return self.refresh();
        }
        false
    }

    /// Returns entries ordered for visual presentation.
    ///
    /// In `List` mode with `NewestFirst`, reverses the slice so the newest item appears at the
    /// **bottom** directly above the dock icon nearest the cursor (Product Bible #31).
    pub fn presentation_entries(&self) -> Vec<&StackEntry> {
        let mut refs: Vec<&StackEntry> = self.entries.iter().collect();
        if self.view_mode == StackViewMode::List && self.sort_order == StackSortOrder::NewestFirst {
            refs.reverse();
        }
        refs
    }

    /// Returns validated canonical paths ready for OLE drag-out (`CF_HDROP` / `DoDragDrop`).
    pub fn drag_out_paths(&self, indices: &[usize]) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for &idx in indices {
            if let Some(entry) = self.entries.get(idx) {
                if entry.path.exists() && !out.contains(&entry.path) {
                    out.push(entry.path.clone());
                }
            }
        }
        out
    }

    /// Drops external files into this folder stack (Copy or Move).
    pub fn drop_files(
        &mut self,
        sources: &[PathBuf],
        op: DropFileOp,
    ) -> io::Result<DropBatchResult> {
        let StackSource::Folder { path } = &self.source else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "cannot drop filesystem files into an app-group stack",
            ));
        };
        let result = drop_files_into_folder(sources, path, op)?;
        self.refresh();
        Ok(result)
    }
}

/// Enumerates a live directory into sorted `StackEntry` items + deterministic fingerprint.
pub fn enumerate_folder(
    dir: &Path,
    sort: StackSortOrder,
    show_hidden: bool,
) -> (Vec<StackEntry>, FolderDeltaFingerprint) {
    let dir_modified_ms = fs::metadata(dir)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64);

    let Ok(rd) = fs::read_dir(dir) else {
        return (Vec::new(), FolderDeltaFingerprint::default());
    };

    let mut entries = Vec::new();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !show_hidden && is_shell_noise_name(&name) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let is_dir = meta.is_dir();
        let size_bytes = if is_dir { 0 } else { meta.len() };
        let modified_epoch_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_millis() as u64);
        let kind = StackItemKind::from_path(&path, is_dir);
        hash = fnv1a_mix(hash, name.as_bytes());
        hash = fnv1a_mix(hash, &size_bytes.to_le_bytes());
        hash = fnv1a_mix(hash, &modified_epoch_ms.to_le_bytes());
        entries.push(StackEntry {
            name,
            path,
            kind,
            is_dir,
            size_bytes,
            modified_epoch_ms,
        });
        if entries.len() >= MAX_ENUMERATED_ITEMS {
            break;
        }
    }

    sort_entries(&mut entries, sort);
    let fp = FolderDeltaFingerprint {
        dir_modified_ms,
        entry_count: entries.len(),
        content_hash: hash,
    };
    (entries, fp)
}

fn compute_folder_fingerprint(dir: &Path, show_hidden: bool) -> FolderDeltaFingerprint {
    let (_, fp) = enumerate_folder(dir, StackSortOrder::NameAsc, show_hidden);
    fp
}

fn sort_entries(entries: &mut [StackEntry], sort: StackSortOrder) {
    match sort {
        StackSortOrder::NewestFirst => {
            entries.sort_by(|a, b| {
                b.modified_epoch_ms
                    .cmp(&a.modified_epoch_ms)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
        }
        StackSortOrder::NameAsc => {
            entries.sort_by(|a, b| {
                b.is_dir
                    .cmp(&a.is_dir)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
        }
        StackSortOrder::SizeDesc => {
            entries.sort_by(|a, b| {
                b.size_bytes
                    .cmp(&a.size_bytes)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
        }
    }
}

// ============================================================================
// Responsive Pop-Out Layout (`Grid` 4x3 & `List`) Anchored Above Dock Icon
// ============================================================================

/// Hit target inside a stack pop-out surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StackHit {
    None,
    ToggleViewMode,
    CycleSort,
    OpenInExplorer,
    Item(usize),
    PrevPage,
    NextPage,
}

/// Positioned tile or row inside an opened stack pop-out.
#[derive(Clone, Debug, PartialEq)]
pub struct StackSlotRect {
    pub entry_index: usize,
    pub name: String,
    pub kind: StackItemKind,
    pub rect: Box2,
    pub icon_rect: Box2,
    pub label_rect: Box2,
}

/// Complete responsive geometry for an opened Nightfall Dock Stack pop-out.
#[derive(Clone, Debug, PartialEq)]
pub struct StackPopupLayout {
    pub stack_id: String,
    pub view_mode: StackViewMode,
    pub panel: Box2,
    pub header: Box2,
    pub view_toggle_btn: Box2,
    pub sort_btn: Box2,
    pub explorer_btn: Box2,
    pub cols: usize,
    pub rows: usize,
    pub page: usize,
    pub total_pages: usize,
    pub prev_page_btn: Option<Box2>,
    pub next_page_btn: Option<Box2>,
    pub slots: Vec<StackSlotRect>,
}

impl StackPopupLayout {
    /// Computes zero-overlap, zero-clipping `Grid` (4x3 adaptive) or `List` layout strictly
    /// anchored above the dock icon at `anchor_center_x`.
    pub fn compute(
        metrics: &ResponsiveMetrics,
        anchor_center_x: f32,
        stack: &DockStack,
        page: usize,
    ) -> Self {
        let pad = 14.0;
        let header_h = 34.0;
        let footer_h = 26.0;
        let items = stack.presentation_entries();

        match stack.view_mode {
            StackViewMode::Grid => {
                let (cols, max_rows) = match metrics.class {
                    ViewportClass::Portrait if metrics.usable_overlay_w < 540.0 => (3usize, 4usize),
                    ViewportClass::Compact => (4, 3),
                    _ => (4, 3),
                };
                let page_cap = (cols * max_rows).max(1);
                let total_pages = items.len().max(1).div_ceil(page_cap);
                let page = page.min(total_pages.saturating_sub(1));
                let start = page * page_cap;
                let page_slice = &items[start..items.len().min(start + page_cap)];
                let rows = page_slice.len().max(1).div_ceil(cols).min(max_rows);

                let ideal_tile_w = 92.0;
                let ideal_tile_h = 94.0;
                let gap = 10.0;
                let ideal_w = pad * 2.0 + cols as f32 * ideal_tile_w + (cols - 1) as f32 * gap;
                let has_pager = total_pages > 1;
                let ideal_h = pad * 2.0
                    + header_h
                    + 8.0
                    + rows as f32 * ideal_tile_h
                    + rows.saturating_sub(1) as f32 * gap
                    + if has_pager { footer_h + 6.0 } else { 0.0 };

                let panel = metrics.dock_anchored_panel(ideal_w, ideal_h, anchor_center_x);
                let inner_w = (panel.w - 2.0 * pad).max(120.0);
                let header = b(panel.x + pad, panel.y + pad, inner_w, header_h);
                let (view_toggle_btn, sort_btn, explorer_btn) = header_controls(header);

                let grid_top = header.y + header.h + 8.0;
                let grid_bottom =
                    panel.y + panel.h - pad - if has_pager { footer_h + 6.0 } else { 0.0 };
                let grid_h = (grid_bottom - grid_top).max(60.0);
                let tile_w = ((inner_w - (cols - 1) as f32 * gap) / cols as f32).max(48.0);
                let tile_h =
                    ((grid_h - rows.saturating_sub(1) as f32 * gap) / rows as f32).max(48.0);

                let mut slots = Vec::with_capacity(page_slice.len());
                for (i, entry) in page_slice.iter().enumerate() {
                    let r = i / cols;
                    let c = i % cols;
                    let tx = panel.x + pad + c as f32 * (tile_w + gap);
                    let ty = grid_top + r as f32 * (tile_h + gap);
                    let rect = b(tx.round(), ty.round(), tile_w.floor(), tile_h.floor());
                    let icon_side = (tile_h * 0.52).clamp(24.0, 48.0).min(tile_w - 12.0);
                    let icon_rect = b(
                        rect.x + (rect.w - icon_side) * 0.5,
                        rect.y + 8.0,
                        icon_side,
                        icon_side,
                    );
                    let label_y = icon_rect.y + icon_rect.h + 4.0;
                    let label_rect = b(
                        rect.x + 4.0,
                        label_y,
                        (rect.w - 8.0).max(12.0),
                        (rect.y + rect.h - label_y - 4.0).max(12.0),
                    );
                    slots.push(StackSlotRect {
                        entry_index: start + i,
                        name: entry.name.clone(),
                        kind: entry.kind,
                        rect,
                        icon_rect,
                        label_rect,
                    });
                }

                let (prev_page_btn, next_page_btn) = pager_buttons(panel, pad, footer_h, has_pager);
                Self {
                    stack_id: stack.id.clone(),
                    view_mode: StackViewMode::Grid,
                    panel,
                    header,
                    view_toggle_btn,
                    sort_btn,
                    explorer_btn,
                    cols,
                    rows,
                    page,
                    total_pages,
                    prev_page_btn,
                    next_page_btn,
                    slots,
                }
            }
            StackViewMode::List => {
                let row_h = 34.0;
                let row_gap = 4.0;
                let max_visible_rows = (((metrics.usable_overlay_h - pad * 2.0 - header_h - 44.0)
                    / (row_h + row_gap))
                    .floor() as usize)
                    .clamp(3, 10);
                let total_pages = items.len().max(1).div_ceil(max_visible_rows);
                let page = page.min(total_pages.saturating_sub(1));
                let start = page * max_visible_rows;
                let page_slice = &items[start..items.len().min(start + max_visible_rows)];
                let rows = page_slice.len().max(1);

                let has_pager = total_pages > 1;
                let ideal_w = metrics.popup_card_w.clamp(280.0, 360.0);
                let ideal_h = pad * 2.0
                    + header_h
                    + 8.0
                    + rows as f32 * row_h
                    + rows.saturating_sub(1) as f32 * row_gap
                    + if has_pager { footer_h + 6.0 } else { 0.0 };

                let panel = metrics.dock_anchored_panel(ideal_w, ideal_h, anchor_center_x);
                let inner_w = (panel.w - 2.0 * pad).max(120.0);
                let header = b(panel.x + pad, panel.y + pad, inner_w, header_h);
                let (view_toggle_btn, sort_btn, explorer_btn) = header_controls(header);

                let list_top = header.y + header.h + 8.0;
                let list_bottom =
                    panel.y + panel.h - pad - if has_pager { footer_h + 6.0 } else { 0.0 };
                let avail_h = (list_bottom - list_top).max(row_h);
                let eff_row_h = ((avail_h - rows.saturating_sub(1) as f32 * row_gap) / rows as f32)
                    .clamp(24.0, row_h);

                let mut slots = Vec::with_capacity(page_slice.len());
                for (i, entry) in page_slice.iter().enumerate() {
                    let ry = list_top + i as f32 * (eff_row_h + row_gap);
                    let rect = b(panel.x + pad, ry.round(), inner_w, eff_row_h.floor());
                    let icon_side = (eff_row_h - 10.0).clamp(16.0, 24.0);
                    let icon_rect = b(
                        rect.x + 8.0,
                        rect.y + (rect.h - icon_side) * 0.5,
                        icon_side,
                        icon_side,
                    );
                    let label_x = icon_rect.x + icon_rect.w + 8.0;
                    let label_rect = b(
                        label_x,
                        rect.y + 4.0,
                        (rect.x + rect.w - label_x - 8.0).max(24.0),
                        (rect.h - 8.0).max(12.0),
                    );
                    slots.push(StackSlotRect {
                        entry_index: start + i,
                        name: entry.name.clone(),
                        kind: entry.kind,
                        rect,
                        icon_rect,
                        label_rect,
                    });
                }

                let (prev_page_btn, next_page_btn) = pager_buttons(panel, pad, footer_h, has_pager);
                Self {
                    stack_id: stack.id.clone(),
                    view_mode: StackViewMode::List,
                    panel,
                    header,
                    view_toggle_btn,
                    sort_btn,
                    explorer_btn,
                    cols: 1,
                    rows,
                    page,
                    total_pages,
                    prev_page_btn,
                    next_page_btn,
                    slots,
                }
            }
        }
    }

    pub fn hit_test(&self, x: f32, y: f32) -> StackHit {
        if self.view_toggle_btn.has(x, y) {
            return StackHit::ToggleViewMode;
        }
        if self.sort_btn.has(x, y) {
            return StackHit::CycleSort;
        }
        if self.explorer_btn.has(x, y) {
            return StackHit::OpenInExplorer;
        }
        if self.prev_page_btn.is_some_and(|r| r.has(x, y)) {
            return StackHit::PrevPage;
        }
        if self.next_page_btn.is_some_and(|r| r.has(x, y)) {
            return StackHit::NextPage;
        }
        if let Some(slot) = self.slots.iter().find(|s| s.rect.has(x, y)) {
            return StackHit::Item(slot.entry_index);
        }
        StackHit::None
    }
}

fn header_controls(header: Box2) -> (Box2, Box2, Box2) {
    let btn_h = 26.0_f32.min(header.h);
    let btn_y = header.y + (header.h - btn_h) * 0.5;
    let gap = 6.0;
    let exp_w = 28.0;
    let sort_w = 54.0;
    let view_w = 46.0;
    let exp_x = (header.x + header.w - exp_w).max(header.x);
    let sort_x = (exp_x - gap - sort_w).max(header.x);
    let view_x = (sort_x - gap - view_w).max(header.x);
    (
        b(view_x, btn_y, view_w, btn_h),
        b(sort_x, btn_y, sort_w, btn_h),
        b(exp_x, btn_y, exp_w, btn_h),
    )
}

fn pager_buttons(
    panel: Box2,
    pad: f32,
    footer_h: f32,
    has_pager: bool,
) -> (Option<Box2>, Option<Box2>) {
    if !has_pager {
        return (None, None);
    }
    let y = panel.y + panel.h - pad - footer_h;
    let btn_w = 56.0;
    (
        Some(b(panel.x + pad, y, btn_w, footer_h)),
        Some(b(panel.x + panel.w - pad - btn_w, y, btn_w, footer_h)),
    )
}

// ============================================================================
// Drag-Out (`CF_HDROP`) & Drop-to-Move / Copy Helpers
// ============================================================================

/// Encodes validated file paths into a Windows `CF_HDROP` (`DROPFILES` + UTF-16 double-null) buffer
/// ready for `GlobalAlloc` + `DoDragDrop` or clipboard staging.
pub fn build_cf_hdrop_payload(paths: &[PathBuf]) -> Vec<u8> {
    // Win32 DROPFILES struct is exactly 20 bytes:
    // pFiles (u32 = 20), pt.x (i32 = 0), pt.y (i32 = 0), fNC (i32 = 0), fWide (i32 = 1).
    let mut out = Vec::with_capacity(64 + paths.len() * 64);
    out.extend_from_slice(&20u32.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&1i32.to_le_bytes());

    for path in paths {
        let s = path.to_string_lossy();
        if s.is_empty() {
            continue;
        }
        for unit in s.encode_utf16() {
            out.extend_from_slice(&unit.to_le_bytes());
        }
        out.extend_from_slice(&0u16.to_le_bytes());
    }
    // Final double-null terminator.
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DropFileOp {
    Copy,
    Move,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropBatchResult {
    pub transferred: Vec<PathBuf>,
    pub skipped: Vec<String>,
}

/// Safely copies or moves files dropped onto a dock folder stack, generating collision-free names
/// (`report (1).pdf`) and handling cross-volume moves cleanly.
pub fn drop_files_into_folder(
    sources: &[PathBuf],
    dest_dir: &Path,
    op: DropFileOp,
) -> io::Result<DropBatchResult> {
    if !dest_dir.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "destination stack folder does not exist",
        ));
    }
    let canon_dest = fs::canonicalize(dest_dir).unwrap_or_else(|_| dest_dir.to_path_buf());
    let mut result = DropBatchResult::default();

    for src in sources {
        if !src.exists() {
            result.skipped.push(format!("missing: {}", src.display()));
            continue;
        }
        let Some(file_name) = src.file_name() else {
            result
                .skipped
                .push(format!("invalid name: {}", src.display()));
            continue;
        };
        let canon_src = fs::canonicalize(src).unwrap_or_else(|_| src.clone());
        if canon_src == canon_dest || (canon_src.is_dir() && canon_dest.starts_with(&canon_src)) {
            result.skipped.push(format!(
                "cannot move/copy folder into itself: {}",
                src.display()
            ));
            continue;
        }
        if op == DropFileOp::Move && canon_src.parent() == Some(canon_dest.as_path()) {
            result
                .skipped
                .push(format!("already in target folder: {}", src.display()));
            continue;
        }

        let target = unique_target_path(dest_dir, file_name);
        match op {
            DropFileOp::Copy => {
                if src.is_dir() {
                    copy_dir_recursive(src, &target)?;
                } else {
                    fs::copy(src, &target)?;
                }
            }
            DropFileOp::Move => {
                if fs::rename(src, &target).is_err() {
                    if src.is_dir() {
                        copy_dir_recursive(src, &target)?;
                        fs::remove_dir_all(src)?;
                    } else {
                        fs::copy(src, &target)?;
                        fs::remove_file(src)?;
                    }
                }
            }
        }
        result.transferred.push(target);
    }

    Ok(result)
}

fn unique_target_path(dir: &Path, file_name: &std::ffi::OsStr) -> PathBuf {
    let initial = dir.join(file_name);
    if !initial.exists() {
        return initial;
    }
    let stem = Path::new(file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("item");
    let ext = Path::new(file_name).extension().and_then(|s| s.to_str());
    for n in 1..=9_999u32 {
        let candidate = match ext {
            Some(e) if !e.is_empty() => dir.join(format!("{stem} ({n}).{e}")),
            _ => dir.join(format!("{stem} ({n})")),
        };
        if !candidate.exists() {
            return candidate;
        }
    }
    initial
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

// ============================================================================
// Real Win32 `ReadDirectoryChangesW` Background Watcher
// ============================================================================

/// Non-blocking Win32 `ReadDirectoryChangesW` watcher for a pinned stack directory.
/// Increments an atomic change generation counter whenever files are created, deleted,
/// renamed, or modified; shuts down cleanly without hanging on `Drop`.
pub struct DirectoryChangeWatcher {
    path: PathBuf,
    change_seq: Arc<AtomicU64>,
    stop_flag: Arc<AtomicBool>,
    stop_event_raw: isize,
    join: Option<JoinHandle<()>>,
}

impl DirectoryChangeWatcher {
    /// Wait for Windows to accept the first read, without waiting for a change.
    pub fn start(dir: &Path) -> io::Result<Self> {
        if !dir.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "watch path is not a directory",
            ));
        }
        let dir_handle = unsafe {
            CreateFileW(
                &HSTRING::from(dir.to_string_lossy().as_ref()),
                FILE_LIST_DIRECTORY.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                None,
            )
        }
        .map_err(|e| io::Error::other(e.to_string()))?;
        if dir_handle == INVALID_HANDLE_VALUE || dir_handle.is_invalid() {
            return Err(io::Error::last_os_error());
        }

        let stop_event = unsafe { CreateEventW(None, true, false, None) }.map_err(|e| {
            let _ = unsafe { CloseHandle(dir_handle) };
            io::Error::other(e.to_string())
        })?;
        let io_event = unsafe { CreateEventW(None, true, false, None) }.map_err(|e| {
            let _ = unsafe { CloseHandle(stop_event) };
            let _ = unsafe { CloseHandle(dir_handle) };
            io::Error::other(e.to_string())
        })?;

        let change_seq = Arc::new(AtomicU64::new(0));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let t_seq = Arc::clone(&change_seq);
        let t_stop = Arc::clone(&stop_flag);
        let dir_raw = dir_handle.0 as isize;
        let stop_raw = stop_event.0 as isize;
        let io_raw = io_event.0 as isize;

        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let join = thread::Builder::new()
            .name("glint-stack-watch".into())
            .spawn(move || {
                watch_dir_loop(dir_raw, stop_raw, io_raw, &t_seq, &t_stop, ready_tx);
            })
            .inspect_err(|_| {
                let _ = unsafe { CloseHandle(io_event) };
                let _ = unsafe { CloseHandle(stop_event) };
                let _ = unsafe { CloseHandle(dir_handle) };
            })?;

        let watcher = Self {
            path: dir.to_path_buf(),
            change_seq,
            stop_flag,
            stop_event_raw: stop_raw,
            join: Some(join),
        };
        // Construct the owner first so Drop also joins and closes the stop
        // event if the first request fails or the worker exits early.
        ready_rx
            .recv()
            .map_err(|_| io::Error::other("stack watcher exited during startup"))??;
        Ok(watcher)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn change_seq(&self) -> u64 {
        self.change_seq.load(Ordering::Acquire)
    }

    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        if !self.stop_flag.swap(true, Ordering::SeqCst) && self.stop_event_raw != 0 {
            unsafe {
                let _ = SetEvent(HANDLE(self.stop_event_raw as *mut core::ffi::c_void));
            }
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        if self.stop_event_raw != 0 {
            let raw = std::mem::replace(&mut self.stop_event_raw, 0);
            unsafe {
                let _ = CloseHandle(HANDLE(raw as *mut core::ffi::c_void));
            }
        }
    }
}

impl Drop for DirectoryChangeWatcher {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

fn watch_dir_loop(
    dir_raw: isize,
    stop_raw: isize,
    io_raw: isize,
    change_seq: &AtomicU64,
    stop_flag: &AtomicBool,
    ready: mpsc::SyncSender<io::Result<()>>,
) {
    let mut ready = Some(ready);
    let dir_h = HANDLE(dir_raw as *mut core::ffi::c_void);
    let stop_h = HANDLE(stop_raw as *mut core::ffi::c_void);
    let io_h = HANDLE(io_raw as *mut core::ffi::c_void);
    let mut buf = vec![0u32; 2048]; // 8 KiB aligned buffer for FILE_NOTIFY_INFORMATION
    let filter = FILE_NOTIFY_CHANGE_FILE_NAME
        | FILE_NOTIFY_CHANGE_DIR_NAME
        | FILE_NOTIFY_CHANGE_SIZE
        | FILE_NOTIFY_CHANGE_LAST_WRITE
        | FILE_NOTIFY_CHANGE_CREATION;

    while !stop_flag.load(Ordering::Acquire) {
        let mut overlapped = OVERLAPPED {
            hEvent: io_h,
            ..Default::default()
        };
        let mut bytes_returned = 0u32;
        let res = unsafe {
            ReadDirectoryChangesW(
                dir_h,
                buf.as_mut_ptr().cast(),
                (buf.len() * size_of::<u32>()) as u32,
                false,
                filter,
                Some(&mut bytes_returned),
                Some(&mut overlapped),
                None,
            )
        };
        if let Err(e) = res {
            if e.code() != ERROR_IO_PENDING.to_hresult() {
                if let Some(tx) = ready.take() {
                    let _ = tx.send(Err(io::Error::other(e)));
                }
                break;
            }
        }
        // Opening the directory alone does not subscribe to changes.
        if let Some(tx) = ready.take() {
            let _ = tx.send(Ok(()));
        }
        let handles = [stop_h, io_h];
        let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
        if wait.0 != WAIT_OBJECT_0.0 + 1 || stop_flag.load(Ordering::Acquire) {
            // Even on a failed wait, drain the outstanding read before
            // releasing the buffer and OVERLAPPED storage.
            unsafe {
                let _ = CancelIoEx(dir_h, Some(&overlapped));
                let _ = GetOverlappedResult(dir_h, &overlapped, &mut bytes_returned, true);
            }
            break;
        }
        if unsafe { GetOverlappedResult(dir_h, &overlapped, &mut bytes_returned, true) }.is_err() {
            break;
        }
        // An overflow completes with zero bytes and also requires a rescan.
        change_seq.fetch_add(1, Ordering::AcqRel);
    }

    unsafe {
        let _ = CloseHandle(io_h);
        let _ = CloseHandle(dir_h);
    }
}

// ============================================================================
// Unified Dock Stacks Manager
// ============================================================================

/// Stateful controller for Feature #31 Smart Dock Auto-Folders & Pop-Out Stacks.
#[derive(Clone, Debug, Default)]
pub struct DockStacksManager {
    pub enabled: bool,
    stacks: BTreeMap<String, DockStack>,
    pub active_stack_id: Option<String>,
    pub active_page: usize,
}

impl DockStacksManager {
    pub const fn const_new() -> Self {
        Self {
            enabled: true,
            stacks: BTreeMap::new(),
            active_stack_id: None,
            active_page: 0,
        }
    }

    pub fn add_folder_stack(
        &mut self,
        id: impl Into<String>,
        title: impl Into<String>,
        path: PathBuf,
    ) -> &DockStack {
        let id_str = normalize_stack_id(&id.into());
        let mut stack = DockStack::folder(id_str.clone(), title, path);
        stack.refresh();
        match self.stacks.entry(id_str) {
            Entry::Occupied(mut occ) => {
                occ.insert(stack);
                occ.into_mut()
            }
            Entry::Vacant(vac) => vac.insert(stack),
        }
    }

    pub fn add_app_group(
        &mut self,
        id: impl Into<String>,
        title: impl Into<String>,
        preset: SmartGroupPreset,
        apps: Vec<SmartAppRef>,
    ) -> &DockStack {
        let id_str = normalize_stack_id(&id.into());
        let stack = DockStack::app_group(id_str.clone(), title, preset, apps);
        match self.stacks.entry(id_str) {
            Entry::Occupied(mut occ) => {
                occ.insert(stack);
                occ.into_mut()
            }
            Entry::Vacant(vac) => vac.insert(stack),
        }
    }

    pub fn remove_stack(&mut self, id: &str) -> bool {
        let key = normalize_stack_id(id);
        if self.active_stack_id.as_deref() == Some(key.as_str()) {
            self.active_stack_id = None;
            self.active_page = 0;
        }
        self.stacks.remove(&key).is_some()
    }

    pub fn get(&self, id: &str) -> Option<&DockStack> {
        self.stacks.get(&normalize_stack_id(id))
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut DockStack> {
        self.stacks.get_mut(&normalize_stack_id(id))
    }

    pub fn len(&self) -> usize {
        self.stacks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.stacks.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &DockStack> {
        self.stacks.values()
    }

    /// Opens an existing stack by ID (auto-provisioning standard known folders like `downloads`
    /// on first open if not yet registered), refreshing its entries.
    pub fn open_stack(&mut self, id: &str) -> Option<&DockStack> {
        let key = normalize_stack_id(id);
        if !self.stacks.contains_key(&key) {
            let known_path = DockStack::known_folder_path(&key)?;
            let title = title_case_slug(&key);
            self.add_folder_stack(key.clone(), title, known_path);
        }
        if let Some(stack) = self.stacks.get_mut(&key) {
            stack.refresh();
        }
        self.active_stack_id = Some(key.clone());
        self.active_page = 0;
        self.stacks.get(&key)
    }

    pub fn close_active(&mut self) {
        self.active_stack_id = None;
        self.active_page = 0;
    }

    pub fn set_view_mode(&mut self, id: &str, mode: StackViewMode) -> bool {
        if let Some(s) = self.get_mut(id) {
            s.view_mode = mode;
            return true;
        }
        false
    }

    pub fn set_sort_order(&mut self, id: &str, sort: StackSortOrder) -> bool {
        if let Some(s) = self.get_mut(id) {
            s.sort_order = sort;
            s.refresh();
            return true;
        }
        false
    }

    /// Polls all folder stacks incrementally and returns IDs whose contents changed.
    pub fn poll_all_deltas(&mut self) -> Vec<String> {
        let mut changed = Vec::new();
        for (id, stack) in &mut self.stacks {
            if stack.poll_delta() {
                changed.push(id.clone());
            }
        }
        changed
    }

    /// Computes responsive pop-out geometry for the currently open stack anchored above `anchor_x`.
    pub fn active_layout(
        &self,
        metrics: &ResponsiveMetrics,
        anchor_center_x: f32,
    ) -> Option<StackPopupLayout> {
        let id = self.active_stack_id.as_deref()?;
        let stack = self.stacks.get(id)?;
        Some(StackPopupLayout::compute(
            metrics,
            anchor_center_x,
            stack,
            self.active_page,
        ))
    }
}

// ============================================================================
// Helpers
// ============================================================================

fn known_dir(id: &windows::core::GUID) -> Option<PathBuf> {
    let raw = shell::folder(id);
    if raw.is_empty() {
        None
    } else {
        Some(PathBuf::from(raw))
    }
}

fn normalize_stack_id(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

fn title_case_slug(slug: &str) -> String {
    let mut chars = slug.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
        None => "Stack".to_owned(),
    }
}

fn is_shell_noise_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with('.')
        || matches!(
            lower.as_str(),
            "desktop.ini" | "thumbs.db" | "ntuser.dat" | "$recycle.bin"
        )
}

fn fnv1a_mix(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}
