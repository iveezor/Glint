//! Adaptive Responsive Nightfall Floating Dock Layout Engine.
//!
//! Consumes `ThemeTokens`, `ResponsiveMetrics`, and `AdaptiveBudget` to produce
//! mathematically clamped, zero-overflow dock layouts across every viewport from
//! 720p laptops and portrait side monitors to 3440x1440 ultrawides and 4K@200%,
//! even with 20–40+ pinned/running apps and extreme optical scaling.
//!
//! Also provides:
//! - Specular rim lighting geometry & Direct2D capsule path construction.
//! - C1-continuous hover arch curves and smooth-max sweep transitions.
//! - Liquid Prism cursor velocity-stretch ellipse & magnetic icon pose math.

use crate::{
    paint::{b, Box2},
    suite::perf::AdaptiveBudget,
    theme_studio::{DockCompaction, ResponsiveMetrics, ThemeTokens},
};
use serde::{Deserialize, Serialize};
use windows::{
    core::{Interface, Result as WinResult},
    Win32::Graphics::Direct2D::{
        Common::{
            D2D1_BEZIER_SEGMENT, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED, D2D_RECT_F,
        },
        ID2D1Factory, ID2D1Geometry, D2D1_ROUNDED_RECT,
    },
};
use windows_numerics::Vector2;

/// Cubic Bezier circle approximation constant (`4 * (sqrt(2) - 1) / 3`).
const BEZIER_KAPPA: f32 = 0.552_284_8;
const BASE_ICON_SIZE: f32 = 28.0;
const BASE_ICON_STRIDE: f32 = 32.0;
const MIN_ICON_SIZE: f32 = 20.0;
const MIN_ICON_STRIDE: f32 = 23.0;
const MAX_ICON_SIZE: f32 = 38.0;

/// High-level dock composition mode coordinated with Multi-Monitor (#14) and Top Menu Bar (#47).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockStyleMode {
    /// Glint's signature 6-pill Nightfall segmented dock (Clock, Status, Center, Apps, CPU, Desk).
    #[default]
    FullSegmented,
    /// Pure bottom launcher when Top Menu Bar (#47) hosts system status & center pill:
    /// renders only the Apps+Stacks capsule and Exposé/Desktop pill.
    PureAppLauncher,
    /// Ultra-clean secondary-display strip (Apps+Stacks capsule only) for side/vertical monitors.
    MinimalSide,
}

/// Identifies each semantic capsule inside the redesigned Nightfall dock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockPillKind {
    Clock,
    Status,
    Center,
    Apps,
    Cpu,
    Desktop,
}

/// Specular rim lighting and backdrop optical geometry for a single dock capsule.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpecularRimSpec {
    pub capsule: Box2,
    pub corner_radius: f32,
    pub stroke_thickness: f32,
    /// Horizontal top-edge specular sheen line `(x0, x1, y)`.
    pub top_sheen_x0: f32,
    pub top_sheen_x1: f32,
    pub top_sheen_y: f32,
    pub top_sheen_opacity: f32,
    pub rim_stops: [(f32, u32); 3],
    pub surface_stops: [(f32, u32); 3],
    pub effective_blur_sigma: f32,
}

impl SpecularRimSpec {
    /// Builds optical rim geometry from capsule bounds, `ThemeTokens`, DPI scale, and `AdaptiveBudget`.
    pub fn for_capsule(
        capsule: Box2,
        tokens: &ThemeTokens,
        dpi_scale: f32,
        budget: &AdaptiveBudget,
    ) -> Self {
        let max_r = (capsule.w * 0.5).min(capsule.h * 0.5).max(1.0);
        let corner_radius = tokens.scaled_radius(capsule.h * 0.5).clamp(4.0, max_r);
        let dpi = dpi_scale.max(0.5);
        // Snap hairline thickness toward crisp physical pixel coverage on high-DPI panels.
        let base_stroke = if tokens.palette.surface_mid == 0xff00_0000 {
            0.62
        } else {
            0.74
        };
        let stroke_thickness = ((base_stroke * dpi).max(0.5) / dpi).clamp(0.5, 1.5);
        let inset = (corner_radius * 0.82).min(capsule.w * 0.42);
        let top_sheen_x0 = capsule.x + inset;
        let top_sheen_x1 = (capsule.x + capsule.w - inset).max(top_sheen_x0);
        let top_sheen_y = capsule.y + stroke_thickness * 0.5;
        let top_sheen_opacity = (tokens.optics.specular_rim_opacity * 1.15).clamp(0.0, 0.85);
        let low_spec = !budget.blur_enabled || budget.blur_sigma_scale < 0.75;
        let effective_blur_sigma = if !budget.blur_enabled {
            0.0
        } else {
            tokens.effective_frost_sigma(dpi, false, low_spec)
                * budget.blur_sigma_scale.clamp(0.0, 1.0)
        };
        Self {
            capsule,
            corner_radius,
            stroke_thickness,
            top_sheen_x0,
            top_sheen_x1,
            top_sheen_y,
            top_sheen_opacity,
            rim_stops: tokens.rim_stops(),
            surface_stops: tokens.surface_stops(),
            effective_blur_sigma,
        }
    }

