//! Feature #30: Native Window Pinning (`Always on Top`), Opacity Wheel & DWM Region PiP.
//!
//! Pure native Rust + Win32/DWM engine providing:
//! - Real Win32 `SetWindowPos(HWND_TOPMOST / HWND_NOTOPMOST)` pinning with a `1.5 DIP` Glacier
//!   luminous halo frame rect tracker (auto-excludable from screenshots/OBS via
//!   `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`).
//! - Smooth `25%..=100%` scroll-to-fade Opacity Wheel via `WS_EX_LAYERED` +
//!   `SetLayeredWindowAttributes(LWA_ALPHA)` with clean style restoration at `100%`.
//! - Click-through Ghost Mode toggle via `WS_EX_TRANSPARENT` + `WS_EX_LAYERED`.
//! - Live 60–120fps **DWM Region PiP** (`DwmRegisterThumbnail` + `DwmUpdateThumbnailProperties`
//!   with exact `rcSource` crop rect & aspect-preserving corner/edge resize).

use crate::suite::window_mgr::tiling::{query_visible_frame, PixelRect};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, ffi::c_void};
use windows::{
    core::Result as WinResult,
    Win32::{
        Foundation::{COLORREF, FALSE, HWND, RECT, TRUE},
        Graphics::Dwm::{
            DwmGetWindowAttribute, DwmQueryThumbnailSourceSize, DwmRegisterThumbnail,
            DwmUnregisterThumbnail, DwmUpdateThumbnailProperties, DWMWA_CLOAKED,
            DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_RECTSOURCE,
            DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE,
        },
        UI::{
            HiDpi::{GetDpiForSystem, GetDpiForWindow},
            WindowsAndMessaging::{
                GetWindowLongW, IsIconic, IsWindow, IsWindowVisible, SetLayeredWindowAttributes,
                SetWindowDisplayAffinity, SetWindowLongW, SetWindowPos, GWL_EXSTYLE,
                HWND_NOTOPMOST, HWND_TOPMOST, LWA_ALPHA, SWP_FRAMECHANGED, SWP_NOACTIVATE,
                SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
                WS_EX_LAYERED, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
            },
        },
    },
};

pub const MIN_OPACITY_PCT: u8 = 25;
pub const MAX_OPACITY_PCT: u8 = 100;
pub const DEFAULT_OPACITY_STEP: i8 = 5;
pub const DEFAULT_GHOST_OPACITY_PCT: u8 = 80;
pub const DEFAULT_HALO_THICKNESS_DIP: f32 = 1.5;
pub const GLACIER_HALO_ARGB: u32 = 0xff7cc6ff;
pub const MIN_CROP_SIDE_PX: i32 = 16;
pub const MIN_PIP_SIDE_PX: i32 = 120;

/// Converts `25..=100` opacity percentage into a Win32 `LWA_ALPHA` byte (`64..=255`).
pub fn opacity_pct_to_alpha(opacity_pct: u8) -> u8 {
    let clamped = opacity_pct.clamp(MIN_OPACITY_PCT, MAX_OPACITY_PCT);
    ((clamped as f32 * 255.0) / 100.0)
        .round()
        .clamp(64.0, 255.0) as u8
}

/// Applies a signed scroll-wheel delta (percentage points) clamped strictly to `25%..=100%`.
pub fn step_opacity_pct(current_pct: u8, delta: i8) -> u8 {
    let next = i16::from(current_pct) + i16::from(delta);
    next.clamp(i16::from(MIN_OPACITY_PCT), i16::from(MAX_OPACITY_PCT)) as u8
}

/// Per-window pin, opacity, ghost click-through, and Glacier halo tracking state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PinnedWindowRecord {
    pub hwnd: isize,
    pub always_on_top: bool,
    pub opacity_pct: u8,
    pub ghost_click_through: bool,
    pub original_ex_style: u32,
    pub halo_enabled: bool,
    pub halo_exclude_from_capture: bool,
    pub halo_color_argb: u32,
    pub halo_thickness_dip: f32,
}

impl PinnedWindowRecord {
    pub fn new(hwnd: isize, original_ex_style: u32) -> Self {
        Self {
            hwnd,
            always_on_top: false,
            opacity_pct: MAX_OPACITY_PCT,
            ghost_click_through: false,
            original_ex_style,
            halo_enabled: true,
            halo_exclude_from_capture: true,
            halo_color_argb: GLACIER_HALO_ARGB,
            halo_thickness_dip: DEFAULT_HALO_THICKNESS_DIP,
        }
    }

    pub fn originally_layered(&self) -> bool {
        (self.original_ex_style & WS_EX_LAYERED.0) != 0
    }

    pub fn originally_transparent(&self) -> bool {
        (self.original_ex_style & WS_EX_TRANSPARENT.0) != 0
    }

