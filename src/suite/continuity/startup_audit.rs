//! Feature #34: Smart Start — Startup App & Background Bloat Auditor.
//!
//! Pure native Rust + Win32 implementation:
//! - Multi-source native startup enumerator reading:
//!   1. `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (& `RunOnce`)
//!   2. `HKLM\Software\Microsoft\Windows\CurrentVersion\Run` (64-bit & WOW6432Node)
//!   3. `Explorer\StartupApproved\Run` & `StartupApproved\StartupFolder` 12-byte binary state
//!   4. Shell Startup folders (`FOLDERID_Startup` & `FOLDERID_CommonStartup`)
//!   5. Windows Task Scheduler (`ITaskService`) logon & boot tasks (`TASK_TRIGGER_LOGON` / `BOOT`)
//! - Heuristic boot-impact scoring (`Low` / `Medium` / `High`, estimated boot delay & RAM footprint).
//! - Toggle & delay management (`Enabled`, `Delayed60s`, `Disabled`) with atomic JSON policy store
//!   and real `StartupApproved` Registry writer.
//! - Real `RegNotifyChangeKeyValue` event-driven startup watchdog thread (0% polling!) + snapshot
//!   diff alert detector projecting Dynamic Pill notices (`[Allow] [Block]`).

use crate::{
    paint::{b, Box2},
    shell,
    suite::bus::LiveActivityFrame,
    theme_studio::ResponsiveMetrics,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{SystemTime, UNIX_EPOCH},
};
use windows::{
    core::{Interface, BSTR, HSTRING, PWSTR},
    Win32::{
        Foundation::{
            CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HANDLE,
            WAIT_OBJECT_0,
        },
        System::{
            Com::{CoCreateInstance, CLSCTX_INPROC_SERVER},
            Registry::{
                RegCloseKey, RegCreateKeyExW, RegEnumValueW, RegGetValueW, RegNotifyChangeKeyValue,
                RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
                KEY_NOTIFY, KEY_READ, KEY_SET_VALUE, KEY_WOW64_32KEY, KEY_WOW64_64KEY, REG_BINARY,
                REG_EXPAND_SZ, REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME,
                REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE, RRF_RT_REG_BINARY,
            },
            TaskScheduler::{
                IExecAction, ITaskFolder, ITaskService, TaskScheduler, TASK_ENUM_HIDDEN,
                TASK_TRIGGER_BOOT, TASK_TRIGGER_LOGON, TASK_TRIGGER_TYPE2,
            },
            Threading::{CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects, INFINITE},
            Variant::VARIANT,
        },
        UI::Shell::{FOLDERID_CommonStartup, FOLDERID_Startup},
    },
};

pub const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const RUN_ONCE_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";
pub const STARTUP_APPROVED_RUN_SUBKEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
pub const STARTUP_APPROVED_FOLDER_SUBKEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\StartupFolder";

const POLICY_FILENAME: &str = "smart-start.json";
const ACCENT_WATCHDOG_AMBER: u32 = 0xffff_ba8e;
const WINDOWS_EPOCH_OFFSET_SECS: u64 = 11_644_473_600;

// ============================================================================
// Startup Data Model & Boot-Impact Scoring
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartupSource {
    HkcuRun,
    HkcuRunOnce,
    HklmRun64,
    HklmRun32,
    UserStartupFolder,
    CommonStartupFolder,
    TaskSchedulerLogon,
    TaskSchedulerBoot,
}

