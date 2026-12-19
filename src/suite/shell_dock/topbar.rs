//! Feature #47: Minimalist Top Menu Bar Mode (Opt-In).
//!
//! Provides:
//! - Optional 28 DIP (DPI-scaled) Nightfall top status bar (`FullWidthStrip` or `FloatingIslands`)
//!   splitting Active App Title (left), Center Dynamic Pill Notch (center), and
//!   Tray / CPU / Connectivity / Battery / Clock (right).
//! - Real Win32 `SHAppBarMessage` (`ABM_NEW`, `ABM_QUERYPOS`, `ABM_SETPOS`, `ABM_REMOVE`)
//!   work-area reservation math + RAII `AppBarHandle` so maximized windows never hide behind the bar.
//! - Clean `ShellBarSplit` coordinator pairing the Top Menu Bar with `DockStyleMode::PureAppLauncher`
//!   so the bottom dock stays strictly an ultra-clean app + stacks launcher without duplicate status chrome.

use crate::{
    paint::{b, Box2},
    suite::{
        perf::AdaptiveBudget,
        shell_dock::{
            multi_monitor::RectPx,
            redesign::{rects_overlap, DockStyleMode, SpecularRimSpec},
        },
    },
    theme_studio::{ResponsiveMetrics, ThemeTokens, ViewportClass},
};
use serde::{Deserialize, Serialize};
use windows::Win32::{
    Foundation::HWND,
    UI::Shell::{
        SHAppBarMessage, ABE_TOP, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, APPBARDATA,
    },
};

pub const DEFAULT_TOP_BAR_HEIGHT_DIP: f32 = 28.0;
pub const COMPACT_TOP_BAR_HEIGHT_DIP: f32 = 26.0;

/// Visual framing style for the opt-in Nightfall Top Menu Bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TopBarStyle {
    /// Edge-to-edge translucent 28 DIP Nightfall glass strip anchored at monitor top.
    #[default]
    FullWidthStrip,
    /// Three detached Nightfall floating glass islands (Left App, Center Notch, Right Status).
    FloatingIslands,
}

/// Persistent configuration for Feature #47 (strictly disabled/opt-in by default).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TopBarConfig {
    pub enabled: bool,
    pub style: TopBarStyle,
    pub height_dip: f32,
    pub reserve_work_area: bool,
    pub show_cpu_chip: bool,
    pub show_battery: bool,
    pub split_bottom_dock_to_pure_apps: bool,
}

impl TopBarConfig {
    pub const fn const_default() -> Self {
        Self {
            enabled: false,
            style: TopBarStyle::FullWidthStrip,
            height_dip: DEFAULT_TOP_BAR_HEIGHT_DIP,
            reserve_work_area: true,
            show_cpu_chip: true,
            show_battery: true,
            split_bottom_dock_to_pure_apps: true,
        }
    }

    pub fn effective_height_dip(&self, class: ViewportClass) -> f32 {
        let base = if class == ViewportClass::Compact {
            self.height_dip.min(COMPACT_TOP_BAR_HEIGHT_DIP)
        } else {
            self.height_dip
        };
        base.clamp(24.0, 36.0)
    }
}

impl Default for TopBarConfig {
    fn default() -> Self {
        Self::const_default()
    }
}

/// Live content projected into the Top Menu Bar.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopBarContent {
    pub active_app_title: String,
    pub center_pill_text: String,
    pub mic_active: bool,
    pub cam_active: bool,
    pub clock_text: String,
    pub battery_percent: Option<u8>,
    pub cpu_percent: u8,
    pub tray_badge_count: u32,
}

/// Pure physical work-area reservation math for `SHAppBarMessage(ABE_TOP)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppBarReservationGeometry {
    pub monitor_bounds_px: RectPx,
    pub bar_rect_px: RectPx,
    pub effective_work_area_px: RectPx,
    pub reserved_top_px: i32,
}