    /// Converts capsule geometry into a Direct2D `D2D1_ROUNDED_RECT`.
    pub fn d2d_rounded_rect(&self) -> D2D1_ROUNDED_RECT {
        D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: self.capsule.x,
                top: self.capsule.y,
                right: self.capsule.x + self.capsule.w,
                bottom: self.capsule.y + self.capsule.h,
            },
            radiusX: self.corner_radius,
            radiusY: self.corner_radius,
        }
    }
}

/// Complete geometry of one positioned dock capsule.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DockCapsule {
    pub kind: DockPillKind,
    pub rect: Box2,
    pub rim: SpecularRimSpec,
}

/// Geometry of one icon slot inside the Apps capsule.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DockIconSlot {
    pub index: usize,
    pub row: usize,
    pub col: usize,
    pub cell: Box2,
    pub icon_rect: Box2,
    pub is_overflow_pill: bool,
}

/// Complete computed layout for the redesigned floating Nightfall dock.
#[derive(Clone, Debug, PartialEq)]
pub struct DockRedesignLayout {
    pub style: DockStyleMode,
    pub compaction: DockCompaction,
    pub viewport_w: f32,
    pub viewport_h: f32,
    pub dpi_scale: f32,
    pub safe_margin_x: f32,
    pub top_reserved_dip: f32,
    pub bottom_margin_dip: f32,
    pub pill_height: f32,
    pub center_pill_height: f32,
    pub gap: f32,
    pub capsules: Vec<DockCapsule>,
    pub apps_capsule: Box2,
    pub icon_size: f32,
    pub icon_stride: f32,
    pub app_cols: usize,
    pub app_rows: usize,
    pub visible_slots: usize,
    pub total_requested_slots: usize,
    pub overflow_count: usize,
    pub icon_slots: Vec<DockIconSlot>,
    pub bounding_box: Box2,
}

