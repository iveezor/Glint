//! Feature #24: Declarative Widget SDK & Community Theme/Widget Marketplace.
//!
//! Provides:
//! - Safe sandboxed `.glintwidget` declarative manifest schema ([`WidgetManifest`]) with
//!   explicit capability allowlists (`HttpDomain`, `TelemetryGpu`, `LocalFileReadOnly`),
//!   constrained declarative UI tree nodes (`Stack`, `Row`, `Text`, `Metric`, `Sparkline`,
//!   `RadialGauge`, `Button`, `List`), typed data bindings, and rate-limited refresh intervals.
//! - Strict [`SandboxValidator`] rejecting undeclared HTTP hosts, SSRF/loopback/non-HTTPS URLs,
//!   path traversal, script injection, excessive tree depth/nodes, and oversized payloads,
//!   plus runtime token-bucket [`SandboxRateLimiter`] and automatic [`ThemeTokens`] inheritance
//!   across Nightfall Obsidian, Frosted Frost, Liquid Glass, OLED Pure Black, Warm Slate, and
//!   Solar Adaptive.
//! - Marketplace Gallery ([`MarketplaceRegistry`], curated built-in catalog, static registry
//!   JSON parser) with **Win32 BCrypt ECDSA P-256 + SHA-256** cryptographic signature
//!   verification (matching `src/update/manifest.rs`) and atomic install/uninstall under
//!   `%LOCALAPPDATA%\Glint\marketplace\widgets\`.

use crate::{
    shell,
    suite::widgets_v2::engine_v2::write_atomic_bytes,
    theme_studio::{MaterialFamily, ThemeTokens},
};
use data_encoding::HEXLOWER;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fmt, fs,
    path::{Path, PathBuf},
};
use windows::Win32::Security::Cryptography::{
    BCryptDestroyKey, BCryptHash, BCryptImportKeyPair, BCryptVerifySignature,
    BCRYPT_ECCPUBLIC_BLOB, BCRYPT_ECDSA_P256_ALG_HANDLE, BCRYPT_FLAGS, BCRYPT_KEY_HANDLE,
    BCRYPT_SHA256_ALG_HANDLE,
};

pub const WIDGET_SDK_SCHEMA_VERSION: u32 = 1;
pub const WIDGET_FILE_EXTENSION: &str = "glintwidget";
pub const MAX_WIDGET_MANIFEST_BYTES: usize = 64 * 1024;
pub const MAX_REGISTRY_JSON_BYTES: usize = 512 * 1024;
pub const MAX_UI_TREE_NODES: usize = 128;
pub const MAX_UI_TREE_DEPTH: usize = 8;
pub const MAX_HTTP_BINDINGS: usize = 4;
pub const MIN_REFRESH_INTERVAL_SECS: u32 = 5;
pub const MAX_REFRESH_INTERVAL_SECS: u32 = 86_400;

/// Domain separation prefix matching Glint's updater ECDSA signing discipline.
pub const MARKETPLACE_SIGNING_DOMAIN: &str = "Glint/Marketplace/Widget/v1";
/// Official compiled-in ECDSA P-256 public key reused from Glint's signed updater.
pub const OFFICIAL_PUBLIC_KEY_HEX: &str = include_str!("../../update/public-key.hex");

// ============================================================================
// Declarative `.glintwidget` Manifest Schema
// ============================================================================

/// Explicit sandbox capabilities a declarative `.glintwidget` may request.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WidgetCapability {
    /// Outbound HTTPS GET strictly limited to this exact hostname (no wildcards/IPs/localhost).
    HttpDomain { host: String },
    /// Read-only access to Glint's local DXGI/NVML GPU telemetry snapshot.
    TelemetryGpu,
    /// Read-only access to a strictly relative file beneath `%LOCALAPPDATA%\Glint\sandbox-data\`.
    LocalFileReadOnly { relative_path: String },
}

/// Data source bound into declarative widget nodes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum BindingSource {
    HttpJson { url: String, json_pointer: String },
    GpuMetric { field: String },
    LocalTextFile { relative_path: String },
    Static { value: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataBinding {
    pub key: String,
    #[serde(flatten)]
    pub source: BindingSource,
    #[serde(default)]
    pub fallback: String,
}

/// Semantic color tokens automatically resolved from active `ThemeTokens`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorToken {
    #[default]
    Primary,
    Secondary,
    Muted,
    Accent,
    Warm,
    Danger,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextStyleToken {
    Title,
    #[default]
    Body,
    Caption,
    MetricLarge,
    Mono,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlignMode {
    #[default]
    Start,
    Center,
    End,
    SpaceBetween,
}

/// Constrained declarative UI tree nodes guaranteeing Nightfall visual cohesion.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WidgetNode {
    Stack {
        #[serde(default = "default_gap")]
        gap: f32,
        #[serde(default = "default_padding")]
        padding: f32,
        children: Vec<WidgetNode>,
    },
    Row {
        #[serde(default = "default_gap")]
        gap: f32,
        #[serde(default)]
        align: AlignMode,
        children: Vec<WidgetNode>,
    },
    Text {
        value: String,
        #[serde(default)]
        style: TextStyleToken,
        #[serde(default)]
        tone: ColorToken,
    },
    Metric {
        label: String,
        value_binding: String,
        #[serde(default)]
        unit: String,
        #[serde(default)]
        tone: ColorToken,
    },
    Sparkline {
        series_binding: String,
        #[serde(default)]
        tone: ColorToken,
        #[serde(default = "default_sparkline_h")]
        height: f32,
    },
    RadialGauge {
        value_binding: String,
        #[serde(default = "default_gauge_max")]
        max: f32,
        label: String,
        #[serde(default)]
        tone: ColorToken,
    },
    Button {
        label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action_url: Option<String>,
        #[serde(default)]
        tone: ColorToken,
    },
    List {
        items_binding: String,
        #[serde(default = "default_max_items")]
        max_items: usize,
        #[serde(default)]
        empty_text: String,
    },
}

fn default_gap() -> f32 {
    8.0
}
fn default_padding() -> f32 {
    14.0
}
fn default_sparkline_h() -> f32 {
    44.0
}
fn default_gauge_max() -> f32 {
    100.0
}
fn default_max_items() -> usize {
    5
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WidgetSizeSpec {
    pub width_dip: f32,
    pub height_dip: f32,
}

impl Default for WidgetSizeSpec {
    fn default() -> Self {
        Self {
            width_dip: 310.0,
            height_dip: 172.0,
        }
    }
}

/// Complete `.glintwidget` declarative manifest.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WidgetManifest {
    #[serde(default = "default_sdk_schema")]
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub size: WidgetSizeSpec,
    #[serde(default)]
    pub capabilities: Vec<WidgetCapability>,
    #[serde(default)]
    pub data_bindings: Vec<DataBinding>,
    #[serde(default = "default_refresh_secs")]
    pub refresh_interval_secs: u32,
    pub root: WidgetNode,
}

fn default_sdk_schema() -> u32 {
    WIDGET_SDK_SCHEMA_VERSION
}
fn default_refresh_secs() -> u32 {
    60
}

impl WidgetManifest {
    pub fn from_json(json: &str) -> Result<Self, SandboxError> {
        if json.len() > MAX_WIDGET_MANIFEST_BYTES {
            return Err(SandboxError::PayloadTooLarge {
                bytes: json.len(),
                max: MAX_WIDGET_MANIFEST_BYTES,
            });
        }
        let manifest: Self =
            serde_json::from_str(json).map_err(|e| SandboxError::InvalidJson(e.to_string()))?;
        SandboxValidator::validate_manifest(&manifest)?;
        Ok(manifest)
    }

    pub fn to_json_pretty(&self) -> Result<String, SandboxError> {
        SandboxValidator::validate_manifest(self)?;
        serde_json::to_string_pretty(self).map_err(|e| SandboxError::InvalidJson(e.to_string()))
    }
}

// ============================================================================
// Automatic ThemeTokens Inheritance (Nightfall / Frost / OLED / Liquid Glass)
// ============================================================================

/// Concrete optical & color tokens automatically inherited by every SDK widget.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedWidgetStyle {
    pub surface_stops: [(f32, u32); 3],
    pub rim_stops: [(f32, u32); 3],
    pub corner_radius_dip: f32,
    pub frost_sigma: f32,
    pub is_light: bool,
    pub ink_primary: u32,
    pub ink_secondary: u32,
    pub ink_muted: u32,
    pub accent_primary: u32,
    pub accent_warm: u32,
    pub accent_danger: u32,
    pub tile_fill: u32,
    pub hover_fill: u32,
    pub prism_tint: u32,
}

