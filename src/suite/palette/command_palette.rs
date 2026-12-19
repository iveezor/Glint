//! Feature #1 (Part C): Glint Command Palette Engine, Tab Action Sheet & Nightfall Layout.
//!
//! Aggregates:
//! - Instant Live Answer Card (math, units, color/OKLCH, base, world time, ECB currency,
//!   dev utilities `uuid`/`jwt`/`base64`/`epoch`/`sha256`, `qr <text>`, `define <word>`,
//!   `tr <lang> <text>`).
//! - Fuzzy-ranked sections: `Files` (via `<0.4ms` trigram `FileIndex`), `Apps`, `Windows`,
//!   `Commands` (dispatching ALL 50 `FeatureId`s & unified `SuiteAction`s), and `Settings`.
//! - `Tab` inline **Action Sheet** (`Reveal in Explorer`, `Copy Path`, `Send to Phone`,
//!   `Quick Look`, `Move to Glint Pocket`, `Run as Admin`, etc.) with real Win32 shell/clipboard
//!   execution and `SuiteAction` bridging.
//! - Responsive Nightfall layout geometry (`720px` standard, clamped cleanly across 720p..4K,
//!   Ultrawide, and Portrait with zero dock overlap).

use crate::{
    paint::{b, Box2},
    suite::{
        palette::{
            dev_hub::{copy_text_to_clipboard, eval_dev_util, open_url_shell},
            evaluators::{evaluate_query, CurrencyTable, EvalAnswer, EvalKind},
            mft_index::{fuzzy_score_bytes, FileIndex},
            translator::{
                offline_phrasebook_lookup, parse_language_query, LanguageQuery, OfflineDictionary,
            },
        },
        CaptureKind, FeatureId, SuiteAction,
    },
    theme_studio::{MaterialFamily, ResponsiveMetrics, ThemeTokens},
};
use serde::{Deserialize, Serialize};
use std::process::Command;
use windows::{
    core::{HSTRING, PCWSTR},
    Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultSection {
    Files,
    Apps,
    Windows,
    Commands,
    Settings,
}

impl ResultSection {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Files => "Files",
            Self::Apps => "Apps",
            Self::Windows => "Windows",
            Self::Commands => "Commands",
            Self::Settings => "Settings",
        }
    }
}

/// Indexed desktop app catalog entry fed into Command Palette.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppEntry {
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub keywords: Vec<String>,
}

/// Open desktop window entry fed into Command Palette.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowEntry {
    pub hwnd: isize,
    pub title: String,
    pub exe: String,
}

/// Built-in Windows & Glint settings route.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingEntry {
    pub title: String,
    pub subtitle: String,
    pub uri: String,
    pub keywords: Vec<String>,
}

/// Command entry dispatching any Glint 1.0 `SuiteAction`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandEntry {
    pub id: String,
    pub feature: FeatureId,
    pub title: String,
    pub subtitle: String,
    pub keywords: Vec<String>,
    pub hotkey: Option<String>,
    pub action: SuiteAction,
}

/// Contextual item displayed inside the `Tab` inline Action Sheet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SheetAction {
    OpenFile { path: String },
    RevealInExplorer { path: String },
    CopyPath { path: String },
    SendToPhone { path: String },
    QuickLook { path: String },
    MoveToGlintPocket { path: String },
    RunAsAdmin { path: String },
    LaunchApp { path: String },
    FocusWindow { hwnd: isize },
    ToggleAlwaysOnTop { hwnd: isize },
    DispatchSuite { action: SuiteAction },
    OpenSettingsUri { uri: String },
    CopyText { text: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionSheetItem {
    pub id: String,
    pub label: String,
    pub shortcut: String,
    pub action: SheetAction,
}

impl ActionSheetItem {
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        shortcut: impl Into<String>,
        action: SheetAction,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            shortcut: shortcut.into(),
            action,
        }
    }
}

/// Primary payload attached to a ranked Command Palette result row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PalettePrimaryAction {
    OpenFile { path: String },
    LaunchApp { path: String },
    FocusWindow { hwnd: isize },
    DispatchSuite { action: SuiteAction },
    OpenSettingsUri { uri: String },
}

/// Unified result row displayed across the 5 fuzzy-ranked sections.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaletteResult {
    pub id: String,
    pub section: ResultSection,
    pub title: String,
    pub subtitle: String,
    pub badge: String,
    pub score: i32,
    pub match_indices: Vec<usize>,
    pub primary_action: PalettePrimaryAction,
    pub action_sheet: Vec<ActionSheetItem>,
}

/// Result of executing a primary row or inline Action Sheet command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExecutionOutcome {
    Executed(String),
    Dispatch(SuiteAction),
    Error(String),
}

/// Complete immutable paint snapshot emitted to the Nightfall UI layer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PaletteSnapshot {
    pub open: bool,
    pub query: String,
    pub answer_card: Option<EvalAnswer>,
    pub results: Vec<PaletteResult>,
    pub selected_index: usize,
    pub action_sheet_open: bool,
    pub action_sheet_index: usize,
}

// ============================================================================
// 1. Complete 50-Feature Command Catalog & Settings Routes
// ============================================================================