impl DockRedesignLayout {
    /// Computes an adaptive, guaranteed-non-overflowing dock layout for any viewport, DPI,
    /// `ThemeTokens`, `AdaptiveBudget`, `DockStyleMode`, app count, and optional top bar reserve.
    pub fn compute(
        base_metrics: &ResponsiveMetrics,
        tokens: &ThemeTokens,
        budget: &AdaptiveBudget,
        style: DockStyleMode,
        app_count: usize,
        top_reserved_dip: f32,
    ) -> Self {
        let tokens = tokens.clamped();
        let metrics = base_metrics.with_tokens(&tokens);
        let vp_w = metrics.viewport_w;
        let vp_h = metrics.viewport_h;
        let dpi_scale = metrics.dpi_scale;
        let safe_x = metrics.safe_margin_x;
        let bottom_margin = metrics.safe_margin_bottom;
        let top_reserve = top_reserved_dip.max(0.0).min((vp_h * 0.25).max(0.0));
        let max_total_w = metrics
            .dock_max_total_w
            .min((vp_w - 2.0 * safe_x).max(160.0))
            .max(160.0);

        let dock_scale = tokens.optics.dock_scale;
        let base_pill_h = match metrics.compaction {
            DockCompaction::Full => (35.0 * dock_scale).clamp(30.0, 48.0),
            DockCompaction::Compact | DockCompaction::SplitStacked => {
                (34.0 * dock_scale).clamp(28.0, 44.0)
            }
        };
        let center_pill_h = match metrics.compaction {
            DockCompaction::Full => (42.0 * dock_scale).clamp(36.0, 54.0),
            DockCompaction::Compact | DockCompaction::SplitStacked => {
                (38.0 * dock_scale).clamp(34.0, 48.0)
            }
        };
        let mut gap = metrics.dock_gap.clamp(4.0, 18.0);
        let bottom_y = (vp_h - bottom_margin).max(top_reserve + base_pill_h);

        // Total slots = Start/Home button + `app_count` (or just `app_count.max(1)` on minimal side).
        let total_requested_slots = match style {
            DockStyleMode::MinimalSide => app_count.max(1),
            DockStyleMode::FullSegmented | DockStyleMode::PureAppLauncher => app_count + 1,
        };

        let ideal_icon = (BASE_ICON_SIZE * dock_scale).clamp(MIN_ICON_SIZE, MAX_ICON_SIZE);
        let ideal_stride =
            (BASE_ICON_STRIDE * dock_scale).clamp(MIN_ICON_STRIDE, MAX_ICON_SIZE + 6.0);
        let pad_x = (9.0 * dock_scale).clamp(6.0, 12.0);
        let max_dock_h = ((vp_h - top_reserve - bottom_margin) * 0.32).max(base_pill_h + 4.0);

        let mut capsules: Vec<DockCapsule> = Vec::with_capacity(6);
        let apps_capsule: Box2;
        let icon_size: f32;
        let icon_stride: f32;
        let app_cols: usize;
        let app_rows: usize;
        let visible_slots: usize;
        let overflow_count: usize;

        match style {
            DockStyleMode::MinimalSide => {
                let fitted = fit_apps_capsule(
                    total_requested_slots,
                    max_total_w,
                    max_dock_h,
                    base_pill_h,
                    ideal_icon,
                    ideal_stride,
                    pad_x,
                );
                icon_size = fitted.icon_size;
                icon_stride = fitted.icon_stride;
                app_cols = fitted.cols;
                app_rows = fitted.rows;
                visible_slots = fitted.visible_slots;
                overflow_count = fitted.overflow_count;

                let x = center_clamped(vp_w, fitted.width, safe_x);
                apps_capsule = b(x, bottom_y - fitted.height, fitted.width, fitted.height);
                capsules.push(make_capsule(
                    DockPillKind::Apps,
                    apps_capsule,
                    &tokens,
                    dpi_scale,
                    budget,
                ));
            }
            DockStyleMode::PureAppLauncher => {
                let desk_w = match metrics.compaction {
                    DockCompaction::Full => (80.0 * dock_scale.min(1.15)).clamp(64.0, 96.0),
                    _ => (66.0 * dock_scale.min(1.10)).clamp(56.0, 80.0),
                };
                if max_total_w < desk_w + gap + 120.0 {
                    gap = 4.0;
                }
                let apps_budget = (max_total_w - desk_w - gap).max(100.0);
                let fitted = fit_apps_capsule(
                    total_requested_slots,
                    apps_budget,
                    max_dock_h,
                    base_pill_h,
                    ideal_icon,
                    ideal_stride,
                    pad_x,
                );
                icon_size = fitted.icon_size;
                icon_stride = fitted.icon_stride;
                app_cols = fitted.cols;
                app_rows = fitted.rows;
                visible_slots = fitted.visible_slots;
                overflow_count = fitted.overflow_count;

                let total_w = fitted.width + gap + desk_w;
                let start_x = center_clamped(vp_w, total_w, safe_x);
                apps_capsule = b(
                    start_x,
                    bottom_y - fitted.height,
                    fitted.width,
                    fitted.height,
                );
                let desk_rect = b(
                    start_x + fitted.width + gap,
                    bottom_y - base_pill_h,
                    desk_w,
                    base_pill_h,
                );
                capsules.push(make_capsule(
                    DockPillKind::Apps,
                    apps_capsule,
                    &tokens,
                    dpi_scale,
                    budget,
                ));
                capsules.push(make_capsule(
                    DockPillKind::Desktop,
                    desk_rect,
                    &tokens,
                    dpi_scale,
                    budget,
                ));
            }
            DockStyleMode::FullSegmented => {
                // Base wing widths before any compaction compression.
                let wing_scale = dock_scale.clamp(0.85, 1.15);
                let mut wing_widths = match metrics.compaction {
                    DockCompaction::Full => [
                        204.0 * wing_scale,
                        130.0 * wing_scale,
                        metrics.dock_center_pill_w.min(340.0),
                        110.0 * wing_scale,
                        80.0 * wing_scale,
                    ],
                    DockCompaction::Compact => [146.0, 106.0, 244.0, 90.0, 64.0],
                    DockCompaction::SplitStacked => [132.0, 98.0, 214.0, 82.0, 58.0],
                };
                let min_wing_widths = [104.0f32, 78.0, 168.0, 68.0, 48.0];

                let use_split_stacked = metrics.compaction == DockCompaction::SplitStacked
                    || max_total_w < (min_wing_widths.iter().sum::<f32>() + 5.0 * 4.0 + 140.0);

                if use_split_stacked {
                    let tier_gap = gap.clamp(6.0, 10.0);
                    let apps_max_h = (max_dock_h - center_pill_h - tier_gap).max(base_pill_h);
                    let fitted = fit_apps_capsule(
                        total_requested_slots,
                        max_total_w,
                        apps_max_h,
                        base_pill_h,
                        ideal_icon,
                        ideal_stride,
                        pad_x,
                    );
                    icon_size = fitted.icon_size;
                    icon_stride = fitted.icon_stride;
                    app_cols = fitted.cols;
                    app_rows = fitted.rows;
                    visible_slots = fitted.visible_slots;
                    overflow_count = fitted.overflow_count;

                    let apps_x = center_clamped(vp_w, fitted.width, safe_x);
                    apps_capsule = b(
                        apps_x,
                        bottom_y - fitted.height,
                        fitted.width,
                        fitted.height,
                    );

                    // Upper tier hosts Clock, Status, Center, CPU, Desk scaled cleanly into `max_total_w`.
                    let upper_gap = gap.min(8.0);
                    let sum_wings: f32 = wing_widths.iter().sum();
                    let upper_budget = (max_total_w - 4.0 * upper_gap).max(160.0);
                    if sum_wings > upper_budget {
                        let k = upper_budget / sum_wings;
                        for w in &mut wing_widths {
                            *w = (*w * k).floor().max(24.0);
                        }
                    }
                    let upper_total = wing_widths.iter().sum::<f32>() + 4.0 * upper_gap;
                    let mut x = center_clamped(vp_w, upper_total, safe_x);
                    let upper_bottom = (apps_capsule.y - tier_gap).max(top_reserve + center_pill_h);
                    let kinds = [
                        DockPillKind::Clock,
                        DockPillKind::Status,
                        DockPillKind::Center,
                        DockPillKind::Cpu,
                        DockPillKind::Desktop,
                    ];
                    for (idx, kind) in kinds.into_iter().enumerate() {
                        let h = if kind == DockPillKind::Center {
                            center_pill_h
                        } else {
                            base_pill_h
                        };
                        let w = wing_widths[idx];
                        capsules.push(make_capsule(
                            kind,
                            b(x, upper_bottom - h, w, h),
                            &tokens,
                            dpi_scale,
                            budget,
                        ));
                        x += w + upper_gap;
                    }
                    capsules.push(make_capsule(
                        DockPillKind::Apps,
                        apps_capsule,
                        &tokens,
                        dpi_scale,
                        budget,
                    ));
                } else {
                    // Single-row 6-pill Nightfall strip. Ensure apps have generous breathing room.
                    let wings_sum: f32 = wing_widths.iter().sum();
                    let desired_apps_min =
                        (2.0 * pad_x + 5.0 * MIN_ICON_STRIDE).min(max_total_w * 0.35);
                    if wings_sum + 5.0 * gap + desired_apps_min > max_total_w {
                        gap = gap.min(6.0);
                    }
                    let wings_sum_after_gap: f32 = wing_widths.iter().sum();
                    let available_for_wings =
                        (max_total_w - 5.0 * gap - desired_apps_min).max(200.0);
                    if wings_sum_after_gap > available_for_wings {
                        let ratio = available_for_wings / wings_sum_after_gap;
                        for (w, min_w) in wing_widths.iter_mut().zip(min_wing_widths) {
                            *w = (*w * ratio).max(min_w).floor();
                        }
                    }
                    // Final safety pass in case min_wing_widths summed slightly over on tight gaps.
                    let mut wings_total: f32 = wing_widths.iter().sum();
                    if wings_total + 5.0 * gap + 96.0 > max_total_w {
                        gap = 4.0;
                        let target = (max_total_w - 5.0 * gap - 96.0).max(160.0);
                        let k = target / wings_total;
                        for w in &mut wing_widths {
                            *w = (*w * k).floor().max(32.0);
                        }
                        wings_total = wing_widths.iter().sum();
                    }

                    let apps_budget = (max_total_w - wings_total - 5.0 * gap).max(96.0);
                    let fitted = fit_apps_capsule(
                        total_requested_slots,
                        apps_budget,
                        max_dock_h,
                        base_pill_h,
                        ideal_icon,
                        ideal_stride,
                        pad_x,
                    );
                    icon_size = fitted.icon_size;
                    icon_stride = fitted.icon_stride;
                    app_cols = fitted.cols;
                    app_rows = fitted.rows;
                    visible_slots = fitted.visible_slots;
                    overflow_count = fitted.overflow_count;

                    let row_total = wings_total + fitted.width + 5.0 * gap;
                    let mut x = center_clamped(vp_w, row_total, safe_x);
                    let ordered = [
                        (DockPillKind::Clock, wing_widths[0], base_pill_h),
                        (DockPillKind::Status, wing_widths[1], base_pill_h),
                        (DockPillKind::Center, wing_widths[2], center_pill_h),
                        (DockPillKind::Apps, fitted.width, fitted.height),
                        (DockPillKind::Cpu, wing_widths[3], base_pill_h),
                        (DockPillKind::Desktop, wing_widths[4], base_pill_h),
                    ];
                    let mut apps_box = Box2::default();
                    for (kind, w, h) in ordered {
                        let rect = b(x, bottom_y - h, w, h);
                        if kind == DockPillKind::Apps {
                            apps_box = rect;
                        }
                        capsules.push(make_capsule(kind, rect, &tokens, dpi_scale, budget));
                        x += w + gap;
                    }
                    apps_capsule = apps_box;
                }
            }
        }

        // Compute per-icon slots strictly inside `apps_capsule`.
        let mut icon_slots = Vec::with_capacity(visible_slots);
        let row_pitch = (icon_size + 8.0).max(base_pill_h);
        let content_w = app_cols as f32 * icon_stride;
        let inner_left = apps_capsule.x + ((apps_capsule.w - content_w) * 0.5).max(0.0);
        let top_pad = ((apps_capsule.h - (app_rows as f32 * row_pitch - (row_pitch - icon_size)))
            * 0.5)
            .max(2.0);
        for i in 0..visible_slots {
            let row = i / app_cols.max(1);
            let col = i % app_cols.max(1);
            let cell_x = inner_left + col as f32 * icon_stride;
            let cell_y = apps_capsule.y + top_pad + row as f32 * row_pitch;
            let cell = b(cell_x, cell_y, icon_stride, icon_size);
            let icon_x = cell_x + (icon_stride - icon_size) * 0.5;
            let icon_rect = b(icon_x, cell_y, icon_size, icon_size);
            let is_overflow_pill = overflow_count > 0 && i + 1 == visible_slots;
            icon_slots.push(DockIconSlot {
                index: i,
                row,
                col,
                cell,
                icon_rect,
                is_overflow_pill,
            });
        }

        let bounding_box = union_boxes(capsules.iter().map(|c| c.rect));
        Self {
            style,
            compaction: metrics.compaction,
            viewport_w: vp_w,
            viewport_h: vp_h,
            dpi_scale,
            safe_margin_x: safe_x,
            top_reserved_dip: top_reserve,
            bottom_margin_dip: bottom_margin,
            pill_height: base_pill_h,
            center_pill_height: center_pill_h,
            gap,
            capsules,
            apps_capsule,
            icon_size,
            icon_stride,
            app_cols,
            app_rows,
            visible_slots,
            total_requested_slots,
            overflow_count,
            icon_slots,
            bounding_box,
        }
    }

