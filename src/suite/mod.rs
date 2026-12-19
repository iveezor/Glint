#![allow(dead_code)] // Wave 0 foundational API consumed across Wave 1–3 suite modules.
//! Glint 1.0 Unified Suite Backbone.
//!
//! Exports:
//! - `FeatureId` covering all 50 features (`F01CommandPalette` .. `F50PrismCompanion`) with
//!   canonical metadata (`rank`, `slug`, `title`, `tier`, `category`, `commercial`,
//!   `enabled_default`, `default_hotkey`).
//! - `SuiteConfig` atomic JSON persistence under `%LOCALAPPDATA%\Glint\suite-config.json`.
//! - `SuiteAction` unified action enum allowing Command Palette, Hotkeys, Dock, Quick Settings,
//!   Widgets, and Named-Pipe IPC to invoke any feature cleanly.
//! - `bus`: Coalesced lock-free event bus + shared state hub + Win32 Named Pipe server.
//! - `perf`: Feature #20 Global Gaming & Fullscreen Auto-Yield + Low-Spec Adaptive Engine.

pub mod bus;
pub mod capture;
pub mod continuity;
pub mod hardware;
pub mod overlays;
pub mod palette;
pub mod perf;
pub mod productivity;
pub mod runtime;
pub mod shell_dock;
#[cfg(test)]
mod stress_tests;
pub mod ui_surface;
pub mod vaults;
pub mod widgets_v2;
pub mod window_mgr;

use crate::{shell, theme_studio::MaterialFamily};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

pub const SUITE_CONFIG_SCHEMA_VERSION: u32 = 1;
const SUITE_CONFIG_FILENAME: &str = "suite-config.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeatureTier {
    TierS,
    TierA,
    TierB,
    TierC,
    TierD,
}

