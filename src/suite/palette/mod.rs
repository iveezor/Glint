//! Glint 1.0 Command Palette, Instant NTFS Search, Dev Hub, AI Ask, QR & Translator Domain.
//!
//! Owns 5 full production native Rust + Win32/WinRT features:
//! - `#1`  `F01CommandPalette` (`mft_index.rs`, `evaluators.rs`, `command_palette.rs`) —
//!   `<0.4ms` trigram/prefix NTFS MFT + USN Journal / parallel directory indexer + live
//!   `ReadDirectoryChangesW` watcher, zero-latency math/unit/color/base/timezone/ECB currency
//!   evaluators, 50-feature command catalog, `Tab` inline Action Sheet, and responsive `720px`
//!   Nightfall glass layout.
//! - `#35` `F35DevCommandHub` (`dev_hub.rs`) — Live `GetExtendedTcpTable` localhost TCP port
//!   inspector, Docker Engine `\\.\pipe\docker_engine` HTTP client, WSL2 registry probe,
//!   Git worktree inspector, and zero-latency UUID/JWT/Base64/Epoch/SHA-256 dev utils.
//! - `#36` `F36AiQuickAsk` (`ai_ask.rs`) — Strictly opt-in (`enabled: false` default) BYOK
//!   AI Quick Ask storing secrets in Windows Credential Manager (`CredWriteW`/`CredReadW`)
//!   with native WinHTTP SSE streaming for Ollama, OpenAI, Anthropic, and Gemini.
//! - `#41` `F41QrTool` (`qr_tool.rs`) — Crisp Direct2D rounded-module QR generator (`qrcodegen`),
//!   PNG export, pure-Rust ISO/IEC 18004 QR finder+Reed-Solomon luma decoder, GDI screen region
//!   scan helper, and URL/Wi-Fi/TOTP payload parsers.
//! - `#44` `F44TranslatorDictionary` (`translator.rs`) — `<5ms` built-in offline English
//!   dictionary (`define`), 30+ language translation provider client (`tr`) with offline
//!   phrasebook fallback, and native WinRT `SpeechSynthesizer` pronunciation hook.

pub mod ai_ask;
pub mod command_palette;
pub mod dev_hub;
pub mod evaluators;
pub mod mft_index;
pub mod qr_tool;
pub mod translator;

use crate::{
    suite::{
        bus::DirtyFlags, ActionOutcome, FeatureHealth, FeatureId, FeatureRuntime, SuiteAction,
    },
    theme_studio::{ResponsiveMetrics, ThemeTokens},
};
use ai_ask::{AiAskController, AiProvider, AiQuickAction, WinCredSecretStore};
use command_palette::CommandPaletteEngine;
use dev_hub::{eval_dev_util, kill_listening_port, toggle_docker_container, DevHubController};
use qr_tool::{scan_screen_region_qr, QrToolController};
use translator::{speak_pronunciation_async, TranslatorController};

/// Canonical ordered list of the 5 Glint 1.0 features owned by `PaletteDomain`.
pub const OWNED_FEATURES: [FeatureId; 5] = [
    FeatureId::F01CommandPalette,
    FeatureId::F35DevCommandHub,
    FeatureId::F36AiQuickAsk,
    FeatureId::F41QrTool,
    FeatureId::F44TranslatorDictionary,
];

/// Unified Wave 2 Command Palette, Search, Dev Hub, AI Ask, QR & Translator runtime domain.
pub struct PaletteDomain {
    pub palette: CommandPaletteEngine,
    pub dev_hub: DevHubController,
    pub ai_ask: AiAskController,
    pub qr_tool: QrToolController,
    pub translator: TranslatorController,
    apply_system_side_effects: bool,
}

impl Default for PaletteDomain {
    fn default() -> Self {
        Self::new()
    }
}

impl PaletteDomain {
    /// Creates a production `PaletteDomain` with zero startup threads and `F36AiQuickAsk` disabled by default.
    pub fn new() -> Self {
        Self::build(true)
    }

    /// Creates a side-effect-free `PaletteDomain` suitable for unit tests that must not kill
    /// host processes or spawn external UI side effects.
    pub fn new_simulated() -> Self {
        Self::build(false)
    }

