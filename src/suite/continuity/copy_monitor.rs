//! Feature #33: Native File Copy & Download Progress Interceptor.
//!
//! Pure native Rust + Win32 implementation:
//! - Active File Explorer copy/move progress reader querying `OperationStatusWindow` via
//!   native Win32 UI Automation (`IUIAutomation`, `IUIAutomationRangeValuePattern`, and
//!   `UIA_TextControlTypeId`) with zero shell extension injection.
//! - Browser partial download tracker (`.crdownload`, `.part`, `.tmp`, `.opdownload`, `.download`)
//!   inside `Downloads` with smoothed file-size growth velocity sampling (`bytes/sec`), 24-point
//!   throughput sparkline, ETA calculation, and atomic completion detection when the partial
//!   extension is renamed to its final filename.
//! - Real-time `LiveActivityFrame` projection to `#6` Dynamic Pill plus 1-click completion
//!   actions (`OpenFolder`, `DragToPocket`, `QuickLook`) and responsive `TransferHudLayout`.

use crate::{
    paint::{b, Box2},
    shell,
    suite::{bus::LiveActivityFrame, continuity::pocket::format_bytes, FeatureId, SuiteAction},
    theme_studio::ResponsiveMetrics,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    fs,
    path::{Path, PathBuf},
};
use windows::{
    core::{Interface, BOOL, HSTRING},
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM},
        Storage::FileSystem::{
            CreateFileW, ReadDirectoryChangesW, FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY,
            FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        },
        System::{
            Com::{CoCreateInstance, CLSCTX_ALL},
            Variant::VARIANT,
        },
        UI::{
            Accessibility::{
                CUIAutomation, IUIAutomation, IUIAutomationRangeValuePattern, TreeScope_Subtree,
                UIA_ControlTypePropertyId, UIA_ProgressBarControlTypeId, UIA_RangeValuePatternId,
                UIA_TextControlTypeId,
            },
            Shell::FOLDERID_Downloads,
            WindowsAndMessaging::{EnumWindows, GetClassNameW, GetWindowTextW, IsWindowVisible},
        },
    },
};

const MAX_SPARKLINE_POINTS: usize = 24;
const MAX_COMPLETED_HISTORY: usize = 16;
const ACCENT_TRANSFER_GLACIER: u32 = 0xffa7_ccff;
const ACCENT_TRANSFER_DONE_MINT: u32 = 0xff3c_e589;

/// Known browser partial-download extensions monitored inside `Downloads`.
pub const PARTIAL_DOWNLOAD_EXTENSIONS: [&str; 5] =
    ["crdownload", "part", "tmp", "opdownload", "download"];

// ============================================================================
// Transfer Model & Completion Actions
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferSource {
    ExplorerCopy,
    ExplorerMove,
    BrowserDownload,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferState {
    InProgress,
    Paused,
    Completed,
    Cancelled,
    Ended,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferCompletionAction {
    OpenFolder,
    DragToPocket,
    QuickLook,
}

impl TransferCompletionAction {
    pub const ALL: [Self; 3] = [Self::OpenFolder, Self::DragToPocket, Self::QuickLook];

    pub const fn label(self) -> &'static str {
        match self {
            Self::OpenFolder => "Open Folder",
            Self::DragToPocket => "Drag to Pocket",
            Self::QuickLook => "Quick Look",
        }
    }
}

/// Active or recently completed file copy / download tracked by Glint.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TransferItem {
    pub id: String,
    pub source: TransferSource,
    pub state: TransferState,
    pub title: String,
    pub file_name: String,
    pub partial_path: Option<PathBuf>,
    pub target_path: Option<PathBuf>,
    pub source_label: Option<String>,
    pub destination_label: Option<String>,
    pub bytes_transferred: u64,
    pub total_bytes: Option<u64>,
    pub progress: Option<f32>,
    pub bytes_per_sec: f64,
    pub eta_secs: Option<u64>,
    pub started_at_ms: u64,
    pub last_updated_ms: u64,
    pub completed_at_ms: Option<u64>,
    pub throughput_history_mbps: VecDeque<f32>,
}

