//! Feature #28: Glint Activity Monitor Pro (Per-App Grouped Consumers, Safe Force-Quit
//! & Windows 11 Efficiency / Eco Mode).
//!
//! Provides:
//! - Real Win32 process enumerator (`CreateToolhelp32Snapshot` + `OpenProcess` +
//!   `GetProcessMemoryInfo` + `GetProcessTimes` CPU delta + `QueryFullProcessImageNameW`),
//!   strictly gated behind `panel_open` so closed idle overhead is guaranteed **0% CPU**.
//! - Smart **Grouped Child Process Aggregator** rolling multi-process apps (`chrome.exe`,
//!   `msedge.exe`, `Code.exe`, `Discord.exe`, `firefox.exe`, etc.) into clean single rows
//!   showing total RAM, CPU %, PID count, and primary executable path, sortable by
//!   CPU / Memory / Name.
//! - Hover Quick Actions:
//!   - **Safe Force-Quit**: graceful `WM_CLOSE` -> `TerminateProcess` with mandatory
//!     1-second undo/confirm guard and critical-system-process protection.
//!   - **Reveal File**: opens Explorer highlighting the process executable.
//!   - **Windows 11 Efficiency / Eco Mode**: real `SetProcessInformation(ProcessPowerThrottling)`
//!     with `PROCESS_POWER_THROTTLING_EXECUTION_SPEED` + `IDLE_PRIORITY_CLASS`.

use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::c_void,
    path::Path,
};
use windows::{
    core::{w, BOOL, HSTRING, PCWSTR, PWSTR},
    Win32::{
        Foundation::{
            CloseHandle, FILETIME, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, TRUE, WPARAM,
        },
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
                TH32CS_SNAPPROCESS,
            },
            ProcessStatus::{
                K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
            },
            SystemInformation::{GetSystemInfo, SYSTEM_INFO},
            Threading::{
                GetProcessTimes, OpenProcess, ProcessPowerThrottling, QueryFullProcessImageNameW,
                SetPriorityClass, SetProcessInformation, TerminateProcess, IDLE_PRIORITY_CLASS,
                NORMAL_PRIORITY_CLASS, PROCESS_NAME_WIN32,
                PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
                PROCESS_POWER_THROTTLING_STATE, PROCESS_QUERY_LIMITED_INFORMATION,
                PROCESS_SET_INFORMATION, PROCESS_TERMINATE,
            },
        },
        UI::{
            Shell::ShellExecuteW,
            WindowsAndMessaging::{
                EnumWindows, GetWindowThreadProcessId, PostMessageW, SW_SHOWNORMAL, WM_CLOSE,
            },
        },
    },
};

/// Mandatory 1-second undo/confirm safety window before Safe Force-Quit executes.
pub const FORCE_QUIT_UNDO_WINDOW_MS: u64 = 1_000;

/// Critical Windows kernel/session executables that Safe Force-Quit and Eco Mode must never touch.
const PROTECTED_SYSTEM_EXES: &[&str] = &[
    "system",
    "registry",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "lsass.exe",
    "lsaiso.exe",
    "fontdrvhost.exe",
    "dwm.exe",
    "svchost.exe",
    "memory compression",
    "ntoskrnl.exe",
    "explorer.exe",
];

// ============================================================================
// Clean RAII Win32 Handle Guard
// ============================================================================

struct WinHandle(HANDLE);

impl WinHandle {
    fn from_raw(h: HANDLE) -> Option<Self> {
        (!h.is_invalid() && h != INVALID_HANDLE_VALUE).then_some(Self(h))
    }

    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for WinHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

// ============================================================================
// Process Telemetry Types & Aggregator
// ============================================================================

/// Sort key for the Activity Monitor Pro grouped process table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessSortKey {
    #[default]
    Cpu,
    Memory,
    Name,
}

/// Raw per-PID sample captured from Win32 ToolHelp32 + `OpenProcess` probes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RawProcessSample {
    pub pid: u32,
    pub parent_pid: u32,
    pub exe_name: String,
    pub exe_path: Option<String>,
    pub working_set_bytes: u64,
    pub private_bytes: u64,
    /// Cumulative kernel + user CPU time in 100-nanosecond ticks (`GetProcessTimes`).
    pub total_cpu_100ns: u64,
    /// Instantaneous CPU percentage computed from consecutive samples (`0.0..=100.0`).
    pub cpu_pct: f32,
}

/// Aggregated single-row consumer representing an app and all its child subprocesses.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProcessGroupRow {
    pub group_key: String,
    pub display_name: String,
    pub exe_name: String,
    pub primary_pid: u32,
    pub pids: Vec<u32>,
    pub process_count: usize,
    pub total_working_set_bytes: u64,
    pub total_private_bytes: u64,
    pub total_cpu_pct: f32,
    pub primary_exe_path: Option<String>,
    pub eco_mode_enabled: bool,
    pub protected_system: bool,
}