impl FeatureTier {
    pub const fn code(self) -> &'static str {
        match self {
            Self::TierS => "S",
            Self::TierA => "A",
            Self::TierB => "B",
            Self::TierC => "C",
            Self::TierD => "D",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeatureCategory {
    OsRebuild,
    CoreShell,
    Productivity,
    WidgetEngine,
    Customization,
    Performance,
    Ecosystem,
    DesignUtility,
    WindowUtility,
    DevModule,
    AiUtility,
    CreatorUtility,
    AudioQuality,
    SystemHealth,
    SensoryDelight,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommercialTier {
    Free,
    Freemium,
    Pro,
}

/// Complete registry of all 50 Glint 1.0 features ordered strictly `#1 → #50`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeatureId {
    F01CommandPalette,
    F02ClipboardVault,
    F03AudioStudio,
    F04WindowTiling,
    F05CaptureStudio,
    F06DynamicPill,
    F07WidgetEngine,
    F08GlintPocket,
    F09MonitorStudio,
    F10QuickLook,
    F11MaterialStudio,
    F12PhoneBridge,
    F13SystemTrayHub,
    F14MultiMonitorDocks,
    F15EmojiPicker,
    F16ExposePro,
    F17FastAltTab,
    F18DockBadges,
    F19TextSnippets,
    F20GamingAutoYield,
    F21PowerOverlay,
    F22KeepAwake,
    F23CalendarSync,
    F24WidgetMarketplace,
    F25FocusStudio,
    F26ColorPickerRuler,
    F27TodayTasksPro,
    F28ActivityMonitorPro,
    F29ProfileSync,
    F30WindowPinPip,
    F31DockStacks,
    F32NetworkVpnSwitcher,
    F33TransferInterceptor,
    F34SmartStartAuditor,
    F35DevCommandHub,
    F36AiQuickAsk,
    F37BatchConverter,
    F38HotkeyRemapper,
    F39AudioCodecGuard,
    F40WallpaperReactive,
    F41QrTool,
    F42StreamerShield,
    F43AppUninstaller,
    F44TranslatorDictionary,
    F45GlintAcoustics,
    F46SmartHomeControls,
    F47TopMenuBar,
    F48MediaVisualizer,
    F49EyeCareGuard,
    F50PrismCompanion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeatureMeta {
    pub id: FeatureId,
    pub rank: u8,
    pub slug: &'static str,
    pub title: &'static str,
    pub tier: FeatureTier,
    pub category: FeatureCategory,
    pub commercial: CommercialTier,
    pub enabled_default: bool,
    pub default_hotkey: Option<&'static str>,
}

#[allow(clippy::too_many_arguments)]
const fn meta(
    id: FeatureId,
    rank: u8,
    slug: &'static str,
    title: &'static str,
    tier: FeatureTier,
    category: FeatureCategory,
    commercial: CommercialTier,
    enabled_default: bool,
    default_hotkey: Option<&'static str>,
) -> FeatureMeta {
    FeatureMeta {
        id,
        rank,
        slug,
        title,
        tier,
        category,
        commercial,
        enabled_default,
        default_hotkey,
    }
}

impl FeatureId {
    pub const ALL: [Self; 50] = [
        Self::F01CommandPalette,
        Self::F02ClipboardVault,
        Self::F03AudioStudio,
        Self::F04WindowTiling,
        Self::F05CaptureStudio,
        Self::F06DynamicPill,
        Self::F07WidgetEngine,
        Self::F08GlintPocket,
        Self::F09MonitorStudio,
        Self::F10QuickLook,
        Self::F11MaterialStudio,
        Self::F12PhoneBridge,
        Self::F13SystemTrayHub,
        Self::F14MultiMonitorDocks,
        Self::F15EmojiPicker,
        Self::F16ExposePro,
        Self::F17FastAltTab,
        Self::F18DockBadges,
        Self::F19TextSnippets,
        Self::F20GamingAutoYield,
        Self::F21PowerOverlay,
        Self::F22KeepAwake,
        Self::F23CalendarSync,
        Self::F24WidgetMarketplace,
        Self::F25FocusStudio,
        Self::F26ColorPickerRuler,
        Self::F27TodayTasksPro,
        Self::F28ActivityMonitorPro,
        Self::F29ProfileSync,
        Self::F30WindowPinPip,
        Self::F31DockStacks,
        Self::F32NetworkVpnSwitcher,
        Self::F33TransferInterceptor,
        Self::F34SmartStartAuditor,
        Self::F35DevCommandHub,
        Self::F36AiQuickAsk,
        Self::F37BatchConverter,
        Self::F38HotkeyRemapper,
        Self::F39AudioCodecGuard,
        Self::F40WallpaperReactive,
        Self::F41QrTool,
        Self::F42StreamerShield,
        Self::F43AppUninstaller,
        Self::F44TranslatorDictionary,
        Self::F45GlintAcoustics,
        Self::F46SmartHomeControls,
        Self::F47TopMenuBar,
        Self::F48MediaVisualizer,
        Self::F49EyeCareGuard,
        Self::F50PrismCompanion,
    ];

    pub const fn meta(self) -> FeatureMeta {
        use CommercialTier::*;
        use FeatureCategory::*;
        use FeatureTier::*;
        match self {
            Self::F01CommandPalette => meta(
                self,
                1,
                "command-palette",
                "Glint Command Palette & Instant NTFS File Search",
                TierS,
                OsRebuild,
                Freemium,
                true,
                Some("Alt+Space"),
            ),
            Self::F02ClipboardVault => meta(
                self,
                2,
                "clipboard-vault",
                "Glint Clipboard & Visual Asset Vault",
                TierS,
                OsRebuild,
                Freemium,
                false,
                Some("Win+V"),
            ),
            Self::F03AudioStudio => meta(
                self,
                3,
                "audio-studio",
                "Glint Audio Studio & Per-App Routing Matrix",
                TierS,
                OsRebuild,
                Freemium,
                true,
                Some("Ctrl+Shift+M"),
            ),
            Self::F04WindowTiling => meta(
                self,
                4,
                "window-tiling",
                "Smart Window Tiling, Snap Zones & Workspace Profiles",
                TierS,
                WindowUtility,
                Freemium,
                true,
                Some("Win+Shift+Z"),
            ),
            Self::F05CaptureStudio => meta(
                self,
                5,
                "capture-studio",
                "Glint Capture Studio (Snip, 60fps Clip, Pin & OCR)",
                TierS,
                OsRebuild,
                Freemium,
                true,
                Some("Win+Shift+S"),
            ),
            Self::F06DynamicPill => meta(
                self,
                6,
                "dynamic-pill",
                "Dynamic Pill Live Activities & Privacy Guard",
                TierS,
                CoreShell,
                Freemium,
                true,
                None,
            ),
            Self::F07WidgetEngine => meta(
                self,
                7,
                "widget-engine",
                "Interactive Widget Engine 2.0 & Pro Widget Suite",
                TierS,
                WidgetEngine,
                Freemium,
                true,
                None,
            ),
            Self::F08GlintPocket => meta(
                self,
                8,
                "glint-pocket",
                "Glint Pocket (Magnetic File Shelf & Dropzone)",
                TierS,
                Productivity,
                Pro,
                true,
                Some("Win+Shift+P"),
            ),
            Self::F09MonitorStudio => meta(
                self,
                9,
                "monitor-studio",
                "External Monitor DDC/CI Studio & Circadian Night Shift",
                TierS,
                OsRebuild,
                Freemium,
                true,
                None,
            ),
            Self::F10QuickLook => meta(
                self,
                10,
                "quick-look",
                "Glint Quick Look (Instant Spacebar File Previewer)",
                TierS,
                OsRebuild,
                Freemium,
                true,
                Some("Space"),
            ),
            Self::F11MaterialStudio => meta(
                self,
                11,
                "material-studio",
                "Glint Material & Theme Studio",
                TierA,
                Customization,
                Freemium,
                true,
                None,
            ),
            Self::F12PhoneBridge => meta(
                self,
                12,
                "phone-bridge",
                "Phone Bridge 2.0 (Clipboard, SMS & Continuity Camera)",
                TierA,
                OsRebuild,
                Freemium,
                true,
                None,
            ),
            Self::F13SystemTrayHub => meta(
                self,
                13,
                "system-tray-hub",
                "Native System Tray Overflow & Peripheral Battery Hub",
                TierA,
                OsRebuild,
                Freemium,
                true,
                None,
            ),
            Self::F14MultiMonitorDocks => meta(
                self,
                14,
                "multi-monitor-docks",
                "True Multi-Monitor Simultaneous Docks & Exposé",
                TierA,
                CoreShell,
                Freemium,
                true,
                None,
            ),
            Self::F15EmojiPicker => meta(
                self,
                15,
                "emoji-picker",
                "Instant Emoji, Symbol, Kaomoji & Math Picker",
                TierA,
                OsRebuild,
                Freemium,
                true,
                Some("Win+."),
            ),
            Self::F16ExposePro => meta(
                self,
                16,
                "expose-pro",
                "Exposé 2.0 (Drag-to-Desktop, Rename & Grouping)",
                TierA,
                OsRebuild,
                Freemium,
                true,
                Some("Win+Tab"),
            ),
            Self::F17FastAltTab => meta(
                self,
                17,
                "fast-alt-tab",
                "Native Fast Alt+Tab Glass Switcher & Alt+` Cycling",
                TierA,
                OsRebuild,
                Freemium,
                true,
                Some("Alt+Tab"),
            ),
            Self::F18DockBadges => meta(
                self,
                18,
                "dock-badges",
                "Dock App Badges, Native Jump Lists & Progress Underlays",
                TierA,
                CoreShell,
                Freemium,
                true,
                None,
            ),
            Self::F19TextSnippets => meta(
                self,
                19,
                "text-snippets",
                "Native Text Expansion & Dynamic Snippet Engine",
                TierA,
                Productivity,
                Freemium,
                true,
                None,
            ),
            Self::F20GamingAutoYield => meta(
                self,
                20,
                "gaming-auto-yield",
                "Global Gaming & Fullscreen Auto-Yield Mode",
                TierA,
                Performance,
                Freemium,
                true,
                None,
            ),
            Self::F21PowerOverlay => meta(
                self,
                21,
                "power-overlay",
                "Native Power, Sleep, Shutdown & Lock Overlay",
                TierA,
                OsRebuild,
                Free,
                true,
                Some("Ctrl+Alt+End"),
            ),
            Self::F22KeepAwake => meta(
                self,
                22,
                "keep-awake",
                "Native Caffeine / Awake Keep-Awake & Presentation Mode",
                TierA,
                Productivity,
                Freemium,
                true,
                None,
            ),
            Self::F23CalendarSync => meta(
                self,
                23,
                "calendar-sync",
                "Calendar Sync 2.0 (Google/Outlook/ICS & Join Pill)",
                TierB,
                Productivity,
                Freemium,
                true,
                None,
            ),
            Self::F24WidgetMarketplace => meta(
                self,
                24,
                "widget-marketplace",
                "Declarative Widget SDK & Community Marketplace",
                TierB,
                Ecosystem,
                Freemium,
                true,
                None,
            ),
            Self::F25FocusStudio => meta(
                self,
                25,
                "focus-studio",
                "Focus Studio 2.0 (Procedural Soundscapes & Blocker)",
                TierB,
                Productivity,
                Freemium,
                true,
                None,
            ),
            Self::F26ColorPickerRuler => meta(
                self,
                26,
                "color-picker-ruler",
                "Screen Color Picker, Pixel Magnifier & UI Ruler",
                TierB,
                DesignUtility,
                Freemium,
                true,
                Some("Win+Shift+C"),
            ),
            Self::F27TodayTasksPro => meta(
                self,
                27,
                "today-tasks-pro",
                "Today Tasks 2.0 (Subtasks, Scratchpad & Markdown Sync)",
                TierB,
                Productivity,
                Freemium,
                true,
                None,
            ),
            Self::F28ActivityMonitorPro => meta(
                self,
                28,
                "activity-monitor-pro",
                "Glint Activity Monitor Pro (Per-App Consumers & Eco Mode)",
                TierB,
                OsRebuild,
                Freemium,
                true,
                None,
            ),
            Self::F29ProfileSync => meta(
                self,
                29,
                "profile-sync",
                "Portable Profile Backup, Multi-PC Sync & Setup Cards",
                TierB,
                Ecosystem,
                Freemium,
                true,
                None,
            ),
            Self::F30WindowPinPip => meta(
                self,
                30,
                "window-pin-pip",
                "Native Window Pinning, Opacity Wheel & DWM Region PiP",
                TierB,
                WindowUtility,
                Freemium,
                true,
                Some("Win+Ctrl+T"),
            ),
            Self::F31DockStacks => meta(
                self,
                31,
                "dock-stacks",
                "Smart Dock Auto-Folders & Pop-Out Stacks",
                TierB,
                CoreShell,
                Freemium,
                true,
                None,
            ),
            Self::F32NetworkVpnSwitcher => meta(
                self,
                32,
                "network-vpn-switcher",
                "Unified Network, VPN / Tailscale & Privacy DNS Switcher",
                TierB,
                OsRebuild,
                Freemium,
                true,
                None,
            ),
            Self::F33TransferInterceptor => meta(
                self,
                33,
                "transfer-interceptor",
                "Native File Copy & Download Progress Interceptor",
                TierB,
                CoreShell,
                Pro,
                true,
                None,
            ),
            Self::F34SmartStartAuditor => meta(
                self,
                34,
                "smart-start-auditor",
                "Smart Start — Startup App & Background Bloat Auditor",
                TierB,
                SystemHealth,
                Freemium,
                true,
                None,
            ),
            Self::F35DevCommandHub => meta(
                self,
                35,
                "dev-command-hub",
                "Developer Command Hub (Ports, Docker, WSL & Dev Utils)",
                TierC,
                DevModule,
                Pro,
                true,
                None,
            ),
            Self::F36AiQuickAsk => meta(
                self,
                36,
                "ai-quick-ask",
                "Native AI Quick Ask (BYOK Local Ollama / OpenAI / Gemini)",
                TierC,
                AiUtility,
                Pro,
                false,
                Some("Alt+Shift+Space"),
            ),
            Self::F37BatchConverter => meta(
                self,
                37,
                "batch-converter",
                "Native File Batch Converter & Quick Image Optimizer",
                TierC,
                CreatorUtility,
                Pro,
                true,
                None,
            ),
            Self::F38HotkeyRemapper => meta(
                self,
                38,
                "hotkey-remapper",
                "Per-App & Global Hotkey Remapper + Hyper Key Macros",
                TierC,
                Productivity,
                Pro,
                true,
                None,
            ),
            Self::F39AudioCodecGuard => meta(
                self,
                39,
                "audio-codec-guard",
                "Smart Audio Profiles & Bluetooth A2DP/HFP Codec Guard",
                TierC,
                AudioQuality,
                Pro,
                true,
                None,
            ),
            Self::F40WallpaperReactive => meta(
                self,
                40,
                "wallpaper-reactive",
                "Wallpaper Reactive Engine & Dynamic Solar Wallpapers",
                TierC,
                Customization,
                Pro,
                true,
                None,
            ),
            Self::F41QrTool => meta(
                self,
                41,
                "qr-tool",
                "Instant QR Code Generator & Screen QR/Barcode Decoder",
                TierC,
                Productivity,
                Free,
                true,
                None,
            ),
            Self::F42StreamerShield => meta(
                self,
                42,
                "streamer-shield",
                "Streamer & Creator Privacy Shield (Auto-Blur & Exclusion)",
                TierC,
                CreatorUtility,
                Pro,
                true,
                Some("Win+Shift+B"),
            ),
            Self::F43AppUninstaller => meta(
                self,
                43,
                "app-uninstaller",
                "Native App Uninstaller & Leftover AppData Cleaner",
                TierC,
                SystemHealth,
                Pro,
                true,
                None,
            ),
            Self::F44TranslatorDictionary => meta(
                self,
                44,
                "translator-dictionary",
                "Multi-Language Instant Translator & Dictionary Popover",
                TierC,
                Productivity,
                Freemium,
                true,
                Some("Ctrl+Shift+D"),
            ),
            Self::F45GlintAcoustics => meta(
                self,
                45,
                "glint-acoustics",
                "Tactile Spatial Micro-Audio & Mechanical Key Feedback",
                TierD,
                SensoryDelight,
                Pro,
                false,
                None,
            ),
            Self::F46SmartHomeControls => meta(
                self,
                46,
                "smart-home-controls",
                "Smart Home Quick Controls (Home Assistant / Hue / LAN)",
                TierD,
                Ecosystem,
                Pro,
                false,
                None,
            ),
            Self::F47TopMenuBar => meta(
                self,
                47,
                "top-menu-bar",
                "Minimalist Top Menu Bar Mode (Optional Bar Layout)",
                TierD,
                Customization,
                Pro,
                false,
                None,
            ),
            Self::F48MediaVisualizer => meta(
                self,
                48,
                "media-visualizer",
                "Ambient Media Visualizer & Dynamic Dock Spectrum (FFT)",
                TierD,
                SensoryDelight,
                Pro,
                false,
                None,
            ),
            Self::F49EyeCareGuard => meta(
                self,
                49,
                "eye-care-guard",
                "Eye-Care 20-20-20 Break Guard & Posture Nudge",
                TierD,
                SensoryDelight,
                Pro,
                false,
                None,
            ),
            Self::F50PrismCompanion => meta(
                self,
                50,
                "prism-companion",
                "Interactive Desktop Ambient Companion (Opt-In Prism Pet)",
                TierD,
                SensoryDelight,
                Pro,
                false,
                None,
            ),
        }
    }

    pub const fn rank(self) -> u8 {
        self.meta().rank
    }

    pub const fn slug(self) -> &'static str {
        self.meta().slug
    }

    pub const fn title(self) -> &'static str {
        self.meta().title
    }

    pub fn from_rank(rank: u8) -> Option<Self> {
        if (1..=50).contains(&rank) {
            Some(Self::ALL[(rank - 1) as usize])
        } else {
            None
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        let needle = slug.trim();
        Self::ALL
            .into_iter()
            .find(|f| f.slug().eq_ignore_ascii_case(needle))
    }

    pub fn by_tier(tier: FeatureTier) -> Vec<Self> {
        Self::ALL
            .into_iter()
            .filter(|f| f.meta().tier == tier)
            .collect()
    }
}

/// Persistent suite-wide configuration saved at `%LOCALAPPDATA%\Glint\suite-config.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuiteConfig {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default = "default_theme_id")]
    pub active_theme_id: String,
    #[serde(default = "default_profile")]
    pub active_workspace_profile: String,
    #[serde(default)]
    pub feature_overrides: BTreeMap<FeatureId, bool>,
    #[serde(default)]
    pub hotkey_overrides: BTreeMap<FeatureId, String>,
    #[serde(default)]
    pub gaming_yield: perf::GamingYieldConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub perf_override: Option<perf::PerfTier>,
    #[serde(default)]
    pub reduce_motion: bool,
    // A running presentation is scoped to this instance's execution-state request.
    #[serde(skip)]
    pub presentation_mode: bool,
    #[serde(default)]
    pub streamer_shield_enabled: bool,
    #[serde(skip)]
    load_failed: bool,
}

fn default_schema_version() -> u32 {
    SUITE_CONFIG_SCHEMA_VERSION
}

fn default_theme_id() -> String {
    MaterialFamily::NightfallObsidian.id().to_owned()
}

fn default_profile() -> String {
    "default".to_owned()
}

impl Default for SuiteConfig {
    fn default() -> Self {
        Self {
            schema_version: SUITE_CONFIG_SCHEMA_VERSION,
            active_theme_id: default_theme_id(),
            active_workspace_profile: default_profile(),
            feature_overrides: BTreeMap::new(),
            hotkey_overrides: BTreeMap::new(),
            gaming_yield: perf::GamingYieldConfig::default(),
            perf_override: None,
            reduce_motion: false,
            presentation_mode: false,
            streamer_shield_enabled: false,
            load_failed: false,
        }
    }
}

impl SuiteConfig {
    pub fn config_path() -> PathBuf {
        shell::data_file(SUITE_CONFIG_FILENAME)
    }

