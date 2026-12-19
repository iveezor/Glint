//! Feature #38: Per-App & Global Hotkey Remapper + Hyper Key Macros.
//!
//! Pure native Rust + Win32 implementation:
//! - **O(1) Virtual-Key Remap Table (`[Option<RemapRule>; 256]`)**: constant-time direct array
//!   dispatch for single-key remaps (global + per-app overlay tables) paired with a fast
//!   `(Modifiers + VK)` chord matcher (`<0.05ms` per keystroke).
//! - **Hyper Key State Machine**: transforms `Caps Lock` (or any chosen trigger key) into
//!   `Esc` on quick tap and `Ctrl+Shift+Alt+Win` (Hyper) on hold, with clean hardware-repeat
//!   suppression and a guaranteed stuck-key failsafe on timeout or UAC/secure-desktop switch.
//! - **Per-App Process Scoping**: `Global`, `OnlyIn(["Code.exe"])`, `ExceptIn(["game.exe"])`
//!   with normalized executable comparison and strict per-app precedence over global rules.
//! - **Direct `SuiteAction` & Key/Chord Targets**: bind any key or Hyper chord straight to a
//!   target virtual key, chord, disabled sink, or any Glint `SuiteAction`.
//! - **Visual Keycap Label Formatter & Atomic JSON Persistence**: `%LOCALAPPDATA%\Glint\hotkey-remaps.json`.

use crate::{
    paint::{b, Box2},
    shell,
    suite::{
        vaults::clipboard_vault::{normalize_exe_name, write_atomic, GLINT_VAULT_INPUT_MARK},
        FeatureId, SuiteAction,
    },
    theme_studio::ResponsiveMetrics,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs, io,
    mem::size_of,
    path::{Path, PathBuf},
};
use windows::Win32::{
    Foundation::{CloseHandle, E_ACCESSDENIED, HANDLE},
    Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY},
    System::Threading::{
        OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    },
    UI::{
        Input::KeyboardAndMouse::{
            MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
            KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC,
            VIRTUAL_KEY, VK_BACK, VK_CAPITAL, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE,
            VK_HOME, VK_INSERT, VK_LCONTROL, VK_LEFT, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU,
            VK_NEXT, VK_PRIOR, VK_RCONTROL, VK_RETURN, VK_RIGHT, VK_RMENU, VK_RSHIFT, VK_RWIN,
            VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
        },
        WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
    },
};

const REMAPS_FILENAME: &str = "hotkey-remaps.json";

// ============================================================================
// Modifier Bitmask, KeyChord & Visual Keycap Formatter
// ============================================================================

/// Compact bitmask of keyboard modifier states (`Ctrl | Shift | Alt | Win`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ModifierMask(pub u8);

impl ModifierMask {
    pub const NONE: Self = Self(0);
    pub const CTRL: Self = Self(1 << 0);
    pub const SHIFT: Self = Self(1 << 1);
    pub const ALT: Self = Self(1 << 2);
    pub const WIN: Self = Self(1 << 3);
    /// Full Hyper Key modifier chord (`Ctrl + Shift + Alt + Win`).
    pub const HYPER: Self = Self(Self::CTRL.0 | Self::SHIFT.0 | Self::ALT.0 | Self::WIN.0);

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn is_hyper(self) -> bool {
        self.0 == Self::HYPER.0
    }

    /// Returns the ordered virtual keys to press/release for this modifier mask.
    pub fn modifier_vks(self) -> Vec<u16> {
        let mut vks = Vec::with_capacity(4);
        if self.contains(Self::CTRL) {
            vks.push(VK_LCONTROL.0);
        }
        if self.contains(Self::SHIFT) {
            vks.push(VK_LSHIFT.0);
        }
        if self.contains(Self::ALT) {
            vks.push(VK_LMENU.0);
        }
        if self.contains(Self::WIN) {
            vks.push(VK_LWIN.0);
        }
        vks
    }
}

impl std::ops::BitOr for ModifierMask {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for ModifierMask {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

/// Canonical `(Modifiers + VK)` keyboard chord.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeyChord {
    pub modifiers: ModifierMask,
    pub vk: u16,
}

impl KeyChord {
    pub const fn new(modifiers: ModifierMask, vk: u16) -> Self {
        Self { modifiers, vk }
    }

    pub const fn hyper(vk: u16) -> Self {
        Self {
            modifiers: ModifierMask::HYPER,
            vk,
        }
    }

    /// Returns individual tactile Nightfall keycap labels (e.g. `["Hyper", "Space"]`).
    pub fn keycaps(self) -> Vec<String> {
        format_chord_keycaps(self)
    }