impl StartupSource {
    pub const fn label(self) -> &'static str {
        match self {
            Self::HkcuRun => "HKCU Run",
            Self::HkcuRunOnce => "HKCU RunOnce",
            Self::HklmRun64 => "HKLM Run (64-bit)",
            Self::HklmRun32 => "HKLM Run (32-bit)",
            Self::UserStartupFolder => "User Startup Folder",
            Self::CommonStartupFolder => "All-Users Startup Folder",
            Self::TaskSchedulerLogon => "Task Scheduler (Logon)",
            Self::TaskSchedulerBoot => "Task Scheduler (Boot)",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartupState {
    #[default]
    Enabled,
    Delayed60s,
    Disabled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BootImpact {
    Low,
    Medium,
    High,
}

impl BootImpact {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Low => "Low Impact",
            Self::Medium => "Medium Impact",
            Self::High => "High Impact",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootImpactScore {
    pub impact: BootImpact,
    pub score: u8,
    pub estimated_delay_ms: u32,
    pub estimated_ram_mb: u32,
    pub reasons: Vec<String>,
}

/// Discovered Windows auto-starting application or scheduled task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartupEntry {
    pub id: String,
    pub name: String,
    pub command: String,
    pub executable_path: Option<PathBuf>,
    pub source: StartupSource,
    pub state: StartupState,
    pub impact: BootImpactScore,
    pub binary_size_bytes: Option<u64>,
}

impl StartupEntry {
    pub fn build(
        name: impl Into<String>,
        command: impl Into<String>,
        source: StartupSource,
        state: StartupState,
    ) -> Self {
        let name = name.into();
        let command = command.into();
        let executable_path = extract_executable_path(&command);
        let binary_size_bytes = executable_path
            .as_ref()
            .and_then(|p| fs::metadata(p).ok())
            .filter(|m| m.is_file())
            .map(|m| m.len());
        let impact = score_boot_impact(&name, &command, source, binary_size_bytes);
        let id = format!("{:?}:{}", source, name.to_ascii_lowercase());
        Self {
            id,
            name,
            command,
            executable_path,
            source,
            state,
            impact,
            binary_size_bytes,
        }
    }
}

/// Heuristic boot-impact scorer producing `Low` / `Medium` / `High` ratings plus delay & RAM estimates.
pub fn score_boot_impact(
    name: &str,
    command: &str,
    source: StartupSource,
    binary_size_bytes: Option<u64>,
) -> BootImpactScore {
    let hay = format!("{} {}", name, command).to_ascii_lowercase();
    let mut score: i32 = 15;
    let mut ram_mb: u32 = 24;
    let mut reasons = Vec::new();

    // Known lightweight native utilities
    if hay.contains("glint") || hay.contains("everything.exe") || hay.contains("autohotkey") {
        score -= 10;
        ram_mb = 18;
        reasons.push("Lightweight native binary".into());
    }

    // Known heavy Electron / CEF / Chromium / gaming / creative / vendor suites
    let high_weight_signatures = [
        ("adobe", "Adobe background suite / updater", 45, 220),
        ("creative cloud", "Adobe Creative Cloud runtime", 50, 280),
        ("teams", "Microsoft Teams web runtime", 50, 340),
        ("discord", "Discord Electron client", 45, 290),
        ("slack", "Slack Electron client", 45, 260),
        ("spotify", "Spotify CEF client", 40, 210),
        ("steam", "Steam client & webhelper", 42, 260),
        (
            "epicgameslauncher",
            "Epic Games Unreal/CEF launcher",
            48,
            320,
        ),
        ("battle.net", "Battle.net launcher", 42, 220),
        ("docker desktop", "Docker Desktop VM/daemon", 55, 650),
        ("armourycrate", "Vendor RGB/hardware bloat service", 48, 240),
        ("icue", "Corsair iCUE telemetry suite", 48, 260),
        ("razer", "Razer Synapse suite", 46, 230),
        ("lghub", "Logitech G HUB suite", 44, 210),
        ("onedrive", "Cloud sync indexer", 32, 140),
        ("dropbox", "Cloud sync client", 34, 160),
        ("chrome", "Browser background process", 36, 190),
        ("msedge", "Edge WebView/browser prelaunch", 34, 175),
        ("electron", "Electron desktop runtime", 42, 240),
    ];

    for (needle, reason, pts, est_ram) in high_weight_signatures {
        if hay.contains(needle) {
            score += pts;
            ram_mb = ram_mb.max(est_ram);
            reasons.push(reason.to_owned());
            break;
        }
    }

    // Medium-impact updaters & background helpers
    if reasons.is_empty()
        && (hay.contains("update")
            || hay.contains("updater")
            || hay.contains("helper")
            || hay.contains("telemetry")
            || hay.contains("tray")
            || hay.contains("sync"))
    {
        score += 24;
        ram_mb = ram_mb.max(85);
        reasons.push("Background updater or sync helper".into());
    }

    // Source trigger weight
    if matches!(
        source,
        StartupSource::TaskSchedulerBoot | StartupSource::HklmRun64 | StartupSource::HklmRun32
    ) {
        score += 10;
        reasons.push("Machine-wide early boot/logon trigger".into());
    }

    // Executable size weight
    if let Some(bytes) = binary_size_bytes {
        if bytes >= 50 * 1024 * 1024 {
            score += 22;
            ram_mb = ram_mb.max(220);
            reasons.push("Large executable (>=50 MB)".into());
        } else if bytes >= 10 * 1024 * 1024 {
            score += 12;
            ram_mb = ram_mb.max(110);
            reasons.push("Medium executable (>=10 MB)".into());
        }
    }

    let clamped = score.clamp(5, 100) as u8;
    let impact = if clamped >= 60 {
        BootImpact::High
    } else if clamped >= 32 {
        BootImpact::Medium
    } else {
        BootImpact::Low
    };
    let estimated_delay_ms = u32::from(clamped) * 35;

    if reasons.is_empty() {
        reasons.push("Standard user-session startup item".into());
    }

    BootImpactScore {
        impact,
        score: clamped,
        estimated_delay_ms,
        estimated_ram_mb: ram_mb,
        reasons,
    }
}

/// Extracts the executable path from a Windows command line (quoted or unquoted).
pub fn extract_executable_path(command: &str) -> Option<PathBuf> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return None;
    }
    let raw = if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split('"').next().unwrap_or("")
    } else {
        // Handle unquoted paths with spaces up to `.exe` / `.lnk` / `.bat` / `.cmd` / `.ps1`.
        let lower = trimmed.to_ascii_lowercase();
        let mut found = None;
        for ext in [".exe", ".lnk", ".bat", ".cmd", ".vbs", ".ps1"] {
            if let Some(idx) = lower.find(ext) {
                found = Some(&trimmed[..idx + ext.len()]);
                break;
            }
        }
        found.unwrap_or_else(|| trimmed.split_whitespace().next().unwrap_or(""))
    };
    let expanded = expand_simple_env_vars(raw.trim());
    if expanded.is_empty() {
        None
    } else {
        Some(PathBuf::from(expanded))
    }
}

