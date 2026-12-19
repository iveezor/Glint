#![allow(dead_code)] // Wave 1 Shell & Dock domain APIs consumed across Wave 2–4 integration.
//! Glint 1.0 Shell & Dock Redesign Domain (`Dock Redesign`, `#14`, `#18`, `#31`, `#47`).
//!
//! Submodules:
//! - [`redesign`]: Adaptive Nightfall floating dock layout engine, specular rim geometry,
//!   hover arch curves, and Liquid Prism velocity-stretch & magnetic icon physics.
//! - [`multi_monitor`]: Feature #14 True Multi-Monitor Simultaneous Docks & Per-Display Exposé.
//! - [`badges`]: Feature #18 Dock App Badges, Native Jump Lists & Live `ITaskbarList3` Progress Underlays.
//! - [`stacks`]: Feature #31 Smart Dock Auto-Folders & Pop-Out Stacks.
//! - [`topbar`]: Feature #47 Minimalist Top Menu Bar Mode (opt-in) & `SHAppBarMessage` split.

pub mod badges;
pub mod multi_monitor;
pub mod redesign;
pub mod stacks;
pub mod topbar;

use crate::{
    suite::{
        bus::DirtyFlags, perf::AdaptiveBudget, ActionOutcome, FeatureHealth, FeatureId,
        FeatureRuntime, SuiteAction,
    },
    theme_studio::{MaterialFamily, ResponsiveMetrics, ThemeTokens},
};
use badges::{BadgeJumpListManager, BadgeKind, TaskbarProgressState};
use multi_monitor::{
    AutoHideRule, DockSurfaceSpec, MultiMonitorManager, MultiMonitorWindowMode, TrackedWindow,
};
use redesign::DockRedesignLayout;
use stacks::{DockStacksManager, SmartAppRef, SmartGroupPreset, StackSortOrder, StackViewMode};
use std::path::PathBuf;
use topbar::{ShellBarSplit, TopBarLayout, TopBarManager, TopBarStyle};

const OWNED_FEATURES: &[FeatureId] = &[
    FeatureId::F14MultiMonitorDocks,
    FeatureId::F18DockBadges,
    FeatureId::F31DockStacks,
    FeatureId::F47TopMenuBar,
];

/// Unified Wave 1 runtime controller for Glint's redesigned Nightfall Dock, Multi-Monitor Docks
/// (#14), Badges/Jump Lists/Progress Underlays (#18), Smart Stacks (#31), and Top Menu Bar (#47).
#[derive(Clone, Debug)]
pub struct ShellDockDomain {
    pub theme_family: MaterialFamily,
    pub tokens_override: Option<ThemeTokens>,
    pub multi_monitor: MultiMonitorManager,
    pub badges: BadgeJumpListManager,
    pub stacks: DockStacksManager,
    pub topbar: TopBarManager,
}

impl Default for ShellDockDomain {
    fn default() -> Self {
        Self::const_new()
    }
}

impl ShellDockDomain {
    pub const fn const_new() -> Self {
        Self {
            theme_family: MaterialFamily::NightfallObsidian,
            tokens_override: None,
            multi_monitor: MultiMonitorManager::const_new(),
            badges: BadgeJumpListManager::const_new(),
            stacks: DockStacksManager::const_new(),
            topbar: TopBarManager::const_new(),
        }
    }

    pub fn new() -> Self {
        let mut domain = Self::const_new();
        domain.multi_monitor.refresh_topology();
        domain
    }

    pub fn tokens(&self) -> ThemeTokens {
        self.tokens_override
            .unwrap_or_else(|| self.theme_family.default_tokens())
    }

    pub fn set_tokens(&mut self, tokens: ThemeTokens) {
        self.tokens_override = Some(tokens.clamped());
    }

    /// Computes the active primary-monitor redesigned dock layout respecting Top Bar split (#47).
    pub fn compute_primary_dock_layout(
        &self,
        metrics: &ResponsiveMetrics,
        budget: &AdaptiveBudget,
        app_count: usize,
    ) -> (DockRedesignLayout, Option<TopBarLayout>, ShellBarSplit) {
        let tokens = self.tokens();
        let split = self.topbar.split_for(metrics);
        let top_layout = self.topbar.layout_for(metrics, &tokens, budget);
        let dock_layout = DockRedesignLayout::compute(
            metrics,
            &tokens,
            budget,
            split.bottom_dock_style,
            app_count,
            split.top_reserved_dip,
        );
        (dock_layout, top_layout, split)
    }

    /// Computes simultaneous per-monitor `DockSurfaceSpec` entries across the current topology.
    pub fn compute_multi_monitor_surfaces(
        &self,
        budget: &AdaptiveBudget,
        pinned_app_count: usize,
        windows: &[TrackedWindow],
    ) -> Vec<DockSurfaceSpec> {
        let tokens = self.tokens();
        let top_h = if self.topbar.config.enabled {
            self.topbar.config.height_dip
        } else {
            0.0
        };
        self.multi_monitor.build_surface_specs(
            &tokens,
            budget,
            pinned_app_count,
            windows,
            self.topbar.config.enabled,
            top_h,
        )
    }

    /// Advances badge springs and progress underlays by `dt_sec`.
    pub fn tick(&mut self, dt_sec: f32, budget: &AdaptiveBudget) {
        self.badges.tick(dt_sec, budget);
    }

