#![allow(dead_code)] // Wave 3 domain APIs consumed by Wave 4 shell integration.
//! Glint 1.0 Interactive Widget Engine 2.0, Declarative Widget SDK/Marketplace &
//! Activity Monitor Pro Domain (`#7`, `#24`, `#28`).
//!
//! Exports four production-quality native Rust + Win32 subsystems:
//! - [`engine_v2`]: `#7` Widget Engine 2.0 (Sonoma Smart Auto-Dimming, Per-Profile Widget Sets,
//!   Scrollable 3-Card Widget Stacks, and Responsive Multi-DPI Placement Grid)
//! - [`pro_widgets`]: `#7` All 8 Flagship Net-New Pro Live Widgets (Weather Radar, DXGI+NVML
//!   GPU Telemetry, GitHub Pulse, Cloud Agenda, Sticky Note, GetIfTable2+NVMe Network/Storage,
//!   World Clocks Scrubber, and Focus Streak)
//! - [`sdk_marketplace`]: `#24` Declarative `.glintwidget` SDK, Strict Capability Sandbox
//!   Validator & Rate Limiter, ThemeTokens Inheritance, Curated Gallery, and Win32 BCrypt
//!   ECDSA P-256 / SHA-256 Signed Atomic Installer
//! - [`activity_pro`]: `#28` Glint Activity Monitor Pro (0% Idle CPU Gated ToolHelp32 Probe,
//!   Grouped Child Process Aggregator, 1s-Undo Safe Force-Quit, Reveal File, and Real
//!   Windows 11 Efficiency / Eco Mode)

pub mod activity_pro;
pub mod engine_v2;
pub mod pro_widgets;
pub mod sdk_marketplace;

use crate::{
    suite::{
        bus::DirtyFlags, ActionOutcome, FeatureHealth, FeatureId, FeatureRuntime, SuiteAction,
    },
    theme_studio::{ResponsiveMetrics, ThemeTokens},
};
use activity_pro::{ActivityMonitorPro, ProcessSortKey};
use engine_v2::{
    probe_foreground_rect_dip, LayoutRect, PlacedWidgetSlot, WidgetEngine2, WidgetLicenseTier,
    WidgetProfile,
};
use pro_widgets::{FocusStreakWidget, ProWidgetStore};
use sdk_marketplace::MarketplaceController;
use std::{
    collections::BTreeMap,
    time::{SystemTime, UNIX_EPOCH},
};

/// Canonical features owned by [`WidgetsV2Domain`].
pub const OWNED_FEATURES: [FeatureId; 3] = [
    FeatureId::F07WidgetEngine,
    FeatureId::F24WidgetMarketplace,
    FeatureId::F28ActivityMonitorPro,
];

/// Stateful runtime controller wiring `#7`, `#24`, and `#28` into Glint's `FeatureRuntime`.
pub struct WidgetsV2Domain {
    pub engine: WidgetEngine2,
    pub pro_widgets: ProWidgetStore,
    pub marketplace: MarketplaceController,
    pub activity: ActivityMonitorPro,
    enabled_flags: BTreeMap<FeatureId, bool>,
    gaming_yield: bool,
    reduce_motion: bool,
    last_metrics: Option<ResponsiveMetrics>,
    apply_live_side_effects: bool,
}

impl Default for WidgetsV2Domain {
    fn default() -> Self {
        Self::new()
    }
}

impl WidgetsV2Domain {
    /// Constructs a production `WidgetsV2Domain` with zero startup background threads and 0% idle CPU.
    pub fn new() -> Self {
        Self::build(true, MarketplaceController::default())
    }

    /// Constructs a side-effect-free `WidgetsV2Domain` for deterministic tests.
    pub fn new_simulated(marketplace_dir: std::path::PathBuf) -> Self {
        Self::build(false, MarketplaceController::new(marketplace_dir))
    }