impl ProcessGroupRow {
    pub fn memory_mib(&self) -> f64 {
        self.total_working_set_bytes as f64 / (1024.0 * 1024.0)
    }

    pub fn format_memory(&self) -> String {
        let mib = self.memory_mib();
        if mib >= 1024.0 {
            format!("{:.1} GiB", mib / 1024.0)
        } else {
            format!("{:.0} MiB", mib)
        }
    }
}

/// Complete Activity Monitor Pro panel snapshot.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ActivitySnapshot {
    pub sampled_at_ms: u64,
    pub logical_cpus: u32,
    pub total_processes: usize,
    pub groups: Vec<ProcessGroupRow>,
    pub sort_by: ProcessSortKey,
}

/// Armed Safe Force-Quit action waiting out its 1-second undo/confirm window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingQuitAction {
    pub pid: u32,
    pub target_name: String,
    pub force: bool,
    pub armed_at_ms: u64,
    pub execute_after_ms: u64,
}

/// Outcome returned when a pending Safe Force-Quit executes after the undo window expires.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuitExecutionResult {
    pub pid: u32,
    pub target_name: String,
    pub graceful_windows_signaled: usize,
    pub force_terminated: bool,
    pub succeeded: bool,
    pub detail: String,
}

/// Determines whether a PID/exe belongs to critical Windows infrastructure or Glint itself.
pub fn is_protected_process(pid: u32, exe_name: &str) -> bool {
    if pid <= 4 || pid == std::process::id() {
        return true;
    }
    let lower = exe_name.trim().to_ascii_lowercase();
    PROTECTED_SYSTEM_EXES.contains(&lower.as_str())
}

/// Maps common Windows executable names to clean Nightfall display names.
pub fn friendly_app_name(exe_name: &str) -> String {
    let lower = exe_name.trim().to_ascii_lowercase();
    match lower.as_str() {
        "chrome.exe" => "Google Chrome".into(),
        "msedge.exe" => "Microsoft Edge".into(),
        "msedgewebview2.exe" => "Edge WebView2".into(),
        "firefox.exe" => "Mozilla Firefox".into(),
        "brave.exe" => "Brave Browser".into(),
        "code.exe" => "Visual Studio Code".into(),
        "discord.exe" => "Discord".into(),
        "spotify.exe" => "Spotify".into(),
        "slack.exe" => "Slack".into(),
        "ms-teams.exe" | "teams.exe" => "Microsoft Teams".into(),
        "steam.exe" | "steamwebhelper.exe" => "Steam".into(),
        "windowsterminal.exe" => "Windows Terminal".into(),
        "rust-analyzer.exe" => "rust-analyzer".into(),
        "cargo.exe" => "Cargo".into(),
        "rustc.exe" => "rustc".into(),
        "obs64.exe" => "OBS Studio".into(),
        "blender.exe" => "Blender".into(),
        "figma.exe" => "Figma".into(),
        "notion.exe" => "Notion".into(),
        "explorer.exe" => "File Explorer".into(),
        _ => {
            let stem = exe_name
                .trim()
                .strip_suffix(".exe")
                .or_else(|| exe_name.trim().strip_suffix(".EXE"))
                .unwrap_or(exe_name.trim());
            let mut chars = stem.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => "Process".into(),
            }
        }
    }
}

/// Computes canonical aggregation key so related helper subprocesses roll up into one app row.
fn group_key_for_exe(exe_name: &str) -> String {
    let lower = exe_name.trim().to_ascii_lowercase();
    match lower.as_str() {
        "steamwebhelper.exe" => "steam.exe".into(),
        _ => lower,
    }
}