    pub fn is_enabled(&self, feature: FeatureId) -> bool {
        self.feature_overrides
            .get(&feature)
            .copied()
            .unwrap_or_else(|| {
                if feature == FeatureId::F20GamingAutoYield {
                    self.gaming_yield.enabled
                } else {
                    feature.meta().enabled_default
                }
            })
    }

    pub fn set_enabled(&mut self, feature: FeatureId, enabled: bool) {
        if feature == FeatureId::F20GamingAutoYield {
            self.gaming_yield.enabled = enabled;
        }
        if enabled == feature.meta().enabled_default {
            self.feature_overrides.remove(&feature);
        } else {
            self.feature_overrides.insert(feature, enabled);
        }
    }

    pub fn hotkey_for(&self, feature: FeatureId) -> Option<&str> {
        self.hotkey_overrides
            .get(&feature)
            .map(String::as_str)
            .or_else(|| feature.meta().default_hotkey)
    }

    pub fn load() -> Self {
        Self::load_or_defaults_from(&Self::config_path())
    }

    fn load_or_defaults_from(path: &Path) -> Self {
        match Self::load_from(path) {
            Ok(config) => config,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Self::default(),
            Err(_) => Self {
                load_failed: true,
                ..Self::default()
            },
        }
    }

    pub fn save(&self) -> io::Result<()> {
        self.save_to(&Self::config_path())
    }

