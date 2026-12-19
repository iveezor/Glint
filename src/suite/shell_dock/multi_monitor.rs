//! Feature #14: True Multi-Monitor Simultaneous Docks & Per-Display Exposé.
//!
//! Responsibilities:
//! - Real Win32 monitor topology discovery via `EnumDisplayMonitors`, `GetMonitorInfoW`,
//!   `GetDpiForMonitor`, `EnumDisplaySettingsW`, and `EnumDisplayDevicesW`.
//! - Real `MonitorFromWindow` per-monitor window partitioning (`MirrorAll`,
//!   `PerMonitorOnly`, `PrimaryFullSideMinimal`).
//! - Independent per-monitor `DockSurfaceSpec` (physical rect, DPI, refresh rate,
//!   autohide rule, work-area margin, and responsive `DockRedesignLayout`).
//! - Simultaneous per-monitor Exposé projections with cross-monitor window drag/drop resolution.

use crate::{
    paint::{b, Box2},
    screens::Monitor,
    suite::{
        perf::AdaptiveBudget,
        shell_dock::redesign::{DockRedesignLayout, DockStyleMode},
    },
    theme_studio::{ResponsiveMetrics, ThemeTokens},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use windows::{
    core::{BOOL, PCWSTR},
    Win32::{
        Foundation::{HWND, LPARAM, RECT},
        Graphics::Gdi::{
            EnumDisplayDevicesW, EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW,
            MonitorFromPoint, MonitorFromWindow, DEVMODEW, DISPLAY_DEVICEW, DISPLAY_DEVICE_ACTIVE,
            ENUM_CURRENT_SETTINGS, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
            MONITOR_DEFAULTTONEAREST,
        },
        UI::{
            HiDpi::{GetDpiForMonitor, GetDpiForSystem, MDT_EFFECTIVE_DPI},
            WindowsAndMessaging::{GetWindowRect, SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER},
        },
    },
};

/// Serializable physical pixel rectangle (virtual screen coordinates).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RectPx {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl RectPx {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub const fn width(self) -> i32 {
        self.right.saturating_sub(self.left)
    }

    pub const fn height(self) -> i32 {
        self.bottom.saturating_sub(self.top)
    }

    pub const fn contains(self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    pub const fn to_win32(self) -> RECT {
        RECT {
            left: self.left,
            top: self.top,
            right: self.right,
            bottom: self.bottom,
        }
    }

    pub const fn from_win32(r: RECT) -> Self {
        Self {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
}

/// Complete physical monitor descriptor discovered via Win32 Display/HiDPI APIs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorDescriptor {
    pub id: String,
    pub device_name: String,
    pub friendly_name: String,
    pub hmonitor: isize,
    pub bounds: RectPx,
    pub work: RectPx,
    pub dpi: u32,
    pub hz: u32,
    pub primary: bool,
}

impl MonitorDescriptor {
    pub fn dpi_scale(&self) -> f32 {
        (self.dpi.max(48) as f32) / 96.0
    }

    pub fn is_portrait(&self) -> bool {
        self.bounds.height() > self.bounds.width()
    }

    pub fn responsive_metrics(&self) -> ResponsiveMetrics {
        ResponsiveMetrics::for_viewport(
            self.bounds.width().max(320) as u32,
            self.bounds.height().max(240) as u32,
            self.dpi.max(48),
        )
    }

    pub fn to_screen_monitor(&self) -> Monitor {
        Monitor {
            id: self.id.clone(),
            name: self.friendly_name.clone(),
            bounds: self.bounds.to_win32(),
            work: self.work.to_win32(),
            dpi: self.dpi,
            hz: self.hz,
            primary: self.primary,
        }
    }

    pub fn from_screen_monitor(m: &Monitor, hmonitor: isize) -> Self {
        Self {
            id: m.id.clone(),
            device_name: m.id.clone(),
            friendly_name: m.name.clone(),
            hmonitor,
            bounds: RectPx::from_win32(m.bounds),
            work: RectPx::from_win32(m.work),
            dpi: m.dpi.max(48),
            hz: m.hz.max(30),
            primary: m.primary,
        }
    }
}

/// Controls how running windows and dock complexity are distributed across monitors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MultiMonitorWindowMode {
    /// Every enabled monitor dock mirrors all open windows across the desktop.
    MirrorAll,
    /// Each monitor dock displays only windows located on that specific monitor.
    #[default]
    PerMonitorOnly,
    /// Primary monitor gets the full Nightfall dock; secondary/vertical displays get minimal app-only strips.
    PrimaryFullSideMinimal,
}

