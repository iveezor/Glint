#![allow(dead_code)] // Consumed across Wave 2–4 suite integration & command palette dispatch.
//! Glint 1.0 Vaults & Input Engines Domain (`#2`, `#15`, `#19`, `#38`).
//!
//! Submodules:
//! - [`clipboard_vault`]: `#2` Glint Clipboard & Visual Asset Vault (event-driven Win32 listener,
//!   password-manager privacy guard, Color/Code/URL/Image+OCR/Files classifier, pinboards,
//!   instant fuzzy search, plain-text paste, ChaCha20-Poly1305 encrypted persistence).
//! - [`emoji_studio`]: `#15` Instant Emoji, Symbol, Kaomoji & Math Picker (zero-I/O static catalog,
//!   `<1ms` fuzzy search, Fitzpatrick skin-tone builder, MRU favorites, cursor-anchored `340×380`
//!   popover, Win32 `SendInput` UTF-16 surrogate-pair Unicode injection).
//! - [`snippets`]: `#19` Native Text Expansion & Dynamic Snippet Engine (volatile 32-char ring
//!   buffer, Win32 UI Automation `UIA_IsPasswordPropertyId` guard, `{{date}}`/`{{time}}`/
//!   `{{clipboard}}`/`{{cursor}}` & interactive fill-in evaluator, packs, Time Saved telemetry).
//! - [`hotkey_remap`]: `#38` Per-App & Global Hotkey Remapper + Hyper Key Macros (O(1) 256-slot
//!   VK remap tables, chord matcher, `Caps Lock` tap->`Esc` / hold->`Hyper` state machine with
//!   stuck-key failsafe, visual keycaps, JSON persistence).

pub mod clipboard_vault;
pub mod emoji_studio;
pub mod hotkey_remap;
pub mod snippets;

use crate::suite::{
    bus::DirtyFlags, ActionOutcome, FeatureHealth, FeatureId, FeatureRuntime, SuiteAction,
};
use std::collections::BTreeMap;

#[allow(unused_imports)]
pub use clipboard_vault::{
    classify_text, compute_strip_layout, decrypt_vault_blob, detect_code, encrypt_vault_blob,
    evaluate_privacy_policy, parse_color, parse_link, ClipCardSlot, ClipContentKind, ClipFilterTab,
    ClipTabRect, ClipboardItem, ClipboardListener, ClipboardPrivacyFlags, ClipboardStripLayout,
    ClipboardVault, CodeLanguage, CodeMeta, ColorFormat, ColorMeta, FilesMeta, ImageMeta, LinkMeta,
    LiveClipboardCapture, OcrCompletion, OcrStatus, OcrWorker, PrivacyDecision, PrivacyDenyReason,
    RawClipboardPayload, SyntaxToken, SyntaxTokenKind, TextMeta, VaultRetentionPolicy,
    VaultSearchHit, GLINT_VAULT_INPUT_MARK,
};
#[allow(unused_imports)]
pub use emoji_studio::{
    apply_skin_tone, compute_popover_layout, encode_utf16_unicode_inputs, inject_unicode_text,
    CatalogEntry, EmojiPopoverLayout, EmojiPreferences, EmojiStudio, PickerCellSlot,
    PickerSearchHit, PickerTab, PickerTabSlot, SkinTone, UsageRecord, EMOJI_CATALOG,
    KAOMOJI_CATALOG, SYMBOL_CATALOG,
};
#[allow(unused_imports)]
pub use hotkey_remap::{
    build_keystroke_inputs, compute_remapper_layout, dispatch_key_strokes, format_chord_keycaps,
    format_chord_label, format_vk_keycap, is_foreground_elevated, parse_chord, parse_vk_name,
    query_foreground_exe, AppScope, HotkeyRemapper, HyperKeyConfig, HyperKeyPhase, KeyChord,
    KeyDisposition, KeyStroke, ModifierMask, RemapRule, RemapTarget, RemapTrigger,
    RemapperStudioLayout,
};
#[allow(unused_imports)]
pub use snippets::{
    build_repeated_vk_inputs, choose_injection_strategy, compute_fill_in_layout,
    compute_snippet_studio_layout, evaluate_template, execute_snippet_injection,
    extract_fill_in_placeholders, is_focused_element_password_field, EvalContext, EvaluatedSnippet,
    ExpansionOutcome, FillInField, FillInPromptLayout, InjectionStrategy, LocalDateTime,
    PendingFillInPrompt, SnippetEngine, SnippetEntry, SnippetPack, SnippetTelemetry,
    TemplateEvalResult, VolatileRingBuffer,
};

