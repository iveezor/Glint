//! Feature #16: Exposé 2.0 — Drag-to-Virtual-Desktop, Desktop Rename/Close & Window Grouping.
//!
//! Pure native Rust + Win32/COM engine providing:
//! - Fluid drag-and-drop window card physics (`1.04x` magnetic lift, critically damped spring
//!   follower, Glacier drop-target virtual desktop pill bloom, and drop-to-pill flight).
//! - Real Win32 virtual desktop migration via `IVirtualDesktopManager::MoveWindowToDesktop`
//!   with safe COM initialization and graceful fallback for cross-process / restricted windows.
//! - Inline virtual desktop renaming, desktop closing with automatic window migration, and
//!   atomic JSON state persistence (`%LOCALAPPDATA%\Glint\expose-desktops.json`).
//! - Instant type-to-filter fuzzy subsequence matcher dimming non-matches smoothly to `0.20` alpha.
//! - Smart App Grouping cluster layout engine guaranteeing zero overlap and zero dock clipping
//!   across every resolution and DPI from 720p laptops to 4K@200%, Ultrawide, and Portrait.

use crate::{
    paint::{b, Box2},
    shell,
    suite::window_mgr::tiling::SpringScalar,
    theme_studio::{ResponsiveMetrics, ViewportClass},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    ffi::c_void,
    fmt, fs, io,
    path::{Path, PathBuf},
};
use windows::{
    core::{w, GUID, HSTRING, PCWSTR},
    Win32::{
        Foundation::HWND,
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL,
                COINIT_APARTMENTTHREADED,
            },
            Registry::{
                RegCloseKey, RegCreateKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
                HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_BINARY, REG_OPTION_NON_VOLATILE,
                REG_SZ,
            },
        },
        UI::Shell::{IVirtualDesktopManager, VirtualDesktopManager},
    },
};

pub const EXPOSE_STATE_SCHEMA_VERSION: u32 = 1;
pub const EXPOSE_STATE_FILENAME: &str = "expose-desktops.json";
pub const CARD_DRAG_LIFT_SCALE: f32 = 1.04;
pub const DRAG_START_THRESHOLD_DIP: f32 = 6.0;
pub const FILTER_MATCH_ALPHA: f32 = 1.0;
pub const FILTER_DIMMED_ALPHA: f32 = 0.20;
pub const GLACIER_BLOOM_RIM_ARGB: u32 = 0xff7cc6ff;
const MAX_DESKTOP_NAME_LEN: usize = 48;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExposeError {
    InvalidDesktopIndex(usize),
    CannotCloseLastDesktop,
    EmptyDesktopName,
    InvalidJson(String),
    Io(String),
}

impl fmt::Display for ExposeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDesktopIndex(i) => write!(f, "virtual desktop index {i} out of bounds"),
            Self::CannotCloseLastDesktop => write!(f, "cannot close the last virtual desktop"),
            Self::EmptyDesktopName => write!(f, "virtual desktop name cannot be empty"),
            Self::InvalidJson(e) => write!(f, "invalid Exposé desktop state JSON: {e}"),
            Self::Io(e) => write!(f, "Exposé state I/O error: {e}"),
        }
    }
}

impl std::error::Error for ExposeError {}

// ============================================================================
// Virtual Desktop Records, Registry Discovery & Real COM Move Helper
// ============================================================================

/// Persistent metadata for a single Windows 11 virtual desktop.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualDesktopRecord {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guid_bytes: Option<[u8; 16]>,
    pub name: String,
    #[serde(default)]
    pub custom_name: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wallpaper_path: Option<String>,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub window_hwnds: Vec<isize>,
}

impl VirtualDesktopRecord {
    pub fn synthetic(index: usize, name: impl Into<String>, active: bool) -> Self {
        Self {
            id: format!("desktop-{}", index + 1),
            guid_bytes: None,
            name: name.into(),
            custom_name: false,
            wallpaper_path: None,
            active,
            window_hwnds: Vec::new(),
        }
    }

    pub fn guid(&self) -> Option<GUID> {
        self.guid_bytes.map(guid_from_le_bytes)
    }
}

/// Converts a 16-byte Windows registry binary GUID blob into a `windows::core::GUID`.
pub fn guid_from_le_bytes(bytes: [u8; 16]) -> GUID {
    let data1 = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let data2 = u16::from_le_bytes([bytes[4], bytes[5]]);
    let data3 = u16::from_le_bytes([bytes[6], bytes[7]]);
    let data4 = [
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
    ];
    GUID {
        data1,
        data2,
        data3,
        data4,
    }
}

/// Formats a 16-byte registry GUID blob in canonical braced uppercase Windows format.
pub fn format_guid_braced(bytes: &[u8; 16]) -> String {
    let g = guid_from_le_bytes(*bytes);
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7],
    )
}

/// Parses registry `VirtualDesktopIDs` + `CurrentVirtualDesktop` binary blobs into desktop records.
pub fn parse_registry_desktops(
    ids_blob: &[u8],
    current_blob: &[u8],
    custom_names: &HashMap<String, String>,
) -> Vec<VirtualDesktopRecord> {
    let mut out = Vec::new();
    for (idx, arr) in ids_blob.as_chunks::<16>().0.iter().enumerate() {
        let id = format_guid_braced(arr);
        let active = current_blob.len() == 16 && current_blob == arr.as_slice();
        let reg_name = custom_names
            .get(&id)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty());
        let (name, custom_name) = match reg_name {
            Some(n) => (n.to_owned(), true),
            None => (format!("Desktop {}", idx + 1), false),
        };
        out.push(VirtualDesktopRecord {
            id,
            guid_bytes: Some(*arr),
            name,
            custom_name,
            wallpaper_path: None,
            active,
            window_hwnds: Vec::new(),
        });
    }
    if out.is_empty() {
        out.push(VirtualDesktopRecord::synthetic(0, "Desktop 1", true));
    } else if !out.iter().any(|d| d.active) {
        out[0].active = true;
    }
    out
}

/// Reads the live Windows 11 virtual desktop list from HKCU Explorer registry keys.
pub fn discover_system_desktops() -> Vec<VirtualDesktopRecord> {
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\VirtualDesktops"),
            Some(0),
            KEY_READ,
            &mut key,
        )
        .is_err()
        {
            return parse_registry_desktops(&[], &[], &HashMap::new());
        }
        let ids = read_reg_binary(key, w!("VirtualDesktopIDs"));
        let current = read_reg_binary(key, w!("CurrentVirtualDesktop"));
        let mut names = HashMap::new();
        for arr in ids.as_chunks::<16>().0 {
            let guid = format_guid_braced(arr);
            if let Some(n) = read_reg_desktop_name(key, &guid) {
                names.insert(guid, n);
            }
        }
        let _ = RegCloseKey(key);
        parse_registry_desktops(&ids, &current, &names)
    }
}

/// Writes a renamed desktop label to Windows 11's Explorer `VirtualDesktops\Desktops\{GUID}\Name`.
pub fn persist_desktop_name_to_registry(guid_braced: &str, name: &str) -> bool {
    let trimmed = sanitize_desktop_name(name);
    if trimmed.is_empty() || !guid_braced.starts_with('{') || !guid_braced.ends_with('}') {
        return false;
    }
    unsafe {
        let sub = HSTRING::from(format!(
            "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\VirtualDesktops\\Desktops\\{guid_braced}"
        ));
        let mut h = HKEY::default();
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &sub,
            Some(0),
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut h,
            None,
        )
        .is_err()
        {
            return false;
        }
        let wide: Vec<u16> = trimmed.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2);
        let ok = RegSetValueExW(h, w!("Name"), Some(0), REG_SZ, Some(bytes)).is_ok();
        let _ = RegCloseKey(h);
        ok
    }
}

struct ComScope(bool);

impl ComScope {
    fn enter() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        // S_OK (0) or S_FALSE (1) require a balanced CoUninitialize.
        Self(hr.0 == 0 || hr.0 == 1)
    }
}

impl Drop for ComScope {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

/// Outcome of migrating a window to a target virtual desktop.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum DesktopMoveResult {
    MovedViaCom {
        hwnd: isize,
        target_desktop_id: String,
    },
    MovedViaFallback {
        hwnd: isize,
        target_desktop_id: String,
        reason: String,
    },
    Failed {
        reason: String,
    },
}

impl DesktopMoveResult {
    pub fn succeeded(&self) -> bool {
        !matches!(self, Self::Failed { .. })
    }
}