/// Per-monitor dock visibility & auto-hide behavior.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoHideRule {
    /// Dock stays persistently visible on this display.
    #[default]
    AlwaysVisible,
    /// Automatically dodges whenever a maximized or overlapping window covers the dock edge.
    SmartDodgeActiveWindow,
    /// Hidden at rest; glides up when cursor touches the bottom edge.
    AutoHide,
    /// Suppressed completely (e.g., dedicated fullscreen gaming OLED display).
    GamingAutoYieldHidden,
}

/// Independent per-monitor user rule override stored by `MonitorDescriptor.id`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MonitorDockRule {
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style_override: Option<DockStyleMode>,
    pub autohide: AutoHideRule,
    pub work_area_margin_dip: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_bar_enabled_override: Option<bool>,
}

impl Default for MonitorDockRule {
    fn default() -> Self {
        Self {
            enabled: true,
            style_override: None,
            autohide: AutoHideRule::AlwaysVisible,
            work_area_margin_dip: 8.0,
            top_bar_enabled_override: None,
        }
    }
}

/// Lightweight window record for pure partitioning & Exposé projection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackedWindow {
    pub hwnd: isize,
    pub title: String,
    pub app_id: String,
    pub hmonitor: isize,
    pub rect_px: RectPx,
    pub minimized: bool,
    pub desktop_index: usize,
}

/// Complete specification for spawning/positioning one independent per-monitor dock surface.
#[derive(Clone, Debug, PartialEq)]
pub struct DockSurfaceSpec {
    pub monitor_id: String,
    pub hmonitor: isize,
    pub primary: bool,
    pub style: DockStyleMode,
    pub dpi: u32,
    pub dpi_scale: f32,
    pub hz: u32,
    pub autohide: AutoHideRule,
    pub work_area_margin_px: i32,
    pub monitor_bounds_px: RectPx,
    pub work_area_px: RectPx,
    /// Exact virtual-screen physical coordinates of this monitor's dock overlay window.
    pub surface_rect_px: RectPx,
    pub effective_target_fps: u32,
    pub layout: DockRedesignLayout,
    pub visible_windows: Vec<isize>,
}

/// Single window thumbnail slot inside a per-monitor Exposé projection.
#[derive(Clone, Debug, PartialEq)]
pub struct ExposeWindowCard {
    pub hwnd: isize,
    pub title: String,
    pub app_id: String,
    pub frame_dip: Box2,
    pub header_dip: Box2,
    pub thumb_dip: Box2,
    pub row: usize,
    pub col: usize,
}

/// Virtual desktop drop pill inside a monitor's Exposé strip.
#[derive(Clone, Debug, PartialEq)]
pub struct ExposeDesktopDropZone {
    pub desktop_index: usize,
    pub label: String,
    pub rect_dip: Box2,
    pub rect_px: RectPx,
}

/// Complete independent Exposé stage computed for one physical display.
#[derive(Clone, Debug, PartialEq)]
pub struct ExposeMonitorProjection {
    pub monitor_id: String,
    pub hmonitor: isize,
    pub bounds_px: RectPx,
    pub dpi: u32,
    pub dpi_scale: f32,
    pub stage_dip: Box2,
    pub desktop_strip_dip: Box2,
    pub desktop_zones: Vec<ExposeDesktopDropZone>,
    pub cards: Vec<ExposeWindowCard>,
}

/// Target resolved when dragging a window card across monitors during Exposé.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrossMonitorDropTarget {
    pub monitor_id: String,
    pub hmonitor: isize,
    pub desktop_index: Option<usize>,
}

/// Snapshot of the current multi-monitor topology.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorTopology {
    pub monitors: Vec<MonitorDescriptor>,
}

impl MonitorTopology {
    pub const fn empty() -> Self {
        Self {
            monitors: Vec::new(),
        }
    }

    pub fn from_descriptors(mut monitors: Vec<MonitorDescriptor>) -> Self {
        monitors.sort_by_key(|m| (!m.primary, m.bounds.left, m.bounds.top));
        disambiguate_monitor_ids(&mut monitors);
        Self { monitors }
    }