    pub fn load_from(path: &Path) -> io::Result<Self> {
        let raw = fs::read_to_string(path)?;
        let config: Self = serde_json::from_str(&raw)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        if config.schema_version > SUITE_CONFIG_SCHEMA_VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported suite config version",
            ));
        }
        Ok(config)
    }

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        if self.load_failed {
            return Err(io::Error::other(
                "Existing settings could not be read. Original file preserved.",
            ));
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let Some(parent) = path.parent() else {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid path"));
        };
        fs::create_dir_all(parent)?;
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).map_err(|_| io::Error::other("randomness unavailable"))?;
        let tmp = parent.join(format!(
            "{SUITE_CONFIG_FILENAME}.{}.{:016x}.tmp",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));
        fs::write(&tmp, json.as_bytes())?;
        fs::rename(&tmp, path).inspect_err(|_| {
            let _ = fs::remove_file(&tmp);
        })
    }
}

/// Capture mode selector for Feature #5 Capture Studio.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureKind {
    Region,
    Window,
    Screen,
    LiveOcr,
    RecordClip,
    PinToScreen,
}

/// Power action selector for Feature #21 Power Overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerAction {
    Lock,
    Sleep,
    Hibernate,
    Restart,
    RestartUefi,
    Shutdown,
    ScheduleSleepMinutes(u32),
}