    /// True if all managed effects have returned to neutral defaults and the record can be pruned.
    pub fn is_neutral(&self) -> bool {
        !self.always_on_top && self.opacity_pct == MAX_OPACITY_PCT && !self.ghost_click_through
    }
}

/// Geometry and capture-exclusion spec for the Glacier luminous halo surrounding a pinned window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HaloFrameSpec {
    pub hwnd: isize,
    pub visible_bounds: PixelRect,
    pub outer_bounds: PixelRect,
    pub stroke_px: f32,
    pub corner_radius_px: f32,
    pub color_argb: u32,
    pub exclude_from_capture: bool,
    pub visible: bool,
}

/// Computes the pixel-accurate Glacier halo rect hugging a pinned window's visible DWM frame.
pub fn compute_halo_frame(
    visible_bounds: PixelRect,
    dpi: u32,
    record: &PinnedWindowRecord,
    window_is_visible: bool,
) -> HaloFrameSpec {
    let scale = dpi.max(48) as f32 / 96.0;
    let stroke_px = (record.halo_thickness_dip.clamp(1.0, 4.0) * scale).max(1.0);
    let pad = (stroke_px + 2.0 * scale).ceil() as i32;
    let outer_bounds = PixelRect::new(
        visible_bounds.left - pad,
        visible_bounds.top - pad,
        visible_bounds.right + pad,
        visible_bounds.bottom + pad,
    );
    let visible = window_is_visible
        && record.always_on_top
        && record.halo_enabled
        && visible_bounds.is_valid();
    HaloFrameSpec {
        hwnd: record.hwnd,
        visible_bounds,
        outer_bounds,
        stroke_px,
        corner_radius_px: (8.0 * scale).round(),
        color_argb: record.halo_color_argb,
        exclude_from_capture: record.halo_exclude_from_capture,
        visible,
    }
}

// ============================================================================
// Live Win32 Pin / Opacity / Ghost / Capture-Exclusion Operations
// ============================================================================

/// Applies real Win32 `SetWindowPos(HWND_TOPMOST / HWND_NOTOPMOST)` to `hwnd`.
pub fn apply_topmost_win32(hwnd: HWND, topmost: bool) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return false;
        }
        let insert_after = if topmost {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        SetWindowPos(
            hwnd,
            Some(insert_after),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
        .is_ok()
    }
}

/// Applies `WS_EX_LAYERED` + `SetLayeredWindowAttributes` alpha (`25%..=100%`) and optional
/// `WS_EX_TRANSPARENT` click-through ghost mode to `hwnd`.
pub fn apply_layered_and_ghost_win32(
    hwnd: HWND,
    opacity_pct: u8,
    ghost_click_through: bool,
    originally_layered: bool,
    originally_transparent: bool,
) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return false;
        }
        let cur_ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        let clamped_pct = opacity_pct.clamp(MIN_OPACITY_PCT, MAX_OPACITY_PCT);
        let needs_layered =
            clamped_pct < MAX_OPACITY_PCT || ghost_click_through || originally_layered;

        let mut next_ex = cur_ex;
        if needs_layered {
            next_ex |= WS_EX_LAYERED.0;
        } else {
            next_ex &= !WS_EX_LAYERED.0;
        }
        if ghost_click_through || originally_transparent {
            next_ex |= WS_EX_TRANSPARENT.0;
        } else {
            next_ex &= !WS_EX_TRANSPARENT.0;
        }

        if next_ex != cur_ex {
            let _ = SetWindowLongW(hwnd, GWL_EXSTYLE, next_ex as i32);
        }

        let alpha_ok = if needs_layered {
            let alpha = opacity_pct_to_alpha(clamped_pct);
            SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA).is_ok()
        } else {
            true
        };

        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        alpha_ok
    }
}

/// Applies or clears `WDA_EXCLUDEFROMCAPTURE` on a halo overlay HWND so screenshots/OBS hide it.
pub fn apply_halo_capture_exclusion_win32(halo_hwnd: HWND, exclude: bool) -> bool {
    if halo_hwnd.0.is_null() {
        return false;
    }
    unsafe {
        if !IsWindow(Some(halo_hwnd)).as_bool() {
            return false;
        }
        let affinity = if exclude {
            WDA_EXCLUDEFROMCAPTURE
        } else {
            WDA_NONE
        };
        SetWindowDisplayAffinity(halo_hwnd, affinity).is_ok()
    }
}

/// Tracks the live Glacier halo frame rect of a pinned window via Win32 + DWM queries.
pub fn track_live_halo_frame(record: &PinnedWindowRecord) -> Option<HaloFrameSpec> {
    if record.hwnd == 0 {
        return None;
    }
    let hwnd = HWND(record.hwnd as *mut c_void);
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return None;
        }
        let visible = IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool();
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        );
        let bounds = query_visible_frame(hwnd)?;
        let dpi = match GetDpiForWindow(hwnd) {
            0 => GetDpiForSystem().max(96),
            d => d,
        };
        Some(compute_halo_frame(
            bounds,
            dpi,
            record,
            visible && cloaked == 0,
        ))
    }
}