    /// Queries the live Windows display topology via `EnumDisplayMonitors`, `GetMonitorInfoW`,
    /// `GetDpiForMonitor`, `EnumDisplaySettingsW`, and `EnumDisplayDevicesW`.
    pub fn discover_live() -> Self {
        unsafe extern "system" fn visit(
            hmon: HMONITOR,
            _: HDC,
            _: *mut RECT,
            data: LPARAM,
        ) -> BOOL {
            let out = &mut *(data.0 as *mut Vec<MonitorDescriptor>);
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            if !GetMonitorInfoW(hmon, std::ptr::addr_of_mut!(info).cast::<MONITORINFO>()).as_bool()
            {
                return BOOL(1);
            }
            let display = PCWSTR(info.szDevice.as_ptr());
            let mut dpi_x = 0u32;
            let mut dpi_y = 0u32;
            if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_err()
                || dpi_x == 0
            {
                dpi_x = GetDpiForSystem().max(96);
            }
            let mut mode = DEVMODEW {
                dmSize: size_of::<DEVMODEW>() as u16,
                ..Default::default()
            };
            let _ = EnumDisplaySettingsW(display, ENUM_CURRENT_SETTINGS, &mut mode);
            let hz = if mode.dmDisplayFrequency > 1 {
                mode.dmDisplayFrequency
            } else {
                60
            };

            let mut chosen: Option<DISPLAY_DEVICEW> = None;
            for i in 0..64u32 {
                let mut cand = DISPLAY_DEVICEW {
                    cb: size_of::<DISPLAY_DEVICEW>() as u32,
                    ..Default::default()
                };
                if !EnumDisplayDevicesW(display, i, &mut cand, 1).as_bool() {
                    break;
                }
                if cand.StateFlags.0 & DISPLAY_DEVICE_ACTIVE.0 != 0 {
                    chosen = Some(cand);
                    break;
                }
                if chosen.is_none() {
                    chosen = Some(cand);
                }
            }
            let d = chosen.unwrap_or_default();
            let device_name = decode_wide_z(&info.szDevice);
            let mut id = decode_wide_z(&d.DeviceID);
            if id.is_empty() {
                id = device_name.clone();
            }
            let mut friendly_name = decode_wide_z(&d.DeviceString);
            if friendly_name.is_empty() {
                friendly_name = device_name.clone();
            }

            out.push(MonitorDescriptor {
                id,
                device_name,
                friendly_name,
                hmonitor: hmon.0 as isize,
                bounds: RectPx::from_win32(info.monitorInfo.rcMonitor),
                work: RectPx::from_win32(info.monitorInfo.rcWork),
                dpi: dpi_x,
                hz,
                primary: (info.monitorInfo.dwFlags & 1) != 0,
            });
            BOOL(1)
        }

        let mut monitors: Vec<MonitorDescriptor> = Vec::new();
        unsafe {
            let _ = EnumDisplayMonitors(
                None,
                None,
                Some(visit),
                LPARAM((&mut monitors as *mut Vec<MonitorDescriptor>) as isize),
            );
        }
        Self::from_descriptors(monitors)
    }

    pub fn primary(&self) -> Option<&MonitorDescriptor> {
        self.monitors
            .iter()
            .find(|m| m.primary)
            .or_else(|| self.monitors.first())
    }

    pub fn by_hmonitor(&self, hmonitor: isize) -> Option<&MonitorDescriptor> {
        self.monitors.iter().find(|m| m.hmonitor == hmonitor)
    }

    pub fn by_id(&self, id: &str) -> Option<&MonitorDescriptor> {
        self.monitors.iter().find(|m| m.id == id)
    }

    pub fn at_point(&self, x: i32, y: i32) -> Option<&MonitorDescriptor> {
        self.monitors.iter().find(|m| m.bounds.contains(x, y))
    }
}

/// Queries Win32 `MonitorFromWindow` to determine the owning `HMONITOR` handle of `hwnd`.
pub fn monitor_handle_for_window(hwnd: HWND) -> isize {
    if hwnd.0.is_null() {
        return 0;
    }
    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    hmon.0 as isize
}

/// Queries Win32 `MonitorFromPoint` for a physical virtual-screen coordinate.
pub fn monitor_handle_at_point(x: i32, y: i32) -> isize {
    let pt = windows::Win32::Foundation::POINT { x, y };
    let hmon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    hmon.0 as isize
}