impl ResolvedWidgetStyle {
    pub fn from_theme_tokens(tokens: &ThemeTokens, dpi_scale: f32, yield_gpu: bool) -> Self {
        Self {
            surface_stops: tokens.surface_stops(),
            rim_stops: tokens.rim_stops(),
            corner_radius_dip: tokens.scaled_radius(24.0),
            frost_sigma: tokens.effective_frost_sigma(dpi_scale, yield_gpu, false),
            is_light: tokens.palette.is_light,
            ink_primary: tokens.palette.ink_primary,
            ink_secondary: tokens.palette.ink_secondary,
            ink_muted: tokens.palette.ink_muted,
            accent_primary: tokens.palette.accent_primary,
            accent_warm: tokens.palette.accent_warm,
            accent_danger: tokens.palette.accent_danger,
            tile_fill: tokens.palette.tile_fill,
            hover_fill: tokens.palette.hover_fill,
            prism_tint: tokens.optics.prism_tint,
        }
    }

    pub fn resolve_tone(&self, tone: ColorToken) -> u32 {
        match tone {
            ColorToken::Primary => self.ink_primary,
            ColorToken::Secondary => self.ink_secondary,
            ColorToken::Muted => self.ink_muted,
            ColorToken::Accent => self.accent_primary,
            ColorToken::Warm => self.accent_warm,
            ColorToken::Danger => self.accent_danger,
        }
    }
}

// ============================================================================
// Strict Capability Sandbox Validator & Rate Limiter
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SandboxError {
    PayloadTooLarge {
        bytes: usize,
        max: usize,
    },
    InvalidJson(String),
    UnsupportedSchema(u32),
    InvalidMetadata(&'static str),
    InvalidVersion(String),
    PathTraversal(String),
    ScriptInjection {
        field: String,
        pattern: &'static str,
    },
    InvalidUrl(String),
    UndeclaredHttpHost(String),
    UndeclaredCapability(&'static str),
    RateLimitViolation(String),
    TreeLimitExceeded(String),
    InvalidSignature(String),
    Io(String),
}

impl fmt::Display for SandboxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PayloadTooLarge { bytes, max } => {
                write!(f, "manifest payload too large ({bytes} > {max} bytes)")
            }
            Self::InvalidJson(e) => write!(f, "invalid widget manifest JSON: {e}"),
            Self::UnsupportedSchema(v) => write!(f, "unsupported widget SDK schema version {v}"),
            Self::InvalidMetadata(field) => write!(f, "invalid widget metadata field `{field}`"),
            Self::InvalidVersion(v) => write!(f, "invalid semantic version `{v}`"),
            Self::PathTraversal(p) => write!(f, "rejected unsafe local file path `{p}`"),
            Self::ScriptInjection { field, pattern } => {
                write!(
                    f,
                    "rejected script/command injection `{pattern}` in `{field}`"
                )
            }
            Self::InvalidUrl(u) => write!(f, "rejected unsafe or non-HTTPS URL `{u}`"),
            Self::UndeclaredHttpHost(h) => {
                write!(f, "HTTP host `{h}` is not declared in widget capabilities")
            }
            Self::UndeclaredCapability(cap) => {
                write!(f, "binding uses undeclared capability `{cap}`")
            }
            Self::RateLimitViolation(msg) => write!(f, "rate-limit violation: {msg}"),
            Self::TreeLimitExceeded(msg) => write!(f, "UI tree constraint exceeded: {msg}"),
            Self::InvalidSignature(msg) => write!(f, "signature verification failed: {msg}"),
            Self::Io(e) => write!(f, "marketplace I/O error: {e}"),
        }
    }
}

impl std::error::Error for SandboxError {}

const FORBIDDEN_INJECTION_PATTERNS: &[&str] = &[
    "<script",
    "</script",
    "javascript:",
    "vbscript:",
    "data:text/html",
    "onerror=",
    "onload=",
    "onclick=",
    "eval(",
    "function(",
    "powershell",
    "cmd.exe",
    "mshta",
    "wscript",
    "cscript",
    "$(",
];

pub struct SandboxValidator;