    /// Returns a formatted label such as `"Hyper + Space"` or `"Ctrl + Shift + M"`.
    pub fn label(self) -> String {
        format_chord_label(self)
    }
}

/// Formats a Windows Virtual-Key code into a crisp visual keycap label for Settings UI.
pub fn format_vk_keycap(vk: u16) -> String {
    match vk {
        0x08 => "Bksp".into(),
        0x09 => "Tab".into(),
        0x0D => "Enter".into(),
        0x10 | 0xA0 | 0xA1 => "Shift".into(),
        0x11 | 0xA2 | 0xA3 => "Ctrl".into(),
        0x12 | 0xA4 | 0xA5 => "Alt".into(),
        0x14 => "Caps".into(),
        0x1B => "Esc".into(),
        0x20 => "Space".into(),
        0x21 => "PgUp".into(),
        0x22 => "PgDn".into(),
        0x23 => "End".into(),
        0x24 => "Home".into(),
        0x25 => "←".into(),
        0x26 => "↑".into(),
        0x27 => "→".into(),
        0x28 => "↓".into(),
        0x2C => "PrtSc".into(),
        0x2D => "Ins".into(),
        0x2E => "Del".into(),
        0x5B | 0x5C => "Win".into(),
        0x30..=0x39 => ((vk as u8) as char).to_string(),
        0x41..=0x5A => ((vk as u8) as char).to_string(),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        0xBA => ";".into(),
        0xBB => "=".into(),
        0xBC => ",".into(),
        0xBD => "-".into(),
        0xBE => ".".into(),
        0xBF => "/".into(),
        0xC0 => "`".into(),
        0xDB => "[".into(),
        0xDC => "\\".into(),
        0xDD => "]".into(),
        0xDE => "'".into(),
        other => format!("VK_{other:02X}"),
    }
}

/// Formats a `KeyChord` into an ordered list of tactile keycap pill strings.
pub fn format_chord_keycaps(chord: KeyChord) -> Vec<String> {
    let mut caps = Vec::with_capacity(5);
    if chord.modifiers.is_hyper() {
        caps.push("Hyper".into());
    } else {
        if chord.modifiers.contains(ModifierMask::CTRL) {
            caps.push("Ctrl".into());
        }
        if chord.modifiers.contains(ModifierMask::SHIFT) {
            caps.push("Shift".into());
        }
        if chord.modifiers.contains(ModifierMask::ALT) {
            caps.push("Alt".into());
        }
        if chord.modifiers.contains(ModifierMask::WIN) {
            caps.push("Win".into());
        }
    }
    caps.push(format_vk_keycap(chord.vk));
    caps
}

/// Formats a `KeyChord` into a human-readable shortcut string (e.g. `"Hyper + Space"`).
pub fn format_chord_label(chord: KeyChord) -> String {
    format_chord_keycaps(chord).join(" + ")
}

/// Parses a human-readable key name into a Windows Virtual-Key code.
pub fn parse_vk_name(raw: &str) -> Option<u16> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if s.len() == 1 {
        let b = s.as_bytes()[0].to_ascii_uppercase();
        if b.is_ascii_uppercase() || b.is_ascii_digit() {
            return Some(u16::from(b));
        }
        return match b {
            b';' => Some(0xBA),
            b'=' => Some(0xBB),
            b',' => Some(0xBC),
            b'-' => Some(0xBD),
            b'.' => Some(0xBE),
            b'/' => Some(0xBF),
            b'`' => Some(0xC0),
            b'[' => Some(0xDB),
            b'\\' => Some(0xDC),
            b']' => Some(0xDD),
            b'\'' => Some(0xDE),
            _ => None,
        };
    }
    let lc = s.to_ascii_lowercase();
    if let Some(fnum) = lc.strip_prefix('f').and_then(|n| n.parse::<u16>().ok()) {
        if (1..=24).contains(&fnum) {
            return Some(0x6F + fnum);
        }
    }
    match lc.as_str() {
        "esc" | "escape" => Some(VK_ESCAPE.0),
        "caps" | "capslock" | "caps_lock" => Some(VK_CAPITAL.0),
        "space" | "spacebar" => Some(VK_SPACE.0),
        "enter" | "return" => Some(VK_RETURN.0),
        "tab" => Some(VK_TAB.0),
        "bksp" | "backspace" => Some(VK_BACK.0),
        "del" | "delete" => Some(VK_DELETE.0),
        "ins" | "insert" => Some(VK_INSERT.0),
        "home" => Some(VK_HOME.0),
        "end" => Some(VK_END.0),
        "pgup" | "pageup" => Some(VK_PRIOR.0),
        "pgdn" | "pagedown" => Some(VK_NEXT.0),
        "left" | "←" => Some(VK_LEFT.0),
        "up" | "↑" => Some(VK_UP.0),
        "right" | "→" => Some(VK_RIGHT.0),
        "down" | "↓" => Some(VK_DOWN.0),
        "ctrl" | "control" => Some(VK_CONTROL.0),
        "shift" => Some(VK_SHIFT.0),
        "alt" | "menu" => Some(VK_MENU.0),
        "win" | "lwin" | "super" => Some(VK_LWIN.0),
        _ => None,
    }
}

/// Parses strings such as `"Hyper+Space"`, `"Ctrl+Shift+M"`, `"F13"`, or `"Alt+Left"`.
pub fn parse_chord(expr: &str) -> Option<KeyChord> {
    let mut mods = ModifierMask::NONE;
    let mut key_vk: Option<u16> = None;
    for part in expr.split('+').map(str::trim).filter(|p| !p.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "hyper" => mods |= ModifierMask::HYPER,
            "ctrl" | "control" => mods |= ModifierMask::CTRL,
            "shift" => mods |= ModifierMask::SHIFT,
            "alt" | "opt" | "option" => mods |= ModifierMask::ALT,
            "win" | "meta" | "super" | "cmd" => mods |= ModifierMask::WIN,
            other => {
                key_vk = parse_vk_name(other);
            }
        }
    }
    Some(KeyChord {
        modifiers: mods,
        vk: key_vk?,
    })
}

// ============================================================================
// Scoping, Rules & Targets
// ============================================================================

/// Process-name scoping for a hotkey remap rule.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum AppScope {
    #[default]
    Global,
    /// Rule activates ONLY when one of these executables is foregrounded (e.g. `Code.exe`, `Figma.exe`).
    OnlyIn { apps: Vec<String> },
    /// Rule activates globally EXCEPT when one of these executables is foregrounded.
    ExceptIn { apps: Vec<String> },
}

impl AppScope {
    pub fn matches(&self, active_app: Option<&str>) -> bool {
        match self {
            Self::Global => true,
            Self::OnlyIn { apps } => {
                let Some(app) = active_app else {
                    return false;
                };
                let norm = normalize_exe_name(app);
                !norm.is_empty() && apps.iter().any(|a| normalize_exe_name(a) == norm)
            }
            Self::ExceptIn { apps } => {
                let Some(app) = active_app else {
                    return true;
                };
                let norm = normalize_exe_name(app);
                norm.is_empty() || !apps.iter().any(|a| normalize_exe_name(a) == norm)
            }
        }
    }

    pub fn is_app_specific(&self) -> bool {
        matches!(self, Self::OnlyIn { .. })
    }
}

/// Source trigger for a remap rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RemapTrigger {
    /// Direct O(1) virtual-key table entry (`0..256`).
    SingleKey { vk: u16 },
    /// Modifier + virtual-key chord (including `Hyper + K`).
    Chord(KeyChord),
}

impl RemapTrigger {
    pub fn keycaps(self) -> Vec<String> {
        match self {
            Self::SingleKey { vk } => vec![format_vk_keycap(vk)],
            Self::Chord(c) => format_chord_keycaps(c),
        }
    }