impl AppBarReservationGeometry {
    pub fn compute(
        monitor_bounds_px: RectPx,
        monitor_work_px: RectPx,
        dpi: u32,
        height_dip: f32,
        reserve_work_area: bool,
    ) -> Self {
        let scale = (dpi.max(48) as f32) / 96.0;
        let bar_h_px = (height_dip.clamp(24.0, 36.0) * scale).round().max(20.0) as i32;
        let bar_rect_px = RectPx::new(
            monitor_bounds_px.left,
            monitor_bounds_px.top,
            monitor_bounds_px.right,
            (monitor_bounds_px.top + bar_h_px).min(monitor_bounds_px.bottom),
        );
        let reserved_top_px = if reserve_work_area {
            bar_rect_px.height()
        } else {
            0
        };
        let eff_top = if reserve_work_area {
            monitor_work_px.top.max(bar_rect_px.bottom)
        } else {
            monitor_work_px.top
        };
        let effective_work_area_px = RectPx::new(
            monitor_work_px.left,
            eff_top.min(monitor_work_px.bottom),
            monitor_work_px.right,
            monitor_work_px.bottom,
        );
        Self {
            monitor_bounds_px,
            bar_rect_px,
            effective_work_area_px,
            reserved_top_px,
        }
    }
}

/// RAII Win32 `SHAppBarMessage` reservation handle ensuring `ABM_REMOVE` always runs on `Drop`.
pub struct AppBarHandle {
    hwnd_raw: isize,
    registered: bool,
    last_rect: RectPx,
}

impl AppBarHandle {
    /// Registers `hwnd` as an `ABE_TOP` AppBar and reserves `desired_rect_px` at the top of the screen.
    pub fn register(hwnd: HWND, callback_msg: u32, desired_rect_px: RectPx) -> Option<Self> {
        if hwnd.0.is_null() {
            return None;
        }
        let mut abd = APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as u32,
            hWnd: hwnd,
            uCallbackMessage: callback_msg,
            uEdge: ABE_TOP,
            rc: desired_rect_px.to_win32(),
            ..Default::default()
        };
        let added = unsafe { SHAppBarMessage(ABM_NEW, &mut abd) };
        if added == 0 {
            return None;
        }
        let desired_h = desired_rect_px.height().max(20);
        unsafe {
            if SHAppBarMessage(ABM_QUERYPOS, &mut abd) == 0 {
                SHAppBarMessage(ABM_REMOVE, &mut abd);
                return None;
            }
            abd.rc.bottom = abd.rc.top + desired_h;
            if SHAppBarMessage(ABM_SETPOS, &mut abd) == 0 {
                SHAppBarMessage(ABM_REMOVE, &mut abd);
                return None;
            }
        }
        Some(Self {
            hwnd_raw: hwnd.0 as isize,
            registered: true,
            last_rect: RectPx::from_win32(abd.rc),
        })
    }

    pub fn reserved_rect(&self) -> RectPx {
        self.last_rect
    }

    /// Updates the reserved top bar rect on DPI or monitor topology changes.
    pub fn update_rect(&mut self, desired_rect_px: RectPx) -> RectPx {
        if !self.registered || self.hwnd_raw == 0 {
            return desired_rect_px;
        }
        let desired_h = desired_rect_px.height().max(20);
        let mut abd = APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as u32,
            hWnd: HWND(self.hwnd_raw as *mut core::ffi::c_void),
            uEdge: ABE_TOP,
            rc: desired_rect_px.to_win32(),
            ..Default::default()
        };
        unsafe {
            if SHAppBarMessage(ABM_QUERYPOS, &mut abd) == 0 {
                return self.last_rect;
            }
            abd.rc.bottom = abd.rc.top + desired_h;
            // Other appbars also receive ABN_POSCHANGED after ABM_SETPOS.
            // Do not create a notification loop between displays.
            if RectPx::from_win32(abd.rc) == self.last_rect
                || SHAppBarMessage(ABM_SETPOS, &mut abd) == 0
            {
                return self.last_rect;
            }
        }
        self.last_rect = RectPx::from_win32(abd.rc);
        self.last_rect
    }

    pub fn unregister(&mut self) {
        if self.registered && self.hwnd_raw != 0 {
            let mut abd = APPBARDATA {
                cbSize: size_of::<APPBARDATA>() as u32,
                hWnd: HWND(self.hwnd_raw as *mut core::ffi::c_void),
                ..Default::default()
            };
            unsafe {
                let _ = SHAppBarMessage(ABM_REMOVE, &mut abd);
            }
            self.registered = false;
        }
    }
}

