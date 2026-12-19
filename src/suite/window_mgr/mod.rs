#![allow(dead_code)] // Consumed across Wave 1–4 suite integration & command palette dispatch.
//! Glint 1.0 Window Manager & Exposé 2.0 Domain (`#4`, `#16`, `#17`, `#30`).
//!
//! Submodules:
//! - `tiling`: Feature #4 Smart Window Tiling, Visual Snap Zones & Context Workspace Profiles.
//! - `expose_v2`: Feature #16 Exposé 2.0 (Drag-to-Desktop, Inline Rename/Close & App Grouping).
//! - `alt_tab`: Feature #17 Native Fast `Alt+Tab` Glass Switcher & Same-App `Alt+\`` Cycling.
//! - `window_pin`: Feature #30 Window Pinning (`Always on Top`), Opacity Wheel & DWM Region PiP.

pub mod alt_tab;
pub mod expose_v2;
pub mod tiling;
pub mod window_pin;

use crate::{
    screens,
    suite::{
        bus::DirtyFlags, ActionOutcome, FeatureHealth, FeatureId, FeatureRuntime, SuiteAction,
    },
    theme_studio::ResponsiveMetrics,
};
use std::{
    ffi::c_void,
    time::{SystemTime, UNIX_EPOCH},
};
use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
};

#[allow(unused_imports)]
pub use alt_tab::{
    AltTabCardSlot, AltTabScope, AltTabSession, AltTabStripLayout, AltTabSwitcher, AltTabWindow,
    CommitOutcome, CycleMode, CycleStepResult, DwmThumbProjection, ForegroundMruHook,
    InlineActionOutcome, InlineWindowAction, MruWindowRing,
};
#[allow(unused_imports)]
pub use expose_v2::{
    AppClusterSlot, CardDragPhysics, CardFlightAnimation, DesktopCloseOutcome, DesktopMoveResult,
    DesktopPillSlot, DesktopRenameSession, DragReleaseOutcome, DropTarget, ExposeCardSlot,
    ExposeDesktopState, ExposeDragFrame, ExposeError, ExposeFilterMatch, ExposeLayoutMode,
    ExposeV2Layout, ExposeV2Manager, ExposeWindowItem, VirtualDesktopRecord,
};
#[allow(unused_imports)]
pub use tiling::{
    LayoutPreset, MonitorCanvas, NormalizedZone, OpenWindowRef, PixelRect, PlacementOutcome,
    ProfileActivationPlan, ResolvedZone, ShadowInsets, SnapDragHook, SnapOverlayController,
    SnapOverlayFrame, SnapTrigger, SpringRect, SpringScalar, TilingError, TilingManager,
    WindowPlacementRequest, WorkspaceProfile, WorkspaceProfileStore, ZoneLayout,
    ZoneWindowAssignment,
};
#[allow(unused_imports)]
pub use window_pin::{
    HaloFrameSpec, LiveDwmRegionPip, PinnedWindowRecord, RegionPipSelection, RegionPipSession,
    ResizeAnchor, WindowPinManager,
};

pub const OWNED_FEATURES: &[FeatureId] = &[
    FeatureId::F04WindowTiling,
    FeatureId::F16ExposePro,
    FeatureId::F17FastAltTab,
    FeatureId::F30WindowPinPip,
];

/// Stateful Window Manager & Exposé 2.0 domain controller (`#4`, `#16`, `#17`, `#30`).
#[derive(Clone, Debug)]
pub struct WindowMgrDomain {
    pub tiling: TilingManager,
    pub expose: ExposeV2Manager,
    pub alt_tab: AltTabSwitcher,
    pub pin: WindowPinManager,
    /// When `false`, skips live Win32 side-effects (useful for deterministic headless tests).
    pub execute_win32: bool,
}

impl Default for WindowMgrDomain {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowMgrDomain {
    pub fn new() -> Self {
        Self {
            tiling: TilingManager::default(),
            expose: ExposeV2Manager::default(),
            alt_tab: AltTabSwitcher::new(),
            pin: WindowPinManager::new(),
            execute_win32: true,
        }
    }