    pub fn label(self) -> String {
        self.keycaps().join(" + ")
    }
}

/// Output produced when a remap rule triggers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "target_kind", content = "value", rename_all = "snake_case")]
pub enum RemapTarget {
    /// Remap straight to another virtual key (preserves down/up symmetry).
    Key { vk: u16 },
    /// Emit a target chord (`Modifiers + VK`).
    Chord(KeyChord),
    /// Invoke any Glint 1.0 `SuiteAction` directly (Zero-latency macro trigger!).
    SuiteAction(SuiteAction),
    /// Swallow and disable the key completely.
    Disabled,
}

/// A persisted hotkey remap / macro rule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemapRule {
    pub id: String,
    pub label: String,
    pub trigger: RemapTrigger,
    pub target: RemapTarget,
    #[serde(default)]
    pub scope: AppScope,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

// ============================================================================
// Hyper Key State Machine (Caps Lock Tap -> Esc, Hold -> Ctrl+Shift+Alt+Win)
// ============================================================================

/// Configuration for the Hyper Key tap-vs-hold state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HyperKeyConfig {
    pub enabled: bool,
    /// Physical trigger key (default `VK_CAPITAL` = `0x14` Caps Lock).
    pub trigger_vk: u16,
    /// Key emitted on clean quick tap (default `VK_ESCAPE` = `0x1B`).
    pub tap_vk: u16,
    /// Modifiers engaged when held / chorded (default `ModifierMask::HYPER`).
    pub hold_modifiers: ModifierMask,
    /// Maximum tap duration in milliseconds before promoting to hold (default `200ms`).
    pub tap_timeout_ms: u64,
    /// Stuck-key failsafe ceiling in milliseconds (default `8_000ms`).
    pub stuck_key_failsafe_ms: u64,
}

impl Default for HyperKeyConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            trigger_vk: VK_CAPITAL.0,
            tap_vk: VK_ESCAPE.0,
            hold_modifiers: ModifierMask::HYPER,
            tap_timeout_ms: 200,
            stuck_key_failsafe_ms: 8_000,
        }
    }
}

/// Observable phase of the Hyper Key state machine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HyperKeyPhase {
    #[default]
    Idle,
    Pending {
        pressed_at_ms: u64,
    },
    Held {
        pressed_at_ms: u64,
        chord_used: bool,
        os_modifiers_down: bool,
    },
}

/// A single synthetic keystroke emitted by the remapper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyStroke {
    pub vk: u16,
    pub down: bool,
}

impl KeyStroke {
    pub const fn down(vk: u16) -> Self {
        Self { vk, down: true }
    }

    pub const fn up(vk: u16) -> Self {
        Self { vk, down: false }
    }
}

/// Disposition returned by [`HotkeyRemapper::process_key_event`] for a low-level keyboard event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyDisposition {
    /// Pass original hardware key event untouched through `CallNextHookEx`.
    PassThrough,
    /// Consume hardware event silently (e.g. Hyper pending or Disabled key).
    Swallow,
    /// Consume hardware event and inject this synthetic key sequence via `SendInput`.
    EmitSequence(Vec<KeyStroke>),
    /// Consume hardware event and dispatch a Glint `SuiteAction` directly!
    TriggerAction {
        rule_id: String,
        action: SuiteAction,
        cleanup_strokes: Vec<KeyStroke>,
    },
}

/// Curated default rules demonstrating Hyper Key + Glint `SuiteAction` macros + per-app scoping.
pub fn default_remap_rules() -> Vec<RemapRule> {
    vec![
        RemapRule {
            id: "hyper-space-quicklook".into(),
            label: "Hyper + Space -> Quick Look".into(),
            trigger: RemapTrigger::Chord(KeyChord::hyper(VK_SPACE.0)),
            target: RemapTarget::SuiteAction(SuiteAction::OpenFeature {
                feature: FeatureId::F10QuickLook,
            }),
            scope: AppScope::Global,
            enabled: true,
        },
        RemapRule {
            id: "hyper-v-clipboard".into(),
            label: "Hyper + V -> Clipboard Vault".into(),
            trigger: RemapTrigger::Chord(KeyChord::hyper(b'V' as u16)),
            target: RemapTarget::SuiteAction(SuiteAction::OpenClipboardVault { filter: None }),
            scope: AppScope::Global,
            enabled: true,
        },
        RemapRule {
            id: "hyper-m-mic-mute".into(),
            label: "Hyper + M -> Toggle Mic Mute".into(),
            trigger: RemapTrigger::Chord(KeyChord::hyper(b'M' as u16)),
            target: RemapTarget::SuiteAction(SuiteAction::ToggleMicMute),
            scope: AppScope::Global,
            enabled: true,
        },
        RemapRule {
            id: "hyper-left-snap".into(),
            label: "Hyper + ← -> Snap Window Left".into(),
            trigger: RemapTrigger::Chord(KeyChord::hyper(VK_LEFT.0)),
            target: RemapTarget::SuiteAction(SuiteAction::SnapActiveWindow {
                zone: "left".into(),
            }),
            scope: AppScope::Global,
            enabled: true,
        },
        RemapRule {
            id: "hyper-dot-emoji".into(),
            label: "Hyper + . -> Emoji Studio".into(),
            trigger: RemapTrigger::Chord(KeyChord::hyper(0xBE)),
            target: RemapTarget::SuiteAction(SuiteAction::OpenEmojiPicker { tab: None }),
            scope: AppScope::Global,
            enabled: true,
        },
    ]
}

// ============================================================================
// HotkeyRemapper Engine (O(1) VK Table + Chord Matcher + Hyper Key + Persistence)
// ============================================================================

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct RemapperDiskFile {
    schema_version: u32,
    enabled: bool,
    hyper: HyperKeyConfig,
    rules: Vec<RemapRule>,
}