    fn build(apply_live_side_effects: bool, marketplace: MarketplaceController) -> Self {
        let mut enabled_flags = BTreeMap::new();
        for f in OWNED_FEATURES {
            enabled_flags.insert(f, f.meta().enabled_default);
        }
        Self {
            engine: WidgetEngine2::new(WidgetLicenseTier::Pro),
            pro_widgets: ProWidgetStore::default(),
            marketplace,
            activity: ActivityMonitorPro::new(),
            enabled_flags,
            gaming_yield: false,
            reduce_motion: false,
            last_metrics: None,
            apply_live_side_effects,
        }
    }

    pub fn owns(feature: FeatureId) -> bool {
        OWNED_FEATURES.contains(&feature)
    }

    pub fn is_feature_enabled(&self, feature: FeatureId) -> bool {
        self.enabled_flags
            .get(&feature)
            .copied()
            .unwrap_or_else(|| feature.meta().enabled_default)
    }

    pub fn set_feature_enabled(&mut self, feature: FeatureId, enabled: bool) {
        if !Self::owns(feature) {
            return;
        }
        self.enabled_flags.insert(feature, enabled);
        if feature == FeatureId::F28ActivityMonitorPro && !enabled {
            self.activity.set_panel_open(false);
        }
    }

    /// Synchronizes global shell flags (Gaming Auto-Yield `#20`, Reduce Motion).
    pub fn sync_environment_gates(&mut self, gaming_yield: bool, reduce_motion: bool) {
        self.gaming_yield = gaming_yield;
        self.reduce_motion = reduce_motion;
        self.engine.set_gaming_yielded(gaming_yield);
    }

    /// Synchronizes hot-swapped `ThemeTokens` from Material Studio `#11` into Widget Engine 2.0.
    pub fn sync_theme_tokens(&mut self, tokens: ThemeTokens) {
        self.engine.set_theme_tokens(tokens);
    }

    pub fn set_viewport_metrics(&mut self, metrics: ResponsiveMetrics) {
        self.last_metrics = Some(metrics);
    }

    pub fn viewport_metrics(&self) -> ResponsiveMetrics {
        self.last_metrics
            .unwrap_or_else(|| ResponsiveMetrics::for_viewport(1920, 1080, 96))
    }

    /// Computes responsive non-overlapping widget placements and updates Sonoma auto-dimming.
    pub fn layout_and_step_dim(
        &mut self,
        blocked_rects: &[LayoutRect],
        foreground_rects: &[LayoutRect],
        showing_desktop: bool,
        dt_secs: f32,
    ) -> (Vec<PlacedWidgetSlot>, bool) {
        let metrics = self.viewport_metrics();
        let initial = self.engine.layout_for_viewport(&metrics, blocked_rects);
        let changed = self.engine.update_auto_dim(
            &initial,
            foreground_rects,
            showing_desktop,
            dt_secs,
            self.reduce_motion,
        );
        let placed = self.engine.layout_for_viewport(&metrics, blocked_rects);
        (placed, changed)
    }

    /// Periodic tick: steps Sonoma dimming, commits due Safe Force-Quit guards, and polls
    /// Activity Monitor Pro strictly when its panel is open (0% CPU closed).
    pub fn tick(&mut self, now_ms: u64, dt_secs: f32) -> DirtyFlags {
        let mut dirty = DirtyFlags::NONE;

        if self.is_feature_enabled(FeatureId::F07WidgetEngine) && !self.engine.is_yielded() {
            let metrics = self.viewport_metrics();
            let fg_vec: Vec<LayoutRect> = if self.apply_live_side_effects {
                probe_foreground_rect_dip(metrics.dpi_scale)
                    .into_iter()
                    .collect()
            } else {
                Vec::new()
            };
            let showing_desktop = fg_vec.is_empty();
            let (_, changed) = self.layout_and_step_dim(&[], &fg_vec, showing_desktop, dt_secs);
            if changed {
                dirty |= DirtyFlags::WIDGETS;
            }
        }

        if self.is_feature_enabled(FeatureId::F28ActivityMonitorPro) {
            let committed = self
                .activity
                .commit_due_quits(now_ms, self.apply_live_side_effects);
            if !committed.is_empty() {
                dirty |= DirtyFlags::ACTIVITY_PRO;
            }
            if self.activity.is_panel_open()
                && self.apply_live_side_effects
                && self.activity.poll_if_open(now_ms).is_some()
            {
                dirty |= DirtyFlags::ACTIVITY_PRO;
            }
        }

        dirty
    }