    /// Loads persisted workspace profiles and Exposé virtual desktop metadata from disk.
    pub fn load_or_default() -> Self {
        Self {
            tiling: TilingManager::load_or_default(),
            expose: ExposeV2Manager::load_or_default(),
            alt_tab: AltTabSwitcher::new(),
            pin: WindowPinManager::new(),
            execute_win32: true,
        }
    }

    /// Deterministic non-Win32 engine for isolated testing and simulation.
    pub fn new_headless() -> Self {
        Self {
            tiling: TilingManager::default(),
            expose: ExposeV2Manager::default(),
            alt_tab: AltTabSwitcher::new(),
            pin: WindowPinManager::new(),
            execute_win32: false,
        }
    }

    fn active_monitors(&self) -> Vec<MonitorCanvas> {
        if self.execute_win32 {
            let discovered = screens::discover();
            if !discovered.is_empty() {
                return discovered.iter().map(MonitorCanvas::from_monitor).collect();
            }
        }
        vec![MonitorCanvas::from_metrics(
            ResponsiveMetrics::for_viewport(1920, 1080, 96),
            0,
            0,
        )]
    }

    fn active_open_windows(&self) -> Vec<OpenWindowRef> {
        if self.execute_win32 {
            alt_tab::enumerate_alt_tab_windows()
                .into_iter()
                .map(|w| OpenWindowRef {
                    hwnd: w.hwnd,
                    exe: w.exe,
                    title: w.title,
                })
                .collect()
        } else {
            self.alt_tab
                .ring
                .windows()
                .iter()
                .map(|w| OpenWindowRef {
                    hwnd: w.hwnd,
                    exe: w.exe.clone(),
                    title: w.title.clone(),
                })
                .collect()
        }
    }

    fn resolve_target_hwnd(&self, provided: isize) -> Option<isize> {
        if provided != 0 {
            return Some(provided);
        }
        if self.execute_win32 {
            for candidate in [unsafe { GetForegroundWindow() }, crate::PREVIOUS.get()] {
                let mut pid = 0;
                unsafe {
                    GetWindowThreadProcessId(candidate, Some(&mut pid));
                }
                if pid != 0 && pid != std::process::id() {
                    return Some(candidate.0 as isize);
                }
            }
            return None;
        }
        self.alt_tab.ring.windows().first().map(|w| w.hwnd)
    }

    fn snap_window(&self, feature: FeatureId, target: isize, zone: &str) -> ActionOutcome {
        if !self.tiling.enabled {
            return ActionOutcome::rejected(feature, "Smart Window Tiling is disabled");
        }
        let monitors = self.active_monitors();
        let Some(target) = self.resolve_target_hwnd(target) else {
            return ActionOutcome::rejected(feature, "Select a window before snapping");
        };
        let hwnd = HWND(target as *mut c_void);
        let display = if self.execute_win32 {
            let monitor = crate::suite::shell_dock::multi_monitor::monitor_handle_for_window(hwnd);
            monitors.iter().find(|m| {
                let b = m.bounds;
                crate::suite::shell_dock::multi_monitor::monitor_handle_at_point(
                    b.left + b.width() / 2,
                    b.top + b.height() / 2,
                ) == monitor
            })
        } else {
            monitors.first()
        };
        let Some(display) = display else {
            return ActionOutcome::rejected(feature, "Window display not found");
        };
        let Some(resolved) = self.tiling.find_zone(zone, display) else {
            return ActionOutcome::rejected(feature, format!("unknown snap zone `{zone}`"));
        };
        if self.execute_win32
            && !tiling::snap_window_to_zone(hwnd, &resolved, display.dpi).succeeded
        {
            return ActionOutcome::rejected(
                feature,
                "Windows could not place the window in the chosen zone",
            );
        }
        ActionOutcome::handled(
            feature,
            format!(
                "snapped window to `{}` ({})",
                resolved.id, resolved.dimension_badge
            ),
            DirtyFlags::DOCK,
        )
    }