/// Builds the complete Command Palette command catalog covering ALL 50 Glint `FeatureId`s
/// with direct `SuiteAction` dispatch for every flagship workflow.
pub fn build_suite_command_catalog() -> Vec<CommandEntry> {
    let mut cmds = Vec::with_capacity(FeatureId::ALL.len() + 12);

    for feature in FeatureId::ALL {
        let meta = feature.meta();
        let action = canonical_action_for_feature(feature);
        let mut keywords = vec![
            meta.slug.to_owned(),
            format!("#{}", meta.rank),
            format!("f{:02}", meta.rank),
            meta.tier.code().to_ascii_lowercase(),
        ];
        keywords.extend(extra_keywords_for(feature).iter().map(|&s| s.to_owned()));

        cmds.push(CommandEntry {
            id: format!("cmd:{}", meta.slug),
            feature,
            title: meta.title.to_owned(),
            subtitle: format!(
                "Feature #{} · Tier {} · {}",
                meta.rank,
                meta.tier.code(),
                meta.slug
            ),
            keywords,
            hotkey: meta.default_hotkey.map(str::to_owned),
            action,
        });
    }

    // High-frequency quick workflow commands in addition to all 50 feature roots.
    for (id, feature, title, subtitle, keywords, action) in [
        (
            "cmd:capture-ocr",
            FeatureId::F05CaptureStudio,
            "Capture Live OCR Lens",
            "Extract text from any screen region",
            &["ocr", "text extractor", "copy text", "snip"][..],
            SuiteAction::StartCapture {
                mode: CaptureKind::LiveOcr,
            },
        ),
        (
            "cmd:capture-clip",
            FeatureId::F05CaptureStudio,
            "Record 60fps Region Clip",
            "Hardware GPU screen clip recorder",
            &["record", "video", "gif", "clip"],
            SuiteAction::StartCapture {
                mode: CaptureKind::RecordClip,
            },
        ),
        (
            "cmd:panic-blur",
            FeatureId::F42StreamerShield,
            "Trigger Streamer Panic Blur",
            "Drop instant frosted privacy veil over desktop",
            &["panic", "blur", "privacy", "stream", "obs"],
            SuiteAction::TogglePanicBlur,
        ),
        (
            "cmd:pixel-ruler",
            FeatureId::F26ColorPickerRuler,
            "Measure Screen with Pixel Ruler",
            "Inspect spacing and element distances",
            &["ruler", "measure", "px", "design"],
            SuiteAction::StartPixelRuler,
        ),
        (
            "cmd:theme-oled",
            FeatureId::F11MaterialStudio,
            "Switch Theme: OLED Pure Black",
            "True #000000 zero-burn-in surface theme",
            &["theme", "oled", "black", "material"],
            SuiteAction::ApplyThemeFamily {
                family: MaterialFamily::OledPureBlack,
            },
        ),
        (
            "cmd:theme-frost",
            FeatureId::F11MaterialStudio,
            "Switch Theme: Frosted Frost",
            "Daylight luminous crystal surface theme",
            &["theme", "light", "frost", "daylight"],
            SuiteAction::ApplyThemeFamily {
                family: MaterialFamily::FrostedFrost,
            },
        ),
        (
            "cmd:scan-qr",
            FeatureId::F41QrTool,
            "Scan QR Code on Screen",
            "Decode any visible QR code on your monitor",
            &["scan qr", "barcode", "decode qr", "qr"],
            SuiteAction::ScanScreenQr,
        ),
    ] {
        cmds.push(CommandEntry {
            id: id.to_owned(),
            feature,
            title: title.to_owned(),
            subtitle: subtitle.to_owned(),
            keywords: keywords.iter().map(|&s| s.to_owned()).collect(),
            hotkey: None,
            action,
        });
    }

    cmds
}

/// Maps every single one of the 50 `FeatureId`s to its canonical `SuiteAction`.
pub fn canonical_action_for_feature(feature: FeatureId) -> SuiteAction {
    match feature {
        FeatureId::F01CommandPalette => SuiteAction::OpenCommandPalette {
            initial_query: None,
        },
        FeatureId::F02ClipboardVault => SuiteAction::OpenClipboardVault { filter: None },
        FeatureId::F03AudioStudio => SuiteAction::OpenFeature { feature },
        FeatureId::F04WindowTiling => SuiteAction::SnapActiveWindow {
            zone: "primary".into(),
        },
        FeatureId::F05CaptureStudio => SuiteAction::StartCapture {
            mode: CaptureKind::Region,
        },
        FeatureId::F06DynamicPill => SuiteAction::OpenFeature { feature },
        FeatureId::F07WidgetEngine => SuiteAction::RefreshWidgets,
        FeatureId::F08GlintPocket => SuiteAction::OpenPocket,
        FeatureId::F09MonitorStudio => SuiteAction::OpenFeature { feature },
        FeatureId::F10QuickLook => SuiteAction::OpenFeature { feature },
        FeatureId::F11MaterialStudio => SuiteAction::ApplyThemeFamily {
            family: MaterialFamily::NightfallObsidian,
        },
        FeatureId::F12PhoneBridge => SuiteAction::PhoneSyncClipboard,
        FeatureId::F13SystemTrayHub => SuiteAction::OpenSystemTrayHub,
        FeatureId::F14MultiMonitorDocks => SuiteAction::OpenFeature { feature },
        FeatureId::F15EmojiPicker => SuiteAction::OpenEmojiPicker { tab: None },
        FeatureId::F16ExposePro => SuiteAction::OpenExpose { filter: None },
        FeatureId::F17FastAltTab => SuiteAction::CycleWindows {
            same_app_only: false,
            reverse: false,
        },
        FeatureId::F18DockBadges => SuiteAction::OpenFeature { feature },
        FeatureId::F19TextSnippets => SuiteAction::OpenFeature { feature },
        FeatureId::F20GamingAutoYield => SuiteAction::SetGamingYieldOverride { force_yield: None },
        FeatureId::F21PowerOverlay => SuiteAction::OpenPowerOverlay,
        FeatureId::F22KeepAwake => SuiteAction::SetKeepAwake {
            minutes: Some(60),
            presentation: false,
        },
        FeatureId::F23CalendarSync => SuiteAction::OpenFeature { feature },
        FeatureId::F24WidgetMarketplace => SuiteAction::OpenFeature { feature },
        FeatureId::F25FocusStudio => SuiteAction::StartFocusSession {
            minutes: 25,
            label: Some("Deep Focus".into()),
        },
        FeatureId::F26ColorPickerRuler => SuiteAction::StartColorPicker,
        FeatureId::F27TodayTasksPro => SuiteAction::OpenFeature { feature },
        FeatureId::F28ActivityMonitorPro => SuiteAction::OpenFeature { feature },
        FeatureId::F29ProfileSync => SuiteAction::OpenFeature { feature },
        FeatureId::F30WindowPinPip => SuiteAction::StartRegionPip,
        FeatureId::F31DockStacks => SuiteAction::OpenDockStack {
            stack_id: "downloads".into(),
        },
        FeatureId::F32NetworkVpnSwitcher => SuiteAction::OpenFeature { feature },
        FeatureId::F33TransferInterceptor => SuiteAction::OpenFeature { feature },
        FeatureId::F34SmartStartAuditor => SuiteAction::OpenFeature { feature },
        FeatureId::F35DevCommandHub => SuiteAction::OpenFeature { feature },
        FeatureId::F36AiQuickAsk => SuiteAction::AiQuickAsk {
            prompt: String::new(),
            selection: None,
        },
        FeatureId::F37BatchConverter => SuiteAction::OpenFeature { feature },
        FeatureId::F38HotkeyRemapper => SuiteAction::OpenFeature { feature },
        FeatureId::F39AudioCodecGuard => SuiteAction::ToggleFeature { feature },
        FeatureId::F40WallpaperReactive => SuiteAction::ToggleFeature { feature },
        FeatureId::F41QrTool => SuiteAction::OpenFeature { feature },
        FeatureId::F42StreamerShield => SuiteAction::ToggleStreamerShield,
        FeatureId::F43AppUninstaller => SuiteAction::OpenFeature { feature },
        FeatureId::F44TranslatorDictionary => SuiteAction::OpenFeature { feature },
        FeatureId::F45GlintAcoustics => SuiteAction::ToggleFeature { feature },
        FeatureId::F46SmartHomeControls => SuiteAction::OpenFeature { feature },
        FeatureId::F47TopMenuBar => SuiteAction::ToggleFeature { feature },
        FeatureId::F48MediaVisualizer => SuiteAction::ToggleFeature { feature },
        FeatureId::F49EyeCareGuard => SuiteAction::TriggerEyeBreak {
            skip: false,
            snooze_minutes: None,
        },
        FeatureId::F50PrismCompanion => SuiteAction::TriggerPrismCelebration,
    }
}