impl Drop for AppBarHandle {
    fn drop(&mut self) {
        self.unregister();
    }
}

/// Hit targets inside the Top Menu Bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TopBarHit {
    None,
    ActiveApp,
    CenterNotch,
    Tray,
    Cpu,
    Connectivity,
    Battery,
    Clock,
}

/// Complete responsive geometry of the Nightfall Top Menu Bar in logical DIPs.
#[derive(Clone, Debug, PartialEq)]
pub struct TopBarLayout {
    pub style: TopBarStyle,
    pub viewport_w: f32,
    pub dpi_scale: f32,
    pub bar_rect: Box2,
    pub left_zone: Box2,
    pub center_notch: Box2,
    pub right_zone: Box2,
    pub tray_slot: Box2,
    pub cpu_slot: Option<Box2>,
    pub connectivity_slot: Box2,
    pub battery_slot: Option<Box2>,
    pub clock_slot: Box2,
    pub rim: SpecularRimSpec,
    pub total_reserved_top_dip: f32,
}

impl TopBarLayout {
    /// Computes zero-overlap Left / Center-Notch / Right zones across every resolution & DPI.
    pub fn compute(
        metrics: &ResponsiveMetrics,
        config: &TopBarConfig,
        tokens: &ThemeTokens,
        budget: &AdaptiveBudget,
    ) -> Self {
        let vp_w = metrics.viewport_w;
        let dpi_scale = metrics.dpi_scale;
        let h = config.effective_height_dip(metrics.class);
        let top_y = match config.style {
            TopBarStyle::FullWidthStrip => 0.0,
            TopBarStyle::FloatingIslands => 6.0,
        };
        let outer_pad_x = match config.style {
            TopBarStyle::FullWidthStrip => 10.0,
            TopBarStyle::FloatingIslands => metrics.safe_margin_x.clamp(10.0, 20.0),
        };
        let bar_rect = match config.style {
            TopBarStyle::FullWidthStrip => b(0.0, 0.0, vp_w, h),
            TopBarStyle::FloatingIslands => {
                b(outer_pad_x, top_y, (vp_w - 2.0 * outer_pad_x).max(200.0), h)
            }
        };
        let zone_gap = 8.0;
        let usable_w = (vp_w - 2.0 * outer_pad_x).max(200.0);

        // Center Dynamic Pill Notch anchored mathematically on monitor centerline.
        let ideal_center_w = match metrics.class {
            ViewportClass::Ultrawide => 320.0,
            ViewportClass::Standard => 268.0,
            ViewportClass::Compact => 228.0,
            ViewportClass::Portrait => (usable_w * 0.36).clamp(150.0, 232.0),
        };
        let center_w = ideal_center_w.min((usable_w * 0.42).max(120.0)).floor();
        let center_x = ((vp_w - center_w) * 0.5).round();
        let center_notch = b(center_x, top_y, center_w, h);

        // Left & Right symmetric side budgets beside the centered notch.
        let left_avail = (center_x - zone_gap - outer_pad_x).max(60.0);
        let right_start_min = center_x + center_w + zone_gap;
        let right_avail = (vp_w - outer_pad_x - right_start_min).max(60.0);

        // Left zone: Active App title & icon chip.
        let left_w = match metrics.class {
            ViewportClass::Ultrawide => 280.0_f32,
            ViewportClass::Standard => 236.0,
            ViewportClass::Compact => 196.0,
            ViewportClass::Portrait => 168.0,
        }
        .min(left_avail)
        .floor();
        let left_zone = b(outer_pad_x, top_y, left_w, h);

        // Right zone: Clock (always), Connectivity (always), Tray (always), optional Battery & CPU.
        let slot_gap = 4.0;
        let clock_w = 54.0_f32.min(right_avail * 0.42);
        let conn_w = 52.0_f32.min(right_avail * 0.34);
        let tray_w = 24.0_f32.min(right_avail * 0.20);
        let bat_w = 42.0;
        let cpu_w = 46.0;

        let mut used_right = clock_w + slot_gap + conn_w + slot_gap + tray_w + 12.0;
        let include_battery = config.show_battery && (used_right + bat_w + slot_gap <= right_avail);
        if include_battery {
            used_right += bat_w + slot_gap;
        }
        let include_cpu = config.show_cpu_chip && (used_right + cpu_w + slot_gap <= right_avail);
        if include_cpu {
            used_right += cpu_w + slot_gap;
        }

        let right_w = used_right.min(right_avail).floor();
        let right_x = (vp_w - outer_pad_x - right_w).max(right_start_min);
        let right_zone = b(right_x, top_y, right_w, h);

        // Lay out right-zone micro-slots right-to-left so Clock anchors flush right.
        let mut cursor_r = right_zone.x + right_zone.w - 6.0;
        let clock_slot = b((cursor_r - clock_w).max(right_zone.x), top_y, clock_w, h);
        cursor_r = clock_slot.x - slot_gap;

        let battery_slot = if include_battery {
            let r = b((cursor_r - bat_w).max(right_zone.x), top_y, bat_w, h);
            cursor_r = r.x - slot_gap;
            Some(r)
        } else {
            None
        };

        let connectivity_slot = b((cursor_r - conn_w).max(right_zone.x), top_y, conn_w, h);
        cursor_r = connectivity_slot.x - slot_gap;

        let cpu_slot = if include_cpu {
            let r = b((cursor_r - cpu_w).max(right_zone.x), top_y, cpu_w, h);
            cursor_r = r.x - slot_gap;
            Some(r)
        } else {
            None
        };

        let tray_slot = b((cursor_r - tray_w).max(right_zone.x), top_y, tray_w, h);

        let rim = SpecularRimSpec::for_capsule(bar_rect, tokens, dpi_scale, budget);
        let total_reserved_top_dip = top_y + h;

        Self {
            style: config.style,
            viewport_w: vp_w,
            dpi_scale,
            bar_rect,
            left_zone,
            center_notch,
            right_zone,
            tray_slot,
            cpu_slot,
            connectivity_slot,
            battery_slot,
            clock_slot,
            rim,
            total_reserved_top_dip,
        }
    }