fn expand_simple_env_vars(input: &str) -> String {
    let mut out = input.to_owned();
    for var in [
        "LOCALAPPDATA",
        "APPDATA",
        "PROGRAMFILES",
        "PROGRAMFILES(X86)",
        "SYSTEMROOT",
        "USERPROFILE",
    ] {
        let token = format!("%{var}%");
        if out.to_ascii_uppercase().contains(&token) {
            if let Ok(val) = std::env::var(var) {
                out = replace_ascii_case_insensitive(&out, &token, &val);
            }
        }
    }
    out
}

fn replace_ascii_case_insensitive(haystack: &str, needle: &str, replacement: &str) -> String {
    let mut result = String::with_capacity(haystack.len());
    let hay_lower = haystack.to_ascii_lowercase();
    let needle_lower = needle.to_ascii_lowercase();
    let mut pos = 0usize;
    while let Some(rel) = hay_lower[pos..].find(&needle_lower) {
        let abs = pos + rel;
        result.push_str(&haystack[pos..abs]);
        result.push_str(replacement);
        pos = abs + needle.len();
    }
    result.push_str(&haystack[pos..]);
    result
}

// ============================================================================
// StartupApproved Binary Codec & Native Win32 Registry / Folder / Task Scanners
// ============================================================================

/// Decodes Windows' 12-byte `StartupApproved` binary entry (`even` first byte => enabled, `odd` => disabled).
pub fn decode_startup_approved_enabled(bytes: &[u8]) -> Option<bool> {
    let first = *bytes.first()?;
    Some((first & 0x01) == 0)
}

/// Encodes a Windows-compatible 12-byte `StartupApproved` `REG_BINARY` value.
pub fn encode_startup_approved_bytes(enabled: bool, unix_secs: u64) -> [u8; 12] {
    let mut out = [0u8; 12];
    if enabled {
        out[0] = 0x02;
    } else {
        out[0] = 0x03;
        let filetime = unix_secs
            .saturating_add(WINDOWS_EPOCH_OFFSET_SECS)
            .saturating_mul(10_000_000);
        out[4..12].copy_from_slice(&filetime.to_le_bytes());
    }
    out
}

/// Writes an enable/disable toggle into `HKCU\...\Explorer\StartupApproved\Run`.
pub fn apply_hkcu_startup_approved(value_name: &str, enabled: bool) -> Result<(), String> {
    let subkey = HSTRING::from(STARTUP_APPROVED_RUN_SUBKEY);
    let val_name = HSTRING::from(value_name);
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let data = encode_startup_approved_bytes(enabled, now_secs);

    unsafe {
        let mut hkey = HKEY::default();
        let status = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &subkey,
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE | KEY_READ,
            None,
            &mut hkey,
            None,
        );
        if status != ERROR_SUCCESS {
            return Err(format!(
                "RegCreateKeyExW StartupApproved failed: {status:?}"
            ));
        }
        let set_status = RegSetValueExW(hkey, &val_name, None, REG_BINARY, Some(&data));
        let _ = RegCloseKey(hkey);
        if set_status != ERROR_SUCCESS {
            return Err(format!(
                "RegSetValueExW StartupApproved failed: {set_status:?}"
            ));
        }
    }
    Ok(())
}

// Only the standard user Run records are editable here. A missing approval
// means Windows uses its enabled default. Leave managed or unknown formats
// to Settings instead of overwriting them.
fn standard_approval(data: &[u8]) -> Result<bool, String> {
    match data {
        [value @ (2 | 3), 0, 0, 0, ..] if data.len() == 12 => Ok(*value == 2),
        _ => Err("Unrecognized startup policy. Use Windows Startup Apps.".into()),
    }
}

#[cfg(test)]
#[test]
fn editable_approval_requires_a_standard_run_record() {
    let mut record = encode_startup_approved_bytes(false, 1);
    assert_eq!(standard_approval(&record), Ok(false));
    assert_eq!(
        standard_approval(&encode_startup_approved_bytes(true, 1)),
        Ok(true)
    );
    assert!(standard_approval(&record[..4]).is_err());
    record[0] = 7;
    assert!(standard_approval(&record).is_err());
}

fn user_run_enabled(name: &str) -> Result<bool, String> {
    let mut data = [0u8; 12];
    let mut len = data.len() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(STARTUP_APPROVED_RUN_SUBKEY),
            &HSTRING::from(name),
            RRF_RT_REG_BINARY,
            None,
            Some(data.as_mut_ptr().cast()),
            Some(&mut len),
        )
    };
    match status {
        ERROR_FILE_NOT_FOUND => Ok(true),
        ERROR_SUCCESS => standard_approval(&data[..len as usize]),
        _ => Err("Could not read startup policy. Use Windows Startup Apps.".into()),
    }
}