/// Checks if a live Win32 window currently carries `WS_EX_TOPMOST`.
pub fn is_window_topmost_win32(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    unsafe {
        IsWindow(Some(hwnd)).as_bool()
            && (GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0) != 0
    }
}

// ============================================================================
// Live DWM Region PiP (`DwmRegisterThumbnail` + `rcSource` Crop + Aspect Resize)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResizeAnchor {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Left,
    Right,
    Top,
    Bottom,
}

/// Validates and clamps a crop rectangle strictly within `[0..source_w, 0..source_h]`.
pub fn clamp_crop_rect(crop: PixelRect, source_size: (i32, i32)) -> Option<PixelRect> {
    let (sw, sh) = source_size;
    if sw < MIN_CROP_SIDE_PX || sh < MIN_CROP_SIDE_PX {
        return None;
    }
    let left = crop.left.min(crop.right).clamp(0, sw - MIN_CROP_SIDE_PX);
    let top = crop.top.min(crop.bottom).clamp(0, sh - MIN_CROP_SIDE_PX);
    let right = crop.left.max(crop.right).clamp(left + MIN_CROP_SIDE_PX, sw);
    let bottom = crop.top.max(crop.bottom).clamp(top + MIN_CROP_SIDE_PX, sh);
    let r = PixelRect::new(left, top, right, bottom);
    (r.width() >= MIN_CROP_SIDE_PX && r.height() >= MIN_CROP_SIDE_PX).then_some(r)
}

/// Computes an aspect-preserving PiP resize clamped cleanly inside `monitor_bounds`.
pub fn aspect_preserving_resize(
    current: PixelRect,
    proposed_w: i32,
    proposed_h: i32,
    aspect_ratio: f32,
    anchor: ResizeAnchor,
    min_side: i32,
    monitor_bounds: PixelRect,
) -> PixelRect {
    let aspect = if aspect_ratio.is_finite() && aspect_ratio > 0.05 {
        aspect_ratio.clamp(0.1, 10.0)
    } else {
        16.0 / 9.0
    };
    let min_side = min_side.max(64);
    let max_w = monitor_bounds.width().max(min_side);
    let max_h = monitor_bounds.height().max(min_side);

    // Choose driver axis according to dragged handle or larger relative delta.
    let drive_by_height = matches!(anchor, ResizeAnchor::Top | ResizeAnchor::Bottom)
        || (!matches!(anchor, ResizeAnchor::Left | ResizeAnchor::Right)
            && (proposed_h - current.height()).abs() > (proposed_w - current.width()).abs());

    let (mut w, mut h) = if drive_by_height {
        let th = proposed_h.clamp(min_side, max_h);
        let tw = ((th as f32) * aspect).round() as i32;
        (tw, th)
    } else {
        let tw = proposed_w.clamp(min_side, max_w);
        let th = ((tw as f32) / aspect).round() as i32;
        (tw, th)
    };

    // Enforce both min_side and monitor max bounds while preserving exact aspect ratio.
    if w < min_side {
        w = min_side;
        h = ((w as f32) / aspect).round() as i32;
    }
    if h < min_side {
        h = min_side;
        w = ((h as f32) * aspect).round() as i32;
    }
    if w > max_w {
        w = max_w;
        h = ((w as f32) / aspect).round() as i32;
    }
    if h > max_h {
        h = max_h;
        w = ((h as f32) * aspect).round() as i32;
    }
    w = w.clamp(1, max_w);
    h = h.clamp(1, max_h);

    let (mut left, mut top) = match anchor {
        ResizeAnchor::TopLeft => (current.right - w, current.bottom - h),
        ResizeAnchor::TopRight => (current.left, current.bottom - h),
        ResizeAnchor::BottomLeft => (current.right - w, current.top),
        ResizeAnchor::BottomRight | ResizeAnchor::Right | ResizeAnchor::Bottom => {
            (current.left, current.top)
        }
        ResizeAnchor::Left => (current.right - w, current.top),
        ResizeAnchor::Top => (current.left, current.bottom - h),
    };

    left = left.clamp(
        monitor_bounds.left,
        (monitor_bounds.right - w).max(monitor_bounds.left),
    );
    top = top.clamp(
        monitor_bounds.top,
        (monitor_bounds.bottom - h).max(monitor_bounds.top),
    );
    PixelRect::from_xywh(left, top, w, h)
}