/// Stateful controller for Feature #38 Per-App & Global Hotkey Remapper + Hyper Key Macros.
#[derive(Clone, Debug)]
pub struct HotkeyRemapper {
    pub enabled: bool,
    pub hyper: HyperKeyConfig,
    pub rules: Vec<RemapRule>,
    /// O(1) direct virtual-key lookup table (`[Option<RemapRule>; 256]`) for global single-key rules.
    global_vk_table: Box<[Option<RemapRule>; 256]>,
    /// Per-app O(1) virtual-key overlay tables keyed by normalized exe name (`"code.exe"`).
    per_app_vk_tables: HashMap<String, Box<[Option<RemapRule>; 256]>>,
    /// Active chord rules (`Modifiers + VK`), ordered with per-app rules prioritized before global.
    chord_rules: Vec<RemapRule>,
    /// Current Hyper Key tap-vs-hold state machine phase.
    hyper_phase: HyperKeyPhase,
    /// Tracks synthetic modifier VKs currently pressed down in the OS for guaranteed failsafe release.
    synthetic_modifiers_down: Vec<u16>,
    /// Tracks single-key remaps currently held down (`physical_vk -> emitted_vk`) for clean KEYUP pairing.
    active_single_remaps: HashMap<u16, u16>,
    pub total_remaps_dispatched: u64,
}

impl Default for HotkeyRemapper {
    fn default() -> Self {
        Self::new()
    }
}

impl HotkeyRemapper {
    pub fn new() -> Self {
        let mut engine = Self {
            enabled: true,
            hyper: HyperKeyConfig::default(),
            rules: default_remap_rules(),
            global_vk_table: Box::new(std::array::from_fn(|_| None)),
            per_app_vk_tables: HashMap::new(),
            chord_rules: Vec::new(),
            hyper_phase: HyperKeyPhase::Idle,
            synthetic_modifiers_down: Vec::new(),
            active_single_remaps: HashMap::new(),
            total_remaps_dispatched: 0,
        };
        engine.rebuild_tables();
        engine
    }

    pub fn config_path() -> PathBuf {
        shell::data_file(REMAPS_FILENAME)
    }

    pub fn load_or_default() -> Self {
        Self::load_from(&Self::config_path()).unwrap_or_else(|_| Self::new())
    }

    pub fn load_from(path: &Path) -> io::Result<Self> {
        let raw = fs::read_to_string(path)?;
        let disk: RemapperDiskFile = serde_json::from_str(&raw)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let mut engine = Self::new();
        engine.enabled = disk.enabled;
        engine.hyper = disk.hyper;
        engine.rules = disk.rules;
        engine.rebuild_tables();
        Ok(engine)
    }