    fn build(apply_system_side_effects: bool) -> Self {
        Self {
            palette: CommandPaletteEngine::new(),
            dev_hub: DevHubController::new(),
            ai_ask: AiAskController::new(),
            qr_tool: QrToolController::new(),
            translator: TranslatorController::new(),
            apply_system_side_effects,
        }
    }

    pub fn owns(feature: FeatureId) -> bool {
        OWNED_FEATURES.contains(&feature)
    }

    pub fn is_feature_enabled(&self, feature: FeatureId) -> bool {
        if feature == FeatureId::F36AiQuickAsk {
            return self.ai_ask.is_enabled();
        }
        self.palette.enabled(feature)
    }

    pub fn set_feature_enabled(&mut self, feature: FeatureId, enabled: bool) {
        if !Self::owns(feature) {
            return;
        }
        self.palette.set_enabled(feature, enabled);
        match feature {
            FeatureId::F01CommandPalette if !enabled => self.palette.close(),
            FeatureId::F35DevCommandHub if !enabled => self.dev_hub.open = false,
            FeatureId::F36AiQuickAsk => self.ai_ask.set_enabled(enabled),
            FeatureId::F41QrTool if !enabled => self.qr_tool.open = false,
            FeatureId::F44TranslatorDictionary if !enabled => self.translator.open = false,
            _ => {}
        }
    }

    /// Computes all 5 Nightfall overlay layouts for a viewport so Wave 4 can paint cleanly.
    pub fn compute_layouts(
        &self,
        metrics: &ResponsiveMetrics,
        tokens: &ThemeTokens,
    ) -> PaletteDomainLayouts {
        PaletteDomainLayouts {
            palette: command_palette::PaletteLayout::compute(
                metrics,
                tokens,
                self.palette.query.trim().len() >= 2,
                self.palette.action_sheet_open,
            ),
            dev_hub: dev_hub::DevHubLayout::compute(metrics),
            ai_popover: ai_ask::AiPopoverLayout::compute(metrics),
            qr_card: qr_tool::QrCardLayout::compute(metrics),
            translator_popover: translator::TranslatorPopoverLayout::compute(metrics),
        }
    }