/// Moves `hwnd` to `target_guid` using Win32 `IVirtualDesktopManager::MoveWindowToDesktop`,
/// A rejected cross-process move must not change the local window ledger.
pub fn move_window_to_desktop_com(
    hwnd: isize,
    target_desktop_id: &str,
    target_guid: Option<GUID>,
) -> DesktopMoveResult {
    if hwnd == 0 {
        return DesktopMoveResult::Failed {
            reason: "null window handle".into(),
        };
    }
    let Some(guid) = target_guid else {
        return DesktopMoveResult::Failed {
            reason: "Windows did not provide a desktop identifier".into(),
        };
    };

    let _com = ComScope::enter();
    unsafe {
        let mgr: windows::core::Result<IVirtualDesktopManager> =
            CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_ALL);
        match mgr {
            Ok(vdm) => {
                let win = HWND(hwnd as *mut c_void);
                match vdm.MoveWindowToDesktop(win, &guid) {
                    Ok(()) if vdm.GetWindowDesktopId(win).is_ok_and(|id| id == guid) => {
                        DesktopMoveResult::MovedViaCom {
                            hwnd,
                            target_desktop_id: target_desktop_id.to_owned(),
                        }
                    }
                    Ok(()) => DesktopMoveResult::Failed {
                        reason: "Windows did not confirm the new desktop".into(),
                    },
                    Err(e) => DesktopMoveResult::Failed {
                        reason: format!("Windows declined the desktop move ({})", e.code()),
                    },
                }
            }
            Err(e) => DesktopMoveResult::Failed {
                reason: format!("COM VirtualDesktopManager unavailable: {e}"),
            },
        }
    }
}

/// Queries `IVirtualDesktopManager::IsWindowOnCurrentVirtualDesktop` safely.
pub fn is_window_on_current_desktop(hwnd: HWND) -> Option<bool> {
    if hwnd.0.is_null() {
        return None;
    }
    let _com = ComScope::enter();
    unsafe {
        let vdm: IVirtualDesktopManager =
            CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_ALL).ok()?;
        vdm.IsWindowOnCurrentVirtualDesktop(hwnd)
            .ok()
            .map(|b| b.as_bool())
    }
}

/// Queries `IVirtualDesktopManager::GetWindowDesktopId` safely.
pub fn get_window_desktop_guid(hwnd: HWND) -> Option<GUID> {
    if hwnd.0.is_null() {
        return None;
    }
    let _com = ComScope::enter();
    unsafe {
        let vdm: IVirtualDesktopManager =
            CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_ALL).ok()?;
        vdm.GetWindowDesktopId(hwnd).ok()
    }
}

// ============================================================================
// Inline Desktop Renaming & Close-with-Window-Migration State Store
// ============================================================================

/// Interactive inline rename buffer for double-clicked desktop pills.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopRenameSession {
    pub desktop_index: usize,
    pub original_name: String,
    pub draft: String,
}

impl DesktopRenameSession {
    pub fn begin(desktop_index: usize, current_name: &str) -> Self {
        Self {
            desktop_index,
            original_name: current_name.to_owned(),
            draft: current_name.to_owned(),
        }
    }

    pub fn push_char(&mut self, ch: char) {
        if !ch.is_control() && self.draft.chars().count() < MAX_DESKTOP_NAME_LEN {
            self.draft.push(ch);
        }
    }

    pub fn backspace(&mut self) {
        self.draft.pop();
    }

    pub fn sanitized_draft(&self) -> String {
        sanitize_desktop_name(&self.draft)
    }
}

/// Summary returned when closing a virtual desktop and migrating its windows cleanly.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopCloseOutcome {
    pub closed_desktop_id: String,
    pub closed_desktop_name: String,
    pub migrated_to_id: String,
    pub migrated_to_index: usize,
    pub migrated_hwnds: Vec<isize>,
    pub move_results: Vec<DesktopMoveResult>,
}

/// Persistent JSON state for Exposé 2.0 desktop names, grouping preference, and migrations.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExposeDesktopState {
    #[serde(default = "default_expose_schema")]
    pub schema_version: u32,
    #[serde(default)]
    pub layout_mode: ExposeLayoutMode,
    #[serde(default)]
    pub dim_non_matches: bool,
    #[serde(default)]
    pub desktops: Vec<VirtualDesktopRecord>,
}

fn default_expose_schema() -> u32 {
    EXPOSE_STATE_SCHEMA_VERSION
}

impl Default for ExposeDesktopState {
    fn default() -> Self {
        Self {
            schema_version: EXPOSE_STATE_SCHEMA_VERSION,
            layout_mode: ExposeLayoutMode::SmartAppGroups,
            dim_non_matches: true,
            desktops: vec![
                VirtualDesktopRecord::synthetic(0, "Desktop 1", true),
                VirtualDesktopRecord::synthetic(1, "Desktop 2", false),
            ],
        }
    }
}

impl ExposeDesktopState {
    pub fn default_path() -> PathBuf {
        shell::data_file(EXPOSE_STATE_FILENAME)
    }

    pub fn load_from(path: &Path) -> Result<Self, ExposeError> {
        let raw = fs::read_to_string(path).map_err(|e| ExposeError::Io(e.to_string()))?;
        let mut parsed: Self =
            serde_json::from_str(&raw).map_err(|e| ExposeError::InvalidJson(e.to_string()))?;
        if parsed.desktops.is_empty() {
            parsed
                .desktops
                .push(VirtualDesktopRecord::synthetic(0, "Desktop 1", true));
        } else if !parsed.desktops.iter().any(|d| d.active) {
            parsed.desktops[0].active = true;
        }
        Ok(parsed)
    }

    pub fn save_to(&self, path: &Path) -> Result<(), ExposeError> {
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| ExposeError::InvalidJson(e.to_string()))?;
        write_atomic(path, json.as_bytes()).map_err(|e| ExposeError::Io(e.to_string()))
    }
}

// ============================================================================
// Instant Type-to-Filter Fuzzy Matcher (0.20 Alpha Non-Match Dimming)
// ============================================================================

/// Window descriptor consumed by Exposé 2.0 filtering, grouping, and drag-to-desktop.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExposeWindowItem {
    pub hwnd: isize,
    pub title: String,
    pub app_name: String,
    pub exe: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aumid: Option<String>,
    #[serde(default)]
    pub desktop_index: usize,
}

impl ExposeWindowItem {
    /// Canonical app grouping key preferring AUMID, then normalized exe, then app_name.
    pub fn group_key(&self) -> String {
        if let Some(aumid) = &self.aumid {
            let trimmed = aumid.trim();
            if !trimmed.is_empty() {
                return trimmed.to_ascii_lowercase();
            }
        }
        let exe = self
            .exe
            .trim()
            .to_ascii_lowercase()
            .trim_end_matches(".exe")
            .to_owned();
        if !exe.is_empty() {
            exe
        } else if !self.app_name.trim().is_empty() {
            self.app_name.trim().to_ascii_lowercase()
        } else {
            format!("hwnd:{}", self.hwnd)
        }
    }

    pub fn display_group_label(&self) -> String {
        if !self.app_name.trim().is_empty() {
            self.app_name.trim().to_owned()
        } else if !self.exe.trim().is_empty() {
            self.exe.trim().trim_end_matches(".exe").to_owned()
        } else {
            "Window".into()
        }
    }
}

/// Fuzzy match evaluation for one window card inside Exposé 2.0.
#[derive(Clone, Debug, PartialEq)]
pub struct ExposeFilterMatch {
    pub window_index: usize,
    pub hwnd: isize,
    pub matched: bool,
    pub score: i32,
    pub target_alpha: f32,
    pub is_top_match: bool,
}

/// Computes a responsive fuzzy subsequence score (higher = stronger match, `None` = no match).
pub fn fuzzy_match_score(haystack: &str, query: &str) -> Option<i32> {
    let q_chars: Vec<char> = query
        .trim()
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if q_chars.is_empty() {
        return Some(0);
    }
    let h_orig: Vec<char> = haystack.chars().collect();
    if h_orig.is_empty() || q_chars.len() > h_orig.len() {
        return None;
    }
    let h_lower: Vec<char> = h_orig.iter().map(|c| c.to_ascii_lowercase()).collect();

    // Fast exact / prefix / substring boosts checked first while still allowing fuzzy subsequence.
    let q_str: String = q_chars.iter().collect();
    let h_str: String = h_lower.iter().collect();
    let mut base_bonus = 0i32;
    if h_str == q_str {
        base_bonus += 1200;
    } else if h_str.starts_with(&q_str) {
        base_bonus += 800;
    } else if h_str
        .split(|c: char| !c.is_alphanumeric())
        .any(|tok| tok.starts_with(&q_str))
    {
        base_bonus += 520;
    } else if h_str.contains(&q_str) {
        base_bonus += 320;
    }

    // Greedy subsequence walk with word-boundary, camelCase, and consecutive-run bonuses.
    let mut qi = 0usize;
    let mut score = base_bonus;
    let mut prev_match: Option<usize> = None;
    let mut consecutive = 0i32;

    for (hi, &hc) in h_lower.iter().enumerate() {
        if hc != q_chars[qi] {
            continue;
        }
        let is_word_start = hi == 0
            || !h_orig[hi - 1].is_alphanumeric()
            || (h_orig[hi].is_uppercase() && h_orig[hi - 1].is_lowercase());
        if is_word_start {
            score += 55;
        }
        if let Some(prev) = prev_match {
            if hi == prev + 1 {
                consecutive += 1;
                score += 36 + consecutive * 8;
            } else {
                consecutive = 0;
                score -= ((hi - prev - 1) as i32).min(24);
            }
        } else {
            // Earlier first-character match ranks higher.
            score += (32 - hi as i32).max(0);
        }
        prev_match = Some(hi);
        qi += 1;
        if qi == q_chars.len() {
            break;
        }
    }

    if qi == q_chars.len() {
        Some(score.max(1))
    } else {
        None
    }
}