/// Canonical ordered list of the 4 features owned by [`VaultsDomain`].
pub const OWNED_FEATURES: [FeatureId; 4] = [
    FeatureId::F02ClipboardVault,
    FeatureId::F15EmojiPicker,
    FeatureId::F19TextSnippets,
    FeatureId::F38HotkeyRemapper,
];

/// Stateful runtime controller for the Vaults & Input Engines domain (`#2`, `#15`, `#19`, `#38`).
#[derive(Clone, Debug)]
pub struct VaultsDomain {
    pub clipboard: ClipboardVault,
    pub emoji: EmojiStudio,
    pub snippets: SnippetEngine,
    pub hotkeys: HotkeyRemapper,
    /// When `false`, suppresses live Win32 `SendInput`/clipboard calls for deterministic tests.
    pub execute_win32: bool,
}

impl Default for VaultsDomain {
    fn default() -> Self {
        Self::new()
    }
}

impl VaultsDomain {
    pub fn new() -> Self {
        Self {
            clipboard: ClipboardVault::new(),
            emoji: EmojiStudio::new(),
            snippets: SnippetEngine::new(),
            hotkeys: HotkeyRemapper::new(),
            execute_win32: true,
        }
    }

    /// Load the encrypted vault separately on explicit #2 opt-in.
    pub fn load_or_default() -> Self {
        Self {
            clipboard: ClipboardVault::new(),
            emoji: EmojiStudio::load_or_default(),
            snippets: SnippetEngine::load_or_default(),
            hotkeys: HotkeyRemapper::load_or_default(),
            execute_win32: true,
        }
    }

    /// Deterministic non-Win32 controller for isolated unit & integration tests.
    pub fn new_headless() -> Self {
        Self {
            clipboard: ClipboardVault::new(),
            emoji: EmojiStudio::new(),
            snippets: SnippetEngine::new(),
            hotkeys: HotkeyRemapper::new(),
            execute_win32: false,
        }
    }

    /// Advances Hyper Key timeout & stuck-key failsafe checks, returning emitted cleanup strokes.
    pub fn tick(&mut self, now_ms: u64) -> Vec<KeyStroke> {
        let strokes = self.hotkeys.tick(now_ms);
        if self.execute_win32 && !strokes.is_empty() {
            let _ = dispatch_key_strokes(&strokes);
        }
        strokes
    }

    fn set_feature_enabled(&mut self, feature: FeatureId, enabled: bool) -> ActionOutcome {
        match feature {
            FeatureId::F02ClipboardVault => {
                if let Err(error) = self.clipboard.set_capture(enabled, self.execute_win32) {
                    if enabled {
                        return ActionOutcome::rejected(feature, error.to_string());
                    }
                    return ActionOutcome::handled(
                        feature,
                        format!("Capture off. Clipboard changes could not be saved ({error})"),
                        DirtyFlags::CLIPBOARD | DirtyFlags::SUITE_CONFIG,
                    );
                }
                ActionOutcome::handled(
                    feature,
                    format!(
                        "Clipboard Vault {}",
                        if enabled { "enabled" } else { "disabled" }
                    ),
                    DirtyFlags::CLIPBOARD | DirtyFlags::SUITE_CONFIG,
                )
            }
            FeatureId::F15EmojiPicker => {
                self.emoji.enabled = enabled;
                if !enabled {
                    self.emoji.close();
                }
                ActionOutcome::handled(
                    feature,
                    format!(
                        "Emoji Studio {}",
                        if enabled { "enabled" } else { "disabled" }
                    ),
                    DirtyFlags::DOCK | DirtyFlags::SUITE_CONFIG,
                )
            }
            FeatureId::F19TextSnippets => {
                self.snippets.enabled = enabled;
                if !enabled {
                    self.snippets.on_focus_or_click_reset();
                    self.snippets.is_drawer_open = false;
                }
                ActionOutcome::handled(
                    feature,
                    format!(
                        "Text Snippets {}",
                        if enabled { "enabled" } else { "disabled" }
                    ),
                    DirtyFlags::DOCK | DirtyFlags::SUITE_CONFIG,
                )
            }
            FeatureId::F38HotkeyRemapper => {
                self.hotkeys.enabled = enabled;
                if !enabled {
                    let cleanup = self.hotkeys.recover_stuck_keys();
                    if self.execute_win32 && !cleanup.is_empty() {
                        let _ = dispatch_key_strokes(&cleanup);
                    }
                }
                ActionOutcome::handled(
                    feature,
                    format!(
                        "Hotkey Remapper {}",
                        if enabled { "enabled" } else { "disabled" }
                    ),
                    DirtyFlags::DOCK | DirtyFlags::SUITE_CONFIG,
                )
            }
            _ => ActionOutcome::Unhandled,
        }
    }