impl SandboxValidator {
    /// Performs full static security and structural validation of a `.glintwidget` manifest.
    pub fn validate_manifest(m: &WidgetManifest) -> Result<(), SandboxError> {
        if m.schema_version != WIDGET_SDK_SCHEMA_VERSION {
            return Err(SandboxError::UnsupportedSchema(m.schema_version));
        }
        if !is_valid_widget_id(&m.id) {
            return Err(SandboxError::InvalidMetadata("id"));
        }
        validate_safe_text("name", &m.name, 1, 64)?;
        validate_safe_text("author", &m.author, 1, 64)?;
        validate_safe_text("description", &m.description, 0, 256)?;
        parse_semver(&m.version).ok_or_else(|| SandboxError::InvalidVersion(m.version.clone()))?;

        if !m.size.width_dip.is_finite()
            || !m.size.height_dip.is_finite()
            || !(140.0..=640.0).contains(&m.size.width_dip)
            || !(100.0..=480.0).contains(&m.size.height_dip)
        {
            return Err(SandboxError::InvalidMetadata("size"));
        }
        if !(MIN_REFRESH_INTERVAL_SECS..=MAX_REFRESH_INTERVAL_SECS)
            .contains(&m.refresh_interval_secs)
        {
            return Err(SandboxError::RateLimitViolation(format!(
                "refresh_interval_secs={} must be within {}..={}",
                m.refresh_interval_secs, MIN_REFRESH_INTERVAL_SECS, MAX_REFRESH_INTERVAL_SECS
            )));
        }

        // 1. Validate declared capability allowlist.
        let mut allowed_hosts = HashSet::new();
        let mut has_gpu = false;
        let mut allowed_files = HashSet::new();

        for cap in &m.capabilities {
            match cap {
                WidgetCapability::HttpDomain { host } => {
                    let clean = validate_allowed_host(host)?;
                    allowed_hosts.insert(clean);
                }
                WidgetCapability::TelemetryGpu => {
                    has_gpu = true;
                }
                WidgetCapability::LocalFileReadOnly { relative_path } => {
                    let norm = validate_sandbox_rel_path(relative_path)?;
                    allowed_files.insert(norm);
                }
            }
        }

        // 2. Validate data bindings against capability allowlist.
        let mut http_binding_count = 0usize;
        let mut binding_keys = HashSet::new();
        for binding in &m.data_bindings {
            if !is_valid_binding_key(&binding.key) {
                return Err(SandboxError::InvalidMetadata("data_bindings.key"));
            }
            if !binding_keys.insert(binding.key.clone()) {
                return Err(SandboxError::InvalidMetadata("duplicate_binding_key"));
            }
            validate_safe_text("data_bindings.fallback", &binding.fallback, 0, 128)?;

            match &binding.source {
                BindingSource::HttpJson { url, json_pointer } => {
                    http_binding_count += 1;
                    if http_binding_count > MAX_HTTP_BINDINGS {
                        return Err(SandboxError::RateLimitViolation(format!(
                            "at most {MAX_HTTP_BINDINGS} HTTP data bindings allowed per widget"
                        )));
                    }
                    let host = extract_and_validate_https_host(url)?;
                    if !allowed_hosts.contains(&host) {
                        return Err(SandboxError::UndeclaredHttpHost(host));
                    }
                    validate_safe_text("json_pointer", json_pointer, 1, 128)?;
                    if !json_pointer.starts_with('/') {
                        return Err(SandboxError::InvalidMetadata("json_pointer"));
                    }
                }
                BindingSource::GpuMetric { field } => {
                    if !has_gpu {
                        return Err(SandboxError::UndeclaredCapability("telemetry_gpu"));
                    }
                    if !matches!(
                        field.as_str(),
                        "vram_used_gb"
                            | "vram_total_gb"
                            | "vram_ratio"
                            | "gpu_load_pct"
                            | "temp_c"
                            | "fan_rpm"
                            | "adapter_name"
                    ) {
                        return Err(SandboxError::InvalidMetadata("gpu_metric.field"));
                    }
                }
                BindingSource::LocalTextFile { relative_path } => {
                    let norm = validate_sandbox_rel_path(relative_path)?;
                    if !allowed_files.contains(&norm) {
                        return Err(SandboxError::UndeclaredCapability("local_file_read_only"));
                    }
                }
                BindingSource::Static { value } => {
                    validate_safe_text("static.value", value, 0, 256)?;
                }
            }
        }

        // 3. Validate declarative UI tree depth, node count, bindings, URLs, and injection hygiene.
        let mut node_count = 0usize;
        validate_node(&m.root, 1, &mut node_count, &allowed_hosts, &binding_keys)?;
        Ok(())
    }

    /// Resolves a sandboxed read-only relative path safely beneath `sandbox_root`.
    pub fn resolve_sandboxed_file(
        sandbox_root: &Path,
        relative_path: &str,
    ) -> Result<PathBuf, SandboxError> {
        let norm = validate_sandbox_rel_path(relative_path)?;
        let mut out = sandbox_root.to_path_buf();
        for seg in norm.split('/') {
            out.push(seg);
        }
        Ok(out)
    }
}

fn validate_node(
    node: &WidgetNode,
    depth: usize,
    count: &mut usize,
    allowed_hosts: &HashSet<String>,
    binding_keys: &HashSet<String>,
) -> Result<(), SandboxError> {
    if depth > MAX_UI_TREE_DEPTH {
        return Err(SandboxError::TreeLimitExceeded(format!(
            "depth exceeds max {MAX_UI_TREE_DEPTH}"
        )));
    }
    *count += 1;
    if *count > MAX_UI_TREE_NODES {
        return Err(SandboxError::TreeLimitExceeded(format!(
            "node count exceeds max {MAX_UI_TREE_NODES}"
        )));
    }
    match node {
        WidgetNode::Stack {
            gap,
            padding,
            children,
        } => {
            if !gap.is_finite()
                || !(0.0..=48.0).contains(gap)
                || !padding.is_finite()
                || !(0.0..=48.0).contains(padding)
            {
                return Err(SandboxError::InvalidMetadata("stack.layout"));
            }
            for child in children {
                validate_node(child, depth + 1, count, allowed_hosts, binding_keys)?;
            }
        }
        WidgetNode::Row { gap, children, .. } => {
            if !gap.is_finite() || !(0.0..=48.0).contains(gap) {
                return Err(SandboxError::InvalidMetadata("row.gap"));
            }
            for child in children {
                validate_node(child, depth + 1, count, allowed_hosts, binding_keys)?;
            }
        }
        WidgetNode::Text { value, .. } => {
            validate_safe_text("text.value", value, 0, 256)?;
        }
        WidgetNode::Metric {
            label,
            value_binding,
            unit,
            ..
        } => {
            validate_safe_text("metric.label", label, 1, 48)?;
            validate_safe_text("metric.unit", unit, 0, 16)?;
            if !binding_keys.contains(value_binding) {
                return Err(SandboxError::InvalidMetadata("metric.value_binding"));
            }
        }
        WidgetNode::Sparkline {
            series_binding,
            height,
            ..
        } => {
            if !height.is_finite() || !(16.0..=180.0).contains(height) {
                return Err(SandboxError::InvalidMetadata("sparkline.height"));
            }
            if !binding_keys.contains(series_binding) {
                return Err(SandboxError::InvalidMetadata("sparkline.series_binding"));
            }
        }
        WidgetNode::RadialGauge {
            value_binding,
            max,
            label,
            ..
        } => {
            if !max.is_finite() || *max <= 0.0 {
                return Err(SandboxError::InvalidMetadata("radial_gauge.max"));
            }
            validate_safe_text("radial_gauge.label", label, 1, 48)?;
            if !binding_keys.contains(value_binding) {
                return Err(SandboxError::InvalidMetadata("radial_gauge.value_binding"));
            }
        }
        WidgetNode::Button {
            label, action_url, ..
        } => {
            validate_safe_text("button.label", label, 1, 48)?;
            if let Some(url) = action_url {
                let host = extract_and_validate_https_host(url)?;
                if !allowed_hosts.contains(&host) {
                    return Err(SandboxError::UndeclaredHttpHost(host));
                }
            }
        }
        WidgetNode::List {
            items_binding,
            max_items,
            empty_text,
        } => {
            if *max_items == 0 || *max_items > 20 {
                return Err(SandboxError::InvalidMetadata("list.max_items"));
            }
            validate_safe_text("list.empty_text", empty_text, 0, 64)?;
            if !binding_keys.contains(items_binding) {
                return Err(SandboxError::InvalidMetadata("list.items_binding"));
            }
        }
    }
    Ok(())
}