    /// Looks up a capsule by semantic `DockPillKind`.
    pub fn capsule(&self, kind: DockPillKind) -> Option<&DockCapsule> {
        self.capsules.iter().find(|c| c.kind == kind)
    }

    /// Hit-tests which capsule contains `(x, y)` in logical DIPs.
    pub fn hit_test_capsule(&self, x: f32, y: f32) -> Option<DockPillKind> {
        self.capsules
            .iter()
            .find(|c| c.rect.round_hit(x, y, c.rim.corner_radius))
            .map(|c| c.kind)
    }

    /// Hit-tests which icon slot contains `(x, y)` in logical DIPs.
    pub fn hit_test_icon(&self, x: f32, y: f32) -> Option<usize> {
        self.icon_slots
            .iter()
            .find(|slot| slot.cell.has(x, y))
            .map(|slot| slot.index)
    }

    /// Verifies mathematical layout invariants: zero monitor overflow and zero capsule overlap.
    pub fn satisfies_invariants(&self) -> bool {
        let eps = 0.05;
        for cap in &self.capsules {
            let r = cap.rect;
            if r.w <= 0.0 || r.h <= 0.0 {
                return false;
            }
            if r.x < self.safe_margin_x - eps
                || r.x + r.w > self.viewport_w - self.safe_margin_x + eps
                || r.y < self.top_reserved_dip - eps
                || r.y + r.h > self.viewport_h + eps
            {
                return false;
            }
        }
        for i in 0..self.capsules.len() {
            for j in (i + 1)..self.capsules.len() {
                if rects_overlap(self.capsules[i].rect, self.capsules[j].rect, eps) {
                    return false;
                }
            }
        }
        for slot in &self.icon_slots {
            let r = slot.icon_rect;
            if r.x < self.apps_capsule.x - eps
                || r.x + r.w > self.apps_capsule.x + self.apps_capsule.w + eps
            {
                return false;
            }
        }
        true
    }
}