/// Aggregates flat per-PID process samples into grouped app rows sorted by `sort_by`.
pub fn aggregate_processes(
    samples: &[RawProcessSample],
    eco_pids: &BTreeSet<u32>,
    sort_by: ProcessSortKey,
) -> Vec<ProcessGroupRow> {
    let mut buckets: BTreeMap<String, Vec<&RawProcessSample>> = BTreeMap::new();
    for proc_sample in samples {
        let key = group_key_for_exe(&proc_sample.exe_name);
        if key.is_empty() {
            continue;
        }
        buckets.entry(key).or_default().push(proc_sample);
    }

    let mut rows = Vec::with_capacity(buckets.len());
    for (group_key, members) in buckets {
        let member_pids: BTreeSet<u32> = members.iter().map(|m| m.pid).collect();

        // Pick primary PID: prefer root process whose parent is NOT inside this group,
        // breaking ties by highest working set so the main browser/app process leads.
        let primary = members.iter().copied().max_by_key(|m| {
            let is_root = !member_pids.contains(&m.parent_pid);
            (is_root, m.working_set_bytes, std::cmp::Reverse(m.pid))
        });

        let Some(lead) = primary else {
            continue;
        };

        let mut pids: Vec<u32> = members.iter().map(|m| m.pid).collect();
        pids.sort_unstable();

        let total_ws = members
            .iter()
            .fold(0u64, |acc, m| acc.saturating_add(m.working_set_bytes));
        let total_priv = members
            .iter()
            .fold(0u64, |acc, m| acc.saturating_add(m.private_bytes));
        let total_cpu = members
            .iter()
            .fold(0.0f32, |acc, m| acc + m.cpu_pct)
            .clamp(0.0, 100.0);
        let primary_exe_path = lead
            .exe_path
            .clone()
            .or_else(|| members.iter().find_map(|m| m.exe_path.clone()));
        let eco_mode_enabled = members.iter().any(|m| eco_pids.contains(&m.pid));
        let protected_system = members
            .iter()
            .any(|m| is_protected_process(m.pid, &m.exe_name));

        rows.push(ProcessGroupRow {
            display_name: friendly_app_name(&group_key),
            exe_name: lead.exe_name.clone(),
            group_key,
            primary_pid: lead.pid,
            process_count: pids.len(),
            pids,
            total_working_set_bytes: total_ws,
            total_private_bytes: total_priv,
            total_cpu_pct: total_cpu,
            primary_exe_path,
            eco_mode_enabled,
            protected_system,
        });
    }

    sort_group_rows(&mut rows, sort_by);
    rows
}

pub fn sort_group_rows(rows: &mut [ProcessGroupRow], sort_by: ProcessSortKey) {
    match sort_by {
        ProcessSortKey::Cpu => rows.sort_by(|a, b| {
            b.total_cpu_pct
                .total_cmp(&a.total_cpu_pct)
                .then_with(|| b.total_working_set_bytes.cmp(&a.total_working_set_bytes))
                .then_with(|| a.display_name.cmp(&b.display_name))
        }),
        ProcessSortKey::Memory => rows.sort_by(|a, b| {
            b.total_working_set_bytes
                .cmp(&a.total_working_set_bytes)
                .then_with(|| b.total_cpu_pct.total_cmp(&a.total_cpu_pct))
                .then_with(|| a.display_name.cmp(&b.display_name))
        }),
        ProcessSortKey::Name => rows.sort_by(|a, b| {
            a.display_name
                .to_ascii_lowercase()
                .cmp(&b.display_name.to_ascii_lowercase())
                .then_with(|| b.total_working_set_bytes.cmp(&a.total_working_set_bytes))
        }),
    }
}

// ============================================================================
// Real Win32 Process Enumeration & Hover Quick Actions
// ============================================================================

fn filetime_to_u64(ft: FILETIME) -> u64 {
    (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)
}

fn detect_logical_cpus() -> u32 {
    let mut info = SYSTEM_INFO::default();
    unsafe { GetSystemInfo(&mut info) };
    info.dwNumberOfProcessors.max(1)
}