fn extra_keywords_for(feature: FeatureId) -> &'static [&'static str] {
    match feature {
        FeatureId::F01CommandPalette => &["search", "launcher", "everything", "raycast", "find"],
        FeatureId::F02ClipboardVault => &["clipboard", "paste", "history", "win+v"],
        FeatureId::F03AudioStudio => &["audio", "volume", "mixer", "mic", "mute", "sound"],
        FeatureId::F04WindowTiling => &["tile", "snap", "zones", "workspace", "profile"],
        FeatureId::F05CaptureStudio => &["screenshot", "snip", "capture", "ocr", "pin"],
        FeatureId::F06DynamicPill => &["pill", "island", "privacy", "live activity"],
        FeatureId::F07WidgetEngine => &["widgets", "weather", "gpu", "sticky note"],
        FeatureId::F08GlintPocket => &["pocket", "shelf", "dropzone", "dropover"],
        FeatureId::F09MonitorStudio => &["brightness", "ddcci", "monitor", "night shift", "hdmi"],
        FeatureId::F10QuickLook => &["preview", "quicklook", "spacebar"],
        FeatureId::F11MaterialStudio => &["theme", "glass", "nightfall", "oled", "frost"],
        FeatureId::F12PhoneBridge => &["phone", "iphone", "android", "continuity", "sms"],
        FeatureId::F13SystemTrayHub => &["tray", "battery", "mouse", "headset", "airpods"],
        FeatureId::F15EmojiPicker => &["emoji", "symbol", "kaomoji", "math"],
        FeatureId::F16ExposePro => &["expose", "desktops", "mission control"],
        FeatureId::F17FastAltTab => &["alttab", "switch window", "cycle"],
        FeatureId::F19TextSnippets => &["snippets", "expand", "templates"],
        FeatureId::F20GamingAutoYield => &["gaming", "fps", "yield", "fullscreen"],
        FeatureId::F21PowerOverlay => &["shutdown", "restart", "sleep", "lock", "power"],
        FeatureId::F22KeepAwake => &["caffeine", "awake", "presentation", "stay awake"],
        FeatureId::F25FocusStudio => &["focus", "pomodoro", "soundscape", "brown noise"],
        FeatureId::F26ColorPickerRuler => &["eyedropper", "color", "oklch", "hex", "ruler"],
        FeatureId::F28ActivityMonitorPro => &["task manager", "cpu", "ram", "processes", "eco"],
        FeatureId::F30WindowPinPip => &["pin", "always on top", "opacity", "pip"],
        FeatureId::F32NetworkVpnSwitcher => &["vpn", "tailscale", "dns", "wifi", "network"],
        FeatureId::F35DevCommandHub => &["ports", "docker", "wsl", "git", "localhost", "dev"],
        FeatureId::F36AiQuickAsk => &["ai", "ollama", "claude", "gemini", "openai", "ask"],
        FeatureId::F37BatchConverter => &["convert", "webp", "compress", "exif", "pdf"],
        FeatureId::F38HotkeyRemapper => &["hotkey", "remap", "caps lock", "hyper"],
        FeatureId::F39AudioCodecGuard => &["bluetooth", "a2dp", "hfp", "airpods", "stereo"],
        FeatureId::F41QrTool => &["qr", "barcode", "scan", "wifi qr"],
        FeatureId::F42StreamerShield => &["streamer", "obs", "blur", "shield", "privacy"],
        FeatureId::F43AppUninstaller => &["uninstall", "cleaner", "leftover", "appdata"],
        FeatureId::F44TranslatorDictionary => &["translate", "dictionary", "define", "pronounce"],
        FeatureId::F45GlintAcoustics => &["klack", "mechanical", "sound", "typing"],
        FeatureId::F46SmartHomeControls => &["lights", "hue", "home assistant", "scene"],
        FeatureId::F49EyeCareGuard => &["eye", "break", "20-20-20", "posture"],
        FeatureId::F50PrismCompanion => &["prism", "pet", "companion", "fox"],
        _ => &[],
    }
}