fn toggle_verified(entry: &StartupEntry, enable: bool) -> Result<(), String> {
    if entry.source != StartupSource::HkcuRun
        || entry.name.is_empty()
        || entry.state == StartupState::Delayed60s
    {
        return Err("Manage this source in Windows.".into());
    }
    let current = read_run_registry_values(HKEY_CURRENT_USER, RUN_SUBKEY, 0);
    if !current
        .iter()
        .any(|(name, cmd)| name == &entry.name && cmd == &entry.command)
        || user_run_enabled(&entry.name)? != (entry.state == StartupState::Enabled)
    {
        return Err("Startup entry changed. Rescan before editing.".into());
    }
    apply_hkcu_startup_approved(&entry.name, enable)?;
    if user_run_enabled(&entry.name)? != enable {
        return Err("Windows did not confirm the startup change. Rescan.".into());
    }
    Ok(())
}

/// Enumerates live startup items across Registry Run keys, StartupApproved states, Shell Startup
/// folders, and Windows Task Scheduler logon/boot tasks.
pub fn enumerate_startup_entries_live(include_task_scheduler: bool) -> Vec<StartupEntry> {
    let hkcu_run_approved =
        read_startup_approved_map(HKEY_CURRENT_USER, STARTUP_APPROVED_RUN_SUBKEY, 0);
    let hklm_run_approved = read_startup_approved_map(
        HKEY_LOCAL_MACHINE,
        STARTUP_APPROVED_RUN_SUBKEY,
        KEY_WOW64_64KEY.0,
    );
    let hkcu_folder_approved =
        read_startup_approved_map(HKEY_CURRENT_USER, STARTUP_APPROVED_FOLDER_SUBKEY, 0);
    let hklm_folder_approved = read_startup_approved_map(
        HKEY_LOCAL_MACHINE,
        STARTUP_APPROVED_FOLDER_SUBKEY,
        KEY_WOW64_64KEY.0,
    );

    let mut entries = Vec::new();

    for (name, cmd) in read_run_registry_values(HKEY_CURRENT_USER, RUN_SUBKEY, 0) {
        let state = approved_to_state(&hkcu_run_approved, &name);
        entries.push(StartupEntry::build(
            name,
            cmd,
            StartupSource::HkcuRun,
            state,
        ));
    }
    for (name, cmd) in read_run_registry_values(HKEY_CURRENT_USER, RUN_ONCE_SUBKEY, 0) {
        entries.push(StartupEntry::build(
            name,
            cmd,
            StartupSource::HkcuRunOnce,
            StartupState::Enabled,
        ));
    }
    for (name, cmd) in read_run_registry_values(HKEY_LOCAL_MACHINE, RUN_SUBKEY, KEY_WOW64_64KEY.0) {
        let state = approved_to_state(&hklm_run_approved, &name);
        entries.push(StartupEntry::build(
            name,
            cmd,
            StartupSource::HklmRun64,
            state,
        ));
    }
    for (name, cmd) in read_run_registry_values(HKEY_LOCAL_MACHINE, RUN_SUBKEY, KEY_WOW64_32KEY.0) {
        let state = approved_to_state(&hklm_run_approved, &name);
        entries.push(StartupEntry::build(
            name,
            cmd,
            StartupSource::HklmRun32,
            state,
        ));
    }

    // Shell Startup folders (User + All Users)
    let user_startup = PathBuf::from(shell::folder(&FOLDERID_Startup));
    entries.extend(scan_startup_folder(
        &user_startup,
        StartupSource::UserStartupFolder,
        &hkcu_folder_approved,
    ));
    let common_startup = PathBuf::from(shell::folder(&FOLDERID_CommonStartup));
    entries.extend(scan_startup_folder(
        &common_startup,
        StartupSource::CommonStartupFolder,
        &hklm_folder_approved,
    ));

    if include_task_scheduler {
        entries.extend(enumerate_logon_scheduled_tasks());
    }

    entries.sort_by(|a, b| {
        b.impact.score.cmp(&a.impact.score).then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        })
    });
    entries
}

fn approved_to_state(map: &HashMap<String, bool>, name: &str) -> StartupState {
    match map.get(&name.to_ascii_lowercase()).copied() {
        Some(false) => StartupState::Disabled,
        _ => StartupState::Enabled,
    }
}