/// Unified command/action enum so Command Palette, Hotkeys, Dock, Quick Settings,
/// and Widgets can invoke features locally. IPC accepts activity data only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SuiteAction {
    OpenFeature {
        feature: FeatureId,
    },
    ToggleFeature {
        feature: FeatureId,
    },
    SetFeatureEnabled {
        feature: FeatureId,
        enabled: bool,
    },
    OpenCommandPalette {
        initial_query: Option<String>,
    },
    OpenClipboardVault {
        filter: Option<String>,
    },
    PasteClipboardItem {
        id: String,
        plain_text: bool,
    },
    ToggleMicMute,
    RouteAppAudio {
        pid: u32,
        device_id: String,
    },
    SetMasterAudioDevice {
        device_id: String,
    },
    ApplyWorkspaceProfile {
        profile: String,
    },
    SnapActiveWindow {
        zone: String,
    },
    StartCapture {
        mode: CaptureKind,
    },
    PushLiveActivity {
        id: String,
        title: String,
        progress_pct: Option<u8>,
        accent_argb: Option<u32>,
    },
    ClearLiveActivity {
        id: String,
    },
    ToggleWidgetStack {
        slot: usize,
    },
    RefreshWidgets,
    OpenPocket,
    StageFilesInPocket {
        paths: Vec<String>,
    },
    SetMonitorBrightness {
        monitor_id: String,
        percent: u8,
    },
    SetMonitorInput {
        monitor_id: String,
        vcp_code: u16,
    },
    SetNightShiftKelvin {
        kelvin: u16,
    },
    QuickLookFile {
        path: String,
    },
    ApplyThemeFamily {
        family: MaterialFamily,
    },
    ApplyThemeFile {
        path: String,
    },
    PhoneSyncClipboard,
    PhoneStartContinuityCamera,
    OpenSystemTrayHub,
    OpenEmojiPicker {
        tab: Option<String>,
    },
    OpenExpose {
        filter: Option<String>,
    },
    MoveWindowToDesktop {
        hwnd: isize,
        desktop_index: usize,
    },
    CycleWindows {
        same_app_only: bool,
        reverse: bool,
    },
    ExpandSnippet {
        trigger: String,
    },
    SetGamingYieldOverride {
        force_yield: Option<bool>,
    },
    OpenPowerOverlay,
    TriggerPowerAction {
        action: PowerAction,
    },
    SetKeepAwake {
        minutes: Option<u32>,
        presentation: bool,
    },
    JoinMeetingUrl {
        url: String,
    },
    StartFocusSession {
        minutes: u32,
        label: Option<String>,
    },
    StartColorPicker,
    StartPixelRuler,
    EndProcess {
        pid: u32,
        force: bool,
    },
    SetProcessEcoMode {
        pid: u32,
        enabled: bool,
    },
    ExportProfile {
        path: String,
    },
    ImportProfile {
        path: String,
    },
    ToggleAlwaysOnTop {
        hwnd: isize,
    },
    AdjustWindowOpacity {
        hwnd: isize,
        delta: i8,
    },
    StartRegionPip,
    OpenDockStack {
        stack_id: String,
    },
    ToggleVpn {
        name: String,
    },
    SetDnsPreset {
        preset: String,
    },
    KillListeningPort {
        port: u16,
    },
    ToggleContainer {
        id: String,
        start: bool,
    },
    AiQuickAsk {
        prompt: String,
        selection: Option<String>,
    },
    BatchConvertFiles {
        paths: Vec<String>,
        preset: String,
    },
    GenerateQr {
        payload: String,
    },
    ScanScreenQr,
    ToggleStreamerShield,
    TogglePanicBlur,
    CleanUninstallApp {
        app_id: String,
    },
    LookupOrTranslate {
        text: String,
        target_lang: Option<String>,
    },
    SmartHomeCommand {
        entity: String,
        command: String,
    },
    TriggerEyeBreak {
        skip: bool,
        snooze_minutes: Option<u32>,
    },
    TriggerPrismCelebration,
    Custom {
        feature: FeatureId,
        command: String,
        payload: Option<String>,
    },
}