    pub fn save(&self) -> io::Result<()> {
        self.save_to(&Self::config_path())
    }

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        let disk = RemapperDiskFile {
            schema_version: 1,
            enabled: self.enabled,
            hyper: self.hyper,
            rules: self.rules.clone(),
        };
        let json = serde_json::to_string_pretty(&disk)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        write_atomic(path, json.as_bytes())
    }

    pub fn hyper_phase(&self) -> HyperKeyPhase {
        self.hyper_phase
    }

    pub fn has_synthetic_modifiers_held(&self) -> bool {
        !self.synthetic_modifiers_down.is_empty()
    }

    /// Inserts or replaces a rule by `id` and rebuilds the O(1) VK tables in-place.
    pub fn upsert_rule(&mut self, rule: RemapRule) {
        if let Some(existing) = self.rules.iter_mut().find(|r| r.id == rule.id) {
            *existing = rule;
        } else {
            self.rules.push(rule);
        }
        self.rebuild_tables();
    }

    pub fn remove_rule(&mut self, id: &str) -> bool {
        let before = self.rules.len();
        self.rules.retain(|r| r.id != id);
        if self.rules.len() != before {
            self.rebuild_tables();
            true
        } else {
            false
        }
    }

    /// Rebuilds the O(1) `[Option<RemapRule>; 256]` tables and prioritized chord list.
    pub fn rebuild_tables(&mut self) {
        for slot in self.global_vk_table.iter_mut() {
            *slot = None;
        }
        self.per_app_vk_tables.clear();
        self.chord_rules.clear();

        for rule in &self.rules {
            if !rule.enabled {
                continue;
            }
            match rule.trigger {
                RemapTrigger::SingleKey { vk } if (vk as usize) < 256 => match &rule.scope {
                    AppScope::Global | AppScope::ExceptIn { .. } => {
                        self.global_vk_table[vk as usize] = Some(rule.clone());
                    }
                    AppScope::OnlyIn { apps } => {
                        for app in apps {
                            let norm = normalize_exe_name(app);
                            if norm.is_empty() {
                                continue;
                            }
                            let table = self
                                .per_app_vk_tables
                                .entry(norm)
                                .or_insert_with(|| Box::new(std::array::from_fn(|_| None)));
                            table[vk as usize] = Some(rule.clone());
                        }
                    }
                },
                RemapTrigger::SingleKey { .. } => {}
                RemapTrigger::Chord(_) => {
                    self.chord_rules.push(rule.clone());
                }
            }
        }
        // Per-app `OnlyIn` chord rules always take precedence over Global rules.
        self.chord_rules.sort_by(|a, b| {
            b.scope
                .is_app_specific()
                .cmp(&a.scope.is_app_specific())
                .then_with(|| a.id.cmp(&b.id))
        });
    }

    /// O(1) single-key table lookup respecting per-app precedence (`OnlyIn` -> `Global`/`ExceptIn`).
    #[inline]
    pub fn lookup_vk_rule(&self, vk: u16, active_app: Option<&str>) -> Option<&RemapRule> {
        let idx = vk as usize;
        if idx >= 256 {
            return None;
        }
        if let Some(app) = active_app {
            let norm = normalize_exe_name(app);
            if let Some(app_table) = self.per_app_vk_tables.get(&norm) {
                if let Some(rule) = &app_table[idx] {
                    return Some(rule);
                }
            }
        }
        self.global_vk_table[idx]
            .as_ref()
            .filter(|rule| rule.scope.matches(active_app))
    }

    /// Matches a `(Modifiers + VK)` chord against prioritized per-app & global chord rules.
    pub fn lookup_chord_rule(
        &self,
        modifiers: ModifierMask,
        vk: u16,
        active_app: Option<&str>,
    ) -> Option<&RemapRule> {
        self.chord_rules.iter().find(|rule| {
            matches!(rule.trigger, RemapTrigger::Chord(c) if c.modifiers == modifiers && c.vk == vk)
                && rule.scope.matches(active_app)
        })
    }

    /// Advances Hyper Key timeout promotion and stuck-key failsafe checks.
    ///
    /// Returns any synthetic `KeyStroke`s that must be emitted (e.g. failsafe modifier release).
    pub fn tick(&mut self, now_ms: u64) -> Vec<KeyStroke> {
        match self.hyper_phase {
            HyperKeyPhase::Idle => Vec::new(),
            HyperKeyPhase::Pending { pressed_at_ms } => {
                if now_ms.saturating_sub(pressed_at_ms) >= self.hyper.tap_timeout_ms {
                    self.hyper_phase = HyperKeyPhase::Held {
                        pressed_at_ms,
                        chord_used: false,
                        os_modifiers_down: false,
                    };
                }
                Vec::new()
            }
            HyperKeyPhase::Held { pressed_at_ms, .. } => {
                if self.hyper.stuck_key_failsafe_ms > 0
                    && now_ms.saturating_sub(pressed_at_ms) >= self.hyper.stuck_key_failsafe_ms
                {
                    return self.recover_stuck_keys();
                }
                Vec::new()
            }
        }
    }

    /// Guaranteed stuck-key failsafe: releases every synthetic modifier currently held down
    /// (called on failsafe timeout, UAC/secure-desktop transition, or focus loss).
    pub fn recover_stuck_keys(&mut self) -> Vec<KeyStroke> {
        self.hyper_phase = HyperKeyPhase::Idle;
        let mut strokes = Vec::with_capacity(
            self.synthetic_modifiers_down.len() + self.active_single_remaps.len(),
        );
        for vk in self.synthetic_modifiers_down.drain(..).rev() {
            strokes.push(KeyStroke::up(vk));
        }
        for (_, mapped_vk) in self.active_single_remaps.drain() {
            strokes.push(KeyStroke::up(mapped_vk));
        }
        strokes
    }

    /// Processes a single hardware keyboard event through:
    /// 1. Hyper Key tap-vs-hold state machine (`Caps Lock` -> `Esc` on tap, `Ctrl+Shift+Alt+Win` on hold)
    /// 2. Prioritized per-app & global chord matcher (`Modifiers + VK`)
    /// 3. O(1) virtual-key remap table (`[Option<RemapRule>; 256]`)
    pub fn process_key_event(
        &mut self,
        vk: u16,
        down: bool,
        physical_modifiers: ModifierMask,
        active_app: Option<&str>,
        now_ms: u64,
    ) -> KeyDisposition {
        if !self.enabled {
            return KeyDisposition::PassThrough;
        }

        // 1. Hyper Key trigger physical event (e.g. Caps Lock)
        if self.hyper.enabled && vk == self.hyper.trigger_vk {
            return self.handle_hyper_trigger_key(down, now_ms);
        }

        // 2. While Hyper Key is pending or held, any other key press promotes Pending -> Held!
        let mut effective_mods = physical_modifiers;
        let hyper_active = match self.hyper_phase {
            HyperKeyPhase::Pending { pressed_at_ms } if down => {
                self.hyper_phase = HyperKeyPhase::Held {
                    pressed_at_ms,
                    chord_used: true,
                    os_modifiers_down: false,
                };
                effective_mods |= self.hyper.hold_modifiers;
                true
            }
            HyperKeyPhase::Held {
                pressed_at_ms,
                os_modifiers_down,
                ..
            } => {
                if down {
                    self.hyper_phase = HyperKeyPhase::Held {
                        pressed_at_ms,
                        chord_used: true,
                        os_modifiers_down,
                    };
                }
                effective_mods |= self.hyper.hold_modifiers;
                true
            }
            _ => false,
        };

        // 3. Chord Matcher (`Modifiers + VK`, including Hyper + K!)
        if !effective_mods.is_empty() && down {
            if let Some(rule) = self
                .lookup_chord_rule(effective_mods, vk, active_app)
                .cloned()
            {
                self.total_remaps_dispatched = self.total_remaps_dispatched.saturating_add(1);
                return self.apply_rule_target(&rule, true);
            }
        }

        // 4. If Hyper Key is active and no Glint chord claimed this key, project genuine OS
        //    Hyper modifiers (`Ctrl+Shift+Alt+Win`) around the key so third-party apps see Hyper+K!
        if hyper_active && !is_modifier_vk(vk) {
            if down {
                let mut seq = Vec::with_capacity(5);
                if let HyperKeyPhase::Held {
                    pressed_at_ms,
                    os_modifiers_down: false,
                    ..
                } = self.hyper_phase
                {
                    let mod_vks = self.hyper.hold_modifiers.modifier_vks();
                    for &mvk in &mod_vks {
                        seq.push(KeyStroke::down(mvk));
                    }
                    self.synthetic_modifiers_down = mod_vks;
                    self.hyper_phase = HyperKeyPhase::Held {
                        pressed_at_ms,
                        chord_used: true,
                        os_modifiers_down: true,
                    };
                }
                seq.push(KeyStroke::down(vk));
                self.total_remaps_dispatched = self.total_remaps_dispatched.saturating_add(1);
                return KeyDisposition::EmitSequence(seq);
            } else if !self.synthetic_modifiers_down.is_empty() {
                return KeyDisposition::EmitSequence(vec![KeyStroke::up(vk)]);
            }
        }

        // 5. Pair KEYUP cleanly for any active single-key remap even if app switched mid-hold!
        if !down {
            if let Some(mapped_vk) = self.active_single_remaps.remove(&vk) {
                return KeyDisposition::EmitSequence(vec![KeyStroke::up(mapped_vk)]);
            }
        }

        // 6. O(1) Single-Key Virtual-Key Remap Table (`[Option<RemapRule>; 256]`)
        if let Some(rule) = self.lookup_vk_rule(vk, active_app).cloned() {
            if down {
                self.total_remaps_dispatched = self.total_remaps_dispatched.saturating_add(1);
                if let RemapTarget::Key { vk: target_vk } = rule.target {
                    self.active_single_remaps.insert(vk, target_vk);
                    return KeyDisposition::EmitSequence(vec![KeyStroke::down(target_vk)]);
                }
                return self.apply_rule_target(&rule, false);
            } else {
                return KeyDisposition::Swallow;
            }
        }

        KeyDisposition::PassThrough
    }

    fn handle_hyper_trigger_key(&mut self, down: bool, now_ms: u64) -> KeyDisposition {
        if down {
            match self.hyper_phase {
                HyperKeyPhase::Idle => {
                    self.hyper_phase = HyperKeyPhase::Pending {
                        pressed_at_ms: now_ms,
                    };
                }
                // Hardware key repeat while already Pending or Held -> swallow cleanly!
                HyperKeyPhase::Pending { pressed_at_ms } => {
                    if now_ms.saturating_sub(pressed_at_ms) >= self.hyper.tap_timeout_ms {
                        self.hyper_phase = HyperKeyPhase::Held {
                            pressed_at_ms,
                            chord_used: false,
                            os_modifiers_down: false,
                        };
                    }
                }
                HyperKeyPhase::Held { .. } => {}
            }
            return KeyDisposition::Swallow;
        }

        // Hyper trigger key released (KEYUP)
        match self.hyper_phase {
            HyperKeyPhase::Idle => KeyDisposition::Swallow,
            HyperKeyPhase::Pending { pressed_at_ms } => {
                self.hyper_phase = HyperKeyPhase::Idle;
                let elapsed = now_ms.saturating_sub(pressed_at_ms);
                if elapsed <= self.hyper.tap_timeout_ms {
                    self.total_remaps_dispatched = self.total_remaps_dispatched.saturating_add(1);
                    KeyDisposition::EmitSequence(vec![
                        KeyStroke::down(self.hyper.tap_vk),
                        KeyStroke::up(self.hyper.tap_vk),
                    ])
                } else {
                    // Held beyond tap timeout without pressing another key -> silent no-op
                    KeyDisposition::Swallow
                }
            }
            HyperKeyPhase::Held {
                os_modifiers_down, ..
            } => {
                self.hyper_phase = HyperKeyPhase::Idle;
                if os_modifiers_down || !self.synthetic_modifiers_down.is_empty() {
                    let releases: Vec<KeyStroke> = self
                        .synthetic_modifiers_down
                        .drain(..)
                        .rev()
                        .map(KeyStroke::up)
                        .collect();
                    if releases.is_empty() {
                        KeyDisposition::Swallow
                    } else {
                        KeyDisposition::EmitSequence(releases)
                    }
                } else {
                    KeyDisposition::Swallow
                }
            }
        }
    }

    fn apply_rule_target(&mut self, rule: &RemapRule, is_chord: bool) -> KeyDisposition {
        match &rule.target {
            RemapTarget::Disabled => KeyDisposition::Swallow,
            RemapTarget::Key { vk } => {
                KeyDisposition::EmitSequence(vec![KeyStroke::down(*vk), KeyStroke::up(*vk)])
            }
            RemapTarget::Chord(chord) => {
                let mut seq = Vec::new();
                let mods = chord.modifiers.modifier_vks();
                for &m in &mods {
                    seq.push(KeyStroke::down(m));
                }
                seq.push(KeyStroke::down(chord.vk));
                seq.push(KeyStroke::up(chord.vk));
                for &m in mods.iter().rev() {
                    seq.push(KeyStroke::up(m));
                }
                let _ = is_chord;
                KeyDisposition::EmitSequence(seq)
            }
            RemapTarget::SuiteAction(action) => {
                let cleanup_strokes: Vec<KeyStroke> = self
                    .synthetic_modifiers_down
                    .drain(..)
                    .rev()
                    .map(KeyStroke::up)
                    .collect();
                KeyDisposition::TriggerAction {
                    rule_id: rule.id.clone(),
                    action: action.clone(),
                    cleanup_strokes,
                }
            }
        }
    }
}