    fn handle_custom(
        &mut self,
        feature: FeatureId,
        command: &str,
        payload: Option<&str>,
        now_ms: u64,
    ) -> ActionOutcome {
        let cmd = command.trim().to_ascii_lowercase();
        match (feature, cmd.as_str()) {
            (FeatureId::F07WidgetEngine, "profile") => {
                let Some(name) = payload else {
                    return ActionOutcome::rejected(feature, "missing profile payload");
                };
                let Some(prof) = WidgetProfile::from_name(name) else {
                    return ActionOutcome::rejected(
                        feature,
                        format!("unknown widget profile `{name}`"),
                    );
                };
                self.engine.switch_profile(prof);
                ActionOutcome::handled(
                    feature,
                    format!("Switched widget profile to {}", prof.display_name()),
                    DirtyFlags::WIDGETS,
                )
            }
            (FeatureId::F07WidgetEngine, "toggle_sticky_check") => {
                let Ok(idx) = payload.unwrap_or("0").trim().parse::<usize>() else {
                    return ActionOutcome::rejected(feature, "invalid checklist index");
                };
                if self.pro_widgets.sticky_note.toggle_checklist_item(idx) {
                    if self.apply_live_side_effects {
                        let _ = self
                            .pro_widgets
                            .sticky_note
                            .save_atomic(&pro_widgets::StickyNoteWidget::default_path());
                    }
                    ActionOutcome::handled(
                        feature,
                        format!("Toggled sticky note item #{idx}"),
                        DirtyFlags::WIDGETS,
                    )
                } else {
                    ActionOutcome::rejected(feature, format!("checklist item #{idx} not found"))
                }
            }
            (FeatureId::F07WidgetEngine, "scrub_clocks") => {
                let Ok(mins) = payload.unwrap_or("0").trim().parse::<i32>() else {
                    return ActionOutcome::rejected(feature, "invalid scrub offset minutes");
                };
                self.pro_widgets.world_clocks.set_scrub_minutes(mins);
                ActionOutcome::handled(
                    feature,
                    format!(
                        "World Clocks scrubber set to {:+}m",
                        self.pro_widgets.world_clocks.scrub_offset_minutes
                    ),
                    DirtyFlags::WIDGETS,
                )
            }
            (FeatureId::F24WidgetMarketplace, "install_catalog") => {
                let Some(id) = payload.map(str::trim).filter(|s| !s.is_empty()) else {
                    return ActionOutcome::rejected(feature, "missing marketplace widget id");
                };
                match self.marketplace.install_from_catalog(id, false) {
                    Ok(m) => ActionOutcome::handled(
                        feature,
                        format!("Installed marketplace widget `{}` v{}", m.name, m.version),
                        DirtyFlags::WIDGETS,
                    ),
                    Err(e) => ActionOutcome::rejected(feature, e.to_string()),
                }
            }
            (FeatureId::F24WidgetMarketplace, "uninstall") => {
                let Some(id) = payload.map(str::trim).filter(|s| !s.is_empty()) else {
                    return ActionOutcome::rejected(feature, "missing marketplace widget id");
                };
                match self.marketplace.uninstall_widget(id) {
                    Ok(true) => ActionOutcome::handled(
                        feature,
                        format!("Uninstalled marketplace widget `{id}`"),
                        DirtyFlags::WIDGETS,
                    ),
                    Ok(false) => ActionOutcome::rejected(
                        feature,
                        format!("marketplace widget `{id}` is not installed"),
                    ),
                    Err(e) => ActionOutcome::rejected(feature, e.to_string()),
                }
            }
            (FeatureId::F24WidgetMarketplace, "scan") => {
                let count = self.marketplace.scan_installed();
                ActionOutcome::handled(
                    feature,
                    format!("Scanned {count} installed marketplace widget(s)"),
                    DirtyFlags::WIDGETS,
                )
            }
            (FeatureId::F28ActivityMonitorPro, "open") => {
                self.activity.set_panel_open(true);
                if self.apply_live_side_effects {
                    let _ = self.activity.poll_if_open(now_ms);
                }
                ActionOutcome::handled(
                    feature,
                    "Activity Monitor Pro opened",
                    DirtyFlags::ACTIVITY_PRO,
                )
            }
            (FeatureId::F28ActivityMonitorPro, "close") => {
                self.activity.set_panel_open(false);
                ActionOutcome::handled(
                    feature,
                    "Activity Monitor Pro closed (0% CPU)",
                    DirtyFlags::ACTIVITY_PRO,
                )
            }
            (FeatureId::F28ActivityMonitorPro, "sort") => {
                let key = match payload
                    .unwrap_or("cpu")
                    .trim()
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "memory" | "ram" => ProcessSortKey::Memory,
                    "name" => ProcessSortKey::Name,
                    _ => ProcessSortKey::Cpu,
                };
                self.activity.set_sort_key(key);
                ActionOutcome::handled(
                    feature,
                    format!("Sorted Activity Monitor Pro by {key:?}"),
                    DirtyFlags::ACTIVITY_PRO,
                )
            }
            (FeatureId::F28ActivityMonitorPro, "undo_quit") => {
                let Ok(pid) = payload.unwrap_or("0").trim().parse::<u32>() else {
                    return ActionOutcome::rejected(feature, "invalid pid");
                };
                if self.activity.undo_force_quit(pid) {
                    ActionOutcome::handled(
                        feature,
                        format!("Cancelled pending Safe Force-Quit for PID {pid}"),
                        DirtyFlags::ACTIVITY_PRO,
                    )
                } else {
                    ActionOutcome::rejected(feature, format!("no pending quit for PID {pid}"))
                }
            }
            (FeatureId::F28ActivityMonitorPro, "commit_quits") => {
                let done = self
                    .activity
                    .commit_due_quits(now_ms, self.apply_live_side_effects);
                ActionOutcome::handled(
                    feature,
                    format!("Committed {} due Safe Force-Quit action(s)", done.len()),
                    DirtyFlags::ACTIVITY_PRO,
                )
            }
            (FeatureId::F28ActivityMonitorPro, "reveal_file") => {
                let Some(path) = payload.map(str::trim).filter(|s| !s.is_empty()) else {
                    return ActionOutcome::rejected(feature, "missing executable path");
                };
                if !self.apply_live_side_effects {
                    return ActionOutcome::handled(
                        feature,
                        format!("Simulated Reveal File for {path}"),
                        DirtyFlags::NONE,
                    );
                }
                match activity_pro::reveal_process_file(path) {
                    Ok(()) => ActionOutcome::handled(
                        feature,
                        format!("Revealed {path} in File Explorer"),
                        DirtyFlags::NONE,
                    ),
                    Err(e) => ActionOutcome::rejected(feature, e),
                }
            }
            _ => ActionOutcome::rejected(
                feature,
                format!("unsupported widgets_v2 custom command `{command}`"),
            ),
        }
    }
}