    fn handle_custom(
        &mut self,
        feature: FeatureId,
        command: &str,
        payload: Option<&str>,
    ) -> ActionOutcome {
        let cmd = command.trim().to_ascii_lowercase();
        let arg = payload.unwrap_or("").trim();

        match feature {
            FeatureId::F14MultiMonitorDocks => match cmd.as_str() {
                "refresh_topology" => {
                    let count = self.multi_monitor.refresh_topology();
                    ActionOutcome::handled(
                        feature,
                        format!("Refreshed multi-monitor topology ({count} displays)"),
                        DirtyFlags::DOCK | DirtyFlags::DISPLAYS | DirtyFlags::EXPOSE,
                    )
                }
                "set_mode" => {
                    let mode = match arg.to_ascii_lowercase().as_str() {
                        "mirror_all" | "mirror" => MultiMonitorWindowMode::MirrorAll,
                        "per_monitor_only" | "per_monitor" => {
                            MultiMonitorWindowMode::PerMonitorOnly
                        }
                        "primary_full_side_minimal" | "side_minimal" => {
                            MultiMonitorWindowMode::PrimaryFullSideMinimal
                        }
                        _ => {
                            return ActionOutcome::rejected(
                                feature,
                                format!("unknown multi-monitor mode `{arg}`"),
                            )
                        }
                    };
                    self.multi_monitor.mode = mode;
                    ActionOutcome::handled(
                        feature,
                        format!("Multi-monitor mode set to {mode:?}"),
                        DirtyFlags::DOCK | DirtyFlags::DISPLAYS,
                    )
                }
                "set_autohide" => {
                    // Format: `<monitor_id>=<always_visible|smart_dodge|auto_hide|gaming_hidden>`
                    let Some((mon_id, rule_str)) = arg.split_once('=') else {
                        return ActionOutcome::rejected(
                            feature,
                            "expected payload `<monitor_id>=<autohide_rule>`",
                        );
                    };
                    let autohide = match rule_str.trim().to_ascii_lowercase().as_str() {
                        "always_visible" => AutoHideRule::AlwaysVisible,
                        "smart_dodge" | "smart_dodge_active_window" => {
                            AutoHideRule::SmartDodgeActiveWindow
                        }
                        "auto_hide" => AutoHideRule::AutoHide,
                        "gaming_hidden" | "gaming_auto_yield_hidden" => {
                            AutoHideRule::GamingAutoYieldHidden
                        }
                        _ => {
                            return ActionOutcome::rejected(
                                feature,
                                format!("unknown autohide rule `{rule_str}`"),
                            )
                        }
                    };
                    let mut rule = self.multi_monitor.rule_for(mon_id.trim());
                    rule.autohide = autohide;
                    self.multi_monitor.set_rule(mon_id.trim(), rule);
                    ActionOutcome::handled(
                        feature,
                        format!("Updated autohide rule for `{}`", mon_id.trim()),
                        DirtyFlags::DOCK | DirtyFlags::DISPLAYS,
                    )
                }
                _ => ActionOutcome::rejected(feature, format!("unknown command `{command}`")),
            },
            FeatureId::F18DockBadges => match cmd.as_str() {
                "set_badge" => {
                    // Format: `<app_id>=<dot|none|count|alert:text>`
                    let Some((app, val)) = arg.split_once('=') else {
                        return ActionOutcome::rejected(
                            feature,
                            "expected payload `<app_id>=<dot|none|count|alert:label>`",
                        );
                    };
                    let kind = if val.eq_ignore_ascii_case("dot") {
                        BadgeKind::Dot
                    } else if val.eq_ignore_ascii_case("none") || val == "0" {
                        BadgeKind::None
                    } else if let Some(lbl) = val.strip_prefix("alert:") {
                        BadgeKind::Alert {
                            label: lbl.trim().to_owned(),
                        }
                    } else if let Ok(count) = val.parse::<u32>() {
                        BadgeKind::Count { count }
                    } else {
                        return ActionOutcome::rejected(feature, format!("invalid badge `{val}`"));
                    };
                    self.badges.badges.set_badge(app.trim(), kind, 0);
                    ActionOutcome::handled(
                        feature,
                        format!("Updated badge for `{}`", app.trim()),
                        DirtyFlags::DOCK,
                    )
                }
                "clear_badge" => {
                    self.badges.badges.clear(arg, 0);
                    ActionOutcome::handled(
                        feature,
                        format!("Cleared badge for `{arg}`"),
                        DirtyFlags::DOCK,
                    )
                }
                "set_progress" => {
                    // Format: `<app_id>=<normal:0.5|paused:0.5|error:0.5|indeterminate|none>`
                    let Some((app, val)) = arg.split_once('=') else {
                        return ActionOutcome::rejected(
                            feature,
                            "expected payload `<app_id>=<state[:0..1]>`",
                        );
                    };
                    let state = match parse_progress_payload(val) {
                        Some(s) => s,
                        None => {
                            return ActionOutcome::rejected(
                                feature,
                                format!("invalid progress value `{val}`"),
                            )
                        }
                    };
                    self.badges.progress.set_progress(app.trim(), state);
                    ActionOutcome::handled(
                        feature,
                        format!("Updated progress underlay for `{}`", app.trim()),
                        DirtyFlags::DOCK,
                    )
                }
                "pin_destination" => {
                    // Format: `<app_id>|<title>|<path>`
                    let parts: Vec<&str> = arg.splitn(3, '|').collect();
                    if parts.len() != 3 {
                        return ActionOutcome::rejected(
                            feature,
                            "expected payload `<app_id>|<title>|<path>`",
                        );
                    }
                    self.badges
                        .jump_lists
                        .pin_destination(parts[0], parts[1], parts[2]);
                    ActionOutcome::handled(
                        feature,
                        format!("Pinned Jump List destination for `{}`", parts[0].trim()),
                        DirtyFlags::DOCK,
                    )
                }
                "unpin_destination" => {
                    let Some((app, path)) = arg.split_once('|') else {
                        return ActionOutcome::rejected(
                            feature,
                            "expected payload `<app_id>|<path>`",
                        );
                    };
                    let removed = self.badges.jump_lists.unpin_destination(app, path);
                    ActionOutcome::handled(
                        feature,
                        format!("Unpinned destination (removed={removed})"),
                        DirtyFlags::DOCK,
                    )
                }
                _ => ActionOutcome::rejected(feature, format!("unknown command `{command}`")),
            },
            FeatureId::F31DockStacks => match cmd.as_str() {
                "add_folder" => {
                    // Format: `<id>|<title>|<path>`
                    let parts: Vec<&str> = arg.splitn(3, '|').collect();
                    if parts.len() != 3 || parts[0].trim().is_empty() || parts[2].trim().is_empty()
                    {
                        return ActionOutcome::rejected(
                            feature,
                            "expected payload `<id>|<title>|<path>`",
                        );
                    }
                    self.stacks.add_folder_stack(
                        parts[0].trim(),
                        parts[1].trim(),
                        PathBuf::from(parts[2].trim()),
                    );
                    ActionOutcome::handled(
                        feature,
                        format!("Pinned folder stack `{}`", parts[0].trim()),
                        DirtyFlags::DOCK,
                    )
                }
                "add_group" => {
                    // Format: `<id>|<title>|<creative|dev|games|custom>`
                    let parts: Vec<&str> = arg.splitn(3, '|').collect();
                    if parts.len() != 3 || parts[0].trim().is_empty() {
                        return ActionOutcome::rejected(
                            feature,
                            "expected payload `<id>|<title>|<preset>`",
                        );
                    }
                    let preset = match parts[2].trim().to_ascii_lowercase().as_str() {
                        "creative" => SmartGroupPreset::Creative,
                        "dev" => SmartGroupPreset::Dev,
                        "games" => SmartGroupPreset::Games,
                        _ => SmartGroupPreset::Custom,
                    };
                    self.stacks.add_app_group(
                        parts[0].trim(),
                        parts[1].trim(),
                        preset,
                        Vec::<SmartAppRef>::new(),
                    );
                    ActionOutcome::handled(
                        feature,
                        format!("Created app-group stack `{}`", parts[0].trim()),
                        DirtyFlags::DOCK,
                    )
                }
                "remove" => {
                    let removed = self.stacks.remove_stack(arg);
                    ActionOutcome::handled(
                        feature,
                        format!("Removed stack `{arg}` (existed={removed})"),
                        DirtyFlags::DOCK,
                    )
                }
                "set_view" => {
                    let Some((id, mode_s)) = arg.split_once('=') else {
                        return ActionOutcome::rejected(feature, "expected `<id>=<grid|list>`");
                    };
                    let mode = match mode_s.trim().to_ascii_lowercase().as_str() {
                        "grid" => StackViewMode::Grid,
                        "list" => StackViewMode::List,
                        _ => {
                            return ActionOutcome::rejected(
                                feature,
                                format!("unknown stack view `{mode_s}`"),
                            )
                        }
                    };
                    if self.stacks.set_view_mode(id.trim(), mode) {
                        ActionOutcome::handled(
                            feature,
                            format!("Set stack `{}` view to {mode:?}", id.trim()),
                            DirtyFlags::DOCK,
                        )
                    } else {
                        ActionOutcome::rejected(feature, format!("stack `{}` not found", id.trim()))
                    }
                }
                "set_sort" => {
                    let Some((id, sort_s)) = arg.split_once('=') else {
                        return ActionOutcome::rejected(
                            feature,
                            "expected `<id>=<newest|name|size>`",
                        );
                    };
                    let sort = match sort_s.trim().to_ascii_lowercase().as_str() {
                        "newest" | "newest_first" => StackSortOrder::NewestFirst,
                        "name" | "name_asc" => StackSortOrder::NameAsc,
                        "size" | "size_desc" => StackSortOrder::SizeDesc,
                        _ => {
                            return ActionOutcome::rejected(
                                feature,
                                format!("unknown stack sort `{sort_s}`"),
                            )
                        }
                    };
                    if self.stacks.set_sort_order(id.trim(), sort) {
                        ActionOutcome::handled(
                            feature,
                            format!("Sorted stack `{}` by {sort:?}", id.trim()),
                            DirtyFlags::DOCK,
                        )
                    } else {
                        ActionOutcome::rejected(feature, format!("stack `{}` not found", id.trim()))
                    }
                }
                "close" => {
                    self.stacks.close_active();
                    ActionOutcome::handled(feature, "Closed active dock stack", DirtyFlags::DOCK)
                }
                _ => ActionOutcome::rejected(feature, format!("unknown command `{command}`")),
            },
            FeatureId::F47TopMenuBar => match cmd.as_str() {
                "set_style" => {
                    let style = match arg.to_ascii_lowercase().as_str() {
                        "strip" | "full_width_strip" => TopBarStyle::FullWidthStrip,
                        "islands" | "floating_islands" => TopBarStyle::FloatingIslands,
                        _ => {
                            return ActionOutcome::rejected(
                                feature,
                                format!("unknown top bar style `{arg}`"),
                            )
                        }
                    };
                    self.topbar.config.style = style;
                    ActionOutcome::handled(
                        feature,
                        format!("Top menu bar style set to {style:?}"),
                        DirtyFlags::DOCK | DirtyFlags::CENTER_PILL,
                    )
                }
                "set_reserve_work_area" => {
                    let val = matches!(arg.to_ascii_lowercase().as_str(), "true" | "1" | "on");
                    self.topbar.config.reserve_work_area = val;
                    ActionOutcome::handled(
                        feature,
                        format!("Top bar work-area reservation set to {val}"),
                        DirtyFlags::DOCK | DirtyFlags::DISPLAYS,
                    )
                }
                "update_active_app" => {
                    self.topbar.content.active_app_title = arg.to_owned();
                    ActionOutcome::handled(
                        feature,
                        "Updated active app title in top bar",
                        DirtyFlags::DOCK,
                    )
                }
                _ => ActionOutcome::rejected(feature, format!("unknown command `{command}`")),
            },
            _ => ActionOutcome::Unhandled,
        }
    }
}