/// Reads all `REG_SZ` / `REG_EXPAND_SZ` values from a Run registry hive/subkey.
pub fn read_run_registry_values(hive: HKEY, subkey: &str, wow_flags: u32) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let wide_subkey = HSTRING::from(subkey);
    unsafe {
        let mut hkey = HKEY::default();
        let access = windows::Win32::System::Registry::REG_SAM_FLAGS(KEY_READ.0 | wow_flags);
        if RegOpenKeyExW(hive, &wide_subkey, None, access, &mut hkey) != ERROR_SUCCESS {
            return out;
        }
        let mut index = 0u32;
        let mut name_buf = vec![0u16; 512];
        let mut data_buf = vec![0u8; 4096];
        loop {
            let mut name_len = name_buf.len() as u32;
            let mut data_len = data_buf.len() as u32;
            let mut val_type = REG_VALUE_TYPE::default();
            let status = RegEnumValueW(
                hkey,
                index,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut val_type.0),
                Some(data_buf.as_mut_ptr()),
                Some(&mut data_len),
            );
            if status == ERROR_NO_MORE_ITEMS {
                break;
            }
            index += 1;
            if status != ERROR_SUCCESS {
                continue;
            }
            if val_type != REG_SZ && val_type != REG_EXPAND_SZ {
                continue;
            }
            let name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            let cmd = decode_utf16_reg_string(&data_buf[..data_len as usize]);
            if !name.trim().is_empty() && !cmd.trim().is_empty() {
                out.push((name, cmd));
            }
        }
        let _ = RegCloseKey(hkey);
    }
    out
}

fn read_startup_approved_map(hive: HKEY, subkey: &str, wow_flags: u32) -> HashMap<String, bool> {
    let mut out = HashMap::new();
    let wide_subkey = HSTRING::from(subkey);
    unsafe {
        let mut hkey = HKEY::default();
        let access = windows::Win32::System::Registry::REG_SAM_FLAGS(KEY_READ.0 | wow_flags);
        if RegOpenKeyExW(hive, &wide_subkey, None, access, &mut hkey) != ERROR_SUCCESS {
            return out;
        }
        let mut index = 0u32;
        let mut name_buf = vec![0u16; 512];
        let mut data_buf = vec![0u8; 64];
        loop {
            let mut name_len = name_buf.len() as u32;
            let mut data_len = data_buf.len() as u32;
            let mut val_type = REG_VALUE_TYPE::default();
            let status = RegEnumValueW(
                hkey,
                index,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut val_type.0),
                Some(data_buf.as_mut_ptr()),
                Some(&mut data_len),
            );
            if status == ERROR_NO_MORE_ITEMS {
                break;
            }
            index += 1;
            if status == ERROR_SUCCESS && val_type == REG_BINARY {
                let name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
                if let Some(enabled) =
                    decode_startup_approved_enabled(&data_buf[..data_len as usize])
                {
                    out.insert(name.to_ascii_lowercase(), enabled);
                }
            }
        }
        let _ = RegCloseKey(hkey);
    }
    out
}

fn decode_utf16_reg_string(bytes: &[u8]) -> String {
    let mut units = Vec::with_capacity(bytes.len() / 2);
    for &pair in bytes.as_chunks::<2>().0 {
        let u = u16::from_le_bytes(pair);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    String::from_utf16_lossy(&units)
}

fn scan_startup_folder(
    dir: &Path,
    source: StartupSource,
    approved: &HashMap<String, bool>,
) -> Vec<StartupEntry> {
    let Ok(read) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in read.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(file_name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if file_name.eq_ignore_ascii_case("desktop.ini") {
            continue;
        }
        let state = approved_to_state(approved, file_name);
        let display = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(file_name)
            .to_owned();
        out.push(StartupEntry::build(
            display,
            path.to_string_lossy().into_owned(),
            source,
            state,
        ));
    }
    out
}

/// Enumerates third-party / root Windows Task Scheduler logon & boot tasks via `ITaskService`.
pub fn enumerate_logon_scheduled_tasks() -> Vec<StartupEntry> {
    let _com = super::ComGuard::init_mta();
    let mut out = Vec::new();
    unsafe {
        let Ok(service): windows::core::Result<ITaskService> =
            CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)
        else {
            return out;
        };
        if service
            .Connect(
                &VARIANT::default(),
                &VARIANT::default(),
                &VARIANT::default(),
                &VARIANT::default(),
            )
            .is_err()
        {
            return out;
        }
        if let Ok(root) = service.GetFolder(&BSTR::from("\\")) {
            collect_tasks_in_folder(&root, 0, &mut out);
        }
    }
    out
}