pub fn default_settings_catalog() -> Vec<SettingEntry> {
    [
        (
            "Display & Resolution",
            "Scale, HDR, refresh rate & multiple displays",
            "ms-settings:display",
            &["monitor", "dpi", "hdr", "hz"][..],
        ),
        (
            "Sound & Output Devices",
            "Volume mixer, input mic & spatial audio",
            "ms-settings:sound",
            &["audio", "speaker", "mic", "headset"],
        ),
        (
            "Bluetooth & Devices",
            "Pair headphones, mice & controllers",
            "ms-settings:bluetooth",
            &["bt", "airpods", "wireless"],
        ),
        (
            "Wi-Fi & Network",
            "Wireless networks, proxy & Ethernet",
            "ms-settings:network-wifi",
            &["wifi", "internet", "lan"],
        ),
        (
            "VPN Connections",
            "Windows VPN & tunnel profiles",
            "ms-settings:network-vpn",
            &["vpn", "wireguard", "tailscale"],
        ),
        (
            "Startup Apps",
            "Control programs launching at sign-in",
            "ms-settings:startupapps",
            &["boot", "startup", "bloat"],
        ),
        (
            "Storage Sense",
            "Disk usage, temporary files & cleanup",
            "ms-settings:storagesense",
            &["disk", "space", "clean"],
        ),
        (
            "Personalization & Colors",
            "Wallpaper, dark mode & accent color",
            "ms-settings:personalization",
            &["theme", "wallpaper", "dark"],
        ),
        (
            "Privacy · Microphone",
            "App microphone access permissions",
            "ms-settings:privacy-microphone",
            &["mic", "privacy", "guard"],
        ),
        (
            "Privacy · Camera",
            "App webcam access permissions",
            "ms-settings:privacy-webcam",
            &["cam", "webcam", "privacy"],
        ),
        (
            "Installed Apps",
            "Manage and uninstall Windows apps",
            "ms-settings:appsfeatures",
            &["uninstall", "programs"],
        ),
        (
            "Windows Update",
            "Security patches & system updates",
            "ms-settings:windowsupdate",
            &["update", "patch"],
        ),
        (
            "Glint Material Studio",
            "Nightfall, Frost, Liquid Glass & OLED optics",
            "glint://material-studio",
            &["glint", "theme", "frost", "prism"],
        ),
        (
            "Glint Command Palette & Search",
            "NTFS indexer roots & hotkeys",
            "glint://palette-settings",
            &["glint", "search", "ntfs", "hotkey"],
        ),
        (
            "Glint AI Quick Ask (BYOK)",
            "Opt-in toggle, Ollama & Credential Manager keys",
            "glint://ai-settings",
            &["glint", "ai", "ollama", "byok"],
        ),
    ]
    .into_iter()
    .map(|(title, subtitle, uri, kw)| SettingEntry {
        title: title.to_owned(),
        subtitle: subtitle.to_owned(),
        uri: uri.to_owned(),
        keywords: kw.iter().map(|&s| s.to_owned()).collect(),
    })
    .collect()
}

// ============================================================================
// 2. Contextual `Tab` Inline Action Sheet Builders & Executors
// ============================================================================

pub fn file_action_sheet(path: &str) -> Vec<ActionSheetItem> {
    let p = path.to_owned();
    vec![
        ActionSheetItem::new(
            "reveal_explorer",
            "Reveal in Explorer",
            "Ctrl+Enter",
            SheetAction::RevealInExplorer { path: p.clone() },
        ),
        ActionSheetItem::new(
            "copy_path",
            "Copy Path",
            "Ctrl+C",
            SheetAction::CopyPath { path: p.clone() },
        ),
        ActionSheetItem::new(
            "send_to_phone",
            "Send to Phone",
            "Ctrl+P",
            SheetAction::SendToPhone { path: p.clone() },
        ),
        ActionSheetItem::new(
            "quick_look",
            "Quick Look",
            "Space",
            SheetAction::QuickLook { path: p.clone() },
        ),
        ActionSheetItem::new(
            "move_to_pocket",
            "Move to Glint Pocket",
            "Ctrl+K",
            SheetAction::MoveToGlintPocket { path: p.clone() },
        ),
        ActionSheetItem::new(
            "run_as_admin",
            "Run as Admin",
            "Ctrl+Shift+Enter",
            SheetAction::RunAsAdmin { path: p.clone() },
        ),
        ActionSheetItem::new("open", "Open", "Enter", SheetAction::OpenFile { path: p }),
    ]
}

pub fn app_action_sheet(path: &str) -> Vec<ActionSheetItem> {
    let p = path.to_owned();
    vec![
        ActionSheetItem::new(
            "launch",
            "Launch App",
            "Enter",
            SheetAction::LaunchApp { path: p.clone() },
        ),
        ActionSheetItem::new(
            "run_as_admin",
            "Run as Admin",
            "Ctrl+Shift+Enter",
            SheetAction::RunAsAdmin { path: p.clone() },
        ),
        ActionSheetItem::new(
            "reveal_explorer",
            "Reveal in Explorer",
            "Ctrl+Enter",
            SheetAction::RevealInExplorer { path: p.clone() },
        ),
        ActionSheetItem::new(
            "copy_path",
            "Copy Path",
            "Ctrl+C",
            SheetAction::CopyPath { path: p },
        ),
    ]
}