struct FittedApps {
    width: f32,
    height: f32,
    icon_size: f32,
    icon_stride: f32,
    cols: usize,
    rows: usize,
    visible_slots: usize,
    overflow_count: usize,
}

fn fit_apps_capsule(
    requested_slots: usize,
    max_w: f32,
    max_h: f32,
    base_pill_h: f32,
    ideal_icon: f32,
    ideal_stride: f32,
    pad_x: f32,
) -> FittedApps {
    let slots = requested_slots.max(1);
    let inner_budget = (max_w - 2.0 * pad_x).max(MIN_ICON_STRIDE);

    // 1. Check if single row fits at ideal stride.
    let ideal_w = 2.0 * pad_x + slots as f32 * ideal_stride;
    if ideal_w <= max_w {
        return FittedApps {
            width: ideal_w.floor(),
            height: base_pill_h,
            icon_size: ideal_icon.min(base_pill_h - 6.0).max(MIN_ICON_SIZE),
            icon_stride: ideal_stride,
            cols: slots,
            rows: 1,
            visible_slots: slots,
            overflow_count: 0,
        };
    }

    // 2. Smoothly compact icon stride down to MIN_ICON_STRIDE on a single row.
    let single_stride = inner_budget / slots as f32;
    if single_stride >= MIN_ICON_STRIDE {
        let ratio = (single_stride / ideal_stride).clamp(0.5, 1.0);
        let icon_size = (ideal_icon * ratio)
            .clamp(MIN_ICON_SIZE, (single_stride - 2.0).max(MIN_ICON_SIZE))
            .min(base_pill_h - 4.0);
        let w = (2.0 * pad_x + slots as f32 * single_stride)
            .min(max_w)
            .floor();
        return FittedApps {
            width: w,
            height: base_pill_h,
            icon_size,
            icon_stride: single_stride,
            cols: slots,
            rows: 1,
            visible_slots: slots,
            overflow_count: 0,
        };
    }

    // 3. Multi-row compaction bounded cleanly by `max_h`.
    let max_cols_at_min = (inner_budget / MIN_ICON_STRIDE).floor().max(1.0) as usize;
    let min_row_step = MIN_ICON_SIZE + 8.0;
    let max_rows_by_h = if max_h > base_pill_h {
        1 + ((max_h - base_pill_h) / min_row_step).floor().max(0.0) as usize
    } else {
        1
    };
    let max_rows = max_rows_by_h.clamp(1, 3);
    let max_capacity = max_cols_at_min.saturating_mul(max_rows).max(1);

    let (visible_slots, overflow_count) = if slots <= max_capacity {
        (slots, 0)
    } else {
        let shown = max_capacity;
        // Reserve the final slot as a `+N` overflow launcher pill.
        let hidden = slots.saturating_sub(shown.saturating_sub(1));
        (shown, hidden)
    };

    let rows = visible_slots.div_ceil(max_cols_at_min).clamp(1, max_rows);
    let cols = visible_slots.div_ceil(rows).clamp(1, max_cols_at_min);
    let stride = (inner_budget / cols as f32).clamp(MIN_ICON_STRIDE, ideal_stride);
    let ratio = (stride / ideal_stride).clamp(0.5, 1.0);
    let icon_size = (ideal_icon * ratio)
        .clamp(MIN_ICON_SIZE, (stride - 2.0).max(MIN_ICON_SIZE))
        .min(base_pill_h - 4.0);
    let row_step = (icon_size + 8.0).max(base_pill_h * 0.92);
    let height = if rows == 1 {
        base_pill_h
    } else {
        (base_pill_h + (rows - 1) as f32 * row_step)
            .min(max_h)
            .floor()
    };
    let width = (2.0 * pad_x + cols as f32 * stride).min(max_w).floor();

    FittedApps {
        width,
        height,
        icon_size,
        icon_stride: stride,
        cols,
        rows,
        visible_slots,
        overflow_count,
    }
}