/// Per-widget runtime refresh & HTTP request rate limiter.
#[derive(Clone, Debug, Default)]
pub struct SandboxRateLimiter {
    last_refresh_ms: BTreeMap<String, u64>,
    window_counts: BTreeMap<String, (u64, u32)>,
}

impl SandboxRateLimiter {
    pub const MAX_REQUESTS_PER_MINUTE: u32 = 12;

    /// Checks and records whether widget `widget_id` is allowed to refresh at `now_ms`.
    pub fn check_and_record(
        &mut self,
        widget_id: &str,
        min_interval_secs: u32,
        now_ms: u64,
    ) -> Result<(), SandboxError> {
        let min_ms = u64::from(min_interval_secs.max(MIN_REFRESH_INTERVAL_SECS)) * 1_000;
        if let Some(&prev) = self.last_refresh_ms.get(widget_id) {
            if now_ms.saturating_sub(prev) < min_ms {
                return Err(SandboxError::RateLimitViolation(format!(
                    "widget `{widget_id}` refreshed faster than {min_interval_secs}s"
                )));
            }
        }
        let (window_start, count) = self
            .window_counts
            .entry(widget_id.to_owned())
            .or_insert((now_ms, 0));
        if now_ms.saturating_sub(*window_start) >= 60_000 {
            *window_start = now_ms;
            *count = 0;
        }
        if *count >= Self::MAX_REQUESTS_PER_MINUTE {
            return Err(SandboxError::RateLimitViolation(format!(
                "widget `{widget_id}` exceeded {} requests/minute",
                Self::MAX_REQUESTS_PER_MINUTE
            )));
        }
        *count += 1;
        self.last_refresh_ms.insert(widget_id.to_owned(), now_ms);
        Ok(())
    }
}

// ============================================================================
// Win32 BCrypt ECDSA P-256 + SHA-256 Signature Verification
// ============================================================================

struct BcryptKeyGuard(BCRYPT_KEY_HANDLE);

impl Drop for BcryptKeyGuard {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            unsafe {
                let _ = BCryptDestroyKey(self.0);
            }
        }
    }
}

/// Computes SHA-256 via Windows CNG (`BCRYPT_SHA256_ALG_HANDLE`).
pub fn sha256_bytes(data: &[u8]) -> Option<[u8; 32]> {
    let mut out = [0u8; 32];
    unsafe {
        BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out)
            .ok()
            .ok()?;
    }
    Some(out)
}

pub fn sha256_hex(data: &[u8]) -> Option<String> {
    sha256_bytes(data).map(|digest| HEXLOWER.encode(&digest))
}