/// Executes any inline `SheetAction` using real Win32 Shell / Clipboard APIs or returning a `SuiteAction`.
pub fn execute_sheet_action(action: &SheetAction) -> ExecutionOutcome {
    match action {
        SheetAction::OpenFile { path } | SheetAction::LaunchApp { path } => {
            match open_url_shell(path) {
                Ok(()) => ExecutionOutcome::Executed(format!("Opened {path}")),
                Err(e) => ExecutionOutcome::Error(e),
            }
        }
        SheetAction::RevealInExplorer { path } => {
            let arg = format!("/select,\"{path}\"");
            match Command::new("explorer.exe").arg(arg).spawn() {
                Ok(_) => ExecutionOutcome::Executed(format!("Revealed {path} in Explorer")),
                Err(e) => ExecutionOutcome::Error(format!("Explorer launch failed: {e}")),
            }
        }
        SheetAction::CopyPath { path } | SheetAction::CopyText { text: path } => {
            match copy_text_to_clipboard(path) {
                Ok(()) => ExecutionOutcome::Executed(format!("Copied `{path}`")),
                Err(e) => ExecutionOutcome::Error(e),
            }
        }
        SheetAction::SendToPhone { path } => ExecutionOutcome::Dispatch(SuiteAction::Custom {
            feature: FeatureId::F12PhoneBridge,
            command: "send_file".into(),
            payload: Some(path.clone()),
        }),
        SheetAction::QuickLook { path } => {
            ExecutionOutcome::Dispatch(SuiteAction::QuickLookFile { path: path.clone() })
        }
        SheetAction::MoveToGlintPocket { path } => {
            ExecutionOutcome::Dispatch(SuiteAction::StageFilesInPocket {
                paths: vec![path.clone()],
            })
        }
        SheetAction::RunAsAdmin { path } => {
            let verb = HSTRING::from("runas");
            let file = HSTRING::from(path.as_str());
            let rc = unsafe {
                ShellExecuteW(
                    None,
                    &verb,
                    &file,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    SW_SHOWNORMAL,
                )
            };
            if (rc.0 as isize) > 32 {
                ExecutionOutcome::Executed(format!("Elevated launch requested for {path}"))
            } else {
                ExecutionOutcome::Error(format!("Run as Admin failed (code {})", rc.0 as isize))
            }
        }
        SheetAction::FocusWindow { hwnd } => ExecutionOutcome::Dispatch(SuiteAction::Custom {
            feature: FeatureId::F17FastAltTab,
            command: "focus_window".into(),
            payload: Some(hwnd.to_string()),
        }),
        SheetAction::ToggleAlwaysOnTop { hwnd } => {
            ExecutionOutcome::Dispatch(SuiteAction::ToggleAlwaysOnTop { hwnd: *hwnd })
        }
        SheetAction::DispatchSuite { action } => ExecutionOutcome::Dispatch(action.clone()),
        SheetAction::OpenSettingsUri { uri } => {
            if uri.starts_with("glint://") {
                let feature = match uri.as_str() {
                    "glint://material-studio" => FeatureId::F11MaterialStudio,
                    "glint://ai-settings" => FeatureId::F36AiQuickAsk,
                    _ => FeatureId::F01CommandPalette,
                };
                ExecutionOutcome::Dispatch(SuiteAction::OpenFeature { feature })
            } else {
                match open_url_shell(uri) {
                    Ok(()) => ExecutionOutcome::Executed(format!("Opened setting `{uri}`")),
                    Err(e) => ExecutionOutcome::Error(e),
                }
            }
        }
    }
}

// ============================================================================
// 3. Responsive Nightfall Command Palette Layout Geometry
// ============================================================================

/// Mathematically clamped Nightfall glass geometry for the Command Palette (`r = 26`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaletteLayout {
    pub frame: Box2,
    pub search_bar: Box2,
    pub answer_card: Option<Box2>,
    pub results_area: Box2,
    pub action_sheet: Option<Box2>,
    pub footer: Box2,
    pub corner_radius: f32,
    pub row_height: f32,
    pub max_visible_rows: usize,
}

impl PaletteLayout {
    pub fn compute(
        metrics: &ResponsiveMetrics,
        tokens: &ThemeTokens,
        has_answer: bool,
        action_sheet_open: bool,
    ) -> Self {
        let frame = metrics.centered_overlay(metrics.palette_w, metrics.palette_max_h);
        let pad = 16.0;
        let inner_w = (frame.w - 2.0 * pad).max(160.0);
        let search_h = (48.0 * metrics.font_scale).clamp(40.0, 56.0);
        let footer_h = 30.0;
        let search_bar = b(frame.x + pad, frame.y + pad, inner_w, search_h);

        let mut cursor_y = search_bar.y + search_bar.h + 10.0;
        let answer_card = if has_answer && frame.h >= 240.0 {
            let ah = (76.0 * metrics.font_scale).clamp(62.0, 88.0);
            let rect = b(frame.x + pad, cursor_y, inner_w, ah);
            cursor_y += ah + 10.0;
            Some(rect)
        } else {
            None
        };

        let footer_y = (frame.y + frame.h - pad - footer_h).max(cursor_y + 32.0);
        let footer = b(frame.x + pad, footer_y, inner_w, footer_h);
        let body_h = (footer_y - cursor_y - 8.0).max(40.0);

        let (results_area, action_sheet) = if action_sheet_open {
            if inner_w >= 540.0 {
                let sheet_w = (inner_w * 0.42).clamp(210.0, 290.0);
                let list_w = (inner_w - sheet_w - 10.0).max(160.0);
                (
                    b(frame.x + pad, cursor_y, list_w, body_h),
                    Some(b(frame.x + pad + list_w + 10.0, cursor_y, sheet_w, body_h)),
                )
            } else {
                // Narrow/portrait viewports flip the inline Action Sheet full-width over results.
                let full = b(frame.x + pad, cursor_y, inner_w, body_h);
                (full, Some(full))
            }
        } else {
            (b(frame.x + pad, cursor_y, inner_w, body_h), None)
        };

        let row_height = (44.0 * metrics.font_scale).clamp(36.0, 48.0);
        let max_visible_rows = ((results_area.h / row_height).floor() as usize).clamp(1, 14);
        let corner_radius = tokens.scaled_radius(26.0);

        Self {
            frame,
            search_bar,
            answer_card,
            results_area,
            action_sheet,
            footer,
            corner_radius,
            row_height,
            max_visible_rows,
        }
    }
}

// ============================================================================
// 4. Command Palette Stateful Engine
// ============================================================================

pub struct CommandPaletteEngine {
    pub open: bool,
    pub query: String,
    pub selected_index: usize,
    pub action_sheet_open: bool,
    pub action_sheet_index: usize,
    pub file_index: FileIndex,
    pub apps: Vec<AppEntry>,
    pub windows: Vec<WindowEntry>,
    pub commands: Vec<CommandEntry>,
    pub settings: Vec<SettingEntry>,
    pub rates: CurrencyTable,
    pub dictionary: OfflineDictionary,
    enabled_flags: std::collections::BTreeMap<FeatureId, bool>,
    cached_snapshot: Option<PaletteSnapshot>,
}