    fn handle_custom(
        &mut self,
        feature: FeatureId,
        command: &str,
        payload: Option<&str>,
    ) -> ActionOutcome {
        if feature == FeatureId::F02ClipboardVault && !self.clipboard.enabled {
            return ActionOutcome::rejected(feature, "Clipboard Vault is disabled");
        }
        let cmd = command.trim().to_ascii_lowercase();
        let now_ms = clipboard_vault::now_epoch_ms();
        match (feature, cmd.as_str()) {
            (FeatureId::F02ClipboardVault, "close") => {
                self.clipboard.is_open = false;
                ActionOutcome::handled(feature, "closed Clipboard Vault", DirtyFlags::CLIPBOARD)
            }
            (FeatureId::F02ClipboardVault, "search") => {
                self.clipboard.search_query = payload.unwrap_or("").trim().to_owned();
                let count = self
                    .clipboard
                    .search(
                        &self.clipboard.search_query,
                        self.clipboard.active_tab,
                        self.clipboard.active_pinboard.as_deref(),
                    )
                    .len();
                ActionOutcome::handled(
                    feature,
                    format!("clipboard search matched {count} item(s)"),
                    DirtyFlags::CLIPBOARD,
                )
            }
            (FeatureId::F02ClipboardVault, "pin") => {
                let Some(id) = payload.map(str::trim).filter(|s| !s.is_empty()) else {
                    return ActionOutcome::rejected(feature, "missing clipboard item id");
                };
                match self.clipboard.toggle_pin(id) {
                    Some(pinned) => ActionOutcome::handled(
                        feature,
                        format!(
                            "clipboard item `{id}` {}",
                            if pinned { "pinned" } else { "unpinned" }
                        ),
                        DirtyFlags::CLIPBOARD,
                    ),
                    None => ActionOutcome::rejected(feature, format!("unknown item `{id}`")),
                }
            }
            (FeatureId::F02ClipboardVault, "clear") => {
                let include_pinned = payload.is_some_and(|p| p.trim().eq_ignore_ascii_case("all"));
                let removed = self.clipboard.clear(include_pinned);
                ActionOutcome::handled(
                    feature,
                    format!("cleared {removed} clipboard item(s)"),
                    DirtyFlags::CLIPBOARD,
                )
            }
            (FeatureId::F02ClipboardVault, "convert_color") => {
                let Some((id, fmt_raw)) = payload.and_then(|p| p.split_once(':')) else {
                    return ActionOutcome::rejected(
                        feature,
                        "expected `<item_id>:<hex|rgb|hsl|oklch>` payload",
                    );
                };
                let fmt = match fmt_raw.trim().to_ascii_lowercase().as_str() {
                    "hex" => ColorFormat::Hex,
                    "rgb" => ColorFormat::Rgb,
                    "hsl" => ColorFormat::Hsl,
                    "oklch" => ColorFormat::Oklch,
                    other => {
                        return ActionOutcome::rejected(
                            feature,
                            format!("unsupported color format `{other}`"),
                        );
                    }
                };
                match self.clipboard.paste_item(
                    id.trim(),
                    false,
                    Some(fmt),
                    now_ms,
                    self.execute_win32,
                ) {
                    Ok(converted) => ActionOutcome::handled(
                        feature,
                        format!("converted color to {converted}"),
                        DirtyFlags::CLIPBOARD,
                    ),
                    Err(e) => ActionOutcome::rejected(feature, e),
                }
            }
            (FeatureId::F02ClipboardVault, "assign_pinboard") => {
                let Some((id, board)) = payload.and_then(|p| p.split_once(':')) else {
                    return ActionOutcome::rejected(
                        feature,
                        "expected `<item_id>:<pinboard>` payload",
                    );
                };
                let board_opt = (!board.trim().is_empty()).then_some(board.trim());
                if self.clipboard.assign_pinboard(id.trim(), board_opt) {
                    ActionOutcome::handled(
                        feature,
                        format!("updated pinboard for `{}`", id.trim()),
                        DirtyFlags::CLIPBOARD,
                    )
                } else {
                    ActionOutcome::rejected(feature, format!("unknown item `{}`", id.trim()))
                }
            }
            (FeatureId::F15EmojiPicker, "close") => {
                self.emoji.close();
                ActionOutcome::handled(feature, "closed Emoji Studio", DirtyFlags::DOCK)
            }
            (FeatureId::F15EmojiPicker, "search") => {
                self.emoji.search_query = payload.unwrap_or("").trim().to_owned();
                let hits =
                    self.emoji
                        .search(&self.emoji.search_query, Some(self.emoji.active_tab), 48);
                ActionOutcome::handled(
                    feature,
                    format!("emoji search matched {} result(s)", hits.len()),
                    DirtyFlags::DOCK,
                )
            }
            (FeatureId::F15EmojiPicker, "set_skin_tone") => {
                let Some(tone) = payload.and_then(SkinTone::parse) else {
                    return ActionOutcome::rejected(feature, "invalid skin tone");
                };
                self.emoji.set_skin_tone(tone);
                ActionOutcome::handled(
                    feature,
                    format!("emoji skin tone set to {tone:?}"),
                    DirtyFlags::DOCK | DirtyFlags::SUITE_CONFIG,
                )
            }
            (FeatureId::F15EmojiPicker, "toggle_favorite") => {
                let Some(glyph) = payload.map(str::trim).filter(|s| !s.is_empty()) else {
                    return ActionOutcome::rejected(feature, "missing glyph payload");
                };
                let fav = self.emoji.toggle_favorite(glyph);
                ActionOutcome::handled(
                    feature,
                    format!(
                        "`{glyph}` {}",
                        if fav {
                            "added to favorites"
                        } else {
                            "removed from favorites"
                        }
                    ),
                    DirtyFlags::DOCK,
                )
            }
            (FeatureId::F15EmojiPicker, "select_glyph") => {
                let Some(glyph) = payload.map(str::trim).filter(|s| !s.is_empty()) else {
                    return ActionOutcome::rejected(feature, "missing glyph payload");
                };
                let Some(entry) = EmojiStudio::find_by_glyph(glyph) else {
                    return ActionOutcome::rejected(feature, format!("unknown glyph `{glyph}`"));
                };
                match self.emoji.select_entry(entry, now_ms, self.execute_win32) {
                    Ok(inserted) => ActionOutcome::handled(
                        feature,
                        format!("inserted {inserted} ({})", entry.name),
                        DirtyFlags::DOCK,
                    ),
                    Err(e) => ActionOutcome::rejected(feature, e),
                }
            }
            (FeatureId::F19TextSnippets, "close") => {
                self.snippets.is_drawer_open = false;
                self.snippets.pending_fill_in = None;
                ActionOutcome::handled(feature, "closed Snippet Studio", DirtyFlags::DOCK)
            }
            (FeatureId::F19TextSnippets, "focus_reset") => {
                self.snippets.on_focus_or_click_reset();
                ActionOutcome::handled(
                    feature,
                    "cleared volatile snippet ring buffer",
                    DirtyFlags::NONE,
                )
            }
            (FeatureId::F19TextSnippets, "commit_fill_in") => {
                let Some(raw_json) = payload else {
                    return ActionOutcome::rejected(feature, "missing JSON fill-in map payload");
                };
                let Ok(vals) = serde_json::from_str::<BTreeMap<String, String>>(raw_json) else {
                    return ActionOutcome::rejected(feature, "invalid JSON fill-in map");
                };
                let ctx = if self.execute_win32 {
                    EvalContext::live()
                } else {
                    EvalContext::default()
                };
                match self
                    .snippets
                    .commit_fill_in(&vals, &ctx, self.execute_win32)
                {
                    ExpansionOutcome::Expanded {
                        trigger, evaluated, ..
                    } => ActionOutcome::handled(
                        feature,
                        format!(
                            "expanded `{trigger}` ({} chars, backtrack={})",
                            evaluated.chars_expanded, evaluated.caret_backtrack_left_arrows
                        ),
                        DirtyFlags::DOCK,
                    ),
                    ExpansionOutcome::NeedsFillIn { fields, .. } => ActionOutcome::rejected(
                        feature,
                        format!("missing {} fill-in field(s)", fields.len()),
                    ),
                    _ => ActionOutcome::rejected(feature, "no pending snippet fill-in prompt"),
                }
            }
            (FeatureId::F38HotkeyRemapper, "toggle_hyper") => {
                self.hotkeys.hyper.enabled = !self.hotkeys.hyper.enabled;
                if !self.hotkeys.hyper.enabled {
                    let cleanup = self.hotkeys.recover_stuck_keys();
                    if self.execute_win32 && !cleanup.is_empty() {
                        let _ = dispatch_key_strokes(&cleanup);
                    }
                }
                ActionOutcome::handled(
                    feature,
                    format!(
                        "Hyper Key {}",
                        if self.hotkeys.hyper.enabled {
                            "enabled"
                        } else {
                            "disabled"
                        }
                    ),
                    DirtyFlags::DOCK | DirtyFlags::SUITE_CONFIG,
                )
            }
            (FeatureId::F38HotkeyRemapper, "recover_stuck_keys") => {
                let cleanup = self.hotkeys.recover_stuck_keys();
                if self.execute_win32 && !cleanup.is_empty() {
                    let _ = dispatch_key_strokes(&cleanup);
                }
                ActionOutcome::handled(
                    feature,
                    format!("released {} synthetic key(s)", cleanup.len()),
                    DirtyFlags::NONE,
                )
            }
            _ => ActionOutcome::rejected(
                feature,
                format!("unsupported vaults custom command `{command}`"),
            ),
        }
    }
}