unsafe fn collect_tasks_in_folder(folder: &ITaskFolder, depth: usize, out: &mut Vec<StartupEntry>) {
    if depth > 2 || out.len() >= 128 {
        return;
    }
    if let Ok(tasks) = folder.GetTasks(TASK_ENUM_HIDDEN.0) {
        if let Ok(count) = tasks.Count() {
            for idx in 1..=count {
                if out.len() >= 128 {
                    break;
                }
                let Ok(task) = tasks.get_Item(&VARIANT::from(idx)) else {
                    continue;
                };
                let Ok(def) = task.Definition() else {
                    continue;
                };
                let Ok(triggers) = def.Triggers() else {
                    continue;
                };
                let mut trigger_count = 0i32;
                let _ = triggers.Count(&mut trigger_count);
                let mut source = None;
                for t_idx in 1..=trigger_count {
                    if let Ok(tr) = triggers.get_Item(t_idx) {
                        let mut tt = TASK_TRIGGER_TYPE2::default();
                        if tr.Type(&mut tt).is_ok() {
                            if tt == TASK_TRIGGER_LOGON {
                                source = Some(StartupSource::TaskSchedulerLogon);
                                break;
                            } else if tt == TASK_TRIGGER_BOOT {
                                source = Some(StartupSource::TaskSchedulerBoot);
                                break;
                            }
                        }
                    }
                }
                let Some(src) = source else {
                    continue;
                };

                let name = task
                    .Name()
                    .map(|b| b.to_string())
                    .unwrap_or_else(|_| "Scheduled Task".to_owned());
                let enabled = task.Enabled().map(|v| v.as_bool()).unwrap_or(true);
                let command = extract_task_exec_command(&def).unwrap_or_else(|| name.clone());
                let state = if enabled {
                    StartupState::Enabled
                } else {
                    StartupState::Disabled
                };
                out.push(StartupEntry::build(name, command, src, state));
            }
        }
    }

    if let Ok(subfolders) = folder.GetFolders(0) {
        if let Ok(count) = subfolders.Count() {
            for idx in 1..=count {
                if let Ok(sub) = subfolders.get_Item(&VARIANT::from(idx)) {
                    let sub_name = sub.Name().map(|b| b.to_string()).unwrap_or_default();
                    // Skip core Windows OS inbox tasks so Smart Start focuses on user/third-party apps.
                    if sub_name.eq_ignore_ascii_case("Microsoft") {
                        continue;
                    }
                    collect_tasks_in_folder(&sub, depth + 1, out);
                }
            }
        }
    }
}

unsafe fn extract_task_exec_command(
    def: &windows::Win32::System::TaskScheduler::ITaskDefinition,
) -> Option<String> {
    let actions = def.Actions().ok()?;
    let mut count = 0i32;
    actions.Count(&mut count).ok()?;
    for idx in 1..=count {
        if let Ok(action) = actions.get_Item(idx) {
            if let Ok(exec) = action.cast::<IExecAction>() {
                let mut path_bstr = BSTR::new();
                exec.Path(&mut path_bstr).ok()?;
                let path = path_bstr.to_string();
                let mut args_bstr = BSTR::new();
                let args = if exec.Arguments(&mut args_bstr).is_ok() {
                    args_bstr.to_string()
                } else {
                    String::new()
                };
                if args.trim().is_empty() {
                    return Some(path);
                }
                return Some(format!("{path} {args}"));
            }
        }
    }
    None
}

// ============================================================================
// Watchdog Alert Engine & Real RegNotifyChangeKeyValue Event Thread
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchdogDecision {
    Pending,
    Allowed,
    Blocked,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewStartupAlert {
    pub id: String,
    pub entry: StartupEntry,
    pub detected_at_ms: u64,
    pub decision: WatchdogDecision,
}

impl NewStartupAlert {
    /// Projects a Dynamic Pill watchdog notice (`<App> added itself to Startup · Allow / Block`).
    pub fn to_live_activity(&self) -> LiveActivityFrame {
        LiveActivityFrame {
            id: format!("startup-watchdog-{}", self.id),
            title: format!("{} added itself to Startup", self.entry.name),
            subtitle: Some(format!(
                "{} · [Allow] [Block]",
                self.entry.impact.impact.label()
            )),
            progress: None,
            accent_argb: Some(ACCENT_WATCHDOG_AMBER),
            priority: 76,
            expires_in_secs: Some(20),
        }
    }
}

/// Pure snapshot diff detecting any newly registered startup items between `baseline` and `current`.
pub fn diff_new_startup_entries(
    baseline: &[StartupEntry],
    current: &[StartupEntry],
    now_ms: u64,
) -> Vec<NewStartupAlert> {
    let known: HashSet<&str> = baseline.iter().map(|e| e.id.as_str()).collect();
    current
        .iter()
        .filter(|e| !known.contains(e.id.as_str()))
        .map(|entry| NewStartupAlert {
            id: entry.id.clone(),
            entry: entry.clone(),
            detected_at_ms: now_ms,
            decision: WatchdogDecision::Pending,
        })
        .collect()
}

/// Event-driven Win32 Registry watchdog using `RegNotifyChangeKeyValue` on `HKCU\...\Run` (0% polling!).
pub struct StartupRegistryWatcher {
    stop_flag: Arc<AtomicBool>,
    change_counter: Arc<AtomicU64>,
    stop_event_raw: isize,
    join: Option<JoinHandle<()>>,
}

impl StartupRegistryWatcher {
    /// Starts watching `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` for any newly added
    /// or modified startup values without polling.
    pub fn start_hkcu_run() -> io::Result<Self> {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let change_counter = Arc::new(AtomicU64::new(0));
        let stop_event = unsafe { CreateEventW(None, true, false, None) }
            .map_err(|e| io::Error::other(e.to_string()))?;
        let stop_event_raw = stop_event.0 as isize;

        let thread_stop = Arc::clone(&stop_flag);
        let thread_counter = Arc::clone(&change_counter);
        let join = thread::Builder::new()
            .name("glint-startup-watchdog".into())
            .spawn(move || {
                watch_run_key_loop(stop_event_raw, &thread_stop, &thread_counter);
            })?;

        Ok(Self {
            stop_flag,
            change_counter,
            stop_event_raw,
            join: Some(join),
        })
    }

    /// Monotonic counter incremented each time `RegNotifyChangeKeyValue` fires on `HKCU\...\Run`.
    pub fn change_count(&self) -> u64 {
        self.change_counter.load(Ordering::Acquire)
    }

    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        if !self.stop_flag.swap(true, Ordering::SeqCst) && self.stop_event_raw != 0 {
            let h = HANDLE(self.stop_event_raw as *mut core::ffi::c_void);
            let _ = unsafe { SetEvent(h) };
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        if self.stop_event_raw != 0 {
            let h = HANDLE(self.stop_event_raw as *mut core::ffi::c_void);
            let _ = unsafe { CloseHandle(h) };
            self.stop_event_raw = 0;
        }
    }
}

impl Drop for StartupRegistryWatcher {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

fn watch_run_key_loop(stop_event_raw: isize, stop: &AtomicBool, counter: &AtomicU64) {
    let subkey = HSTRING::from(RUN_SUBKEY);
    let mut hkey = HKEY::default();
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            &subkey,
            None,
            KEY_NOTIFY | KEY_READ,
            &mut hkey,
        )
    } != ERROR_SUCCESS
    {
        return;
    }
    let Ok(notify_event) = (unsafe { CreateEventW(None, true, false, None) }) else {
        let _ = unsafe { RegCloseKey(hkey) };
        return;
    };
    let stop_event = HANDLE(stop_event_raw as *mut core::ffi::c_void);
    let handles = [stop_event, notify_event];

    while !stop.load(Ordering::Acquire) {
        let _ = unsafe { ResetEvent(notify_event) };
        let reg_status = unsafe {
            RegNotifyChangeKeyValue(
                hkey,
                false,
                REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_CHANGE_NAME,
                Some(notify_event),
                true,
            )
        };
        if reg_status != ERROR_SUCCESS {
            break;
        }
        let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
        if wait == WAIT_OBJECT_0 || stop.load(Ordering::Acquire) {
            break;
        }
        if wait.0 == WAIT_OBJECT_0.0 + 1 {
            counter.fetch_add(1, Ordering::AcqRel);
        }
    }

    let _ = unsafe { CloseHandle(notify_event) };
    let _ = unsafe { RegCloseKey(hkey) };
}