/// Evaluates instant type-to-filter across all windows, setting non-matches cleanly to `0.20` alpha.
pub fn filter_windows_v2(windows: &[ExposeWindowItem], query: &str) -> Vec<ExposeFilterMatch> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return windows
            .iter()
            .enumerate()
            .map(|(idx, w)| ExposeFilterMatch {
                window_index: idx,
                hwnd: w.hwnd,
                matched: true,
                score: 0,
                target_alpha: FILTER_MATCH_ALPHA,
                is_top_match: idx == 0,
            })
            .collect();
    }

    let mut best_idx: Option<usize> = None;
    let mut best_score = i32::MIN;
    let mut results = Vec::with_capacity(windows.len());

    for (idx, w) in windows.iter().enumerate() {
        let s_title = fuzzy_match_score(&w.title, trimmed);
        let s_app = fuzzy_match_score(&w.app_name, trimmed).map(|s| s + 25);
        let s_exe = fuzzy_match_score(&w.exe, trimmed);
        let top = [s_title, s_app, s_exe].into_iter().flatten().max();
        let (matched, score, target_alpha) = match top {
            Some(sc) => {
                if sc > best_score {
                    best_score = sc;
                    best_idx = Some(idx);
                }
                (true, sc, FILTER_MATCH_ALPHA)
            }
            None => (false, 0, FILTER_DIMMED_ALPHA),
        };
        results.push(ExposeFilterMatch {
            window_index: idx,
            hwnd: w.hwnd,
            matched,
            score,
            target_alpha,
            is_top_match: false,
        });
    }

    if let Some(bi) = best_idx {
        results[bi].is_top_match = true;
    }
    results
}

