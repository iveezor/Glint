//! Feature #43: Native App Uninstaller & Leftover AppData Cleaner.
//!
//! Pure native Rust + Win32/WinRT implementation:
//! - Real Win32 `Uninstall` Registry hive scanner (`HKLM` 64-bit, `HKLM` WOW6432Node 32-bit, `HKCU`).
//! - Real WinRT `Windows.Management.Deployment::PackageManager` MSIX package enumerator.
//! - Safe user-space `%APPDATA%` / `%LOCALAPPDATA%` leftover directory matcher with strict
//!   protected-system-path denylist (never touches `Windows`, `Microsoft`, `Glint`, `Credentials`,
//!   `Crypto`, `Protect`, `Vault`, `Packages`, reparse points/junctions, drive roots, or AppData roots).
//! - Iterative, reparse-safe exact reclaimable byte calculator.
//! - 100% undoable Recycle Bin deletion via Win32 `SHFileOperationW`
//!   (`FO_DELETE | FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI`).

use crate::{
    paint::{b, Box2},
    shell,
    suite::continuity::pocket::format_bytes,
    theme_studio::ResponsiveMetrics,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    ffi::OsStr,
    fs,
    os::windows::{ffi::OsStrExt, fs::MetadataExt},
    path::{Component, Path, PathBuf},
    ptr::null_mut,
};
use windows::{
    core::{HSTRING, PCWSTR, PWSTR},
    Management::Deployment::PackageManager,
    Win32::{
        Foundation::{ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HWND},
        System::Registry::{
            RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
            HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY, REG_DWORD,
            REG_EXPAND_SZ, REG_SAM_FLAGS, REG_SZ, REG_VALUE_TYPE,
        },
        UI::Shell::{
            FOLDERID_LocalAppData, FOLDERID_RoamingAppData, SHFileOperationW, FOF_ALLOWUNDO,
            FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE, SHFILEOPSTRUCTW,
        },
    },
};

pub const UNINSTALL_SUBKEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
const MAX_DIR_WALK_DEPTH: usize = 64;

/// Strictly protected path segments that Glint App Cleaner will NEVER allow selecting or deleting.
pub const PROTECTED_SEGMENTS: &[&str] = &[
    "windows",
    "microsoft",
    "glint",
    "credentials",
    "crypto",
    "protect",
    "systemcertificates",
    "vault",
    "packages",
    "identities",
    "connecteddevicesplatform",
    "comms",
    "d3dscache",
    "elevateddiagnostics",
    "history",
    "inetcache",
    "inetcookies",
    "windowsapps",
    "system32",
    "syswow64",
    "winsxs",
    "system volume information",
    "recovery",
    "$recycle.bin",
    "boot",
    "perflogs",
    "nvidia",
    "intel",
    "amd",
    "fontcache",
    "tiledata",
    "crashdumps",
];

/// Generic publisher/app words excluded from token matching so leftovers are never over-matched.
const GENERIC_TOKENS: &[&str] = &[
    "inc",
    "llc",
    "ltd",
    "corp",
    "corporation",
    "company",
    "software",
    "technologies",
    "technology",
    "systems",
    "solutions",
    "studio",
    "studios",
    "labs",
    "app",
    "apps",
    "desktop",
    "client",
    "server",
    "windows",
    "microsoft",
    "glint",
    "updater",
    "update",
    "helper",
    "setup",
    "installer",
    "runtime",
    "redistributable",
    "driver",
    "tools",
    "tool",
    "edition",
    "pro",
    "free",
    "x64",
    "x86",
    "win64",
    "win32",
    "bit",
    "for",
    "the",
    "and",
];

// ============================================================================
// Installed App & Leftover Models
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppInstallSource {
    RegistryHklm64,
    RegistryHklm32,
    RegistryHkcu,
    MsixPackage,
}

