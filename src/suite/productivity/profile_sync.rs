//! Feature #29: Portable Profile Backup, Multi-PC E2EE Sync & Shareable Setup Snapshots.
//!
//! Production-grade native Rust + Win32 implementation:
//! - Versioned `.glintprofile` JSON exporter/importer capturing Material Theme, Dock & Multi-Monitor
//!   config, Widget grid, Tiling profiles, Text Snippets, and Hotkeys — strictly excluding
//!   clipboard history and credentials with an explicit secret-leak rejection guard!
//! - Automatic `%USERPROFILE%` / `%LOCALAPPDATA%` / `%APPDATA%` / `%PROGRAMFILES%` path
//!   normalization across PCs (`C:` <-> `D:` drive probing + `AppUserModelID` fallback).
//! - **End-to-End Encrypted Multi-PC Sync**: RFC 2898 PBKDF2-HMAC-SHA256 key derivation +
//!   `chacha20poly1305::XChaCha20Poly1305` authenticated encryption with AAD header binding for
//!   zero-knowledge sync blobs inside OneDrive, Dropbox, Syncthing, or Git folders.
//! - **"Share My Setup" Showcase Card Generator**: pure-Rust anti-aliased RGBA pixel renderer
//!   drawing a Nightfall obsidian showcase card (theme swatch strip, dock preview bar, palette hex
//!   pills, subtle Glint 1.0 badge) encoded cleanly to PNG via Win32 Windows Imaging Component (WIC).

use crate::{
    paint::{b, Box2},
    shell,
    suite::{
        productivity::calendar_sync::{rect_inside, rects_disjoint},
        FeatureId,
    },
    theme_studio::{
        GlintThemeFile, MaterialFamily, ResponsiveMetrics, SurfacePalette, ViewportClass,
    },
};
use chacha20poly1305::{AeadInOut, KeyInit, XChaCha20Poly1305, XNonce};
use data_encoding::BASE64;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    env, fmt, fs,
    path::{Path, PathBuf},
    ptr,
    sync::atomic::{compiler_fence, Ordering},
};
use windows::{
    core::HSTRING,
    Win32::{
        Foundation::{GENERIC_WRITE, S_FALSE, S_OK},
        Graphics::Imaging::{
            CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA,
            IWICBitmapFrameEncode, IWICImagingFactory, WICBitmapEncoderNoCache,
        },
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, StructuredStorage::IPropertyBag2,
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
        },
    },
};

pub const PROFILE_SCHEMA_VERSION: u32 = 1;
pub const PROFILE_EXTENSION: &str = "glintprofile";
pub const E2EE_BLOB_MAGIC: &str = "GLINT-E2EE-V1";
pub const DEFAULT_PBKDF2_ITERATIONS: u32 = 100_000;
pub const MIN_PBKDF2_ITERATIONS: u32 = 10_000;
pub const SHOWCASE_DEFAULT_WIDTH: u32 = 1200;
pub const SHOWCASE_DEFAULT_HEIGHT: u32 = 675;
const MAX_PROFILE_JSON_BYTES: usize = 2 * 1024 * 1024;
const SYNC_BLOB_FILENAME: &str = "glint-profile.e2ee.json";

// ============================================================================
// Errors
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileSyncError {
    UnsupportedSchemaVersion(u32),
    PayloadTooLarge(usize),
    SecretRejected(&'static str),
    InvalidJson(String),
    WeakPassphrase,
    InvalidBlob(String),
    DecryptionFailed,
    WicError(String),
    Io(String),
}

impl fmt::Display for ProfileSyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedSchemaVersion(v) => write!(f, "unsupported .glintprofile schema v{v}"),
            Self::PayloadTooLarge(n) => write!(f, "profile snapshot too large ({n} bytes)"),
            Self::SecretRejected(field) => {
                write!(
                    f,
                    "refused to export potential credential/secret in `{field}`"
                )
            }
            Self::InvalidJson(e) => write!(f, "invalid profile JSON: {e}"),
            Self::WeakPassphrase => write!(f, "sync passphrase must not be empty"),
            Self::InvalidBlob(e) => write!(f, "invalid E2EE sync blob: {e}"),
            Self::DecryptionFailed => {
                write!(
                    f,
                    "E2EE decryption failed (wrong passphrase or tampered blob)"
                )
            }
            Self::WicError(e) => write!(f, "WIC PNG encoder error: {e}"),
            Self::Io(e) => write!(f, "profile I/O error: {e}"),
        }
    }
}

impl std::error::Error for ProfileSyncError {}

// ============================================================================
// Cross-PC Path Normalization (%USERPROFILE%, C: <-> D:, AUMID fallback)
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathEnvironment {
    pub user_profile: String,
    pub local_appdata: String,
    pub appdata: String,
    pub program_files: String,
    pub program_files_x86: String,
    pub system_drive: String,
}