/// Builds `TrackedWindow` snapshots from Glint's live `shell::Window` list using `MonitorFromWindow`.
pub fn capture_live_tracked_windows() -> Vec<TrackedWindow> {
    let raw = crate::shell::windows();
    let mut out = Vec::with_capacity(raw.len());
    for w in raw {
        let hmon = monitor_handle_for_window(w.hwnd);
        let mut rect = RECT::default();
        let _ = unsafe { GetWindowRect(w.hwnd, &mut rect) };
        let minimized =
            unsafe { windows::Win32::UI::WindowsAndMessaging::IsIconic(w.hwnd).as_bool() };
        out.push(TrackedWindow {
            hwnd: w.hwnd.0 as isize,
            title: w.name,
            app_id: w.exe,
            hmonitor: hmon,
            rect_px: RectPx::from_win32(rect),
            minimized,
            desktop_index: 0,
        });
    }
    out
}

/// Moves a native window onto `target` monitor's work area, preserving size while clamping
/// cleanly to the destination work area so it never lands off-screen.
pub fn move_window_to_monitor(hwnd: HWND, target: &MonitorDescriptor) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return false;
    }
    let clamped = compute_clamped_window_rect(RectPx::from_win32(rect), target.work);
    unsafe {
        SetWindowPos(
            hwnd,
            None,
            clamped.left,
            clamped.top,
            clamped.width(),
            clamped.height(),
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
        .is_ok()
    }
}

/// Pure geometry helper computing where a moved window lands on a target monitor's work area.
pub fn compute_clamped_window_rect(current: RectPx, target_work: RectPx) -> RectPx {
    let work_w = target_work.width().max(160);
    let work_h = target_work.height().max(120);
    let w = current.width().clamp(160, work_w);
    let h = current.height().clamp(120, work_h);
    let left = target_work.left + (work_w - w) / 2;
    let top = target_work.top + (work_h - h) / 2;
    RectPx::new(left, top, left + w, top + h)
}

/// Stateful controller for Feature #14 Multi-Monitor Simultaneous Docks & Per-Display Exposé.
#[derive(Clone, Debug)]
pub struct MultiMonitorManager {
    pub enabled: bool,
    pub mode: MultiMonitorWindowMode,
    pub topology: MonitorTopology,
    pub rules: BTreeMap<String, MonitorDockRule>,
}

impl Default for MultiMonitorManager {
    fn default() -> Self {
        Self::const_new()
    }
}

impl MultiMonitorManager {
    pub const fn const_new() -> Self {
        Self {
            enabled: true,
            mode: MultiMonitorWindowMode::PerMonitorOnly,
            topology: MonitorTopology::empty(),
            rules: BTreeMap::new(),
        }
    }

    pub fn discover_live() -> Self {
        let mut mgr = Self::const_new();
        mgr.refresh_topology();
        mgr
    }

    pub fn refresh_topology(&mut self) -> usize {
        self.topology = MonitorTopology::discover_live();
        self.topology.monitors.len()
    }

    pub fn set_topology(&mut self, topology: MonitorTopology) {
        self.topology = topology;
    }

    pub fn rule_for(&self, monitor_id: &str) -> MonitorDockRule {
        self.rules.get(monitor_id).cloned().unwrap_or_default()
    }

    pub fn set_rule(&mut self, monitor_id: impl Into<String>, rule: MonitorDockRule) {
        self.rules.insert(monitor_id.into(), rule);
    }