impl FeatureRuntime for ShellDockDomain {
    fn domain_name(&self) -> &'static str {
        "shell_dock"
    }

    fn owned_features(&self) -> &'static [FeatureId] {
        OWNED_FEATURES
    }

    fn handle_action(&mut self, action: &SuiteAction) -> ActionOutcome {
        match action {
            SuiteAction::OpenDockStack { stack_id } => {
                if !self.stacks.enabled {
                    return ActionOutcome::rejected(
                        FeatureId::F31DockStacks,
                        "Smart Dock Stacks feature is disabled",
                    );
                }
                if let Some(stack) = self.stacks.open_stack(stack_id) {
                    let count = stack.entries.len();
                    ActionOutcome::handled(
                        FeatureId::F31DockStacks,
                        format!("Opened dock stack `{stack_id}` ({count} items)"),
                        DirtyFlags::DOCK,
                    )
                } else {
                    ActionOutcome::rejected(
                        FeatureId::F31DockStacks,
                        format!("dock stack `{stack_id}` not found"),
                    )
                }
            }
            SuiteAction::OpenFeature { feature } if OWNED_FEATURES.contains(feature) => {
                match *feature {
                    FeatureId::F14MultiMonitorDocks => {
                        let count = self.multi_monitor.refresh_topology();
                        ActionOutcome::handled(
                            *feature,
                            format!("Multi-monitor dock topology ready ({count} displays)"),
                            DirtyFlags::DOCK | DirtyFlags::DISPLAYS,
                        )
                    }
                    FeatureId::F18DockBadges => ActionOutcome::handled(
                        *feature,
                        format!(
                            "Badges & Jump Lists active ({} badges, {} progress)",
                            self.badges.badges.active_count(),
                            self.badges.progress.active_count()
                        ),
                        DirtyFlags::DOCK,
                    ),
                    FeatureId::F31DockStacks => {
                        let _ = self.stacks.open_stack("downloads");
                        ActionOutcome::handled(
                            *feature,
                            format!("Dock Stacks ready ({} pinned stacks)", self.stacks.len()),
                            DirtyFlags::DOCK,
                        )
                    }
                    FeatureId::F47TopMenuBar => {
                        self.topbar.set_enabled(true);
                        ActionOutcome::handled(
                            *feature,
                            "Enabled Minimalist Top Menu Bar mode",
                            DirtyFlags::DOCK | DirtyFlags::CENTER_PILL | DirtyFlags::DISPLAYS,
                        )
                    }
                    _ => ActionOutcome::Unhandled,
                }
            }
            SuiteAction::ToggleFeature { feature } if OWNED_FEATURES.contains(feature) => {
                match *feature {
                    FeatureId::F14MultiMonitorDocks => {
                        self.multi_monitor.enabled = !self.multi_monitor.enabled;
                        ActionOutcome::handled(
                            *feature,
                            format!("Multi-monitor docks enabled={}", self.multi_monitor.enabled),
                            DirtyFlags::DOCK | DirtyFlags::DISPLAYS,
                        )
                    }
                    FeatureId::F18DockBadges => {
                        self.badges.enabled = !self.badges.enabled;
                        ActionOutcome::handled(
                            *feature,
                            format!("Dock badges enabled={}", self.badges.enabled),
                            DirtyFlags::DOCK,
                        )
                    }
                    FeatureId::F31DockStacks => {
                        self.stacks.enabled = !self.stacks.enabled;
                        if !self.stacks.enabled {
                            self.stacks.close_active();
                        }
                        ActionOutcome::handled(
                            *feature,
                            format!("Dock stacks enabled={}", self.stacks.enabled),
                            DirtyFlags::DOCK,
                        )
                    }
                    FeatureId::F47TopMenuBar => {
                        let on = self.topbar.toggle();
                        ActionOutcome::handled(
                            *feature,
                            format!("Top menu bar mode enabled={on}"),
                            DirtyFlags::DOCK | DirtyFlags::CENTER_PILL | DirtyFlags::DISPLAYS,
                        )
                    }
                    _ => ActionOutcome::Unhandled,
                }
            }
            SuiteAction::SetFeatureEnabled { feature, enabled }
                if OWNED_FEATURES.contains(feature) =>
            {
                match *feature {
                    FeatureId::F14MultiMonitorDocks => self.multi_monitor.enabled = *enabled,
                    FeatureId::F18DockBadges => self.badges.enabled = *enabled,
                    FeatureId::F31DockStacks => {
                        self.stacks.enabled = *enabled;
                        if !*enabled {
                            self.stacks.close_active();
                        }
                    }
                    FeatureId::F47TopMenuBar => self.topbar.set_enabled(*enabled),
                    _ => return ActionOutcome::Unhandled,
                }
                ActionOutcome::handled(
                    *feature,
                    format!("Set {} enabled={enabled}", feature.slug()),
                    DirtyFlags::DOCK | DirtyFlags::SUITE_CONFIG,
                )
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
        let mm_health = if !self.multi_monitor.enabled {
            FeatureHealth::disabled(FeatureId::F14MultiMonitorDocks, "Primary monitor only")
        } else {
            let n = self.multi_monitor.topology.monitors.len();
            if n > 0 {
                FeatureHealth::active(
                    FeatureId::F14MultiMonitorDocks,
                    format!("{n} displays discovered ({:?})", self.multi_monitor.mode),
                )
            } else {
                FeatureHealth::ready(
                    FeatureId::F14MultiMonitorDocks,
                    format!("Ready ({:?})", self.multi_monitor.mode),
                )
            }
        };

        let badge_health = if !self.badges.enabled {
            FeatureHealth::disabled(FeatureId::F18DockBadges, "Dock badges & underlays disabled")
        } else {
            let b_cnt = self.badges.badges.active_count();
            let p_cnt = self.badges.progress.active_count();
            if b_cnt > 0 || p_cnt > 0 {
                FeatureHealth::active(
                    FeatureId::F18DockBadges,
                    format!("{b_cnt} active badges, {p_cnt} progress underlays"),
                )
            } else {
                FeatureHealth::ready(
                    FeatureId::F18DockBadges,
                    "Badges, ITaskbarList3 underlays & Jump Lists ready",
                )
            }
        };

        let stacks_health = if !self.stacks.enabled {
            FeatureHealth::disabled(FeatureId::F31DockStacks, "Dock stacks disabled")
        } else if self.stacks.active_stack_id.is_some() {
            FeatureHealth::active(
                FeatureId::F31DockStacks,
                format!("{} pinned stacks (pop-out open)", self.stacks.len()),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F31DockStacks,
                format!("{} pinned stacks ready", self.stacks.len()),
            )
        };

        let topbar_health = if self.topbar.config.enabled {
            FeatureHealth::active(
                FeatureId::F47TopMenuBar,
                format!(
                    "Active ({:?}, {:.0} DIP, reserve_work_area={})",
                    self.topbar.config.style,
                    self.topbar.config.height_dip,
                    self.topbar.config.reserve_work_area
                ),
            )
        } else {
            FeatureHealth::disabled(FeatureId::F47TopMenuBar, "Opt-in top bar disabled")
        };

        vec![mm_health, badge_health, stacks_health, topbar_health]
    }
}

fn parse_progress_payload(raw: &str) -> Option<TaskbarProgressState> {
    let s = raw.trim().to_ascii_lowercase();
    if s == "none" || s == "clear" {
        return Some(TaskbarProgressState::NoProgress);
    }
    if s == "indeterminate" {
        return Some(TaskbarProgressState::Indeterminate);
    }
    let (kind, num) = s.split_once(':')?;
    let val = num.trim().parse::<f32>().ok()?;
    match kind.trim() {
        "normal" => Some(TaskbarProgressState::Normal { value: val }),
        "paused" => Some(TaskbarProgressState::Paused { value: val }),
        "error" => Some(TaskbarProgressState::Error { value: val }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suite::perf::{
        GamingYieldConfig, GamingYieldEngine, HardwareProfile, PerfTier, PowerState,
    };
    use crate::theme_studio::DockCompaction;
    use redesign::DockStyleMode;
    use std::fs;
    use std::time::Duration;

    const ALL_NINE_VIEWPORTS: [(&str, u32, u32, u32); 9] = [
        ("1280x720@100%", 1280, 720, 96),
        ("1366x768@100%", 1366, 768, 96),
        ("1920x1080@100%", 1920, 1080, 96),
        ("1920x1080@125%", 1920, 1080, 120),
        ("2560x1440@150%", 2560, 1440, 144),
        ("3440x1440@100% Ultrawide", 3440, 1440, 96),
        ("3840x2160@200%", 3840, 2160, 192),
        ("1080x1920@100% Portrait", 1080, 1920, 96),
        ("1080x1920@150% Portrait", 1080, 1920, 144),
    ];

    fn balanced_budget() -> AdaptiveBudget {
        let hw = HardwareProfile::from_metrics(8, 16_384, 60, PowerState::default());
        GamingYieldEngine::with_hardware(GamingYieldConfig::default(), hw).adaptive_budget()
    }

    fn gaming_yield_budget() -> AdaptiveBudget {
        let mut engine = GamingYieldEngine::with_hardware(
            GamingYieldConfig::default(),
            HardwareProfile::from_metrics(16, 32_768, 165, PowerState::default()),
        );
        engine.set_manual_override(Some(true), 1_000);
        engine.adaptive_budget()
    }

    fn low_spec_budget() -> AdaptiveBudget {
        let hw = HardwareProfile::from_metrics(
            4,
            8_192,
            60,
            PowerState {
                on_ac_power: false,
                battery_percent: Some(20),
                battery_saver: true,
            },
        );
        GamingYieldEngine::with_hardware(GamingYieldConfig::default(), hw).adaptive_budget()
    }

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "glint-{prefix}-{}-{:016x}",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn dock_redesign_zero_overflow_across_all_9_viewports_and_20_plus_icon_stress() {
        let budgets = [balanced_budget(), low_spec_budget(), gaming_yield_budget()];
        for (label, w, h, dpi) in ALL_NINE_VIEWPORTS {
            let metrics = ResponsiveMetrics::for_viewport(w, h, dpi);
            for family in MaterialFamily::ALL {
                let mut tokens = family.default_tokens();
                for dock_scale in [0.85f32, 1.0, 1.35] {
                    tokens.optics.dock_scale = dock_scale;
                    tokens.optics.dock_spacing = if dock_scale > 1.2 { 18.0 } else { 9.0 };
                    for style in [
                        DockStyleMode::FullSegmented,
                        DockStyleMode::PureAppLauncher,
                        DockStyleMode::MinimalSide,
                    ] {
                        for app_count in [0usize, 6, 12, 20, 32] {
                            let budget = budgets[app_count % budgets.len()];
                            let top_reserve = if style == DockStyleMode::PureAppLauncher {
                                28.0
                            } else {
                                0.0
                            };
                            let layout = DockRedesignLayout::compute(
                                &metrics,
                                &tokens,
                                &budget,
                                style,
                                app_count,
                                top_reserve,
                            );
                            assert!(
                                layout.satisfies_invariants(),
                                "dock invariant violated on {label} family={family:?} scale={dock_scale} style={style:?} apps={app_count}: bb={:?}, vp={}x{}",
                                layout.bounding_box,
                                layout.viewport_w,
                                layout.viewport_h
                            );
                            assert!(
                                layout.bounding_box.w
                                    <= layout.viewport_w - 2.0 * layout.safe_margin_x + 0.1,
                                "dock overflowed monitor width on {label} with {app_count} apps"
                            );
                            assert!(layout.icon_size >= 20.0 - 0.01);
                            assert_eq!(layout.icon_slots.len(), layout.visible_slots);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn hover_arch_liquid_prism_and_d2d_capsule_geometry() {
        let tokens = MaterialFamily::LiquidGlass.default_tokens();
        let balanced = balanced_budget();
        let yielded = gaming_yield_budget();

        // Hover arch peaks at crown center with zero slope and symmetric drop-off.
        let crown = redesign::HoverArchCrown {
            center_x: 160.0,
            roundness: 0.2,
            scale: 1.0,
        };
        let (peak_y, peak_slope) = redesign::eval_hover_arch(160.0, crown);
        assert!(peak_y < -6.0 && peak_slope.abs() < 1e-4);
        let (left_y, _) = redesign::eval_hover_arch(145.0, crown);
        let (right_y, _) = redesign::eval_hover_arch(175.0, crown);
        assert!((left_y - right_y).abs() < 1e-4);
        assert_eq!(redesign::eval_hover_arch(240.0, crown), (0.0, 0.0));

        // Sweep between two crowns maintains continuous lift through the midpoint.
        let to = redesign::HoverArchCrown {
            center_x: 192.0,
            roundness: 0.5,
            scale: 1.0,
        };
        let (mid_y, _) = redesign::eval_hover_arch_sweep(176.0, crown, to, 0.5);
        assert!(mid_y < -5.0);

        // Liquid Prism velocity stretch expands ellipse along fast cursor sweep, and disables on yield.
        let cap = crate::paint::b(100.0, 700.0, 420.0, 42.0);
        let calm =
            redesign::compute_liquid_prism_glow(cap, (210.0, 21.0), (0.0, 0.0), &tokens, &balanced);
        let fast = redesign::compute_liquid_prism_glow(
            cap,
            (210.0, 21.0),
            (16.0, -4.0),
            &tokens,
            &balanced,
        );
        assert!(calm.visible && fast.visible);
        assert!(fast.radius_x > calm.radius_x);
        assert!(fast.origin_offset_x < 0.0);

        let off =
            redesign::compute_liquid_prism_glow(cap, (210.0, 21.0), (16.0, 0.0), &tokens, &yielded);
        assert!(!off.visible && off.opacity == 0.0);

        // Specular rim disables blur during gaming auto-yield and respects OLED pure black.
        let rim_normal = redesign::SpecularRimSpec::for_capsule(cap, &tokens, 1.5, &balanced);
        let rim_yield = redesign::SpecularRimSpec::for_capsule(cap, &tokens, 1.5, &yielded);
        assert!(rim_normal.effective_blur_sigma > 0.0);
        assert_eq!(rim_yield.effective_blur_sigma, 0.0);

        // Magnetic hover pose boosts hovered slot highest and pushes neighbors symmetrically outward.
        let metrics = ResponsiveMetrics::for_viewport(1920, 1080, 96);
        let layout = DockRedesignLayout::compute(
            &metrics,
            &tokens,
            &balanced,
            DockStyleMode::FullSegmented,
            10,
            0.0,
        );
        let center_slot = &layout.icon_slots[5];
        let left_slot = &layout.icon_slots[4];
        let right_slot = &layout.icon_slots[6];
        let hx = center_slot.icon_rect.x + center_slot.icon_rect.w * 0.5;
        let pose_c =
            redesign::compute_magnetic_icon_pose(center_slot, Some(hx), &tokens, &balanced);
        let pose_l = redesign::compute_magnetic_icon_pose(left_slot, Some(hx), &tokens, &balanced);
        let pose_r = redesign::compute_magnetic_icon_pose(right_slot, Some(hx), &tokens, &balanced);
        assert!(pose_c.scale > pose_l.scale && pose_l.scale > 1.0);
        assert!(pose_l.shift_x < 0.0 && pose_r.shift_x > 0.0);

        // Real Direct2D ID2D1Factory path construction with active hover crown.
        unsafe {
            use windows::Win32::Graphics::Direct2D::{
                D2D1CreateFactory, ID2D1Factory, D2D1_FACTORY_TYPE_SINGLE_THREADED,
            };
            let factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).unwrap();
            let geom = redesign::build_capsule_d2d_geometry(
                &factory,
                cap,
                rim_normal.corner_radius,
                Some(crown),
            )
            .unwrap();
            let bounds = geom.GetBounds(None).unwrap();
            assert!(bounds.top < -5.0, "hover crown must arch above y=0");
            assert!((bounds.right - cap.w).abs() < 0.5);
        }
    }

    #[test]
    fn multi_monitor_live_enumeration_partitioning_and_expose_cross_drop() {
        // 1. Real Win32 monitor enumeration on the host machine.
        let live = multi_monitor::MonitorTopology::discover_live();
        assert!(
            !live.monitors.is_empty(),
            "EnumDisplayMonitors must discover at least 1 active display"
        );
        for mon in &live.monitors {
            assert!(mon.bounds.width() > 0 && mon.bounds.height() > 0);
            assert!(mon.dpi >= 96);
            assert!(mon.hmonitor != 0);
        }
        assert_ne!(multi_monitor::monitor_handle_at_point(0, 0), 0);

        // 2. Deterministic mixed-DPI 3-monitor workstation topology (negative left + 4K primary + portrait right).
        let topo = multi_monitor::MonitorTopology::from_descriptors(vec![
            multi_monitor::MonitorDescriptor {
                id: "mon-primary-4k".into(),
                device_name: r"\\.\DISPLAY1".into(),
                friendly_name: "LG UltraGear 4K".into(),
                hmonitor: 101,
                bounds: multi_monitor::RectPx::new(0, 0, 3840, 2160),
                work: multi_monitor::RectPx::new(0, 0, 3840, 2100),
                dpi: 192,
                hz: 144,
                primary: true,
            },
            multi_monitor::MonitorDescriptor {
                id: "mon-left-1080".into(),
                device_name: r"\\.\DISPLAY2".into(),
                friendly_name: "Dell 1080p".into(),
                hmonitor: 202,
                bounds: multi_monitor::RectPx::new(-1920, 0, 0, 1080),
                work: multi_monitor::RectPx::new(-1920, 0, 0, 1040),
                dpi: 96,
                hz: 60,
                primary: false,
            },
            multi_monitor::MonitorDescriptor {
                id: "mon-right-portrait".into(),
                device_name: r"\\.\DISPLAY3".into(),
                friendly_name: "Side Portrait".into(),
                hmonitor: 303,
                bounds: multi_monitor::RectPx::new(3840, 0, 4920, 1920),
                work: multi_monitor::RectPx::new(3840, 0, 4920, 1880),
                dpi: 144,
                hz: 120,
                primary: false,
            },
        ]);

        let windows = vec![
            TrackedWindow {
                hwnd: 1,
                title: "VS Code".into(),
                app_id: "code".into(),
                hmonitor: 101,
                rect_px: multi_monitor::RectPx::new(100, 100, 2000, 1400),
                minimized: false,
                desktop_index: 0,
            },
            TrackedWindow {
                hwnd: 2,
                title: "Discord".into(),
                app_id: "discord".into(),
                hmonitor: 202,
                rect_px: multi_monitor::RectPx::new(-1800, 80, -200, 980),
                minimized: false,
                desktop_index: 0,
            },
            TrackedWindow {
                hwnd: 3,
                title: "Terminal".into(),
                app_id: "windowsterminal".into(),
                hmonitor: 303,
                rect_px: multi_monitor::RectPx::new(3900, 100, 4800, 1600),
                minimized: false,
                desktop_index: 1,
            },
        ];

        let mut mgr = MultiMonitorManager::const_new();
        mgr.set_topology(topo.clone());
        let tokens = MaterialFamily::NightfallObsidian.default_tokens();
        let budget = balanced_budget();

        // MirrorAll places all 3 windows on every monitor.
        mgr.mode = MultiMonitorWindowMode::MirrorAll;
        let mirror_parts = mgr.partition_windows(&windows);
        assert_eq!(mirror_parts["mon-primary-4k"].len(), 3);
        assert_eq!(mirror_parts["mon-left-1080"].len(), 3);
        assert_eq!(mirror_parts["mon-right-portrait"].len(), 3);

        // PerMonitorOnly isolates each window strictly to its monitor.
        mgr.mode = MultiMonitorWindowMode::PerMonitorOnly;
        let isolated = mgr.partition_windows(&windows);
        assert_eq!(isolated["mon-primary-4k"].len(), 1);
        assert_eq!(isolated["mon-primary-4k"][0].hwnd, 1);
        assert_eq!(isolated["mon-left-1080"][0].hwnd, 2);
        assert_eq!(isolated["mon-right-portrait"][0].hwnd, 3);

        // PrimaryFullSideMinimal assigns FullSegmented on Primary and MinimalSide on secondary/portrait.
        mgr.mode = MultiMonitorWindowMode::PrimaryFullSideMinimal;
        let specs = mgr.build_surface_specs(&tokens, &budget, 12, &windows, false, 0.0);
        assert_eq!(specs.len(), 3);
        for spec in &specs {
            assert!(spec.layout.satisfies_invariants(), "{}", spec.monitor_id);
            if spec.primary {
                assert_eq!(spec.style, DockStyleMode::FullSegmented);
            } else {
                assert_eq!(spec.style, DockStyleMode::MinimalSide);
            }
            assert!(spec.surface_rect_px.left >= spec.monitor_bounds_px.left);
            assert!(spec.surface_rect_px.right <= spec.monitor_bounds_px.right);
            assert_eq!(spec.surface_rect_px.bottom, spec.monitor_bounds_px.bottom);
        }

        // Per-monitor Exposé projection & cross-monitor drag drop resolution.
        let desktops = vec!["Coding".into(), "Comms".into()];
        let projections = mgr.project_expose(&windows, &desktops, 72.0);
        assert_eq!(projections.len(), 3);
        let right_proj = projections
            .iter()
            .find(|p| p.monitor_id == "mon-right-portrait")
            .unwrap();
        assert_eq!(right_proj.cards.len(), 1);
        assert_eq!(right_proj.cards[0].hwnd, 3);
        assert_eq!(right_proj.desktop_zones.len(), 2);

        // Dropping onto Desktop 2's chip on the Portrait right monitor resolves cleanly.
        let chip = &right_proj.desktop_zones[1].rect_px;
        let drop = MultiMonitorManager::resolve_cross_monitor_drop(
            &projections,
            (chip.left + chip.right) / 2,
            (chip.top + chip.bottom) / 2,
        )
        .unwrap();
        assert_eq!(drop.monitor_id, "mon-right-portrait");
        assert_eq!(drop.desktop_index, Some(1));

        // Window clamping when moving a huge 4K window onto the 1080p left monitor.
        let clamped = multi_monitor::compute_clamped_window_rect(
            multi_monitor::RectPx::new(0, 0, 3000, 1800),
            topo.by_id("mon-left-1080").unwrap().work,
        );
        assert!(clamped.left >= -1920 && clamped.right <= 0);
        assert!(clamped.top >= 0 && clamped.bottom <= 1040);
    }

    #[test]
    fn badges_springs_progress_underlays_and_jump_list_binary_parsers() {
        let tokens = MaterialFamily::NightfallObsidian.default_tokens();
        let balanced = balanced_budget();
        let low_spec = low_spec_budget();

        // 1. Badges & underdamped spring entrance envelope.
        let mut tracker = badges::BadgeTracker::const_new();
        tracker.set_badge("Discord.Desktop", BadgeKind::Count { count: 142 }, 100);
        let state = tracker.get("discord.desktop").unwrap();
        assert_eq!(state.badge.display_text().as_deref(), Some("99+"));
        let mut saw_overshoot = false;
        for _ in 0..120 {
            tracker.tick(1.0 / 60.0, &balanced);
            if let Some(s) = tracker.get("discord.desktop") {
                if s.spring.scale > 1.01 {
                    saw_overshoot = true;
                }
            }
        }
        assert!(
            saw_overshoot,
            "spring entrance should overshoot slightly before settling"
        );
        let settled = tracker.get("discord.desktop").unwrap();
        assert!((settled.spring.scale - 1.0).abs() < 0.01);

        let icon = crate::paint::b(100.0, 10.0, 28.0, 28.0);
        let badge_vis =
            badges::BadgeVisualSpec::compute(icon, &settled.badge, settled.spring.scale, &tokens)
                .unwrap();
        assert!(!badge_vis.is_dot);
        assert_eq!(badge_vis.fill_argb, tokens.palette.accent_danger);

        // Low-spec (animations_enabled == false) snaps immediately to target.
        tracker.set_badge("Slack", BadgeKind::Dot, 200);
        tracker.tick(0.016, &low_spec);
        assert_eq!(tracker.get("slack").unwrap().spring.scale, 1.0);

        // 2. Live ITaskbarList3 progress underlay states & color mapping.
        let mut prog = badges::ProgressTracker::const_new();
        prog.set_progress("chrome", TaskbarProgressState::Normal { value: 0.65 });
        prog.set_progress("cargo", TaskbarProgressState::Paused { value: 0.40 });
        prog.set_progress("installer", TaskbarProgressState::Error { value: 0.85 });
        prog.set_progress("sync", TaskbarProgressState::Indeterminate);
        for _ in 0..45 {
            prog.tick(1.0 / 60.0, &balanced);
        }
        let cell = crate::paint::b(100.0, 6.0, 32.0, 28.0);
        let g_norm = prog
            .get("chrome")
            .unwrap()
            .geometry(cell, 40.0, &tokens)
            .unwrap();
        let g_pause = prog
            .get("cargo")
            .unwrap()
            .geometry(cell, 40.0, &tokens)
            .unwrap();
        let g_err = prog
            .get("installer")
            .unwrap()
            .geometry(cell, 40.0, &tokens)
            .unwrap();
        let g_ind = prog
            .get("sync")
            .unwrap()
            .geometry(cell, 40.0, &tokens)
            .unwrap();
        assert_eq!(g_norm.fill_argb, tokens.palette.accent_primary);
        assert_eq!(g_pause.fill_argb, tokens.palette.accent_warm);
        assert_eq!(g_err.fill_argb, tokens.palette.accent_danger);
        assert!(g_ind.indeterminate);
        assert!(g_norm.fill_rect.w > g_norm.track_rect.w * 0.55);

        // Round-trip Win32 TBPFLAG mapping.
        let flag = TaskbarProgressState::Paused { value: 0.5 }.to_win32_flag();
        let rt = TaskbarProgressState::from_win32(flag, 50, 100);
        assert_eq!(rt, TaskbarProgressState::Paused { value: 0.5 });

        // 3. Windows AppID CRC-64 & synthetic MS-SHLLINK (.lnk) + DestList v4 binary parsing.
        let fname = badges::automatic_destinations_filename("Microsoft.VisualStudioCode");
        assert!(fname.ends_with(".automaticDestinations-ms"));
        assert_eq!(fname.len(), 16 + ".automaticDestinations-ms".len());
        assert_eq!(
            badges::windows_appid_crc64("code.exe"),
            badges::windows_appid_crc64("CODE.EXE")
        );

        // Build valid synthetic MS-SHLLINK (.lnk) payload with LinkInfo LocalBasePath + Unicode StringData.
        let lnk_bytes = build_synthetic_lnk(
            r"C:\Projects\Glint\Cargo.toml",
            "--release",
            "Glint Workspace",
        );
        let parsed = badges::parse_lnk_bytes(&lnk_bytes).expect("must parse synthetic .lnk");
        assert_eq!(parsed.target_path, r"C:\Projects\Glint\Cargo.toml");
        assert_eq!(parsed.arguments, "--release");
        assert_eq!(parsed.description, "Glint Workspace");

        // Build valid synthetic Win10/11 DestList v4 stream (1 pinned + 1 recent entry).
        let dest_stream = build_synthetic_dest_list_v4(&[
            (1, Some(0), r"C:\Projects\Glint"),
            (2, None, r"C:\Projects\README.md"),
        ]);
        let dl_entries = badges::parse_dest_list_stream(&dest_stream);
        assert_eq!(dl_entries.len(), 2);
        assert_eq!(dl_entries[0].entry_id, 1);
        assert_eq!(dl_entries[0].pinned_slot, Some(0));
        assert_eq!(dl_entries[0].path, r"C:\Projects\Glint");
        assert_eq!(dl_entries[1].pinned_slot, None);

        // 4. JumpListStore pin/unpin + Recent .lnk directory scan + responsive popover layout.
        let recent_dir = unique_temp_dir("recent-lnk");
        fs::write(recent_dir.join("Glint.lnk"), &lnk_bytes).unwrap();
        let mut store = badges::JumpListStore::const_new();
        store.pin_destination("code", "Pinned Glint", r"C:\Projects\Glint");
        let menu = store.build_menu(
            "code",
            "Visual Studio Code",
            true,
            true,
            Some(&recent_dir),
            Some(&recent_dir),
        );
        assert_eq!(menu.pinned_destinations.len(), 1);
        assert!(menu
            .recent_destinations
            .iter()
            .any(|d| d.path.contains("Cargo.toml")));
        assert!(menu.tasks.iter().any(|t| t.label == "Quit All Windows"));

        for (label, w, h, dpi) in ALL_NINE_VIEWPORTS {
            let m = ResponsiveMetrics::for_viewport(w, h, dpi);
            let pop = badges::JumpListPopoverLayout::compute(&m, m.viewport_w * 0.5, &menu);
            assert!(
                m.is_non_overlapping(pop.panel),
                "Jump List popover overlapped dock or clipped on {label}: {:?}",
                pop.panel
            );
        }

        // Safe smoke probe of real Windows AutomaticDestinations directory (must never panic).
        let real_auto_dir = badges::automatic_destinations_dir();
        if let Ok(rd) = fs::read_dir(&real_auto_dir) {
            for entry in rd.flatten().take(3) {
                if entry
                    .path()
                    .extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("automaticDestinations-ms"))
                {
                    let _ = badges::read_automatic_destinations_file(&entry.path());
                }
            }
        }

        let _ = fs::remove_dir_all(&recent_dir);
    }

    #[test]
    fn dock_stacks_enumeration_grid_list_layouts_drag_drop_and_live_watcher() {
        let root = unique_temp_dir("stacks");
        let stack_dir = root.join("Downloads");
        let ext_dir = root.join("External");
        fs::create_dir_all(&stack_dir).unwrap();
        fs::create_dir_all(&ext_dir).unwrap();

        fs::write(stack_dir.join("alpha.txt"), b"hello").unwrap();
        std::thread::sleep(Duration::from_millis(20));
        fs::write(stack_dir.join("design.png"), vec![0u8; 4096]).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        fs::write(stack_dir.join("main.rs"), b"fn main() {}").unwrap();

        let mut mgr = DockStacksManager::const_new();
        mgr.add_folder_stack("downloads", "Downloads", stack_dir.clone());
        mgr.add_app_group(
            "dev",
            "Dev Tools",
            SmartGroupPreset::Dev,
            vec![
                SmartAppRef {
                    app_id: "code".into(),
                    display_name: "VS Code".into(),
                    launch_target: "code.exe".into(),
                },
                SmartAppRef {
                    app_id: "wt".into(),
                    display_name: "Windows Terminal".into(),
                    launch_target: "wt.exe".into(),
                },
            ],
        );

        // NewestFirst puts main.rs first in raw order, and bottom-most in List presentation order.
        let s = mgr.get("downloads").unwrap();
        assert_eq!(s.entries.len(), 3);
        assert_eq!(s.entries[0].name, "main.rs");
        assert_eq!(s.entries[0].kind, stacks::StackItemKind::Code);

        mgr.set_view_mode("downloads", StackViewMode::List);
        let list_order = mgr.get("downloads").unwrap().presentation_entries();
        assert_eq!(list_order.last().unwrap().name, "main.rs");

        // Sort by SizeDesc puts 4096-byte design.png first.
        mgr.set_sort_order("downloads", StackSortOrder::SizeDesc);
        assert_eq!(mgr.get("downloads").unwrap().entries[0].name, "design.png");

        // Responsive Grid (4x3) and List layouts never clip or overlap dock across all 9 viewports.
        for mode in [StackViewMode::Grid, StackViewMode::List] {
            mgr.set_view_mode("downloads", mode);
            mgr.open_stack("downloads");
            for (label, w, h, dpi) in ALL_NINE_VIEWPORTS {
                let metrics = ResponsiveMetrics::for_viewport(w, h, dpi);
                let pop = mgr
                    .active_layout(&metrics, metrics.viewport_w * 0.65)
                    .unwrap();
                assert!(
                    metrics.is_non_overlapping(pop.panel),
                    "Stack {mode:?} overlapped dock on {label}: {:?}",
                    pop.panel
                );
                assert!(!pop.slots.is_empty());
                let first = &pop.slots[0].rect;
                assert_eq!(
                    pop.hit_test(first.x + 4.0, first.y + 4.0),
                    stacks::StackHit::Item(pop.slots[0].entry_index)
                );
            }
        }

        // CF_HDROP drag-out payload verification.
        let drag_paths = mgr.get("downloads").unwrap().drag_out_paths(&[0, 1]);
        assert_eq!(drag_paths.len(), 2);
        let hdrop = stacks::build_cf_hdrop_payload(&drag_paths);
        assert_eq!(u32::from_le_bytes(hdrop[0..4].try_into().unwrap()), 20);
        assert_eq!(i32::from_le_bytes(hdrop[16..20].try_into().unwrap()), 1); // fWide == 1
        assert!(hdrop.ends_with(&[0, 0, 0, 0])); // double-null UTF-16

        // Drop-to-Copy with collision-free naming + Drop-to-Move.
        let drop_src = ext_dir.join("design.png");
        fs::write(&drop_src, b"new-image").unwrap();
        let copy_res = mgr
            .get_mut("downloads")
            .unwrap()
            .drop_files(std::slice::from_ref(&drop_src), stacks::DropFileOp::Copy)
            .unwrap();
        assert_eq!(copy_res.transferred.len(), 1);
        assert!(copy_res.transferred[0]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains("design (1).png"));
        assert!(drop_src.exists());

        let move_src = ext_dir.join("notes.md");
        fs::write(&move_src, b"# notes").unwrap();
        let move_res = mgr
            .get_mut("downloads")
            .unwrap()
            .drop_files(std::slice::from_ref(&move_src), stacks::DropFileOp::Move)
            .unwrap();
        assert_eq!(move_res.transferred.len(), 1);
        assert!(!move_src.exists());
        assert!(stack_dir.join("notes.md").exists());

        // Real Win32 ReadDirectoryChangesW watcher + fast poll_delta.
        let watcher = stacks::DirectoryChangeWatcher::start(&stack_dir).unwrap();
        let seq_before = watcher.change_seq();
        // The very first write after start returns must be observable.
        fs::write(stack_dir.join("live_watch_trigger.txt"), b"ping").unwrap();
        let mut noticed = false;
        for _ in 0..40 {
            if watcher.change_seq() > seq_before {
                noticed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            noticed,
            "ReadDirectoryChangesW must detect newly created file"
        );
        watcher.stop();

        let changed = mgr.poll_all_deltas();
        assert!(changed.contains(&"downloads".to_owned()));
        assert!(mgr.poll_all_deltas().is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn top_menu_bar_opt_in_layout_appbar_reservation_and_dock_split() {
        let mut mgr = TopBarManager::const_new();
        assert!(!mgr.config.enabled, "Feature #47 must be strictly opt-in");
        let tokens = MaterialFamily::NightfallObsidian.default_tokens();
        let budget = balanced_budget();

        let std_metrics = ResponsiveMetrics::for_viewport(1920, 1080, 96);
        assert!(mgr.layout_for(&std_metrics, &tokens, &budget).is_none());
        let split_off = mgr.split_for(&std_metrics);
        assert!(!split_off.top_bar_active);
        assert_eq!(split_off.bottom_dock_style, DockStyleMode::FullSegmented);

        // Enable Top Menu Bar and verify both styles across all 9 viewports.
        mgr.set_enabled(true);
        for style in [TopBarStyle::FullWidthStrip, TopBarStyle::FloatingIslands] {
            mgr.config.style = style;
            for (label, w, h, dpi) in ALL_NINE_VIEWPORTS {
                let metrics = ResponsiveMetrics::for_viewport(w, h, dpi);
                let layout = mgr.layout_for(&metrics, &tokens, &budget).unwrap();
                assert!(
                    layout.satisfies_invariants(),
                    "TopBar invariant failed on {label} ({style:?}): left={:?} center={:?} right={:?}",
                    layout.left_zone,
                    layout.center_notch,
                    layout.right_zone
                );
                assert_eq!(
                    layout.hit_test(layout.center_notch.x + 8.0, layout.center_notch.y + 8.0),
                    topbar::TopBarHit::CenterNotch
                );
                assert_eq!(
                    layout.hit_test(layout.clock_slot.x + 4.0, layout.clock_slot.y + 8.0),
                    topbar::TopBarHit::Clock
                );

                // Verify ShellBarSplit pairs TopBar with PureAppLauncher bottom dock & zero overlap.
                let split = mgr.split_for(&metrics);
                assert_eq!(split.bottom_dock_style, DockStyleMode::PureAppLauncher);
                let adjusted = split.adjusted_metrics(metrics);
                assert!(adjusted.safe_margin_top >= layout.total_reserved_top_dip);
                let dock = DockRedesignLayout::compute(
                    &metrics,
                    &tokens,
                    &budget,
                    split.bottom_dock_style,
                    18,
                    split.top_reserved_dip,
                );
                assert!(dock.satisfies_invariants());
                assert!(dock.capsule(redesign::DockPillKind::Clock).is_none());
                assert!(dock.capsule(redesign::DockPillKind::Apps).is_some());
            }
        }

        // Verify SHAppBarMessage work-area reservation math across DPIs.
        let bounds_4k = multi_monitor::RectPx::new(0, 0, 3840, 2160);
        let work_4k = multi_monitor::RectPx::new(0, 0, 3840, 2100);
        let res = topbar::AppBarReservationGeometry::compute(bounds_4k, work_4k, 192, 28.0, true);
        assert_eq!(res.bar_rect_px, multi_monitor::RectPx::new(0, 0, 3840, 56));
        assert_eq!(res.reserved_top_px, 56);
        assert_eq!(res.effective_work_area_px.top, 56);
    }

    #[test]
    fn shell_dock_domain_feature_runtime_wiring_and_health_contract() {
        let mut domain = ShellDockDomain::default();
        assert_eq!(domain.domain_name(), "shell_dock");
        assert_eq!(domain.owned_features().len(), 4);
        assert_eq!(domain.health_report().len(), domain.owned_features().len());
        assert_eq!(
            domain.handle_action(&SuiteAction::ToggleMicMute),
            ActionOutcome::Unhandled
        );

        // Toggle Top Menu Bar #47 on and verify health transitions from Disabled -> Active.
        let toggle = domain.handle_action(&SuiteAction::ToggleFeature {
            feature: FeatureId::F47TopMenuBar,
        });
        assert!(toggle.is_handled());
        let health = domain.health_report();
        assert_eq!(health.len(), 4);
        assert_eq!(
            health
                .iter()
                .find(|h| h.feature == FeatureId::F47TopMenuBar)
                .unwrap()
                .status,
            crate::suite::DomainStatus::Active
        );

        // Exercise Custom commands for #14, #18, #31, #47.
        assert!(domain
            .handle_action(&SuiteAction::Custom {
                feature: FeatureId::F14MultiMonitorDocks,
                command: "set_mode".into(),
                payload: Some("primary_full_side_minimal".into()),
            })
            .is_handled());
        assert_eq!(
            domain.multi_monitor.mode,
            MultiMonitorWindowMode::PrimaryFullSideMinimal
        );

        assert!(domain
            .handle_action(&SuiteAction::Custom {
                feature: FeatureId::F18DockBadges,
                command: "set_badge".into(),
                payload: Some("discord=5".into()),
            })
            .is_handled());
        assert!(domain
            .handle_action(&SuiteAction::Custom {
                feature: FeatureId::F18DockBadges,
                command: "set_progress".into(),
                payload: Some("chrome=normal:0.75".into()),
            })
            .is_handled());
        assert_eq!(domain.badges.badges.active_count(), 1);
        assert_eq!(domain.badges.progress.active_count(), 1);

        let dir = unique_temp_dir("domain-stack");
        let add = domain.handle_action(&SuiteAction::Custom {
            feature: FeatureId::F31DockStacks,
            command: "add_folder".into(),
            payload: Some(format!("projects|Projects|{}", dir.display())),
        });
        assert!(add.is_handled());
        assert!(domain
            .handle_action(&SuiteAction::OpenDockStack {
                stack_id: "projects".into(),
            })
            .is_handled());

        // Verify primary layout uses PureAppLauncher since F47TopMenuBar was toggled on.
        let metrics = ResponsiveMetrics::for_viewport(1920, 1080, 96);
        let (dock, top, split) =
            domain.compute_primary_dock_layout(&metrics, &balanced_budget(), 14);
        assert!(split.top_bar_active);
        assert!(top.is_some());
        assert_eq!(dock.style, DockStyleMode::PureAppLauncher);
        assert!(dock.satisfies_invariants());

        let _ = fs::remove_dir_all(&dir);
    }

    // Synthetic MS-SHLLINK builder for pure-Rust parser unit testing.
    fn build_synthetic_lnk(local_path: &str, args: &str, desc: &str) -> Vec<u8> {
        let mut buf = vec![0u8; 0x4C];
        buf[0..4].copy_from_slice(&0x4Cu32.to_le_bytes());
        buf[4..20].copy_from_slice(&[
            0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x46,
        ]);
        // HasLinkInfo (1<<1) | HasName (1<<2) | HasArguments (1<<5) | IsUnicode (1<<7)
        let flags: u32 = (1 << 1) | (1 << 2) | (1 << 5) | (1 << 7);
        buf[20..24].copy_from_slice(&flags.to_le_bytes());

        // LinkInfo block with ANSI LocalBasePath
        let header_size = 28u32;
        let path_bytes = [local_path.as_bytes(), &[0]].concat();
        let li_size = header_size + path_bytes.len() as u32;
        buf.extend_from_slice(&li_size.to_le_bytes());
        buf.extend_from_slice(&header_size.to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes()); // VolumeIDAndLocalBasePath
        buf.extend_from_slice(&0u32.to_le_bytes()); // VolumeIDOffset
        buf.extend_from_slice(&header_size.to_le_bytes()); // LocalBasePathOffset
        buf.extend_from_slice(&0u32.to_le_bytes()); // CommonNetworkRelativeLinkOffset
        buf.extend_from_slice(&0u32.to_le_bytes()); // CommonPathSuffixOffset
        buf.extend_from_slice(&path_bytes);

        // StringData: NAME_STRING then COMMAND_LINE_ARGUMENTS (Unicode)
        for s in [desc, args] {
            let units: Vec<u16> = s.encode_utf16().collect();
            buf.extend_from_slice(&(units.len() as u16).to_le_bytes());
            for u in units {
                buf.extend_from_slice(&u.to_le_bytes());
            }
        }
        buf
    }

    // Synthetic Win10/11 DestList v4 binary stream builder for unit testing.
    fn build_synthetic_dest_list_v4(items: &[(u64, Option<u32>, &str)]) -> Vec<u8> {
        let mut buf = vec![0u8; 32];
        buf[0..4].copy_from_slice(&4u32.to_le_bytes()); // version 4
        buf[4..8].copy_from_slice(&(items.len() as u32).to_le_bytes());
        let pinned = items.iter().filter(|i| i.1.is_some()).count() as u32;
        buf[8..12].copy_from_slice(&pinned.to_le_bytes());
        for &(id, pin, path) in items {
            let mut fixed = vec![0u8; 128];
            fixed[88..96].copy_from_slice(&id.to_le_bytes());
            fixed[104..112].copy_from_slice(&133_500_000_000_000_000u64.to_le_bytes());
            let pin_val: i32 = pin.map_or(-1, |p| p as i32);
            fixed[112..116].copy_from_slice(&pin_val.to_le_bytes());
            buf.extend_from_slice(&fixed);
            let units: Vec<u16> = path.encode_utf16().collect();
            buf.extend_from_slice(&(units.len() as u16).to_le_bytes());
            for u in units {
                buf.extend_from_slice(&u.to_le_bytes());
            }
            buf.extend_from_slice(&0u32.to_le_bytes()); // 4-byte v4 trailer
        }
        buf
    }

    #[test]
    fn perf_tier_import_coverage_sanity() {
        assert_eq!(balanced_budget().tier, PerfTier::Balanced);
        assert_eq!(
            ResponsiveMetrics::for_viewport(1080, 1920, 96).compaction,
            DockCompaction::SplitStacked
        );
    }
}