fn center_clamped(viewport_w: f32, span_w: f32, safe_x: f32) -> f32 {
    let min_x = safe_x;
    let max_x = (viewport_w - safe_x - span_w).max(min_x);
    ((viewport_w - span_w) * 0.5).round().clamp(min_x, max_x)
}

fn make_capsule(
    kind: DockPillKind,
    rect: Box2,
    tokens: &ThemeTokens,
    dpi_scale: f32,
    budget: &AdaptiveBudget,
) -> DockCapsule {
    DockCapsule {
        kind,
        rect,
        rim: SpecularRimSpec::for_capsule(rect, tokens, dpi_scale, budget),
    }
}

fn union_boxes(iter: impl Iterator<Item = Box2>) -> Box2 {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for r in iter {
        min_x = min_x.min(r.x);
        min_y = min_y.min(r.y);
        max_x = max_x.max(r.x + r.w);
        max_y = max_y.max(r.y + r.h);
    }
    if !min_x.is_finite() {
        Box2::default()
    } else {
        b(
            min_x,
            min_y,
            (max_x - min_x).max(0.0),
            (max_y - min_y).max(0.0),
        )
    }
}

pub fn rects_overlap(a: Box2, c: Box2, eps: f32) -> bool {
    a.x < c.x + c.w - eps && a.x + a.w > c.x + eps && a.y < c.y + c.h - eps && a.y + a.h > c.y + eps
}

// ============================================================================
// Hover Arch + Liquid Prism Velocity-Stretch Curve Math
// ============================================================================

/// Parameters describing the crown bulge lifted along the upper rim of the Apps capsule.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HoverArchCrown {
    pub center_x: f32,
    /// `0.0` = square icon tile (full arch), `1.0` = circular icon (softer arch).
    pub roundness: f32,
    pub scale: f32,
}

/// Evaluates the C1-continuous quartic hover arch lift `y <= 0` and slope `dy/dx` at `x`.
///
/// Mirrors Glint's signature Nightfall crown profile (`-height * (1 - t^2)^2`) scaled cleanly
/// for adaptive icon sizing and user `dock_scale`.
pub fn eval_hover_arch(x: f32, crown: HoverArchCrown) -> (f32, f32) {
    let scale = crown.scale.clamp(0.5, 1.5);
    let round = crown.roundness.clamp(0.0, 1.0);
    let radius = (30.0 - 4.5 * round) * scale;
    if radius <= 0.01 {
        return (0.0, 0.0);
    }
    let t = ((x - crown.center_x) / radius).clamp(-1.0, 1.0);
    let k = 1.0 - t * t;
    let height = (7.0 - 0.55 * round) * scale;
    let y = -height * k * k;
    let dy = 4.0 * height * t * k / radius;
    (y, dy)
}