impl Default for CommandPaletteEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandPaletteEngine {
    pub fn new() -> Self {
        Self {
            open: false,
            query: String::new(),
            selected_index: 0,
            action_sheet_open: false,
            action_sheet_index: 0,
            file_index: FileIndex::new(),
            apps: Vec::new(),
            windows: Vec::new(),
            commands: build_suite_command_catalog(),
            settings: default_settings_catalog(),
            rates: CurrencyTable::bundled_offline(),
            dictionary: OfflineDictionary::new(),
            enabled_flags: Default::default(),
            cached_snapshot: None,
        }
    }

    pub(super) fn enabled(&self, feature: FeatureId) -> bool {
        self.enabled_flags
            .get(&feature)
            .copied()
            .unwrap_or_else(|| feature.meta().enabled_default)
    }

    pub(super) fn set_enabled(&mut self, feature: FeatureId, enabled: bool) {
        self.enabled_flags.insert(feature, enabled);
        self.cached_snapshot = None;
    }

    pub fn open_with_query(&mut self, initial_query: Option<String>) -> PaletteSnapshot {
        self.open = true;
        self.query = initial_query.unwrap_or_default();
        self.selected_index = 0;
        self.action_sheet_open = false;
        self.action_sheet_index = 0;
        self.rebuild_snapshot()
    }

    pub fn close(&mut self) {
        self.open = false;
        self.action_sheet_open = false;
        self.cached_snapshot = None;
    }

    pub fn set_query(&mut self, query: impl Into<String>) -> PaletteSnapshot {
        self.query = query.into();
        self.selected_index = 0;
        self.action_sheet_open = false;
        self.action_sheet_index = 0;
        self.rebuild_snapshot()
    }

    pub fn toggle_action_sheet(&mut self) -> bool {
        let has_actions = self
            .selected_result()
            .is_some_and(|r| !r.action_sheet.is_empty());
        if !has_actions {
            self.action_sheet_open = false;
            return false;
        }
        self.action_sheet_open = !self.action_sheet_open;
        self.action_sheet_index = 0;
        if let Some(snap) = self.cached_snapshot.as_mut() {
            snap.action_sheet_open = self.action_sheet_open;
            snap.action_sheet_index = 0;
        }
        self.action_sheet_open
    }

    pub fn move_selection(&mut self, delta: isize) {
        if self.action_sheet_open {
            let count = self.selected_result().map_or(0, |r| r.action_sheet.len());
            if count > 0 {
                let next = (self.action_sheet_index as isize + delta).rem_euclid(count as isize);
                self.action_sheet_index = next as usize;
            }
        } else if let Some(snap) = &self.cached_snapshot {
            let count = snap.results.len();
            if count > 0 {
                let next = (self.selected_index as isize + delta).rem_euclid(count as isize);
                self.selected_index = next as usize;
            }
        }
        if let Some(snap) = self.cached_snapshot.as_mut() {
            snap.selected_index = self.selected_index;
            snap.action_sheet_index = self.action_sheet_index;
        }
    }

    pub fn selected_result(&self) -> Option<&PaletteResult> {
        self.cached_snapshot
            .as_ref()?
            .results
            .get(self.selected_index)
    }

    pub fn selected_sheet_item(&self) -> Option<&ActionSheetItem> {
        self.selected_result()?
            .action_sheet
            .get(self.action_sheet_index)
    }

    pub fn snapshot(&mut self) -> PaletteSnapshot {
        if let Some(snap) = &self.cached_snapshot {
            return snap.clone();
        }
        self.rebuild_snapshot()
    }

    /// Evaluates the live query across Live Answer Cards + all 5 fuzzy-ranked sections.
    pub fn rebuild_snapshot(&mut self) -> PaletteSnapshot {
        let q = self.query.trim();
        let (answer_card, results) = if self.enabled(FeatureId::F01CommandPalette) {
            (
                self.evaluate_live_answer_card(q),
                self.rank_all_sections(q, 8),
            )
        } else {
            (None, Vec::new())
        };
        if self.selected_index >= results.len() {
            self.selected_index = 0;
        }
        let snap = PaletteSnapshot {
            open: self.open,
            query: self.query.clone(),
            answer_card,
            results,
            selected_index: self.selected_index,
            action_sheet_open: self.action_sheet_open,
            action_sheet_index: self.action_sheet_index,
        };
        self.cached_snapshot = Some(snap.clone());
        snap
    }

    fn evaluate_live_answer_card(&self, q: &str) -> Option<EvalAnswer> {
        if q.is_empty() {
            return None;
        }
        // 1. Inline QR generator preview (`qr <payload>`)
        if let Some(rest) = strip_prefix_ci(q, "qr ") {
            if !self.enabled(FeatureId::F41QrTool) {
                return None;
            }
            let payload = rest.trim();
            if !payload.is_empty() {
                return Some(EvalAnswer {
                    kind: EvalKind::QrPreview,
                    expression: "Instant QR Code".into(),
                    primary: payload.to_owned(),
                    secondary: "Enter · Copy QR image as PNG".into(),
                    copy_text: payload.to_owned(),
                    badge: EvalKind::QrPreview.badge().into(),
                    swatch_argb: None,
                });
            }
        }
        // 2. Inline Dictionary (`define <word>`) & Translator (`tr <lang> <text>`)
        if let Some(lq) = parse_language_query(q) {
            if !self.enabled(FeatureId::F44TranslatorDictionary) {
                return None;
            }
            match lq {
                LanguageQuery::Define(word) => {
                    if let Some(entry) = self.dictionary.lookup(&word) {
                        let def = entry.definitions.first().cloned().unwrap_or_default();
                        return Some(EvalAnswer {
                            kind: EvalKind::Dictionary,
                            expression: format!(
                                "{} {} · {}",
                                entry.word, entry.phonetic, entry.part_of_speech
                            ),
                            primary: def.clone(),
                            secondary: format!("Synonyms: {}", entry.synonyms.join(", ")),
                            copy_text: def,
                            badge: EvalKind::Dictionary.badge().into(),
                            swatch_argb: None,
                        });
                    }
                }
                LanguageQuery::Translate { target_lang, text } => {
                    if let Some(phrase) = offline_phrasebook_lookup(&text, target_lang.iso) {
                        return Some(EvalAnswer {
                            kind: EvalKind::Translation,
                            expression: format!("Translate → {}", target_lang.name),
                            primary: phrase.to_owned(),
                            secondary: format!(
                                "Offline Phrasebook · Enter · Copy ({})",
                                target_lang.bcp47
                            ),
                            copy_text: phrase.to_owned(),
                            badge: EvalKind::Translation.badge().into(),
                            swatch_argb: None,
                        });
                    }
                }
            }
        }
        // 3. Inline Dev Hub utilities (`uuid`, `jwt`, `base64`, `epoch`, `sha256`)
        if self.enabled(FeatureId::F35DevCommandHub) {
            if let Some(dev_ans) = eval_dev_util(q) {
                return Some(dev_ans);
            }
        }
        // 4. Math / Unit / Color / Base / Timezone / Currency evaluators
        evaluate_query(q, &self.rates)
    }