fn decode_hex_fixed<const N: usize>(text: &str) -> Option<[u8; N]> {
    let trimmed = text.trim();
    if trimmed.len() != 2 * N {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    HEXLOWER.decode(lower.as_bytes()).ok()?.try_into().ok()
}

/// Verifies a P1363 ECDSA P-256 signature (`r || s`, 64 bytes hex) over a domain-separated
/// Marketplace package signing message (`DOMAIN\n<id>\n<version>\n<sha256>\n`).
pub fn verify_marketplace_signature(
    public_key_hex: &str,
    package_id: &str,
    version: &str,
    payload_bytes: &[u8],
    expected_sha256_hex: &str,
    signature_hex: &str,
) -> Result<(), SandboxError> {
    let actual_hash = sha256_hex(payload_bytes)
        .ok_or_else(|| SandboxError::InvalidSignature("Win32 BCrypt SHA-256 failed".into()))?;
    if !actual_hash.eq_ignore_ascii_case(expected_sha256_hex.trim()) {
        return Err(SandboxError::InvalidSignature(
            "payload SHA-256 digest mismatch".into(),
        ));
    }
    let pub_bytes: [u8; 64] = decode_hex_fixed(public_key_hex)
        .ok_or_else(|| SandboxError::InvalidSignature("malformed ECDSA P-256 public key".into()))?;
    let sig_bytes: [u8; 64] = decode_hex_fixed(signature_hex)
        .ok_or_else(|| SandboxError::InvalidSignature("malformed ECDSA P-256 signature".into()))?;

    let signing_msg = format!(
        "{MARKETPLACE_SIGNING_DOMAIN}\n{package_id}\n{version}\n{}\n",
        actual_hash
    );
    let msg_digest = sha256_bytes(signing_msg.as_bytes())
        .ok_or_else(|| SandboxError::InvalidSignature("failed to hash signing envelope".into()))?;

    // BCRYPT_ECCPUBLIC_BLOB: magic "ECS1", key length 32 (LE), X (32B BE), Y (32B BE).
    let mut blob = [0u8; 72];
    blob[..8].copy_from_slice(b"ECS1\x20\0\0\0");
    blob[8..].copy_from_slice(&pub_bytes);

    unsafe {
        let mut raw_key = BCRYPT_KEY_HANDLE::default();
        BCryptImportKeyPair(
            BCRYPT_ECDSA_P256_ALG_HANDLE,
            None,
            BCRYPT_ECCPUBLIC_BLOB,
            &mut raw_key,
            &blob,
            0,
        )
        .ok()
        .map_err(|e| SandboxError::InvalidSignature(format!("BCryptImportKeyPair failed: {e}")))?;
        let key = BcryptKeyGuard(raw_key);
        BCryptVerifySignature(key.0, None, &msg_digest, &sig_bytes, BCRYPT_FLAGS(0))
            .ok()
            .map_err(|_| SandboxError::InvalidSignature("ECDSA P-256 signature invalid".into()))?;
    }
    Ok(())
}

// ============================================================================
// Marketplace Gallery, Static Registry Parser & Atomic Install/Uninstall
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarketplaceItemKind {
    Widget,
    Theme,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketplaceEntry {
    pub id: String,
    pub name: String,
    pub kind: MarketplaceItemKind,
    pub version: String,
    pub author: String,
    pub summary: String,
    pub category: String,
    #[serde(default)]
    pub downloads: u64,
    #[serde(default)]
    pub verified_official: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_json: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketplaceRegistry {
    pub registry_version: u32,
    pub updated_at: String,
    pub entries: Vec<MarketplaceEntry>,
}

impl MarketplaceRegistry {
    pub fn from_json(json: &str) -> Result<Self, SandboxError> {
        if json.len() > MAX_REGISTRY_JSON_BYTES {
            return Err(SandboxError::PayloadTooLarge {
                bytes: json.len(),
                max: MAX_REGISTRY_JSON_BYTES,
            });
        }
        let parsed: Self =
            serde_json::from_str(json).map_err(|e| SandboxError::InvalidJson(e.to_string()))?;
        if parsed.registry_version != 1 {
            return Err(SandboxError::UnsupportedSchema(parsed.registry_version));
        }
        for entry in &parsed.entries {
            if !is_valid_widget_id(&entry.id) {
                return Err(SandboxError::InvalidMetadata("registry.entry.id"));
            }
            validate_safe_text("registry.entry.name", &entry.name, 1, 64)?;
            validate_safe_text("registry.entry.summary", &entry.summary, 0, 256)?;
            parse_semver(&entry.version)
                .ok_or_else(|| SandboxError::InvalidVersion(entry.version.clone()))?;
        }
        Ok(parsed)
    }

    /// Returns curated built-in Glint Marketplace widgets & themes (all sandbox-verified!).
    pub fn curated_builtin_catalog() -> Self {
        let gpu_ring = WidgetManifest {
            schema_version: WIDGET_SDK_SCHEMA_VERSION,
            id: "glint-vram-pulse".into(),
            name: "VRAM Pulse Mini".into(),
            version: "1.0.0".into(),
            author: "Glint Studio".into(),
            description: "Compact Nightfall radial VRAM gauge with live GPU temperature.".into(),
            size: WidgetSizeSpec {
                width_dip: 172.0,
                height_dip: 172.0,
            },
            capabilities: vec![WidgetCapability::TelemetryGpu],
            data_bindings: vec![
                DataBinding {
                    key: "vram_pct".into(),
                    source: BindingSource::GpuMetric {
                        field: "vram_ratio".into(),
                    },
                    fallback: "0".into(),
                },
                DataBinding {
                    key: "gpu_temp".into(),
                    source: BindingSource::GpuMetric {
                        field: "temp_c".into(),
                    },
                    fallback: "--".into(),
                },
            ],
            refresh_interval_secs: 5,
            root: WidgetNode::Stack {
                gap: 8.0,
                padding: 14.0,
                children: vec![
                    WidgetNode::RadialGauge {
                        value_binding: "vram_pct".into(),
                        max: 1.0,
                        label: "VRAM".into(),
                        tone: ColorToken::Accent,
                    },
                    WidgetNode::Metric {
                        label: "GPU Temp".into(),
                        value_binding: "gpu_temp".into(),
                        unit: "°C".into(),
                        tone: ColorToken::Warm,
                    },
                ],
            },
        };

        let release_radar = WidgetManifest {
            schema_version: WIDGET_SDK_SCHEMA_VERSION,
            id: "github-release-radar".into(),
            name: "GitHub Release Radar".into(),
            version: "1.1.0".into(),
            author: "Glint Community".into(),
            description: "Tracks the latest tagged release on any public GitHub repository.".into(),
            size: WidgetSizeSpec {
                width_dip: 310.0,
                height_dip: 154.0,
            },
            capabilities: vec![
                WidgetCapability::HttpDomain {
                    host: "api.github.com".into(),
                },
                WidgetCapability::HttpDomain {
                    host: "github.com".into(),
                },
            ],
            data_bindings: vec![DataBinding {
                key: "latest_tag".into(),
                source: BindingSource::HttpJson {
                    url: "https://api.github.com/repos/iveezor/Glint/releases/latest".into(),
                    json_pointer: "/tag_name".into(),
                },
                fallback: "v1.0.0".into(),
            }],
            refresh_interval_secs: 300,
            root: WidgetNode::Stack {
                gap: 8.0,
                padding: 14.0,
                children: vec![
                    WidgetNode::Row {
                        gap: 8.0,
                        align: AlignMode::SpaceBetween,
                        children: vec![
                            WidgetNode::Text {
                                value: "Latest Release".into(),
                                style: TextStyleToken::Title,
                                tone: ColorToken::Primary,
                            },
                            WidgetNode::Button {
                                label: "Open".into(),
                                action_url: Some(
                                    "https://github.com/iveezor/Glint/releases".into(),
                                ),
                                tone: ColorToken::Accent,
                            },
                        ],
                    },
                    WidgetNode::Metric {
                        label: "Tag".into(),
                        value_binding: "latest_tag".into(),
                        unit: String::new(),
                        tone: ColorToken::Accent,
                    },
                ],
            },
        };

        let scratch_feed = WidgetManifest {
            schema_version: WIDGET_SDK_SCHEMA_VERSION,
            id: "local-daily-log".into(),
            name: "Daily Log Feed".into(),
            version: "1.0.2".into(),
            author: "Glint Studio".into(),
            description: "Reads bullet highlights from a read-only local sandbox Markdown file."
                .into(),
            size: WidgetSizeSpec {
                width_dip: 310.0,
                height_dip: 184.0,
            },
            capabilities: vec![WidgetCapability::LocalFileReadOnly {
                relative_path: "daily-log.md".into(),
            }],
            data_bindings: vec![DataBinding {
                key: "entries".into(),
                source: BindingSource::LocalTextFile {
                    relative_path: "daily-log.md".into(),
                },
                fallback: "No log lines yet".into(),
            }],
            refresh_interval_secs: 15,
            root: WidgetNode::Stack {
                gap: 6.0,
                padding: 14.0,
                children: vec![
                    WidgetNode::Text {
                        value: "Daily Highlights".into(),
                        style: TextStyleToken::Title,
                        tone: ColorToken::Primary,
                    },
                    WidgetNode::List {
                        items_binding: "entries".into(),
                        max_items: 5,
                        empty_text: "Add notes to daily-log.md".into(),
                    },
                ],
            },
        };

        let serialize = |m: &WidgetManifest| serde_json::to_string(m).ok();
        let entries = vec![
            MarketplaceEntry {
                id: gpu_ring.id.clone(),
                name: gpu_ring.name.clone(),
                kind: MarketplaceItemKind::Widget,
                version: gpu_ring.version.clone(),
                author: gpu_ring.author.clone(),
                summary: gpu_ring.description.clone(),
                category: "Telemetry".into(),
                downloads: 18_420,
                verified_official: true,
                sha256: serialize(&gpu_ring).and_then(|s| sha256_hex(s.as_bytes())),
                signature: None,
                manifest_json: serialize(&gpu_ring),
            },
            MarketplaceEntry {
                id: release_radar.id.clone(),
                name: release_radar.name.clone(),
                kind: MarketplaceItemKind::Widget,
                version: release_radar.version.clone(),
                author: release_radar.author.clone(),
                summary: release_radar.description.clone(),
                category: "Developer".into(),
                downloads: 12_940,
                verified_official: true,
                sha256: serialize(&release_radar).and_then(|s| sha256_hex(s.as_bytes())),
                signature: None,
                manifest_json: serialize(&release_radar),
            },
            MarketplaceEntry {
                id: scratch_feed.id.clone(),
                name: scratch_feed.name.clone(),
                kind: MarketplaceItemKind::Widget,
                version: scratch_feed.version.clone(),
                author: scratch_feed.author.clone(),
                summary: scratch_feed.description.clone(),
                category: "Productivity".into(),
                downloads: 9_310,
                verified_official: true,
                sha256: serialize(&scratch_feed).and_then(|s| sha256_hex(s.as_bytes())),
                signature: None,
                manifest_json: serialize(&scratch_feed),
            },
            MarketplaceEntry {
                id: MaterialFamily::LiquidGlass.id().into(),
                name: MaterialFamily::LiquidGlass.display_name().into(),
                kind: MarketplaceItemKind::Theme,
                version: "1.0.0".into(),
                author: "Glint Studio".into(),
                summary: MaterialFamily::LiquidGlass.description().into(),
                category: "Themes".into(),
                downloads: 42_100,
                verified_official: true,
                sha256: None,
                signature: None,
                manifest_json: None,
            },
            MarketplaceEntry {
                id: MaterialFamily::OledPureBlack.id().into(),
                name: MaterialFamily::OledPureBlack.display_name().into(),
                kind: MarketplaceItemKind::Theme,
                version: "1.0.0".into(),
                author: "Glint Studio".into(),
                summary: MaterialFamily::OledPureBlack.description().into(),
                category: "Themes".into(),
                downloads: 37_880,
                verified_official: true,
                sha256: None,
                signature: None,
                manifest_json: None,
            },
        ];

        Self {
            registry_version: 1,
            updated_at: "2026-12-18T00:00:00Z".into(),
            entries,
        }
    }
}

/// Canonical installation directory: `%LOCALAPPDATA%\Glint\marketplace\widgets\`.
pub fn marketplace_widgets_dir() -> PathBuf {
    shell::data_file("marketplace").join("widgets")
}

/// Stateful controller for Feature #24 Declarative Widget SDK & Community Marketplace.
pub struct MarketplaceController {
    pub catalog: MarketplaceRegistry,
    pub installed: BTreeMap<String, WidgetManifest>,
    pub rate_limiter: SandboxRateLimiter,
    pub public_key_hex: String,
    install_dir: PathBuf,
}

impl Default for MarketplaceController {
    fn default() -> Self {
        Self::new(marketplace_widgets_dir())
    }
}

impl MarketplaceController {
    pub fn new(install_dir: PathBuf) -> Self {
        Self {
            catalog: MarketplaceRegistry::curated_builtin_catalog(),
            installed: BTreeMap::new(),
            rate_limiter: SandboxRateLimiter::default(),
            public_key_hex: OFFICIAL_PUBLIC_KEY_HEX.trim().to_owned(),
            install_dir,
        }
    }

    pub fn install_dir(&self) -> &Path {
        &self.install_dir
    }

    pub fn load_registry_json(&mut self, json: &str) -> Result<usize, SandboxError> {
        let reg = MarketplaceRegistry::from_json(json)?;
        let count = reg.entries.len();
        self.catalog = reg;
        Ok(count)
    }

    /// Validates, optionally verifies ECDSA P-256 signature, and atomically installs a
    /// `.glintwidget` manifest to `install_dir/<id>.glintwidget`.
    pub fn install_manifest_json(
        &mut self,
        manifest_json: &str,
        signature_check: Option<(&str, &str)>, // (expected_sha256, signature_hex)
    ) -> Result<WidgetManifest, SandboxError> {
        let manifest = WidgetManifest::from_json(manifest_json)?;
        if let Some((expected_sha256, sig_hex)) = signature_check {
            verify_marketplace_signature(
                &self.public_key_hex,
                &manifest.id,
                &manifest.version,
                manifest_json.as_bytes(),
                expected_sha256,
                sig_hex,
            )?;
        }
        let target = self
            .install_dir
            .join(format!("{}.{WIDGET_FILE_EXTENSION}", manifest.id));
        write_atomic_bytes(&target, manifest_json.as_bytes())
            .map_err(|e| SandboxError::Io(e.to_string()))?;
        self.installed.insert(manifest.id.clone(), manifest.clone());
        Ok(manifest)
    }

    /// Installs a curated built-in or catalog widget entry by ID.
    pub fn install_from_catalog(
        &mut self,
        id: &str,
        require_signature: bool,
    ) -> Result<WidgetManifest, SandboxError> {
        let entry = self
            .catalog
            .entries
            .iter()
            .find(|e| e.id == id && e.kind == MarketplaceItemKind::Widget)
            .cloned()
            .ok_or(SandboxError::InvalidMetadata("catalog_entry_not_found"))?;
        let json = entry
            .manifest_json
            .as_deref()
            .ok_or(SandboxError::InvalidMetadata("manifest_json_missing"))?;
        let sig_pair = match (entry.sha256.as_deref(), entry.signature.as_deref()) {
            (Some(sha), Some(sig)) => Some((sha, sig)),
            _ if require_signature => {
                return Err(SandboxError::InvalidSignature(
                    "signature required for untrusted catalog installation".into(),
                ));
            }
            _ => None,
        };
        self.install_manifest_json(json, sig_pair)
    }

    /// Atomically removes an installed `.glintwidget` file from disk and active memory.
    pub fn uninstall_widget(&mut self, widget_id: &str) -> Result<bool, SandboxError> {
        if !is_valid_widget_id(widget_id) {
            return Err(SandboxError::InvalidMetadata("id"));
        }
        let target = self
            .install_dir
            .join(format!("{widget_id}.{WIDGET_FILE_EXTENSION}"));
        let existed_mem = self.installed.remove(widget_id).is_some();
        let existed_disk = if target.exists() {
            fs::remove_file(&target).map_err(|e| SandboxError::Io(e.to_string()))?;
            true
        } else {
            false
        };
        Ok(existed_mem || existed_disk)
    }

    /// Reloads all valid `.glintwidget` manifests currently installed on disk.
    pub fn scan_installed(&mut self) -> usize {
        self.installed.clear();
        let Ok(entries) = fs::read_dir(&self.install_dir) else {
            return 0;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let is_widget = path
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case(WIDGET_FILE_EXTENSION));
            if !is_widget {
                continue;
            }
            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            if meta.len() as usize > MAX_WIDGET_MANIFEST_BYTES {
                continue;
            }
            if let Ok(raw) = fs::read_to_string(&path) {
                if let Ok(manifest) = WidgetManifest::from_json(&raw) {
                    self.installed.insert(manifest.id.clone(), manifest);
                }
            }
        }
        self.installed.len()
    }

    pub fn resolve_style(
        &self,
        tokens: &ThemeTokens,
        dpi_scale: f32,
        yield_gpu: bool,
    ) -> ResolvedWidgetStyle {
        ResolvedWidgetStyle::from_theme_tokens(tokens, dpi_scale, yield_gpu)
    }
}

// ============================================================================
// Validation Helpers
// ============================================================================

fn is_valid_widget_id(s: &str) -> bool {
    (2..=48).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        && !s.starts_with('-')
        && !s.ends_with('-')
        && !s.contains("..")
}

fn is_valid_binding_key(s: &str) -> bool {
    (1..=48).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn parse_semver(text: &str) -> Option<(u16, u16, u16)> {
    let mut parts = text.split('.');
    let major: u16 = parts.next()?.parse().ok()?;
    let minor: u16 = parts.next()?.parse().ok()?;
    let patch: u16 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    (format!("{major}.{minor}.{patch}") == text).then_some((major, minor, patch))
}

fn validate_safe_text(
    field: &str,
    value: &str,
    min_chars: usize,
    max_chars: usize,
) -> Result<(), SandboxError> {
    let count = value.chars().count();
    if count < min_chars || count > max_chars {
        return Err(SandboxError::InvalidMetadata("text_length"));
    }
    if value
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(SandboxError::InvalidMetadata("control_char"));
    }
    let lower = value.to_ascii_lowercase();
    for &pat in FORBIDDEN_INJECTION_PATTERNS {
        if lower.contains(pat) {
            return Err(SandboxError::ScriptInjection {
                field: field.to_owned(),
                pattern: pat,
            });
        }
    }
    Ok(())
}

fn validate_allowed_host(host: &str) -> Result<String, SandboxError> {
    let clean = host.trim().to_ascii_lowercase();
    if clean.is_empty()
        || clean.len() > 253
        || !clean.contains('.')
        || clean.contains('*')
        || clean.contains('/')
        || clean.contains('\\')
        || clean.contains(':')
        || clean.contains('@')
        || clean.starts_with('.')
        || clean.ends_with('.')
        || clean.contains("..")
    {
        return Err(SandboxError::InvalidUrl(host.to_owned()));
    }
    if clean == "localhost"
        || clean.ends_with(".local")
        || clean.ends_with(".internal")
        || clean.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    {
        return Err(SandboxError::InvalidUrl(host.to_owned()));
    }
    if !clean
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
    {
        return Err(SandboxError::InvalidUrl(host.to_owned()));
    }
    Ok(clean)
}

fn extract_and_validate_https_host(url: &str) -> Result<String, SandboxError> {
    let trimmed = url.trim();
    if trimmed.len() > 1024 || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(SandboxError::InvalidUrl(url.to_owned()));
    }
    let lower = trimmed.to_ascii_lowercase();
    for &pat in FORBIDDEN_INJECTION_PATTERNS {
        if lower.contains(pat) {
            return Err(SandboxError::ScriptInjection {
                field: "url".into(),
                pattern: pat,
            });
        }
    }
    let rest = trimmed
        .strip_prefix("https://")
        .ok_or_else(|| SandboxError::InvalidUrl(url.to_owned()))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') || authority.contains(':') {
        return Err(SandboxError::InvalidUrl(url.to_owned()));
    }
    validate_allowed_host(authority)
}