    fn handle_custom(
        &mut self,
        feature: FeatureId,
        command: &str,
        payload: Option<&str>,
    ) -> ActionOutcome {
        let cmd = command.trim().to_ascii_lowercase();
        match feature {
            FeatureId::F01CommandPalette => match cmd.as_str() {
                "set_query" => {
                    let snap = self.palette.set_query(payload.unwrap_or(""));
                    let msg = if let Some(ans) = &snap.answer_card {
                        format!("Answer: {} ({} results)", ans.primary, snap.results.len())
                    } else {
                        format!("{} result(s)", snap.results.len())
                    };
                    ActionOutcome::handled(feature, msg, DirtyFlags::COMMAND_PALETTE)
                }
                "toggle_action_sheet" => {
                    let open = self.palette.toggle_action_sheet();
                    ActionOutcome::handled(
                        feature,
                        if open {
                            "Opened inline Action Sheet"
                        } else {
                            "Closed inline Action Sheet"
                        },
                        DirtyFlags::COMMAND_PALETTE,
                    )
                }
                "close" => {
                    self.palette.close();
                    ActionOutcome::handled(
                        feature,
                        "Closed Command Palette",
                        DirtyFlags::COMMAND_PALETTE,
                    )
                }
                _ => ActionOutcome::rejected(
                    feature,
                    format!("unknown Command Palette command `{cmd}`"),
                ),
            },
            FeatureId::F35DevCommandHub => match cmd.as_str() {
                "refresh_ports" => {
                    let count = self.dev_hub.refresh_ports().len();
                    ActionOutcome::handled(
                        feature,
                        format!("Enumerated {count} listening TCP port(s)"),
                        DirtyFlags::COMMAND_PALETTE,
                    )
                }
                "refresh_docker" => match self.dev_hub.refresh_docker() {
                    Ok(list) => ActionOutcome::handled(
                        feature,
                        format!("Listed {} Docker container(s)", list.len()),
                        DirtyFlags::COMMAND_PALETTE,
                    ),
                    Err(e) => ActionOutcome::rejected(feature, e),
                },
                "refresh_wsl" => {
                    let count = self.dev_hub.refresh_wsl().len();
                    ActionOutcome::handled(
                        feature,
                        format!("Discovered {count} WSL distro(s)"),
                        DirtyFlags::COMMAND_PALETTE,
                    )
                }
                "eval_util" => {
                    let q = payload.unwrap_or("");
                    match eval_dev_util(q) {
                        Some(ans) => ActionOutcome::handled(
                            feature,
                            ans.primary,
                            DirtyFlags::COMMAND_PALETTE,
                        ),
                        None => ActionOutcome::rejected(
                            feature,
                            format!("unrecognized dev utility query `{q}`"),
                        ),
                    }
                }
                _ => ActionOutcome::rejected(feature, format!("unknown Dev Hub command `{cmd}`")),
            },
            FeatureId::F36AiQuickAsk => match cmd.as_str() {
                "select_provider" => {
                    let Some(raw) = payload else {
                        return ActionOutcome::rejected(feature, "missing provider id");
                    };
                    let Some(provider) = AiProvider::from_id(raw) else {
                        return ActionOutcome::rejected(
                            feature,
                            format!("unknown AI provider `{raw}`"),
                        );
                    };
                    self.ai_ask.select_provider(provider, None, None);
                    ActionOutcome::handled(
                        feature,
                        format!("Selected AI provider {}", provider.display_name()),
                        DirtyFlags::COMMAND_PALETTE,
                    )
                }
                "dismiss" => {
                    self.ai_ask.popover_open = false;
                    ActionOutcome::handled(
                        feature,
                        "Dismissed AI Quick Ask popover",
                        DirtyFlags::COMMAND_PALETTE,
                    )
                }
                _ => ActionOutcome::rejected(feature, format!("unknown AI Ask command `{cmd}`")),
            },
            FeatureId::F41QrTool => match cmd.as_str() {
                "dismiss" => {
                    self.qr_tool.open = false;
                    ActionOutcome::handled(
                        feature,
                        "Dismissed QR card",
                        DirtyFlags::COMMAND_PALETTE,
                    )
                }
                _ => ActionOutcome::rejected(feature, format!("unknown QR command `{cmd}`")),
            },
            FeatureId::F44TranslatorDictionary => match cmd.as_str() {
                "speak" => {
                    let text = payload.unwrap_or("").trim();
                    if text.is_empty() {
                        return ActionOutcome::rejected(feature, "missing text to speak");
                    }
                    if self.apply_system_side_effects {
                        speak_pronunciation_async(text.to_owned(), Some("en-US".into()));
                    }
                    ActionOutcome::handled(
                        feature,
                        format!("Pronouncing `{text}` via WinRT SpeechSynthesizer"),
                        DirtyFlags::NONE,
                    )
                }
                "dismiss" => {
                    self.translator.open = false;
                    ActionOutcome::handled(
                        feature,
                        "Dismissed Translator popover",
                        DirtyFlags::COMMAND_PALETTE,
                    )
                }
                _ => {
                    ActionOutcome::rejected(feature, format!("unknown Translator command `{cmd}`"))
                }
            },
            _ => ActionOutcome::Unhandled,
        }
    }
}

/// Bundled layout rects for every Nightfall surface owned by `PaletteDomain`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaletteDomainLayouts {
    pub palette: command_palette::PaletteLayout,
    pub dev_hub: dev_hub::DevHubLayout,
    pub ai_popover: ai_ask::AiPopoverLayout,
    pub qr_card: qr_tool::QrCardLayout,
    pub translator_popover: translator::TranslatorPopoverLayout,
}