// ============================================================================
// Smart App Grouping Cluster Layout & Responsive Viewport Geometry
// ============================================================================

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExposeLayoutMode {
    FlatGrid,
    #[default]
    SmartAppGroups,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DropTarget {
    Desktop(usize),
    NewDesktop,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DesktopPillSlot {
    pub index: usize,
    pub desktop_id: String,
    pub name: String,
    pub active: bool,
    pub rect: Box2,
    pub close_rect: Option<Box2>,
    pub bloom: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExposeCardSlot {
    pub window_index: usize,
    pub hwnd: isize,
    pub frame: Box2,
    pub header: Box2,
    pub close_rect: Box2,
    pub thumb_well: Box2,
    pub alpha: f32,
    pub matched: bool,
    pub is_top_match: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AppClusterSlot {
    pub app_key: String,
    pub app_label: String,
    pub bounds: Box2,
    pub header_rect: Box2,
    pub cards: Vec<ExposeCardSlot>,
}

/// Complete responsive layout snapshot for Exposé 2.0 across any screen size & DPI.
#[derive(Clone, Debug, PartialEq)]
pub struct ExposeV2Layout {
    pub viewport_w: f32,
    pub viewport_h: f32,
    pub search_bar: Box2,
    pub desktop_strip: Box2,
    pub desktop_pills: Vec<DesktopPillSlot>,
    pub new_desktop_pill: Box2,
    pub stage: Box2,
    pub mode: ExposeLayoutMode,
    pub clusters: Vec<AppClusterSlot>,
    pub cards: Vec<ExposeCardSlot>,
}

impl ExposeV2Layout {
    /// Computes zero-overlap Exposé 2.0 geometry from `ResponsiveMetrics`.
    pub fn compute(
        metrics: &ResponsiveMetrics,
        windows: &[ExposeWindowItem],
        desktops: &[VirtualDesktopRecord],
        query: &str,
        mode: ExposeLayoutMode,
        dim_non_matches: bool,
    ) -> Self {
        let vw = metrics.viewport_w;
        let vh = metrics.viewport_h;

        // Top search bar cleanly inside top safe margin.
        let search_w = (metrics.usable_overlay_w * 0.42)
            .clamp(220.0, 468.0)
            .min(metrics.usable_overlay_w);
        let search_h = 42.0;
        let search_y = metrics.safe_margin_top;
        let search_bar = b(
            ((vw - search_w) * 0.5).round(),
            search_y,
            search_w,
            search_h,
        );

        // Bottom virtual desktop pill strip cleanly above Glint's reserved dock band.
        let strip_h = 40.0;
        let strip_y = (vh - metrics.dock_height - metrics.safe_margin_bottom - strip_h)
            .max(search_bar.y + search_bar.h + 16.0)
            .round();
        let max_strip_w = metrics.usable_overlay_w;
        let new_pill_w = if max_strip_w < 420.0 { 96.0 } else { 126.0 };
        let can_close_desktops = desktops.len() > 1;
        let avail_pills_w = (max_strip_w - new_pill_w - 20.0).max(64.0);

        let mut pill_specs: Vec<(usize, f32)> = Vec::new();
        let mut used_w = 0.0f32;
        let pill_gap = 6.0f32;
        let active_idx = desktops.iter().position(|d| d.active).unwrap_or(0);
        let max_visible_desktops = if metrics.class == ViewportClass::Portrait {
            4
        } else {
            6
        };
        let order: Vec<usize> = if desktops.len() > max_visible_desktops {
            let start = active_idx
                .saturating_sub(max_visible_desktops / 2)
                .min(desktops.len() - max_visible_desktops);
            (start..start + max_visible_desktops).collect()
        } else {
            (0..desktops.len()).collect()
        };

        for idx in order {
            let chars = desktops[idx].name.chars().count().clamp(4, 16) as f32;
            let extra_close = if can_close_desktops { 22.0 } else { 0.0 };
            let pw = (chars * 7.2 + 24.0 + extra_close)
                .clamp(74.0, 152.0)
                .min(avail_pills_w);
            let add = pw + if pill_specs.is_empty() { 0.0 } else { pill_gap };
            if !pill_specs.is_empty() && used_w + add > avail_pills_w {
                break;
            }
            used_w += add;
            pill_specs.push((idx, pw));
        }

        let inner_w = used_w + if pill_specs.is_empty() { 0.0 } else { 8.0 } + new_pill_w;
        let strip_w = (inner_w + 12.0).min(max_strip_w).round();
        let strip_x = ((vw - strip_w) * 0.5)
            .clamp(
                metrics.safe_margin_x,
                (vw - metrics.safe_margin_x - strip_w).max(metrics.safe_margin_x),
            )
            .round();
        let desktop_strip = b(strip_x, strip_y, strip_w, strip_h);

        let mut desktop_pills = Vec::with_capacity(pill_specs.len());
        let mut cx = desktop_strip.x + 6.0;
        let pill_h = strip_h - 8.0;
        let pill_y = desktop_strip.y + 4.0;
        for (idx, pw) in pill_specs {
            let rect = b(cx, pill_y, pw, pill_h);
            let close_rect = can_close_desktops.then(|| {
                b(
                    rect.x + rect.w - 22.0,
                    rect.y + (pill_h - 18.0) * 0.5,
                    18.0,
                    18.0,
                )
            });
            desktop_pills.push(DesktopPillSlot {
                index: idx,
                desktop_id: desktops[idx].id.clone(),
                name: desktops[idx].name.clone(),
                active: desktops[idx].active,
                rect,
                close_rect,
                bloom: 0.0,
            });
            cx += pw + pill_gap;
        }
        if !desktop_pills.is_empty() {
            cx += 2.0;
        }
        let new_desktop_pill = b(
            cx,
            pill_y,
            (desktop_strip.x + desktop_strip.w - 6.0 - cx)
                .max(48.0)
                .min(new_pill_w),
            pill_h,
        );

        // Main card stage cleanly between search_bar and desktop_strip.
        let stage_pad_x = metrics.safe_margin_x.max((vw * 0.03).min(48.0)).round();
        let stage_top = (search_bar.y + search_bar.h + 14.0).round();
        let stage_bottom = (desktop_strip.y - 14.0).max(stage_top + 96.0).round();
        let stage = b(
            stage_pad_x,
            stage_top,
            (vw - stage_pad_x * 2.0).max(160.0),
            (stage_bottom - stage_top).max(96.0),
        );

        // Filter & score windows.
        let matches = filter_windows_v2(windows, query);
        let visible_indices: Vec<&ExposeFilterMatch> = if dim_non_matches || query.trim().is_empty()
        {
            matches.iter().collect()
        } else {
            matches.iter().filter(|m| m.matched).collect()
        };

        let (clusters, cards) = match mode {
            ExposeLayoutMode::FlatGrid => {
                let flat = layout_flat_cards(stage, &visible_indices, metrics.class);
                (Vec::new(), flat)
            }
            ExposeLayoutMode::SmartAppGroups => {
                layout_grouped_clusters(stage, windows, &visible_indices, metrics.class)
            }
        };

        Self {
            viewport_w: vw,
            viewport_h: vh,
            search_bar,
            desktop_strip,
            desktop_pills,
            new_desktop_pill,
            stage,
            mode,
            clusters,
            cards,
        }
    }

    /// Hit-tests virtual desktop pills (with magnetic drag catch margin around the strip).
    pub fn hit_test_drop_target(&self, x: f32, y: f32) -> Option<DropTarget> {
        const PAD: f32 = 8.0;
        let expanded = |r: Box2| b(r.x - 2.0, r.y - PAD, r.w + 4.0, r.h + PAD * 2.0);
        for pill in &self.desktop_pills {
            if expanded(pill.rect).has(x, y) {
                return Some(DropTarget::Desktop(pill.index));
            }
        }
        if expanded(self.new_desktop_pill).has(x, y) {
            return Some(DropTarget::NewDesktop);
        }
        None
    }

    pub fn hit_test_card(&self, x: f32, y: f32) -> Option<usize> {
        self.cards
            .iter()
            .position(|c| c.frame.round_hit(x, y, 16.0))
    }

    pub fn hit_test_desktop_close(&self, x: f32, y: f32) -> Option<usize> {
        self.desktop_pills
            .iter()
            .find(|p| p.close_rect.is_some_and(|r| r.has(x, y)))
            .map(|p| p.index)
    }
}

fn make_card_slot(frame: Box2, m: &ExposeFilterMatch) -> ExposeCardSlot {
    let header_h = (frame.h * 0.22).clamp(20.0, 34.0);
    let header = b(frame.x, frame.y, frame.w, header_h);
    let close_sz = (header_h - 6.0).clamp(14.0, 24.0);
    let close_rect = b(
        frame.x + frame.w - close_sz - 5.0,
        frame.y + (header_h - close_sz) * 0.5,
        close_sz,
        close_sz,
    );
    let pad = (frame.w * 0.03).clamp(4.0, 8.0);
    let thumb_well = b(
        frame.x + pad,
        frame.y + header_h,
        (frame.w - pad * 2.0).max(4.0),
        (frame.h - header_h - pad).max(4.0),
    );
    ExposeCardSlot {
        window_index: m.window_index,
        hwnd: m.hwnd,
        frame,
        header,
        close_rect,
        thumb_well,
        alpha: m.target_alpha,
        matched: m.matched,
        is_top_match: m.is_top_match,
    }
}

fn layout_flat_cards(
    stage: Box2,
    items: &[&ExposeFilterMatch],
    class: ViewportClass,
) -> Vec<ExposeCardSlot> {
    let n = items.len();
    if n == 0 {
        return Vec::new();
    }
    let portrait = class == ViewportClass::Portrait || stage.w < stage.h * 0.9;
    let max_cols = match class {
        ViewportClass::Ultrawide => 5,
        ViewportClass::Standard => 4,
        ViewportClass::Compact => 3,
        ViewportClass::Portrait => 2,
    };
    let cols = if portrait {
        (n as f32).sqrt().floor().clamp(1.0, max_cols as f32) as usize
    } else {
        (n as f32).sqrt().ceil().clamp(1.0, max_cols as f32) as usize
    }
    .min(n);
    let rows = n.div_ceil(cols).max(1);

    let gap_x = (stage.w * 0.016).clamp(8.0, 20.0).floor();
    let gap_y = (stage.h * 0.020).clamp(8.0, 20.0).floor();
    let cell_w = ((stage.w - gap_x * (cols.saturating_sub(1)) as f32) / cols as f32)
        .floor()
        .max(24.0);
    let cell_h = ((stage.h - gap_y * (rows.saturating_sub(1)) as f32) / rows as f32)
        .floor()
        .max(24.0);

    let aspect = 1.56f32;
    let mut cw = cell_w.min(cell_h * aspect).floor().max(24.0);
    let ch = (cw / aspect).floor().min(cell_h).max(24.0);
    cw = (ch * aspect).floor().min(cell_w).max(24.0);

    let grid_h = rows as f32 * ch + rows.saturating_sub(1) as f32 * gap_y;
    let grid_y = (stage.y + (stage.h - grid_h) * 0.5).max(stage.y).floor();

    let mut out = Vec::with_capacity(n);
    for (idx, m) in items.iter().enumerate() {
        let row = idx / cols;
        let col = idx % cols;
        let row_count = (n - row * cols).min(cols);
        let row_w = row_count as f32 * cw + row_count.saturating_sub(1) as f32 * gap_x;
        let row_x = (stage.x + (stage.w - row_w) * 0.5).max(stage.x).floor();
        let fx = row_x + col as f32 * (cw + gap_x);
        let fy = grid_y + row as f32 * (ch + gap_y);
        out.push(make_card_slot(b(fx, fy, cw, ch), m));
    }
    out
}

/// Smart App Grouping cluster layout: clusters windows belonging to the same app into
/// cohesive, zero-overlap Nightfall glass group panels across all screen sizes and DPIs.
fn layout_grouped_clusters(
    stage: Box2,
    windows: &[ExposeWindowItem],
    items: &[&ExposeFilterMatch],
    class: ViewportClass,
) -> (Vec<AppClusterSlot>, Vec<ExposeCardSlot>) {
    if items.is_empty() {
        return (Vec::new(), Vec::new());
    }

    // Group stably by canonical app key preserving MRU order of first occurrence.
    struct RawGroup<'a> {
        key: String,
        label: String,
        members: Vec<&'a ExposeFilterMatch>,
    }
    let mut groups: Vec<RawGroup<'_>> = Vec::new();
    let mut key_to_idx: HashMap<String, usize> = HashMap::new();
    for &m in items {
        let win = &windows[m.window_index];
        let key = win.group_key();
        if let Some(&gi) = key_to_idx.get(&key) {
            groups[gi].members.push(m);
        } else {
            let gi = groups.len();
            key_to_idx.insert(key.clone(), gi);
            groups.push(RawGroup {
                key,
                label: win.display_group_label(),
                members: vec![m],
            });
        }
    }

    let g_count = groups.len();
    let max_cluster_cols = match class {
        ViewportClass::Ultrawide => 4,
        ViewportClass::Standard => 3,
        ViewportClass::Compact => 2,
        ViewportClass::Portrait => 1,
    };
    let cluster_cols = g_count.min(max_cluster_cols).max(1);
    let cluster_rows = g_count.div_ceil(cluster_cols).max(1);

    let cluster_gap_x = (stage.w * 0.015).clamp(10.0, 20.0).floor();
    let cluster_gap_y = (stage.h * 0.020).clamp(10.0, 20.0).floor();
    let total_row_gaps = cluster_gap_y * cluster_rows.saturating_sub(1) as f32;
    let row_h = ((stage.h - total_row_gaps) / cluster_rows as f32)
        .floor()
        .max(48.0);

    let mut clusters = Vec::with_capacity(g_count);
    let mut all_cards = Vec::with_capacity(items.len());

    for row in 0..cluster_rows {
        let start = row * cluster_cols;
        let end = (start + cluster_cols).min(g_count);
        let slice = &groups[start..end];
        let k = slice.len();
        let row_gaps_x = cluster_gap_x * k.saturating_sub(1) as f32;
        let avail_w = (stage.w - row_gaps_x).max(48.0 * k as f32);

        // Weight each cluster's horizontal share smoothly by sqrt(member_count) so larger
        // app groups get proportionally wider rooms without starving single-window apps.
        let weights: Vec<f32> = slice
            .iter()
            .map(|g| (g.members.len() as f32).sqrt().clamp(1.0, 2.4))
            .collect();
        let total_weight: f32 = weights.iter().sum::<f32>().max(1.0);
        let min_cluster_w = (avail_w / k as f32 * 0.55).min(avail_w / k as f32);

        let mut widths: Vec<f32> = weights
            .iter()
            .map(|w| (avail_w * (w / total_weight)).max(min_cluster_w).floor())
            .collect();
        // Clamp sum cleanly inside avail_w so right edge never overflows stage.
        let sum_w: f32 = widths.iter().sum();
        if sum_w > avail_w && sum_w > 0.0 {
            let scale = avail_w / sum_w;
            for w in &mut widths {
                *w = (*w * scale).floor().max(24.0);
            }
        }

        let used_row_w: f32 = widths.iter().sum::<f32>() + row_gaps_x;
        let mut cursor_x = (stage.x + (stage.w - used_row_w) * 0.5)
            .max(stage.x)
            .floor();
        let cluster_y = stage.y + row as f32 * (row_h + cluster_gap_y);

        for (local_i, group) in slice.iter().enumerate() {
            let cw = widths[local_i];
            let bounds = b(cursor_x, cluster_y, cw, row_h);
            let header_h = (row_h * 0.16).clamp(18.0, 28.0).floor();
            let header_rect = b(
                bounds.x + 8.0,
                bounds.y + 4.0,
                (bounds.w - 16.0).max(8.0),
                header_h,
            );
            let inner_pad = 8.0f32.min(bounds.w * 0.06).min(bounds.h * 0.08);
            let inner = b(
                bounds.x + inner_pad,
                bounds.y + header_h + 6.0,
                (bounds.w - inner_pad * 2.0).max(16.0),
                (bounds.h - header_h - 6.0 - inner_pad).max(16.0),
            );

            let inner_cards = layout_cluster_cards(inner, &group.members);
            all_cards.extend(inner_cards.iter().cloned());
            clusters.push(AppClusterSlot {
                app_key: group.key.clone(),
                app_label: group.label.clone(),
                bounds,
                header_rect,
                cards: inner_cards,
            });
            cursor_x += cw + cluster_gap_x;
        }
    }

    (clusters, all_cards)
}

fn layout_cluster_cards(inner: Box2, members: &[&ExposeFilterMatch]) -> Vec<ExposeCardSlot> {
    let n = members.len();
    if n == 0 {
        return Vec::new();
    }
    let cols = if inner.w >= inner.h * 1.1 {
        (n as f32).sqrt().ceil().clamp(1.0, 4.0) as usize
    } else {
        (n as f32).sqrt().floor().clamp(1.0, 3.0) as usize
    }
    .min(n);
    let rows = n.div_ceil(cols).max(1);

    let gap = 8.0f32
        .min((inner.w * 0.04).max(2.0))
        .min((inner.h * 0.05).max(2.0))
        .floor();
    let cell_w = ((inner.w - gap * cols.saturating_sub(1) as f32) / cols as f32)
        .floor()
        .max(12.0);
    let cell_h = ((inner.h - gap * rows.saturating_sub(1) as f32) / rows as f32)
        .floor()
        .max(12.0);

    let grid_h = rows as f32 * cell_h + rows.saturating_sub(1) as f32 * gap;
    let start_y = (inner.y + (inner.h - grid_h) * 0.5).max(inner.y).floor();

    let mut out = Vec::with_capacity(n);
    for (idx, m) in members.iter().enumerate() {
        let r = idx / cols;
        let c = idx % cols;
        let row_cnt = (n - r * cols).min(cols);
        let row_w = row_cnt as f32 * cell_w + row_cnt.saturating_sub(1) as f32 * gap;
        let start_x = (inner.x + (inner.w - row_w) * 0.5).max(inner.x).floor();
        let fx = start_x + c as f32 * (cell_w + gap);
        let fy = start_y + r as f32 * (cell_h + gap);
        out.push(make_card_slot(b(fx, fy, cell_w, cell_h), m));
    }
    out
}

// ============================================================================
// Drag-and-Drop Window Card Physics (1.04x Lift, Magnetic Spring & Pill Bloom)
// ============================================================================

/// Active drag session for lifting a window card and dropping it on a virtual desktop pill.
#[derive(Clone, Debug, PartialEq)]
pub struct CardDragPhysics {
    pub hwnd: isize,
    pub card_index: usize,
    pub home_rect: Box2,
    pub grab_offset: (f32, f32),
    pub start_pointer: (f32, f32),
    pub dragging: bool,
    pub x: SpringScalar,
    pub y: SpringScalar,
    pub scale: SpringScalar,
    pub shadow_elevation: SpringScalar,
    pub hovered_target: Option<DropTarget>,
}

/// Completed-drop flight animation shrinking a window card smoothly into its target desktop pill.
#[derive(Clone, Debug, PartialEq)]
pub struct CardFlightAnimation {
    pub hwnd: isize,
    pub target: DropTarget,
    pub from_rect: Box2,
    pub to_rect: Box2,
    pub progress: f32,
}

impl CardFlightAnimation {
    pub fn step(&mut self, dt_secs: f32) -> (Box2, f32) {
        self.progress = (self.progress + dt_secs.clamp(0.0, 0.25) / 0.19).clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - self.progress).powi(3);
        let lerp = |a: f32, z: f32| a + (z - a) * ease;
        let rect = b(
            lerp(self.from_rect.x, self.to_rect.x),
            lerp(self.from_rect.y, self.to_rect.y),
            lerp(self.from_rect.w, self.to_rect.w).max(8.0),
            lerp(self.from_rect.h, self.to_rect.h).max(8.0),
        );
        let alpha = (1.0 - ease).clamp(0.0, 1.0);
        (rect, alpha)
    }

    pub fn is_finished(&self) -> bool {
        self.progress >= 1.0
    }
}

/// Frame snapshot of Exposé 2.0 drag physics and Glacier desktop pill bloom values.
#[derive(Clone, Debug, PartialEq)]
pub struct ExposeDragFrame {
    pub active_hwnd: Option<isize>,
    pub dragging: bool,
    pub lifted_rect: Option<Box2>,
    pub scale: f32,
    pub shadow_elevation: f32,
    pub hovered_target: Option<DropTarget>,
    pub desktop_blooms: Vec<(usize, f32)>,
    pub new_desktop_bloom: f32,
    pub bloom_rim_argb: u32,
}

/// Outcome returned when releasing a dragged window card in Exposé 2.0.
#[derive(Clone, Debug, PartialEq)]
pub enum DragReleaseOutcome {
    Clicked {
        hwnd: isize,
        card_index: usize,
    },
    ReturnedHome {
        hwnd: isize,
    },
    DroppedOnDesktop {
        hwnd: isize,
        desktop_index: usize,
        created_new_desktop: bool,
        move_result: DesktopMoveResult,
        flight: CardFlightAnimation,
    },
}

// ============================================================================
// High-Level Feature #16 Exposé 2.0 Controller
// ============================================================================

#[derive(Clone, Debug)]
pub struct ExposeV2Manager {
    pub state: ExposeDesktopState,
    pub is_open: bool,
    pub enabled: bool,
    pub query: String,
    pub rename_session: Option<DesktopRenameSession>,
    pub active_drag: Option<CardDragPhysics>,
    pub active_flight: Option<CardFlightAnimation>,
    desktop_blooms: Vec<SpringScalar>,
    new_desktop_bloom: SpringScalar,
}

impl Default for ExposeV2Manager {
    fn default() -> Self {
        Self::new(ExposeDesktopState::default())
    }
}

impl ExposeV2Manager {
    pub fn new(state: ExposeDesktopState) -> Self {
        let count = state.desktops.len();
        Self {
            state,
            is_open: false,
            enabled: true,
            query: String::new(),
            rename_session: None,
            active_drag: None,
            active_flight: None,
            desktop_blooms: vec![SpringScalar::new(0.0); count],
            new_desktop_bloom: SpringScalar::new(0.0),
        }
    }

    pub fn load_or_default() -> Self {
        let loaded = ExposeDesktopState::load_from(&ExposeDesktopState::default_path())
            .unwrap_or_else(|_| {
                let mut state = ExposeDesktopState::default();
                let live = discover_system_desktops();
                if !live.is_empty() {
                    state.desktops = live;
                }
                state
            });
        Self::new(loaded)
    }

    pub fn open(&mut self, initial_filter: Option<String>) {
        self.is_open = true;
        self.query = initial_filter.unwrap_or_default();
        self.active_drag = None;
        self.active_flight = None;
        self.sync_bloom_slots();
    }

    pub fn close(&mut self) {
        self.is_open = false;
        self.rename_session = None;
        self.active_drag = None;
        self.active_flight = None;
    }

    pub fn set_query(&mut self, query: impl Into<String>) {
        self.query = query.into();
    }

    pub fn toggle_grouping(&mut self) -> ExposeLayoutMode {
        self.state.layout_mode = match self.state.layout_mode {
            ExposeLayoutMode::FlatGrid => ExposeLayoutMode::SmartAppGroups,
            ExposeLayoutMode::SmartAppGroups => ExposeLayoutMode::FlatGrid,
        };
        self.state.layout_mode
    }

    pub fn compute_layout(
        &self,
        metrics: &ResponsiveMetrics,
        windows: &[ExposeWindowItem],
    ) -> ExposeV2Layout {
        let mut layout = ExposeV2Layout::compute(
            metrics,
            windows,
            &self.state.desktops,
            &self.query,
            self.state.layout_mode,
            self.state.dim_non_matches,
        );
        for pill in &mut layout.desktop_pills {
            if let Some(sp) = self.desktop_blooms.get(pill.index) {
                pill.bloom = sp.value.clamp(0.0, 1.0);
            }
        }
        layout
    }

    pub fn add_desktop(&mut self, name: Option<String>) -> usize {
        let idx = self.state.desktops.len();
        let label = name
            .map(|n| sanitize_desktop_name(&n))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("Desktop {}", idx + 1));
        self.state
            .desktops
            .push(VirtualDesktopRecord::synthetic(idx, label, false));
        self.sync_bloom_slots();
        idx
    }

    pub fn begin_rename_desktop(
        &mut self,
        index: usize,
    ) -> Result<&DesktopRenameSession, ExposeError> {
        let current_name = self
            .state
            .desktops
            .get(index)
            .ok_or(ExposeError::InvalidDesktopIndex(index))?
            .name
            .clone();
        Ok(&*self
            .rename_session
            .insert(DesktopRenameSession::begin(index, &current_name)))
    }

    pub fn commit_rename_desktop(&mut self, sync_registry: bool) -> Result<String, ExposeError> {
        let Some(session) = self.rename_session.take() else {
            return Err(ExposeError::EmptyDesktopName);
        };
        let clean = session.sanitized_draft();
        self.rename_desktop(session.desktop_index, &clean, sync_registry)?;
        Ok(clean)
    }

    pub fn rename_desktop(
        &mut self,
        index: usize,
        new_name: &str,
        sync_registry: bool,
    ) -> Result<(), ExposeError> {
        let clean = sanitize_desktop_name(new_name);
        if clean.is_empty() {
            return Err(ExposeError::EmptyDesktopName);
        }
        let desk = self
            .state
            .desktops
            .get_mut(index)
            .ok_or(ExposeError::InvalidDesktopIndex(index))?;
        desk.name = clean.clone();
        desk.custom_name = true;
        if sync_registry && desk.guid_bytes.is_some() {
            let _ = persist_desktop_name_to_registry(&desk.id, &clean);
        }
        Ok(())
    }

    /// Moves `hwnd` to desktop `target_index` via real `IVirtualDesktopManager` + local ledger sync.
    pub fn move_window_to_desktop(
        &mut self,
        hwnd: isize,
        target_index: usize,
        invoke_com: bool,
    ) -> Result<DesktopMoveResult, ExposeError> {
        let target = self
            .state
            .desktops
            .get(target_index)
            .ok_or(ExposeError::InvalidDesktopIndex(target_index))?
            .clone();

        let result = if invoke_com {
            move_window_to_desktop_com(hwnd, &target.id, target.guid())
        } else {
            DesktopMoveResult::MovedViaFallback {
                hwnd,
                target_desktop_id: target.id.clone(),
                reason: "in-memory migration".into(),
            }
        };

        if result.succeeded() {
            for (idx, desk) in self.state.desktops.iter_mut().enumerate() {
                if idx == target_index {
                    if !desk.window_hwnds.contains(&hwnd) {
                        desk.window_hwnds.push(hwnd);
                    }
                } else {
                    desk.window_hwnds.retain(|&h| h != hwnd);
                }
            }
        }
        Ok(result)
    }

    /// Closes virtual desktop `index`, migrating all of its windows cleanly to an adjacent desktop.
    pub fn close_desktop(
        &mut self,
        index: usize,
        invoke_com: bool,
    ) -> Result<DesktopCloseOutcome, ExposeError> {
        if index >= self.state.desktops.len() {
            return Err(ExposeError::InvalidDesktopIndex(index));
        }
        if self.state.desktops.len() <= 1 {
            return Err(ExposeError::CannotCloseLastDesktop);
        }
        let raw_target_idx = if index > 0 { index - 1 } else { 1 };
        let target_guid = self.state.desktops[raw_target_idx].guid();
        let target_id = self.state.desktops[raw_target_idx].id.clone();

        let removed = self.state.desktops.remove(index);
        let final_target_idx = if raw_target_idx > index {
            raw_target_idx - 1
        } else {
            raw_target_idx
        };

        let mut move_results = Vec::with_capacity(removed.window_hwnds.len());
        for &hwnd in &removed.window_hwnds {
            let res = if invoke_com {
                move_window_to_desktop_com(hwnd, &target_id, target_guid)
            } else {
                DesktopMoveResult::MovedViaFallback {
                    hwnd,
                    target_desktop_id: target_id.clone(),
                    reason: "migrated on desktop close".into(),
                }
            };
            move_results.push(res);
            let target_list = &mut self.state.desktops[final_target_idx].window_hwnds;
            if !target_list.contains(&hwnd) {
                target_list.push(hwnd);
            }
        }

        if removed.active || !self.state.desktops.iter().any(|d| d.active) {
            for (i, d) in self.state.desktops.iter_mut().enumerate() {
                d.active = i == final_target_idx;
            }
        }
        self.rename_session = None;
        self.sync_bloom_slots();

        Ok(DesktopCloseOutcome {
            closed_desktop_id: removed.id,
            closed_desktop_name: removed.name,
            migrated_to_id: target_id,
            migrated_to_index: final_target_idx,
            migrated_hwnds: removed.window_hwnds,
            move_results,
        })
    }

    pub fn begin_card_drag(
        &mut self,
        card_index: usize,
        card: &ExposeCardSlot,
        pointer_dip: (f32, f32),
    ) {
        self.sync_bloom_slots();
        let grab_offset = (pointer_dip.0 - card.frame.x, pointer_dip.1 - card.frame.y);
        self.active_drag = Some(CardDragPhysics {
            hwnd: card.hwnd,
            card_index,
            home_rect: card.frame,
            grab_offset,
            start_pointer: pointer_dip,
            dragging: false,
            x: SpringScalar::new(card.frame.x),
            y: SpringScalar::new(card.frame.y),
            scale: SpringScalar::new(1.0),
            shadow_elevation: SpringScalar::new(0.0),
            hovered_target: None,
        });
    }

    /// Advances drag lift (`1.04x`), magnetic spring follower, and virtual desktop pill bloom.
    pub fn update_card_drag(
        &mut self,
        pointer_dip: (f32, f32),
        layout: &ExposeV2Layout,
        dt_secs: f32,
    ) -> ExposeDragFrame {
        const OMEGA_POS: f32 = 28.0;
        const OMEGA_LIFT: f32 = 22.0;
        const OMEGA_BLOOM: f32 = 20.0;

        self.sync_bloom_slots();
        let mut hovered_target = None;
        let mut active_hwnd = None;
        let mut dragging = false;
        let mut lifted_rect = None;
        let mut scale = 1.0f32;
        let mut shadow_elevation = 0.0f32;

        if let Some(drag) = self.active_drag.as_mut() {
            active_hwnd = Some(drag.hwnd);
            if !drag.dragging {
                let dx = pointer_dip.0 - drag.start_pointer.0;
                let dy = pointer_dip.1 - drag.start_pointer.1;
                if (dx * dx + dy * dy).sqrt() >= DRAG_START_THRESHOLD_DIP {
                    drag.dragging = true;
                }
            }
            dragging = drag.dragging;
            if drag.dragging {
                let target_x = pointer_dip.0 - drag.grab_offset.0;
                let target_y = pointer_dip.1 - drag.grab_offset.1;
                let nx = drag.x.step(target_x, OMEGA_POS, dt_secs);
                let ny = drag.y.step(target_y, OMEGA_POS, dt_secs);
                scale = drag.scale.step(CARD_DRAG_LIFT_SCALE, OMEGA_LIFT, dt_secs);
                shadow_elevation = drag.shadow_elevation.step(1.0, OMEGA_LIFT, dt_secs);
                hovered_target = layout.hit_test_drop_target(pointer_dip.0, pointer_dip.1);
                drag.hovered_target = hovered_target;

                let cx = nx + drag.home_rect.w * 0.5;
                let cy = ny + drag.home_rect.h * 0.5;
                let sw = drag.home_rect.w * scale;
                let sh = drag.home_rect.h * scale;
                lifted_rect = Some(b(cx - sw * 0.5, cy - sh * 0.5, sw, sh));
            } else {
                lifted_rect = Some(drag.home_rect);
            }
        }

        let mut desktop_blooms = Vec::with_capacity(self.desktop_blooms.len());
        for (idx, bloom_spring) in self.desktop_blooms.iter_mut().enumerate() {
            let target_b = if hovered_target == Some(DropTarget::Desktop(idx)) {
                1.0
            } else {
                0.0
            };
            let v = bloom_spring
                .step(target_b, OMEGA_BLOOM, dt_secs)
                .clamp(0.0, 1.0);
            desktop_blooms.push((idx, v));
        }
        let new_target_b = if hovered_target == Some(DropTarget::NewDesktop) {
            1.0
        } else {
            0.0
        };
        let new_desktop_bloom = self
            .new_desktop_bloom
            .step(new_target_b, OMEGA_BLOOM, dt_secs)
            .clamp(0.0, 1.0);

        ExposeDragFrame {
            active_hwnd,
            dragging,
            lifted_rect,
            scale,
            shadow_elevation,
            hovered_target,
            desktop_blooms,
            new_desktop_bloom,
            bloom_rim_argb: GLACIER_BLOOM_RIM_ARGB,
        }
    }

    /// Releases the dragged card: clicks if below drag threshold, migrates if over a desktop pill,
    /// or returns cleanly home.
    pub fn end_card_drag(
        &mut self,
        layout: &ExposeV2Layout,
        invoke_com: bool,
    ) -> Option<DragReleaseOutcome> {
        let drag = self.active_drag.take()?;
        if !drag.dragging {
            return Some(DragReleaseOutcome::Clicked {
                hwnd: drag.hwnd,
                card_index: drag.card_index,
            });
        }
        let Some(target) = drag.hovered_target else {
            return Some(DragReleaseOutcome::ReturnedHome { hwnd: drag.hwnd });
        };

        let (desktop_index, created_new_desktop, pill_rect) = match target {
            DropTarget::Desktop(idx) => {
                let rect = layout
                    .desktop_pills
                    .iter()
                    .find(|p| p.index == idx)
                    .map_or(layout.desktop_strip, |p| p.rect);
                (idx, false, rect)
            }
            DropTarget::NewDesktop => {
                let idx = self.add_desktop(None);
                (idx, true, layout.new_desktop_pill)
            }
        };

        let move_result = self
            .move_window_to_desktop(drag.hwnd, desktop_index, invoke_com)
            .unwrap_or_else(|e| DesktopMoveResult::Failed {
                reason: e.to_string(),
            });

        let from_w = drag.home_rect.w * drag.scale.value;
        let from_h = drag.home_rect.h * drag.scale.value;
        let from_rect = b(
            drag.x.value + (drag.home_rect.w - from_w) * 0.5,
            drag.y.value + (drag.home_rect.h - from_h) * 0.5,
            from_w,
            from_h,
        );
        let to_rect = b(
            pill_rect.x + pill_rect.w * 0.5 - 12.0,
            pill_rect.y + pill_rect.h * 0.5 - 8.0,
            24.0,
            16.0,
        );
        let flight = CardFlightAnimation {
            hwnd: drag.hwnd,
            target: DropTarget::Desktop(desktop_index),
            from_rect,
            to_rect,
            progress: 0.0,
        };
        self.active_flight = Some(flight.clone());

        Some(DragReleaseOutcome::DroppedOnDesktop {
            hwnd: drag.hwnd,
            desktop_index,
            created_new_desktop,
            move_result,
            flight,
        })
    }

    fn sync_bloom_slots(&mut self) {
        let len = self.state.desktops.len();
        if self.desktop_blooms.len() < len {
            self.desktop_blooms.resize(len, SpringScalar::new(0.0));
        } else {
            self.desktop_blooms.truncate(len);
        }
    }
}

fn sanitize_desktop_name(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(MAX_DESKTOP_NAME_LEN)
        .collect()
}

fn read_reg_binary(key: HKEY, name: PCWSTR) -> Vec<u8> {
    unsafe {
        let mut kind = REG_BINARY;
        let mut len = 0u32;
        if RegQueryValueExW(key, name, None, Some(&mut kind), None, Some(&mut len)).is_err()
            || kind != REG_BINARY
            || len == 0
            || len > 4096
        {
            return Vec::new();
        }
        let mut buf = vec![0u8; len as usize];
        if RegQueryValueExW(
            key,
            name,
            None,
            Some(&mut kind),
            Some(buf.as_mut_ptr()),
            Some(&mut len),
        )
        .is_ok()
        {
            buf.truncate(len as usize);
            buf
        } else {
            Vec::new()
        }
    }
}

fn read_reg_desktop_name(root: HKEY, guid: &str) -> Option<String> {
    unsafe {
        let sub = HSTRING::from(format!("Desktops\\{guid}"));
        let mut h = HKEY::default();
        if RegOpenKeyExW(root, &sub, Some(0), KEY_READ, &mut h).is_err() {
            return None;
        }
        let mut kind = REG_SZ;
        let mut len = 0u32;
        let result = if RegQueryValueExW(h, w!("Name"), None, Some(&mut kind), None, Some(&mut len))
            .is_ok()
            && kind == REG_SZ
            && (2..=256).contains(&len)
        {
            let mut buf = vec![0u16; (len as usize).div_ceil(2)];
            if RegQueryValueExW(
                h,
                w!("Name"),
                None,
                Some(&mut kind),
                Some(buf.as_mut_ptr().cast()),
                Some(&mut len),
            )
            .is_ok()
            {
                let units = (len as usize / 2).min(buf.len());
                let text = String::from_utf16_lossy(&buf[..units]);
                let trimmed = text.trim_end_matches('\0').trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            } else {
                None
            }
        } else {
            None
        };
        let _ = RegCloseKey(h);
        result
    }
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
        .unwrap_or("expose");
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

    fn sample_windows() -> Vec<ExposeWindowItem> {
        vec![
            ExposeWindowItem {
                hwnd: 10,
                title: "tiling.rs — Glint — Visual Studio Code".into(),
                app_name: "Visual Studio Code".into(),
                exe: "code".into(),
                aumid: None,
                desktop_index: 0,
            },
            ExposeWindowItem {
                hwnd: 11,
                title: "expose_v2.rs — Glint — Visual Studio Code".into(),
                app_name: "Visual Studio Code".into(),
                exe: "code".into(),
                aumid: None,
                desktop_index: 0,
            },
            ExposeWindowItem {
                hwnd: 12,
                title: "cargo test — Windows Terminal".into(),
                app_name: "Windows Terminal".into(),
                exe: "windowsterminal".into(),
                aumid: Some("Microsoft.WindowsTerminal_8wekyb3d8bbwe!App".into()),
                desktop_index: 0,
            },
            ExposeWindowItem {
                hwnd: 13,
                title: "git log — Windows Terminal".into(),
                app_name: "Windows Terminal".into(),
                exe: "windowsterminal".into(),
                aumid: Some("Microsoft.WindowsTerminal_8wekyb3d8bbwe!App".into()),
                desktop_index: 0,
            },
            ExposeWindowItem {
                hwnd: 14,
                title: "Glint Design System — Figma".into(),
                app_name: "Figma".into(),
                exe: "figma".into(),
                aumid: None,
                desktop_index: 0,
            },
            ExposeWindowItem {
                hwnd: 15,
                title: "#engineering — Discord".into(),
                app_name: "Discord".into(),
                exe: "discord".into(),
                aumid: None,
                desktop_index: 0,
            },
        ]
    }

    fn boxes_overlap(a: Box2, b_rect: Box2) -> bool {
        let ox = (a.x + a.w).min(b_rect.x + b_rect.w) - a.x.max(b_rect.x);
        let oy = (a.y + a.h).min(b_rect.y + b_rect.h) - a.y.max(b_rect.y);
        ox > 0.5 && oy > 0.5
    }

    #[test]
    fn fuzzy_filter_ranks_matches_and_dims_non_matches_to_0_20_alpha() {
        let wins = sample_windows();
        let all = filter_windows_v2(&wins, "");
        assert!(all
            .iter()
            .all(|m| m.matched && (m.target_alpha - 1.0).abs() < 0.001));

        // Fuzzy subsequence "vsc" matches Visual Studio Code; non-matches dim to exactly 0.20 alpha.
        let vsc = filter_windows_v2(&wins, "vsc");
        assert!(vsc[0].matched);
        assert!(vsc[1].matched);
        assert!(!vsc[4].matched);
        assert!((vsc[4].target_alpha - 0.20).abs() < 0.001);
        assert!((vsc[5].target_alpha - 0.20).abs() < 0.001);

        // Prefix match "fig" singles out Figma as top match.
        let fig = filter_windows_v2(&wins, "fig");
        assert!(fig[4].matched && fig[4].is_top_match);
        assert_eq!(fig.iter().filter(|m| m.matched).count(), 1);
        for (i, m) in fig.iter().enumerate() {
            if i != 4 {
                assert_eq!(m.target_alpha, FILTER_DIMMED_ALPHA);
            }
        }
    }

    #[test]
    fn drag_physics_lifts_to_1_04x_blooms_desktop_pill_and_migrates_window() {
        let metrics = ResponsiveMetrics::for_viewport(1920, 1080, 96);
        let wins = sample_windows();
        let mut mgr = ExposeV2Manager::default();
        mgr.state.desktops[0].window_hwnds = vec![10, 11, 12];
        mgr.open(None);

        let layout = mgr.compute_layout(&metrics, &wins);
        let card0 = &layout.cards[0];
        let start = (card0.frame.x + 40.0, card0.frame.y + 30.0);
        mgr.begin_card_drag(0, card0, start);

        // Tiny jitter (<6 DIP) stays a click, not a drag.
        let jitter = mgr.update_card_drag((start.0 + 2.0, start.1 + 1.0), &layout, 0.016);
        assert!(!jitter.dragging);

        // Drag onto Desktop 2 pill lifts card toward 1.04x and blooms Desktop 2 pill.
        let pill2 = layout.desktop_pills[1].rect;
        let target_pt = (pill2.x + pill2.w * 0.5, pill2.y + pill2.h * 0.5);
        let mut last_frame = jitter;
        for _ in 0..45 {
            last_frame = mgr.update_card_drag(target_pt, &layout, 0.016);
        }
        assert!(last_frame.dragging);
        assert!(
            (last_frame.scale - CARD_DRAG_LIFT_SCALE).abs() < 0.01,
            "scale={}",
            last_frame.scale
        );
        assert_eq!(last_frame.hovered_target, Some(DropTarget::Desktop(1)));
        assert!(last_frame.desktop_blooms[1].1 > 0.9);
        assert!(last_frame.desktop_blooms[0].1 < 0.05);

        // Releasing migrates hwnd 10 into Desktop 2 and starts flight animation.
        let release = mgr.end_card_drag(&layout, false).unwrap();
        match release {
            DragReleaseOutcome::DroppedOnDesktop {
                hwnd,
                desktop_index,
                created_new_desktop,
                mut flight,
                ..
            } => {
                assert_eq!(hwnd, 10);
                assert_eq!(desktop_index, 1);
                assert!(!created_new_desktop);
                let (_, alpha_end) = flight.step(0.25);
                assert!(flight.is_finished());
                assert_eq!(alpha_end, 0.0);
            }
            other => panic!("expected DroppedOnDesktop, got {other:?}"),
        }
        assert!(!mgr.state.desktops[0].window_hwnds.contains(&10));
        assert!(mgr.state.desktops[1].window_hwnds.contains(&10));
    }

    #[test]
    fn desktop_inline_rename_close_with_migration_and_json_persistence() {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let path = std::env::temp_dir().join(format!(
            "glint-expose-state-{}-{:016x}.json",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));

        let mut mgr = ExposeV2Manager::default();
        mgr.add_desktop(Some("Render".into()));
        mgr.state.desktops[0].window_hwnds = vec![100];
        mgr.state.desktops[1].window_hwnds = vec![200, 201];
        mgr.state.desktops[2].window_hwnds = vec![300];

        // Inline rename Desktop 1 -> "Coding".
        mgr.begin_rename_desktop(0).unwrap();
        if let Some(s) = mgr.rename_session.as_mut() {
            s.draft.clear();
            for ch in "Coding\t".chars() {
                s.push_char(ch);
            }
        }
        let renamed = mgr.commit_rename_desktop(false).unwrap();
        assert_eq!(renamed, "Coding");
        assert_eq!(mgr.state.desktops[0].name, "Coding");
        assert!(mgr.state.desktops[0].custom_name);

        // Close Desktop 2: windows 200 & 201 migrate cleanly to Desktop 1 ("Coding").
        let outcome = mgr.close_desktop(1, false).unwrap();
        assert_eq!(outcome.migrated_to_index, 0);
        assert_eq!(outcome.migrated_hwnds, vec![200, 201]);
        assert_eq!(mgr.state.desktops.len(), 2);
        assert_eq!(mgr.state.desktops[0].window_hwnds, vec![100, 200, 201]);

        // Persist and reload cleanly.
        mgr.state.save_to(&path).unwrap();
        let reloaded = ExposeDesktopState::load_from(&path).unwrap();
        assert_eq!(reloaded, mgr.state);

        // Closing second-to-last succeeds, closing last remaining desktop is rejected.
        mgr.close_desktop(1, false).unwrap();
        assert_eq!(mgr.state.desktops.len(), 1);
        assert_eq!(mgr.state.desktops[0].window_hwnds, vec![100, 200, 201, 300]);
        assert_eq!(
            mgr.close_desktop(0, false),
            Err(ExposeError::CannotCloseLastDesktop)
        );

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn smart_app_grouping_and_flat_grid_never_overlap_across_all_9_viewports() {
        let wins = sample_windows();
        let mut mgr = ExposeV2Manager::default();
        mgr.add_desktop(Some("Design".into()));
        mgr.add_desktop(Some("Comms".into()));

        for (label, w, h, dpi) in ALL_NINE_VIEWPORTS {
            let metrics = ResponsiveMetrics::for_viewport(w, h, dpi);
            for mode in [ExposeLayoutMode::SmartAppGroups, ExposeLayoutMode::FlatGrid] {
                mgr.state.layout_mode = mode;
                let layout = mgr.compute_layout(&metrics, &wins);

                assert!(
                    metrics.is_non_overlapping(layout.search_bar),
                    "{label} {mode:?} search bar overlapped dock"
                );
                assert!(
                    metrics.is_non_overlapping(layout.desktop_strip),
                    "{label} {mode:?} desktop strip overlapped dock"
                );
                assert!(
                    metrics.is_non_overlapping(layout.stage),
                    "{label} {mode:?} stage overlapped dock"
                );

                if mode == ExposeLayoutMode::SmartAppGroups {
                    // 6 sample windows group into 4 distinct apps (VS Code, Terminal, Figma, Discord).
                    assert_eq!(layout.clusters.len(), 4, "{label} cluster count");
                    for (i, a) in layout.clusters.iter().enumerate() {
                        assert!(
                            a.bounds.x >= layout.stage.x - 0.5
                                && a.bounds.y >= layout.stage.y - 0.5
                                && a.bounds.x + a.bounds.w <= layout.stage.x + layout.stage.w + 0.5
                                && a.bounds.y + a.bounds.h <= layout.stage.y + layout.stage.h + 0.5,
                            "{label} cluster {} OOB: {:?} vs {:?}",
                            a.app_label,
                            a.bounds,
                            layout.stage
                        );
                        for b_cl in &layout.clusters[i + 1..] {
                            assert!(
                                !boxes_overlap(a.bounds, b_cl.bounds),
                                "{label} clusters {} & {} overlap",
                                a.app_label,
                                b_cl.app_label
                            );
                        }
                    }
                }

                assert_eq!(layout.cards.len(), wins.len(), "{label} {mode:?}");
                for (i, ca) in layout.cards.iter().enumerate() {
                    assert!(
                        metrics.is_non_overlapping(ca.frame),
                        "{label} {mode:?} card {i} overlapped dock/viewport: {:?}",
                        ca.frame
                    );
                    for cb in &layout.cards[i + 1..] {
                        assert!(
                            !boxes_overlap(ca.frame, cb.frame),
                            "{label} {mode:?} cards overlapped: {:?} vs {:?}",
                            ca.frame,
                            cb.frame
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn registry_guid_parsing_new_desktop_drop_and_rejected_live_moves() {
        let g1 = [
            0x78, 0x56, 0x34, 0x12, 0xbc, 0x9a, 0xf0, 0xde, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66,
            0x77, 0x88,
        ];
        let g2 = [2u8; 16];
        let mut blob = Vec::new();
        blob.extend_from_slice(&g1);
        blob.extend_from_slice(&g2);
        let mut names = HashMap::new();
        names.insert(format_guid_braced(&g1), "Work".into());

        let parsed = parse_registry_desktops(&blob, &g2, &names);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "Work");
        assert!(parsed[0].custom_name);
        assert!(!parsed[0].active);
        assert_eq!(parsed[1].name, "Desktop 2");
        assert!(parsed[1].active);
        assert!(parsed[0].guid().is_some());

        // A rejected real move must not fall back to a successful change in
        // the in-memory desktop list. Never send COM requests to made-up HWNDs.
        assert!(matches!(
            move_window_to_desktop_com(0, &parsed[1].id, parsed[1].guid()),
            DesktopMoveResult::Failed { .. }
        ));

        // Dragging a card onto the "+ New Desktop" pill creates Desktop 3 and migrates the window.
        let metrics = ResponsiveMetrics::for_viewport(1920, 1080, 96);
        let wins = sample_windows();
        let mut mgr = ExposeV2Manager::new(ExposeDesktopState {
            desktops: parsed,
            ..ExposeDesktopState::default()
        });
        let before = mgr.state.desktops.clone();
        assert!(!mgr.move_window_to_desktop(0, 1, true).unwrap().succeeded());
        assert_eq!(mgr.state.desktops, before);
        mgr.open(None);
        let layout = mgr.compute_layout(&metrics, &wins);
        let card = &layout.cards[0];
        mgr.begin_card_drag(0, card, (card.frame.x + 20.0, card.frame.y + 20.0));
        let new_pt = (
            layout.new_desktop_pill.x + layout.new_desktop_pill.w * 0.5,
            layout.new_desktop_pill.y + layout.new_desktop_pill.h * 0.5,
        );
        let mut frame = mgr.update_card_drag(new_pt, &layout, 0.016);
        for _ in 0..30 {
            frame = mgr.update_card_drag(new_pt, &layout, 0.016);
        }
        assert_eq!(frame.hovered_target, Some(DropTarget::NewDesktop));
        assert!(frame.new_desktop_bloom > 0.85);

        let dropped = mgr.end_card_drag(&layout, false).unwrap();
        match dropped {
            DragReleaseOutcome::DroppedOnDesktop {
                desktop_index,
                created_new_desktop,
                ..
            } => {
                assert!(created_new_desktop);
                assert_eq!(desktop_index, 2);
                assert_eq!(mgr.state.desktops.len(), 3);
            }
            other => panic!("expected DroppedOnDesktop, got {other:?}"),
        }
    }
}