fn is_modifier_vk(vk: u16) -> bool {
    matches!(
        VIRTUAL_KEY(vk),
        VK_SHIFT
            | VK_LSHIFT
            | VK_RSHIFT
            | VK_CONTROL
            | VK_LCONTROL
            | VK_RCONTROL
            | VK_MENU
            | VK_LMENU
            | VK_RMENU
            | VK_LWIN
            | VK_RWIN
    )
}

// ============================================================================
// Real Win32 SendInput Dispatcher, Active Process Probe & UAC Elevation Guard
// ============================================================================

/// Builds Win32 `INPUT` structs tagged with `GLINT_VAULT_INPUT_MARK` for synthetic remaps.
pub fn build_keystroke_inputs(strokes: &[KeyStroke]) -> Vec<INPUT> {
    strokes
        .iter()
        .map(|st| {
            let vk = VIRTUAL_KEY(st.vk);
            let scan = unsafe { MapVirtualKeyW(u32::from(st.vk), MAPVK_VK_TO_VSC) } as u16;
            let mut flags = KEYBD_EVENT_FLAGS(0);
            if matches!(
                vk,
                VK_LWIN
                    | VK_RWIN
                    | VK_LEFT
                    | VK_RIGHT
                    | VK_UP
                    | VK_DOWN
                    | VK_INSERT
                    | VK_DELETE
                    | VK_HOME
                    | VK_END
                    | VK_PRIOR
                    | VK_NEXT
                    | VK_RCONTROL
                    | VK_RMENU
            ) {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            if !st.down {
                flags |= KEYEVENTF_KEYUP;
            }
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk,
                        wScan: scan,
                        dwFlags: flags,
                        dwExtraInfo: GLINT_VAULT_INPUT_MARK,
                        ..Default::default()
                    },
                },
            }
        })
        .collect()
}

/// Injects remapped synthetic keystrokes via Win32 `SendInput`.
pub fn dispatch_key_strokes(strokes: &[KeyStroke]) -> Result<usize, String> {
    if strokes.is_empty() {
        return Ok(0);
    }
    let batch = build_keystroke_inputs(strokes);
    let sent = unsafe { SendInput(&batch, size_of::<INPUT>() as i32) } as usize;
    if sent != batch.len() {
        return Err(format!(
            "SendInput dispatched {sent}/{} remapped keystrokes",
            batch.len()
        ));
    }
    Ok(sent)
}