/// Runtime lifecycle status reported by each feature/domain for Wave 4 integration & diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainStatus {
    Ready,
    Active,
    Yielded,
    Degraded,
    Disabled,
}

/// Per-feature health report entry exposed by every domain module.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeatureHealth {
    pub feature: FeatureId,
    pub status: DomainStatus,
    pub summary: String,
}

impl FeatureHealth {
    pub fn ready(feature: FeatureId, summary: impl Into<String>) -> Self {
        Self {
            feature,
            status: DomainStatus::Ready,
            summary: summary.into(),
        }
    }

    pub fn active(feature: FeatureId, summary: impl Into<String>) -> Self {
        Self {
            feature,
            status: DomainStatus::Active,
            summary: summary.into(),
        }
    }

    pub fn yielded(feature: FeatureId, summary: impl Into<String>) -> Self {
        Self {
            feature,
            status: DomainStatus::Yielded,
            summary: summary.into(),
        }
    }

    pub fn degraded(feature: FeatureId, summary: impl Into<String>) -> Self {
        Self {
            feature,
            status: DomainStatus::Degraded,
            summary: summary.into(),
        }
    }

    pub fn disabled(feature: FeatureId, summary: impl Into<String>) -> Self {
        Self {
            feature,
            status: DomainStatus::Disabled,
            summary: summary.into(),
        }
    }
}