    fn set_feature_enabled(&mut self, feature: FeatureId, enabled: bool) -> ActionOutcome {
        match feature {
            FeatureId::F04WindowTiling => {
                self.tiling.enabled = enabled;
                ActionOutcome::handled(
                    feature,
                    format!(
                        "window tiling {}",
                        if enabled { "enabled" } else { "disabled" }
                    ),
                    DirtyFlags::SUITE_CONFIG | DirtyFlags::DOCK,
                )
            }
            FeatureId::F16ExposePro => {
                self.expose.enabled = enabled;
                if !enabled {
                    self.expose.close();
                }
                ActionOutcome::handled(
                    feature,
                    format!(
                        "Exposé 2.0 {}",
                        if enabled { "enabled" } else { "disabled" }
                    ),
                    DirtyFlags::SUITE_CONFIG | DirtyFlags::EXPOSE,
                )
            }
            FeatureId::F17FastAltTab => {
                self.alt_tab.enabled = enabled;
                if !enabled {
                    let _ = self.alt_tab.cancel();
                }
                ActionOutcome::handled(
                    feature,
                    format!(
                        "Fast Alt+Tab {}",
                        if enabled { "enabled" } else { "disabled" }
                    ),
                    DirtyFlags::SUITE_CONFIG | DirtyFlags::DOCK,
                )
            }
            FeatureId::F30WindowPinPip => {
                self.pin.enabled = enabled;
                ActionOutcome::handled(
                    feature,
                    format!(
                        "Window Pin & PiP {}",
                        if enabled { "enabled" } else { "disabled" }
                    ),
                    DirtyFlags::SUITE_CONFIG | DirtyFlags::DOCK,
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
        match (feature, command) {
            (FeatureId::F04WindowTiling, "set_layout") => {
                let Some(id) = payload.map(str::trim).filter(|s| !s.is_empty()) else {
                    return ActionOutcome::rejected(feature, "missing layout id payload");
                };
                match self.tiling.set_active_layout(id) {
                    Ok(layout) => ActionOutcome::handled(
                        feature,
                        format!("active tiling layout set to {}", layout.name),
                        DirtyFlags::DOCK | DirtyFlags::SUITE_CONFIG,
                    ),
                    Err(e) => ActionOutcome::rejected(feature, e.to_string()),
                }
            }
            (FeatureId::F04WindowTiling, "save_profiles") => match self.tiling.store.save() {
                Ok(()) => ActionOutcome::handled(
                    feature,
                    "workspace profiles saved",
                    DirtyFlags::SUITE_CONFIG,
                ),
                Err(e) => ActionOutcome::rejected(feature, e.to_string()),
            },
            (FeatureId::F16ExposePro, "toggle_grouping") => {
                let mode = self.expose.toggle_grouping();
                ActionOutcome::handled(
                    feature,
                    format!("Exposé layout mode switched to {mode:?}"),
                    DirtyFlags::EXPOSE,
                )
            }
            (FeatureId::F16ExposePro, "close_expose") => {
                self.expose.close();
                ActionOutcome::handled(feature, "Exposé 2.0 closed", DirtyFlags::EXPOSE)
            }
            (FeatureId::F16ExposePro, "rename_desktop") => {
                let Some(raw) = payload else {
                    return ActionOutcome::rejected(feature, "expected `<index>:<name>` payload");
                };
                let Some((idx_str, name)) = raw.split_once(':') else {
                    return ActionOutcome::rejected(feature, "expected `<index>:<name>` payload");
                };
                let Ok(idx) = idx_str.trim().parse::<usize>() else {
                    return ActionOutcome::rejected(feature, "invalid desktop index");
                };
                match self.expose.rename_desktop(idx, name, self.execute_win32) {
                    Ok(()) => ActionOutcome::handled(
                        feature,
                        format!("renamed desktop {idx} to `{}`", name.trim()),
                        DirtyFlags::EXPOSE,
                    ),
                    Err(e) => ActionOutcome::rejected(feature, e.to_string()),
                }
            }
            (FeatureId::F16ExposePro, "close_desktop") => {
                let Ok(idx) = payload.unwrap_or("").trim().parse::<usize>() else {
                    return ActionOutcome::rejected(feature, "invalid desktop index");
                };
                match self.expose.close_desktop(idx, self.execute_win32) {
                    Ok(outcome) => ActionOutcome::handled(
                        feature,
                        format!(
                            "closed `{}` and migrated {} window(s)",
                            outcome.closed_desktop_name,
                            outcome.migrated_hwnds.len()
                        ),
                        DirtyFlags::EXPOSE | DirtyFlags::DOCK,
                    ),
                    Err(e) => ActionOutcome::rejected(feature, e.to_string()),
                }
            }
            (FeatureId::F17FastAltTab, "quit_selected") => {
                match self
                    .alt_tab
                    .perform_inline_action(InlineWindowAction::Quit, self.execute_win32)
                {
                    InlineActionOutcome::ClosedWindow { hwnd, remaining } => {
                        ActionOutcome::handled(
                            feature,
                            format!("closed hwnd {hwnd} ({remaining} remaining)"),
                            DirtyFlags::DOCK | DirtyFlags::EXPOSE,
                        )
                    }
                    _ => ActionOutcome::rejected(feature, "no active Alt+Tab session"),
                }
            }
            (FeatureId::F17FastAltTab, "minimize_selected") => {
                match self
                    .alt_tab
                    .perform_inline_action(InlineWindowAction::Minimize, self.execute_win32)
                {
                    InlineActionOutcome::MinimizedWindow { hwnd } => ActionOutcome::handled(
                        feature,
                        format!("minimized hwnd {hwnd}"),
                        DirtyFlags::DOCK,
                    ),
                    _ => ActionOutcome::rejected(feature, "no active Alt+Tab session"),
                }
            }
            (FeatureId::F17FastAltTab, "snap_selected") => {
                let zone_id = payload
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("primary")
                    .to_owned();
                match self.alt_tab.perform_inline_action(
                    InlineWindowAction::Snap {
                        zone_id: zone_id.clone(),
                    },
                    self.execute_win32,
                ) {
                    InlineActionOutcome::SnapRequested { hwnd, zone_id } => {
                        self.snap_window(feature, hwnd, &zone_id)
                    }
                    _ => ActionOutcome::rejected(feature, "no active Alt+Tab session"),
                }
            }
            (FeatureId::F17FastAltTab, "commit") => {
                match self.alt_tab.commit(now_epoch_ms(), self.execute_win32) {
                    Some(outcome) => ActionOutcome::handled(
                        feature,
                        format!("activated hwnd {}", outcome.activated_hwnd),
                        DirtyFlags::DOCK | DirtyFlags::EXPOSE,
                    ),
                    None => ActionOutcome::rejected(feature, "no active Alt+Tab session"),
                }
            }
            (FeatureId::F17FastAltTab, "cancel") => {
                let _ = self.alt_tab.cancel();
                ActionOutcome::handled(
                    feature,
                    "cancelled Alt+Tab session",
                    DirtyFlags::DOCK | DirtyFlags::EXPOSE,
                )
            }
            (FeatureId::F30WindowPinPip, "toggle_ghost") => {
                let parsed = payload
                    .and_then(|s| s.trim().parse::<isize>().ok())
                    .unwrap_or(0);
                let Some(hwnd) = self.resolve_target_hwnd(parsed) else {
                    return ActionOutcome::rejected(feature, "no target window");
                };
                match self.pin.toggle_ghost_mode(hwnd, self.execute_win32) {
                    Some(enabled) => ActionOutcome::handled(
                        feature,
                        format!(
                            "click-through ghost mode {} for hwnd {hwnd}",
                            if enabled { "enabled" } else { "disabled" }
                        ),
                        DirtyFlags::DOCK,
                    ),
                    None => ActionOutcome::rejected(feature, "invalid window handle"),
                }
            }
            (FeatureId::F30WindowPinPip, "close_pip") => {
                let Ok(id) = payload.unwrap_or("").trim().parse::<u64>() else {
                    return ActionOutcome::rejected(feature, "invalid PiP session id");
                };
                if self.pin.close_region_pip(id) {
                    ActionOutcome::handled(
                        feature,
                        format!("closed Region PiP #{id}"),
                        DirtyFlags::DOCK,
                    )
                } else {
                    ActionOutcome::rejected(feature, format!("unknown Region PiP #{id}"))
                }
            }
            (FeatureId::F30WindowPinPip, "toggle_halo_capture_exclusion") => {
                let next = !self.pin.default_halo_exclude_from_capture;
                self.pin.set_halo_capture_exclusion(next);
                ActionOutcome::handled(
                    feature,
                    format!(
                        "pin halo capture exclusion {}",
                        if next { "enabled" } else { "disabled" }
                    ),
                    DirtyFlags::DOCK,
                )
            }
            _ if OWNED_FEATURES.contains(&feature) => {
                ActionOutcome::rejected(feature, format!("unknown command `{command}`"))
            }
            _ => ActionOutcome::Unhandled,
        }
    }
}

impl FeatureRuntime for WindowMgrDomain {
    fn domain_name(&self) -> &'static str {
        "window_mgr"
    }

    fn owned_features(&self) -> &'static [FeatureId] {
        OWNED_FEATURES
    }

    fn handle_action(&mut self, action: &SuiteAction) -> ActionOutcome {
        match action {
            SuiteAction::OpenFeature { feature } if OWNED_FEATURES.contains(feature) => {
                match *feature {
                    FeatureId::F04WindowTiling => ActionOutcome::handled(
                        *feature,
                        format!(
                            "tiling ready (profile `{}`, layout `{}`)",
                            self.tiling.store.active_profile_id, self.tiling.active_layout_id
                        ),
                        DirtyFlags::DOCK,
                    ),
                    FeatureId::F16ExposePro => {
                        self.expose.open(None);
                        ActionOutcome::handled(*feature, "Exposé 2.0 opened", DirtyFlags::EXPOSE)
                    }
                    FeatureId::F17FastAltTab => {
                        if self.execute_win32 {
                            self.alt_tab.refresh_from_system();
                        }
                        let step = self.alt_tab.cycle(false, false, None, now_epoch_ms());
                        ActionOutcome::handled(
                            *feature,
                            format!("Alt+Tab active ({} windows)", step.total_windows),
                            DirtyFlags::DOCK | DirtyFlags::EXPOSE,
                        )
                    }
                    FeatureId::F30WindowPinPip => ActionOutcome::handled(
                        *feature,
                        format!(
                            "{} pinned window(s), {} Region PiP(s)",
                            self.pin.active_pin_count(),
                            self.pin.pip_sessions.len()
                        ),
                        DirtyFlags::DOCK,
                    ),
                    _ => ActionOutcome::Unhandled,
                }
            }
            SuiteAction::ToggleFeature { feature } if OWNED_FEATURES.contains(feature) => {
                let current = match *feature {
                    FeatureId::F04WindowTiling => self.tiling.enabled,
                    FeatureId::F16ExposePro => self.expose.enabled,
                    FeatureId::F17FastAltTab => self.alt_tab.enabled,
                    FeatureId::F30WindowPinPip => self.pin.enabled,
                    _ => return ActionOutcome::Unhandled,
                };
                self.set_feature_enabled(*feature, !current)
            }
            SuiteAction::SetFeatureEnabled { feature, enabled }
                if OWNED_FEATURES.contains(feature) =>
            {
                self.set_feature_enabled(*feature, *enabled)
            }
            SuiteAction::ApplyWorkspaceProfile { profile } => {
                if !self.tiling.enabled {
                    return ActionOutcome::rejected(
                        FeatureId::F04WindowTiling,
                        "Smart Window Tiling is disabled",
                    );
                }
                let monitors = self.active_monitors();
                let open = self.active_open_windows();
                let previous = (
                    self.tiling.store.active_profile_id.clone(),
                    self.tiling.active_layout_id.clone(),
                );
                match self
                    .tiling
                    .plan_profile_activation(profile, &monitors, &open)
                {
                    Ok(plan) => {
                        if self.execute_win32 && !plan.placements.is_empty() {
                            let placed = tiling::snap_windows_batched(&plan.placements)
                                .into_iter()
                                .filter(|r| r.succeeded)
                                .count();
                            if placed != plan.placements.len() {
                                (
                                    self.tiling.store.active_profile_id,
                                    self.tiling.active_layout_id,
                                ) = previous;
                                return ActionOutcome::rejected(FeatureId::F04WindowTiling,
                                    format!("Verified {placed} of {} placements. Other profile settings were skipped.", plan.placements.len()));
                            }
                        }
                        ActionOutcome::handled(
                            FeatureId::F04WindowTiling,
                            format!(
                                "{} · {} placed · {} not open",
                                plan.profile_name,
                                plan.placements.len(),
                                plan.unmatched_assignments.len()
                            ),
                            DirtyFlags::DOCK
                                | DirtyFlags::WIDGETS
                                | DirtyFlags::DISPLAYS
                                | DirtyFlags::AUDIO
                                | DirtyFlags::GAMING_YIELD
                                | DirtyFlags::SUITE_CONFIG,
                        )
                    }
                    Err(e) => ActionOutcome::rejected(FeatureId::F04WindowTiling, e.to_string()),
                }
            }
            SuiteAction::SnapActiveWindow { zone } => {
                self.snap_window(FeatureId::F04WindowTiling, 0, zone)
            }
            SuiteAction::OpenExpose { filter } => {
                if !self.expose.enabled {
                    return ActionOutcome::rejected(
                        FeatureId::F16ExposePro,
                        "Exposé 2.0 is disabled",
                    );
                }
                self.expose.open(filter.clone());
                ActionOutcome::handled(
                    FeatureId::F16ExposePro,
                    match filter {
                        Some(q) if !q.trim().is_empty() => {
                            format!("opened Exposé 2.0 filtered by `{}`", q.trim())
                        }
                        _ => "opened Exposé 2.0".into(),
                    },
                    DirtyFlags::EXPOSE,
                )
            }
            SuiteAction::MoveWindowToDesktop {
                hwnd,
                desktop_index,
            } => {
                if !self.expose.enabled {
                    return ActionOutcome::rejected(
                        FeatureId::F16ExposePro,
                        "Exposé 2.0 is disabled",
                    );
                }
                match self
                    .expose
                    .move_window_to_desktop(*hwnd, *desktop_index, self.execute_win32)
                {
                    Ok(res) if res.succeeded() => ActionOutcome::handled(
                        FeatureId::F16ExposePro,
                        format!("moved hwnd {hwnd} to desktop {desktop_index}"),
                        DirtyFlags::EXPOSE | DirtyFlags::DOCK,
                    ),
                    Ok(DesktopMoveResult::Failed { reason }) => {
                        ActionOutcome::rejected(FeatureId::F16ExposePro, reason)
                    }
                    Ok(_) => ActionOutcome::rejected(FeatureId::F16ExposePro, "move failed"),
                    Err(e) => ActionOutcome::rejected(FeatureId::F16ExposePro, e.to_string()),
                }
            }
            SuiteAction::CycleWindows {
                same_app_only,
                reverse,
            } => {
                if !self.alt_tab.enabled {
                    return ActionOutcome::rejected(
                        FeatureId::F17FastAltTab,
                        "Fast Alt+Tab is disabled",
                    );
                }
                if self.execute_win32 && !self.alt_tab.is_session_active() {
                    self.alt_tab.refresh_from_system();
                }
                let step = self
                    .alt_tab
                    .cycle(*same_app_only, *reverse, None, now_epoch_ms());
                ActionOutcome::handled(
                    FeatureId::F17FastAltTab,
                    format!(
                        "cycled {} ({}/{})",
                        if *same_app_only {
                            "same-app"
                        } else {
                            "all-windows"
                        },
                        step.selected_index + usize::from(step.total_windows > 0),
                        step.total_windows
                    ),
                    DirtyFlags::DOCK | DirtyFlags::EXPOSE,
                )
            }
            SuiteAction::ToggleAlwaysOnTop { hwnd } => {
                if !self.pin.enabled {
                    return ActionOutcome::rejected(
                        FeatureId::F30WindowPinPip,
                        "Window Pinning is disabled",
                    );
                }
                let Some(target) = self.resolve_target_hwnd(*hwnd) else {
                    return ActionOutcome::rejected(
                        FeatureId::F30WindowPinPip,
                        "no target window available",
                    );
                };
                match self.pin.toggle_always_on_top(target, self.execute_win32) {
                    Some(pinned) => ActionOutcome::handled(
                        FeatureId::F30WindowPinPip,
                        format!(
                            "hwnd {target} {}",
                            if pinned { "pinned on top" } else { "unpinned" }
                        ),
                        DirtyFlags::DOCK,
                    ),
                    None => {
                        ActionOutcome::rejected(FeatureId::F30WindowPinPip, "invalid window handle")
                    }
                }
            }
            SuiteAction::AdjustWindowOpacity { hwnd, delta } => {
                if !self.pin.enabled {
                    return ActionOutcome::rejected(
                        FeatureId::F30WindowPinPip,
                        "Window Pinning is disabled",
                    );
                }
                let Some(target) = self.resolve_target_hwnd(*hwnd) else {
                    return ActionOutcome::rejected(
                        FeatureId::F30WindowPinPip,
                        "no target window available",
                    );
                };
                match self.pin.adjust_opacity(target, *delta, self.execute_win32) {
                    Some(pct) => ActionOutcome::handled(
                        FeatureId::F30WindowPinPip,
                        format!("hwnd {target} opacity set to {pct}%"),
                        DirtyFlags::DOCK,
                    ),
                    None => {
                        ActionOutcome::rejected(FeatureId::F30WindowPinPip, "invalid window handle")
                    }
                }
            }
            SuiteAction::StartRegionPip => {
                if !self.pin.enabled {
                    return ActionOutcome::rejected(
                        FeatureId::F30WindowPinPip,
                        "Region PiP is disabled",
                    );
                }
                let src = self.resolve_target_hwnd(0);
                self.pin.start_region_pip_selection(src, (0, 0));
                ActionOutcome::handled(
                    FeatureId::F30WindowPinPip,
                    "Region PiP crop selection started",
                    DirtyFlags::DOCK,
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
        let tiling_health = if !self.tiling.enabled {
            FeatureHealth::disabled(FeatureId::F04WindowTiling, "disabled by user")
        } else if self.tiling.overlay.is_dragging() {
            FeatureHealth::active(
                FeatureId::F04WindowTiling,
                format!(
                    "snap overlay active (layout `{}`)",
                    self.tiling.active_layout_id
                ),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F04WindowTiling,
                format!(
                    "profile `{}`, {} profiles loaded",
                    self.tiling.store.active_profile_id,
                    self.tiling.store.profiles.len()
                ),
            )
        };

        let expose_health = if !self.expose.enabled {
            FeatureHealth::disabled(FeatureId::F16ExposePro, "disabled by user")
        } else if self.expose.is_open {
            FeatureHealth::active(
                FeatureId::F16ExposePro,
                format!(
                    "open ({:?}, {} desktops)",
                    self.expose.state.layout_mode,
                    self.expose.state.desktops.len()
                ),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F16ExposePro,
                format!(
                    "{} desktops tracked ({:?})",
                    self.expose.state.desktops.len(),
                    self.expose.state.layout_mode
                ),
            )
        };

        let alt_tab_health = if !self.alt_tab.enabled {
            FeatureHealth::disabled(FeatureId::F17FastAltTab, "disabled by user")
        } else if self.alt_tab.is_session_active() {
            FeatureHealth::active(
                FeatureId::F17FastAltTab,
                format!("switcher active ({} MRU windows)", self.alt_tab.ring.len()),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F17FastAltTab,
                format!(
                    "ready ({} MRU windows, {}ms tap suppression)",
                    self.alt_tab.ring.len(),
                    self.alt_tab.reveal_delay_ms
                ),
            )
        };

        let pin_health = if !self.pin.enabled {
            FeatureHealth::disabled(FeatureId::F30WindowPinPip, "disabled by user")
        } else if self.pin.active_pin_count() > 0
            || !self.pin.pip_sessions.is_empty()
            || self.pin.selection.active
        {
            FeatureHealth::active(
                FeatureId::F30WindowPinPip,
                format!(
                    "{} pinned, {} active Region PiP(s)",
                    self.pin.active_pin_count(),
                    self.pin.pip_sessions.len()
                ),
            )
        } else {
            FeatureHealth::ready(
                FeatureId::F30WindowPinPip,
                "ready (topmost halo, 25–100% opacity, DWM Region PiP)",
            )
        };

        vec![tiling_health, expose_health, alt_tab_health, pin_health]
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
    fn missing_snap_target_and_missing_live_desktop_id_fail_closed() {
        let mut wm = WindowMgrDomain::new_headless();
        assert!(matches!(
            wm.handle_action(&SuiteAction::SnapActiveWindow {
                zone: "primary".into()
            }),
            ActionOutcome::Rejected { .. }
        ));
        assert!(!expose_v2::move_window_to_desktop_com(1, "unknown", None).succeeded());
    }

    #[test]
    fn window_mgr_domain_routes_all_four_features_cleanly() {
        let mut domain = WindowMgrDomain::default();
        assert_eq!(domain.domain_name(), "window_mgr");
        assert_eq!(domain.owned_features(), OWNED_FEATURES);
        assert_eq!(
            domain.handle_action(&SuiteAction::ToggleMicMute),
            ActionOutcome::Unhandled
        );
        assert_eq!(domain.health_report().len(), 4);

        let mut eng = WindowMgrDomain::new_headless();
        eng.alt_tab.ring.sync_snapshot(vec![
            AltTabWindow::new_synthetic(1001, "VS Code — Glint", "code", None, "DISPLAY1", 0),
            AltTabWindow::new_synthetic(1002, "Docs — Chrome", "chrome", None, "DISPLAY1", 0),
            AltTabWindow::new_synthetic(1003, "Terminal", "windowsterminal", None, "DISPLAY1", 0),
            AltTabWindow::new_synthetic(1004, "VS Code — Lib", "code", None, "DISPLAY1", 0),
        ]);

        // #4 Context Workspace Profile & Snap action.
        let prof = eng.handle_action(&SuiteAction::ApplyWorkspaceProfile {
            profile: "coding".into(),
        });
        assert!(prof.is_handled());
        assert_eq!(eng.tiling.store.active_profile_id, "coding");

        let snap = eng.handle_action(&SuiteAction::SnapActiveWindow {
            zone: "primary".into(),
        });
        assert!(snap.is_handled());

        // #16 Exposé 2.0 open, filter, rename, move-to-desktop.
        let open_exp = eng.handle_action(&SuiteAction::OpenExpose {
            filter: Some("code".into()),
        });
        assert!(open_exp.is_handled());
        assert!(eng.expose.is_open);
        assert_eq!(eng.expose.query, "code");

        let mv = eng.handle_action(&SuiteAction::MoveWindowToDesktop {
            hwnd: 1001,
            desktop_index: 1,
        });
        assert!(mv.is_handled());
        assert!(eng.expose.state.desktops[1].window_hwnds.contains(&1001));

        // #17 Fast Alt+Tab & Same-App Alt+` cycling + inline snap.
        let cyc = eng.handle_action(&SuiteAction::CycleWindows {
            same_app_only: true,
            reverse: false,
        });
        assert!(cyc.is_handled());
        assert_eq!(eng.alt_tab.session().unwrap().items.len(), 2);

        let inline_snap = eng.handle_action(&SuiteAction::Custom {
            feature: FeatureId::F17FastAltTab,
            command: "snap_selected".into(),
            payload: Some("top-right".into()),
        });
        assert!(inline_snap.is_handled());

        // #30 Window Pin, Opacity Wheel, Ghost Mode & Region PiP.
        let pin = eng.handle_action(&SuiteAction::ToggleAlwaysOnTop { hwnd: 1001 });
        assert!(pin.is_handled());
        assert_eq!(eng.pin.active_pin_count(), 1);

        let op = eng.handle_action(&SuiteAction::AdjustWindowOpacity {
            hwnd: 1001,
            delta: -20,
        });
        assert!(op.is_handled());
        assert_eq!(eng.pin.pinned.get(&1001).unwrap().opacity_pct, 80);

        let ghost = eng.handle_action(&SuiteAction::Custom {
            feature: FeatureId::F30WindowPinPip,
            command: "toggle_ghost".into(),
            payload: Some("1001".into()),
        });
        assert!(ghost.is_handled());
        assert!(eng.pin.pinned.get(&1001).unwrap().ghost_click_through);

        let pip = eng.handle_action(&SuiteAction::StartRegionPip);
        assert!(pip.is_handled());
        assert!(eng.pin.selection.active);

        // Health report reflects active subsystems cleanly.
        let report = eng.health_report();
        assert_eq!(report.len(), 4);
        assert_eq!(report[1].status, DomainStatus::Active);
        assert_eq!(report[2].status, DomainStatus::Active);
        assert_eq!(report[3].status, DomainStatus::Active);
    }
}