    fn rank_all_sections(&self, q: &str, per_section_limit: usize) -> Vec<PaletteResult> {
        let lower_q = q.to_ascii_lowercase();
        let needle = lower_q.as_bytes();
        let mut all = Vec::with_capacity(per_section_limit * 5);

        // 1. Files (sub-millisecond trigram/prefix arena)
        if !q.is_empty() || !self.file_index.is_empty() {
            for hit in self.file_index.search(q, per_section_limit) {
                let badge = if hit.is_dir {
                    "Folder".into()
                } else if hit.extension.is_empty() {
                    "File".into()
                } else {
                    hit.extension.to_ascii_uppercase()
                };
                all.push(PaletteResult {
                    id: format!("file:{}", hit.id),
                    section: ResultSection::Files,
                    title: hit.name,
                    subtitle: hit.parent_dir,
                    badge,
                    score: hit.score,
                    match_indices: hit.match_indices,
                    primary_action: PalettePrimaryAction::OpenFile {
                        path: hit.path.clone(),
                    },
                    action_sheet: file_action_sheet(&hit.path),
                });
            }
        }

        // 2. Apps
        let mut app_hits: Vec<PaletteResult> = self
            .apps
            .iter()
            .filter_map(|app| {
                let score = if needle.is_empty() {
                    100
                } else {
                    score_text_with_keywords(needle, &app.name, &app.keywords)?
                };
                Some(PaletteResult {
                    id: format!("app:{}", app.name),
                    section: ResultSection::Apps,
                    title: app.name.clone(),
                    subtitle: app.path.clone(),
                    badge: "App".into(),
                    score: score + 40,
                    match_indices: compute_indices_ci(needle, &app.name),
                    primary_action: PalettePrimaryAction::LaunchApp {
                        path: app.path.clone(),
                    },
                    action_sheet: app_action_sheet(&app.path),
                })
            })
            .collect();
        sort_and_trim(&mut app_hits, per_section_limit);
        all.extend(app_hits);

        // 3. Windows
        let mut win_hits: Vec<PaletteResult> = self
            .windows
            .iter()
            .filter_map(|w| {
                let score = if needle.is_empty() {
                    90
                } else {
                    let s1 = fuzzy_score_bytes(needle, w.title.to_ascii_lowercase().as_bytes());
                    let s2 = fuzzy_score_bytes(needle, w.exe.to_ascii_lowercase().as_bytes());
                    s1.into_iter().chain(s2).max()?
                };
                Some(PaletteResult {
                    id: format!("win:{}", w.hwnd),
                    section: ResultSection::Windows,
                    title: w.title.clone(),
                    subtitle: w.exe.clone(),
                    badge: "Window".into(),
                    score: score + 30,
                    match_indices: compute_indices_ci(needle, &w.title),
                    primary_action: PalettePrimaryAction::FocusWindow { hwnd: w.hwnd },
                    action_sheet: vec![
                        ActionSheetItem::new(
                            "focus",
                            "Focus Window",
                            "Enter",
                            SheetAction::FocusWindow { hwnd: w.hwnd },
                        ),
                        ActionSheetItem::new(
                            "pin",
                            "Toggle Always on Top",
                            "Win+Ctrl+T",
                            SheetAction::ToggleAlwaysOnTop { hwnd: w.hwnd },
                        ),
                    ],
                })
            })
            .collect();
        sort_and_trim(&mut win_hits, per_section_limit);
        all.extend(win_hits);

        // 4. Commands (all 50 Glint Suite features + quick workflow actions)
        let mut cmd_hits: Vec<PaletteResult> = self
            .commands
            .iter()
            .filter_map(|c| {
                let score = if needle.is_empty() {
                    120 - i32::from(c.feature.rank())
                } else {
                    score_text_with_keywords(needle, &c.title, &c.keywords)?
                };
                Some(PaletteResult {
                    id: c.id.clone(),
                    section: ResultSection::Commands,
                    title: c.title.clone(),
                    subtitle: c.subtitle.clone(),
                    badge: c.hotkey.clone().unwrap_or_else(|| "Command".into()),
                    score: score + 20,
                    match_indices: compute_indices_ci(needle, &c.title),
                    primary_action: PalettePrimaryAction::DispatchSuite {
                        action: c.action.clone(),
                    },
                    action_sheet: vec![
                        ActionSheetItem::new(
                            "run_cmd",
                            "Execute Command",
                            "Enter",
                            SheetAction::DispatchSuite {
                                action: c.action.clone(),
                            },
                        ),
                        ActionSheetItem::new(
                            "copy_slug",
                            "Copy Command Slug",
                            "Ctrl+C",
                            SheetAction::CopyText {
                                text: c.feature.slug().to_owned(),
                            },
                        ),
                    ],
                })
            })
            .collect();
        sort_and_trim(&mut cmd_hits, per_section_limit);
        all.extend(cmd_hits);

        // 5. Settings
        let mut set_hits: Vec<PaletteResult> = self
            .settings
            .iter()
            .filter_map(|s| {
                let score = if needle.is_empty() {
                    40
                } else {
                    score_text_with_keywords(needle, &s.title, &s.keywords)?
                };
                Some(PaletteResult {
                    id: format!("setting:{}", s.uri),
                    section: ResultSection::Settings,
                    title: s.title.clone(),
                    subtitle: s.subtitle.clone(),
                    badge: "Setting".into(),
                    score,
                    match_indices: compute_indices_ci(needle, &s.title),
                    primary_action: PalettePrimaryAction::OpenSettingsUri { uri: s.uri.clone() },
                    action_sheet: vec![
                        ActionSheetItem::new(
                            "open_setting",
                            "Open Setting",
                            "Enter",
                            SheetAction::OpenSettingsUri { uri: s.uri.clone() },
                        ),
                        ActionSheetItem::new(
                            "copy_uri",
                            "Copy Settings URI",
                            "Ctrl+C",
                            SheetAction::CopyText {
                                text: s.uri.clone(),
                            },
                        ),
                    ],
                })
            })
            .collect();
        sort_and_trim(&mut set_hits, per_section_limit);
        all.extend(set_hits);

        all.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.section.cmp(&b.section))
        });
        all
    }
}