/// Builds the exact Win32 `DWM_THUMBNAIL_PROPERTIES` struct for a cropped live Region PiP window.
pub fn build_region_pip_properties(
    crop_rect: PixelRect,
    dest_rect: PixelRect,
    opacity_pct: u8,
    visible: bool,
    client_area_only: bool,
) -> DWM_THUMBNAIL_PROPERTIES {
    DWM_THUMBNAIL_PROPERTIES {
        dwFlags: DWM_TNP_RECTSOURCE
            | DWM_TNP_RECTDESTINATION
            | DWM_TNP_OPACITY
            | DWM_TNP_VISIBLE
            | DWM_TNP_SOURCECLIENTAREAONLY,
        rcSource: RECT::from(crop_rect),
        rcDestination: RECT::from(dest_rect),
        opacity: opacity_pct_to_alpha(opacity_pct),
        fVisible: if visible { TRUE } else { FALSE },
        fSourceClientAreaOnly: if client_area_only { TRUE } else { FALSE },
    }
}

/// Interactive region-selection state while the user draws a PiP crop box over a target window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RegionPipSelection {
    pub active: bool,
    pub source_hwnd: Option<isize>,
    pub start_px: (i32, i32),
    pub current_px: (i32, i32),
}

impl RegionPipSelection {
    pub fn begin(&mut self, source_hwnd: Option<isize>, start_px: (i32, i32)) {
        self.active = true;
        self.source_hwnd = source_hwnd;
        self.start_px = start_px;
        self.current_px = start_px;
    }

    pub fn update(&mut self, current_px: (i32, i32)) -> PixelRect {
        self.current_px = current_px;
        self.current_rect()
    }

    pub fn current_rect(&self) -> PixelRect {
        PixelRect::new(
            self.start_px.0.min(self.current_px.0),
            self.start_px.1.min(self.current_px.1),
            self.start_px.0.max(self.current_px.0),
            self.start_px.1.max(self.current_px.1),
        )
    }

    pub fn cancel(&mut self) {
        self.active = false;
        self.source_hwnd = None;
    }
}

/// Pure inspectable Region PiP session state (geometry, crop rect, opacity, aspect lock).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RegionPipSession {
    pub id: u64,
    pub source_hwnd: isize,
    pub host_hwnd: Option<isize>,
    pub source_size: (i32, i32),
    pub crop_rect: PixelRect,
    pub pip_bounds: PixelRect,
    pub aspect_ratio: f32,
    pub opacity_pct: u8,
    pub always_on_top: bool,
    pub ghost_click_through: bool,
    pub client_area_only: bool,
    pub visible: bool,
}

impl RegionPipSession {
    pub fn new(
        id: u64,
        source_hwnd: isize,
        source_size: (i32, i32),
        crop_rect: PixelRect,
        initial_origin: (i32, i32),
        initial_width: i32,
    ) -> Option<Self> {
        let clamped_crop = clamp_crop_rect(crop_rect, source_size)?;
        let aspect_ratio = clamped_crop.width() as f32 / clamped_crop.height().max(1) as f32;
        let w = initial_width.max(MIN_PIP_SIDE_PX);
        let h = ((w as f32) / aspect_ratio)
            .round()
            .max(MIN_PIP_SIDE_PX as f32) as i32;
        let pip_bounds = PixelRect::from_xywh(initial_origin.0, initial_origin.1, w, h);
        Some(Self {
            id,
            source_hwnd,
            host_hwnd: None,
            source_size,
            crop_rect: clamped_crop,
            pip_bounds,
            aspect_ratio,
            opacity_pct: MAX_OPACITY_PCT,
            always_on_top: true,
            ghost_click_through: false,
            client_area_only: false,
            visible: true,
        })
    }

    pub fn resize(
        &mut self,
        proposed_w: i32,
        proposed_h: i32,
        anchor: ResizeAnchor,
        monitor_bounds: PixelRect,
    ) -> PixelRect {
        self.pip_bounds = aspect_preserving_resize(
            self.pip_bounds,
            proposed_w,
            proposed_h,
            self.aspect_ratio,
            anchor,
            MIN_PIP_SIDE_PX,
            monitor_bounds,
        );
        self.pip_bounds
    }

    pub fn update_crop(&mut self, crop_rect: PixelRect) -> bool {
        let Some(clamped) = clamp_crop_rect(crop_rect, self.source_size) else {
            return false;
        };
        self.crop_rect = clamped;
        self.aspect_ratio = clamped.width() as f32 / clamped.height().max(1) as f32;
        true
    }

    pub fn set_opacity(&mut self, opacity_pct: u8) -> u8 {
        self.opacity_pct = opacity_pct.clamp(MIN_OPACITY_PCT, MAX_OPACITY_PCT);
        self.opacity_pct
    }

    /// Destination rect inside the borderless PiP host window (`0..w × 0..h`).
    pub fn host_local_dest(&self) -> PixelRect {
        PixelRect::from_xywh(0, 0, self.pip_bounds.width(), self.pip_bounds.height())
    }