impl TransferItem {
    /// Converts this transfer into a Dynamic Pill `LiveActivityFrame` (`#6`).
    pub fn to_live_activity(&self) -> LiveActivityFrame {
        match self.state {
            TransferState::Completed => {
                let verb = match self.source {
                    TransferSource::BrowserDownload => "Downloaded",
                    TransferSource::ExplorerMove => "Moved",
                    TransferSource::ExplorerCopy => "Copied",
                };
                LiveActivityFrame {
                    id: format!("transfer-{}", self.id),
                    title: format!("{verb} {}", self.file_name),
                    subtitle: Some(format!(
                        "{} · Open · Pocket · Quick Look",
                        format_bytes(self.bytes_transferred)
                    )),
                    progress: Some(1.0),
                    accent_argb: Some(ACCENT_TRANSFER_DONE_MINT),
                    priority: 72,
                    expires_in_secs: Some(8),
                }
            }
            _ => {
                let verb = match self.source {
                    TransferSource::BrowserDownload => "Downloading",
                    TransferSource::ExplorerMove => "Moving",
                    TransferSource::ExplorerCopy => "Copying",
                };
                let pct_part = self
                    .progress
                    .map(|p| format!(" {}%", (p.clamp(0.0, 1.0) * 100.0).round() as u8))
                    .unwrap_or_default();
                let speed_part = if self.bytes_per_sec >= 1.0 {
                    format!(" · {}", format_rate(self.bytes_per_sec))
                } else {
                    String::new()
                };
                let title = if self.source == TransferSource::BrowserDownload {
                    format!("{verb} {}{pct_part}{speed_part}", self.file_name)
                } else {
                    format!("{verb}{pct_part}{speed_part}")
                };

                let mut sub_parts = Vec::new();
                if let (Some(src), Some(dst)) = (&self.source_label, &self.destination_label) {
                    sub_parts.push(format!("{src} → {dst}"));
                } else if self.bytes_transferred > 0 {
                    match self.total_bytes {
                        Some(tot) if tot > 0 => sub_parts.push(format!(
                            "{} / {}",
                            format_bytes(self.bytes_transferred),
                            format_bytes(tot)
                        )),
                        _ => sub_parts.push(format_bytes(self.bytes_transferred)),
                    }
                }
                if let Some(eta) = self.eta_secs {
                    sub_parts.push(format!("~{} left", format_eta(eta)));
                }
                let subtitle = if sub_parts.is_empty() {
                    None
                } else {
                    Some(sub_parts.join(" · "))
                };

                LiveActivityFrame {
                    id: format!("transfer-{}", self.id),
                    title,
                    subtitle,
                    progress: self.progress.map(|p| p.clamp(0.0, 1.0)),
                    accent_argb: Some(ACCENT_TRANSFER_GLACIER),
                    priority: 73,
                    expires_in_secs: None,
                }
            }
        }
    }

    /// Builds ready-to-dispatch `SuiteAction`s for 1-click post-transfer completion actions.
    pub fn completion_actions(&self) -> Vec<(TransferCompletionAction, SuiteAction)> {
        let Some(path) = self.target_path.as_ref().or(self.partial_path.as_ref()) else {
            return Vec::new();
        };
        let path_str = path.to_string_lossy().into_owned();
        let folder_str = path.parent().unwrap_or(path).to_string_lossy().into_owned();
        vec![
            (
                TransferCompletionAction::OpenFolder,
                SuiteAction::Custom {
                    feature: FeatureId::F33TransferInterceptor,
                    command: "open_folder".into(),
                    payload: Some(folder_str),
                },
            ),
            (
                TransferCompletionAction::DragToPocket,
                SuiteAction::StageFilesInPocket {
                    paths: vec![path_str.clone()],
                },
            ),
            (
                TransferCompletionAction::QuickLook,
                SuiteAction::QuickLookFile { path: path_str },
            ),
        ]
    }
}

// ============================================================================
// Pure Download Velocity & ETA Engine
// ============================================================================

/// Returns `true` if `path` has a recognized browser partial-download extension.
pub fn is_partial_download_path(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| {
            PARTIAL_DOWNLOAD_EXTENSIONS
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known))
        })
}

/// Resolves the final filename for a partial browser download (e.g. `clip.mp4.crdownload` -> `clip.mp4`).
pub fn resolve_final_download_path(partial: &Path) -> Option<PathBuf> {
    if !is_partial_download_path(partial) {
        return None;
    }
    let stem = partial.file_stem()?.to_str()?;
    if stem.is_empty() {
        return None;
    }
    let parent = partial.parent().unwrap_or_else(|| Path::new(""));
    Some(parent.join(stem))
}