impl FeatureRuntime for PaletteDomain {
    fn domain_name(&self) -> &'static str {
        "palette"
    }

    fn owned_features(&self) -> &'static [FeatureId] {
        &OWNED_FEATURES
    }

    fn handle_action(&mut self, action: &SuiteAction) -> ActionOutcome {
        match action {
            SuiteAction::OpenFeature { feature } if Self::owns(*feature) => {
                if !self.is_feature_enabled(*feature) {
                    return ActionOutcome::rejected(
                        *feature,
                        format!("{} is currently disabled", feature.title()),
                    );
                }
                match feature {
                    FeatureId::F01CommandPalette => {
                        self.palette.open_with_query(None);
                    }
                    FeatureId::F35DevCommandHub => {
                        self.dev_hub.open = true;
                        let _ = self.dev_hub.refresh_ports();
                    }
                    FeatureId::F36AiQuickAsk => {
                        self.ai_ask.popover_open = true;
                    }
                    FeatureId::F41QrTool => {
                        self.qr_tool.open = true;
                    }
                    FeatureId::F44TranslatorDictionary => {
                        self.translator.open = true;
                    }
                    _ => return ActionOutcome::Unhandled,
                }
                ActionOutcome::handled(
                    *feature,
                    format!("Opened {}", feature.title()),
                    DirtyFlags::COMMAND_PALETTE,
                )
            }
            SuiteAction::ToggleFeature { feature } if Self::owns(*feature) => {
                let next = !self.is_feature_enabled(*feature);
                self.set_feature_enabled(*feature, next);
                ActionOutcome::handled(
                    *feature,
                    format!(
                        "{} {}",
                        feature.title(),
                        if next { "enabled" } else { "disabled" }
                    ),
                    DirtyFlags::COMMAND_PALETTE | DirtyFlags::SUITE_CONFIG,
                )
            }
            SuiteAction::SetFeatureEnabled { feature, enabled } if Self::owns(*feature) => {
                self.set_feature_enabled(*feature, *enabled);
                ActionOutcome::handled(
                    *feature,
                    format!(
                        "{} {}",
                        feature.title(),
                        if *enabled { "enabled" } else { "disabled" }
                    ),
                    DirtyFlags::COMMAND_PALETTE | DirtyFlags::SUITE_CONFIG,
                )
            }
            SuiteAction::OpenCommandPalette { initial_query } => {
                if !self.is_feature_enabled(FeatureId::F01CommandPalette) {
                    return ActionOutcome::rejected(
                        FeatureId::F01CommandPalette,
                        "Command Palette is disabled",
                    );
                }
                let snap = self.palette.open_with_query(initial_query.clone());
                let msg = if let Some(ans) = &snap.answer_card {
                    format!("Palette open · Live answer: {}", ans.primary)
                } else {
                    format!("Palette open · {} result(s)", snap.results.len())
                };
                ActionOutcome::handled(
                    FeatureId::F01CommandPalette,
                    msg,
                    DirtyFlags::COMMAND_PALETTE,
                )
            }
            SuiteAction::KillListeningPort { port } => {
                if !self.is_feature_enabled(FeatureId::F35DevCommandHub) {
                    return ActionOutcome::rejected(
                        FeatureId::F35DevCommandHub,
                        "Developer Command Hub is disabled",
                    );
                }
                if !self.apply_system_side_effects {
                    return ActionOutcome::handled(
                        FeatureId::F35DevCommandHub,
                        format!("Simulated kill on localhost:{port}"),
                        DirtyFlags::COMMAND_PALETTE,
                    );
                }
                match kill_listening_port(*port) {
                    Ok(info) => ActionOutcome::handled(
                        FeatureId::F35DevCommandHub,
                        format!(
                            "Terminated {} (PID {}) on :{}",
                            info.process_name, info.pid, info.port
                        ),
                        DirtyFlags::COMMAND_PALETTE,
                    ),
                    Err(e) => ActionOutcome::rejected(FeatureId::F35DevCommandHub, e),
                }
            }
            SuiteAction::ToggleContainer { id, start } => {
                if !self.is_feature_enabled(FeatureId::F35DevCommandHub) {
                    return ActionOutcome::rejected(
                        FeatureId::F35DevCommandHub,
                        "Developer Command Hub is disabled",
                    );
                }
                if !self.apply_system_side_effects {
                    return ActionOutcome::handled(
                        FeatureId::F35DevCommandHub,
                        format!(
                            "Simulated Docker {} for `{id}`",
                            if *start { "start" } else { "stop" }
                        ),
                        DirtyFlags::COMMAND_PALETTE,
                    );
                }
                match toggle_docker_container(id, *start) {
                    Ok(msg) => ActionOutcome::handled(
                        FeatureId::F35DevCommandHub,
                        msg,
                        DirtyFlags::COMMAND_PALETTE,
                    ),
                    Err(e) => ActionOutcome::rejected(FeatureId::F35DevCommandHub, e),
                }
            }
            SuiteAction::AiQuickAsk { prompt, selection } => {
                if !self.ai_ask.is_enabled() {
                    return ActionOutcome::rejected(
                        FeatureId::F36AiQuickAsk,
                        "AI Quick Ask (#36) is strictly opt-in; enable it first",
                    );
                }
                let action_kind = if prompt.trim().eq_ignore_ascii_case("fix grammar") {
                    AiQuickAction::FixGrammar
                } else if prompt.trim().eq_ignore_ascii_case("make concise") {
                    AiQuickAction::MakeConcise
                } else if prompt.trim().eq_ignore_ascii_case("explain error") {
                    AiQuickAction::ExplainError
                } else {
                    AiQuickAction::AskFreeform
                };
                match self.ai_ask.prepare_ask(
                    &WinCredSecretStore,
                    action_kind,
                    prompt,
                    selection.as_deref(),
                ) {
                    Ok(spec) => ActionOutcome::handled(
                        FeatureId::F36AiQuickAsk,
                        format!(
                            "Prepared {} request ({}) to {}",
                            spec.provider.display_name(),
                            self.ai_ask.config.model,
                            spec.url.host
                        ),
                        DirtyFlags::COMMAND_PALETTE,
                    ),
                    Err(e) => ActionOutcome::rejected(FeatureId::F36AiQuickAsk, e),
                }
            }
            SuiteAction::GenerateQr { payload } => {
                if !self.is_feature_enabled(FeatureId::F41QrTool) {
                    return ActionOutcome::rejected(FeatureId::F41QrTool, "QR Tool is disabled");
                }
                match self.qr_tool.generate(payload) {
                    Ok(mat) => ActionOutcome::handled(
                        FeatureId::F41QrTool,
                        format!("Generated V{} QR ({}×{})", mat.version, mat.size, mat.size),
                        DirtyFlags::COMMAND_PALETTE,
                    ),
                    Err(e) => ActionOutcome::rejected(FeatureId::F41QrTool, e),
                }
            }
            SuiteAction::ScanScreenQr => {
                if !self.is_feature_enabled(FeatureId::F41QrTool) {
                    return ActionOutcome::rejected(FeatureId::F41QrTool, "QR Tool is disabled");
                }
                if !self.apply_system_side_effects {
                    return ActionOutcome::handled(
                        FeatureId::F41QrTool,
                        "Simulated screen QR scan ready",
                        DirtyFlags::COMMAND_PALETTE,
                    );
                }
                match scan_screen_region_qr(None) {
                    Ok(decoded) => {
                        let summary = format!("Decoded QR: {}", decoded.payload);
                        self.qr_tool.open = true;
                        self.qr_tool.last_decoded = Some(decoded);
                        self.qr_tool.last_status = summary.clone();
                        ActionOutcome::handled(
                            FeatureId::F41QrTool,
                            summary,
                            DirtyFlags::COMMAND_PALETTE,
                        )
                    }
                    Err(e) => ActionOutcome::rejected(FeatureId::F41QrTool, e),
                }
            }
            SuiteAction::LookupOrTranslate { text, target_lang } => {
                if !self.is_feature_enabled(FeatureId::F44TranslatorDictionary) {
                    return ActionOutcome::rejected(
                        FeatureId::F44TranslatorDictionary,
                        "Translator & Dictionary is disabled",
                    );
                }
                match self
                    .translator
                    .lookup_or_translate(text, target_lang.as_deref())
                {
                    Ok(msg) => ActionOutcome::handled(
                        FeatureId::F44TranslatorDictionary,
                        msg,
                        DirtyFlags::COMMAND_PALETTE,
                    ),
                    Err(e) => ActionOutcome::rejected(FeatureId::F44TranslatorDictionary, e),
                }
            }
            SuiteAction::Custom {
                feature,
                command,
                payload,
            } if Self::owns(*feature) => self.handle_custom(*feature, command, payload.as_deref()),
            _ => ActionOutcome::Unhandled,
        }
    }

    fn health_report(&self) -> Vec<FeatureHealth> {
        OWNED_FEATURES
            .into_iter()
            .map(|feature| match feature {
                FeatureId::F01CommandPalette => {
                    if !self.is_feature_enabled(feature) {
                        FeatureHealth::disabled(feature, "Command Palette disabled")
                    } else if self.palette.open {
                        FeatureHealth::active(
                            feature,
                            format!(
                                "Open · {} indexed path(s), {} command(s)",
                                self.palette.file_index.len(),
                                self.palette.commands.len()
                            ),
                        )
                    } else {
                        FeatureHealth::ready(
                            feature,
                            format!(
                                "Ready · {} indexed path(s), {} command(s)",
                                self.palette.file_index.len(),
                                self.palette.commands.len()
                            ),
                        )
                    }
                }
                FeatureId::F35DevCommandHub => {
                    if !self.is_feature_enabled(feature) {
                        FeatureHealth::disabled(feature, "Dev Command Hub disabled")
                    } else if self.dev_hub.open {
                        FeatureHealth::active(
                            feature,
                            format!("Active · {} port(s) tracked", self.dev_hub.ports.len()),
                        )
                    } else {
                        FeatureHealth::ready(feature, "Ready · GetExtendedTcpTable + Docker pipe")
                    }
                }
                FeatureId::F36AiQuickAsk => {
                    if !self.ai_ask.is_enabled() {
                        FeatureHealth::disabled(feature, "Opt-in BYOK AI disabled (0% overhead)")
                    } else if self.ai_ask.popover_open {
                        FeatureHealth::active(
                            feature,
                            format!(
                                "Active · {} ({})",
                                self.ai_ask.config.provider.display_name(),
                                self.ai_ask.config.model
                            ),
                        )
                    } else {
                        FeatureHealth::ready(
                            feature,
                            format!(
                                "Ready · {} ({})",
                                self.ai_ask.config.provider.display_name(),
                                self.ai_ask.config.model
                            ),
                        )
                    }
                }
                FeatureId::F41QrTool => {
                    if !self.is_feature_enabled(feature) {
                        FeatureHealth::disabled(feature, "QR Tool disabled")
                    } else if self.qr_tool.open {
                        FeatureHealth::active(feature, self.qr_tool.last_status.clone())
                    } else {
                        FeatureHealth::ready(
                            feature,
                            "Ready · D2D QR generator + pure-Rust decoder",
                        )
                    }
                }
                FeatureId::F44TranslatorDictionary => {
                    if !self.is_feature_enabled(feature) {
                        FeatureHealth::disabled(feature, "Translator & Dictionary disabled")
                    } else if self.translator.open {
                        FeatureHealth::active(feature, self.translator.last_status.clone())
                    } else {
                        FeatureHealth::ready(
                            feature,
                            format!(
                                "Ready · {} offline entries, {} languages",
                                self.translator.dictionary.entry_count(),
                                translator::supported_language_count()
                            ),
                        )
                    }
                }
                other => FeatureHealth::disabled(other, "Unowned feature"),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suite::DomainStatus;
    use crate::theme_studio::MaterialFamily;

    #[test]
    fn disabled_palette_tools_stop_producing_inline_results() {
        let mut domain = PaletteDomain::new_simulated();
        for (id, query) in [
            (FeatureId::F35DevCommandHub, "uuid"),
            (FeatureId::F44TranslatorDictionary, "tr es hello"),
            (FeatureId::F41QrTool, "qr hello"),
        ] {
            assert!(domain.palette.set_query(query).answer_card.is_some());
            domain.set_feature_enabled(id, false);
            assert!(domain.palette.snapshot().answer_card.is_none());
        }
        domain.set_feature_enabled(FeatureId::F01CommandPalette, false);
        let snap = domain.palette.set_query("12 * 7");
        assert!(snap.results.is_empty() && snap.answer_card.is_none());
    }

    #[test]
    fn palette_domain_runtime_dispatches_all_five_features_cleanly() {
        let mut domain = PaletteDomain::new_simulated();
        assert_eq!(domain.domain_name(), "palette");
        assert_eq!(domain.owned_features(), &OWNED_FEATURES);

        let health = domain.health_report();
        assert_eq!(health.len(), 5);
        assert_eq!(health[0].status, DomainStatus::Ready);
        assert_eq!(
            health[2].status,
            DomainStatus::Disabled,
            "F36AiQuickAsk must default to Disabled (strictly opt-in)"
        );

        // Unowned action returns Unhandled
        assert_eq!(
            domain.handle_action(&SuiteAction::ToggleMicMute),
            ActionOutcome::Unhandled
        );

        // #1 OpenCommandPalette with live currency query
        let r1 = domain.handle_action(&SuiteAction::OpenCommandPalette {
            initial_query: Some("420 usd to eur".into()),
        });
        assert!(r1.is_handled());

        // #35 Dev Command Hub port refresh & dev util
        let r2 = domain.handle_action(&SuiteAction::Custom {
            feature: FeatureId::F35DevCommandHub,
            command: "eval_util".into(),
            payload: Some("uuid".into()),
        });
        assert!(r2.is_handled());

        // #36 AI Quick Ask rejects until opted in, then succeeds for Ollama
        let r3_blocked = domain.handle_action(&SuiteAction::AiQuickAsk {
            prompt: "Explain borrow checker".into(),
            selection: None,
        });
        assert!(matches!(r3_blocked, ActionOutcome::Rejected { .. }));
        assert!(domain
            .handle_action(&SuiteAction::SetFeatureEnabled {
                feature: FeatureId::F36AiQuickAsk,
                enabled: true,
            })
            .is_handled());
        let r3_ok = domain.handle_action(&SuiteAction::AiQuickAsk {
            prompt: "Explain borrow checker".into(),
            selection: None,
        });
        assert!(r3_ok.is_handled());

        // #41 Generate QR
        let r4 = domain.handle_action(&SuiteAction::GenerateQr {
            payload: "https://getglint.app".into(),
        });
        assert!(r4.is_handled());
        assert!(domain.qr_tool.active_matrix.is_some());

        // #44 Dictionary lookup & offline phrasebook translation
        let r5_def = domain.handle_action(&SuiteAction::LookupOrTranslate {
            text: "ephemeral".into(),
            target_lang: None,
        });
        assert!(r5_def.is_handled());
        let r5_tr = domain.handle_action(&SuiteAction::LookupOrTranslate {
            text: "Good morning".into(),
            target_lang: Some("ja".into()),
        });
        assert!(r5_tr.is_handled());
    }

    #[test]
    fn all_five_palette_surfaces_guarantee_zero_overlap_across_all_9_resolution_dpi_profiles() {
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

        let mut domain = PaletteDomain::new_simulated();
        domain.palette.open_with_query(Some("18% of 2450".into()));
        domain.palette.action_sheet_open = true;
        let tokens = MaterialFamily::NightfallObsidian.default_tokens();

        for (label, w, h, dpi) in profiles {
            let m = ResponsiveMetrics::for_viewport(w, h, dpi);
            let layouts = domain.compute_layouts(&m, &tokens);

            assert!(
                m.is_non_overlapping(layouts.palette.frame),
                "{label}: palette frame overlapped dock or clipped"
            );
            assert!(
                m.is_non_overlapping(layouts.dev_hub.sheet),
                "{label}: dev_hub sheet overlapped dock or clipped"
            );
            assert!(
                m.is_non_overlapping(layouts.ai_popover.card),
                "{label}: ai_popover card overlapped dock or clipped"
            );
            assert!(
                m.is_non_overlapping(layouts.qr_card.card),
                "{label}: qr_card overlapped dock or clipped"
            );
            assert!(
                m.is_non_overlapping(layouts.translator_popover.card),
                "{label}: translator_popover overlapped dock or clipped"
            );

            // Standard 1080p/4K@200% must hit the canonical 720px Nightfall Command Palette width.
            if label == "1920x1080@100%" || label == "3840x2160@200%" {
                assert!((layouts.palette.frame.w - 720.0).abs() < 0.01, "{label}");
            }
            if let Some(sheet) = layouts.palette.action_sheet {
                assert!(
                    sheet.x >= layouts.palette.frame.x
                        && sheet.x + sheet.w
                            <= layouts.palette.frame.x + layouts.palette.frame.w + 0.01
                        && sheet.y >= layouts.palette.frame.y
                        && sheet.y + sheet.h
                            <= layouts.palette.frame.y + layouts.palette.frame.h + 0.01,
                    "{label}: inline Action Sheet escaped Command Palette frame"
                );
            }
        }
    }
}