impl AppInstallSource {
    pub const fn label(self) -> &'static str {
        match self {
            Self::RegistryHklm64 => "Win32 (64-bit)",
            Self::RegistryHklm32 => "Win32 (32-bit)",
            Self::RegistryHkcu => "Per-User Win32",
            Self::MsixPackage => "MSIX / Store",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledApp {
    pub id: String,
    pub display_name: String,
    pub publisher: String,
    pub version: String,
    pub source: AppInstallSource,
    pub install_location: Option<PathBuf>,
    pub uninstall_command: Option<String>,
    pub quiet_uninstall_command: Option<String>,
    pub estimated_size_bytes: u64,
    pub package_full_name: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeftoverRootKind {
    RoamingAppData,
    LocalAppData,
}

impl LeftoverRootKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::RoamingAppData => r"AppData\Roaming",
            Self::LocalAppData => r"AppData\Local",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirSizeReport {
    pub bytes: u64,
    pub file_count: usize,
    pub dir_count: usize,
    pub skipped_reparse_points: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftoverCandidate {
    pub path: PathBuf,
    pub root_kind: LeftoverRootKind,
    pub matched_token: String,
    pub size_bytes: u64,
    pub file_count: usize,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanUninstallPlan {
    pub app: InstalledApp,
    pub protected_app: bool,
    pub leftovers: Vec<LeftoverCandidate>,
    pub total_reclaimable_bytes: u64,
}

impl CleanUninstallPlan {
    pub fn selected_reclaimable_bytes(&self) -> u64 {
        self.leftovers
            .iter()
            .filter(|l| l.selected)
            .map(|l| l.size_bytes)
            .sum()
    }

    pub fn selected_paths(&self) -> Vec<PathBuf> {
        self.leftovers
            .iter()
            .filter(|l| l.selected)
            .map(|l| l.path.clone())
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecycleReport {
    pub recycled_paths: Vec<PathBuf>,
    pub blocked_paths: Vec<(PathBuf, String)>,
    pub bytes_reclaimed: u64,
    pub executed_win32: bool,
}

// ============================================================================
// Strict Protected-System-Path Denylist (Defense in Depth)
// ============================================================================

/// Returns `true` if `path` is protected and MUST NEVER be modified or recycled by App Cleaner.
///
/// Enforces:
/// - Rejects empty, relative, UNC (`\\server\share`), device (`\\?\`, `\\.\`), and `..` paths.
/// - Rejects drive roots (`C:\`), user profile roots (`C:\Users\alice`), and AppData roots
///   (`...\AppData`, `...\AppData\Roaming`, `...\AppData\Local`, `...\AppData\LocalLow`,
///   `...\AppData\Local\Temp`).
/// - Rejects any path containing protected system/vendor/credential/Glint segments (`Windows`,
///   `Microsoft`, `Glint`, `Credentials`, `Crypto`, `Protect`, `Vault`, `Packages`, etc.).
/// - Rejects symlinks and NTFS reparse points/junctions when present on disk.
pub fn is_protected_path(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return true;
    }
    // Block UNC and Win32 device namespace paths outright.
    if trimmed.starts_with(r"\\") || trimmed.starts_with("//") {
        return true;
    }
    // Block any path traversal components.
    for comp in path.components() {
        if matches!(comp, Component::ParentDir) {
            return true;
        }
    }
    if !path.is_absolute() {
        return true;
    }

    // Collect normal path segments in lowercase.
    let segments: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(os) => Some(os.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();

    // Must be at least 3 segments deep (e.g. `Users/<user>/...` is 2, so children under AppData are >= 4).
    if segments.len() < 3 {
        return true;
    }

    // Never allow deleting system top-level roots (`C:\Windows`, `C:\Program Files`, etc.).
    let top = segments[0].as_str();
    if matches!(
        top,
        "windows"
            | "program files"
            | "program files (x86)"
            | "programdata"
            | "recovery"
            | "boot"
            | "system volume information"
            | "$recycle.bin"
            | "perflogs"
    ) {
        return true;
    }

    // Never allow deleting AppData container roots themselves (`AppData`, `Roaming`, `Local`, `LocalLow`, `Temp`).
    if let Some(last) = segments.last() {
        if matches!(
            last.as_str(),
            "appdata"
                | "roaming"
                | "local"
                | "locallow"
                | "temp"
                | "low"
                | "users"
                | "desktop"
                | "documents"
                | "downloads"
                | "pictures"
                | "videos"
                | "music"
        ) {
            return true;
        }
    }

    // Check every segment against the protected denylist.
    for seg in &segments {
        if PROTECTED_SEGMENTS.iter().any(|&p| seg == p) {
            return true;
        }
        // Protect Windows/Microsoft-prefixed system directories and Glint's own data.
        if seg.starts_with("microsoft.")
            || seg.starts_with("windows.")
            || seg.starts_with("windowsdefender")
            || seg == "glint"
        {
            return true;
        }
    }

    // Protect symlinks / NTFS junctions on disk so a reparse point cannot redirect deletion.
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink()
            || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
        {
            return true;
        }
    }

    false
}

/// Returns `true` for OS-critical or Glint self apps that must never have leftovers purged.
pub fn is_protected_app(app: &InstalledApp) -> bool {
    let name = app.display_name.trim().to_ascii_lowercase();
    let pub_l = app.publisher.trim().to_ascii_lowercase();
    name == "glint"
        || name.starts_with("glint ")
        || name.starts_with("windows ")
        || name.starts_with("microsoft windows")
        || name.contains("visual c++")
        || name.contains("windows sdk")
        || name.contains(".net runtime")
        || name.contains("webview2 runtime")
        || pub_l == "microsoft windows"
}

// ============================================================================
// Real Win32 Uninstall Hive + WinRT PackageManager Enumerators
// ============================================================================

/// Enumerates all installed desktop apps from `HKLM` (64-bit & WOW6432Node) and `HKCU`
/// `Uninstall` hives plus user MSIX packages via WinRT `PackageManager`.
pub fn enumerate_installed_apps_live(include_msix: bool) -> Vec<InstalledApp> {
    let mut apps = Vec::new();
    apps.extend(scan_uninstall_hive(
        HKEY_LOCAL_MACHINE,
        KEY_WOW64_64KEY.0,
        AppInstallSource::RegistryHklm64,
    ));
    apps.extend(scan_uninstall_hive(
        HKEY_LOCAL_MACHINE,
        KEY_WOW64_32KEY.0,
        AppInstallSource::RegistryHklm32,
    ));
    apps.extend(scan_uninstall_hive(
        HKEY_CURRENT_USER,
        0,
        AppInstallSource::RegistryHkcu,
    ));

    if include_msix {
        apps.extend(enumerate_msix_packages());
    }

    // Deduplicate identical (display_name, source) entries while keeping rich metadata.
    let mut seen = HashSet::new();
    apps.retain(|a| {
        let key = format!("{}|{:?}", a.display_name.to_ascii_lowercase(), a.source);
        seen.insert(key)
    });
    apps.sort_by(|a, b| {
        a.display_name
            .to_ascii_lowercase()
            .cmp(&b.display_name.to_ascii_lowercase())
    });
    apps
}

fn scan_uninstall_hive(hive: HKEY, wow_flags: u32, source: AppInstallSource) -> Vec<InstalledApp> {
    let mut out = Vec::new();
    let subkey = HSTRING::from(UNINSTALL_SUBKEY);
    let access = REG_SAM_FLAGS(KEY_READ.0 | wow_flags);

    unsafe {
        let mut root = HKEY::default();
        if RegOpenKeyExW(hive, &subkey, None, access, &mut root) != ERROR_SUCCESS {
            return out;
        }
        let mut index = 0u32;
        let mut name_buf = vec![0u16; 256];
        loop {
            let mut name_len = name_buf.len() as u32;
            let status = RegEnumKeyExW(
                root,
                index,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                None,
                None,
            );
            if status == ERROR_NO_MORE_ITEMS {
                break;
            }
            index += 1;
            if status != ERROR_SUCCESS || name_len == 0 {
                continue;
            }
            let key_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            let child_sub = HSTRING::from(key_name.as_str());
            let mut child = HKEY::default();
            if RegOpenKeyExW(root, &child_sub, None, access, &mut child) != ERROR_SUCCESS {
                continue;
            }

            let sys_comp = query_reg_dword(child, "SystemComponent").unwrap_or(0);
            let parent_key = query_reg_string(child, "ParentKeyName");
            if sys_comp != 0 || parent_key.is_some_and(|s| !s.trim().is_empty()) {
                let _ = RegCloseKey(child);
                continue;
            }

            let display_name = query_reg_string(child, "DisplayName").unwrap_or_default();
            if display_name.trim().is_empty() {
                let _ = RegCloseKey(child);
                continue;
            }
            let publisher = query_reg_string(child, "Publisher").unwrap_or_default();
            let version = query_reg_string(child, "DisplayVersion").unwrap_or_default();
            let install_location = query_reg_string(child, "InstallLocation")
                .map(|s| s.trim().trim_matches('"').to_owned())
                .filter(|s| !s.is_empty())
                .map(PathBuf::from);
            let uninstall_command =
                query_reg_string(child, "UninstallString").filter(|s| !s.trim().is_empty());
            let quiet_uninstall_command =
                query_reg_string(child, "QuietUninstallString").filter(|s| !s.trim().is_empty());
            let estimated_kb = query_reg_dword(child, "EstimatedSize").unwrap_or(0);
            let _ = RegCloseKey(child);

            if uninstall_command.is_none() && quiet_uninstall_command.is_none() {
                continue;
            }

            out.push(InstalledApp {
                id: format!("{source:?}:{key_name}"),
                display_name: display_name.trim().to_owned(),
                publisher: publisher.trim().to_owned(),
                version: version.trim().to_owned(),
                source,
                install_location,
                uninstall_command,
                quiet_uninstall_command,
                estimated_size_bytes: u64::from(estimated_kb) * 1024,
                package_full_name: None,
            });
        }
        let _ = RegCloseKey(root);
    }
    out
}

unsafe fn query_reg_string(hkey: HKEY, name: &str) -> Option<String> {
    let wide = HSTRING::from(name);
    let mut val_type = REG_VALUE_TYPE::default();
    let mut len = 0u32;
    if RegQueryValueExW(hkey, &wide, None, Some(&mut val_type), None, Some(&mut len))
        != ERROR_SUCCESS
        || len == 0
        || (val_type != REG_SZ && val_type != REG_EXPAND_SZ)
    {
        return None;
    }
    let mut buf = vec![0u8; len as usize];
    if RegQueryValueExW(
        hkey,
        &wide,
        None,
        Some(&mut val_type),
        Some(buf.as_mut_ptr()),
        Some(&mut len),
    ) != ERROR_SUCCESS
    {
        return None;
    }
    let mut units = Vec::with_capacity(len as usize / 2);
    for &pair in buf[..len as usize].as_chunks::<2>().0 {
        let u = u16::from_le_bytes(pair);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    Some(String::from_utf16_lossy(&units))
}

unsafe fn query_reg_dword(hkey: HKEY, name: &str) -> Option<u32> {
    let wide = HSTRING::from(name);
    let mut val_type = REG_VALUE_TYPE::default();
    let mut data = 0u32;
    let mut len = std::mem::size_of::<u32>() as u32;
    if RegQueryValueExW(
        hkey,
        &wide,
        None,
        Some(&mut val_type),
        Some((&mut data as *mut u32).cast()),
        Some(&mut len),
    ) != ERROR_SUCCESS
        || val_type != REG_DWORD
    {
        return None;
    }
    Some(data)
}

/// Enumerates user-installed MSIX packages via WinRT `Windows.Management.Deployment::PackageManager`.
pub fn enumerate_msix_packages() -> Vec<InstalledApp> {
    let _com = super::ComGuard::init_mta();
    let mut out = Vec::new();
    let Ok(pm) = PackageManager::new() else {
        return out;
    };
    let Ok(packages) = pm.FindPackagesByUserSecurityId(&HSTRING::new()) else {
        return out;
    };
    for pkg in packages {
        if pkg.IsFramework().unwrap_or(false) || pkg.IsResourcePackage().unwrap_or(false) {
            continue;
        }
        let Ok(id) = pkg.Id() else {
            continue;
        };
        let full_name = id.FullName().map(|s| s.to_string()).unwrap_or_default();
        let pkg_name = id.Name().map(|s| s.to_string()).unwrap_or_default();
        let display_name = pkg
            .DisplayName()
            .map(|s| s.to_string())
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| pkg_name.clone());
        if display_name.trim().is_empty() {
            continue;
        }
        let publisher = pkg
            .PublisherDisplayName()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let version = id
            .Version()
            .map(|v| format!("{}.{}.{}.{}", v.Major, v.Minor, v.Build, v.Revision))
            .unwrap_or_default();
        let install_location = pkg
            .InstalledPath()
            .ok()
            .map(|p| p.to_string())
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from);

        out.push(InstalledApp {
            id: format!("Msix:{full_name}"),
            display_name,
            publisher,
            version,
            source: AppInstallSource::MsixPackage,
            install_location,
            uninstall_command: None,
            quiet_uninstall_command: None,
            estimated_size_bytes: 0,
            package_full_name: Some(full_name),
        });
    }
    out
}

// ============================================================================
// Leftover AppData Matcher & Exact Reclaimable Byte Calculator
// ============================================================================

/// Returns the user's live safe `%APPDATA%` and `%LOCALAPPDATA%` roots.
pub fn user_appdata_roots() -> Vec<(LeftoverRootKind, PathBuf)> {
    let mut roots = Vec::new();
    let roaming = std::env::var_os("APPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(shell::folder(&FOLDERID_RoamingAppData)));
    if !roaming.as_os_str().is_empty() {
        roots.push((LeftoverRootKind::RoamingAppData, roaming));
    }
    let local = std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(shell::folder(&FOLDERID_LocalAppData)));
    if !local.as_os_str().is_empty() {
        roots.push((LeftoverRootKind::LocalAppData, local));
    }
    roots
}

/// Extracts normalized product/vendor matching tokens from an installed app's metadata.
pub fn extract_app_match_tokens(app: &InstalledApp) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut seen = HashSet::new();

    let mut push_tok = |raw: &str| {
        let norm = normalize_identifier(raw);
        if norm.len() >= 3
            && !GENERIC_TOKENS.contains(&norm.as_str())
            && !PROTECTED_SEGMENTS.contains(&norm.as_str())
            && seen.insert(norm.clone())
        {
            tokens.push(norm);
        }
    };

    // Strip parenthetical architecture/version qualifiers from DisplayName first.
    let base_name = strip_qualifiers(&app.display_name);
    push_tok(&base_name);

    // Also add compact first/significant words if multi-word product name (e.g. "Acme Studio 2.1" -> "acmestudio", "acme").
    let words: Vec<&str> = base_name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.len() >= 3 && !w.chars().all(|c| c.is_ascii_digit()))
        .collect();
    if words.len() >= 2 {
        push_tok(&words.join(""));
        if let Some(first) = words.first() {
            if first.len() >= 4 {
                push_tok(first);
            }
        }
    }

    // Add specific non-generic publisher brand token if distinct.
    let base_pub = strip_qualifiers(&app.publisher);
    if base_pub.len() >= 4 {
        push_tok(&base_pub);
    }

    tokens
}

fn strip_qualifiers(input: &str) -> String {
    let mut out = String::new();
    let mut paren_depth = 0usize;
    for ch in input.chars() {
        match ch {
            '(' | '[' => paren_depth += 1,
            ')' | ']' => paren_depth = paren_depth.saturating_sub(1),
            _ if paren_depth == 0 => out.push(ch),
            _ => {}
        }
    }
    // Trim trailing version numbers like ` 2.4.1` or ` v3`.
    let tokens: Vec<&str> = out.split_whitespace().collect();
    let mut end = tokens.len();
    while end > 1 {
        let last = tokens[end - 1].trim_start_matches(['v', 'V']);
        if !last.is_empty() && last.chars().all(|c| c.is_ascii_digit() || c == '.') {
            end -= 1;
        } else {
            break;
        }
    }
    tokens[..end].join(" ")
}

fn normalize_identifier(s: &str) -> String {
    s.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Scans safe user-space `%APPDATA%` / `%LOCALAPPDATA%` roots for directories matching `app`,
/// strictly enforcing `is_protected_path` and computing exact reclaimable sizes.
pub fn discover_leftovers_in_roots(
    app: &InstalledApp,
    roots: &[(LeftoverRootKind, PathBuf)],
) -> CleanUninstallPlan {
    if is_protected_app(app) {
        return CleanUninstallPlan {
            app: app.clone(),
            protected_app: true,
            leftovers: Vec::new(),
            total_reclaimable_bytes: 0,
        };
    }

    let tokens = extract_app_match_tokens(app);
    let mut leftovers = Vec::new();
    let mut seen_paths = HashSet::new();

    for (root_kind, root_dir) in roots {
        let Ok(entries) = fs::read_dir(root_dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if is_protected_path(&path) {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.is_dir()
                || meta.file_type().is_symlink()
                || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            {
                continue;
            }
            let Some(dir_name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let dir_norm = normalize_identifier(dir_name);
            let matched = tokens.iter().find(|tok| {
                dir_norm == **tok
                    || (tok.len() >= 5
                        && dir_norm.starts_with(tok.as_str())
                        && dir_name_has_suffix_boundary(dir_name, tok))
            });
            let Some(matched_token) = matched else {
                continue;
            };
            let key = path.to_string_lossy().to_ascii_lowercase();
            if !seen_paths.insert(key) {
                continue;
            }
            let report = calculate_dir_size(&path);
            leftovers.push(LeftoverCandidate {
                path,
                root_kind: *root_kind,
                matched_token: matched_token.clone(),
                size_bytes: report.bytes,
                file_count: report.file_count,
                selected: true,
            });
        }
    }

    leftovers.sort_by_key(|l| std::cmp::Reverse(l.size_bytes));
    let total_reclaimable_bytes = leftovers.iter().map(|l| l.size_bytes).sum();

    CleanUninstallPlan {
        app: app.clone(),
        protected_app: false,
        leftovers,
        total_reclaimable_bytes,
    }
}

fn dir_name_has_suffix_boundary(raw_name: &str, matched_norm: &str) -> bool {
    let lower = raw_name.to_ascii_lowercase();
    for suffix in [
        "-cache", "_cache", " cache", "-updater", "_updater", "-data", " data",
    ] {
        if lower.ends_with(suffix) {
            return true;
        }
    }
    let norm = normalize_identifier(raw_name);
    let rem = norm.strip_prefix(matched_norm).unwrap_or("");
    !rem.is_empty() && rem.chars().all(|c| c.is_ascii_digit())
}

/// Iterative, reparse-point-safe exact byte calculator for a directory or file.
pub fn calculate_dir_size(root: &Path) -> DirSizeReport {
    let mut report = DirSizeReport {
        bytes: 0,
        file_count: 0,
        dir_count: 0,
        skipped_reparse_points: 0,
    };

    let Ok(root_meta) = fs::symlink_metadata(root) else {
        return report;
    };
    if root_meta.file_type().is_symlink()
        || (root_meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    {
        report.skipped_reparse_points = 1;
        return report;
    }
    if root_meta.is_file() {
        report.bytes = root_meta.len();
        report.file_count = 1;
        return report;
    }

    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > MAX_DIR_WALK_DEPTH {
            continue;
        }
        report.dir_count += 1;
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink()
                || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            {
                report.skipped_reparse_points += 1;
                continue;
            }
            if meta.is_dir() {
                stack.push((path, depth + 1));
            } else if meta.is_file() {
                report.file_count += 1;
                report.bytes = report.bytes.saturating_add(meta.len());
            }
        }
    }

    report
}

// ============================================================================
// 100% Undoable Recycle Bin Deletion via SHFileOperationW (FOF_ALLOWUNDO)
// ============================================================================

/// Encodes a list of paths into the double-null-terminated UTF-16LE buffer required by `SHFileOperationW`.
pub fn encode_double_null_utf16(paths: &[PathBuf]) -> Vec<u16> {
    let mut out = Vec::new();
    for path in paths {
        if path.as_os_str().is_empty() {
            continue;
        }
        out.extend(OsStr::new(path.as_os_str()).encode_wide());
        out.push(0);
    }
    out.push(0);
    out
}

/// Moves validated non-protected leftover directories/files to the Windows Recycle Bin using
/// `SHFileOperationW` (`FO_DELETE | FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI`).
///
/// Every path is re-verified against `is_protected_path` right before calling Win32.
/// When `execute_win32` is `false`, performs a dry-run validation and byte count without deleting.
pub fn move_paths_to_recycle_bin(
    paths: &[PathBuf],
    execute_win32: bool,
) -> Result<RecycleReport, String> {
    let mut validated = Vec::new();
    let mut blocked = Vec::new();
    let mut total_bytes = 0u64;

    for path in paths {
        if is_protected_path(path) {
            blocked.push((
                path.clone(),
                "blocked by protected system/AppData safety denylist".to_owned(),
            ));
            continue;
        }
        if !path.exists() {
            blocked.push((path.clone(), "path does not exist".to_owned()));
            continue;
        }
        total_bytes = total_bytes.saturating_add(calculate_dir_size(path).bytes);
        validated.push(path.clone());
    }

    if validated.is_empty() {
        return Ok(RecycleReport {
            recycled_paths: Vec::new(),
            blocked_paths: blocked,
            bytes_reclaimed: 0,
            executed_win32: false,
        });
    }

    if execute_win32 {
        let from_wide = encode_double_null_utf16(&validated);
        let mut op = SHFILEOPSTRUCTW {
            hwnd: HWND::default(),
            wFunc: FO_DELETE,
            pFrom: PCWSTR(from_wide.as_ptr()),
            pTo: PCWSTR::null(),
            fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
            fAnyOperationsAborted: false.into(),
            hNameMappings: null_mut(),
            lpszProgressTitle: PCWSTR::null(),
        };
        let status = unsafe { SHFileOperationW(&mut op) };
        if status != 0 || op.fAnyOperationsAborted.as_bool() {
            return Err(format!(
                "SHFileOperationW(FO_DELETE | FOF_ALLOWUNDO) failed (code={status}, aborted={})",
                op.fAnyOperationsAborted.as_bool()
            ));
        }
    }

    Ok(RecycleReport {
        recycled_paths: validated,
        blocked_paths: blocked,
        bytes_reclaimed: total_bytes,
        executed_win32: execute_win32,
    })
}

// ============================================================================
// App Cleaner Controller & Responsive Panel Layout
// ============================================================================

/// Stateful controller for #43 Native App Uninstaller & Leftover AppData Cleaner.
#[derive(Clone, Debug, Default)]
pub struct AppCleaner {
    installed_apps: Vec<InstalledApp>,
    active_plan: Option<CleanUninstallPlan>,
    last_recycle: Option<RecycleReport>,
}

impl AppCleaner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn installed_apps(&self) -> &[InstalledApp] {
        &self.installed_apps
    }

    pub fn active_plan(&self) -> Option<&CleanUninstallPlan> {
        self.active_plan.as_ref()
    }

    pub fn last_recycle(&self) -> Option<&RecycleReport> {
        self.last_recycle.as_ref()
    }

    /// Refreshes the installed app catalog from live Win32 Uninstall hives and WinRT MSIX.
    pub fn scan_installed_live(&mut self, include_msix: bool) -> usize {
        self.installed_apps = enumerate_installed_apps_live(include_msix);
        self.installed_apps.len()
    }

    /// Loads an explicit app catalog (used by tests or cached scans).
    pub fn set_installed_apps(&mut self, apps: Vec<InstalledApp>) {
        self.installed_apps = apps;
    }

    /// Finds an installed app by exact ID or case-insensitive display name match.
    pub fn find_app(&self, query: &str) -> Option<&InstalledApp> {
        let needle = query.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return None;
        }
        self.installed_apps
            .iter()
            .find(|a| {
                a.id.to_ascii_lowercase() == needle || a.display_name.to_ascii_lowercase() == needle
            })
            .or_else(|| {
                self.installed_apps
                    .iter()
                    .find(|a| a.display_name.to_ascii_lowercase().contains(&needle))
            })
    }

    /// Builds a clean uninstall plan for `app_query` scanning the live user AppData roots.
    pub fn prepare_clean_plan(&mut self, app_query: &str) -> Result<&CleanUninstallPlan, String> {
        let app = self
            .find_app(app_query)
            .cloned()
            .ok_or_else(|| format!("installed app `{app_query}` not found"))?;
        let roots = user_appdata_roots();
        let plan = discover_leftovers_in_roots(&app, &roots);
        Ok(&*self.active_plan.insert(plan))
    }

    /// Builds a clean uninstall plan against explicit roots (ideal for deterministic testing).
    pub fn prepare_clean_plan_in_roots(
        &mut self,
        app: &InstalledApp,
        roots: &[(LeftoverRootKind, PathBuf)],
    ) -> &CleanUninstallPlan {
        let plan = discover_leftovers_in_roots(app, roots);
        &*self.active_plan.insert(plan)
    }

    /// Toggles selection of a specific leftover candidate in the active plan.
    pub fn toggle_leftover_selected(&mut self, index: usize) -> Option<bool> {
        let item = self.active_plan.as_mut()?.leftovers.get_mut(index)?;
        item.selected = !item.selected;
        Some(item.selected)
    }

    /// Moves all checked leftovers in the active plan to the Windows Recycle Bin (100% undoable).
    pub fn recycle_selected_leftovers(
        &mut self,
        execute_win32: bool,
    ) -> Result<RecycleReport, String> {
        let plan = self
            .active_plan
            .as_ref()
            .ok_or_else(|| "no active uninstall cleanup plan".to_owned())?;
        if plan.protected_app {
            return Err(format!(
                "cannot clean leftovers for protected application `{}`",
                plan.app.display_name
            ));
        }
        let paths = plan.selected_paths();
        let report = move_paths_to_recycle_bin(&paths, execute_win32)?;
        self.last_recycle = Some(report.clone());
        Ok(report)
    }

    pub fn layout(&self, metrics: &ResponsiveMetrics) -> AppCleanerPanelLayout {
        AppCleanerPanelLayout::compute(metrics)
    }

    pub fn summary(&self) -> String {
        if let Some(plan) = &self.active_plan {
            format!(
                "{} · {} leftover(s) · {} reclaimable",
                plan.app.display_name,
                plan.leftovers.len(),
                format_bytes(plan.selected_reclaimable_bytes())
            )
        } else {
            format!("{} installed app(s) indexed", self.installed_apps.len())
        }
    }
}

/// Responsive Nightfall Clean Uninstall sheet layout across all 9 viewport profiles.
#[derive(Clone, Debug, PartialEq)]
pub struct AppCleanerPanelLayout {
    pub sheet: Box2,
    pub header: Box2,
    pub leftovers_list: Box2,
    pub reclaim_footer: Box2,
    pub corner_radius: f32,
}

impl AppCleanerPanelLayout {
    pub fn compute(metrics: &ResponsiveMetrics) -> Self {
        let sheet = metrics.centered_overlay(metrics.studio_panel_w, metrics.studio_panel_h);
        let pad = 16.0;
        let inner_x = sheet.x + pad;
        let inner_w = (sheet.w - pad * 2.0).max(120.0);
        let header_h = 56.0;
        let footer_h = 52.0;
        let gap = 10.0;

        let header = b(inner_x, sheet.y + pad, inner_w, header_h);
        let reclaim_footer = b(
            inner_x,
            (sheet.y + sheet.h - pad - footer_h).max(header.y + header_h),
            inner_w,
            footer_h,
        );
        let list_y = header.y + header_h + gap;
        let list_h = (reclaim_footer.y - list_y - gap).max(60.0);
        let leftovers_list = b(inner_x, list_y, inner_w, list_h);

        Self {
            sheet,
            header,
            leftovers_list,
            reclaim_footer,
            corner_radius: 24.0,
        }
    }
}