/// Computes ETA seconds safely from remaining bytes and velocity (`bytes_per_sec`).
pub fn compute_eta_secs(
    bytes_done: u64,
    total_bytes: Option<u64>,
    bytes_per_sec: f64,
) -> Option<u64> {
    let total = total_bytes?;
    if bytes_done >= total {
        return Some(0);
    }
    if !bytes_per_sec.is_finite() || bytes_per_sec < 1.0 {
        return None;
    }
    let remaining = (total - bytes_done) as f64;
    let secs = (remaining / bytes_per_sec).ceil();
    if secs.is_finite() && secs >= 0.0 && secs <= u64::MAX as f64 {
        Some(secs as u64)
    } else {
        None
    }
}

/// Computes smoothed transfer throughput (`bytes/sec`) using exponential moving average (EMA).
pub fn smooth_velocity_bps(prev_bps: f64, prev_bytes: u64, curr_bytes: u64, dt_ms: u64) -> f64 {
    if dt_ms == 0 {
        return prev_bps;
    }
    let delta_bytes = curr_bytes.saturating_sub(prev_bytes) as f64;
    let inst = delta_bytes / (dt_ms as f64 / 1000.0);
    if !inst.is_finite() || inst < 0.0 {
        return prev_bps.max(0.0);
    }
    if prev_bps <= 0.01 {
        inst
    } else {
        0.35 * inst + 0.65 * prev_bps
    }
}

// ============================================================================
// Explorer OperationStatusWindow UIA Reader + Text Parser
// ============================================================================