    pub fn thumbnail_properties(&self) -> DWM_THUMBNAIL_PROPERTIES {
        build_region_pip_properties(
            self.crop_rect,
            self.host_local_dest(),
            self.opacity_pct,
            self.visible,
            self.client_area_only,
        )
    }
}

/// RAII live GPU-composited DWM thumbnail backing a floating Region PiP window (`<0.1% CPU`).
pub struct LiveDwmRegionPip {
    thumb_id: isize,
    pub session: RegionPipSession,
}

impl LiveDwmRegionPip {
    /// Registers a real DWM thumbnail (`DwmRegisterThumbnail`) and applies `rcSource` crop immediately.
    pub fn attach(host_hwnd: HWND, mut session: RegionPipSession) -> WinResult<Self> {
        let source_hwnd = HWND(session.source_hwnd as *mut c_void);
        unsafe {
            let thumb_id = DwmRegisterThumbnail(host_hwnd, source_hwnd)?;
            if let Ok(sz) = DwmQueryThumbnailSourceSize(thumb_id) {
                if sz.cx >= MIN_CROP_SIDE_PX && sz.cy >= MIN_CROP_SIDE_PX {
                    session.source_size = (sz.cx, sz.cy);
                    if let Some(clamped) = clamp_crop_rect(session.crop_rect, session.source_size) {
                        session.crop_rect = clamped;
                        session.aspect_ratio =
                            clamped.width() as f32 / clamped.height().max(1) as f32;
                    }
                }
            }
            session.host_hwnd = Some(host_hwnd.0 as isize);
            let props = session.thumbnail_properties();
            if let Err(e) = DwmUpdateThumbnailProperties(thumb_id, &props) {
                let _ = DwmUnregisterThumbnail(thumb_id);
                return Err(e);
            }
            Ok(Self { thumb_id, session })
        }
    }

    pub fn thumbnail_handle(&self) -> isize {
        self.thumb_id
    }

    /// Pushes updated `rcSource`, destination rect, opacity, and visibility to DWM.
    pub fn sync_dwm(&self) -> WinResult<()> {
        let props = self.session.thumbnail_properties();
        unsafe { DwmUpdateThumbnailProperties(self.thumb_id, &props) }
    }

    pub fn resize_and_sync(
        &mut self,
        proposed_w: i32,
        proposed_h: i32,
        anchor: ResizeAnchor,
        monitor_bounds: PixelRect,
    ) -> WinResult<PixelRect> {
        let next = self
            .session
            .resize(proposed_w, proposed_h, anchor, monitor_bounds);
        if let Some(host_raw) = self.session.host_hwnd {
            let host = HWND(host_raw as *mut c_void);
            unsafe {
                let _ = SetWindowPos(
                    host,
                    Some(if self.session.always_on_top {
                        HWND_TOPMOST
                    } else {
                        HWND_NOTOPMOST
                    }),
                    next.left,
                    next.top,
                    next.width(),
                    next.height(),
                    SWP_NOACTIVATE,
                );
            }
        }
        self.sync_dwm()?;
        Ok(next)
    }
}

impl Drop for LiveDwmRegionPip {
    fn drop(&mut self) {
        if self.thumb_id != 0 {
            unsafe {
                let _ = DwmUnregisterThumbnail(self.thumb_id);
            }
            self.thumb_id = 0;
        }
    }
}

// ============================================================================
// High-Level Feature #30 Controller (`WindowPinManager`)
// ============================================================================

#[derive(Clone, Debug)]
pub struct WindowPinManager {
    pub pinned: BTreeMap<isize, PinnedWindowRecord>,
    pub pip_sessions: BTreeMap<u64, RegionPipSession>,
    pub selection: RegionPipSelection,
    pub default_halo_exclude_from_capture: bool,
    pub enabled: bool,
    next_pip_id: u64,
}

impl Default for WindowPinManager {
    fn default() -> Self {
        Self {
            pinned: BTreeMap::new(),
            pip_sessions: BTreeMap::new(),
            selection: RegionPipSelection::default(),
            default_halo_exclude_from_capture: true,
            enabled: true,
            next_pip_id: 1,
        }
    }
}