// ============================================================================
// Persistent Policy Store & Smart Start Auditor Controller
// ============================================================================

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmartStartPolicyStore {
    #[serde(default)]
    pub states: BTreeMap<String, StartupState>,
}

impl SmartStartPolicyStore {
    pub fn storage_path() -> PathBuf {
        shell::data_file(POLICY_FILENAME)
    }

    pub fn load_from(path: &Path) -> io::Result<Self> {
        let raw = fs::read_to_string(path)?;
        serde_json::from_str(&raw).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let Some(parent) = path.parent() else {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid path"));
        };
        fs::create_dir_all(parent)?;
        let mut nonce = [0u8; 8];
        let _ = getrandom::fill(&mut nonce);
        let tmp = parent.join(format!(
            "{POLICY_FILENAME}.{}.{:016x}.tmp",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));
        fs::write(&tmp, json.as_bytes())?;
        if fs::rename(&tmp, path).is_ok() {
            return Ok(());
        }
        let res = fs::write(path, json.as_bytes());
        let _ = fs::remove_file(&tmp);
        res
    }
}

/// Stateful controller for #34 Smart Start — Startup App & Background Bloat Auditor.
#[derive(Clone, Debug, Default)]
pub struct StartupAuditor {
    entries: Vec<StartupEntry>,
    baseline: Vec<StartupEntry>,
    alerts: Vec<NewStartupAlert>,
    pub policy: SmartStartPolicyStore,
}