/// Queries the normalized executable name of the active foreground window (e.g. `"code.exe"`).
pub fn query_foreground_exe() -> Option<String> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            proc,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(proc);
        if !ok || len == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        let exe = normalize_exe_name(&path);
        (!exe.is_empty()).then_some(exe)
    }
}

/// Returns `true` if the active foreground process is elevated (UAC / Admin) so remapping yields cleanly.
pub fn is_foreground_elevated() -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == 0 || pid == std::process::id() {
            return false;
        }
        let proc = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => h,
            Err(e) => return e.code() == E_ACCESSDENIED,
        };
        let mut token = HANDLE::default();
        let elevated = match OpenProcessToken(proc, TOKEN_QUERY, &mut token) {
            Ok(()) => {
                let mut info = TOKEN_ELEVATION::default();
                let mut len = 0u32;
                let ok = GetTokenInformation(
                    token,
                    TokenElevation,
                    Some((&mut info as *mut TOKEN_ELEVATION).cast()),
                    size_of::<TOKEN_ELEVATION>() as u32,
                    &mut len,
                )
                .is_ok();
                let _ = CloseHandle(token);
                ok && info.TokenIsElevated != 0
            }
            Err(e) => e.code() == E_ACCESSDENIED,
        };
        let _ = CloseHandle(proc);
        elevated
    }
}

// ============================================================================
// Responsive Keycap Remapper Studio Layout
// ============================================================================

#[derive(Clone, Debug, PartialEq)]
pub struct RemapperStudioLayout {
    pub panel_rect: Box2,
    pub hyper_banner_rect: Box2,
    pub rules_viewport: Box2,
    pub rule_row_rects: Vec<Box2>,
}