fn validate_sandbox_rel_path(raw: &str) -> Result<String, SandboxError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 160
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains(':')
        || trimmed.contains('\0')
        || trimmed.contains('~')
    {
        return Err(SandboxError::PathTraversal(raw.to_owned()));
    }
    let mut normalized = Vec::new();
    for seg in trimmed.split(['/', '\\']) {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(SandboxError::PathTraversal(raw.to_owned()));
        }
        if !seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Err(SandboxError::PathTraversal(raw.to_owned()));
        }
        normalized.push(seg);
    }
    Ok(normalized.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Security::Cryptography::{
        BCryptExportKey, BCryptFinalizeKeyPair, BCryptGenerateKeyPair, BCryptSignHash,
    };

    /// Test-only Win32 BCrypt ECDSA P-256 ephemeral keypair generator & signer.
    fn generate_and_sign_ephemeral(
        package_id: &str,
        version: &str,
        payload: &[u8],
    ) -> (String, String, String) {
        let sha_hex = sha256_hex(payload).unwrap();
        let envelope =
            format!("{MARKETPLACE_SIGNING_DOMAIN}\n{package_id}\n{version}\n{sha_hex}\n");
        let digest = sha256_bytes(envelope.as_bytes()).unwrap();

        unsafe {
            let mut raw_key = BCRYPT_KEY_HANDLE::default();
            BCryptGenerateKeyPair(BCRYPT_ECDSA_P256_ALG_HANDLE, &mut raw_key, 256, 0)
                .ok()
                .unwrap();
            let key = BcryptKeyGuard(raw_key);
            BCryptFinalizeKeyPair(key.0, 0).ok().unwrap();

            let mut pub_blob = [0u8; 72];
            let mut pub_len = 0u32;
            BCryptExportKey(
                key.0,
                None,
                BCRYPT_ECCPUBLIC_BLOB,
                Some(&mut pub_blob),
                &mut pub_len,
                0,
            )
            .ok()
            .unwrap();
            assert_eq!(pub_len, 72);
            let pub_hex = HEXLOWER.encode(&pub_blob[8..]);

            let mut sig = [0u8; 64];
            let mut sig_len = 0u32;
            BCryptSignHash(
                key.0,
                None,
                &digest,
                Some(&mut sig),
                &mut sig_len,
                BCRYPT_FLAGS(0),
            )
            .ok()
            .unwrap();
            assert_eq!(sig_len, 64);
            let sig_hex = HEXLOWER.encode(&sig);
            (pub_hex, sha_hex, sig_hex)
        }
    }

    fn sample_valid_manifest() -> WidgetManifest {
        WidgetManifest {
            schema_version: WIDGET_SDK_SCHEMA_VERSION,
            id: "crypto-ticker".into(),
            name: "Clean Ticker".into(),
            version: "1.0.0".into(),
            author: "Alex".into(),
            description: "Minimalist Nightfall ticker".into(),
            size: WidgetSizeSpec::default(),
            capabilities: vec![WidgetCapability::HttpDomain {
                host: "api.coingecko.com".into(),
            }],
            data_bindings: vec![DataBinding {
                key: "price".into(),
                source: BindingSource::HttpJson {
                    url: "https://api.coingecko.com/api/v3/simple/price".into(),
                    json_pointer: "/bitcoin/usd".into(),
                },
                fallback: "$0".into(),
            }],
            refresh_interval_secs: 30,
            root: WidgetNode::Stack {
                gap: 8.0,
                padding: 14.0,
                children: vec![WidgetNode::Metric {
                    label: "BTC".into(),
                    value_binding: "price".into(),
                    unit: "USD".into(),
                    tone: ColorToken::Accent,
                }],
            },
        }
    }

    #[test]
    fn curated_catalog_validates_and_inherits_all_theme_families() {
        let catalog = MarketplaceRegistry::curated_builtin_catalog();
        assert!(catalog.entries.len() >= 5);
        for entry in &catalog.entries {
            if let Some(json) = &entry.manifest_json {
                let parsed = WidgetManifest::from_json(json)
                    .unwrap_or_else(|e| panic!("builtin {} invalid: {e}", entry.id));
                assert_eq!(parsed.id, entry.id);
            }
        }
        // Static registry JSON round-trip.
        let encoded = serde_json::to_string(&catalog).unwrap();
        let reparsed = MarketplaceRegistry::from_json(&encoded).unwrap();
        assert_eq!(reparsed, catalog);

        // Automatic ThemeTokens inheritance across Nightfall / Frost / OLED / Liquid Glass.
        for family in MaterialFamily::ALL {
            let tokens = family.default_tokens();
            let style = ResolvedWidgetStyle::from_theme_tokens(&tokens, 1.0, false);
            assert_eq!(style.is_light, tokens.palette.is_light);
            assert_eq!(
                style.resolve_tone(ColorToken::Accent),
                tokens.palette.accent_primary
            );
        }
    }

    #[test]
    fn sandbox_validator_rejects_undeclared_hosts_traversal_scripts_and_oversized_payloads() {
        let base = sample_valid_manifest();
        assert!(SandboxValidator::validate_manifest(&base).is_ok());

        // 1. Undeclared HTTP host
        let mut bad_host = base.clone();
        bad_host.data_bindings[0].source = BindingSource::HttpJson {
            url: "https://evil.example.com/exfil".into(),
            json_pointer: "/data".into(),
        };
        assert_eq!(
            SandboxValidator::validate_manifest(&bad_host),
            Err(SandboxError::UndeclaredHttpHost("evil.example.com".into()))
        );

        // 2. Localhost / SSRF / plain HTTP
        let mut ssrf = base.clone();
        ssrf.capabilities = vec![WidgetCapability::HttpDomain {
            host: "127.0.0.1".into(),
        }];
        assert!(matches!(
            SandboxValidator::validate_manifest(&ssrf),
            Err(SandboxError::InvalidUrl(_))
        ));

        // 3. Path traversal in LocalFileReadOnly
        let mut traversal = base.clone();
        traversal
            .capabilities
            .push(WidgetCapability::LocalFileReadOnly {
                relative_path: "..\\..\\Windows\\System32\\config\\SAM".into(),
            });
        assert!(matches!(
            SandboxValidator::validate_manifest(&traversal),
            Err(SandboxError::PathTraversal(_))
        ));

        // 4. Script injection in UI text / button
        let mut xss = base.clone();
        xss.root = WidgetNode::Text {
            value: "<script>alert(1)</script>".into(),
            style: TextStyleToken::Body,
            tone: ColorToken::Primary,
        };
        assert!(matches!(
            SandboxValidator::validate_manifest(&xss),
            Err(SandboxError::ScriptInjection { .. })
        ));

        // 5. Rate-limit violation (< 5s refresh)
        let mut fast = base.clone();
        fast.refresh_interval_secs = 1;
        assert!(matches!(
            SandboxValidator::validate_manifest(&fast),
            Err(SandboxError::RateLimitViolation(_))
        ));

        // 6. Undeclared GPU telemetry capability
        let mut gpu = base.clone();
        gpu.data_bindings.push(DataBinding {
            key: "temp".into(),
            source: BindingSource::GpuMetric {
                field: "temp_c".into(),
            },
            fallback: "0".into(),
        });
        assert_eq!(
            SandboxValidator::validate_manifest(&gpu),
            Err(SandboxError::UndeclaredCapability("telemetry_gpu"))
        );

        // 7. Oversized payload
        let huge = "a".repeat(MAX_WIDGET_MANIFEST_BYTES + 1);
        assert!(matches!(
            WidgetManifest::from_json(&huge),
            Err(SandboxError::PayloadTooLarge { .. })
        ));

        // 8. Runtime rate limiter enforces minimum interval
        let mut limiter = SandboxRateLimiter::default();
        assert!(limiter.check_and_record("crypto-ticker", 10, 1_000).is_ok());
        assert!(limiter
            .check_and_record("crypto-ticker", 10, 5_000)
            .is_err());
        assert!(limiter
            .check_and_record("crypto-ticker", 10, 11_500)
            .is_ok());
    }

    #[test]
    fn bcrypt_ecdsa_p256_signature_verification_and_atomic_install_uninstall() {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "glint-mkt-test-{}-{:016x}",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));

        let manifest = sample_valid_manifest();
        let json = manifest.to_json_pretty().unwrap();
        let (pub_hex, sha_hex, sig_hex) =
            generate_and_sign_ephemeral(&manifest.id, &manifest.version, json.as_bytes());

        // Authentic signature verifies cleanly.
        assert!(verify_marketplace_signature(
            &pub_hex,
            &manifest.id,
            &manifest.version,
            json.as_bytes(),
            &sha_hex,
            &sig_hex,
        )
        .is_ok());

        // Tampering with a single byte fails digest/signature verification.
        let tampered = json.replacen("Clean Ticker", "Evil! Ticker", 1);
        assert!(verify_marketplace_signature(
            &pub_hex,
            &manifest.id,
            &manifest.version,
            tampered.as_bytes(),
            &sha_hex,
            &sig_hex,
        )
        .is_err());

        // Official updater key rejects unrelated test signature.
        assert!(verify_marketplace_signature(
            OFFICIAL_PUBLIC_KEY_HEX,
            &manifest.id,
            &manifest.version,
            json.as_bytes(),
            &sha_hex,
            &sig_hex,
        )
        .is_err());

        // Atomic install, disk reload, and uninstall round-trip.
        let mut mkt = MarketplaceController::new(dir.clone());
        mkt.public_key_hex = pub_hex;
        let installed = mkt
            .install_manifest_json(&json, Some((&sha_hex, &sig_hex)))
            .unwrap();
        assert_eq!(installed.id, "crypto-ticker");
        assert!(dir.join("crypto-ticker.glintwidget").exists());

        let mut reloaded = MarketplaceController::new(dir.clone());
        assert_eq!(reloaded.scan_installed(), 1);
        assert!(reloaded.installed.contains_key("crypto-ticker"));

        assert!(reloaded.uninstall_widget("crypto-ticker").unwrap());
        assert!(!dir.join("crypto-ticker.glintwidget").exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