/// Real Win32 process enumerator (`CreateToolhelp32Snapshot` + `OpenProcess` +
/// `K32GetProcessMemoryInfo` + `GetProcessTimes` + `QueryFullProcessImageNameW`).
pub fn probe_live_processes() -> Result<Vec<RawProcessSample>, String> {
    let snap_raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }
        .map_err(|e| format!("CreateToolhelp32Snapshot failed: {e}"))?;
    let snap = WinHandle::from_raw(snap_raw)
        .ok_or_else(|| "CreateToolhelp32Snapshot returned invalid handle".to_owned())?;

    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    if unsafe { Process32FirstW(snap.raw(), &mut entry) }.is_err() {
        return Ok(Vec::new());
    }

    let mut out = Vec::with_capacity(256);
    loop {
        let pid = entry.th32ProcessID;
        if pid > 0 {
            let name_len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let exe_name = String::from_utf16_lossy(&entry.szExeFile[..name_len]);

            let mut working_set_bytes = 0u64;
            let mut private_bytes = 0u64;
            let mut total_cpu_100ns = 0u64;
            let mut exe_path = None;

            if let Ok(raw_proc) =
                unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
            {
                if let Some(proc_guard) = WinHandle::from_raw(raw_proc) {
                    // Memory counters via K32GetProcessMemoryInfo
                    let mut pmc = PROCESS_MEMORY_COUNTERS_EX {
                        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
                        ..Default::default()
                    };
                    let ok_mem = unsafe {
                        K32GetProcessMemoryInfo(
                            proc_guard.raw(),
                            (&mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX)
                                .cast::<PROCESS_MEMORY_COUNTERS>(),
                            pmc.cb,
                        )
                    };
                    if ok_mem.as_bool() {
                        working_set_bytes = pmc.WorkingSetSize as u64;
                        private_bytes = pmc.PrivateUsage as u64;
                    }

                    // CPU kernel + user times via GetProcessTimes
                    let (mut creation, mut exit, mut kernel, mut user) = (
                        FILETIME::default(),
                        FILETIME::default(),
                        FILETIME::default(),
                        FILETIME::default(),
                    );
                    if unsafe {
                        GetProcessTimes(
                            proc_guard.raw(),
                            &mut creation,
                            &mut exit,
                            &mut kernel,
                            &mut user,
                        )
                    }
                    .is_ok()
                    {
                        total_cpu_100ns =
                            filetime_to_u64(kernel).saturating_add(filetime_to_u64(user));
                    }

                    // Full image path via QueryFullProcessImageNameW
                    let mut path_buf = [0u16; 1024];
                    let mut len = path_buf.len() as u32;
                    if unsafe {
                        QueryFullProcessImageNameW(
                            proc_guard.raw(),
                            PROCESS_NAME_WIN32,
                            PWSTR(path_buf.as_mut_ptr()),
                            &mut len,
                        )
                    }
                    .is_ok()
                        && len > 0
                    {
                        exe_path = Some(String::from_utf16_lossy(&path_buf[..len as usize]));
                    }
                }
            }

            out.push(RawProcessSample {
                pid,
                parent_pid: entry.th32ParentProcessID,
                exe_name,
                exe_path,
                working_set_bytes,
                private_bytes,
                total_cpu_100ns,
                cpu_pct: 0.0,
            });
        }

        if unsafe { Process32NextW(snap.raw(), &mut entry) }.is_err() {
            break;
        }
    }

    Ok(out)
}

struct CloseTarget {
    pid: u32,
    signaled: usize,
}

unsafe extern "system" fn enum_close_windows(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let state = &mut *(lparam.0 as *mut CloseTarget);
    let mut win_pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut win_pid));
    if win_pid == state.pid && PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok() {
        state.signaled += 1;
    }
    TRUE
}

/// Posts graceful `WM_CLOSE` to every top-level window belonging to `pid`.
pub fn send_graceful_close(pid: u32) -> usize {
    if pid <= 4 || pid == std::process::id() {
        return 0;
    }
    let mut state = CloseTarget { pid, signaled: 0 };
    unsafe {
        let _ = EnumWindows(
            Some(enum_close_windows),
            LPARAM((&mut state as *mut CloseTarget) as isize),
        );
    }
    state.signaled
}

/// Force-terminates a non-protected PID via `OpenProcess(PROCESS_TERMINATE)` + `TerminateProcess`.
pub fn terminate_process_live(pid: u32, exe_name: &str) -> Result<(), String> {
    if is_protected_process(pid, exe_name) {
        return Err(format!(
            "refused to terminate protected system/Glint process PID {pid} ({exe_name})"
        ));
    }
    let raw = unsafe { OpenProcess(PROCESS_TERMINATE, false, pid) }
        .map_err(|e| format!("OpenProcess(PROCESS_TERMINATE) failed for PID {pid}: {e}"))?;
    let guard =
        WinHandle::from_raw(raw).ok_or_else(|| format!("invalid process handle for PID {pid}"))?;
    unsafe { TerminateProcess(guard.raw(), 1) }
        .map_err(|e| format!("TerminateProcess failed for PID {pid}: {e}"))
}

/// Reveals a process executable in File Explorer using `/select,"<path>"`.
pub fn reveal_process_file(exe_path: &str) -> Result<(), String> {
    let trimmed = exe_path.trim();
    if trimmed.is_empty() || trimmed.contains('"') || trimmed.chars().any(char::is_control) {
        return Err("invalid executable path for Reveal File".into());
    }
    if !Path::new(trimmed).exists() {
        return Err(format!("executable path does not exist: {trimmed}"));
    }
    let params = HSTRING::from(format!("/select,\"{trimmed}\""));
    let rc = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            w!("explorer.exe"),
            &params,
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (rc.0 as usize) > 32 {
        Ok(())
    } else {
        Err(format!(
            "ShellExecuteW explorer.exe failed with code {}",
            rc.0 as usize
        ))
    }
}