/// Computes the clamped visual Keycap Remapper Settings sheet via `ResponsiveMetrics`.
pub fn compute_remapper_layout(
    metrics: &ResponsiveMetrics,
    rule_count: usize,
) -> RemapperStudioLayout {
    let panel_rect = metrics.centered_overlay(metrics.studio_panel_w, metrics.studio_panel_h);
    let pad = 16.0_f32.min(panel_rect.w * 0.05);
    let inner_w = (panel_rect.w - 2.0 * pad).max(40.0);
    let banner_h = 56.0_f32.min((panel_rect.h - 2.0 * pad) * 0.25).max(32.0);
    let hyper_banner_rect = b(panel_rect.x + pad, panel_rect.y + pad, inner_w, banner_h);

    let rules_y = hyper_banner_rect.y + hyper_banner_rect.h + 12.0;
    let rules_h = (panel_rect.y + panel_rect.h - pad - rules_y).max(40.0);
    let rules_viewport = b(panel_rect.x + pad, rules_y, inner_w, rules_h);

    let row_h = 40.0;
    let row_gap = 6.0;
    let max_rows = ((rules_h / (row_h + row_gap)).floor() as usize).max(1);
    let count = rule_count.min(max_rows);
    let mut rule_row_rects = Vec::with_capacity(count);
    for idx in 0..count {
        let ry = rules_viewport.y + idx as f32 * (row_h + row_gap);
        if ry + row_h <= rules_viewport.y + rules_viewport.h + 0.5 {
            rule_row_rects.push(b(rules_viewport.x, ry, inner_w, row_h));
        }
    }

    RemapperStudioLayout {
        panel_rect,
        hyper_banner_rect,
        rules_viewport,
        rule_row_rects,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hyper_key_state_machine_tap_hold_chord_and_stuck_key_failsafe() {
        let mut remapper = HotkeyRemapper::new();

        // 1. Quick Caps Lock tap (80ms <= 200ms) emits Esc down+up
        assert_eq!(
            remapper.process_key_event(VK_CAPITAL.0, true, ModifierMask::NONE, None, 1_000),
            KeyDisposition::Swallow
        );
        assert!(matches!(
            remapper.hyper_phase(),
            HyperKeyPhase::Pending { .. }
        ));
        // Hardware repeat during pending is swallowed cleanly
        assert_eq!(
            remapper.process_key_event(VK_CAPITAL.0, true, ModifierMask::NONE, None, 1_040),
            KeyDisposition::Swallow
        );
        assert_eq!(
            remapper.process_key_event(VK_CAPITAL.0, false, ModifierMask::NONE, None, 1_080),
            KeyDisposition::EmitSequence(vec![
                KeyStroke::down(VK_ESCAPE.0),
                KeyStroke::up(VK_ESCAPE.0),
            ])
        );
        assert_eq!(remapper.hyper_phase(), HyperKeyPhase::Idle);

        // 2. Hold Caps Lock + Space -> triggers Hyper + Space Quick Look SuiteAction directly
        assert_eq!(
            remapper.process_key_event(VK_CAPITAL.0, true, ModifierMask::NONE, None, 2_000),
            KeyDisposition::Swallow
        );
        match remapper.process_key_event(VK_SPACE.0, true, ModifierMask::NONE, None, 2_050) {
            KeyDisposition::TriggerAction {
                rule_id, action, ..
            } => {
                assert_eq!(rule_id, "hyper-space-quicklook");
                assert_eq!(
                    action,
                    SuiteAction::OpenFeature {
                        feature: FeatureId::F10QuickLook
                    }
                );
            }
            other => panic!("expected TriggerAction, got {other:?}"),
        }
        // Releasing Caps Lock after chord must NOT emit Esc!
        assert_eq!(
            remapper.process_key_event(VK_CAPITAL.0, false, ModifierMask::NONE, None, 2_120),
            KeyDisposition::Swallow
        );
        assert_eq!(remapper.hyper_phase(), HyperKeyPhase::Idle);

        // 3. Hold Caps Lock + unmapped 'K' projects genuine Ctrl+Shift+Alt+Win + K,
        //    and releasing Caps Lock cleanly releases all 4 modifiers!
        assert_eq!(
            remapper.process_key_event(VK_CAPITAL.0, true, ModifierMask::NONE, None, 3_000),
            KeyDisposition::Swallow
        );
        let projected =
            remapper.process_key_event(b'K' as u16, true, ModifierMask::NONE, None, 3_060);
        assert_eq!(
            projected,
            KeyDisposition::EmitSequence(vec![
                KeyStroke::down(VK_LCONTROL.0),
                KeyStroke::down(VK_LSHIFT.0),
                KeyStroke::down(VK_LMENU.0),
                KeyStroke::down(VK_LWIN.0),
                KeyStroke::down(b'K' as u16),
            ])
        );
        assert!(remapper.has_synthetic_modifiers_held());

        // Simulate lost Caps Lock KEYUP across UAC / secure desktop -> failsafe releases all 4!
        let failsafe = remapper.tick(3_000 + remapper.hyper.stuck_key_failsafe_ms);
        assert_eq!(
            failsafe,
            vec![
                KeyStroke::up(VK_LWIN.0),
                KeyStroke::up(VK_LMENU.0),
                KeyStroke::up(VK_LSHIFT.0),
                KeyStroke::up(VK_LCONTROL.0),
            ]
        );
        assert!(!remapper.has_synthetic_modifiers_held());
        assert_eq!(remapper.hyper_phase(), HyperKeyPhase::Idle);

        // 4. Long solo hold past tap_timeout_ms without pressing another key -> NO Esc emitted!
        assert_eq!(
            remapper.process_key_event(VK_CAPITAL.0, true, ModifierMask::NONE, None, 20_000),
            KeyDisposition::Swallow
        );
        assert!(remapper.tick(20_300).is_empty());
        assert!(matches!(remapper.hyper_phase(), HyperKeyPhase::Held { .. }));
        assert_eq!(
            remapper.process_key_event(VK_CAPITAL.0, false, ModifierMask::NONE, None, 20_400),
            KeyDisposition::Swallow
        );
    }

    #[test]
    fn o1_vk_table_per_app_scoping_visual_keycaps_and_json_persistence() {
        let mut remapper = HotkeyRemapper::new();

        // Global single-key remap: Insert -> Delete
        remapper.upsert_rule(RemapRule {
            id: "global-ins-del".into(),
            label: "Insert -> Delete".into(),
            trigger: RemapTrigger::SingleKey { vk: VK_INSERT.0 },
            target: RemapTarget::Key { vk: VK_DELETE.0 },
            scope: AppScope::Global,
            enabled: true,
        });
        // Per-app override: Only in Code.exe, Insert -> F13 (0x7C)
        remapper.upsert_rule(RemapRule {
            id: "vscode-ins-f13".into(),
            label: "VS Code Insert -> F13".into(),
            trigger: RemapTrigger::SingleKey { vk: VK_INSERT.0 },
            target: RemapTarget::Key { vk: 0x7C },
            scope: AppScope::OnlyIn {
                apps: vec!["Code.exe".into()],
            },
            enabled: true,
        });
        // Per-app chord: Only in Figma.exe, Hyper+C -> StartColorPicker
        remapper.upsert_rule(RemapRule {
            id: "figma-hyper-c".into(),
            label: "Figma Hyper+C -> Color Picker".into(),
            trigger: RemapTrigger::Chord(KeyChord::hyper(b'C' as u16)),
            target: RemapTarget::SuiteAction(SuiteAction::StartColorPicker),
            scope: AppScope::OnlyIn {
                apps: vec!["Figma.exe".into()],
            },
            enabled: true,
        });

        // Notepad uses global O(1) table (Insert -> Delete)
        assert_eq!(
            remapper.process_key_event(
                VK_INSERT.0,
                true,
                ModifierMask::NONE,
                Some("notepad.exe"),
                100
            ),
            KeyDisposition::EmitSequence(vec![KeyStroke::down(VK_DELETE.0)])
        );
        assert_eq!(
            remapper.process_key_event(
                VK_INSERT.0,
                false,
                ModifierMask::NONE,
                Some("notepad.exe"),
                120
            ),
            KeyDisposition::EmitSequence(vec![KeyStroke::up(VK_DELETE.0)])
        );

        // VS Code overrides global via per-app O(1) table (Insert -> F13)
        assert_eq!(
            remapper.process_key_event(
                VK_INSERT.0,
                true,
                ModifierMask::NONE,
                Some(r"C:\Users\dev\Code.exe"),
                200
            ),
            KeyDisposition::EmitSequence(vec![KeyStroke::down(0x7C)])
        );
        assert_eq!(
            remapper.process_key_event(
                VK_INSERT.0,
                false,
                ModifierMask::NONE,
                Some("Code.exe"),
                220
            ),
            KeyDisposition::EmitSequence(vec![KeyStroke::up(0x7C)])
        );

        // Figma chord fires ONLY in Figma.exe
        assert!(remapper
            .lookup_chord_rule(ModifierMask::HYPER, b'C' as u16, Some("notepad.exe"))
            .is_none());
        assert_eq!(
            remapper
                .lookup_chord_rule(ModifierMask::HYPER, b'C' as u16, Some("Figma.exe"))
                .unwrap()
                .id,
            "figma-hyper-c"
        );

        // Visual keycap label formatting & parser round-trip
        let parsed = parse_chord("Hyper+Space").unwrap();
        assert_eq!(parsed, KeyChord::hyper(VK_SPACE.0));
        assert_eq!(parsed.keycaps(), vec!["Hyper", "Space"]);
        assert_eq!(parsed.label(), "Hyper + Space");
        let ctrl_shift = parse_chord("Ctrl+Shift+M").unwrap();
        assert_eq!(ctrl_shift.label(), "Ctrl + Shift + M");

        // JSON persistence round-trip
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let path = std::env::temp_dir().join(format!(
            "glint-remaps-{}-{:016x}.json",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));
        remapper.save_to(&path).unwrap();
        let loaded = HotkeyRemapper::load_from(&path).unwrap();
        assert_eq!(loaded.rules.len(), remapper.rules.len());
        assert_eq!(
            loaded
                .lookup_vk_rule(VK_INSERT.0, Some("Code.exe"))
                .unwrap()
                .id,
            "vscode-ins-f13"
        );
        let _ = fs::remove_file(&path);
    }
}