/// Uniform result returned by `FeatureRuntime::handle_action`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ActionOutcome {
    Unhandled,
    Handled {
        feature: FeatureId,
        message: String,
        dirty: u64,
    },
    Rejected {
        feature: FeatureId,
        reason: String,
    },
}

impl ActionOutcome {
    pub fn handled(feature: FeatureId, message: impl Into<String>, dirty: bus::DirtyFlags) -> Self {
        Self::Handled {
            feature,
            message: message.into(),
            dirty: dirty.bits(),
        }
    }

    pub fn rejected(feature: FeatureId, reason: impl Into<String>) -> Self {
        Self::Rejected {
            feature,
            reason: reason.into(),
        }
    }

    pub fn is_handled(&self) -> bool {
        matches!(self, Self::Handled { .. })
    }
}

/// Unified runtime contract implemented by every Glint 1.0 domain controller.
pub trait FeatureRuntime {
    fn domain_name(&self) -> &'static str;
    fn owned_features(&self) -> &'static [FeatureId];
    fn handle_action(&mut self, action: &SuiteAction) -> ActionOutcome;
    fn health_report(&self) -> Vec<FeatureHealth>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn all_fifty_features_have_contiguous_ranks_unique_slugs_and_accurate_tiers() {
        assert_eq!(FeatureId::ALL.len(), 50);
        let mut slugs = HashSet::new();
        for (idx, feature) in FeatureId::ALL.into_iter().enumerate() {
            let expected_rank = (idx + 1) as u8;
            let m = feature.meta();
            assert_eq!(m.id, feature);
            assert_eq!(m.rank, expected_rank, "{feature:?}");
            assert_eq!(FeatureId::from_rank(expected_rank), Some(feature));
            assert_eq!(FeatureId::from_slug(m.slug), Some(feature));
            assert!(slugs.insert(m.slug), "duplicate slug {}", m.slug);
            assert!(!m.title.is_empty());

            let expected_tier = match expected_rank {
                1..=10 => FeatureTier::TierS,
                11..=22 => FeatureTier::TierA,
                23..=34 => FeatureTier::TierB,
                35..=44 => FeatureTier::TierC,
                45..=50 => FeatureTier::TierD,
                _ => unreachable!(),
            };
            assert_eq!(m.tier, expected_tier, "{feature:?}");
        }
        assert_eq!(FeatureId::from_rank(0), None);
        assert_eq!(FeatureId::from_rank(51), None);
        assert_eq!(FeatureId::by_tier(FeatureTier::TierS).len(), 10);
        assert_eq!(FeatureId::by_tier(FeatureTier::TierA).len(), 12);
        assert_eq!(FeatureId::by_tier(FeatureTier::TierB).len(), 12);
        assert_eq!(FeatureId::by_tier(FeatureTier::TierC).len(), 10);
        assert_eq!(FeatureId::by_tier(FeatureTier::TierD).len(), 6);

        // Strictly opt-in features default to false per Product Bible.
        for opt_in in [
            FeatureId::F02ClipboardVault,
            FeatureId::F36AiQuickAsk,
            FeatureId::F45GlintAcoustics,
            FeatureId::F46SmartHomeControls,
            FeatureId::F47TopMenuBar,
            FeatureId::F48MediaVisualizer,
            FeatureId::F49EyeCareGuard,
            FeatureId::F50PrismCompanion,
        ] {
            assert!(!opt_in.meta().enabled_default, "{opt_in:?} must be opt-in");
        }
    }