/// Applies Windows 11 Efficiency / Eco Mode (`PROCESS_POWER_THROTTLING_EXECUTION_SPEED`)
/// to an open process handle via `SetProcessInformation(ProcessPowerThrottling)`.
pub(crate) fn apply_power_throttling_on_handle(
    handle: HANDLE,
    enabled: bool,
) -> Result<(), String> {
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: if enabled {
            PROCESS_POWER_THROTTLING_EXECUTION_SPEED
        } else {
            0
        },
    };
    unsafe {
        SetProcessInformation(
            handle,
            ProcessPowerThrottling,
            (&state as *const PROCESS_POWER_THROTTLING_STATE).cast::<c_void>(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    }
    .map_err(|e| format!("SetProcessInformation(ProcessPowerThrottling) failed: {e}"))?;

    let priority = if enabled {
        IDLE_PRIORITY_CLASS
    } else {
        NORMAL_PRIORITY_CLASS
    };
    let _ = unsafe { SetPriorityClass(handle, priority) };
    Ok(())
}

/// Enables or disables real Windows 11 Efficiency / Eco Mode on `pid`.
pub fn set_process_eco_mode_live(pid: u32, exe_name: &str, enabled: bool) -> Result<(), String> {
    if is_protected_process(pid, exe_name) {
        return Err(format!(
            "refused to throttle protected system/Glint process PID {pid} ({exe_name})"
        ));
    }
    let raw = unsafe {
        OpenProcess(
            PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            pid,
        )
    }
    .map_err(|e| format!("OpenProcess(PROCESS_SET_INFORMATION) failed for PID {pid}: {e}"))?;
    let guard =
        WinHandle::from_raw(raw).ok_or_else(|| format!("invalid process handle for PID {pid}"))?;
    // PIDs can be reused while a confirmation is on screen. Resolve the
    // executable on the same handle on which throttling will be applied.
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(
            guard.raw(),
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    }
    .map_err(|e| format!("Cannot verify PID {pid}: {e}"))?;
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    let current = path.rsplit('\u{5c}').next().unwrap_or_default();
    if current.is_empty()
        || !exe_name.eq_ignore_ascii_case(current)
        || is_protected_process(pid, current)
    {
        return Err(format!(
            "PID {pid} changed. Refresh Activity and try again."
        ));
    }
    apply_power_throttling_on_handle(guard.raw(), enabled)
}

// ============================================================================
// ActivityMonitorPro Stateful Controller (0% CPU When Closed!)
// ============================================================================

/// Stateful controller for Feature #28 Glint Activity Monitor Pro.
pub struct ActivityMonitorPro {
    panel_open: bool,
    sort_by: ProcessSortKey,
    logical_cpus: u32,
    prev_sample_ms: Option<u64>,
    prev_cpu_ticks: BTreeMap<u32, u64>,
    eco_pids: BTreeSet<u32>,
    pending_quits: BTreeMap<u32, PendingQuitAction>,
    last_snapshot: Option<ActivitySnapshot>,
    poll_count: u64,
}

impl Default for ActivityMonitorPro {
    fn default() -> Self {
        Self::new()
    }
}

impl ActivityMonitorPro {
    pub fn new() -> Self {
        Self {
            panel_open: false,
            sort_by: ProcessSortKey::Cpu,
            logical_cpus: detect_logical_cpus(),
            prev_sample_ms: None,
            prev_cpu_ticks: BTreeMap::new(),
            eco_pids: BTreeSet::new(),
            pending_quits: BTreeMap::new(),
            last_snapshot: None,
            poll_count: 0,
        }
    }

    pub fn is_panel_open(&self) -> bool {
        self.panel_open
    }

    /// Opens or closes the Activity panel. Closing clears transient CPU deltas for 0% idle cost.
    pub fn set_panel_open(&mut self, open: bool) {
        self.panel_open = open;
        if !open {
            self.prev_sample_ms = None;
            self.prev_cpu_ticks.clear();
        }
    }

    pub fn sort_key(&self) -> ProcessSortKey {
        self.sort_by
    }

    pub fn set_sort_key(&mut self, sort_by: ProcessSortKey) {
        self.sort_by = sort_by;
        if let Some(snap) = self.last_snapshot.as_mut() {
            snap.sort_by = sort_by;
            sort_group_rows(&mut snap.groups, sort_by);
        }
    }

    pub fn poll_count(&self) -> u64 {
        self.poll_count
    }

    pub fn last_snapshot(&self) -> Option<&ActivitySnapshot> {
        self.last_snapshot.as_ref()
    }

    pub fn top_consumers(&self, limit: usize) -> &[ProcessGroupRow] {
        match &self.last_snapshot {
            Some(snap) => &snap.groups[..snap.groups.len().min(limit)],
            None => &[],
        }
    }

    pub fn pending_quits(&self) -> Vec<&PendingQuitAction> {
        self.pending_quits.values().collect()
    }

    /// Strictly polls live Win32 processes ONLY while `panel_open == true` (0% CPU closed!).
    pub fn poll_if_open(&mut self, now_ms: u64) -> Option<Result<&ActivitySnapshot, String>> {
        if !self.panel_open {
            return None;
        }
        match probe_live_processes() {
            Ok(raw) => {
                self.poll_count = self.poll_count.saturating_add(1);
                Some(Ok(self.ingest_samples(raw, now_ms)))
            }
            Err(err) => Some(Err(err)),
        }
    }

    /// Computes CPU % deltas against previous tick snapshot and updates grouped consumer rows.
    pub fn ingest_samples(
        &mut self,
        mut samples: Vec<RawProcessSample>,
        now_ms: u64,
    ) -> &ActivitySnapshot {
        let dt_ms = self
            .prev_sample_ms
            .map_or(0, |prev| now_ms.saturating_sub(prev));
        let denom_100ns = (dt_ms as f64) * 10_000.0 * f64::from(self.logical_cpus.max(1));

        let mut next_ticks = BTreeMap::new();
        for s in &mut samples {
            if dt_ms >= 50 && denom_100ns > 0.0 {
                if let Some(&prev_ticks) = self.prev_cpu_ticks.get(&s.pid) {
                    let delta = s.total_cpu_100ns.saturating_sub(prev_ticks) as f64;
                    s.cpu_pct = ((delta / denom_100ns) * 100.0).clamp(0.0, 100.0) as f32;
                }
            }
            next_ticks.insert(s.pid, s.total_cpu_100ns);
        }

        // Prune eco_pids for processes that exited.
        self.eco_pids.retain(|pid| next_ticks.contains_key(pid));
        self.prev_cpu_ticks = next_ticks;
        self.prev_sample_ms = Some(now_ms);

        let total_processes = samples.len();
        let groups = aggregate_processes(&samples, &self.eco_pids, self.sort_by);
        let snapshot = ActivitySnapshot {
            sampled_at_ms: now_ms,
            logical_cpus: self.logical_cpus,
            total_processes,
            groups,
            sort_by: self.sort_by,
        };
        self.last_snapshot.insert(snapshot)
    }

    /// Arms a Safe Force-Quit with a mandatory 1-second undo/confirm window (`FORCE_QUIT_UNDO_WINDOW_MS`).
    pub fn arm_force_quit(
        &mut self,
        pid: u32,
        force: bool,
        now_ms: u64,
    ) -> Result<PendingQuitAction, String> {
        let exe_name = self.lookup_exe_name(pid).unwrap_or_default();
        if is_protected_process(pid, &exe_name) {
            return Err(format!(
                "protected system/Glint process PID {pid} cannot be ended"
            ));
        }
        let target_name = if exe_name.is_empty() {
            format!("PID {pid}")
        } else {
            friendly_app_name(&exe_name)
        };
        let pending = PendingQuitAction {
            pid,
            target_name,
            force,
            armed_at_ms: now_ms,
            execute_after_ms: now_ms.saturating_add(FORCE_QUIT_UNDO_WINDOW_MS),
        };
        self.pending_quits.insert(pid, pending.clone());
        Ok(pending)
    }

    /// Cancels an armed Safe Force-Quit within its 1-second undo window.
    pub fn undo_force_quit(&mut self, pid: u32) -> bool {
        self.pending_quits.remove(&pid).is_some()
    }

    /// Commits all pending Safe Force-Quits whose 1-second undo guard has elapsed.
    pub fn commit_due_quits(
        &mut self,
        now_ms: u64,
        execute_live: bool,
    ) -> Vec<QuitExecutionResult> {
        let due_pids: Vec<u32> = self
            .pending_quits
            .values()
            .filter(|q| now_ms >= q.execute_after_ms)
            .map(|q| q.pid)
            .collect();

        let mut results = Vec::with_capacity(due_pids.len());
        for pid in due_pids {
            let Some(pending) = self.pending_quits.remove(&pid) else {
                continue;
            };
            let exe_name = self.lookup_exe_name(pid).unwrap_or_default();
            if !execute_live {
                results.push(QuitExecutionResult {
                    pid,
                    target_name: pending.target_name,
                    graceful_windows_signaled: 1,
                    force_terminated: pending.force,
                    succeeded: true,
                    detail: if pending.force {
                        format!("Simulated WM_CLOSE -> TerminateProcess for PID {pid}")
                    } else {
                        format!("Simulated graceful WM_CLOSE for PID {pid}")
                    },
                });
                continue;
            }
            let signaled = send_graceful_close(pid);
            if pending.force || signaled == 0 {
                match terminate_process_live(pid, &exe_name) {
                    Ok(()) => results.push(QuitExecutionResult {
                        pid,
                        target_name: pending.target_name,
                        graceful_windows_signaled: signaled,
                        force_terminated: true,
                        succeeded: true,
                        detail: format!("Signaled {signaled} window(s) and terminated PID {pid}"),
                    }),
                    Err(err) => results.push(QuitExecutionResult {
                        pid,
                        target_name: pending.target_name,
                        graceful_windows_signaled: signaled,
                        force_terminated: false,
                        succeeded: signaled > 0,
                        detail: err,
                    }),
                }
            } else {
                results.push(QuitExecutionResult {
                    pid,
                    target_name: pending.target_name,
                    graceful_windows_signaled: signaled,
                    force_terminated: false,
                    succeeded: true,
                    detail: format!("Sent graceful WM_CLOSE to {signaled} window(s) of PID {pid}"),
                });
            }
        }
        results
    }

    /// Toggles Windows 11 Efficiency / Eco Mode on `pid`.
    pub fn set_eco_mode(
        &mut self,
        pid: u32,
        enabled: bool,
        apply_live: bool,
    ) -> Result<String, String> {
        let exe_name = self.lookup_exe_name(pid).unwrap_or_default();
        if is_protected_process(pid, &exe_name) {
            return Err(format!(
                "protected system/Glint process PID {pid} cannot enter Eco Mode"
            ));
        }
        if apply_live {
            set_process_eco_mode_live(pid, &exe_name, enabled)?;
        }
        if enabled {
            self.eco_pids.insert(pid);
        } else {
            self.eco_pids.remove(&pid);
        }
        if let Some(snap) = self.last_snapshot.as_mut() {
            for row in &mut snap.groups {
                if row.pids.contains(&pid) {
                    row.eco_mode_enabled = row.pids.iter().any(|p| self.eco_pids.contains(p));
                }
            }
        }
        Ok(if enabled {
            format!("Enabled Windows 11 Efficiency / Eco Mode for PID {pid}")
        } else {
            format!("Disabled Efficiency / Eco Mode for PID {pid}")
        })
    }

    pub fn eco_pid(&self, pid: u32) -> bool {
        self.eco_pids.contains(&pid)
    }

    fn lookup_exe_name(&self, pid: u32) -> Option<String> {
        self.last_snapshot.as_ref().and_then(|snap| {
            snap.groups
                .iter()
                .find(|g| g.pids.contains(&pid))
                .map(|g| g.exe_name.clone())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Threading::GetCurrentProcess;

    #[test]
    fn activity_monitor_enforces_zero_polling_when_closed_and_probes_live_when_open() {
        let mut mon = ActivityMonitorPro::new();
        assert!(!mon.is_panel_open());
        assert!(mon.poll_if_open(1_000).is_none());
        assert_eq!(mon.poll_count(), 0);

        mon.set_panel_open(true);
        let first = mon
            .poll_if_open(2_000)
            .expect("must poll when panel is open")
            .expect("ToolHelp32 live process probe must succeed");
        assert!(first.total_processes > 5);
        assert!(!first.groups.is_empty());
        assert_eq!(mon.poll_count(), 1);

        mon.set_panel_open(false);
        assert!(mon.poll_if_open(4_000).is_none());
        assert_eq!(mon.poll_count(), 1);
    }

    #[test]
    fn process_aggregator_rolls_up_subprocesses_and_sorts_by_cpu_memory_name() {
        let mut samples = Vec::new();
        // 22 Chrome subprocesses (1 root + 21 renderers/GPU/utility)
        samples.push(RawProcessSample {
            pid: 1000,
            parent_pid: 500,
            exe_name: "chrome.exe".into(),
            exe_path: Some(r"C:\Program Files\Google\Chrome\Application\chrome.exe".into()),
            working_set_bytes: 320 * 1024 * 1024,
            private_bytes: 280 * 1024 * 1024,
            total_cpu_100ns: 0,
            cpu_pct: 4.5,
        });
        for i in 1..22u32 {
            samples.push(RawProcessSample {
                pid: 1000 + i,
                parent_pid: 1000,
                exe_name: "chrome.exe".into(),
                exe_path: Some(r"C:\Program Files\Google\Chrome\Application\chrome.exe".into()),
                working_set_bytes: 120 * 1024 * 1024,
                private_bytes: 100 * 1024 * 1024,
                total_cpu_100ns: 0,
                cpu_pct: 0.5,
            });
        }
        // VS Code with 6 subprocesses, higher CPU
        for i in 0..6u32 {
            samples.push(RawProcessSample {
                pid: 2000 + i,
                parent_pid: if i == 0 { 500 } else { 2000 },
                exe_name: "Code.exe".into(),
                exe_path: Some(
                    r"C:\Users\dev\AppData\Local\Programs\Microsoft VS Code\Code.exe".into(),
                ),
                working_set_bytes: 150 * 1024 * 1024,
                private_bytes: 130 * 1024 * 1024,
                total_cpu_100ns: 0,
                cpu_pct: 5.0,
            });
        }
        // Discord with 4 subprocesses
        for i in 0..4u32 {
            samples.push(RawProcessSample {
                pid: 3000 + i,
                parent_pid: if i == 0 { 500 } else { 3000 },
                exe_name: "Discord.exe".into(),
                exe_path: None,
                working_set_bytes: 90 * 1024 * 1024,
                private_bytes: 80 * 1024 * 1024,
                total_cpu_100ns: 0,
                cpu_pct: 1.0,
            });
        }

        let eco = BTreeSet::new();
        let by_cpu = aggregate_processes(&samples, &eco, ProcessSortKey::Cpu);
        assert_eq!(by_cpu.len(), 3);
        assert_eq!(by_cpu[0].display_name, "Visual Studio Code");
        assert_eq!(by_cpu[0].process_count, 6);
        assert!((by_cpu[0].total_cpu_pct - 30.0).abs() < 0.01);

        let chrome = by_cpu.iter().find(|r| r.group_key == "chrome.exe").unwrap();
        assert_eq!(chrome.display_name, "Google Chrome");
        assert_eq!(chrome.process_count, 22);
        assert_eq!(chrome.primary_pid, 1000);
        assert!((chrome.total_cpu_pct - 15.0).abs() < 0.01);

        let by_mem = aggregate_processes(&samples, &eco, ProcessSortKey::Memory);
        assert_eq!(by_mem[0].display_name, "Google Chrome");

        let by_name = aggregate_processes(&samples, &eco, ProcessSortKey::Name);
        assert_eq!(by_name[0].display_name, "Discord");
        assert_eq!(by_name[1].display_name, "Google Chrome");
        assert_eq!(by_name[2].display_name, "Visual Studio Code");
    }

    #[test]
    fn force_quit_undo_guard_protects_system_and_respects_1_second_window() {
        let mut mon = ActivityMonitorPro::new();
        mon.ingest_samples(
            vec![
                RawProcessSample {
                    pid: 44444,
                    parent_pid: 500,
                    exe_name: "chrome.exe".into(),
                    exe_path: None,
                    working_set_bytes: 100 * 1024 * 1024,
                    private_bytes: 90 * 1024 * 1024,
                    total_cpu_100ns: 0,
                    cpu_pct: 5.0,
                },
                RawProcessSample {
                    pid: 888,
                    parent_pid: 4,
                    exe_name: "csrss.exe".into(),
                    exe_path: None,
                    working_set_bytes: 10 * 1024 * 1024,
                    private_bytes: 10 * 1024 * 1024,
                    total_cpu_100ns: 0,
                    cpu_pct: 0.1,
                },
            ],
            1_000,
        );

        // Protected system processes and Glint's own PID are strictly refused.
        assert!(mon.arm_force_quit(4, true, 1_000).is_err());
        assert!(mon.arm_force_quit(888, true, 1_000).is_err());
        assert!(mon.arm_force_quit(std::process::id(), true, 1_000).is_err());

        // Arm Chrome quit -> must NOT execute before 1,000ms elapses, and undo works cleanly!
        let armed = mon.arm_force_quit(44444, true, 1_000).unwrap();
        assert_eq!(armed.execute_after_ms, 2_000);
        assert!(mon.commit_due_quits(1_500, false).is_empty());
        assert!(mon.undo_force_quit(44444));
        assert!(mon.commit_due_quits(5_000, false).is_empty());

        // Re-arm and let the 1-second undo window expire -> executes cleanly.
        mon.arm_force_quit(44444, true, 3_000).unwrap();
        let res = mon.commit_due_quits(4_001, false);
        assert_eq!(res.len(), 1);
        assert!(res[0].succeeded && res[0].force_terminated);

        // Simulated Eco Mode toggle reflects in aggregated row.
        mon.set_eco_mode(44444, true, false).unwrap();
        assert!(mon.last_snapshot().unwrap().groups[0].eco_mode_enabled);
        mon.set_eco_mode(44444, false, false).unwrap();
        assert!(!mon.last_snapshot().unwrap().groups[0].eco_mode_enabled);
    }

    #[test]
    fn windows_11_power_throttling_eco_mode_syscall_round_trip() {
        // Safely toggle ProcessPowerThrottling on our own process handle and immediately restore!
        let self_handle = unsafe { GetCurrentProcess() };
        apply_power_throttling_on_handle(self_handle, true)
            .expect("SetProcessInformation(ProcessPowerThrottling=on) must succeed on Windows 11");
        apply_power_throttling_on_handle(self_handle, false)
            .expect("SetProcessInformation(ProcessPowerThrottling=off) must restore cleanly");
    }
}