    /// Partitions `windows` by monitor ID according to `self.mode`.
    pub fn partition_windows<'a>(
        &self,
        windows: &'a [TrackedWindow],
    ) -> BTreeMap<String, Vec<&'a TrackedWindow>> {
        let mut out: BTreeMap<String, Vec<&'a TrackedWindow>> = BTreeMap::new();
        for mon in &self.topology.monitors {
            out.insert(mon.id.clone(), Vec::new());
        }
        let primary_id = self.topology.primary().map(|m| m.id.clone());

        for win in windows {
            match self.mode {
                MultiMonitorWindowMode::MirrorAll => {
                    for mon in &self.topology.monitors {
                        if let Some(bucket) = out.get_mut(&mon.id) {
                            bucket.push(win);
                        }
                    }
                }
                MultiMonitorWindowMode::PerMonitorOnly
                | MultiMonitorWindowMode::PrimaryFullSideMinimal => {
                    let owner_id = self
                        .topology
                        .by_hmonitor(win.hmonitor)
                        .or_else(|| {
                            let cx = (win.rect_px.left + win.rect_px.right) / 2;
                            let cy = (win.rect_px.top + win.rect_px.bottom) / 2;
                            self.topology.at_point(cx, cy)
                        })
                        .map(|m| m.id.clone())
                        .or_else(|| primary_id.clone());

                    if let Some(id) = owner_id {
                        if let Some(bucket) = out.get_mut(&id) {
                            bucket.push(win);
                        }
                    }
                }
            }
        }
        out
    }

    /// Generates independent per-monitor `DockSurfaceSpec` entries for every active display.
    pub fn build_surface_specs(
        &self,
        tokens: &ThemeTokens,
        budget: &AdaptiveBudget,
        pinned_app_count: usize,
        windows: &[TrackedWindow],
        top_bar_enabled_global: bool,
        top_bar_height_dip: f32,
    ) -> Vec<DockSurfaceSpec> {
        let partitioned = self.partition_windows(windows);
        let mut specs = Vec::with_capacity(self.topology.monitors.len());

        for mon in &self.topology.monitors {
            let rule = self.rule_for(&mon.id);
            if !self.enabled && !mon.primary {
                continue;
            }
            if !rule.enabled {
                continue;
            }
            let top_bar_here = rule
                .top_bar_enabled_override
                .unwrap_or(top_bar_enabled_global);
            let style = if let Some(ov) = rule.style_override {
                ov
            } else if top_bar_here && mon.primary {
                DockStyleMode::PureAppLauncher
            } else {
                match self.mode {
                    MultiMonitorWindowMode::PrimaryFullSideMinimal if !mon.primary => {
                        DockStyleMode::MinimalSide
                    }
                    _ if top_bar_here => DockStyleMode::PureAppLauncher,
                    _ => DockStyleMode::FullSegmented,
                }
            };

            let mon_windows = partitioned
                .get(&mon.id)
                .map(|v| v.as_slice())
                .unwrap_or(&[]);
            // Count unique app slots: pinned apps on primary (or mirrored) + unpinned running apps.
            let app_count = match style {
                DockStyleMode::MinimalSide => mon_windows.len().max(1),
                _ => {
                    let mut unique_apps: HashSet<&str> = HashSet::new();
                    for w in mon_windows {
                        unique_apps.insert(w.app_id.as_str());
                    }
                    pinned_app_count.max(unique_apps.len())
                }
            };

            let metrics = mon.responsive_metrics();
            let top_reserve = if top_bar_here {
                top_bar_height_dip
            } else {
                0.0
            };
            let layout = DockRedesignLayout::compute(
                &metrics,
                tokens,
                budget,
                style,
                app_count,
                top_reserve,
            );
            let dpi_scale = mon.dpi_scale();
            let work_area_margin_px =
                (rule.work_area_margin_dip.max(0.0) * dpi_scale).round() as i32;

            // Compute exact virtual-screen physical surface rect for the dock strip window.
            let bb = layout.bounding_box;
            let pad_x_px = (12.0 * dpi_scale).ceil() as i32;
            let pad_top_px = (20.0 * dpi_scale).ceil() as i32; // room for hover crown & glow
            let surf_left = (mon.bounds.left + (bb.x * dpi_scale).floor() as i32 - pad_x_px)
                .max(mon.bounds.left);
            let surf_right =
                (mon.bounds.left + ((bb.x + bb.w) * dpi_scale).ceil() as i32 + pad_x_px)
                    .min(mon.bounds.right);
            let surf_top = (mon.bounds.top + (bb.y * dpi_scale).floor() as i32 - pad_top_px)
                .max(mon.bounds.top);
            let surf_bottom = mon.bounds.bottom;
            let surface_rect_px = RectPx::new(surf_left, surf_top, surf_right, surf_bottom);

            let effective_target_fps = if budget.target_fps == 0 {
                0
            } else {
                budget.target_fps.min(mon.hz.clamp(30, 240))
            };

            specs.push(DockSurfaceSpec {
                monitor_id: mon.id.clone(),
                hmonitor: mon.hmonitor,
                primary: mon.primary,
                style,
                dpi: mon.dpi,
                dpi_scale,
                hz: mon.hz,
                autohide: rule.autohide,
                work_area_margin_px,
                monitor_bounds_px: mon.bounds,
                work_area_px: mon.work,
                surface_rect_px,
                effective_target_fps,
                layout,
                visible_windows: mon_windows.iter().map(|w| w.hwnd).collect(),
            });
        }
        specs
    }

    /// Computes simultaneous per-monitor Exposé projections across all connected displays,
    /// partitioning windows to their owning monitor and placing desktop drop targets on each display.
    pub fn project_expose(
        &self,
        windows: &[TrackedWindow],
        desktop_names: &[String],
        dock_reserve_dip: f32,
    ) -> Vec<ExposeMonitorProjection> {
        let desktops: Vec<String> = if desktop_names.is_empty() {
            vec!["Desktop 1".to_owned()]
        } else {
            desktop_names.to_vec()
        };
        let mut projections = Vec::with_capacity(self.topology.monitors.len());

        // Exposé always partitions windows to their true physical monitor so each display
        // cleanly fans out its own windows and accepts cross-monitor drags.
        let mut by_mon: BTreeMap<String, Vec<&TrackedWindow>> = BTreeMap::new();
        for mon in &self.topology.monitors {
            by_mon.insert(mon.id.clone(), Vec::new());
        }
        let primary_id = self.topology.primary().map(|m| m.id.clone());
        for w in windows {
            let owner = self
                .topology
                .by_hmonitor(w.hmonitor)
                .or_else(|| {
                    let cx = (w.rect_px.left + w.rect_px.right) / 2;
                    let cy = (w.rect_px.top + w.rect_px.bottom) / 2;
                    self.topology.at_point(cx, cy)
                })
                .map(|m| m.id.clone())
                .or_else(|| primary_id.clone());
            if let Some(id) = owner {
                if let Some(list) = by_mon.get_mut(&id) {
                    list.push(w);
                }
            }
        }

        for mon in &self.topology.monitors {
            let dpi_scale = mon.dpi_scale();
            let vp_w = (mon.bounds.width().max(320) as f32) / dpi_scale;
            let vp_h = (mon.bounds.height().max(240) as f32) / dpi_scale;
            let margin_x = if vp_w < 1120.0 { 18.0 } else { 32.0 };
            let strip_h = 44.0;
            let strip_y = 20.0;
            let desktop_strip_dip = b(
                margin_x,
                strip_y,
                (vp_w - 2.0 * margin_x).max(160.0),
                strip_h,
            );

            // Lay out virtual desktop drop-target chips centered inside `desktop_strip_dip`.
            let chip_gap = 8.0;
            let chip_h = 32.0;
            let chip_w = ((desktop_strip_dip.w
                - chip_gap * (desktops.len().saturating_sub(1) as f32))
                / desktops.len() as f32)
                .clamp(68.0, 148.0);
            let total_chips_w =
                chip_w * desktops.len() as f32 + chip_gap * desktops.len().saturating_sub(1) as f32;
            let mut cx =
                desktop_strip_dip.x + ((desktop_strip_dip.w - total_chips_w) * 0.5).max(0.0);
            let cy = desktop_strip_dip.y + (strip_h - chip_h) * 0.5;
            let mut desktop_zones = Vec::with_capacity(desktops.len());
            for (idx, label) in desktops.iter().enumerate() {
                let rect_dip = b(cx.round(), cy.round(), chip_w.floor(), chip_h);
                let rect_px = RectPx::new(
                    mon.bounds.left + (rect_dip.x * dpi_scale).round() as i32,
                    mon.bounds.top + (rect_dip.y * dpi_scale).round() as i32,
                    mon.bounds.left + ((rect_dip.x + rect_dip.w) * dpi_scale).round() as i32,
                    mon.bounds.top + ((rect_dip.y + rect_dip.h) * dpi_scale).round() as i32,
                );
                desktop_zones.push(ExposeDesktopDropZone {
                    desktop_index: idx,
                    label: label.clone(),
                    rect_dip,
                    rect_px,
                });
                cx += chip_w + chip_gap;
            }

            let stage_top = strip_y + strip_h + 18.0;
            let stage_bottom = (vp_h - dock_reserve_dip.max(64.0) - 18.0).max(stage_top + 120.0);
            let stage_dip = b(
                margin_x,
                stage_top,
                (vp_w - 2.0 * margin_x).max(180.0),
                (stage_bottom - stage_top).max(120.0),
            );

            let mon_wins = by_mon.get(&mon.id).map(|v| v.as_slice()).unwrap_or(&[]);
            let cards = layout_expose_cards(stage_dip, mon_wins);

            projections.push(ExposeMonitorProjection {
                monitor_id: mon.id.clone(),
                hmonitor: mon.hmonitor,
                bounds_px: mon.bounds,
                dpi: mon.dpi,
                dpi_scale,
                stage_dip,
                desktop_strip_dip,
                desktop_zones,
                cards,
            });
        }

        projections
    }

    /// Resolves which monitor (and optional virtual desktop chip) a cross-monitor Exposé drag lands on.
    pub fn resolve_cross_monitor_drop(
        projections: &[ExposeMonitorProjection],
        screen_x_px: i32,
        screen_y_px: i32,
    ) -> Option<CrossMonitorDropTarget> {
        let proj = projections
            .iter()
            .find(|p| p.bounds_px.contains(screen_x_px, screen_y_px))?;
        let desktop_index = proj
            .desktop_zones
            .iter()
            .find(|z| z.rect_px.contains(screen_x_px, screen_y_px))
            .map(|z| z.desktop_index);
        Some(CrossMonitorDropTarget {
            monitor_id: proj.monitor_id.clone(),
            hmonitor: proj.hmonitor,
            desktop_index,
        })
    }
}