/// Smooth-maximum travelling arch sweep between two hovered icons at normalized time `t in 0..=1`.
pub fn eval_hover_arch_sweep(
    x: f32,
    from: HoverArchCrown,
    to: HoverArchCrown,
    t: f32,
) -> (f32, f32) {
    let t = t.clamp(0.0, 1.0);
    let mid = HoverArchCrown {
        center_x: from.center_x + (to.center_x - from.center_x) * t,
        roundness: from.roundness + (to.roundness - from.roundness) * t,
        scale: from.scale + (to.scale - from.scale) * t,
    };
    let settle = t * (2.0 - t);
    let (y, dy) = eval_hover_arch(x, mid);
    let (s0, ds0) = eval_hover_arch(x, from);
    let (s1, ds1) = eval_hover_arch(x, to);
    let support = 0.9 * (s0 + (s1 - s0) * settle);
    let slope = 0.9 * (ds0 + (ds1 - ds0) * settle);
    let top = -(y.powi(4) + support.powi(4)).sqrt().sqrt();
    if top < -0.0001 {
        (
            top,
            (y.powi(3) * dy + support.powi(3) * slope) / top.powi(3),
        )
    } else {
        (0.0, 0.0)
    }
}

/// Computed Liquid Prism cursor glow ellipse & gradient origin offset for GPU composition.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiquidPrismGlowPose {
    pub visible: bool,
    pub center_x: f32,
    pub center_y: f32,
    pub radius_x: f32,
    pub radius_y: f32,
    pub origin_offset_x: f32,
    pub origin_offset_y: f32,
    pub opacity: f32,
    pub stops: [(f32, u32); 7],
}

/// Computes velocity-stretched Liquid Prism cursor glow parameters from cursor delta,
/// `ThemeTokens`, and `AdaptiveBudget` (respecting Gaming Auto-Yield and Reduce Motion).
pub fn compute_liquid_prism_glow(
    capsule: Box2,
    local_cursor: (f32, f32),
    velocity: (f32, f32),
    tokens: &ThemeTokens,
    budget: &AdaptiveBudget,
) -> LiquidPrismGlowPose {
    let stops = tokens.prism_glow_stops();
    if !budget.ambient_effects_enabled {
        return LiquidPrismGlowPose {
            visible: false,
            center_x: capsule.w * 0.5,
            center_y: capsule.h * 0.5,
            radius_x: 0.0,
            radius_y: 0.0,
            origin_offset_x: 0.0,
            origin_offset_y: 0.0,
            opacity: 0.0,
            stops,
        };
    }

    let lx = local_cursor.0.clamp(0.0, capsule.w);
    let ly = local_cursor.1.clamp(-14.0, capsule.h);
    let base_rx = (114.0 * tokens.optics.dock_scale).clamp(72.0, 160.0);
    let base_ry = (66.0 * tokens.optics.dock_scale).clamp(44.0, 96.0);

    if !budget.animations_enabled {
        return LiquidPrismGlowPose {
            visible: true,
            center_x: capsule.w * 0.5,
            center_y: capsule.h * 0.5,
            radius_x: base_rx,
            radius_y: base_ry,
            origin_offset_x: 0.0,
            origin_offset_y: 0.0,
            opacity: 0.85,
            stops,
        };
    }

    let stretch = tokens.optics.prism_velocity_stretch.clamp(0.0, 2.0);
    let vx = velocity.0.clamp(-24.0, 24.0);
    let vy = velocity.1.clamp(-24.0, 24.0);
    let rx = base_rx * (1.0 + vx.abs() * 0.025 * stretch);
    let ry = base_ry * (1.0 + vy.abs() * 0.020 * stretch);
    let ox = (-vx * 0.45 * stretch).clamp(-14.0, 14.0);
    let oy = (-vy * 0.45 * stretch).clamp(-10.0, 10.0);

    LiquidPrismGlowPose {
        visible: true,
        center_x: lx,
        center_y: ly,
        radius_x: rx,
        radius_y: ry,
        origin_offset_x: ox,
        origin_offset_y: oy,
        opacity: 1.0,
        stops,
    }
}

/// Magnetic hover icon pose computed from cursor proximity and `ThemeTokens.optics.prism_magnetic_pull`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MagneticIconPose {
    pub draw_rect: Box2,
    pub scale: f32,
    pub lift_y: f32,
    pub shift_x: f32,
}