/// Parses Explorer `OperationStatusWindow` window title, UIA text elements, and progress bar value
/// into a normalized `TransferItem`.
pub fn parse_explorer_status_texts(
    window_id: isize,
    title: &str,
    texts: &[String],
    progress_pct_0_100: Option<f64>,
    now_ms: u64,
) -> Option<TransferItem> {
    let title_lower = title.to_ascii_lowercase();
    let combined = format!("{title} {}", texts.join(" "));
    let combined_lower = combined.to_ascii_lowercase();
    if ["deleting", "recycling", "renaming"]
        .iter()
        .any(|s| combined_lower.contains(s))
    {
        return None;
    }

    let source = if combined_lower.contains("moving") || title_lower.contains("move") {
        TransferSource::ExplorerMove
    } else if combined_lower.contains("copying")
        || title_lower.contains("copy")
        || combined_lower.contains("complete")
    {
        TransferSource::ExplorerCopy
    } else {
        return None;
    };

    let progress = progress_pct_0_100
        .filter(|v| (0.0..=100.0).contains(v))
        .map(|v| (v / 100.0).clamp(0.0, 1.0) as f32)
        .or_else(|| parse_percent_from_text(&combined));

    let bytes_per_sec = texts
        .iter()
        .chain(std::iter::once(&title.to_owned()))
        .find_map(|t| parse_speed_bps_from_text(t))
        .unwrap_or(0.0);

    let eta_secs = texts.iter().find_map(|t| parse_eta_secs_from_text(t));

    let (source_label, destination_label) = texts
        .iter()
        .find_map(|t| parse_from_to_labels(t))
        .unwrap_or((None, None));

    let file_name = texts
        .iter()
        .find_map(|t| {
            let trimmed = t.trim();
            trimmed
                .strip_prefix("Name:")
                .or_else(|| trimmed.strip_prefix("Item:"))
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| {
            if title.trim().is_empty() {
                "Explorer Transfer".to_owned()
            } else {
                title.trim().to_owned()
            }
        });

    let mut history = VecDeque::with_capacity(MAX_SPARKLINE_POINTS);
    if bytes_per_sec > 0.0 {
        history.push_back((bytes_per_sec / (1024.0 * 1024.0)) as f32);
    }

    Some(TransferItem {
        id: format!("explorer-{window_id:x}"),
        source,
        state: if combined_lower.contains("canceling") || combined_lower.contains("cancelling") {
            TransferState::Cancelled
        } else if combined_lower.contains("paused") {
            TransferState::Paused
        } else if progress == Some(1.0) {
            TransferState::Completed
        } else {
            TransferState::InProgress
        },
        title: title.trim().to_owned(),
        file_name,
        partial_path: None,
        // UI Automation labels may be truncated or localized. Never turn
        // arbitrary window text into a file or shell action.
        target_path: None,
        source_label,
        destination_label,
        bytes_transferred: 0,
        total_bytes: None,
        progress,
        bytes_per_sec,
        eta_secs,
        started_at_ms: now_ms,
        last_updated_ms: now_ms,
        completed_at_ms: None,
        throughput_history_mbps: history,
    })
}

fn parse_percent_from_text(text: &str) -> Option<f32> {
    let idx = text.find('%')?;
    let prefix = text[..idx].trim_end();
    let num_str: String = prefix
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    let pct = num_str.parse::<f32>().ok()?;
    Some((pct / 100.0).clamp(0.0, 1.0))
}

fn parse_speed_bps_from_text(text: &str) -> Option<f64> {
    let lower = text.to_ascii_lowercase();
    for (unit, mult) in [
        ("gb/s", 1024.0 * 1024.0 * 1024.0),
        ("mb/s", 1024.0 * 1024.0),
        ("kb/s", 1024.0),
        ("b/s", 1.0),
    ] {
        if let Some(pos) = lower.find(unit) {
            let prefix = lower[..pos].trim_end();
            let num: String = prefix
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            if let Ok(v) = num.parse::<f64>() {
                if v.is_finite() && v >= 0.0 {
                    return Some(v * mult);
                }
            }
        }
    }
    None
}

fn parse_eta_secs_from_text(text: &str) -> Option<u64> {
    let lower = text.to_ascii_lowercase();
    if !lower.contains("remaining") && !lower.contains("left") {
        return None;
    }
    let words: Vec<&str> = lower.split_whitespace().collect();
    let mut total = 0u64;
    let mut matched = false;
    for pair in words.windows(2) {
        let Ok(n) = pair[0].parse::<u64>() else {
            continue;
        };
        if pair[1].starts_with("hour") || pair[1].starts_with("hr") {
            total = total.saturating_add(n.saturating_mul(3600));
            matched = true;
        } else if pair[1].starts_with("min") {
            total = total.saturating_add(n.saturating_mul(60));
            matched = true;
        } else if pair[1].starts_with("sec") {
            total = total.saturating_add(n);
            matched = true;
        }
    }
    matched.then_some(total)
}

fn parse_from_to_labels(text: &str) -> Option<(Option<String>, Option<String>)> {
    let lower = text.to_ascii_lowercase();
    let from_pos = lower.find("from ")?;
    let after_from = &text[from_pos + 5..];
    let after_lower = after_from.to_ascii_lowercase();
    let to_pos = after_lower.find(" to ")?;
    let src = after_from[..to_pos].trim().to_owned();
    let dst = after_from[to_pos + 4..].trim().to_owned();
    if src.is_empty() || dst.is_empty() {
        None
    } else {
        Some((Some(src), Some(dst)))
    }
}

/// Enumerates visible File Explorer `OperationStatusWindow` transfer dialogs using native Win32
/// UI Automation (`IUIAutomation`). Zero shell injection and zero overhead when no copy runs.
pub fn poll_explorer_transfers_win32(now_ms: u64) -> Vec<TransferItem> {
    let hwnds = find_operation_status_windows();
    if hwnds.is_empty() {
        return Vec::new();
    }
    let _com = super::ComGuard::init_mta();
    let Ok(uia): windows::core::Result<IUIAutomation> =
        (unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_ALL) })
    else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for hwnd in hwnds {
        let title = unsafe { read_window_title(hwnd) };
        let Ok(root) = (unsafe { uia.ElementFromHandle(hwnd) }) else {
            continue;
        };

        // Query progress bar percentage via IUIAutomationRangeValuePattern.
        let mut progress_pct = None;
        if let Ok(cond) = unsafe {
            uia.CreatePropertyCondition(
                UIA_ControlTypePropertyId,
                &VARIANT::from(UIA_ProgressBarControlTypeId.0),
            )
        } {
            if let Ok(bar) = unsafe { root.FindFirst(TreeScope_Subtree, &cond) } {
                if let Ok(pat_unk) = unsafe { bar.GetCurrentPattern(UIA_RangeValuePatternId) } {
                    if let Ok(range) = pat_unk.cast::<IUIAutomationRangeValuePattern>() {
                        if let Ok(val) = unsafe { range.CurrentValue() } {
                            let min = unsafe { range.CurrentMinimum() }.unwrap_or(0.);
                            let max = unsafe { range.CurrentMaximum() }.unwrap_or(100.);
                            if max > min {
                                progress_pct = Some(100. * (val - min) / (max - min));
                            }
                        }
                    }
                }
            }
        }

        // Gather visible text nodes inside the status dialog.
        let mut texts = Vec::new();
        if let Ok(cond) = unsafe {
            uia.CreatePropertyCondition(
                UIA_ControlTypePropertyId,
                &VARIANT::from(UIA_TextControlTypeId.0),
            )
        } {
            if let Ok(arr) = unsafe { root.FindAll(TreeScope_Subtree, &cond) } {
                if let Ok(len) = unsafe { arr.Length() } {
                    for i in 0..len.min(32) {
                        if let Ok(el) = unsafe { arr.GetElement(i) } {
                            if let Ok(name) = unsafe { el.CurrentName() } {
                                let s = name.to_string();
                                if !s.trim().is_empty() {
                                    texts.push(s);
                                }
                            }
                        }
                    }
                }
            }
        }

        if let Some(item) =
            parse_explorer_status_texts(hwnd.0 as isize, &title, &texts, progress_pct, now_ms)
        {
            out.push(item);
        }
    }
    out
}