impl StartupAuditor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn entries(&self) -> &[StartupEntry] {
        &self.entries
    }

    pub fn alerts(&self) -> &[NewStartupAlert] {
        &self.alerts
    }

    pub fn pending_alerts(&self) -> Vec<&NewStartupAlert> {
        self.alerts
            .iter()
            .filter(|a| a.decision == WatchdogDecision::Pending)
            .collect()
    }

    /// Scans live Windows startup locations, applies saved `Delayed60s` policy overrides, and
    /// detects any new startup items compared against the previous baseline.
    pub fn scan_live(&mut self, include_task_scheduler: bool, now_ms: u64) -> Vec<NewStartupAlert> {
        let fresh = enumerate_startup_entries_live(include_task_scheduler);
        self.ingest_snapshot(fresh, now_ms)
    }

    /// Ingests an enumerated startup snapshot, returning newly detected watchdog alerts.
    pub fn ingest_snapshot(
        &mut self,
        mut fresh: Vec<StartupEntry>,
        now_ms: u64,
    ) -> Vec<NewStartupAlert> {
        for entry in &mut fresh {
            if let Some(&saved) = self.policy.states.get(&entry.id) {
                if saved == StartupState::Delayed60s {
                    entry.state = StartupState::Delayed60s;
                }
            }
        }
        let new_alerts = if self.baseline.is_empty() {
            self.baseline = fresh.clone();
            Vec::new()
        } else {
            let alerts = diff_new_startup_entries(&self.baseline, &fresh, now_ms);
            self.alerts.extend(alerts.clone());
            self.baseline = fresh.clone();
            alerts
        };
        self.entries = fresh;
        new_alerts
    }

    /// Changes an entry's state (`Enabled` / `Delayed60s` / `Disabled`). When `execute_win32` is
    /// true and the entry belongs to `HKCU\...\Run`, updates Windows `StartupApproved\Run`.
    pub fn set_entry_state(
        &mut self,
        id: &str,
        state: StartupState,
        execute_win32: bool,
    ) -> Result<StartupEntry, String> {
        let index = self
            .entries
            .iter()
            .position(|e| e.id == id)
            .or_else(|| {
                if execute_win32 {
                    return None;
                }
                self.entries
                    .iter()
                    .position(|e| e.id.eq_ignore_ascii_case(id) || e.name.eq_ignore_ascii_case(id))
            })
            .ok_or_else(|| format!("startup entry `{id}` not found"))?;
        let entry = &mut self.entries[index];
        if execute_win32 {
            if state == StartupState::Delayed60s {
                return Err("Delayed startup is unavailable.".into());
            }
            toggle_verified(entry, state == StartupState::Enabled)?;
        }
        entry.state = state;
        self.policy.states.insert(entry.id.clone(), state);
        Ok(entry.clone())
    }

    /// Resolves a pending watchdog alert (`Allow` or `Block`).
    pub fn resolve_alert(
        &mut self,
        alert_id: &str,
        allow: bool,
        execute_win32: bool,
    ) -> Result<WatchdogDecision, String> {
        let alert = self
            .alerts
            .iter_mut()
            .find(|a| {
                a.id.eq_ignore_ascii_case(alert_id) || a.entry.name.eq_ignore_ascii_case(alert_id)
            })
            .ok_or_else(|| format!("watchdog alert `{alert_id}` not found"))?;
        let decision = if allow {
            WatchdogDecision::Allowed
        } else {
            WatchdogDecision::Blocked
        };
        let entry_id = alert.entry.id.clone();
        let resolved_id = alert.id.clone();
        if !allow {
            self.set_entry_state(&entry_id, StartupState::Disabled, execute_win32)?;
        }
        if let Some(alert) = self.alerts.iter_mut().find(|a| a.id == resolved_id) {
            alert.decision = decision;
        }
        Ok(decision)
    }

    pub fn high_impact_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.state == StartupState::Enabled && e.impact.impact == BootImpact::High)
            .count()
    }

    pub fn total_estimated_boot_delay_ms(&self) -> u32 {
        self.entries
            .iter()
            .filter(|e| e.state == StartupState::Enabled)
            .map(|e| e.impact.estimated_delay_ms)
            .sum()
    }

    pub fn latest_pending_alert_pill(&self) -> Option<LiveActivityFrame> {
        self.alerts
            .iter()
            .rev()
            .find(|a| a.decision == WatchdogDecision::Pending)
            .map(NewStartupAlert::to_live_activity)
    }

    pub fn layout(&self, metrics: &ResponsiveMetrics) -> StartupAuditPanelLayout {
        StartupAuditPanelLayout::compute(metrics)
    }

    pub fn summary(&self) -> String {
        format!(
            "{} startup app(s) · {} high-impact · {} alert(s)",
            self.entries.len(),
            self.high_impact_count(),
            self.pending_alerts().len()
        )
    }
}

/// Responsive Nightfall Startup Guard panel layout across all 9 resolution/DPI profiles.
#[derive(Clone, Debug, PartialEq)]
pub struct StartupAuditPanelLayout {
    pub panel: Box2,
    pub header: Box2,
    pub summary_strip: Box2,
    pub list_viewport: Box2,
    pub corner_radius: f32,
}

impl StartupAuditPanelLayout {
    pub fn compute(metrics: &ResponsiveMetrics) -> Self {
        let panel = metrics.centered_overlay(metrics.studio_panel_w, metrics.studio_panel_h);
        let pad = 16.0;
        let inner_x = panel.x + pad;
        let inner_w = (panel.w - pad * 2.0).max(120.0);
        let header_h = 44.0;
        let summary_h = 40.0;
        let gap = 10.0;

        let header = b(inner_x, panel.y + pad, inner_w, header_h);
        let summary_strip = b(inner_x, header.y + header_h + gap, inner_w, summary_h);
        let list_y = summary_strip.y + summary_h + gap;
        let list_h = (panel.y + panel.h - pad - list_y).max(60.0);
        let list_viewport = b(inner_x, list_y, inner_w, list_h);

        Self {
            panel,
            header,
            summary_strip,
            list_viewport,
            corner_radius: 24.0,
        }
    }
}