impl FeatureRuntime for VaultsDomain {
    fn domain_name(&self) -> &'static str {
        "vaults"
    }

    fn owned_features(&self) -> &'static [FeatureId] {
        &OWNED_FEATURES
    }

    fn handle_action(&mut self, action: &SuiteAction) -> ActionOutcome {
        let now_ms = clipboard_vault::now_epoch_ms();
        match action {
            SuiteAction::OpenClipboardVault { filter } => {
                if !self.clipboard.enabled {
                    return ActionOutcome::rejected(
                        FeatureId::F02ClipboardVault,
                        "Clipboard Vault is disabled",
                    );
                }
                self.clipboard.is_open = true;
                self.clipboard.active_pinboard = None;
                if let Some(raw) = filter {
                    if let Some(tab) = ClipFilterTab::parse(raw) {
                        self.clipboard.active_tab = tab;
                    } else if !raw.trim().is_empty() {
                        self.clipboard.active_tab = ClipFilterTab::Pinned;
                        self.clipboard.active_pinboard = Some(raw.trim().to_owned());
                    }
                }
                ActionOutcome::handled(
                    FeatureId::F02ClipboardVault,
                    format!(
                        "opened Clipboard Vault ({}, {} items)",
                        self.clipboard.active_tab.label(),
                        self.clipboard.items.len()
                    ),
                    DirtyFlags::CLIPBOARD,
                )
            }
            SuiteAction::PasteClipboardItem { id, plain_text } => {
                if !self.clipboard.enabled {
                    return ActionOutcome::rejected(
                        FeatureId::F02ClipboardVault,
                        "Clipboard Vault is disabled",
                    );
                }
                match self
                    .clipboard
                    .paste_item(id, *plain_text, None, now_ms, self.execute_win32)
                {
                    Ok(pasted) => {
                        self.clipboard.is_open = false;
                        ActionOutcome::handled(
                            FeatureId::F02ClipboardVault,
                            format!(
                                "pasted `{id}` ({}, {} chars)",
                                if *plain_text { "plain text" } else { "default" },
                                pasted.chars().count()
                            ),
                            DirtyFlags::CLIPBOARD,
                        )
                    }
                    Err(reason) => ActionOutcome::rejected(FeatureId::F02ClipboardVault, reason),
                }
            }
            SuiteAction::OpenEmojiPicker { tab } => {
                if !self.emoji.enabled {
                    return ActionOutcome::rejected(
                        FeatureId::F15EmojiPicker,
                        "Emoji Studio is disabled",
                    );
                }
                let parsed_tab = tab.as_deref().and_then(PickerTab::parse);
                self.emoji.open(parsed_tab, None);
                ActionOutcome::handled(
                    FeatureId::F15EmojiPicker,
                    format!("opened Emoji Studio ({})", self.emoji.active_tab.label()),
                    DirtyFlags::DOCK,
                )
            }
            SuiteAction::ExpandSnippet { trigger } => {
                if !self.snippets.enabled {
                    return ActionOutcome::rejected(
                        FeatureId::F19TextSnippets,
                        "Text Snippets are disabled",
                    );
                }
                let ctx = if self.execute_win32 {
                    EvalContext::live()
                } else {
                    EvalContext::default()
                };
                match self.snippets.expand_trigger(
                    trigger,
                    &ctx,
                    &BTreeMap::new(),
                    self.execute_win32,
                ) {
                    ExpansionOutcome::Expanded {
                        trigger, evaluated, ..
                    } => ActionOutcome::handled(
                        FeatureId::F19TextSnippets,
                        format!(
                            "expanded `{trigger}` ({} chars, backtrack={})",
                            evaluated.chars_expanded, evaluated.caret_backtrack_left_arrows
                        ),
                        DirtyFlags::DOCK,
                    ),
                    ExpansionOutcome::NeedsFillIn {
                        trigger, fields, ..
                    } => ActionOutcome::handled(
                        FeatureId::F19TextSnippets,
                        format!(
                            "fill-in prompt opened for `{trigger}` ({} field(s))",
                            fields.len()
                        ),
                        DirtyFlags::DOCK,
                    ),
                    ExpansionOutcome::PausedPasswordField => ActionOutcome::rejected(
                        FeatureId::F19TextSnippets,
                        "snippet expansion paused in password field",
                    ),
                    ExpansionOutcome::NoMatch => ActionOutcome::rejected(
                        FeatureId::F19TextSnippets,
                        format!("unknown snippet trigger `{trigger}`"),
                    ),
                }
            }
            SuiteAction::OpenFeature { feature } if OWNED_FEATURES.contains(feature) => {
                match *feature {
                    FeatureId::F02ClipboardVault => {
                        self.handle_action(&SuiteAction::OpenClipboardVault { filter: None })
                    }
                    FeatureId::F15EmojiPicker => {
                        self.emoji.open(None, None);
                        ActionOutcome::handled(
                            *feature,
                            format!("opened Emoji Studio ({})", self.emoji.active_tab.label()),
                            DirtyFlags::DOCK,
                        )
                    }
                    FeatureId::F19TextSnippets => {
                        self.snippets.is_drawer_open = true;
                        ActionOutcome::handled(
                            *feature,
                            format!(
                                "opened Snippet Studio ({} snippets, {})",
                                self.snippets.snippets.len(),
                                self.snippets.telemetry.format_monthly_saved()
                            ),
                            DirtyFlags::DOCK,
                        )
                    }
                    FeatureId::F38HotkeyRemapper => ActionOutcome::handled(
                        *feature,
                        format!(
                            "Hotkey Remapper ready ({} rules, hyper={})",
                            self.hotkeys.rules.len(),
                            self.hotkeys.hyper.enabled
                        ),
                        DirtyFlags::DOCK,
                    ),
                    _ => ActionOutcome::Unhandled,
                }
            }
            SuiteAction::ToggleFeature { feature } if OWNED_FEATURES.contains(feature) => {
                let current = match *feature {
                    FeatureId::F02ClipboardVault => self.clipboard.enabled,
                    FeatureId::F15EmojiPicker => self.emoji.enabled,
                    FeatureId::F19TextSnippets => self.snippets.enabled,
                    FeatureId::F38HotkeyRemapper => self.hotkeys.enabled,
                    _ => return ActionOutcome::Unhandled,
                };
                self.set_feature_enabled(*feature, !current)
            }
            SuiteAction::SetFeatureEnabled { feature, enabled }
                if OWNED_FEATURES.contains(feature) =>
            {
                self.set_feature_enabled(*feature, *enabled)
            }
            SuiteAction::Custom {
                feature,
                command,
                payload,
            } if OWNED_FEATURES.contains(feature) => {
                self.handle_custom(*feature, command, payload.as_deref())
            }
            _ => ActionOutcome::Unhandled,
        }
    }

    fn health_report(&self) -> Vec<FeatureHealth> {
        let f02 = if let Some(error) = self.clipboard.persistence_error() {
            FeatureHealth::degraded(FeatureId::F02ClipboardVault, error)
        } else if !self.clipboard.enabled {
            FeatureHealth::disabled(FeatureId::F02ClipboardVault, "Clipboard Vault disabled")
        } else if self.clipboard.is_open {
            FeatureHealth::active(
                FeatureId::F02ClipboardVault,
                format!(
                    "open ({}, {} items, {} privacy blocks)",
                    self.clipboard.active_tab.label(),
                    self.clipboard.items.len(),
                    self.clipboard.rejected_privacy_count
                ),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F02ClipboardVault,
                format!(
                    "ready ({} items, {} pinboards, ChaCha20 encrypted)",
                    self.clipboard.items.len(),
                    self.clipboard.pinboards.len()
                ),
            )
        };

        let (em_cnt, sym_cnt, kao_cnt) = EmojiStudio::catalog_counts();
        let f15 = if !self.emoji.enabled {
            FeatureHealth::disabled(FeatureId::F15EmojiPicker, "Emoji Studio disabled")
        } else if self.emoji.is_open {
            FeatureHealth::active(
                FeatureId::F15EmojiPicker,
                format!("popover open ({})", self.emoji.active_tab.label()),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F15EmojiPicker,
                format!("ready ({em_cnt} emoji, {sym_cnt} symbols, {kao_cnt} kaomoji)"),
            )
        };

        let f19 = if !self.snippets.enabled {
            FeatureHealth::disabled(FeatureId::F19TextSnippets, "Text Snippets disabled")
        } else if self.snippets.password_paused {
            FeatureHealth::yielded(
                FeatureId::F19TextSnippets,
                "paused inside password field (UIA_IsPasswordPropertyId)",
            )
        } else if self.snippets.is_drawer_open || self.snippets.pending_fill_in.is_some() {
            FeatureHealth::active(
                FeatureId::F19TextSnippets,
                format!(
                    "active ({} snippets, {})",
                    self.snippets.snippets.len(),
                    self.snippets.telemetry.format_monthly_saved()
                ),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F19TextSnippets,
                format!(
                    "ready ({} snippets, {})",
                    self.snippets.snippets.len(),
                    self.snippets.telemetry.format_monthly_saved()
                ),
            )
        };

        let f38 = if !self.hotkeys.enabled {
            FeatureHealth::disabled(FeatureId::F38HotkeyRemapper, "Hotkey Remapper disabled")
        } else if self.hotkeys.hyper_phase() != HyperKeyPhase::Idle {
            FeatureHealth::active(
                FeatureId::F38HotkeyRemapper,
                format!(
                    "Hyper Key {:?} ({} rules)",
                    self.hotkeys.hyper_phase(),
                    self.hotkeys.rules.len()
                ),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F38HotkeyRemapper,
                format!(
                    "ready ({} rules, Hyper={})",
                    self.hotkeys.rules.len(),
                    if self.hotkeys.hyper.enabled {
                        "Caps->Esc/Hyper"
                    } else {
                        "off"
                    }
                ),
            )
        };

        vec![f02, f15, f19, f38]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        suite::DomainStatus,
        theme_studio::{MaterialFamily, ResponsiveMetrics},
    };

    #[test]
    fn vaults_domain_wires_all_four_features_and_handles_suite_actions() {
        let mut domain = VaultsDomain::new_headless();
        assert_eq!(domain.domain_name(), "vaults");
        assert_eq!(domain.owned_features(), &OWNED_FEATURES);

        let health = domain.health_report();
        assert_eq!(health.len(), 4);
        assert_eq!(health[0].feature, FeatureId::F02ClipboardVault);
        assert_eq!(health[1].feature, FeatureId::F15EmojiPicker);
        assert_eq!(health[2].feature, FeatureId::F19TextSnippets);
        assert_eq!(health[3].feature, FeatureId::F38HotkeyRemapper);
        assert_eq!(health[0].status, DomainStatus::Disabled);
        assert!(health[1..].iter().all(|h| h.status == DomainStatus::Ready));
        assert!(!domain
            .handle_action(&SuiteAction::OpenClipboardVault { filter: None })
            .is_handled());
        assert!(domain
            .handle_action(&SuiteAction::SetFeatureEnabled {
                feature: FeatureId::F02ClipboardVault,
                enabled: true,
            })
            .is_handled());

        // Unrelated action returns Unhandled
        assert_eq!(
            domain.handle_action(&SuiteAction::ToggleMicMute),
            ActionOutcome::Unhandled
        );

        // Ingest an item then open & paste plain text via SuiteAction
        let id = domain
            .clipboard
            .ingest(
                RawClipboardPayload::Text {
                    text: "Hello\r\n\u{200B}World".into(),
                    has_rich_formatting: true,
                },
                &ClipboardPrivacyFlags::default(),
                Some("chrome.exe".into()),
                1000,
            )
            .unwrap()
            .unwrap();
        assert!(domain
            .handle_action(&SuiteAction::OpenClipboardVault {
                filter: Some("all".into()),
            })
            .is_handled());
        assert!(domain.clipboard.is_open);

        assert!(domain
            .handle_action(&SuiteAction::PasteClipboardItem {
                id,
                plain_text: true,
            })
            .is_handled());
        assert!(!domain.clipboard.is_open);

        // Open Emoji Picker directly onto Symbols tab
        assert!(domain
            .handle_action(&SuiteAction::OpenEmojiPicker {
                tab: Some("symbols".into()),
            })
            .is_handled());
        assert!(domain.emoji.is_open);
        assert_eq!(domain.emoji.active_tab, PickerTab::Symbols);

        // Expand Snippet via SuiteAction
        assert!(domain
            .handle_action(&SuiteAction::ExpandSnippet {
                trigger: ";date".into(),
            })
            .is_handled());
        assert_eq!(domain.snippets.telemetry.total_expansions, 1);

        // Toggle Hyper Key & disable/re-enable feature
        assert!(domain
            .handle_action(&SuiteAction::Custom {
                feature: FeatureId::F38HotkeyRemapper,
                command: "toggle_hyper".into(),
                payload: None,
            })
            .is_handled());
        assert!(!domain.hotkeys.hyper.enabled);

        assert!(domain
            .handle_action(&SuiteAction::SetFeatureEnabled {
                feature: FeatureId::F38HotkeyRemapper,
                enabled: false,
            })
            .is_handled());
        assert_eq!(domain.health_report()[3].status, DomainStatus::Disabled);
    }

    #[test]
    fn all_nine_viewport_profiles_guarantee_zero_overlap_for_every_vault_surface() {
        let profiles = [
            ("1280x720@100%", 1280u32, 720u32, 96u32),
            ("1366x768@100%", 1366, 768, 96),
            ("1920x1080@100%", 1920, 1080, 96),
            ("1920x1080@125%", 1920, 1080, 120),
            ("2560x1440@150%", 2560, 1440, 144),
            ("3440x1440 Ultrawide", 3440, 1440, 96),
            ("3840x2160@200%", 3840, 2160, 192),
            ("1080x1920 Portrait", 1080, 1920, 96),
            ("1080x1920 Portrait@150%", 1080, 1920, 144),
        ];

        let mut extreme_tokens = MaterialFamily::LiquidGlass.default_tokens();
        extreme_tokens.optics.dock_scale = 1.35;
        extreme_tokens.optics.dock_spacing = 18.0;

        for (label, w, h, dpi) in profiles {
            for scaled in [false, true] {
                let mut m = ResponsiveMetrics::for_viewport(w, h, dpi);
                if scaled {
                    m = m.with_tokens(&extreme_tokens);
                }

                // 1. Feature #2 Clipboard Horizontal Strip
                let clip_layout = compute_strip_layout(&m, 12, 0.0);
                assert!(
                    m.is_non_overlapping(clip_layout.strip_rect),
                    "{label} (scaled={scaled}) clipboard strip overlapped or clipped: {:?}",
                    clip_layout.strip_rect
                );
                assert!(
                    !clip_layout.tab_rects.is_empty(),
                    "{label} missing filter tabs"
                );
                assert!(
                    clip_layout.cards_viewport.h >= 64.0,
                    "{label} clipboard cards viewport collapsed"
                );
                assert!(
                    clip_layout.card_slots.iter().any(|c| c.visible),
                    "{label} no visible clipboard card slots"
                );

                // 2. Feature #15 Emoji Studio Cursor-Anchored Popover at 5 extreme cursor anchors
                let cursor_points = [
                    (0.0, 0.0),
                    (m.viewport_w, 0.0),
                    (0.0, m.viewport_h),
                    (m.viewport_w, m.viewport_h),
                    (m.viewport_w * 0.5, m.viewport_h * 0.5),
                ];
                for (cx, cy) in cursor_points {
                    for tab in PickerTab::ALL {
                        let pop = compute_popover_layout(&m, (cx, cy), tab, 64);
                        assert!(
                            m.is_non_overlapping(pop.popover_rect),
                            "{label} (scaled={scaled}) emoji popover clipped/overlapped at ({cx},{cy}): {:?}",
                            pop.popover_rect
                        );
                        assert!(
                            !pop.cell_slots.is_empty(),
                            "{label} emoji grid empty for {tab:?}"
                        );
                    }
                }

                // 3. Feature #19 Snippet Studio & Fill-In Micro-Prompt
                let snip_studio = compute_snippet_studio_layout(&m);
                assert!(
                    m.is_non_overlapping(snip_studio),
                    "{label} (scaled={scaled}) snippet studio overlapped"
                );
                for (cx, cy) in [
                    (m.viewport_w * 0.5, 4.0),
                    (m.viewport_w * 0.5, m.viewport_h * 0.5),
                    (m.viewport_w * 0.5, m.viewport_h),
                ] {
                    let fill = compute_fill_in_layout(&m, (cx, cy), 3);
                    assert!(
                        m.is_non_overlapping(fill.prompt_rect),
                        "{label} (scaled={scaled}) fill-in prompt overlapped at ({cx},{cy}): {:?}",
                        fill.prompt_rect
                    );
                    assert_eq!(fill.field_rects.len(), 3);
                }

                // 4. Feature #38 Hotkey Remapper Studio
                let remap_layout = compute_remapper_layout(&m, 10);
                assert!(
                    m.is_non_overlapping(remap_layout.panel_rect),
                    "{label} (scaled={scaled}) remapper studio overlapped"
                );
                assert!(!remap_layout.rule_row_rects.is_empty());
            }
        }
    }
}