fn find_operation_status_windows() -> Vec<HWND> {
    let mut found: Vec<HWND> = Vec::new();
    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let mut class_buf = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut class_buf);
        if n > 0 {
            let class = String::from_utf16_lossy(&class_buf[..n as usize]);
            if class == "OperationStatusWindow" {
                let list = &mut *(lparam.0 as *mut Vec<HWND>);
                list.push(hwnd);
            }
        }
        BOOL(1)
    }
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut found as *mut Vec<HWND> as isize));
    }
    found
}

unsafe fn read_window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = GetWindowTextW(hwnd, &mut buf);
    if n <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

/// Blocks on one `ReadDirectoryChangesW` notification batch for a directory (intended for a
/// dedicated background watcher thread so idle CPU stays 0%).
pub fn wait_directory_change_once(dir: &Path) -> Result<usize, String> {
    let wide = HSTRING::from(dir.as_os_str());
    unsafe {
        let handle = CreateFileW(
            &wide,
            FILE_LIST_DIRECTORY.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
        .map_err(|e| e.to_string())?;
        let mut buf = [0u8; 4096];
        let mut bytes_returned = 0u32;
        let res = ReadDirectoryChangesW(
            handle,
            buf.as_mut_ptr().cast(),
            buf.len() as u32,
            false,
            FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_SIZE | FILE_NOTIFY_CHANGE_LAST_WRITE,
            Some(&mut bytes_returned),
            None,
            None,
        );
        let _ = CloseHandle(handle);
        res.map_err(|e| e.to_string())?;
        Ok(bytes_returned as usize)
    }
}

// ============================================================================
// Copy & Download Monitor Controller
// ============================================================================

/// Stateful controller for #33 Native File Copy & Download Progress Interceptor.
#[derive(Clone, Debug)]
pub struct CopyMonitor {
    downloads_dir: PathBuf,
    active_downloads: BTreeMap<String, TransferItem>,
    active_explorer: BTreeMap<String, TransferItem>,
    completed: VecDeque<TransferItem>,
    ended: VecDeque<TransferItem>,
    existing_targets: HashSet<String>,
    pub(crate) downloads_unavailable: bool,
}

impl Default for CopyMonitor {
    fn default() -> Self {
        let dir = PathBuf::from(shell::folder(&FOLDERID_Downloads));
        Self::with_downloads_dir(dir)
    }
}

impl CopyMonitor {
    pub fn with_downloads_dir(downloads_dir: PathBuf) -> Self {
        Self {
            downloads_dir,
            active_downloads: BTreeMap::new(),
            active_explorer: BTreeMap::new(),
            completed: VecDeque::with_capacity(MAX_COMPLETED_HISTORY),
            ended: VecDeque::new(),
            existing_targets: HashSet::new(),
            downloads_unavailable: false,
        }
    }

    pub fn downloads_dir(&self) -> &Path {
        &self.downloads_dir
    }

    pub fn set_downloads_dir(&mut self, dir: PathBuf) {
        self.downloads_dir = dir;
    }

    pub fn active_transfers(&self) -> Vec<&TransferItem> {
        self.active_explorer
            .values()
            .chain(self.active_downloads.values())
            .collect()
    }

    pub fn completed_transfers(&self) -> &VecDeque<TransferItem> {
        &self.completed
    }

    pub fn latest_completed(&self) -> Option<&TransferItem> {
        self.completed.front()
    }

    pub(crate) fn ended_transfers(&self) -> &VecDeque<TransferItem> {
        &self.ended
    }

    // A vanished window or partial is not proof of successful delivery.
    fn ended(&mut self, mut item: TransferItem, now_ms: u64) {
        if item.state != TransferState::Cancelled {
            item.state = TransferState::Ended;
        }
        item.last_updated_ms = now_ms;
        self.ended.push_front(item);
        self.ended.truncate(MAX_COMPLETED_HISTORY);
    }

    /// Manually feeds or updates a browser download sample (also called automatically by
    /// `poll_downloads_dir`) with optional known total byte size for precise progress & ETA.
    pub fn record_download_sample(
        &mut self,
        partial_path: &Path,
        observed_bytes: u64,
        total_bytes: Option<u64>,
        now_ms: u64,
    ) -> Option<&TransferItem> {
        let final_path = resolve_final_download_path(partial_path)?;
        let file_name = final_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("download")
            .to_owned();
        let key = partial_path.to_string_lossy().to_ascii_lowercase();

        if let Some(existing) = self.active_downloads.get_mut(&key) {
            let dt_ms = now_ms.saturating_sub(existing.last_updated_ms);
            if dt_ms > 0 {
                existing.bytes_per_sec = smooth_velocity_bps(
                    existing.bytes_per_sec,
                    existing.bytes_transferred,
                    observed_bytes,
                    dt_ms,
                );
                let mbps = (existing.bytes_per_sec / (1024.0 * 1024.0)) as f32;
                if existing.throughput_history_mbps.len() >= MAX_SPARKLINE_POINTS {
                    existing.throughput_history_mbps.pop_front();
                }
                existing.throughput_history_mbps.push_back(mbps);
            }
            existing.bytes_transferred = observed_bytes;
            if let Some(tot) = total_bytes {
                existing.total_bytes = Some(tot);
            }
            existing.progress = existing
                .total_bytes
                .filter(|&tot| tot > 0)
                .map(|tot| (observed_bytes as f64 / tot as f64).clamp(0.0, 1.0) as f32);
            existing.eta_secs =
                compute_eta_secs(observed_bytes, existing.total_bytes, existing.bytes_per_sec);
            existing.last_updated_ms = now_ms;
        } else {
            let id = format!("dl-{:016x}", fnv1a64(key.as_bytes()));
            let progress = total_bytes
                .filter(|&tot| tot > 0)
                .map(|tot| (observed_bytes as f64 / tot as f64).clamp(0.0, 1.0) as f32);
            let item = TransferItem {
                id,
                source: TransferSource::BrowserDownload,
                state: TransferState::InProgress,
                title: format!("Downloading {file_name}"),
                file_name,
                partial_path: Some(partial_path.to_path_buf()),
                target_path: Some(final_path),
                source_label: Some("Browser".into()),
                destination_label: partial_path
                    .parent()
                    .and_then(|p| p.file_name())
                    .and_then(|s| s.to_str())
                    .map(ToOwned::to_owned),
                bytes_transferred: observed_bytes,
                total_bytes,
                progress,
                bytes_per_sec: 0.0,
                eta_secs: None,
                started_at_ms: now_ms,
                last_updated_ms: now_ms,
                completed_at_ms: None,
                throughput_history_mbps: VecDeque::with_capacity(MAX_SPARKLINE_POINTS),
            };
            self.active_downloads.insert(key.clone(), item);
        }

        self.active_downloads.get(&key)
    }

    /// Scans `self.downloads_dir` for active `.crdownload` / `.part` / `.tmp` files, updates
    /// growth velocities, and promotes disappeared partial files whose final file appeared on disk
    /// to `TransferState::Completed`. Returns newly completed transfers from this poll.
    pub fn poll_downloads_dir(&mut self, now_ms: u64) -> Vec<TransferItem> {
        let Ok(entries) = fs::read_dir(&self.downloads_dir) else {
            self.downloads_unavailable = true;
            return Vec::new();
        };
        self.downloads_unavailable = false;
        let mut seen_keys = HashSet::new();
        for entry in entries {
            let Ok(entry) = entry else {
                self.downloads_unavailable = true;
                continue;
            };
            let path = entry.path();
            if !is_partial_download_path(&path)
                || entry.file_name().to_string_lossy().starts_with(".glint-")
            {
                continue;
            }
            let key = path.to_string_lossy().to_ascii_lowercase();
            let Ok(meta) = entry.metadata() else {
                seen_keys.insert(key);
                continue;
            };
            if !meta.is_file() || meta.is_symlink() {
                continue;
            }
            // Ignore old leftovers until their next write. Keep manual
            // samples deterministic when fed an artificial clock.
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as u64);
            if modified.is_some_and(|m| now_ms.saturating_sub(m) > 120_000)
                && self
                    .active_downloads
                    .get(&key)
                    .is_none_or(|prev| prev.bytes_transferred == meta.len())
            {
                continue;
            }
            if !self.active_downloads.contains_key(&key)
                && resolve_final_download_path(&path)
                    .is_some_and(|p| p.try_exists().unwrap_or(true))
            {
                self.existing_targets.insert(key.clone());
            }
            seen_keys.insert(key);
            self.record_download_sample(&path, meta.len(), None, now_ms);
        }

        if self.downloads_unavailable {
            return Vec::new();
        }
        // Detect finished downloads (partial disappeared & final sibling file now exists).
        let vanished: Vec<String> = self
            .active_downloads
            .keys()
            .filter(|k| !seen_keys.contains(*k))
            .cloned()
            .collect();
        let mut newly_completed = Vec::new();
        for key in vanished {
            if let Some(mut item) = self.active_downloads.remove(&key) {
                let existing = self.existing_targets.remove(&key);
                if let Some(final_path) = item.target_path.as_ref() {
                    if let Ok(meta) = fs::symlink_metadata(final_path) {
                        if !existing && meta.is_file() && meta.len() >= item.bytes_transferred {
                            item.state = TransferState::Completed;
                            item.bytes_transferred = meta.len();
                            item.total_bytes = Some(meta.len());
                            item.progress = Some(1.0);
                            item.eta_secs = Some(0);
                            item.completed_at_ms = Some(now_ms);
                            item.last_updated_ms = now_ms;
                            if self.completed.len() >= MAX_COMPLETED_HISTORY {
                                self.completed.pop_back();
                            }
                            self.completed.push_front(item.clone());
                            newly_completed.push(item);
                            continue;
                        }
                    }
                }
                self.ended(item, now_ms);
            }
        }
        newly_completed
    }

    /// Polls live Explorer `OperationStatusWindow` copy/move dialogs and merges throughput history.
    pub fn poll_explorer_live(&mut self, now_ms: u64) {
        let fresh = poll_explorer_transfers_win32(now_ms);
        self.merge_explorer_snapshot(fresh, now_ms);
    }

    /// Merges a polled Explorer transfer snapshot (also directly callable in unit tests).
    pub fn merge_explorer_snapshot(&mut self, fresh: Vec<TransferItem>, now_ms: u64) {
        let mut active_ids = HashSet::new();
        for mut item in fresh {
            active_ids.insert(item.id.clone());
            if let Some(prev) = self.active_explorer.get(&item.id) {
                let mut hist = prev.throughput_history_mbps.clone();
                if item.bytes_per_sec > 0.0 {
                    if hist.len() >= MAX_SPARKLINE_POINTS {
                        hist.pop_front();
                    }
                    hist.push_back((item.bytes_per_sec / (1024.0 * 1024.0)) as f32);
                }
                item.throughput_history_mbps = hist;
                item.started_at_ms = prev.started_at_ms;
            }
            self.active_explorer.insert(item.id.clone(), item);
        }

        let gone: Vec<String> = self
            .active_explorer
            .keys()
            .filter(|id| !active_ids.contains(*id))
            .cloned()
            .collect();
        for id in gone {
            if let Some(mut item) = self.active_explorer.remove(&id) {
                if item.state == TransferState::Completed {
                    item.progress = Some(1.0);
                    item.completed_at_ms = Some(now_ms);
                    if self.completed.len() >= MAX_COMPLETED_HISTORY {
                        self.completed.pop_back();
                    }
                    self.completed.push_front(item);
                } else {
                    self.ended(item, now_ms);
                }
            }
        }
    }

    /// Projects the highest-priority active or recently completed transfer to `#6` Dynamic Pill.
    pub fn project_live_activity(&self) -> Option<LiveActivityFrame> {
        if let Some(active) = self
            .active_explorer
            .values()
            .next()
            .or_else(|| self.active_downloads.values().next())
        {
            return Some(active.to_live_activity());
        }
        self.completed.front().map(TransferItem::to_live_activity)
    }

    /// Use one stable, anonymous pill slot. Keep filenames and paths in
    /// the opt-in detail view and never re-publish old completions.
    pub(crate) fn public_activity(&self, now_ms: u64) -> Option<LiveActivityFrame> {
        let item = self
            .active_explorer
            .values()
            .next()
            .or_else(|| self.active_downloads.values().next())
            .or_else(|| {
                self.latest_completed().filter(|t| {
                    t.completed_at_ms
                        .is_some_and(|time| now_ms.saturating_sub(time) < 8_000)
                })
            })?;
        let title = match item.state {
            TransferState::Completed => "Transfer complete",
            TransferState::Paused => "Transfer paused",
            TransferState::Cancelled => "Cancelling transfer",
            _ => match item.source {
                TransferSource::ExplorerMove => "Moving files",
                TransferSource::ExplorerCopy => "Copying files",
                TransferSource::BrowserDownload => "Downloading",
            },
        };
        let mut frame = item.to_live_activity();
        frame.id = "glint-transfer".into();
        frame.title = title.into();
        frame.subtitle = if item.bytes_per_sec > 0. && item.state == TransferState::InProgress {
            Some(format_rate(item.bytes_per_sec))
        } else {
            None
        };
        frame.expires_in_secs = Some(5);
        Some(frame)
    }

    pub fn layout(&self, metrics: &ResponsiveMetrics) -> TransferHudLayout {
        TransferHudLayout::compute(metrics)
    }

    pub fn summary(&self) -> String {
        let active_n = self.active_explorer.len() + self.active_downloads.len();
        if active_n > 0 {
            format!("{active_n} active transfer(s)")
        } else if self.downloads_unavailable {
            "Downloads unavailable".into()
        } else if !self.completed.is_empty() {
            format!("{} recent completion(s)", self.completed.len())
        } else {
            "Explorer and Downloads".into()
        }
    }
}