    #[test]
    fn suite_config_and_action_persistence_round_trip() {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let path = std::env::temp_dir().join(format!(
            "glint-suite-config-{}-{:016x}.json",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));

        let mut cfg = SuiteConfig::default();
        assert!(cfg.is_enabled(FeatureId::F01CommandPalette));
        assert!(!cfg.is_enabled(FeatureId::F02ClipboardVault));
        assert!(!cfg.is_enabled(FeatureId::F50PrismCompanion));
        cfg.set_enabled(FeatureId::F50PrismCompanion, true);
        cfg.set_enabled(FeatureId::F01CommandPalette, false);
        cfg.active_theme_id = MaterialFamily::LiquidGlass.id().into();
        cfg.hotkey_overrides
            .insert(FeatureId::F01CommandPalette, "Ctrl+Space".into());
        cfg.save_to(&path).unwrap();

        let loaded = SuiteConfig::load_from(&path).unwrap();
        assert_eq!(loaded, cfg);
        assert!(loaded.is_enabled(FeatureId::F50PrismCompanion));
        assert!(!loaded.is_enabled(FeatureId::F01CommandPalette));
        assert_eq!(
            loaded.hotkey_for(FeatureId::F01CommandPalette),
            Some("Ctrl+Space")
        );
        assert_eq!(
            loaded.hotkey_for(FeatureId::F02ClipboardVault),
            Some("Win+V")
        );

        let action = SuiteAction::StartCapture {
            mode: CaptureKind::LiveOcr,
        };
        let encoded = serde_json::to_string(&action).unwrap();
        let decoded: SuiteAction = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, action);

        fs::write(&path, b"invalid settings").unwrap();
        let failed = SuiteConfig::load_or_defaults_from(&path);
        assert!(!failed.is_enabled(FeatureId::F02ClipboardVault));
        assert!(failed.save_to(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"invalid settings");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn domain_scaffolds_implement_feature_runtime_contract() {
        let mut domains: Vec<Box<dyn FeatureRuntime>> = vec![
            Box::<shell_dock::ShellDockDomain>::default(),
            Box::<window_mgr::WindowMgrDomain>::default(),
            Box::<overlays::OverlaysDomain>::default(),
            Box::<hardware::HardwareDomain>::default(),
            Box::<palette::PaletteDomain>::default(),
            Box::<vaults::VaultsDomain>::default(),
            Box::<capture::CaptureDomain>::default(),
            Box::<continuity::ContinuityDomain>::default(),
            Box::<widgets_v2::WidgetsV2Domain>::default(),
            Box::<productivity::ProductivityDomain>::default(),
        ];
        assert_eq!(domains.len(), 10);
        let mut seen = HashSet::new();
        for d in &mut domains {
            assert!(!d.domain_name().is_empty());
            let owned = d.owned_features();
            let health = d.health_report();
            assert_eq!(
                health.len(),
                owned.len(),
                "domain `{}` health_report count must match owned_features count",
                d.domain_name()
            );
            for &feat in owned {
                assert!(
                    seen.insert(feat),
                    "duplicate FeatureId ownership across domains: {feat:?}"
                );
            }
            let _ = d.handle_action(&SuiteAction::Custom {
                feature: FeatureId::F11MaterialStudio,
                command: "noop".into(),
                payload: None,
            });
        }
        // Assert exact 48/48 non-Wave-0 domain coverage (+ #11 Material Studio & #20 Gaming Auto-Yield = 50/50).
        assert_eq!(
            seen.len(),
            48,
            "10 domains must cover all 48 non-Wave-0 features"
        );
        assert!(seen.insert(FeatureId::F11MaterialStudio));
        assert!(seen.insert(FeatureId::F20GamingAutoYield));
        assert_eq!(
            seen.len(),
            50,
            "total Wave 0 + 10 domains must cover 50/50 features"
        );
        for feat in FeatureId::ALL {
            assert!(seen.contains(&feat), "missing FeatureId coverage: {feat:?}");
        }
        let h = FeatureHealth::ready(FeatureId::F01CommandPalette, "ready");
        assert_eq!(h.status, DomainStatus::Ready);
        let ok = ActionOutcome::handled(FeatureId::F03AudioStudio, "muted", bus::DirtyFlags::AUDIO);
        assert!(ok.is_handled());
    }
}