/// Computes smooth Gaussian magnetic scale, vertical lift, and neighbor horizontal spread
/// for an icon slot when the cursor hovers over `hover_x` in the same row.
pub fn compute_magnetic_icon_pose(
    slot: &DockIconSlot,
    hover_x: Option<f32>,
    tokens: &ThemeTokens,
    budget: &AdaptiveBudget,
) -> MagneticIconPose {
    let base = slot.icon_rect;
    let Some(hx) = hover_x.filter(|_| budget.animations_enabled) else {
        return MagneticIconPose {
            draw_rect: base,
            scale: 1.0,
            lift_y: 0.0,
            shift_x: 0.0,
        };
    };

    let pull = tokens.optics.prism_magnetic_pull.clamp(0.0, 2.0);
    let center_x = base.x + base.w * 0.5;
    let delta = center_x - hx;
    let sigma = (slot.cell.w * 1.45).max(20.0);
    let norm = delta / sigma;
    let gaussian = (-0.5 * norm * norm).exp();

    let max_boost = if slot.row == 0 { 0.18 } else { 0.12 } * (0.55 + 0.45 * pull);
    let scale = 1.0 + max_boost * gaussian;
    let lift_y = if slot.row == 0 {
        -(3.4 * gaussian * (0.5 + 0.5 * pull))
    } else {
        -(1.4 * gaussian * (0.5 + 0.5 * pull))
    };
    // Gentle outward horizontal push for neighbors without breaking slot symmetry.
    let neighbor_push = norm * gaussian * 2.4 * pull;
    let scaled_w = base.w * scale;
    let scaled_h = base.h * scale;
    let draw_x = base.x + (base.w - scaled_w) * 0.5 + neighbor_push;
    let draw_y = base.y + (base.h - scaled_h) + lift_y;

    MagneticIconPose {
        draw_rect: b(draw_x, draw_y, scaled_w, scaled_h),
        scale,
        lift_y,
        shift_x: neighbor_push,
    }
}

/// Builds a closed Direct2D `ID2D1Geometry` for a pill capsule with optional C1-continuous hover arch.
pub fn build_capsule_d2d_geometry(
    factory: &ID2D1Factory,
    capsule: Box2,
    corner_radius: f32,
    crown: Option<HoverArchCrown>,
) -> WinResult<ID2D1Geometry> {
    let w = capsule.w.max(2.0);
    let h = capsule.h.max(2.0);
    let r = corner_radius.min(w * 0.5).min(h * 0.5).max(0.5);
    let arch_at = |x: f32| -> (f32, f32) { crown.map_or((0.0, 0.0), |c| eval_hover_arch(x, c)) };

    let pt = |x: f32, y: f32| Vector2 { X: x, Y: y };
    unsafe {
        let path = factory.CreatePathGeometry()?;
        let sink = path.Open()?;
        let left_top = pt(r, arch_at(r).0);
        let right_top = pt(w - r, arch_at(w - r).0);
        sink.BeginFigure(pt(r, h), D2D1_FIGURE_BEGIN_FILLED);

        // Bottom-left arc -> left vertical -> top-left arc
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: pt(r - r * BEZIER_KAPPA, h),
            point2: pt(0.0, h - r + r * BEZIER_KAPPA),
            point3: pt(0.0, h - r),
        });
        sink.AddLine(pt(0.0, left_top.Y + r));
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: pt(0.0, left_top.Y + r - r * BEZIER_KAPPA),
            point2: pt(r - r * BEZIER_KAPPA, left_top.Y),
            point3: left_top,
        });

        // Top edge sampled with tangent-preserving cubics across any active hover crown.
        let span = (right_top.X - left_top.X).max(0.0);
        let segs = ((span / 8.0).ceil() as usize).clamp(1, 64);
        let dx = span / segs as f32;
        let mut prev = left_top;
        let mut prev_slope = arch_at(left_top.X).1;
        for i in 1..=segs {
            let x = if i == segs {
                right_top.X
            } else {
                left_top.X + dx * i as f32
            };
            let (y, slope) = arch_at(x);
            let next = pt(x, y);
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: pt(prev.X + dx / 3.0, prev.Y + prev_slope * dx / 3.0),
                point2: pt(next.X - dx / 3.0, next.Y - slope * dx / 3.0),
                point3: next,
            });
            prev = next;
            prev_slope = slope;
        }

        // Top-right arc -> right vertical -> bottom-right arc -> bottom edge
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: pt(w - r + r * BEZIER_KAPPA, right_top.Y),
            point2: pt(w, right_top.Y + r - r * BEZIER_KAPPA),
            point3: pt(w, right_top.Y + r),
        });
        sink.AddLine(pt(w, h - r));
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: pt(w, h - r + r * BEZIER_KAPPA),
            point2: pt(w - r + r * BEZIER_KAPPA, h),
            point3: pt(w - r, h),
        });
        sink.AddLine(pt(r, h));
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        path.cast()
    }
}