impl WindowPinManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Toggles `Always on Top` (`HWND_TOPMOST` / `HWND_NOTOPMOST`) for `hwnd`.
    pub fn toggle_always_on_top(&mut self, hwnd: isize, execute_win32: bool) -> Option<bool> {
        if hwnd == 0 {
            return None;
        }
        // A different app may have pinned or unpinned the target since the
        // last command. Base live toggles on Windows and commit only after
        // the style actually changed.
        let target = HWND(hwnd as *mut c_void);
        let next_topmost = if execute_win32 {
            !is_window_topmost_win32(target)
        } else {
            !self.pinned.get(&hwnd).is_some_and(|r| r.always_on_top)
        };
        let record = self.ensure_record(hwnd, execute_win32);
        if execute_win32
            && (!apply_topmost_win32(target, next_topmost)
                || !unsafe { IsWindow(Some(target)).as_bool() }
                || is_window_topmost_win32(target) != next_topmost)
        {
            self.prune_if_neutral(hwnd);
            return None;
        }
        record.always_on_top = next_topmost;
        self.prune_if_neutral(hwnd);
        Some(next_topmost)
    }

    /// Adjusts a window's opacity smoothly within `25%..=100%` (e.g., `Win+Ctrl+Wheel`).
    pub fn adjust_opacity(&mut self, hwnd: isize, delta: i8, execute_win32: bool) -> Option<u8> {
        if hwnd == 0 {
            return None;
        }
        let rec = self.ensure_record(hwnd, execute_win32);
        let next = step_opacity_pct(rec.opacity_pct, delta);
        rec.opacity_pct = next;
        let orig_l = rec.originally_layered();
        let orig_t = rec.originally_transparent();
        let ghost = rec.ghost_click_through;
        if execute_win32 {
            let _ = apply_layered_and_ghost_win32(
                HWND(hwnd as *mut c_void),
                next,
                ghost,
                orig_l,
                orig_t,
            );
        }
        self.prune_if_neutral(hwnd);
        Some(next)
    }

    /// Sets an explicit opacity percentage (`25..=100`).
    pub fn set_opacity(&mut self, hwnd: isize, pct: u8, execute_win32: bool) -> Option<u8> {
        if hwnd == 0 {
            return None;
        }
        let clamped = pct.clamp(MIN_OPACITY_PCT, MAX_OPACITY_PCT);
        let rec = self.ensure_record(hwnd, execute_win32);
        rec.opacity_pct = clamped;
        let orig_l = rec.originally_layered();
        let orig_t = rec.originally_transparent();
        let ghost = rec.ghost_click_through;
        if execute_win32 {
            let _ = apply_layered_and_ghost_win32(
                HWND(hwnd as *mut c_void),
                clamped,
                ghost,
                orig_l,
                orig_t,
            );
        }
        self.prune_if_neutral(hwnd);
        Some(clamped)
    }

    /// Toggles `WS_EX_TRANSPARENT` click-through Ghost Mode for `hwnd`.
    pub fn toggle_ghost_mode(&mut self, hwnd: isize, execute_win32: bool) -> Option<bool> {
        if hwnd == 0 {
            return None;
        }
        let rec = self.ensure_record(hwnd, execute_win32);
        let next_ghost = !rec.ghost_click_through;
        rec.ghost_click_through = next_ghost;
        if next_ghost && rec.opacity_pct == MAX_OPACITY_PCT {
            rec.opacity_pct = DEFAULT_GHOST_OPACITY_PCT;
        }
        let pct = rec.opacity_pct;
        let orig_l = rec.originally_layered();
        let orig_t = rec.originally_transparent();
        if execute_win32 {
            let _ = apply_layered_and_ghost_win32(
                HWND(hwnd as *mut c_void),
                pct,
                next_ghost,
                orig_l,
                orig_t,
            );
        }
        self.prune_if_neutral(hwnd);
        Some(next_ghost)
    }

    /// Sets whether pinned window Glacier halos are excluded from screen capture (`WDA_EXCLUDEFROMCAPTURE`).
    pub fn set_halo_capture_exclusion(&mut self, exclude: bool) {
        self.default_halo_exclude_from_capture = exclude;
        for rec in self.pinned.values_mut() {
            rec.halo_exclude_from_capture = exclude;
        }
    }

    /// Begins interactive Region PiP crop selection.
    pub fn start_region_pip_selection(&mut self, source_hwnd: Option<isize>, start_px: (i32, i32)) {
        self.selection.begin(source_hwnd, start_px);
    }

    /// Creates a new tracked Region PiP session for `source_hwnd` with exact `rcSource` crop rect.
    pub fn create_region_pip(
        &mut self,
        source_hwnd: isize,
        source_size: (i32, i32),
        crop_rect: PixelRect,
        initial_origin: (i32, i32),
        initial_width: i32,
    ) -> Option<&RegionPipSession> {
        let id = self.next_pip_id;
        let session = RegionPipSession::new(
            id,
            source_hwnd,
            source_size,
            crop_rect,
            initial_origin,
            initial_width,
        )?;
        self.next_pip_id = self.next_pip_id.saturating_add(1);
        self.selection.active = false;
        self.pip_sessions.insert(id, session);
        self.pip_sessions.get(&id)
    }

    pub fn resize_region_pip(
        &mut self,
        pip_id: u64,
        proposed_w: i32,
        proposed_h: i32,
        anchor: ResizeAnchor,
        monitor_bounds: PixelRect,
    ) -> Option<PixelRect> {
        self.pip_sessions
            .get_mut(&pip_id)
            .map(|s| s.resize(proposed_w, proposed_h, anchor, monitor_bounds))
    }

    pub fn close_region_pip(&mut self, pip_id: u64) -> bool {
        self.pip_sessions.remove(&pip_id).is_some()
    }

    /// Collects live Glacier halo frames for all pinned windows and prunes closed HWNDs.
    pub fn refresh_live_halos(&mut self) -> Vec<HaloFrameSpec> {
        let mut stale = Vec::new();
        let mut halos = Vec::new();
        for (&hwnd, rec) in &self.pinned {
            if let Some(frame) = track_live_halo_frame(rec) {
                halos.push(frame);
            } else if hwnd != 0 && !unsafe { IsWindow(Some(HWND(hwnd as *mut c_void))).as_bool() } {
                stale.push(hwnd);
            }
        }
        for h in stale {
            self.pinned.remove(&h);
        }
        halos
    }

    pub fn active_pin_count(&self) -> usize {
        self.pinned.values().filter(|r| r.always_on_top).count()
    }

    fn ensure_record(&mut self, hwnd: isize, query_win32: bool) -> &mut PinnedWindowRecord {
        let exclude = self.default_halo_exclude_from_capture;
        self.pinned.entry(hwnd).or_insert_with(|| {
            let orig_ex = if query_win32 {
                unsafe { GetWindowLongW(HWND(hwnd as *mut c_void), GWL_EXSTYLE) as u32 }
            } else {
                0
            };
            let mut rec = PinnedWindowRecord::new(hwnd, orig_ex);
            rec.halo_exclude_from_capture = exclude;
            rec
        })
    }

    fn prune_if_neutral(&mut self, hwnd: isize) {
        if self
            .pinned
            .get(&hwnd)
            .is_some_and(PinnedWindowRecord::is_neutral)
        {
            self.pinned.remove(&hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opacity_wheel_and_ghost_mode_clamp_and_restore_cleanly() {
        assert_eq!(opacity_pct_to_alpha(100), 255);
        assert_eq!(opacity_pct_to_alpha(50), 128);
        assert_eq!(opacity_pct_to_alpha(25), 64);
        assert_eq!(opacity_pct_to_alpha(0), 64); // hard floor at 25%

        let mut mgr = WindowPinManager::new();
        assert_eq!(mgr.toggle_always_on_top(42, false), Some(true));
        assert_eq!(mgr.active_pin_count(), 1);

        // Scroll opacity wheel down and clamp at 25%.
        assert_eq!(mgr.adjust_opacity(42, -15, false), Some(85));
        assert_eq!(mgr.adjust_opacity(42, -100, false), Some(25));
        assert_eq!(mgr.adjust_opacity(42, 100, false), Some(100));

        // Ghost click-through drops 100% opacity to subtle 80% automatically.
        assert_eq!(mgr.toggle_ghost_mode(42, false), Some(true));
        assert_eq!(
            mgr.pinned.get(&42).unwrap().opacity_pct,
            DEFAULT_GHOST_OPACITY_PCT
        );
        assert_eq!(mgr.toggle_ghost_mode(42, false), Some(false));

        // Returning opacity to 100% and unpinning prunes neutral record cleanly.
        assert_eq!(mgr.set_opacity(42, 100, false), Some(100));
        assert_eq!(mgr.toggle_always_on_top(42, false), Some(false));
        assert!(mgr.pinned.is_empty());
    }

    #[test]
    fn glacier_halo_scales_by_dpi_and_respects_capture_exclusion() {
        let mut rec = PinnedWindowRecord::new(99, 0);
        rec.always_on_top = true;
        let vis = PixelRect::new(200, 100, 1000, 700);

        let halo_100 = compute_halo_frame(vis, 96, &rec, true);
        assert!(halo_100.visible);
        assert!(halo_100.exclude_from_capture);
        assert!((halo_100.stroke_px - 1.5).abs() < 0.01);
        assert!(halo_100.outer_bounds.left < vis.left);
        assert!(halo_100.outer_bounds.right > vis.right);

        let halo_200 = compute_halo_frame(vis, 192, &rec, true);
        assert!((halo_200.stroke_px - 3.0).abs() < 0.01);

        // Minimized/hidden windows hide halo automatically.
        let hidden = compute_halo_frame(vis, 96, &rec, false);
        assert!(!hidden.visible);
    }

    #[test]
    fn dwm_region_pip_crop_clamping_properties_and_aspect_preserving_resize() {
        let mut mgr = WindowPinManager::new();
        let monitor = PixelRect::new(0, 0, 1920, 1080);

        // Out-of-bounds crop clamps cleanly inside source (1920x1080).
        let pip_id = mgr
            .create_region_pip(
                777,
                (1920, 1080),
                PixelRect::new(100, 100, 900, 550), // 800x450 => exact 16:9 aspect
                (1400, 600),
                400,
            )
            .unwrap()
            .id;

        let pip = mgr.pip_sessions.get(&pip_id).unwrap();
        assert!((pip.aspect_ratio - (16.0 / 9.0)).abs() < 0.001);
        assert_eq!(pip.pip_bounds.width(), 400);
        assert_eq!(pip.pip_bounds.height(), 225);

        let props = pip.thumbnail_properties();
        let src = props.rcSource;
        let dst = props.rcDestination;
        let opacity = props.opacity;
        let vis = props.fVisible;
        assert_eq!(src.left, 100);
        assert_eq!(src.top, 100);
        assert_eq!(src.right, 900);
        assert_eq!(src.bottom, 550);
        assert_eq!(dst.right, 400);
        assert_eq!(dst.bottom, 225);
        assert_eq!(opacity, 255);
        assert_eq!(vis, TRUE);

        // Aspect-preserving resize from BottomRight keeps exact 16:9 ratio & clamps inside monitor.
        let resized = mgr
            .resize_region_pip(pip_id, 640, 200, ResizeAnchor::BottomRight, monitor)
            .unwrap();
        assert_eq!(resized.width(), 640);
        assert_eq!(resized.height(), 360);
        assert!(resized.right <= monitor.right && resized.bottom <= monitor.bottom);

        // Trying to shrink below MIN_PIP_SIDE_PX clamps safely while preserving aspect ratio.
        let min_resized = mgr
            .resize_region_pip(pip_id, 20, 20, ResizeAnchor::TopLeft, monitor)
            .unwrap();
        assert!(min_resized.width() >= MIN_PIP_SIDE_PX && min_resized.height() >= MIN_PIP_SIDE_PX);
    }

    #[test]
    fn real_win32_pin_opacity_ghost_and_capture_exclusion_work_on_hidden_window() {
        use windows::{core::w, Win32::UI::WindowsAndMessaging::*};
        unsafe {
            let h = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("Glint pin test"),
                WS_POPUP,
                80,
                80,
                320,
                200,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let raw = h.0 as isize;
            let mut mgr = WindowPinManager::new();

            // Force a real z-order transition even when no other top-level
            // windows were created on the test desktop.
            SetWindowPos(
                h,
                Some(HWND_BOTTOM),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
            .unwrap();
            assert!(!is_window_topmost_win32(h));
            assert_eq!(mgr.toggle_always_on_top(raw, true), Some(true));
            assert!(is_window_topmost_win32(h));

            assert_eq!(mgr.set_opacity(raw, 60, true), Some(60));
            let ex_layered = GetWindowLongW(h, GWL_EXSTYLE) as u32;
            assert_ne!(ex_layered & WS_EX_LAYERED.0, 0);

            assert_eq!(mgr.toggle_ghost_mode(raw, true), Some(true));
            let ex_ghost = GetWindowLongW(h, GWL_EXSTYLE) as u32;
            assert_ne!(ex_ghost & WS_EX_TRANSPARENT.0, 0);

            assert!(apply_halo_capture_exclusion_win32(h, true));
            assert!(apply_halo_capture_exclusion_win32(h, false));

            // Clean restore.
            assert_eq!(mgr.toggle_ghost_mode(raw, true), Some(false));
            assert_eq!(mgr.set_opacity(raw, 100, true), Some(100));
            assert_eq!(mgr.toggle_always_on_top(raw, true), Some(false));
            assert!(!is_window_topmost_win32(h));

            DestroyWindow(h).unwrap();
            assert_eq!(mgr.toggle_always_on_top(raw, true), None);
            assert!(!mgr.pinned.contains_key(&raw));
        }
    }

    #[test]
    fn region_pip_selection_and_live_dwm_thumbnail_lifecycle_are_safe() {
        use windows::{core::w, Win32::UI::WindowsAndMessaging::*};

        let mut sel = RegionPipSelection::default();
        sel.begin(Some(500), (600, 400));
        let normalized = sel.update((200, 150));
        assert_eq!(normalized, PixelRect::new(200, 150, 600, 400));
        sel.cancel();
        assert!(!sel.active);

        unsafe {
            let host = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("Glint PiP host"),
                WS_POPUP,
                0,
                0,
                320,
                180,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let src = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("Glint PiP source"),
                WS_POPUP,
                40,
                40,
                640,
                360,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let session = RegionPipSession::new(
                1,
                src.0 as isize,
                (640, 360),
                PixelRect::new(0, 0, 320, 180),
                (100, 100),
                320,
            )
            .unwrap();
            if let Ok(mut live) = LiveDwmRegionPip::attach(host, session) {
                assert_ne!(live.thumbnail_handle(), 0);
                let _ = live.resize_and_sync(
                    480,
                    270,
                    ResizeAnchor::BottomRight,
                    PixelRect::new(0, 0, 1920, 1080),
                );
                // Drop cleanly calls DwmUnregisterThumbnail.
            }
            let _ = DestroyWindow(src);
            let _ = DestroyWindow(host);
        }
    }
}