fn layout_expose_cards(stage: Box2, windows: &[&TrackedWindow]) -> Vec<ExposeWindowCard> {
    if windows.is_empty() {
        return Vec::new();
    }
    let count = windows.len();
    let max_cols = if stage.w < 780.0 {
        2
    } else if stage.w < 1200.0 {
        3
    } else {
        4
    };
    let cols = count.min(max_cols).max(1);
    let rows = count.div_ceil(cols).max(1);
    let gap = 16.0;
    let cell_w = ((stage.w - gap * (cols.saturating_sub(1) as f32)) / cols as f32).max(120.0);
    let cell_h = ((stage.h - gap * (rows.saturating_sub(1) as f32)) / rows as f32).max(96.0);
    let header_h = 34.0_f32.min(cell_h * 0.3);

    let mut cards = Vec::with_capacity(count);
    for (idx, win) in windows.iter().enumerate() {
        let row = idx / cols;
        let col = idx % cols;
        let row_items = if row + 1 == rows {
            count - row * cols
        } else {
            cols
        };
        let row_span = row_items as f32 * cell_w + row_items.saturating_sub(1) as f32 * gap;
        let row_left = stage.x + ((stage.w - row_span) * 0.5).max(0.0);
        let x = row_left + col as f32 * (cell_w + gap);
        let y = stage.y + row as f32 * (cell_h + gap);
        let frame = b(x.round(), y.round(), cell_w.floor(), cell_h.floor());
        let header = b(frame.x, frame.y, frame.w, header_h);
        let pad = 6.0;
        let thumb = b(
            frame.x + pad,
            frame.y + header_h + pad * 0.5,
            (frame.w - 2.0 * pad).max(16.0),
            (frame.h - header_h - pad * 1.5).max(16.0),
        );
        cards.push(ExposeWindowCard {
            hwnd: win.hwnd,
            title: win.title.clone(),
            app_id: win.app_id.clone(),
            frame_dip: frame,
            header_dip: header,
            thumb_dip: thumb,
            row,
            col,
        });
    }
    cards
}

fn decode_wide_z(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn disambiguate_monitor_ids(items: &mut [MonitorDescriptor]) {
    let mut used = HashSet::with_capacity(items.len());
    for (index, mon) in items.iter_mut().enumerate() {
        if used.insert(mon.id.clone()) {
            continue;
        }
        let base = mon.id.clone();
        let candidate = if !mon.device_name.is_empty() && mon.device_name != base {
            format!("{base}#{}", mon.device_name)
        } else {
            format!("{base}#{index}")
        };
        mon.id = if used.insert(candidate.clone()) {
            candidate
        } else {
            let mut suffix = index;
            loop {
                let alt = format!("{base}#{suffix}");
                if used.insert(alt.clone()) {
                    break alt;
                }
                suffix += 1;
            }
        };
    }
}