impl FeatureRuntime for WidgetsV2Domain {
    fn domain_name(&self) -> &'static str {
        "widgets_v2"
    }

    fn owned_features(&self) -> &'static [FeatureId] {
        &OWNED_FEATURES
    }

    fn handle_action(&mut self, action: &SuiteAction) -> ActionOutcome {
        let now_ms = now_epoch_ms();
        match action {
            SuiteAction::ToggleWidgetStack { slot } => {
                if !self.is_feature_enabled(FeatureId::F07WidgetEngine) {
                    return ActionOutcome::rejected(
                        FeatureId::F07WidgetEngine,
                        "Widget Engine 2.0 disabled",
                    );
                }
                match self.engine.cycle_stack_at(*slot) {
                    Ok((slot_id, active)) => ActionOutcome::handled(
                        FeatureId::F07WidgetEngine,
                        format!("Cycled stack `{slot_id}` to {active:?}"),
                        DirtyFlags::WIDGETS,
                    ),
                    Err(reason) => ActionOutcome::rejected(FeatureId::F07WidgetEngine, reason),
                }
            }
            SuiteAction::RefreshWidgets => {
                if !self.is_feature_enabled(FeatureId::F07WidgetEngine) {
                    return ActionOutcome::rejected(
                        FeatureId::F07WidgetEngine,
                        "Widget Engine 2.0 disabled",
                    );
                }
                if self.apply_live_side_effects && !self.engine.is_yielded() {
                    self.pro_widgets.refresh_local_telemetry();
                }
                ActionOutcome::handled(
                    FeatureId::F07WidgetEngine,
                    format!(
                        "Refreshed {} widget slot(s) for {} profile",
                        self.engine.active_slot_count(),
                        self.engine.active_profile().display_name()
                    ),
                    DirtyFlags::WIDGETS,
                )
            }
            SuiteAction::ApplyWorkspaceProfile { profile } => {
                if let Some(prof) = WidgetProfile::from_name(profile) {
                    self.engine.switch_profile(prof);
                    ActionOutcome::handled(
                        FeatureId::F07WidgetEngine,
                        format!(
                            "Synced desktop widget set to {} profile",
                            prof.display_name()
                        ),
                        DirtyFlags::WIDGETS,
                    )
                } else {
                    ActionOutcome::Unhandled
                }
            }
            SuiteAction::StartFocusSession { minutes, .. } => {
                let today = FocusStreakWidget::today_epoch_day();
                self.pro_widgets
                    .focus_streak
                    .record_session(today, *minutes);
                ActionOutcome::handled(
                    FeatureId::F07WidgetEngine,
                    format!("Synced {minutes}m focus session into Focus Streak widget"),
                    DirtyFlags::WIDGETS,
                )
            }
            SuiteAction::EndProcess { pid, force } => {
                if !self.is_feature_enabled(FeatureId::F28ActivityMonitorPro) {
                    return ActionOutcome::rejected(
                        FeatureId::F28ActivityMonitorPro,
                        "Activity Monitor Pro disabled",
                    );
                }
                match self.activity.arm_force_quit(*pid, *force, now_ms) {
                    Ok(pending) => ActionOutcome::handled(
                        FeatureId::F28ActivityMonitorPro,
                        format!(
                            "Armed Safe Force-Quit for {} (PID {}, 1s undo window)",
                            pending.target_name, pending.pid
                        ),
                        DirtyFlags::ACTIVITY_PRO,
                    ),
                    Err(reason) => {
                        ActionOutcome::rejected(FeatureId::F28ActivityMonitorPro, reason)
                    }
                }
            }
            SuiteAction::SetProcessEcoMode { pid, enabled } => {
                if !self.is_feature_enabled(FeatureId::F28ActivityMonitorPro) {
                    return ActionOutcome::rejected(
                        FeatureId::F28ActivityMonitorPro,
                        "Activity Monitor Pro disabled",
                    );
                }
                match self
                    .activity
                    .set_eco_mode(*pid, *enabled, self.apply_live_side_effects)
                {
                    Ok(msg) => ActionOutcome::handled(
                        FeatureId::F28ActivityMonitorPro,
                        msg,
                        DirtyFlags::ACTIVITY_PRO,
                    ),
                    Err(reason) => {
                        ActionOutcome::rejected(FeatureId::F28ActivityMonitorPro, reason)
                    }
                }
            }
            SuiteAction::OpenFeature { feature } if Self::owns(*feature) => match *feature {
                FeatureId::F07WidgetEngine => ActionOutcome::handled(
                    *feature,
                    format!(
                        "Opened Widget Engine 2.0 ({} active slots)",
                        self.engine.active_slot_count()
                    ),
                    DirtyFlags::WIDGETS,
                ),
                FeatureId::F24WidgetMarketplace => ActionOutcome::handled(
                    *feature,
                    format!(
                        "Opened Widget Marketplace ({} catalog entries, {} installed)",
                        self.marketplace.catalog.entries.len(),
                        self.marketplace.installed.len()
                    ),
                    DirtyFlags::WIDGETS,
                ),
                FeatureId::F28ActivityMonitorPro => {
                    self.activity.set_panel_open(true);
                    if self.apply_live_side_effects {
                        let _ = self.activity.poll_if_open(now_ms);
                    }
                    ActionOutcome::handled(
                        *feature,
                        "Opened Activity Monitor Pro",
                        DirtyFlags::ACTIVITY_PRO,
                    )
                }
                _ => ActionOutcome::Unhandled,
            },
            SuiteAction::ToggleFeature { feature } if Self::owns(*feature) => {
                let next = !self.is_feature_enabled(*feature);
                self.set_feature_enabled(*feature, next);
                ActionOutcome::handled(
                    *feature,
                    format!(
                        "{} {}",
                        feature.slug(),
                        if next { "enabled" } else { "disabled" }
                    ),
                    DirtyFlags::SUITE_CONFIG | DirtyFlags::WIDGETS | DirtyFlags::ACTIVITY_PRO,
                )
            }
            SuiteAction::SetFeatureEnabled { feature, enabled } if Self::owns(*feature) => {
                self.set_feature_enabled(*feature, *enabled);
                ActionOutcome::handled(
                    *feature,
                    format!(
                        "{} {}",
                        feature.slug(),
                        if *enabled { "enabled" } else { "disabled" }
                    ),
                    DirtyFlags::SUITE_CONFIG | DirtyFlags::WIDGETS | DirtyFlags::ACTIVITY_PRO,
                )
            }
            SuiteAction::Custom {
                feature,
                command,
                payload,
            } if Self::owns(*feature) => {
                self.handle_custom(*feature, command, payload.as_deref(), now_ms)
            }
            _ => ActionOutcome::Unhandled,
        }
    }

    fn health_report(&self) -> Vec<FeatureHealth> {
        let f07 = if !self.is_feature_enabled(FeatureId::F07WidgetEngine) {
            FeatureHealth::disabled(FeatureId::F07WidgetEngine, "Widget Engine 2.0 disabled")
        } else if self.engine.is_yielded() {
            FeatureHealth::yielded(
                FeatureId::F07WidgetEngine,
                format!(
                    "Yielded (0% GPU, profile={})",
                    self.engine.active_profile().id()
                ),
            )
        } else {
            FeatureHealth::active(
                FeatureId::F07WidgetEngine,
                format!(
                    "Profile `{}` ({} slots, auto-dim={})",
                    self.engine.active_profile().id(),
                    self.engine.active_slot_count(),
                    self.engine.auto_dim_config().enabled
                ),
            )
        };

        let f24 = if !self.is_feature_enabled(FeatureId::F24WidgetMarketplace) {
            FeatureHealth::disabled(
                FeatureId::F24WidgetMarketplace,
                "Widget Marketplace disabled",
            )
        } else if !self.marketplace.installed.is_empty() {
            FeatureHealth::active(
                FeatureId::F24WidgetMarketplace,
                format!(
                    "{} installed, {} catalog items (ECDSA P-256 sandbox ready)",
                    self.marketplace.installed.len(),
                    self.marketplace.catalog.entries.len()
                ),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F24WidgetMarketplace,
                format!(
                    "{} catalog items ready (ECDSA P-256 sandbox armed)",
                    self.marketplace.catalog.entries.len()
                ),
            )
        };

        let f28 = if !self.is_feature_enabled(FeatureId::F28ActivityMonitorPro) {
            FeatureHealth::disabled(
                FeatureId::F28ActivityMonitorPro,
                "Activity Monitor Pro disabled",
            )
        } else if self.activity.is_panel_open() {
            let count = self.activity.last_snapshot().map_or(0, |s| s.groups.len());
            FeatureHealth::active(
                FeatureId::F28ActivityMonitorPro,
                format!(
                    "Panel open ({count} grouped apps, sort={:?})",
                    self.activity.sort_key()
                ),
            )
        } else {
            FeatureHealth::ready(FeatureId::F28ActivityMonitorPro, "Idle closed (0% CPU)")
        };

        vec![f07, f24, f28]
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suite::DomainStatus;

    #[test]
    fn widgets_v2_domain_implements_feature_runtime_for_f07_f24_f28() {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let mkt_dir = std::env::temp_dir().join(format!(
            "glint-widgets-domain-{}-{:016x}",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));

        let mut domain = WidgetsV2Domain::new_simulated(mkt_dir.clone());
        assert_eq!(domain.domain_name(), "widgets_v2");
        assert_eq!(
            domain.owned_features(),
            &[
                FeatureId::F07WidgetEngine,
                FeatureId::F24WidgetMarketplace,
                FeatureId::F28ActivityMonitorPro
            ]
        );
        assert_eq!(domain.health_report().len(), 3);

        // Toggle stack via SuiteAction
        let out = domain.handle_action(&SuiteAction::ToggleWidgetStack { slot: 0 });
        assert!(out.is_handled());

        // Switch profile to Coding then Gaming
        assert!(domain
            .handle_action(&SuiteAction::ApplyWorkspaceProfile {
                profile: "coding".into()
            })
            .is_handled());
        assert_eq!(domain.engine.active_profile(), WidgetProfile::Coding);

        assert!(domain
            .handle_action(&SuiteAction::ApplyWorkspaceProfile {
                profile: "gaming".into()
            })
            .is_handled());
        assert_eq!(domain.health_report()[0].status, DomainStatus::Yielded);

        // Install & uninstall curated Marketplace widget via Custom SuiteAction
        let inst = domain.handle_action(&SuiteAction::Custom {
            feature: FeatureId::F24WidgetMarketplace,
            command: "install_catalog".into(),
            payload: Some("glint-vram-pulse".into()),
        });
        assert!(inst.is_handled());
        assert_eq!(domain.marketplace.installed.len(), 1);
        assert_eq!(domain.health_report()[1].status, DomainStatus::Active);

        let uninst = domain.handle_action(&SuiteAction::Custom {
            feature: FeatureId::F24WidgetMarketplace,
            command: "uninstall".into(),
            payload: Some("glint-vram-pulse".into()),
        });
        assert!(uninst.is_handled());
        assert!(domain.marketplace.installed.is_empty());

        // Activity Monitor Pro safe actions (EndProcess + Eco Mode + Protected rejection)
        let arm = domain.handle_action(&SuiteAction::EndProcess {
            pid: 55_555,
            force: true,
        });
        assert!(arm.is_handled());
        assert_eq!(domain.activity.pending_quits().len(), 1);

        let protected = domain.handle_action(&SuiteAction::EndProcess {
            pid: 4,
            force: true,
        });
        assert!(matches!(protected, ActionOutcome::Rejected { .. }));

        let eco = domain.handle_action(&SuiteAction::SetProcessEcoMode {
            pid: 55_555,
            enabled: true,
        });
        assert!(eco.is_handled());

        let _ = std::fs::remove_dir_all(&mkt_dir);
    }
}