fn score_text_with_keywords(needle: &[u8], title: &str, keywords: &[String]) -> Option<i32> {
    let mut best = fuzzy_score_bytes(needle, title.to_ascii_lowercase().as_bytes());
    for kw in keywords {
        if let Some(s) = fuzzy_score_bytes(needle, kw.to_ascii_lowercase().as_bytes()) {
            let weighted = s - 40;
            best = Some(best.map_or(weighted, |cur| cur.max(weighted)));
        }
    }
    best
}

fn compute_indices_ci(needle: &[u8], title: &str) -> Vec<usize> {
    if needle.is_empty() {
        return Vec::new();
    }
    let lower = title.to_ascii_lowercase();
    let hay = lower.as_bytes();
    let mut out = Vec::with_capacity(needle.len());
    let mut ni = 0usize;
    for (hi, &hb) in hay.iter().enumerate() {
        if hb == needle[ni] {
            out.push(hi);
            ni += 1;
            if ni == needle.len() {
                break;
            }
        }
    }
    if out.len() == needle.len() {
        out
    } else {
        Vec::new()
    }
}

fn sort_and_trim(items: &mut Vec<PaletteResult>, limit: usize) {
    items.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.cmp(&b.title)));
    items.truncate(limit);
}

fn strip_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .and_then(|_| text.get(prefix.len()..))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn command_catalog_covers_all_50_glint_features() {
        let catalog = build_suite_command_catalog();
        let covered: HashSet<FeatureId> = catalog.iter().map(|c| c.feature).collect();
        for f in FeatureId::ALL {
            assert!(
                covered.contains(&f),
                "Command Palette catalog missing SuiteAction entry for {f:?}"
            );
        }
    }

    #[test]
    fn palette_aggregates_live_answers_sections_and_tab_action_sheet() {
        let mut engine = CommandPaletteEngine::new();
        engine.file_index.upsert_path(
            r"C:\Users\dev\Documents\design_spec_v2.pdf",
            false,
            120_000,
            1_797_573_900,
            1,
            0,
        );
        engine.apps.push(AppEntry {
            name: "Visual Studio Code".into(),
            path: r"C:\Program Files\VSCode\Code.exe".into(),
            keywords: vec!["vscode".into(), "editor".into()],
        });
        engine.windows.push(WindowEntry {
            hwnd: 42,
            title: "Glint — Visual Studio Code".into(),
            exe: "code.exe".into(),
        });

        // 1. Live math answer card
        let snap = engine.open_with_query(Some("18% of 2450".into()));
        assert!(snap.open);
        assert_eq!(snap.answer_card.as_ref().unwrap().primary, "441");

        // 2. File search + Tab Action Sheet with all required file actions
        let snap2 = engine.set_query("design_spec_v2");
        assert_eq!(snap2.results[0].section, ResultSection::Files);
        assert!(engine.toggle_action_sheet());
        let sheet = &engine.selected_result().unwrap().action_sheet;
        let labels: Vec<&str> = sheet.iter().map(|a| a.label.as_str()).collect();
        for req in [
            "Reveal in Explorer",
            "Copy Path",
            "Send to Phone",
            "Quick Look",
            "Move to Glint Pocket",
            "Run as Admin",
        ] {
            assert!(labels.contains(&req), "missing Action Sheet item `{req}`");
        }

        // Dispatching Quick Look and Move to Glint Pocket returns exact SuiteActions
        let ql = sheet.iter().find(|a| a.label == "Quick Look").unwrap();
        assert_eq!(
            execute_sheet_action(&ql.action),
            ExecutionOutcome::Dispatch(SuiteAction::QuickLookFile {
                path: r"C:\Users\dev\Documents\design_spec_v2.pdf".into()
            })
        );
        let pkt = sheet
            .iter()
            .find(|a| a.label == "Move to Glint Pocket")
            .unwrap();
        assert_eq!(
            execute_sheet_action(&pkt.action),
            ExecutionOutcome::Dispatch(SuiteAction::StageFilesInPocket {
                paths: vec![r"C:\Users\dev\Documents\design_spec_v2.pdf".into()]
            })
        );

        // 3. Inline dictionary & QR answer cards
        let def_snap = engine.set_query("define ephemeral");
        assert_eq!(
            def_snap.answer_card.as_ref().unwrap().kind,
            EvalKind::Dictionary
        );
        let qr_snap = engine.set_query("qr https://getglint.app");
        assert_eq!(
            qr_snap.answer_card.as_ref().unwrap().kind,
            EvalKind::QrPreview
        );

        // 4. Multi-byte UTF-8 queries must never panic in prefix checks
        let utf8_snap = engine.set_query("おはよう");
        assert!(utf8_snap.open);
    }
}