    pub fn hit_test(&self, x: f32, y: f32) -> TopBarHit {
        if self.left_zone.has(x, y) {
            return TopBarHit::ActiveApp;
        }
        if self.center_notch.has(x, y) {
            return TopBarHit::CenterNotch;
        }
        if self.clock_slot.has(x, y) {
            return TopBarHit::Clock;
        }
        if self.battery_slot.is_some_and(|r| r.has(x, y)) {
            return TopBarHit::Battery;
        }
        if self.connectivity_slot.has(x, y) {
            return TopBarHit::Connectivity;
        }
        if self.cpu_slot.is_some_and(|r| r.has(x, y)) {
            return TopBarHit::Cpu;
        }
        if self.tray_slot.has(x, y) {
            return TopBarHit::Tray;
        }
        TopBarHit::None
    }

    /// Verifies that Left, Center Notch, and Right zones stay strictly inside viewport bounds
    /// with zero pairwise overlap.
    pub fn satisfies_invariants(&self) -> bool {
        let eps = 0.05;
        let zones = [self.left_zone, self.center_notch, self.right_zone];
        for z in zones {
            if z.w <= 0.0 || z.h <= 0.0 || z.x < -eps || z.x + z.w > self.viewport_w + eps {
                return false;
            }
        }
        !rects_overlap(self.left_zone, self.center_notch, eps)
            && !rects_overlap(self.center_notch, self.right_zone, eps)
            && !rects_overlap(self.left_zone, self.right_zone, eps)
    }
}

/// Coordinates the clean split between Top Menu Bar (#47) and Bottom Dock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShellBarSplit {
    pub top_bar_active: bool,
    pub bottom_dock_style: DockStyleMode,
    pub top_reserved_dip: f32,
}