impl PathEnvironment {
    pub fn from_system() -> Self {
        let user_profile = env::var("USERPROFILE").unwrap_or_else(|_| r"C:\Users\Default".into());
        let local_appdata =
            env::var("LOCALAPPDATA").unwrap_or_else(|_| format!(r"{user_profile}\AppData\Local"));
        let appdata =
            env::var("APPDATA").unwrap_or_else(|_| format!(r"{user_profile}\AppData\Roaming"));
        let program_files = env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
        let program_files_x86 =
            env::var("ProgramFiles(x86)").unwrap_or_else(|_| r"C:\Program Files (x86)".into());
        let system_drive = env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        Self {
            user_profile,
            local_appdata,
            appdata,
            program_files,
            program_files_x86,
            system_drive,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortablePath {
    pub portable: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aumid_fallback: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_drive: Option<char>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedPath {
    Direct(String),
    AlternateDrive(String),
    AumidFallback(String),
    Unresolved(String),
}

impl ResolvedPath {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Direct(s)
            | Self::AlternateDrive(s)
            | Self::AumidFallback(s)
            | Self::Unresolved(s) => s.as_str(),
        }
    }
}

/// Normalizes a Windows path for portable export across PCs (`%LOCALAPPDATA%`, `%APPDATA%`,
/// `%USERPROFILE%`, `%PROGRAMFILES%`, `%PROGRAMFILES(X86)%`).
pub fn normalize_path_for_export(
    raw: &str,
    aumid_fallback: Option<String>,
    env_ctx: &PathEnvironment,
) -> PortablePath {
    let clean = raw.trim().replace('/', "\\");
    let original_drive = extract_drive_letter(&clean);

    // Order longest / most specific prefixes first so %LOCALAPPDATA% wins over %USERPROFILE%!
    let replacements = [
        (&env_ctx.local_appdata, "%LOCALAPPDATA%"),
        (&env_ctx.appdata, "%APPDATA%"),
        (&env_ctx.program_files_x86, "%PROGRAMFILES(X86)%"),
        (&env_ctx.program_files, "%PROGRAMFILES%"),
        (&env_ctx.user_profile, "%USERPROFILE%"),
    ];

    for (prefix, token) in replacements {
        let p = prefix.trim().trim_end_matches('\\').replace('/', "\\");
        if p.is_empty() {
            continue;
        }
        if let Some(rest) = strip_prefix_ascii_ci(&clean, &p) {
            if rest.is_empty() || rest.starts_with('\\') {
                return PortablePath {
                    portable: format!("{token}{rest}"),
                    aumid_fallback,
                    original_drive,
                };
            }
        }
    }

    PortablePath {
        portable: clean,
        aumid_fallback,
        original_drive,
    }
}

/// Resolves a portable path onto a target PC, probing alternate drive letters (`C:` <-> `D:` etc.)
/// and falling back cleanly to `shell:AppsFolder\<AUMID>` if the binary moved.
pub fn resolve_portable_path<F>(
    path: &PortablePath,
    target_env: &PathEnvironment,
    path_exists: F,
) -> ResolvedPath
where
    F: Fn(&str) -> bool,
{
    let expanded = expand_env_tokens(&path.portable, target_env);
    if path_exists(&expanded) {
        return ResolvedPath::Direct(expanded);
    }

    // Probe alternate drive letters (C: <-> D: <-> E: <-> F:) when absolute drive path is missing.
    if let Some(orig_drive) = extract_drive_letter(&expanded) {
        let rest = &expanded[2..];
        for cand_drive in ['C', 'D', 'E', 'F'] {
            if cand_drive.eq_ignore_ascii_case(&orig_drive) {
                continue;
            }
            let alt = format!("{cand_drive}:{rest}");
            if path_exists(&alt) {
                return ResolvedPath::AlternateDrive(alt);
            }
        }
    }

    if let Some(aumid) = &path.aumid_fallback {
        let clean = aumid.trim();
        if !clean.is_empty() {
            let shell_uri = if clean.to_ascii_lowercase().starts_with("shell:appsfolder\\") {
                clean.to_owned()
            } else {
                format!(r"shell:AppsFolder\{clean}")
            };
            return ResolvedPath::AumidFallback(shell_uri);
        }
    }

    ResolvedPath::Unresolved(expanded)
}

fn expand_env_tokens(portable: &str, env_ctx: &PathEnvironment) -> String {
    let pairs = [
        ("%LOCALAPPDATA%", env_ctx.local_appdata.as_str()),
        ("%APPDATA%", env_ctx.appdata.as_str()),
        ("%PROGRAMFILES(X86)%", env_ctx.program_files_x86.as_str()),
        ("%PROGRAMFILES%", env_ctx.program_files.as_str()),
        ("%USERPROFILE%", env_ctx.user_profile.as_str()),
    ];
    for (tok, val) in pairs {
        if let Some(rest) = strip_prefix_ascii_ci(portable, tok) {
            let base = val.trim_end_matches('\\');
            return format!("{base}{rest}");
        }
    }
    portable.to_owned()
}

fn strip_prefix_ascii_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() < prefix.len() || !s.is_char_boundary(prefix.len()) {
        return None;
    }
    let head = &s[..prefix.len()];
    if head.eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn extract_drive_letter(path: &str) -> Option<char> {
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        Some((bytes[0] as char).to_ascii_uppercase())
    } else {
        None
    }
}

// ============================================================================
// Versioned .glintprofile Snapshot Schema (Zero Clipboard / Zero Credentials)
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedAppEntry {
    pub name: String,
    pub path: PortablePath,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DockProfileConfig {
    pub pinned_apps: Vec<PinnedAppEntry>,
    pub multi_monitor_mode: String,
    pub top_menu_bar_enabled: bool,
    pub dock_scale: f32,
    pub dock_spacing: f32,
}

impl Default for DockProfileConfig {
    fn default() -> Self {
        Self {
            pinned_apps: Vec::new(),
            multi_monitor_mode: "mirror_all".into(),
            top_menu_bar_enabled: false,
            dock_scale: 1.0,
            dock_spacing: 9.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WidgetPlacementSnapshot {
    pub widget_id: String,
    pub column: u8,
    pub row: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_profile: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TilingProfileSnapshot {
    pub name: String,
    pub layout_preset: String,
    pub gap_px: u16,
    pub zone_ratios: Vec<f32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetSnapshot {
    pub trigger: String,
    pub body: String,
    pub pack: String,
}

/// Complete portable `.glintprofile` JSON snapshot.
/// Structurally excludes Clipboard Vault history, OAuth tokens, and Credential Manager secrets.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GlintProfileSnapshot {
    pub schema_version: u32,
    pub profile_name: String,
    pub glint_version: String,
    pub exported_epoch_s: i64,
    pub source_machine_tag: String,
    pub theme: GlintThemeFile,
    pub dock: DockProfileConfig,
    pub widgets: Vec<WidgetPlacementSnapshot>,
    pub tiling: Vec<TilingProfileSnapshot>,
    pub snippets: Vec<SnippetSnapshot>,
    pub hotkeys: BTreeMap<FeatureId, String>,
    pub feature_overrides: BTreeMap<FeatureId, bool>,
}

impl Default for GlintProfileSnapshot {
    fn default() -> Self {
        Self {
            schema_version: PROFILE_SCHEMA_VERSION,
            profile_name: "Nightfall Default".into(),
            glint_version: env!("CARGO_PKG_VERSION").to_owned(),
            exported_epoch_s: 0,
            source_machine_tag: "windows-pc".into(),
            theme: MaterialFamily::NightfallObsidian.preset_file(),
            dock: DockProfileConfig::default(),
            widgets: Vec::new(),
            tiling: Vec::new(),
            snippets: Vec::new(),
            hotkeys: BTreeMap::new(),
            feature_overrides: BTreeMap::new(),
        }
    }
}

impl GlintProfileSnapshot {
    /// Normalizes all pinned app paths against `env_ctx` before export.
    pub fn normalize_paths(&mut self, env_ctx: &PathEnvironment) {
        for app in &mut self.dock.pinned_apps {
            let aumid = app.path.aumid_fallback.clone();
            app.path = normalize_path_for_export(&app.path.portable, aumid, env_ctx);
        }
    }

    /// Resolves all pinned app paths onto `target_env`, probing `C:` <-> `D:` and AUMID fallbacks.
    pub fn resolve_paths<F>(
        &mut self,
        target_env: &PathEnvironment,
        path_exists: F,
    ) -> Vec<ResolvedPath>
    where
        F: Fn(&str) -> bool,
    {
        let mut results = Vec::with_capacity(self.dock.pinned_apps.len());
        for app in &mut self.dock.pinned_apps {
            let resolved = resolve_portable_path(&app.path, target_env, &path_exists);
            app.path.portable = resolved.as_str().to_owned();
            results.push(resolved);
        }
        results
    }

    /// Validates schema version, theme tokens, and enforces zero-credential leak hygiene.
    pub fn validate(&self) -> Result<(), ProfileSyncError> {
        if self.schema_version != PROFILE_SCHEMA_VERSION {
            return Err(ProfileSyncError::UnsupportedSchemaVersion(
                self.schema_version,
            ));
        }
        self.theme
            .validate()
            .map_err(|e| ProfileSyncError::InvalidJson(e.to_string()))?;

        // Ensure no secret/token accidentally leaked into snippets or metadata.
        if looks_like_secret(&self.profile_name) {
            return Err(ProfileSyncError::SecretRejected("profile_name"));
        }
        for snip in &self.snippets {
            if looks_like_secret(&snip.body) || looks_like_secret(&snip.trigger) {
                return Err(ProfileSyncError::SecretRejected("snippets"));
            }
        }
        Ok(())
    }

    pub fn to_json_pretty(&self) -> Result<String, ProfileSyncError> {
        self.validate()?;
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| ProfileSyncError::InvalidJson(e.to_string()))?;
        if json.len() > MAX_PROFILE_JSON_BYTES {
            return Err(ProfileSyncError::PayloadTooLarge(json.len()));
        }
        Ok(json)
    }

    pub fn from_json(json: &str) -> Result<Self, ProfileSyncError> {
        if json.len() > MAX_PROFILE_JSON_BYTES {
            return Err(ProfileSyncError::PayloadTooLarge(json.len()));
        }
        let parsed: Self =
            serde_json::from_str(json).map_err(|e| ProfileSyncError::InvalidJson(e.to_string()))?;
        parsed.validate()?;
        Ok(parsed)
    }

    pub fn export_to_file(&self, path: &Path) -> Result<(), ProfileSyncError> {
        let json = self.to_json_pretty()?;
        write_atomic(path, json.as_bytes())
    }

    pub fn import_from_file(path: &Path) -> Result<Self, ProfileSyncError> {
        let meta = fs::metadata(path).map_err(|e| ProfileSyncError::Io(e.to_string()))?;
        if meta.len() as usize > MAX_PROFILE_JSON_BYTES {
            return Err(ProfileSyncError::PayloadTooLarge(meta.len() as usize));
        }
        let raw = fs::read_to_string(path).map_err(|e| ProfileSyncError::Io(e.to_string()))?;
        Self::from_json(&raw)
    }
}

fn looks_like_secret(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("bearer ")
        || lower.contains("begin private key")
        || lower.contains(".roblosecurity")
        || text.contains("ghp_")
        || text.contains("ya29.")
        || text.contains("AKIA")
        || text.contains("sk-proj-")
        || text.contains("sk-live-")
}

// ============================================================================
// Pure-Rust RFC 6234 SHA-256 + RFC 2104 HMAC-SHA256 + RFC 2898 PBKDF2-HMAC-SHA256
// ============================================================================

const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

#[derive(Clone)]
struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256 {
    const fn new() -> Self {
        Self {
            state: [
                0x6a09_e667,
                0xbb67_ae85,
                0x3c6e_f372,
                0xa54f_f53a,
                0x510e_527f,
                0x9b05_688c,
                0x1f83_d9ab,
                0x5be0_cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            for b in &mut self.buf[self.buf_len..64] {
                *b = 0;
            }
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        for b in &mut self.buf[self.buf_len..56] {
            *b = 0;
        }
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        self.compress(&block);

        let mut out = [0u8; 32];
        for (i, &word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(data);
    h.finalize()
}

/// Precomputed HMAC-SHA256 inner/outer key states so PBKDF2 executes at optimal speed.
struct HmacSha256Key {
    ipad_state: Sha256,
    opad_state: Sha256,
}

impl HmacSha256Key {
    fn new(key: &[u8]) -> Self {
        let mut block = [0u8; 64];
        if key.len() > 64 {
            let hashed = sha256(key);
            block[..32].copy_from_slice(&hashed);
        } else {
            block[..key.len()].copy_from_slice(key);
        }
        let mut ipad = [0x36u8; 64];
        let mut opad = [0x5cu8; 64];
        for i in 0..64 {
            ipad[i] ^= block[i];
            opad[i] ^= block[i];
        }
        let mut ipad_state = Sha256::new();
        ipad_state.update(&ipad);
        let mut opad_state = Sha256::new();
        opad_state.update(&opad);
        zeroize_buf(&mut block);
        zeroize_buf(&mut ipad);
        zeroize_buf(&mut opad);
        Self {
            ipad_state,
            opad_state,
        }
    }

    fn mac(&self, data: &[u8]) -> [u8; 32] {
        let mut inner = self.ipad_state.clone();
        inner.update(data);
        let inner_hash = inner.finalize();
        let mut outer = self.opad_state.clone();
        outer.update(&inner_hash);
        outer.finalize()
    }

    fn mac_two(&self, part1: &[u8], part2: &[u8]) -> [u8; 32] {
        let mut inner = self.ipad_state.clone();
        inner.update(part1);
        inner.update(part2);
        let inner_hash = inner.finalize();
        let mut outer = self.opad_state.clone();
        outer.update(&inner_hash);
        outer.finalize()
    }
}

/// Pure-Rust RFC 2898 / RFC 8018 PBKDF2-HMAC-SHA256 key derivation (`32`-byte derived key).
pub fn pbkdf2_hmac_sha256_32(passphrase: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    let iters = iterations.max(1);
    let hmac = HmacSha256Key::new(passphrase);
    let mut u = hmac.mac_two(salt, &1u32.to_be_bytes());
    let mut acc = u;
    for _ in 1..iters {
        u = hmac.mac(&u);
        for (a, &b) in acc.iter_mut().zip(u.iter()) {
            *a ^= b;
        }
    }
    zeroize_buf(&mut u);
    acc
}

fn zeroize_buf(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        unsafe { ptr::write_volatile(b, 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

// ============================================================================
// End-to-End Encrypted Multi-PC Sync (PBKDF2-HMAC-SHA256 + XChaCha20-Poly1305)
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptedSyncBlob {
    pub magic: String,
    pub version: u32,
    pub kdf: String,
    pub iterations: u32,
    pub salt_b64: String,
    pub nonce_b64: String,
    pub ciphertext_b64: String,
    pub updated_epoch_s: i64,
    pub source_device: String,
}

impl EncryptedSyncBlob {
    fn aad_bytes(&self) -> Vec<u8> {
        format!(
            "{}|{}|{}|{}|{}",
            self.magic, self.version, self.kdf, self.iterations, self.salt_b64
        )
        .into_bytes()
    }
}

/// Encrypts a validated `.glintprofile` snapshot with PBKDF2-HMAC-SHA256 + `XChaCha20Poly1305`.
pub fn encrypt_profile_e2ee(
    snapshot: &GlintProfileSnapshot,
    passphrase: &str,
    iterations: u32,
) -> Result<EncryptedSyncBlob, ProfileSyncError> {
    if passphrase.is_empty() {
        return Err(ProfileSyncError::WeakPassphrase);
    }
    if iterations < MIN_PBKDF2_ITERATIONS {
        return Err(ProfileSyncError::InvalidBlob(format!(
            "PBKDF2 iterations must be >= {MIN_PBKDF2_ITERATIONS}"
        )));
    }
    let mut plaintext = snapshot.to_json_pretty()?.into_bytes();

    let mut salt = [0u8; 16];
    let mut nonce_raw = [0u8; 24];
    getrandom::fill(&mut salt)
        .map_err(|_| ProfileSyncError::Io("OS CSPRNG unavailable for salt".into()))?;
    getrandom::fill(&mut nonce_raw)
        .map_err(|_| ProfileSyncError::Io("OS CSPRNG unavailable for nonce".into()))?;

    let mut key = pbkdf2_hmac_sha256_32(passphrase.as_bytes(), &salt, iterations);
    let cipher = XChaCha20Poly1305::new((&key).into());
    zeroize_buf(&mut key);

    let salt_b64 = BASE64.encode(&salt);
    let nonce_b64 = BASE64.encode(&nonce_raw);
    let mut blob = EncryptedSyncBlob {
        magic: E2EE_BLOB_MAGIC.into(),
        version: PROFILE_SCHEMA_VERSION,
        kdf: "pbkdf2-hmac-sha256".into(),
        iterations,
        salt_b64,
        nonce_b64,
        ciphertext_b64: String::new(),
        updated_epoch_s: snapshot.exported_epoch_s,
        source_device: snapshot.source_machine_tag.clone(),
    };
    let aad = blob.aad_bytes();
    let nonce = XNonce::from(nonce_raw);

    cipher
        .encrypt_in_place(&nonce, &aad, &mut plaintext)
        .map_err(|_| ProfileSyncError::InvalidBlob("AEAD encryption failed".into()))?;
    blob.ciphertext_b64 = BASE64.encode(&plaintext);
    Ok(blob)
}

/// Decrypts and authenticates an `EncryptedSyncBlob`, rejecting tampered headers, ciphertext, or wrong passphrases.
pub fn decrypt_profile_e2ee(
    blob: &EncryptedSyncBlob,
    passphrase: &str,
) -> Result<GlintProfileSnapshot, ProfileSyncError> {
    if passphrase.is_empty() {
        return Err(ProfileSyncError::WeakPassphrase);
    }
    if blob.magic != E2EE_BLOB_MAGIC {
        return Err(ProfileSyncError::InvalidBlob(
            "unrecognized E2EE magic".into(),
        ));
    }
    if blob.kdf != "pbkdf2-hmac-sha256" {
        return Err(ProfileSyncError::InvalidBlob("unsupported KDF".into()));
    }
    if blob.iterations < MIN_PBKDF2_ITERATIONS || blob.iterations > 2_000_000 {
        return Err(ProfileSyncError::InvalidBlob(
            "PBKDF2 iteration count out of safe bounds".into(),
        ));
    }

    let salt = BASE64
        .decode(blob.salt_b64.as_bytes())
        .map_err(|_| ProfileSyncError::InvalidBlob("invalid salt encoding".into()))?;
    if salt.len() != 16 {
        return Err(ProfileSyncError::InvalidBlob(
            "salt must be 16 bytes".into(),
        ));
    }
    let nonce_vec = BASE64
        .decode(blob.nonce_b64.as_bytes())
        .map_err(|_| ProfileSyncError::InvalidBlob("invalid nonce encoding".into()))?;
    let nonce_arr: [u8; 24] = nonce_vec
        .try_into()
        .map_err(|_| ProfileSyncError::InvalidBlob("nonce must be 24 bytes".into()))?;
    let mut ct = BASE64
        .decode(blob.ciphertext_b64.as_bytes())
        .map_err(|_| ProfileSyncError::InvalidBlob("invalid ciphertext encoding".into()))?;
    if ct.len() > MAX_PROFILE_JSON_BYTES + 64 {
        return Err(ProfileSyncError::PayloadTooLarge(ct.len()));
    }

    let mut key = pbkdf2_hmac_sha256_32(passphrase.as_bytes(), &salt, blob.iterations);
    let cipher = XChaCha20Poly1305::new((&key).into());
    zeroize_buf(&mut key);

    let aad = blob.aad_bytes();
    let nonce = XNonce::from(nonce_arr);
    cipher
        .decrypt_in_place(&nonce, &aad, &mut ct)
        .map_err(|_| ProfileSyncError::DecryptionFailed)?;

    let json = String::from_utf8(ct)
        .map_err(|e| ProfileSyncError::InvalidJson(format!("decrypted bytes not UTF-8: {e}")))?;
    GlintProfileSnapshot::from_json(&json)
}

/// Syncs zero-knowledge encrypted `.glintprofile` blobs via any user folder (OneDrive / Dropbox / Syncthing / Git).
pub struct ProfileSyncManager {
    pub enabled: bool,
    pub sync_folder: Option<PathBuf>,
    pub pbkdf2_iterations: u32,
    pub active_snapshot: GlintProfileSnapshot,
    pub last_sync_epoch_s: i64,
}

impl Default for ProfileSyncManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ProfileSyncManager {
    pub fn new() -> Self {
        Self {
            enabled: true,
            sync_folder: None,
            pbkdf2_iterations: DEFAULT_PBKDF2_ITERATIONS,
            active_snapshot: GlintProfileSnapshot::default(),
            last_sync_epoch_s: 0,
        }
    }

    pub fn push_encrypted_to_folder(
        &mut self,
        folder: &Path,
        passphrase: &str,
        now_epoch_s: i64,
    ) -> Result<PathBuf, ProfileSyncError> {
        self.active_snapshot.exported_epoch_s = now_epoch_s;
        let env_ctx = PathEnvironment::from_system();
        self.active_snapshot.normalize_paths(&env_ctx);
        let blob = encrypt_profile_e2ee(&self.active_snapshot, passphrase, self.pbkdf2_iterations)?;
        let raw = serde_json::to_vec_pretty(&blob)
            .map_err(|e| ProfileSyncError::InvalidJson(e.to_string()))?;
        let target = folder.join(SYNC_BLOB_FILENAME);
        write_atomic(&target, &raw)?;
        self.sync_folder = Some(folder.to_path_buf());
        self.last_sync_epoch_s = now_epoch_s;
        Ok(target)
    }

    pub fn pull_encrypted_from_folder(
        &mut self,
        folder: &Path,
        passphrase: &str,
    ) -> Result<GlintProfileSnapshot, ProfileSyncError> {
        let target = folder.join(SYNC_BLOB_FILENAME);
        let raw = fs::read_to_string(&target).map_err(|e| ProfileSyncError::Io(e.to_string()))?;
        let blob: EncryptedSyncBlob =
            serde_json::from_str(&raw).map_err(|e| ProfileSyncError::InvalidBlob(e.to_string()))?;
        let snap = decrypt_profile_e2ee(&blob, passphrase)?;
        self.active_snapshot = snap.clone();
        self.sync_folder = Some(folder.to_path_buf());
        self.last_sync_epoch_s = snap.exported_epoch_s;
        Ok(snap)
    }
}

// ============================================================================
// "Share My Setup" Showcase Card Generator (Pure-Rust RGBA + Win32 WIC PNG)
// ============================================================================

/// Rendered straight-alpha RGBA pixel buffer (`width * height * 4` bytes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShowcaseRgbaBuffer {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl ShowcaseRgbaBuffer {
    fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            rgba: vec![0u8; (width as usize) * (height as usize) * 4],
        }
    }

    #[inline]
    fn blend_pixel(&mut self, x: i32, y: i32, r: u8, g: u8, b_ch: u8, a: f32) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 || a <= 0.001 {
            return;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        let alpha = a.clamp(0.0, 1.0);
        let inv = 1.0 - alpha;
        self.rgba[idx] = (f32::from(r) * alpha + f32::from(self.rgba[idx]) * inv).round() as u8;
        self.rgba[idx + 1] =
            (f32::from(g) * alpha + f32::from(self.rgba[idx + 1]) * inv).round() as u8;
        self.rgba[idx + 2] =
            (f32::from(b_ch) * alpha + f32::from(self.rgba[idx + 2]) * inv).round() as u8;
        self.rgba[idx + 3] = 255;
    }

    fn fill_rounded_rect(&mut self, x0: f32, y0: f32, w: f32, h: f32, radius: f32, argb: u32) {
        let (a_base, r, g, b_ch) = unpack_argb(argb);
        let alpha_max = f32::from(a_base) / 255.0;
        let rad = radius.min(w * 0.5).min(h * 0.5).max(0.0);
        let cx = x0 + w * 0.5;
        let cy = y0 + h * 0.5;
        let hx = w * 0.5 - rad;
        let hy = h * 0.5 - rad;

        let min_x = (x0.floor() as i32 - 1).max(0);
        let max_x = ((x0 + w).ceil() as i32 + 1).min(self.width as i32 - 1);
        let min_y = (y0.floor() as i32 - 1).max(0);
        let max_y = ((y0 + h).ceil() as i32 + 1).min(self.height as i32 - 1);

        for py in min_y..=max_y {
            let dy = ((py as f32 + 0.5) - cy).abs() - hy;
            for px in min_x..=max_x {
                let dx = ((px as f32 + 0.5) - cx).abs() - hx;
                let dist = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - rad;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.001 {
                    self.blend_pixel(px, py, r, g, b_ch, cov * alpha_max);
                }
            }
        }
    }

    fn stroke_rounded_rect(&mut self, rect: Box2, radius: f32, thickness: f32, argb: u32) {
        let (x0, y0, w, h) = (rect.x, rect.y, rect.w, rect.h);
        let (a_base, r, g, b_ch) = unpack_argb(argb);
        let alpha_max = f32::from(a_base) / 255.0;
        let rad = radius.min(w * 0.5).min(h * 0.5).max(0.0);
        let cx = x0 + w * 0.5;
        let cy = y0 + h * 0.5;
        let hx = w * 0.5 - rad;
        let hy = h * 0.5 - rad;
        let half_t = (thickness * 0.5).max(0.5);

        let min_x = (x0.floor() as i32 - 2).max(0);
        let max_x = ((x0 + w).ceil() as i32 + 2).min(self.width as i32 - 1);
        let min_y = (y0.floor() as i32 - 2).max(0);
        let max_y = ((y0 + h).ceil() as i32 + 2).min(self.height as i32 - 1);

        for py in min_y..=max_y {
            let dy = ((py as f32 + 0.5) - cy).abs() - hy;
            for px in min_x..=max_x {
                let dx = ((px as f32 + 0.5) - cx).abs() - hx;
                let dist = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - rad;
                let band = (half_t + 0.5 - dist.abs()).clamp(0.0, 1.0);
                if band > 0.001 {
                    self.blend_pixel(px, py, r, g, b_ch, band * alpha_max);
                }
            }
        }
    }

    fn draw_text(&mut self, text: &str, x: i32, y: i32, scale: i32, argb: u32) {
        let (a_base, r, g, b_ch) = unpack_argb(argb);
        let alpha = f32::from(a_base) / 255.0;
        let sc = scale.max(1);
        let mut cursor_x = x;
        for ch in text.chars() {
            let glyph = bitmap_glyph_5x7(ch);
            for (row, &bits) in glyph.iter().enumerate() {
                for col in 0..5 {
                    if (bits & (1 << (4 - col))) != 0 {
                        for sy in 0..sc {
                            for sx in 0..sc {
                                self.blend_pixel(
                                    cursor_x + col * sc + sx,
                                    y + row as i32 * sc + sy,
                                    r,
                                    g,
                                    b_ch,
                                    alpha,
                                );
                            }
                        }
                    }
                }
            }
            cursor_x += 6 * sc;
        }
    }
}

/// Renders a sleek Nightfall "Share My Setup" showcase card into an RGBA buffer.
/// Includes theme swatch strip, palette `#RRGGBB` hex pills, dock preview bar, and Glint 1.0 badge.
pub fn render_showcase_card_rgba(
    snapshot: &GlintProfileSnapshot,
    width: u32,
    height: u32,
) -> ShowcaseRgbaBuffer {
    let w = width.clamp(320, 2400);
    let h = height.clamp(180, 1400);
    let mut img = ShowcaseRgbaBuffer::new(w, h);
    let pal: SurfacePalette = snapshot.theme.tokens.palette;
    let prism = snapshot.theme.tokens.optics.prism_tint;

    let (_, top_r, top_g, top_b) = unpack_argb(pal.surface_top);
    let (_, mid_r, mid_g, mid_b) = unpack_argb(pal.surface_mid);
    let (_, bot_r, bot_g, bot_b) = unpack_argb(pal.surface_bottom);
    let (_, pr_r, pr_g, pr_b) = unpack_argb(prism);
    let (_, ac_r, ac_g, ac_b) = unpack_argb(pal.accent_primary);

    // 1. Multi-stop Nightfall backdrop gradient + dual Liquid Prism ambient blooms.
    let wf = w as f32;
    let hf = h as f32;
    for y in 0..h {
        let ty = y as f32 / hf.max(1.0);
        let (bg_r, bg_g, bg_b) = if ty < 0.55 {
            let k = ty / 0.55;
            (
                lerp_u8(top_r, mid_r, k),
                lerp_u8(top_g, mid_g, k),
                lerp_u8(top_b, mid_b, k),
            )
        } else {
            let k = (ty - 0.55) / 0.45;
            (
                lerp_u8(mid_r, bot_r, k),
                lerp_u8(mid_g, bot_g, k),
                lerp_u8(mid_b, bot_b, k),
            )
        };
        for x in 0..w {
            let tx = x as f32 / wf.max(1.0);
            let idx = ((y as usize) * (w as usize) + (x as usize)) * 4;
            img.rgba[idx] = bg_r;
            img.rgba[idx + 1] = bg_g;
            img.rgba[idx + 2] = bg_b;
            img.rgba[idx + 3] = 255;

            // Soft top-left Prism aura
            let d1 = ((tx - 0.18).powi(2) + (ty - 0.20).powi(2)).sqrt();
            let g1 = (1.0 - (d1 / 0.62)).max(0.0).powi(2) * 0.22;
            if g1 > 0.002 {
                img.blend_pixel(x as i32, y as i32, pr_r, pr_g, pr_b, g1);
            }
            // Soft bottom-right Glacier aura
            let d2 = ((tx - 0.84).powi(2) + (ty - 0.78).powi(2)).sqrt();
            let g2 = (1.0 - (d2 / 0.58)).max(0.0).powi(2) * 0.18;
            if g2 > 0.002 {
                img.blend_pixel(x as i32, y as i32, ac_r, ac_g, ac_b, g2);
            }
        }
    }

    let pad = (wf * 0.045).round().max(16.0);
    let card_x = pad;
    let card_y = pad;
    let card_w = wf - 2.0 * pad;
    let card_h = hf - 2.0 * pad;
    let card_r = (card_h * 0.055).clamp(14.0, 28.0);

    // 2. Main frosted Nightfall showcase glass card + specular hairline rim
    img.fill_rounded_rect(
        card_x,
        card_y,
        card_w,
        card_h,
        card_r,
        with_alpha(pal.surface_mid, 215),
    );
    img.stroke_rounded_rect(
        b(card_x, card_y, card_w, card_h),
        card_r,
        1.5,
        with_alpha(pal.rim_top, 96),
    );

    let inner_pad = (card_w * 0.045).round().max(14.0);
    let title_scale = ((wf / 400.0).round() as i32).clamp(1, 3);
    let body_scale = ((wf / 600.0).round() as i32).clamp(1, 2);

    // 3. Header: Setup name + Theme family + Subtle Glint 1.0 badge
    let title_x = (card_x + inner_pad) as i32;
    let title_y = (card_y + inner_pad) as i32;
    let header_title: String = snapshot
        .profile_name
        .to_ascii_uppercase()
        .chars()
        .take(28)
        .collect();
    img.draw_text(
        &header_title,
        title_x,
        title_y,
        title_scale,
        pal.ink_primary,
    );

    let sub_text = format!(
        "{}  |  {} APPS  |  {} WIDGETS",
        snapshot.theme.family.display_name().to_ascii_uppercase(),
        snapshot.dock.pinned_apps.len(),
        snapshot.widgets.len()
    );
    img.draw_text(
        &sub_text,
        title_x,
        title_y + 10 * title_scale,
        body_scale,
        pal.ink_secondary,
    );

    // Subtle top-right GLINT 1.0 badge
    let badge_w = (108.0 * (wf / 1200.0)).clamp(64.0, 130.0);
    let badge_h = (30.0 * (hf / 675.0)).clamp(18.0, 34.0);
    let badge_x = card_x + card_w - inner_pad - badge_w;
    let badge_y = card_y + inner_pad;
    img.fill_rounded_rect(
        badge_x,
        badge_y,
        badge_w,
        badge_h,
        badge_h * 0.5,
        with_alpha(pal.accent_primary, 42),
    );
    img.stroke_rounded_rect(
        b(badge_x, badge_y, badge_w, badge_h),
        badge_h * 0.5,
        1.0,
        with_alpha(pal.accent_primary, 130),
    );
    img.draw_text(
        "GLINT 1.0",
        (badge_x + badge_w * 0.16) as i32,
        (badge_y + (badge_h - (7 * body_scale) as f32) * 0.5) as i32,
        body_scale,
        pal.accent_primary,
    );

    // 4. Theme Swatch Strip + Palette Hex Pills
    let swatches: [(&str, u32); 6] = [
        ("SURFACE", pal.surface_top),
        ("MID", pal.surface_mid),
        ("ACCENT", pal.accent_primary),
        ("WARM", pal.accent_warm),
        ("DANGER", pal.accent_danger),
        ("PRISM", prism),
    ];
    let strip_y = card_y + card_h * 0.27;
    let strip_w = card_w - 2.0 * inner_pad;
    let sw_gap = (strip_w * 0.022).max(6.0);
    let sw_w = ((strip_w - sw_gap * 5.0) / 6.0).max(24.0);
    let sw_h = (card_h * 0.25).clamp(32.0, 140.0);

    for (i, (_, color)) in swatches.iter().enumerate() {
        let sx = card_x + inner_pad + i as f32 * (sw_w + sw_gap);
        img.fill_rounded_rect(sx, strip_y, sw_w, sw_h, 12.0, with_alpha(*color, 255));
        img.stroke_rounded_rect(
            b(sx, strip_y, sw_w, sw_h),
            12.0,
            1.2,
            with_alpha(pal.rim_top, 110),
        );

        // Palette hex pill directly beneath each swatch
        let pill_y = strip_y + sw_h + (card_h * 0.025).max(5.0);
        let pill_h = (22.0 * (hf / 675.0)).clamp(12.0, 26.0);
        img.fill_rounded_rect(
            sx,
            pill_y,
            sw_w,
            pill_h,
            pill_h * 0.5,
            with_alpha(pal.tile_fill, 64),
        );
        let hex = format!("#{:06X}", color & 0x00ff_ffff);
        img.draw_text(
            &hex,
            (sx + (sw_w - (hex.len() as f32 * 6.0 * body_scale as f32)).max(4.0) * 0.5) as i32,
            (pill_y + (pill_h - (7 * body_scale) as f32) * 0.5) as i32,
            body_scale,
            pal.ink_primary,
        );
    }

    // 5. Miniature Nightfall Segmented Dock Preview Bar along the bottom of the card
    let dock_y = card_y + card_h - inner_pad - (card_h * 0.16).clamp(24.0, 72.0);
    let dock_h = (card_h * 0.13).clamp(20.0, 54.0);
    let dock_r = dock_h * 0.5;
    let dock_total_w = (strip_w * 0.90).max(160.0);
    let dock_x = card_x + (card_w - dock_total_w) * 0.5;
    let pill_gap = (dock_total_w * 0.015).max(4.0);

    // 5 proportional Nightfall dock pills: Clock, Status, Center Pill, App Capsule, CPU/Desk
    let weights = [0.14f32, 0.11, 0.25, 0.34, 0.16];
    let mut cur_x = dock_x;
    for (idx, &wt) in weights.iter().enumerate() {
        let pw = (dock_total_w - pill_gap * 4.0) * wt;
        img.fill_rounded_rect(
            cur_x,
            dock_y,
            pw,
            dock_h,
            dock_r,
            with_alpha(pal.surface_top, 235),
        );
        img.stroke_rounded_rect(
            b(cur_x, dock_y, pw, dock_h),
            dock_r,
            1.0,
            with_alpha(pal.rim_top, 115),
        );

        if idx == 2 {
            // Center Dynamic Pill accent dot + progress line
            let dot = (dock_h * 0.36).max(6.0);
            img.fill_rounded_rect(
                cur_x + dock_h * 0.28,
                dock_y + (dock_h - dot) * 0.5,
                dot,
                dot,
                dot * 0.5,
                with_alpha(pal.accent_primary, 240),
            );
            let bar_w = (pw * 0.48).max(12.0);
            img.fill_rounded_rect(
                cur_x + dock_h * 0.28 + dot + 8.0,
                dock_y + dock_h * 0.44,
                bar_w,
                (dock_h * 0.14).max(2.0),
                2.0,
                with_alpha(pal.ink_secondary, 180),
            );
        } else if idx == 3 {
            // App Dock capsule with glowing miniature app tiles + active white indicator bar
            let slots = 5usize;
            let icon_s = (dock_h * 0.54).max(8.0);
            let step = (pw - icon_s) / (slots as f32);
            let tile_colors = [
                pal.accent_primary,
                pal.accent_warm,
                prism,
                0xff6e_e7b7,
                0xffc0_84fc,
            ];
            for (s, &tc) in tile_colors.iter().enumerate() {
                let ix = cur_x + step * 0.5 + s as f32 * step;
                let iy = dock_y + (dock_h - icon_s) * 0.45;
                img.fill_rounded_rect(ix, iy, icon_s, icon_s, icon_s * 0.28, with_alpha(tc, 225));
                if s == 2 {
                    // Signature Nightfall active glowing white underline bar
                    img.fill_rounded_rect(
                        ix + icon_s * 0.15,
                        dock_y + dock_h - 4.5,
                        icon_s * 0.70,
                        2.5,
                        1.2,
                        pal.ink_primary,
                    );
                }
            }
        }
        cur_x += pw + pill_gap;
    }

    img
}

struct WicComGuard {
    should_uninit: bool,
}

impl WicComGuard {
    fn enter() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self {
            should_uninit: hr == S_OK || hr == S_FALSE,
        }
    }
}

impl Drop for WicComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

/// Encodes a `ShowcaseRgbaBuffer` to a real PNG file on disk using Win32 Windows Imaging Component (WIC).
pub fn save_showcase_png(image: &ShowcaseRgbaBuffer, path: &Path) -> Result<(), ProfileSyncError> {
    let expected = (image.width as usize)
        .checked_mul(image.height as usize)
        .and_then(|p| p.checked_mul(4))
        .ok_or_else(|| ProfileSyncError::WicError("image dimensions overflow".into()))?;
    if image.width == 0 || image.height == 0 || image.rgba.len() != expected {
        return Err(ProfileSyncError::WicError(
            "invalid RGBA buffer dimensions".into(),
        ));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| ProfileSyncError::Io(e.to_string()))?;
    }

    // Convert RGBA -> BGRA for universal WIC PNG encoder acceptance (`GUID_WICPixelFormat32bppBGRA`).
    let mut bgra = Vec::with_capacity(image.rgba.len());
    for &[r, g, b_ch, a] in image.rgba.as_chunks::<4>().0 {
        bgra.push(b_ch);
        bgra.push(g);
        bgra.push(r);
        bgra.push(a);
    }

    let _com = WicComGuard::enter();
    let path_str = path.to_string_lossy();
    let wide_path = HSTRING::from(path_str.as_ref());

    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| ProfileSyncError::WicError(format!("WIC factory: {e}")))?;
        let stream = factory
            .CreateStream()
            .map_err(|e| ProfileSyncError::WicError(format!("CreateStream: {e}")))?;
        stream
            .InitializeFromFilename(&wide_path, GENERIC_WRITE.0)
            .map_err(|e| ProfileSyncError::WicError(format!("InitializeFromFilename: {e}")))?;

        let encoder = factory
            .CreateEncoder(&GUID_ContainerFormatPng, ptr::null())
            .map_err(|e| ProfileSyncError::WicError(format!("CreateEncoder: {e}")))?;
        encoder
            .Initialize(&stream, WICBitmapEncoderNoCache)
            .map_err(|e| ProfileSyncError::WicError(format!("Encoder::Initialize: {e}")))?;

        let mut frame_opt: Option<IWICBitmapFrameEncode> = None;
        let mut props_opt: Option<IPropertyBag2> = None;
        encoder
            .CreateNewFrame(&mut frame_opt, &mut props_opt)
            .map_err(|e| ProfileSyncError::WicError(format!("CreateNewFrame: {e}")))?;
        let frame = frame_opt.ok_or_else(|| {
            ProfileSyncError::WicError("CreateNewFrame returned null frame".into())
        })?;
        frame
            .Initialize(props_opt.as_ref())
            .map_err(|e| ProfileSyncError::WicError(format!("Frame::Initialize: {e}")))?;
        frame
            .SetSize(image.width, image.height)
            .map_err(|e| ProfileSyncError::WicError(format!("SetSize: {e}")))?;

        let mut pixel_fmt = GUID_WICPixelFormat32bppBGRA;
        frame
            .SetPixelFormat(&mut pixel_fmt)
            .map_err(|e| ProfileSyncError::WicError(format!("SetPixelFormat: {e}")))?;

        let stride = image.width.saturating_mul(4);
        frame
            .WritePixels(image.height, stride, &bgra)
            .map_err(|e| ProfileSyncError::WicError(format!("WritePixels: {e}")))?;
        frame
            .Commit()
            .map_err(|e| ProfileSyncError::WicError(format!("Frame::Commit: {e}")))?;
        encoder
            .Commit()
            .map_err(|e| ProfileSyncError::WicError(format!("Encoder::Commit: {e}")))?;
    }
    Ok(())
}

/// Generates and saves a complete "Share My Setup" PNG card for `snapshot`.
pub fn generate_setup_showcase_png(
    snapshot: &GlintProfileSnapshot,
    output_path: &Path,
    width: u32,
    height: u32,
) -> Result<ShowcaseRgbaBuffer, ProfileSyncError> {
    snapshot.validate()?;
    let img = render_showcase_card_rgba(snapshot, width, height);
    save_showcase_png(&img, output_path)?;
    Ok(img)
}

#[inline]
fn unpack_argb(argb: u32) -> (u8, u8, u8, u8) {
    (
        (argb >> 24) as u8,
        (argb >> 16) as u8,
        (argb >> 8) as u8,
        argb as u8,
    )
}

#[inline]
fn with_alpha(argb: u32, alpha: u8) -> u32 {
    (u32::from(alpha) << 24) | (argb & 0x00ff_ffff)
}

#[inline]
fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    (f32::from(a) + (f32::from(b) - f32::from(a)) * t.clamp(0.0, 1.0))
        .round()
        .clamp(0.0, 255.0) as u8
}

/// Compact 5×7 ASCII bitmap font for crisp showcase labels, hex pills, and Glint badge.
fn bitmap_glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        '#' => [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '|' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        _ => [0x00; 7],
    }
}

fn write_atomic(path: &Path, data: &[u8]) -> Result<(), ProfileSyncError> {
    let parent = path
        .parent()
        .ok_or_else(|| ProfileSyncError::Io("invalid target path".into()))?;
    fs::create_dir_all(parent).map_err(|e| ProfileSyncError::Io(e.to_string()))?;
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce)
        .map_err(|_| ProfileSyncError::Io("OS CSPRNG unavailable".into()))?;
    let stem = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("profile");
    let tmp = parent.join(format!(
        "{stem}.{}.{:016x}.tmp",
        std::process::id(),
        u64::from_le_bytes(nonce)
    ));
    fs::write(&tmp, data).map_err(|e| ProfileSyncError::Io(e.to_string()))?;
    if fs::rename(&tmp, path).is_ok() {
        return Ok(());
    }
    let res = fs::write(path, data).map_err(|e| ProfileSyncError::Io(e.to_string()));
    let _ = fs::remove_file(&tmp);
    res
}

pub fn default_profiles_dir() -> PathBuf {
    shell::data_file("profiles")
}

// ============================================================================
// Responsive Profile Sync & Setup Showcase Layout (All 9 Viewports)
// ============================================================================

#[derive(Clone, Debug, PartialEq)]
pub struct ProfileSyncLayout {
    pub panel: Box2,
    pub preview_card: Box2,
    pub sync_controls: Box2,
    pub action_footer: Box2,
}

impl ProfileSyncLayout {
    pub fn compute(metrics: &ResponsiveMetrics) -> Self {
        let (ideal_w, ideal_h) = match metrics.class {
            ViewportClass::Ultrawide => (660.0, 520.0),
            ViewportClass::Standard => (620.0, 490.0),
            ViewportClass::Portrait => (metrics.usable_overlay_w.min(460.0), 560.0),
            ViewportClass::Compact => (520.0, 440.0),
        };
        let panel = metrics.centered_overlay(ideal_w, ideal_h);
        let pad = 16.0;
        let gap = 10.0;
        let inner_w = (panel.w - 2.0 * pad).max(160.0);
        let inner_h = (panel.h - 2.0 * pad).max(120.0);

        let footer_h = 40.0;
        let preview_h = ((inner_h - footer_h - 2.0 * gap) * 0.56).floor().max(48.0);
        let sync_h = (inner_h - footer_h - 2.0 * gap - preview_h).max(32.0);

        let preview_card = b(panel.x + pad, panel.y + pad, inner_w, preview_h);
        let sync_controls = b(
            panel.x + pad,
            preview_card.y + preview_card.h + gap,
            inner_w,
            sync_h,
        );
        let action_footer = b(
            panel.x + pad,
            sync_controls.y + sync_controls.h + gap,
            inner_w,
            footer_h,
        );

        Self {
            panel,
            preview_card,
            sync_controls,
            action_footer,
        }
    }

    pub fn satisfies_invariants(&self, metrics: &ResponsiveMetrics) -> bool {
        metrics.is_non_overlapping(self.panel)
            && rect_inside(self.preview_card, self.panel)
            && rect_inside(self.sync_controls, self.panel)
            && rect_inside(self.action_footer, self.panel)
            && rects_disjoint(self.preview_card, self.sync_controls)
            && rects_disjoint(self.sync_controls, self.action_footer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use data_encoding::HEXLOWER;

    #[test]
    fn sha256_and_pbkdf2_hmac_sha256_match_standard_rfc_vectors() {
        // FIPS 180-4 SHA-256("abc")
        assert_eq!(
            HEXLOWER.encode(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // RFC 6070 / PBKDF2-HMAC-SHA256 vector: password="password", salt="salt", c=1, dkLen=32
        let dk1 = pbkdf2_hmac_sha256_32(b"password", b"salt", 1);
        assert_eq!(
            HEXLOWER.encode(&dk1),
            "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b"
        );
        // c=2
        let dk2 = pbkdf2_hmac_sha256_32(b"password", b"salt", 2);
        assert_eq!(
            HEXLOWER.encode(&dk2),
            "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43"
        );
    }

    #[test]
    fn glintprofile_path_normalization_cross_pc_drives_and_secret_rejection() {
        let pc_a = PathEnvironment {
            user_profile: r"C:\Users\Alex".into(),
            local_appdata: r"C:\Users\Alex\AppData\Local".into(),
            appdata: r"C:\Users\Alex\AppData\Roaming".into(),
            program_files: r"C:\Program Files".into(),
            program_files_x86: r"C:\Program Files (x86)".into(),
            system_drive: "C:".into(),
        };
        let pc_b = PathEnvironment {
            user_profile: r"D:\Users\WorkLaptop".into(),
            local_appdata: r"D:\Users\WorkLaptop\AppData\Local".into(),
            appdata: r"D:\Users\WorkLaptop\AppData\Roaming".into(),
            program_files: r"D:\Program Files".into(),
            program_files_x86: r"D:\Program Files (x86)".into(),
            system_drive: "D:".into(),
        };

        let p_user = normalize_path_for_export(r"C:\Users\Alex\Tools\glint-cli.exe", None, &pc_a);
        assert_eq!(p_user.portable, r"%USERPROFILE%\Tools\glint-cli.exe");
        let resolved_user = resolve_portable_path(&p_user, &pc_b, |p| {
            p.eq_ignore_ascii_case(r"D:\Users\WorkLaptop\Tools\glint-cli.exe")
        });
        assert_eq!(
            resolved_user,
            ResolvedPath::Direct(r"D:\Users\WorkLaptop\Tools\glint-cli.exe".into())
        );

        // C:\Games\App.exe moved to D:\Games\App.exe on target PC!
        let p_drive = normalize_path_for_export(
            r"C:\Games\Studio\studio.exe",
            Some("Glint.Studio!App".into()),
            &pc_a,
        );
        let resolved_drive = resolve_portable_path(&p_drive, &pc_b, |p| {
            p.eq_ignore_ascii_case(r"D:\Games\Studio\studio.exe")
        });
        assert_eq!(
            resolved_drive,
            ResolvedPath::AlternateDrive(r"D:\Games\Studio\studio.exe".into())
        );

        // Missing on every drive -> falls back to AUMID shell:AppsFolder!
        let resolved_aumid = resolve_portable_path(&p_drive, &pc_b, |_| false);
        assert_eq!(
            resolved_aumid,
            ResolvedPath::AumidFallback(r"shell:AppsFolder\Glint.Studio!App".into())
        );

        // Secret rejection check
        let mut leaky = GlintProfileSnapshot::default();
        leaky.snippets.push(SnippetSnapshot {
            trigger: ";tok".into(),
            body: "Authorization: Bearer super-secret-jwt".into(),
            pack: "dev".into(),
        });
        assert_eq!(
            leaky.validate(),
            Err(ProfileSyncError::SecretRejected("snippets"))
        );
    }

    #[test]
    fn e2ee_chacha20poly1305_sync_round_trip_and_tamper_rejection() {
        let mut snap = GlintProfileSnapshot {
            profile_name: "Studio Desk Pro".into(),
            theme: MaterialFamily::LiquidGlass.preset_file(),
            ..Default::default()
        };
        snap.hotkeys
            .insert(FeatureId::F01CommandPalette, "Alt+Space".into());
        snap.widgets.push(WidgetPlacementSnapshot {
            widget_id: "weather-radar".into(),
            column: 0,
            row: 0,
            stack_group: None,
            workspace_profile: Some("Coding".into()),
        });

        let blob = encrypt_profile_e2ee(&snap, "correct-horse-glint-battery!", 12_000).unwrap();
        assert_eq!(blob.magic, E2EE_BLOB_MAGIC);
        assert!(!blob.ciphertext_b64.contains("Studio Desk Pro"));

        let decrypted = decrypt_profile_e2ee(&blob, "correct-horse-glint-battery!").unwrap();
        assert_eq!(decrypted, snap);

        // Wrong passphrase rejected
        assert_eq!(
            decrypt_profile_e2ee(&blob, "wrong-passphrase"),
            Err(ProfileSyncError::DecryptionFailed)
        );

        // Header/AAD tampering rejected
        let mut tampered_header = blob.clone();
        tampered_header.iterations += 1;
        assert_eq!(
            decrypt_profile_e2ee(&tampered_header, "correct-horse-glint-battery!"),
            Err(ProfileSyncError::DecryptionFailed)
        );

        // Ciphertext bitflip rejected
        let mut ct_bytes = BASE64.decode(blob.ciphertext_b64.as_bytes()).unwrap();
        ct_bytes[0] ^= 0x01;
        let mut tampered_ct = blob;
        tampered_ct.ciphertext_b64 = BASE64.encode(&ct_bytes);
        assert_eq!(
            decrypt_profile_e2ee(&tampered_ct, "correct-horse-glint-battery!"),
            Err(ProfileSyncError::DecryptionFailed)
        );
    }

    #[test]
    fn showcase_card_renderer_and_wic_png_encoder_produce_valid_png() {
        let mut snap = GlintProfileSnapshot {
            profile_name: "Nightfall Workstation".into(),
            theme: MaterialFamily::NightfallObsidian.preset_file(),
            ..Default::default()
        };
        snap.dock.pinned_apps.push(PinnedAppEntry {
            name: "Terminal".into(),
            path: PortablePath {
                portable: "%LOCALAPPDATA%\\Microsoft\\WindowsApps\\wt.exe".into(),
                aumid_fallback: None,
                original_drive: Some('C'),
            },
        });
        snap.widgets.push(WidgetPlacementSnapshot {
            widget_id: "gpu-telemetry".into(),
            column: 1,
            row: 0,
            stack_group: None,
            workspace_profile: None,
        });

        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let png_path = std::env::temp_dir().join(format!(
            "glint-showcase-{}-{:016x}.png",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));

        let img = generate_setup_showcase_png(&snap, &png_path, 640, 360).unwrap();
        assert_eq!(img.rgba.len(), 640 * 360 * 4);
        // Ensure pixels have real visual variance (not blank/all-zero).
        let unique_bytes: std::collections::HashSet<u8> =
            img.rgba.iter().step_by(4).copied().collect();
        assert!(unique_bytes.len() > 16);

        let png_bytes = fs::read(&png_path).unwrap();
        assert!(png_bytes.len() > 256);
        // Standard PNG signature: 89 50 4E 47 0D 0A 1A 0A
        assert_eq!(
            &png_bytes[..8],
            &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
        );
        // IHDR chunk width (bytes 16..20) & height (bytes 20..24) in big-endian
        assert_eq!(
            u32::from_be_bytes([png_bytes[16], png_bytes[17], png_bytes[18], png_bytes[19]]),
            640
        );
        assert_eq!(
            u32::from_be_bytes([png_bytes[20], png_bytes[21], png_bytes[22], png_bytes[23]]),
            360
        );

        let _ = fs::remove_file(&png_path);
    }
}