/// Responsive layout for the expandable Dynamic Pill Transfer HUD sheet.
#[derive(Clone, Debug, PartialEq)]
pub struct TransferHudLayout {
    pub card: Box2,
    pub header: Box2,
    pub sparkline_area: Box2,
    pub action_bar: Box2,
    pub action_buttons: Vec<(TransferCompletionAction, Box2)>,
    pub corner_radius: f32,
}

impl TransferHudLayout {
    pub fn compute(metrics: &ResponsiveMetrics) -> Self {
        let ideal_w = metrics.dock_center_pill_w.clamp(320.0, 420.0);
        let ideal_h = 196.0;
        let card = metrics.dock_anchored_panel(ideal_w, ideal_h, metrics.viewport_w * 0.5);
        let pad = 12.0;
        let inner_x = card.x + pad;
        let inner_w = (card.w - pad * 2.0).max(120.0);
        let header_h = 44.0;
        let action_h = 36.0;

        let header = b(inner_x, card.y + pad, inner_w, header_h);
        let action_bar = b(
            inner_x,
            (card.y + card.h - pad - action_h).max(header.y + header_h),
            inner_w,
            action_h,
        );
        let spark_y = header.y + header_h + 6.0;
        let spark_h = (action_bar.y - spark_y - 6.0).max(32.0);
        let sparkline_area = b(inner_x, spark_y, inner_w, spark_h);

        let gap = 6.0;
        let btn_count = TransferCompletionAction::ALL.len();
        let btn_w = ((action_bar.w - gap * (btn_count.saturating_sub(1) as f32))
            / btn_count as f32)
            .max(32.0);
        let mut action_buttons = Vec::with_capacity(btn_count);
        for (i, kind) in TransferCompletionAction::ALL.into_iter().enumerate() {
            action_buttons.push((
                kind,
                b(
                    action_bar.x + i as f32 * (btn_w + gap),
                    action_bar.y,
                    btn_w,
                    action_bar.h,
                ),
            ));
        }

        Self {
            card,
            header,
            sparkline_area,
            action_bar,
            action_buttons,
            corner_radius: 20.0,
        }
    }
}

pub fn format_rate(bps: f64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    if bps >= GB {
        format!("{:.2} GB/s", bps / GB)
    } else if bps >= MB {
        format!("{:.1} MB/s", bps / MB)
    } else if bps >= KB {
        format!("{:.0} KB/s", bps / KB)
    } else {
        format!("{:.0} B/s", bps.max(0.0))
    }
}

pub fn format_eta(secs: u64) -> String {
    if secs >= 3600 {
        format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
    } else if secs >= 60 {
        format!("{}m {}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}