impl ShellBarSplit {
    pub fn for_config(config: &TopBarConfig, metrics: &ResponsiveMetrics) -> Self {
        if !config.enabled {
            return Self {
                top_bar_active: false,
                bottom_dock_style: DockStyleMode::FullSegmented,
                top_reserved_dip: 0.0,
            };
        }
        let h = config.effective_height_dip(metrics.class);
        let extra = match config.style {
            TopBarStyle::FullWidthStrip => 0.0,
            TopBarStyle::FloatingIslands => 6.0,
        };
        let bottom_dock_style = if config.split_bottom_dock_to_pure_apps {
            DockStyleMode::PureAppLauncher
        } else {
            DockStyleMode::FullSegmented
        };
        Self {
            top_bar_active: true,
            bottom_dock_style,
            top_reserved_dip: h + extra,
        }
    }

    /// Returns a copy of `ResponsiveMetrics` with `safe_margin_top` and `usable_overlay_h`
    /// tightened so popovers/overlays never collide with an active Top Menu Bar.
    pub fn adjusted_metrics(&self, mut metrics: ResponsiveMetrics) -> ResponsiveMetrics {
        if !self.top_bar_active {
            return metrics;
        }
        metrics.safe_margin_top = metrics.safe_margin_top.max(self.top_reserved_dip + 6.0);
        metrics.usable_overlay_h = (metrics.viewport_h
            - metrics.safe_margin_top
            - metrics.dock_height
            - metrics.safe_margin_bottom)
            .max(140.0);
        metrics.palette_max_h = metrics.palette_max_h.min(metrics.usable_overlay_h);
        metrics.clipboard_strip_h = metrics.clipboard_strip_h.min(metrics.usable_overlay_h);
        metrics.audio_panel_max_h = metrics.audio_panel_max_h.min(metrics.usable_overlay_h);
        metrics.quick_look_h = metrics.quick_look_h.min(metrics.usable_overlay_h);
        metrics.studio_panel_h = metrics.studio_panel_h.min(metrics.usable_overlay_h);
        metrics.popup_card_max_h = metrics.popup_card_max_h.min(metrics.usable_overlay_h);
        metrics
    }
}

/// Stateful controller for Feature #47 Minimalist Top Menu Bar Mode.
#[derive(Clone, Debug)]
pub struct TopBarManager {
    pub config: TopBarConfig,
    pub content: TopBarContent,
}

impl Default for TopBarManager {
    fn default() -> Self {
        Self::const_new()
    }
}

impl TopBarManager {
    pub const fn const_new() -> Self {
        Self {
            config: TopBarConfig::const_default(),
            content: TopBarContent {
                active_app_title: String::new(),
                center_pill_text: String::new(),
                mic_active: false,
                cam_active: false,
                clock_text: String::new(),
                battery_percent: None,
                cpu_percent: 0,
                tray_badge_count: 0,
            },
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.config.enabled = enabled;
    }

    pub fn toggle(&mut self) -> bool {
        self.config.enabled = !self.config.enabled;
        self.config.enabled
    }

    pub fn split_for(&self, metrics: &ResponsiveMetrics) -> ShellBarSplit {
        ShellBarSplit::for_config(&self.config, metrics)
    }

    pub fn layout_for(
        &self,
        metrics: &ResponsiveMetrics,
        tokens: &ThemeTokens,
        budget: &AdaptiveBudget,
    ) -> Option<TopBarLayout> {
        if !self.config.enabled {
            return None;
        }
        Some(TopBarLayout::compute(metrics, &self.config, tokens, budget))
    }

    pub fn appbar_geometry(
        &self,
        monitor_bounds_px: RectPx,
        monitor_work_px: RectPx,
        dpi: u32,
        class: ViewportClass,
    ) -> Option<AppBarReservationGeometry> {
        if !self.config.enabled {
            return None;
        }
        Some(AppBarReservationGeometry::compute(
            monitor_bounds_px,
            monitor_work_px,
            dpi,
            self.config.effective_height_dip(class),
            self.config.reserve_work_area,
        ))
    }
}
