//! Full-screen native Workspace Exposé (`Win+Tab` scope) built directly on
//! Windows.UI.Composition, Direct2D, and live DWM thumbnails, themed to
//! Glint 0.13.14's Nightfall palette.
//!
//! Performance design:
//! - Zero resources while closed: window, visuals, and DWM thumbnails are
//!   created on open and destroyed immediately on dismiss.
//! - Zero full-screen WARP surfaces: the dimmed blurred backdrop is 100% GPU
//!   composited via `HostBackdropBrush` + `GaussianBlur` + `ColorBrush`.
//! - Minimal per-card surfaces: only each card's 38-DIP header strip is a
//!   `DrawingSurface` (~60 KB/card); the body and thumbnail well are pure
//!   Composition shapes sharing cached Nightfall brushes, and the luminous
//!   focus ring glides on the GPU compositor thread with zero CPU repaints on
//!   hover or keyboard moves.
//! - Zero thumbnail churn: filtering or closing a window reuses live
//!   `shell::Thumb` handles for all surviving `HWND`s.
use crate::{
    model::State,
    paint::*,
    preview,
    shell::{self, Item, Thumb, Window},
    suite::window_mgr::expose_v2::{self, DesktopMoveResult, DesktopRenameSession},
    ui, winkey,
};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use windows::{
    core::*,
    Foundation::{IReference, PropertyValue},
    Win32::{
        Foundation::*,
        Graphics::Dwm::*,
        System::{
            LibraryLoader::GetModuleHandleW,
            Registry::{
                RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
                REG_BINARY, REG_SZ,
            },
            WinRT::Composition::ICompositorDesktopInterop,
        },
        UI::{
            Input::KeyboardAndMouse::{
                GetKeyState, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK, VK_CONTROL,
                VK_D, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F2, VK_HOME, VK_LEFT, VK_MENU,
                VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_TAB, VK_UP, VK_V, VK_W,
            },
            WindowsAndMessaging::*,
        },
    },
    UI::Composition::{Desktop::DesktopWindowTarget, *},
};
use windows_numerics::{Vector2, Vector3};

pub const FRAME_MSG: u32 = WM_APP + 14;
const WM_MOUSELEAVE: u32 = 0x02a3;
const BACKDROP_TINT: u32 = 0xb8090e1a;
const BACKDROP_FALLBACK: u32 = 0xea0c1220;
const WELL_BG: u32 = 0xff0b101b;
const PILL_EDGE: u32 = 0x32deeeff;
const FOCUS_GLOW: u32 = 0xff5ba4ff;
const FOCUS_CASTER: u32 = 0xd8121b2e;
const CLOSE_HOT: u32 = 0xffc2404e;
const ACTIVE_CHIP_BG: u32 = 0x364da6e4;
const ACTIVE_CHIP_RIM: u32 = 0x8884cbff;
const ACTIVE_CHIP_INK: u32 = 0xffe8f5ff;
const HEADER_H: f32 = 38.;
const CARD_RADIUS: f32 = 22.;
const WELL_RADIUS: f32 = 12.;
const RING_OUTSET: f32 = 1.;
const RING_PAD: f32 = 4.;
const GLOW_INSET: f32 = 2.;
const ANIM_MS: f32 = 185.;
const OPEN_FADE_MS: i64 = 165;
// Windows.UI.Composition `SpringScalarNaturalMotionAnimation` uses ~50ms Period
// as its standard UI baseline; 70ms at 0.91 damping reacts on frame 1-2 and
// settles cleanly in ~175-185ms with zero bounce and full mid-flight velocity.
const SPRING_PERIOD_MS: i64 = 70;
const SPRING_DAMPING: f32 = 0.91;
const FALLBACK_GLIDE_MS: i64 = 150;
const CAPSULE_GRADIENT: &[(f32, u32)] = &[(0., 0xf2192336), (0.58, 0xf2101622), (1., 0xf2201d2a)];

fn search_badge_w(search_w: f32) -> f32 {
    if search_w < 320. {
        78.
    } else {
        114.
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopInfo {
    pub name: String,
    pub active: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Empty,
    SearchBar,
    SearchClear,
    Card(usize),
    Close(usize),
    Desktop(usize),
    NewDesktop,
    Page(i32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CardSlot {
    pub frame: Box2,
    pub header: Box2,
    pub close: Box2,
    pub thumb: Box2,
    pub row: usize,
    pub col: usize,
}

#[derive(Clone, Debug)]
pub struct DesktopChip {
    pub rect: Box2,
    pub index: usize,
}

#[derive(Clone, Debug)]
pub struct GridPlan {
    pub width: f32,
    pub search: Box2,
    pub search_clear: Box2,
    pub strip: Box2,
    pub desktop_chips: Vec<DesktopChip>,
    pub new_desktop: Box2,
    pub prev_page: Option<Box2>,
    pub next_page: Option<Box2>,
    pub cards: Vec<CardSlot>,
    pub max_per_page: usize,
    pub pages: usize,
    pub page: usize,
    pub stage: Box2,
}

impl GridPlan {
    pub fn max_per_page_for(width: f32, height: f32, dock_reserve: f32) -> usize {
        let usable_h = (height - dock_reserve - 130.).max(100.);
        if width < 820. || usable_h < 420. {
            6
        } else if width < 1120. {
            9
        } else {
            12
        }
    }

    pub fn compute(
        width: f32,
        height: f32,
        dock_reserve: f32,
        total_filtered: usize,
        page: usize,
        desktops: &[DesktopInfo],
    ) -> Self {
        let width = width.max(360.);
        let height = height.max(320.);
        let dock_reserve = dock_reserve.clamp(56., (height * 0.36).max(56.));
        let max_per_page = Self::max_per_page_for(width, height, dock_reserve);
        let pages = total_filtered.div_ceil(max_per_page).max(1);
        let page = page.min(pages - 1);
        let shown = total_filtered
            .saturating_sub(page * max_per_page)
            .min(max_per_page);

        // Top floating search-to-filter capsule
        let sw = (width - 48.).clamp(240., 468.).min((width - 24.).max(160.));
        let sh = 44.;
        let search_y = (height * 0.036).clamp(14., 32.).round();
        let search = b(((width - sw) * 0.5).round(), search_y, sw, sh);
        let badge_w = search_badge_w(sw);
        let search_clear = b(search.x + search.w - badge_w - 38., search.y + 9., 26., 26.);

        // Bottom virtual desktop + optional pagination capsule floating cleanly above Glint dock
        let strip_h = 38.;
        let strip_y = (height - dock_reserve - strip_h)
            .max(search.y + search.h + 16.)
            .min((height - strip_h - 8.).max(8.))
            .round();
        let new_w = 122.;
        let page_btn_w = if pages > 1 { 30. } else { 0. };
        let page_label_w = 36.;
        let page_gap = if pages > 1 {
            8. + page_btn_w * 2. + page_label_w
        } else {
            0.
        };
        let max_strip_w = (width - 28.).max(180.);
        let avail_for_desktops = (max_strip_w - new_w - page_gap - 20.).max(72.);
        let active_idx = desktops.iter().position(|d| d.active).unwrap_or(0);
        let mut chip_widths: Vec<(usize, f32)> = Vec::new();
        let mut used_w = 0f32;
        // Center visible window of desktops around active_idx when there are many.
        let mut order: Vec<usize> = (0..desktops.len()).collect();
        if desktops.len() > 6 {
            let start = active_idx.saturating_sub(2).min(desktops.len() - 6);
            order = (start..start + 6).collect();
        }
        for i in order {
            let chars = desktops[i].name.chars().count().clamp(4, 16) as f32;
            let cw = (chars * 7.4 + 26.).clamp(78., 138.).min(avail_for_desktops);
            let add = cw + if chip_widths.is_empty() { 0. } else { 4. };
            if !chip_widths.is_empty() && used_w + add > avail_for_desktops {
                break;
            }
            used_w += add;
            chip_widths.push((i, cw));
        }
        let inner_w = used_w + if chip_widths.is_empty() { 0. } else { 8. } + new_w + page_gap;
        let strip_w = (inner_w + 12.).min(max_strip_w).round();
        let strip_x = ((width - strip_w) * 0.5).max(12.).round();
        let strip = b(strip_x, strip_y, strip_w, strip_h);

        let mut desktop_chips = Vec::with_capacity(chip_widths.len());
        let mut cx = strip.x + 6.;
        for (idx, cw) in chip_widths {
            desktop_chips.push(DesktopChip {
                rect: b(cx, strip.y + 4., cw, strip_h - 8.),
                index: idx,
            });
            cx += cw + 4.;
        }
        if !desktop_chips.is_empty() {
            cx += 4.;
        }
        let new_desktop = b(cx, strip.y + 4., new_w, strip_h - 8.);
        let (prev_page, next_page) = if pages > 1 {
            let px = new_desktop.x + new_desktop.w + 8.;
            (
                Some(b(px, strip.y + 4., page_btn_w, strip_h - 8.)),
                Some(b(
                    px + page_btn_w + page_label_w,
                    strip.y + 4.,
                    page_btn_w,
                    strip_h - 8.,
                )),
            )
        } else {
            (None, None)
        };

        // Main card stage
        let pad_x = (width * 0.052).clamp(20., 76.).round();
        let stage_top = (search.y + search.h + 22.).round();
        let stage_bottom = (strip.y - 20.).max(stage_top + 88.).round();
        let stage = b(
            pad_x,
            stage_top,
            (width - pad_x * 2.).max(140.),
            (stage_bottom - stage_top).max(88.),
        );

        let mut cards = Vec::with_capacity(shown);
        if shown > 0 {
            let portrait = stage.w < stage.h * 0.92;
            let (cols, rows) = match shown {
                1 => (1, 1),
                2 => {
                    if portrait {
                        (1, 2)
                    } else {
                        (2, 1)
                    }
                }
                3 => {
                    if portrait {
                        (2, 2)
                    } else {
                        (3, 1)
                    }
                }
                4 => (2, 2),
                5 | 6 => {
                    if portrait {
                        (2, 3)
                    } else {
                        (3, 2)
                    }
                }
                7 | 8 => {
                    if stage.w / stage.h >= 1.85 {
                        (4, 2)
                    } else {
                        (3, 3)
                    }
                }
                9 => (3, 3),
                _ => (4, 3),
            };
            let gap_x = (stage.w * 0.018).clamp(12., 26.).round();
            let gap_y = (stage.h * 0.026).clamp(12., 24.).round();
            let max_cw = ((stage.w - gap_x * (cols - 1) as f32) / cols as f32)
                .floor()
                .max(100.);
            let max_ch = ((stage.h - gap_y * (rows - 1) as f32) / rows as f32)
                .floor()
                .max(84.);
            let cap_w = match shown {
                1 => (stage.w * 0.56).clamp(300., 840.),
                2 => (stage.w * 0.44).clamp(260., 720.),
                3..=6 => (stage.w * 0.295).clamp(488., 660.),
                _ => (stage.w * 0.23).clamp(420., 600.),
            };
            let cap_h = match shown {
                1 => (stage.h * 0.68).clamp(220., 560.),
                2..=6 => (stage.h * 0.44).clamp(340., 460.),
                _ => (stage.h * 0.34).clamp(290., 400.),
            };
            let avail_w = max_cw.min(cap_w);
            let avail_h = max_ch.min(cap_h);
            let aspect = 1.56f32;
            let mut cw = avail_w.min(avail_h * aspect).floor().max(96.);
            let ch = (cw / aspect).floor().min(avail_h).max(80.);
            cw = (ch * aspect).floor().min(avail_w).max(96.);

            let grid_h = rows as f32 * ch + (rows - 1) as f32 * gap_y;
            let grid_y = (stage.y + (stage.h - grid_h) * 0.5).max(stage.y).round();

            for idx in 0..shown {
                let row = idx / cols;
                let col = idx % cols;
                let row_count = (shown - row * cols).min(cols);
                let row_w = row_count as f32 * cw + (row_count - 1) as f32 * gap_x;
                let row_x = (stage.x + (stage.w - row_w) * 0.5).max(stage.x).round();
                let fx = (row_x + col as f32 * (cw + gap_x)).round();
                let fy = (grid_y + row as f32 * (ch + gap_y)).round();
                let frame = b(fx, fy, cw, ch);
                let header = b(fx, fy, cw, HEADER_H.min(ch * 0.4));
                let close = b(fx + cw - 33., fy + (header.h - 26.) * 0.5, 26., 26.);
                let thumb = b(
                    fx + 8.,
                    fy + header.h,
                    (cw - 16.).max(1.),
                    (ch - header.h - 8.).max(1.),
                );
                cards.push(CardSlot {
                    frame,
                    header,
                    close,
                    thumb,
                    row,
                    col,
                });
            }
        }

        Self {
            width,
            search,
            search_clear,
            strip,
            desktop_chips,
            new_desktop,
            prev_page,
            next_page,
            cards,
            max_per_page,
            pages,
            page,
            stage,
        }
    }

    pub fn hit(&self, x: f32, y: f32, has_query: bool) -> Hit {
        if has_query && self.search_clear.has(x, y) {
            return Hit::SearchClear;
        }
        if self.search.round_hit(x, y, 22.) {
            return Hit::SearchBar;
        }
        for (i, slot) in self.cards.iter().enumerate() {
            if slot.close.has(x, y) {
                return Hit::Close(i);
            }
            if slot.frame.round_hit(x, y, CARD_RADIUS) {
                return Hit::Card(i);
            }
        }
        if let Some(p) = self.prev_page {
            if p.has(x, y) {
                return Hit::Page(-1);
            }
        }
        if let Some(n) = self.next_page {
            if n.has(x, y) {
                return Hit::Page(1);
            }
        }
        for chip in &self.desktop_chips {
            if chip.rect.has(x, y) {
                return Hit::Desktop(chip.index);
            }
        }
        if self.new_desktop.has(x, y) {
            return Hit::NewDesktop;
        }
        Hit::Empty
    }

    /// Spatial 2D keyboard navigation across centered rows (e.g., 3-over-2).
    pub fn step(&self, current: Option<usize>, key: u16, shift: bool) -> Option<usize> {
        let n = self.cards.len();
        if n == 0 {
            return None;
        }
        let Some(cur) = current.filter(|&i| i < n) else {
            return Some(0);
        };
        if key == VK_TAB.0 {
            return Some(if shift {
                (cur + n - 1) % n
            } else {
                (cur + 1) % n
            });
        }
        match key {
            k if k == VK_LEFT.0 => Some((cur + n - 1) % n),
            k if k == VK_RIGHT.0 => Some((cur + 1) % n),
            k if k == VK_HOME.0 => Some(0),
            k if k == VK_END.0 => Some(n - 1),
            k if k == VK_UP.0 || k == VK_DOWN.0 => {
                let slot = self.cards[cur];
                let max_row = self.cards.last().map_or(0, |c| c.row);
                if max_row == 0 {
                    return Some(cur);
                }
                let target_row = if k == VK_UP.0 {
                    if slot.row == 0 {
                        max_row
                    } else {
                        slot.row - 1
                    }
                } else if slot.row == max_row {
                    0
                } else {
                    slot.row + 1
                };
                let cx = slot.frame.x + slot.frame.w * 0.5;
                let stage_mid = self.stage.x + self.stage.w * 0.5;
                let right_bias = cx > stage_mid + 0.5;
                self.cards
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| c.row == target_row)
                    .min_by(|(_, a), (_, b)| {
                        let ax = a.frame.x + a.frame.w * 0.5;
                        let bx = b.frame.x + b.frame.w * 0.5;
                        let da = (ax - cx).abs();
                        let db = (bx - cx).abs();
                        if (da - db).abs() <= 2. {
                            if right_bias {
                                bx.total_cmp(&ax)
                            } else {
                                ax.total_cmp(&bx)
                            }
                        } else {
                            da.total_cmp(&db)
                        }
                    })
                    .map(|(i, _)| i)
            }
            _ => Some(cur),
        }
    }
}

/// Filter windows by title, friendly app name, or executable while preserving
/// existing window order within equal match quality.
pub fn filter_windows(wins: &[Window], app_names: &[String], query: &str) -> Vec<usize> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return (0..wins.len()).collect();
    }
    let mut ranked: Vec<((u8, usize), usize)> = Vec::new();
    for (i, w) in wins.iter().enumerate() {
        let title = w.name.to_lowercase();
        let app = app_names.get(i).map_or("", String::as_str).to_lowercase();
        let exe = w.exe.to_lowercase();
        let score = if title.starts_with(&q) || app.starts_with(&q) || exe == q {
            Some(0)
        } else if title
            .split(|c: char| !c.is_alphanumeric())
            .any(|tok| tok.starts_with(&q))
            || app
                .split(|c: char| !c.is_alphanumeric())
                .any(|tok| tok.starts_with(&q))
        {
            Some(1)
        } else if title.contains(&q) || app.contains(&q) || exe.contains(&q) {
            Some(2)
        } else {
            None
        };
        if let Some(s) = score {
            ranked.push(((s, i), i));
        }
    }
    ranked.sort_by_key(|x| x.0);
    ranked.into_iter().map(|x| x.1).collect()
}

fn format_guid(bytes: &[u8]) -> Option<String> {
    if bytes.len() != 16 {
        return None;
    }
    let d1 = u32::from_le_bytes(bytes[0..4].try_into().ok()?);
    let d2 = u16::from_le_bytes(bytes[4..6].try_into().ok()?);
    let d3 = u16::from_le_bytes(bytes[6..8].try_into().ok()?);
    Some(format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        d1,
        d2,
        d3,
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15]
    ))
}

pub fn parse_desktop_guids(
    ids: &[u8],
    current: &[u8],
    names: &HashMap<String, String>,
) -> Vec<DesktopInfo> {
    let mut out = Vec::new();
    for (i, chunk) in ids.as_chunks::<16>().0.iter().enumerate() {
        let Some(guid) = format_guid(chunk) else {
            continue;
        };
        let active = current.len() == 16 && chunk.as_slice() == current;
        let name = names
            .get(&guid)
            .filter(|n| !n.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| format!("Desktop {}", i + 1));
        out.push(DesktopInfo { name, active });
    }
    if out.is_empty() {
        out.push(DesktopInfo {
            name: "Desktop 1".into(),
            active: true,
        });
    } else if !out.iter().any(|d| d.active) {
        out[0].active = true;
    }
    out
}

fn read_reg_binary(key: HKEY, name: PCWSTR) -> Vec<u8> {
    unsafe {
        let mut kind = REG_BINARY;
        let mut len = 0u32;
        if RegQueryValueExW(key, name, None, Some(&mut kind), None, Some(&mut len)).is_err()
            || kind != REG_BINARY
            || len == 0
            || len > 4096
        {
            return Vec::new();
        }
        let mut buf = vec![0u8; len as usize];
        if RegQueryValueExW(
            key,
            name,
            None,
            Some(&mut kind),
            Some(buf.as_mut_ptr()),
            Some(&mut len),
        )
        .is_ok()
        {
            buf.truncate(len as usize);
            buf
        } else {
            Vec::new()
        }
    }
}

fn read_desktop_name(root: HKEY, guid: &str) -> Option<String> {
    unsafe {
        let sub = HSTRING::from(format!("Desktops\\{guid}"));
        let mut h = HKEY::default();
        if RegOpenKeyExW(root, &sub, Some(0), KEY_READ, &mut h).is_err() {
            return None;
        }
        let mut kind = REG_SZ;
        let mut len = 0u32;
        let result = if RegQueryValueExW(h, w!("Name"), None, Some(&mut kind), None, Some(&mut len))
            .is_ok()
            && kind == REG_SZ
            && (2..=256).contains(&len)
        {
            let mut buf = vec![0u16; (len as usize).div_ceil(2)];
            if RegQueryValueExW(
                h,
                w!("Name"),
                None,
                Some(&mut kind),
                Some(buf.as_mut_ptr().cast()),
                Some(&mut len),
            )
            .is_ok()
            {
                let units = (len as usize / 2).min(buf.len());
                let text = String::from_utf16_lossy(&buf[..units]);
                let trimmed = text.trim_end_matches('\0').trim();
                (!trimmed.is_empty()).then(|| trimmed.to_string())
            } else {
                None
            }
        } else {
            None
        };
        let _ = RegCloseKey(h);
        result
    }
}

/// Read the real Windows 11 virtual desktop list via documented HKCU registry
/// state (zero undocumented COM IIDs, safe across all Windows 11 builds).
pub fn read_virtual_desktops(demo: bool) -> Vec<DesktopInfo> {
    if demo {
        return vec![
            DesktopInfo {
                name: "Desktop 1".into(),
                active: true,
            },
            DesktopInfo {
                name: "Desktop 2".into(),
                active: false,
            },
        ];
    }
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\VirtualDesktops"),
            Some(0),
            KEY_READ,
            &mut key,
        )
        .is_err()
        {
            return parse_desktop_guids(&[], &[], &HashMap::new());
        }
        let ids = read_reg_binary(key, w!("VirtualDesktopIDs"));
        let current = read_reg_binary(key, w!("CurrentVirtualDesktop"));
        let mut names = HashMap::new();
        for chunk in ids.as_chunks::<16>().0 {
            if let Some(guid) = format_guid(chunk) {
                if let Some(n) = read_desktop_name(key, &guid) {
                    names.insert(guid, n);
                }
            }
        }
        let _ = RegCloseKey(key);
        parse_desktop_guids(&ids, &current, &names)
    }
}

fn v2(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}
fn v3(x: f32, y: f32, z: f32) -> Vector3 {
    Vector3 { X: x, Y: y, Z: z }
}
fn dur(ms_val: i64) -> windows::Foundation::TimeSpan {
    windows::Foundation::TimeSpan {
        Duration: ms_val * 10_000,
    }
}
fn lerp_box(a: Box2, z: Box2, k: f32) -> Box2 {
    let m = |x: f32, y: f32| x + (y - x) * k;
    b(m(a.x, z.x), m(a.y, z.y), m(a.w, z.w), m(a.h, z.h))
}
/// Critically-damped normalized spring curve (`f(0)=0`, `f'(0)=0`, `f(1)=1`,
/// zero overshoot) matching the compositor's `SpringScalarNaturalMotionAnimation`
/// motion signature so card entrance/reflow and focus highlight share one feel.
fn spring_ease(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    if t <= 0. {
        return 0.;
    }
    if t >= 1. {
        return 1.;
    }
    const LAMBDA: f32 = 6.2;
    let raw = |u: f32| 1. - (1. + LAMBDA * u) * (-LAMBDA * u).exp();
    (raw(t) / raw(1.)).clamp(0., 1.)
}
fn center_scale(rect: Box2, sc: f32) -> Box2 {
    if (sc - 1.).abs() <= 0.0005 {
        return rect;
    }
    let cx = rect.x + rect.w * 0.5;
    let cy = rect.y + rect.h * 0.5;
    let sw = rect.w * sc;
    let sh = rect.h * sc;
    b(cx - sw * 0.5, cy - sh * 0.5, sw, sh)
}
fn gradient_brush(
    comp: &Compositor,
    start: Vector2,
    end: Vector2,
    stops: &[(f32, u32)],
) -> Result<CompositionBrush> {
    let g = comp.CreateLinearGradientBrush()?;
    g.SetStartPoint(start)?;
    g.SetEndPoint(end)?;
    for &(offset, argb) in stops {
        g.ColorStops()?
            .Append(&comp.CreateColorGradientStopWithOffsetAndColor(offset, comp_color(argb))?)?;
    }
    g.cast()
}
fn capsule_shadow(comp: &Compositor, visual: &SpriteVisual) -> Result<()> {
    let shadow = comp.CreateDropShadow()?;
    shadow.SetBlurRadius(20.)?;
    shadow.SetOpacity(0.36)?;
    shadow.SetOffset(v3(0., 6., 0.))?;
    shadow.SetSourcePolicy(CompositionDropShadowSourcePolicy::InheritFromVisualContent)?;
    visual.SetShadow(&shadow)
}
/// Geometry helper used by both `FocusRing` expressions and unit tests:
/// returns `(rim_visual_bounds, rim_stroke_rect, rim_radius, glow_rect, glow_radius)`.
#[cfg(test)]
fn ring_geometry(card: Box2) -> (Box2, Box2, f32, Box2, f32) {
    let total_pad = RING_OUTSET + RING_PAD;
    let rim_vis = b(
        card.x - total_pad,
        card.y - total_pad,
        card.w + total_pad * 2.,
        card.h + total_pad * 2.,
    );
    let rim_stroke = b(
        card.x - RING_OUTSET,
        card.y - RING_OUTSET,
        card.w + RING_OUTSET * 2.,
        card.h + RING_OUTSET * 2.,
    );
    let glow = b(
        card.x + GLOW_INSET,
        card.y + GLOW_INSET,
        (card.w - GLOW_INSET * 2.).max(1.),
        (card.h - GLOW_INSET * 2.).max(1.),
    );
    (
        rim_vis,
        rim_stroke,
        CARD_RADIUS + RING_OUTSET,
        glow,
        (CARD_RADIUS - GLOW_INSET).max(1.),
    )
}

unsafe extern "system" fn ws_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_CLOSE => LRESULT(0),
        _ => DefWindowProcW(h, m, w, l),
    }
}

/// Shared Nightfall Composition brushes reused across all Exposé window cards.
struct CardBrushes {
    fill: CompositionBrush,
    rim: CompositionBrush,
    well: CompositionColorBrush,
}

impl CardBrushes {
    fn new(comp: &Compositor) -> Result<Self> {
        // Subtle Nightfall diagonal specular hairline tuned for full-screen blur
        // so dark terminal/browser cards remain clearly delineated without competing
        // with the luminous active FocusRing.
        let rim = gradient_brush(
            comp,
            v2(0.10, 0.),
            v2(0.88, 1.),
            &[(0., 0x36deeeff), (0.52, 0x16ffffff), (1., 0x0bc8daff)],
        )?;
        Ok(Self {
            fill: nightfall_finish(comp, false)?,
            rim,
            well: comp.CreateColorBrushWithColor(comp_color(WELL_BG))?,
        })
    }
}

/// GPU-composited Nightfall focus & hover frame (0 bytes bitmap, 0 CPU repaints).
///
/// One `CompositionPropertySet` (`x`, `y`, `w`, `h`) drives BOTH the ambient
/// Glacier-azure glow caster behind `cards_root` and the sleek 1.5px concentric
/// diagonal-gradient specular rim in front via `ExpressionAnimation`s. Moving
/// between windows runs true velocity-preserving `SpringScalarNaturalMotionAnimation`s
/// on the Windows Composition thread at native display refresh rate, so rapid
/// mouse sweeps and arrow navigation curve seamlessly with zero mid-flight snaps
/// and zero stroke clipping during resize reflows.
struct FocusRing {
    state: CompositionPropertySet,
    glow_root: SpriteVisual,
    rim_root: ShapeVisual,
    bounds: Option<Box2>,
    springs_active: bool,
}

impl FocusRing {
    fn bind_expr(
        comp: &Compositor,
        state: &CompositionPropertySet,
        expr: &HSTRING,
    ) -> Result<ExpressionAnimation> {
        let anim = comp.CreateExpressionAnimationWithExpression(expr)?;
        anim.SetReferenceParameter(h!("s"), state)?;
        Ok(anim)
    }

    fn new(comp: &Compositor) -> Result<Self> {
        let state = comp.CreatePropertySet()?;
        state.InsertScalar(h!("x"), 0.)?;
        state.InsertScalar(h!("y"), 0.)?;
        state.InsertScalar(h!("w"), 100.)?;
        state.InsertScalar(h!("h"), 100.)?;

        // Deep Nightfall navy caster (not bright opaque blue!) so the wide azure
        // drop shadow radiates softly outward without flashing a solid blue block
        // across inter-card gaps while gliding between windows.
        let glow_geo = comp.CreateRoundedRectangleGeometry()?;
        glow_geo.SetCornerRadius(v2(CARD_RADIUS - GLOW_INSET, CARD_RADIUS - GLOW_INSET))?;
        let glow_root = comp.CreateSpriteVisual()?;
        glow_root.SetClip(&comp.CreateGeometricClipWithGeometry(&glow_geo)?)?;
        glow_root.SetBrush(&comp.CreateColorBrushWithColor(comp_color(FOCUS_CASTER))?)?;
        glow_root.SetOpacity(0.)?;
        let shadow = comp.CreateDropShadow()?;
        shadow.SetColor(comp_color(FOCUS_GLOW))?;
        shadow.SetBlurRadius(36.)?;
        shadow.SetOpacity(0.64)?;
        shadow.SetOffset(v3(0., 4., 0.))?;
        shadow.SetSourcePolicy(CompositionDropShadowSourcePolicy::InheritFromVisualContent)?;
        glow_root.SetShadow(&shadow)?;

        // Concentric 1.5px Nightfall diagonal-gradient specular rim padded by
        // `RING_PAD` inside `rim_root` so anti-aliased edges are never clipped.
        let rim_geo = comp.CreateRoundedRectangleGeometry()?;
        rim_geo.SetCornerRadius(v2(CARD_RADIUS + RING_OUTSET, CARD_RADIUS + RING_OUTSET))?;
        let rim_brush = gradient_brush(
            comp,
            v2(0.06, 0.),
            v2(0.94, 1.),
            &[(0., 0xffe2f3ff), (0.48, 0xe096cbff), (1., 0xa864a4f2)],
        )?;
        let shape = comp.CreateSpriteShapeWithGeometry(&rim_geo)?;
        shape.SetOffset(v2(RING_PAD, RING_PAD))?;
        shape.SetStrokeBrush(&rim_brush)?;
        shape.SetStrokeThickness(1.5)?;
        let rim_root = comp.CreateShapeVisual()?;
        rim_root.SetOpacity(0.)?;
        rim_root.Shapes()?.Append(&shape)?;

        // Bind both visuals and both geometries permanently to `state` so glow
        // and rim are mathematically locked on every GPU vblank frame.
        glow_root.StartAnimation(
            h!("Offset"),
            &Self::bind_expr(comp, &state, h!("Vector3(s.x + 2.0, s.y + 2.0, 0.0)"))?,
        )?;
        glow_root.StartAnimation(
            h!("Size"),
            &Self::bind_expr(comp, &state, h!("Vector2(s.w - 4.0, s.h - 4.0)"))?,
        )?;
        glow_geo.StartAnimation(
            h!("Size"),
            &Self::bind_expr(comp, &state, h!("Vector2(s.w - 4.0, s.h - 4.0)"))?,
        )?;

        rim_root.StartAnimation(
            h!("Offset"),
            &Self::bind_expr(comp, &state, h!("Vector3(s.x - 5.0, s.y - 5.0, 0.0)"))?,
        )?;
        rim_root.StartAnimation(
            h!("Size"),
            &Self::bind_expr(comp, &state, h!("Vector2(s.w + 10.0, s.h + 10.0)"))?,
        )?;
        rim_geo.StartAnimation(
            h!("Size"),
            &Self::bind_expr(comp, &state, h!("Vector2(s.w + 2.0, s.h + 2.0)"))?,
        )?;

        Ok(Self {
            state,
            glow_root,
            rim_root,
            bounds: None,
            springs_active: false,
        })
    }

    fn write_state(&mut self, a: Box2) -> Result<()> {
        if self.springs_active {
            for prop in [h!("x"), h!("y"), h!("w"), h!("h")] {
                self.state.StopAnimation(prop)?;
            }
            self.springs_active = false;
        }
        self.state.InsertScalar(h!("x"), a.x)?;
        self.state.InsertScalar(h!("y"), a.y)?;
        self.state.InsertScalar(h!("w"), a.w.max(12.))?;
        self.state.InsertScalar(h!("h"), a.h.max(12.))?;
        Ok(())
    }

    fn spring_to(&mut self, comp: &Compositor, a: Box2) -> Result<()> {
        let targets = [
            (h!("x"), a.x),
            (h!("y"), a.y),
            (h!("w"), a.w.max(12.)),
            (h!("h"), a.h.max(12.)),
        ];
        // Prefer true velocity-preserving Spring Natural Motion (omitting initial
        // value & velocity lets Composition inherit live presentation state).
        let spring_ok = (|| -> Result<()> {
            for &(prop, val) in &targets {
                let spring = comp.CreateSpringScalarAnimation()?;
                spring.SetDampingRatio(SPRING_DAMPING)?;
                spring.SetPeriod(dur(SPRING_PERIOD_MS))?;
                let boxed: IReference<f32> = PropertyValue::CreateSingle(val)?.cast()?;
                spring.SetFinalValue(&boxed)?;
                self.state.StartAnimation(prop, &spring)?;
            }
            Ok(())
        })();
        if spring_ok.is_err() {
            // Fallback: implicit-start Nightfall deceleration curve (still omits
            // keyframe 0.0 so mid-flight redirects never teleport).
            let ease = comp.CreateCubicBezierEasingFunction(v2(0.16, 1.), v2(0.30, 1.))?;
            for &(prop, val) in &targets {
                let anim = comp.CreateScalarKeyFrameAnimation()?;
                anim.SetDuration(dur(FALLBACK_GLIDE_MS))?;
                anim.InsertKeyFrameWithEasingFunction(1., val, &ease)?;
                self.state.StartAnimation(prop, &anim)?;
            }
        }
        self.springs_active = true;
        Ok(())
    }

    fn fade_opacity(&self, comp: &Compositor, target: f32, ms: i64, animate: bool) -> Result<()> {
        if animate {
            let ease = comp.CreateCubicBezierEasingFunction(v2(0.16, 1.), v2(0.30, 1.))?;
            let fade = comp.CreateScalarKeyFrameAnimation()?;
            fade.SetDuration(dur(ms))?;
            fade.InsertKeyFrameWithEasingFunction(1., target, &ease)?;
            self.glow_root.StartAnimation(h!("Opacity"), &fade)?;
            self.rim_root.StartAnimation(h!("Opacity"), &fade)?;
        } else {
            self.glow_root.StopAnimation(h!("Opacity"))?;
            self.glow_root.SetOpacity(target)?;
            self.rim_root.StopAnimation(h!("Opacity"))?;
            self.rim_root.SetOpacity(target)?;
        }
        Ok(())
    }

    fn set(&mut self, comp: &Compositor, target: Option<Box2>, animate: bool) -> Result<()> {
        if self.bounds == target {
            return Ok(());
        }
        let had = self.bounds.is_some();
        self.bounds = target;
        let Some(a) = target else {
            return self.fade_opacity(comp, 0., 100, animate);
        };
        if animate && had {
            self.spring_to(comp, a)?;
        } else {
            self.write_state(a)?;
        }
        if !had {
            self.fade_opacity(comp, 1., 120, animate)?;
        }
        Ok(())
    }

    /// Lock the focus ring synchronously to a card's live animated frame during
    /// entrance or reflow so it never detaches from the moving window & thumbnail.
    fn track(&mut self, a: Box2) -> Result<()> {
        let had = self.bounds.is_some();
        self.bounds = Some(a);
        self.write_state(a)?;
        if !had {
            self.glow_root.StopAnimation(h!("Opacity"))?;
            self.glow_root.SetOpacity(1.)?;
            self.rim_root.StopAnimation(h!("Opacity"))?;
            self.rim_root.SetOpacity(1.)?;
        }
        Ok(())
    }
}

struct CardVisual {
    hwnd: HWND,
    pid: u32,
    title: String,
    path: String,
    root: SpriteVisual,
    bg_visual: ShapeVisual,
    bg_geo: CompositionRoundedRectangleGeometry,
    well: SpriteVisual,
    well_geo: CompositionRoundedRectangleGeometry,
    header: Layer,
    fallback: Option<Layer>,
    thumb: Option<Thumb>,
    from: Box2,
    current: Box2,
    to: Box2,
    slot: CardSlot,
    painted: (bool, bool),
}

impl CardVisual {
    #[allow(clippy::too_many_arguments)]
    fn new(
        scene: &Scene,
        brushes: &CardBrushes,
        ws_hwnd: HWND,
        win: &Window,
        item: &Item,
        slot: CardSlot,
        scale: f32,
        demo: bool,
    ) -> Result<Self> {
        let comp = &scene.comp;
        let root = comp.CreateSpriteVisual()?;
        root.SetSize(v2(slot.frame.w, slot.frame.h))?;
        root.SetOffset(v3(slot.frame.x, slot.frame.y, 0.))?;
        root.SetCenterPoint(v3(0., 0., 0.))?;

        // Card rounded Nightfall surface + specular rim (pure GPU shape, shared brushes)
        let bg_geo = comp.CreateRoundedRectangleGeometry()?;
        bg_geo.SetSize(v2(slot.frame.w, slot.frame.h))?;
        bg_geo.SetCornerRadius(v2(CARD_RADIUS, CARD_RADIUS))?;
        let bg_shape = comp.CreateSpriteShapeWithGeometry(&bg_geo)?;
        bg_shape.SetFillBrush(&brushes.fill)?;
        bg_shape.SetStrokeBrush(&brushes.rim)?;
        bg_shape.SetStrokeThickness(1.)?;
        let bg_visual = comp.CreateShapeVisual()?;
        bg_visual.SetSize(v2(slot.frame.w, slot.frame.h))?;
        bg_visual.Shapes()?.Append(&bg_shape)?;

        let shadow = comp.CreateDropShadow()?;
        shadow.SetBlurRadius(22.)?;
        shadow.SetOpacity(0.45)?;
        shadow.SetOffset(v3(0., 8., 0.))?;
        shadow.SetSourcePolicy(CompositionDropShadowSourcePolicy::InheritFromVisualContent)?;
        root.SetShadow(&shadow)?;

        // Rounded Nightfall dark well behind the live DWM thumbnail (pure GPU color brush — 0 bitmap!)
        let well_geo = comp.CreateRoundedRectangleGeometry()?;
        well_geo.SetSize(v2(slot.thumb.w, slot.thumb.h))?;
        well_geo.SetCornerRadius(v2(WELL_RADIUS, WELL_RADIUS))?;
        let well = comp.CreateSpriteVisual()?;
        well.SetSize(v2(slot.thumb.w, slot.thumb.h))?;
        well.SetOffset(v3(8., slot.header.h, 0.))?;
        well.SetClip(&comp.CreateGeometricClipWithGeometry(&well_geo)?)?;
        well.SetBrush(&brushes.well)?;

        // Minimal 38px header surface (only surface allocated per live card!)
        let header = scene.detached_surface(b(0., 0., slot.frame.w, slot.header.h), scale)?;

        let thumb = if !demo && win.alive() {
            Thumb::new(ws_hwnd, win.hwnd).ok()
        } else {
            None
        };

        // Fallback label surface ONLY when live DWM thumbnail isn't available
        let fallback = if thumb.is_none() {
            let fb =
                scene.detached_surface(b(8., slot.header.h, slot.thumb.w, slot.thumb.h), scale)?;
            scene.paint(&fb, |c| paint_fallback(c, item, &win.name))?;
            Some(fb)
        } else {
            None
        };

        root.Children()?.InsertAtTop(&bg_visual)?;
        root.Children()?.InsertAtTop(&well)?;
        if let Some(fb) = &fallback {
            root.Children()?.InsertAtTop(&fb.node)?;
        }
        root.Children()?.InsertAtTop(&header.node)?;

        let mut card = Self {
            hwnd: win.hwnd,
            pid: win.pid,
            title: win.name.clone(),
            path: win.path.clone(),
            root,
            bg_visual,
            bg_geo,
            well,
            well_geo,
            header,
            fallback,
            thumb,
            from: slot.frame,
            current: slot.frame,
            to: slot.frame,
            slot,
            painted: (false, false),
        };
        card.paint_header(scene, item, false, false)?;
        Ok(card)
    }

    fn paint_header(
        &mut self,
        scene: &Scene,
        item: &Item,
        selected: bool,
        close_hot: bool,
    ) -> Result<()> {
        let w = self.slot.frame.w;
        let h = self.slot.header.h;
        scene.paint(&self.header, |c| {
            if selected {
                c.gradient(
                    b(1., 1., (w - 2.).max(1.), (CARD_RADIUS - 1.) * 2.),
                    CARD_RADIUS - 1.,
                    &[(0., 0x1a9ad0ff), (0.82, 0x009ad0ff)],
                );
            }
            ui::icon(c, item, b(11., (h - 20.) * 0.5, 20., 20.));
            let title_w = (w - 82.).max(20.);
            c.bold(
                &self.title,
                b(39., 0., title_w, h),
                13,
                if selected { WHITE } else { 0xffe4ebf5 },
            );
            let close = b(w - 33., (h - 26.) * 0.5, 26., 26.);
            if close_hot {
                c.fill(close, 13., CLOSE_HOT);
            } else if selected {
                c.fill(close, 13., 0x1aeef3ff);
                c.border(inset(close, 0.5), 12.5, 0x22deeeff, 0.8);
            }
            c.sym(
                "\u{e711}",
                close,
                11,
                if close_hot || selected { WHITE } else { FAINT },
            );
        })?;
        self.painted = (selected, close_hot);
        Ok(())
    }

    fn resize_if_needed(
        &mut self,
        scene: &Scene,
        item: &Item,
        next: CardSlot,
        scale: f32,
    ) -> Result<()> {
        let size_changed = (self.slot.frame.w - next.frame.w).abs() > 0.5
            || (self.slot.frame.h - next.frame.h).abs() > 0.5;
        self.slot = next;
        if size_changed {
            self.root.SetSize(v2(next.frame.w, next.frame.h))?;
            self.root.SetCenterPoint(v3(0., 0., 0.))?;
            self.bg_visual.SetSize(v2(next.frame.w, next.frame.h))?;
            self.bg_geo.SetSize(v2(next.frame.w, next.frame.h))?;
            self.well.SetSize(v2(next.thumb.w, next.thumb.h))?;
            self.well.SetOffset(v3(8., next.header.h, 0.))?;
            self.well_geo.SetSize(v2(next.thumb.w, next.thumb.h))?;

            let kids = self.root.Children()?;
            let _ = kids.Remove(&self.header.node);
            self.header = scene.detached_surface(b(0., 0., next.frame.w, next.header.h), scale)?;
            kids.InsertAtTop(&self.header.node)?;
            let (sel, ch) = self.painted;
            self.paint_header(scene, item, sel, ch)?;

            if let Some(old_fb) = self.fallback.take() {
                let _ = kids.Remove(&old_fb.node);
                let fb = scene
                    .detached_surface(b(8., next.header.h, next.thumb.w, next.thumb.h), scale)?;
                scene.paint(&fb, |c| paint_fallback(c, item, &self.title))?;
                kids.InsertBelow(&fb.node, &self.header.node)?;
                self.fallback = Some(fb);
            }
        }
        Ok(())
    }

    fn place_thumb(
        &mut self,
        frame: Box2,
        sx: f32,
        sy: f32,
        scale: f32,
        opacity: u8,
    ) -> Result<()> {
        if let Some(thumb) = &mut self.thumb {
            let pad_x = 8. * sx;
            let pad_y = 8. * sy;
            let hh = self.slot.header.h * sy;
            let cell = b(
                frame.x + pad_x,
                frame.y + hh,
                (frame.w - pad_x * 2.).max(1.),
                (frame.h - hh - pad_y).max(1.),
            );
            if thumb.place(cell, cell, scale, opacity).is_err() {
                self.thumb = None;
            }
        }
        Ok(())
    }
}

fn paint_fallback(c: &Canvas, item: &Item, title: &str) {
    let cx = c.w * 0.5;
    let cy = c.h * 0.5;
    c.reflection(
        b(0., 0., c.w, c.h),
        WELL_RADIUS,
        (cx, cy - 8.),
        (c.w * 0.45, c.h * 0.55),
        0x28548ac2,
    );
    ui::icon(c, item, b(cx - 24., cy - 34., 48., 48.));
    c.mid(title, b(16., cy + 20., (c.w - 32.).max(10.), 24.), 13, DIM);
}

fn resolve_item(s: &State, win_idx: usize, win: &Window) -> Item {
    if let Some(item) = s.window_item(win_idx) {
        return item.clone();
    }
    if let Some(app) = s.apps.iter().find(|a| a.matches(win)) {
        return app.clone();
    }
    win.fallback()
}

pub enum Outcome {
    Keep,
    Dismiss,
    Activate(HWND),
    CloseWindow(HWND),
    SwitchDesktop(isize),
    NewDesktop,
}

pub struct Expose {
    pub hwnd: HWND,
    bounds: RECT,
    scale: f32,
    dock_reserve: f32,
    target: DesktopWindowTarget,
    root: ContainerVisual,
    cards_root: ContainerVisual,
    brushes: CardBrushes,
    focus_ring: FocusRing,
    search_layer: Layer,
    strip_layer: Layer,
    empty_layer: Option<Layer>,
    wins: Vec<Window>,
    app_names: Vec<String>,
    filtered: Vec<usize>,
    desktops: Vec<DesktopInfo>,
    rename: Option<(DesktopRenameSession, String)>,
    feedback: Option<String>,
    plan: GridPlan,
    cards: Vec<CardVisual>,
    query: String,
    selected: Option<usize>,
    hot: Hit,
    pressed: Option<Hit>,
    page: usize,
    tracking: bool,
    anim_start: Option<Instant>,
    entering: bool,
    focus_locked: bool,
}

impl Drop for Expose {
    fn drop(&mut self) {
        self.cards.clear();
        let _ = self.target.SetRoot(None);
        let _ = self.target.Close();
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

impl Expose {
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn open(
        scene: &Scene,
        dock_hwnd: HWND,
        clock: &mut preview::Clock,
        s: &State,
        monitor_bounds: RECT,
        dpi: u32,
        dock_reserve: f32,
    ) -> Result<Self> {
        let scale = (dpi.max(48) as f32 / 96.).max(0.5);
        let px_w = (monitor_bounds.right - monitor_bounds.left).max(1);
        let px_h = (monitor_bounds.bottom - monitor_bounds.top).max(1);
        let dip_w = px_w as f32 / scale;
        let dip_h = px_h as f32 / scale;

        let module = GetModuleHandleW(None)?;
        let class = w!("Glint.Workspace");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(ws_proc),
            hInstance: module.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
            class,
            w!("Glint Workspace"),
            WS_POPUP,
            monitor_bounds.left,
            monitor_bounds.top,
            px_w,
            px_h,
            None,
            None,
            Some(module.into()),
            None,
        )?;
        let result = (|| -> Result<Self> {
            for flag in [DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_EXCLUDED_FROM_PEEK] {
                let _ = DwmSetWindowAttribute(hwnd, flag, (&1u32 as *const u32).cast(), 4);
            }

            let target = scene
                .comp
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, false)?;
            let root = scene.comp.CreateContainerVisual()?;
            root.SetSize(v2(dip_w, dip_h))?;
            root.SetScale(v3(scale, scale, 1.))?;

            // Layer 0: GPU-accelerated full-screen Nightfall blurred backdrop (0 WARP bitmap!)
            let backdrop = full_blur(scene, hwnd, 18. * scale, BACKDROP_TINT, BACKDROP_FALLBACK)?;
            root.Children()?.InsertAtTop(&backdrop)?;

            // Layer 1a (glow behind cards), Layer 1b (cards), Layer 1c (crisp focus border above cards)
            let cards_root = scene.comp.CreateContainerVisual()?;
            cards_root.SetSize(v2(dip_w, dip_h))?;
            let brushes = CardBrushes::new(&scene.comp)?;
            let focus_ring = FocusRing::new(&scene.comp)?;
            root.Children()?.InsertAtTop(&focus_ring.glow_root)?;
            root.Children()?.InsertAtTop(&cards_root)?;
            root.Children()?.InsertAtTop(&focus_ring.rim_root)?;

            let desktops = read_virtual_desktops(s.demo);
            let wins = s.wins.clone();
            let app_names: Vec<String> = wins
                .iter()
                .enumerate()
                .map(|(i, w)| resolve_item(s, i, w).name)
                .collect();
            let filtered = filter_windows(&wins, &app_names, "");
            let plan = GridPlan::compute(dip_w, dip_h, dock_reserve, filtered.len(), 0, &desktops);

            let search_layer = scene.detached_surface(plan.search, scale)?;
            let strip_layer = scene.detached_surface(plan.strip, scale)?;
            capsule_shadow(&scene.comp, &search_layer.node)?;
            capsule_shadow(&scene.comp, &strip_layer.node)?;
            root.Children()?.InsertAtTop(&search_layer.node)?;
            root.Children()?.InsertAtTop(&strip_layer.node)?;

            if scene.motion {
                root.SetOpacity(0.)?;
                let fade = scene.comp.CreateScalarKeyFrameAnimation()?;
                let ease = scene
                    .comp
                    .CreateCubicBezierEasingFunction(v2(0.16, 1.), v2(0.30, 1.))?;
                fade.SetDuration(dur(OPEN_FADE_MS))?;
                fade.InsertKeyFrameWithEasingFunction(1., 1., &ease)?;
                root.StartAnimation(h!("Opacity"), &fade)?;
            }
            target.SetRoot(&root)?;

            // Place immediately behind the topmost Glint dock so the dock remains
            // crisp and clickable at the bottom while covering the full desktop.
            SetWindowPos(
                hwnd,
                Some(dock_hwnd),
                monitor_bounds.left,
                monitor_bounds.top,
                px_w,
                px_h,
                SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
            )?;

            let mut ws = Self {
                hwnd,
                bounds: monitor_bounds,
                scale,
                dock_reserve,
                target,
                root,
                cards_root,
                brushes,
                focus_ring,
                search_layer,
                strip_layer,
                empty_layer: None,
                wins,
                app_names,
                filtered,
                desktops,
                rename: None,
                feedback: None,
                plan,
                cards: Vec::new(),
                query: String::new(),
                selected: None,
                hot: Hit::Empty,
                pressed: None,
                page: 0,
                tracking: false,
                anim_start: scene.motion.then(Instant::now),
                entering: scene.motion,
                focus_locked: false,
            };
            ws.selected = (!ws.filtered.is_empty()).then_some(0);
            ws.focus_locked = scene.motion && ws.selected.is_some();
            ws.rebuild_cards(scene, s, true)?;
            ws.paint_search(scene)?;
            ws.paint_strip(scene)?;
            ws.sync_card_headers(scene, s)?;
            if !ws.focus_locked {
                ws.sync_focus_ring(scene, false)?;
            }
            ws.tick_animation(dock_hwnd, clock, scene.motion)?;
            Ok(ws)
        })();
        if result.is_err() {
            let _ = DestroyWindow(hwnd);
        }
        result
    }

    pub fn sync_windows(
        &mut self,
        scene: &Scene,
        dock_hwnd: HWND,
        clock: &mut preview::Clock,
        s: &State,
    ) -> Result<()> {
        self.wins = s.wins.clone();
        self.app_names = self
            .wins
            .iter()
            .enumerate()
            .map(|(i, w)| resolve_item(s, i, w).name)
            .collect();
        self.desktops = read_virtual_desktops(s.demo);
        self.reflow(scene, dock_hwnd, clock, s, true)
    }

    pub fn refresh_icon(&mut self, scene: &Scene, s: &State, path: &str) -> Result<()> {
        for (i, card) in self.cards.iter_mut().enumerate() {
            if card.path == path {
                if let Some(&win_idx) = self.filtered.get(self.page * self.plan.max_per_page + i) {
                    if let Some(w) = self.wins.get(win_idx) {
                        let item = resolve_item(s, win_idx, w);
                        let (sel, ch) = card.painted;
                        card.paint_header(scene, &item, sel, ch)?;
                        if let Some(fb) = &card.fallback {
                            scene.paint(fb, |c| paint_fallback(c, &item, &card.title))?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub fn refresh_catalog_icons(&mut self, scene: &Scene, s: &State, ids: &[usize]) -> Result<()> {
        let page_start = self.page * self.plan.max_per_page;
        for (i, card) in self.cards.iter_mut().enumerate() {
            if let Some(&win_idx) = self.filtered.get(page_start + i) {
                if s.window_catalog(win_idx)
                    .is_some_and(|cid| ids.contains(&cid))
                {
                    if let Some(w) = self.wins.get(win_idx) {
                        let item = resolve_item(s, win_idx, w);
                        let (sel, ch) = card.painted;
                        card.paint_header(scene, &item, sel, ch)?;
                        if let Some(fb) = &card.fallback {
                            scene.paint(fb, |c| paint_fallback(c, &item, &card.title))?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn reflow(
        &mut self,
        scene: &Scene,
        dock_hwnd: HWND,
        clock: &mut preview::Clock,
        s: &State,
        animate: bool,
    ) -> Result<()> {
        let prev_hwnd = self
            .selected
            .and_then(|i| self.cards.get(i))
            .map(|c| (c.hwnd, c.pid));
        self.filtered = filter_windows(&self.wins, &self.app_names, &self.query);
        let dip_w = (self.bounds.right - self.bounds.left) as f32 / self.scale;
        let dip_h = (self.bounds.bottom - self.bounds.top) as f32 / self.scale;
        let next = GridPlan::compute(
            dip_w,
            dip_h,
            self.dock_reserve,
            self.filtered.len(),
            self.page,
            &self.desktops,
        );
        self.page = next.page;
        let strip_resized = (self.plan.strip.w - next.strip.w).abs() > 0.5;
        self.plan = next;
        if strip_resized {
            let kids = self.root.Children()?;
            let _ = kids.Remove(&self.strip_layer.node);
            self.strip_layer = scene.detached_surface(self.plan.strip, self.scale)?;
            capsule_shadow(&scene.comp, &self.strip_layer.node)?;
            kids.InsertAtTop(&self.strip_layer.node)?;
        } else {
            self.strip_layer
                .node
                .SetOffset(v3(self.plan.strip.x, self.plan.strip.y, 0.))?;
        }

        self.rebuild_cards(scene, s, animate && scene.motion)?;

        self.selected = prev_hwnd
            .and_then(|id| self.cards.iter().position(|c| (c.hwnd, c.pid) == id))
            .or_else(|| (!self.cards.is_empty()).then_some(0));
        let preserved = prev_hwnd.is_some_and(|id| {
            self.selected
                .and_then(|i| self.cards.get(i))
                .is_some_and(|c| (c.hwnd, c.pid) == id)
        });
        self.hot = Hit::Empty;
        self.pressed = None;
        self.paint_search(scene)?;
        self.paint_strip(scene)?;
        self.sync_card_headers(scene, s)?;
        self.entering = false;
        let run_anim = animate && scene.motion;
        self.focus_locked = run_anim && preserved;
        if !self.focus_locked {
            self.sync_focus_ring(scene, run_anim)?;
        }
        self.anim_start = run_anim.then(Instant::now);
        self.tick_animation(dock_hwnd, clock, scene.motion)
    }

    fn rebuild_cards(&mut self, scene: &Scene, s: &State, animate: bool) -> Result<()> {
        let mut pool: Vec<CardVisual> = std::mem::take(&mut self.cards);
        let page_start = self.page * self.plan.max_per_page;
        let mut next_cards = Vec::with_capacity(self.plan.cards.len());
        let kids = self.cards_root.Children()?;

        for (local_i, &slot) in self.plan.cards.iter().enumerate() {
            let Some(&win_idx) = self.filtered.get(page_start + local_i) else {
                break;
            };
            let win = &self.wins[win_idx];
            let item = resolve_item(s, win_idx, win);
            if item.image.w == 0 && !win.path.is_empty() {
                if let Some(tx) = &s.icons {
                    let _ = tx.send(shell::Request::File(win.path.clone()));
                }
            }
            if let Some(pos) = pool
                .iter()
                .position(|c| c.hwnd == win.hwnd && c.pid == win.pid)
            {
                let mut card = pool.swap_remove(pos);
                card.from = card.current;
                card.to = slot.frame;
                if let Some(t) = &mut card.thumb {
                    t.refresh_size();
                }
                if card.title != win.name {
                    card.title = win.name.clone();
                    let (sel, ch) = card.painted;
                    card.paint_header(scene, &item, sel, ch)?;
                }
                card.resize_if_needed(scene, &item, slot, self.scale)?;
                if !animate {
                    card.current = slot.frame;
                    card.root.SetOffset(v3(slot.frame.x, slot.frame.y, 0.))?;
                    card.root.SetScale(v3(1., 1., 1.))?;
                }
                next_cards.push(card);
            } else {
                let mut card = CardVisual::new(
                    scene,
                    &self.brushes,
                    self.hwnd,
                    win,
                    &item,
                    slot,
                    self.scale,
                    s.demo,
                )?;
                if animate {
                    card.from = b(slot.frame.x, slot.frame.y + 14., slot.frame.w, slot.frame.h);
                    card.current = card.from;
                    card.root.SetOffset(v3(card.from.x, card.from.y, 0.))?;
                }
                kids.InsertAtTop(&card.root)?;
                next_cards.push(card);
            }
        }
        // Remove retired cards cleanly (drops their DWM thumbnails immediately).
        for old in pool {
            let _ = kids.Remove(&old.root);
        }
        self.cards = next_cards;

        // Empty-state label when zero windows match filter
        if self.cards.is_empty() {
            let ew = 380f32.min(self.plan.stage.w);
            let eh = 72.;
            let area = b(
                (self.plan.width - ew) * 0.5,
                self.plan.stage.y + (self.plan.stage.h - eh) * 0.45,
                ew,
                eh,
            );
            if let Some(existing) = self.empty_layer.take() {
                let _ = self.root.Children()?.Remove(&existing.node);
            }
            let layer = scene.detached_surface(area, self.scale)?;
            let title = if self.query.is_empty() {
                "No open windows".to_string()
            } else {
                format!("No windows matching “{}”", self.query.trim())
            };
            let sub = if self.query.is_empty() {
                "Open an app from the dock or switch desktops below"
            } else {
                "Press Esc to clear your search"
            };
            scene.paint(&layer, |c| {
                c.mid(&title, b(0., 8., c.w, 28.), 17, WHITE);
                c.mid(sub, b(0., 38., c.w, 22.), 13, DIM);
            })?;
            self.root.Children()?.InsertAtTop(&layer.node)?;
            self.empty_layer = Some(layer);
        } else if let Some(old) = self.empty_layer.take() {
            let _ = self.root.Children()?.Remove(&old.node);
        }
        Ok(())
    }

    pub fn tick_animation(
        &mut self,
        dock_hwnd: HWND,
        clock: &mut preview::Clock,
        motion: bool,
    ) -> Result<()> {
        clock.waiting = false;
        let (k, done) = if !motion {
            (1., true)
        } else if let Some(start) = self.anim_start {
            let elapsed = start.elapsed().as_secs_f32() * 1000.;
            if elapsed >= ANIM_MS {
                (1., true)
            } else {
                (spring_ease(elapsed / ANIM_MS), false)
            }
        } else {
            (1., true)
        };
        let opacity = if self.entering {
            (k * 255.).round().clamp(0., 255.) as u8
        } else {
            255
        };
        let sc = if self.entering && !done {
            0.955 + 0.045 * k
        } else {
            1.
        };
        let mut tracked_focus = None;
        for (i, card) in self.cards.iter_mut().enumerate() {
            let rect = lerp_box(card.from, card.to, k);
            let display = center_scale(rect, sc);
            let sx = (display.w / card.to.w.max(1.)).max(0.01);
            let sy = (display.h / card.to.h.max(1.)).max(0.01);
            card.current = display;
            card.root.SetOffset(v3(display.x, display.y, 0.))?;
            card.root.SetScale(v3(sx, sy, 1.))?;
            if self.focus_locked && self.selected == Some(i) {
                tracked_focus = Some(display);
            }
            card.place_thumb(display, sx, sy, self.scale, opacity)?;
        }
        if let Some(frame) = tracked_focus {
            self.focus_ring.track(frame)?;
        }
        if done {
            self.anim_start = None;
            self.entering = false;
            self.focus_locked = false;
        } else if !clock.request_msg(dock_hwnd, FRAME_MSG) {
            // If the vsync clock cannot be scheduled, snap immediately so
            // cards and live thumbnails never stall mid-transition.
            self.anim_start = None;
            self.entering = false;
            let was_locked = std::mem::replace(&mut self.focus_locked, false);
            let mut snapped_focus = None;
            for (i, card) in self.cards.iter_mut().enumerate() {
                card.current = card.to;
                card.root.SetOffset(v3(card.to.x, card.to.y, 0.))?;
                card.root.SetScale(v3(1., 1., 1.))?;
                if was_locked && self.selected == Some(i) {
                    snapped_focus = Some(card.to);
                }
                card.place_thumb(card.to, 1., 1., self.scale, 255)?;
            }
            if let Some(frame) = snapped_focus {
                self.focus_ring.track(frame)?;
            }
        }
        Ok(())
    }

    fn sync_focus_ring(&mut self, scene: &Scene, animate: bool) -> Result<()> {
        let target = self.selected.and_then(|i| self.cards.get(i)).map(|c| c.to);
        self.focus_ring
            .set(&scene.comp, target, animate && scene.motion)
    }

    fn sync_card_headers(&mut self, scene: &Scene, s: &State) -> Result<()> {
        let page_start = self.page * self.plan.max_per_page;
        for (i, card) in self.cards.iter_mut().enumerate() {
            let sel = self.selected == Some(i);
            let close_hot = self.hot == Hit::Close(i);
            if card.painted != (sel, close_hot) {
                if let Some(&win_idx) = self.filtered.get(page_start + i) {
                    if let Some(w) = self.wins.get(win_idx) {
                        let item = resolve_item(s, win_idx, w);
                        card.paint_header(scene, &item, sel, close_hot)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn paint_search(&self, scene: &Scene) -> Result<()> {
        let has_q = !self.query.is_empty();
        let badge_w = search_badge_w(self.plan.search.w);
        let compact = badge_w < 96.;
        let count_text = if has_q {
            format!("{}/{}", self.filtered.len(), self.wins.len())
        } else if compact {
            format!("{} open", self.wins.len())
        } else if self.wins.len() == 1 {
            "1 open window".to_string()
        } else {
            format!("{} open windows", self.wins.len())
        };
        let clear_hot = self.hot == Hit::SearchClear;
        scene.paint(&self.search_layer, |c| {
            let full = b(0., 0., c.w, c.h);
            c.gradient(full, 22., CAPSULE_GRADIENT);
            c.border(inset(full, 0.5), 21.5, PILL_EDGE, 1.);
            c.sym("\u{e721}", b(14., 0., 24., c.h), 14, DIM);
            let clr_x = c.w - badge_w - 38.;
            let text_right = if has_q {
                clr_x - 6.
            } else {
                c.w - badge_w - 14.
            };
            if let Some((edit, _)) = &self.rename {
                c.bold(
                    &format!("Rename   {}│", edit.draft),
                    b(44., 0., (text_right - 44.).max(32.), c.h),
                    14,
                    WHITE,
                );
            } else if let Some(message) = &self.feedback {
                c.text(
                    message,
                    b(44., 0., (text_right - 44.).max(32.), c.h),
                    13,
                    ACTIVE_CHIP_INK,
                );
            } else if has_q {
                c.bold(
                    &self.query,
                    b(44., 0., (text_right - 44.).max(32.), c.h),
                    14,
                    WHITE,
                );
                let clr = b(clr_x, 9., 26., 26.);
                if clear_hot {
                    c.fill(clr, 13., HOVER);
                }
                c.sym("\u{e711}", clr, 10, if clear_hot { WHITE } else { DIM });
            } else {
                c.text(
                    if compact {
                        "Search windows…"
                    } else {
                        "Search windows · F2 rename · Drag to desktop"
                    },
                    b(44., 0., (text_right - 44.).max(32.), c.h),
                    14,
                    FAINT,
                );
            }
            let badge = b(c.w - badge_w - 8., 7., badge_w, c.h - 14.);
            c.fill(badge, 15., TILE);
            c.mid(
                if self.rename.is_some() {
                    "↵ Save"
                } else {
                    &count_text
                },
                badge,
                12,
                DIM,
            );
        })
    }

    fn paint_strip(&self, scene: &Scene) -> Result<()> {
        let strip = self.plan.strip;
        let hot = self.hot;
        scene.paint(&self.strip_layer, |c| {
            let full = b(0., 0., c.w, c.h);
            c.gradient(full, 19., CAPSULE_GRADIENT);
            c.border(inset(full, 0.5), 18.5, PILL_EDGE, 1.);
            for chip in &self.plan.desktop_chips {
                let r = b(
                    chip.rect.x - strip.x,
                    chip.rect.y - strip.y,
                    chip.rect.w,
                    chip.rect.h,
                );
                let active = self.desktops.get(chip.index).is_some_and(|d| d.active);
                let is_hot = hot == Hit::Desktop(chip.index);
                if is_hot && matches!(self.pressed, Some(Hit::Card(_))) {
                    c.fill(r, 15., 0x604da6e4);
                    c.border(inset(r, 0.5), 14.5, BLUE, 1.5);
                } else if active {
                    c.fill(r, 15., ACTIVE_CHIP_BG);
                    c.border(inset(r, 0.5), 14.5, ACTIVE_CHIP_RIM, 0.85);
                } else if is_hot {
                    c.fill(r, 15., HOVER);
                }
                if let Some(d) = self.desktops.get(chip.index) {
                    let ink = if active {
                        ACTIVE_CHIP_INK
                    } else if is_hot {
                        WHITE
                    } else {
                        DIM
                    };
                    if let Some((edit, _)) = &self.rename {
                        if edit.desktop_index == chip.index {
                            c.mid(&format!("{}│", edit.draft), r, 12, BLUE);
                            continue;
                        }
                    }
                    c.mid(&d.name, r, 12, ink);
                }
            }
            if !self.plan.desktop_chips.is_empty() {
                let dx = self.plan.new_desktop.x - strip.x - 4.;
                c.line(dx, 10., dx, c.h - 10., 0x24deeeff, 0.8);
            }
            let nr = b(
                self.plan.new_desktop.x - strip.x,
                self.plan.new_desktop.y - strip.y,
                self.plan.new_desktop.w,
                self.plan.new_desktop.h,
            );
            if hot == Hit::NewDesktop {
                c.fill(nr, 15., HOVER);
            }
            c.sym("\u{e710}", b(nr.x + 8., nr.y, 16., nr.h), 11, BLUE);
            c.bold(
                "New desktop",
                b(nr.x + 26., nr.y, nr.w - 30., nr.h),
                12,
                if hot == Hit::NewDesktop {
                    WHITE
                } else {
                    0xffd7e5f7
                },
            );
            if let (Some(prev), Some(next)) = (self.plan.prev_page, self.plan.next_page) {
                for (btn, delta, glyph) in [(prev, -1, "\u{e76b}"), (next, 1, "\u{e76c}")] {
                    let r = b(btn.x - strip.x, btn.y - strip.y, btn.w, btn.h);
                    if hot == Hit::Page(delta) {
                        c.fill(r, 15., HOVER);
                    }
                    c.sym(glyph, r, 11, WHITE);
                }
                c.mid(
                    &format!("{}/{}", self.page + 1, self.plan.pages),
                    b(prev.x - strip.x + prev.w, prev.y - strip.y, 36., prev.h),
                    11,
                    DIM,
                );
            }
        })
    }

    fn start_rename(&mut self, scene: &Scene, s: &State, idx: usize) -> Result<()> {
        let Some(desk) = self.desktops.get(idx) else {
            return Ok(());
        };
        let id = if s.demo {
            String::new()
        } else {
            let live = expose_v2::discover_system_desktops();
            let Some(target) = live
                .get(idx)
                .filter(|d| d.guid().is_some() && d.name == desk.name)
            else {
                self.feedback = Some("Desktop changed or unavailable. Reopen Exposé.".into());
                return self.paint_search(scene);
            };
            target.id.clone()
        };
        self.feedback = None;
        let mut edit = DesktopRenameSession::begin(idx, &desk.name);
        edit.draft.clear();
        self.rename = Some((edit, id));
        self.paint_search(scene)?;
        self.paint_strip(scene)
    }

    fn finish_rename(&mut self, scene: &Scene, s: &State, save: bool) -> Result<()> {
        if let Some((edit, id)) = self.rename.take().filter(|_| save) {
            let name = edit.sanitized_draft();
            let idx = edit.desktop_index;
            if name.is_empty() {
                self.feedback = Some("A desktop needs a name".into());
            } else if let Some(d) = self.desktops.get_mut(idx) {
                let saved = s.demo
                    || (expose_v2::discover_system_desktops()
                        .get(idx)
                        .is_some_and(|target| {
                            target.id == id && target.name == edit.original_name
                        })
                        && expose_v2::persist_desktop_name_to_registry(&id, &name)
                        && expose_v2::discover_system_desktops()
                            .iter()
                            .any(|t| t.id == id && t.name == name));
                if saved {
                    d.name = name;
                } else {
                    self.feedback = Some("Couldn't save the desktop name. Reopen Exposé.".into());
                }
            }
        }
        self.paint_search(scene)?;
        self.paint_strip(scene)
    }

    fn drop_card(&mut self, s: &State, card: usize, index: usize) -> String {
        let Some(target) = self.desktops.get(index) else {
            return "Desktop no longer available".into();
        };
        if target.active {
            return "Window is already on this desktop".into();
        }
        let Some(card) = self.cards.get(card) else {
            return "Window no longer available".into();
        };
        if s.demo {
            return "Demo mode · Window left in place".into();
        }
        if !self
            .wins
            .iter()
            .any(|w| w.hwnd == card.hwnd && w.pid == card.pid && w.alive())
        {
            return "The window has closed".into();
        }
        let desktops = expose_v2::discover_system_desktops();
        let Some(dest) = desktops
            .get(index)
            .filter(|d| d.name == target.name && !d.active)
        else {
            return "Desktop changed. Reopen Exposé.".into();
        };
        match expose_v2::move_window_to_desktop_com(card.hwnd.0 as isize, &dest.id, dest.guid()) {
            DesktopMoveResult::MovedViaCom { .. } => {
                self.wins.retain(|w| w.hwnd != card.hwnd);
                self.app_names = self
                    .wins
                    .iter()
                    .enumerate()
                    .map(|(i, w)| resolve_item(s, i, w).name)
                    .collect();
                format!("Moved to {}", dest.name)
            }
            DesktopMoveResult::Failed { reason }
            | DesktopMoveResult::MovedViaFallback { reason, .. } => reason,
        }
    }

    pub fn handle_mouse(
        &mut self,
        scene: &Scene,
        dock_hwnd: HWND,
        clock: &mut preview::Clock,
        s: &State,
        msg: &MSG,
    ) -> Result<Outcome> {
        let l = msg.lParam;
        let (px, py) = (l.0 as i16 as f32, (l.0 >> 16) as i16 as f32);
        let (x, y) = (px / self.scale, py / self.scale);
        match msg.message {
            WM_MOUSEMOVE => {
                if !self.tracking {
                    unsafe {
                        let mut t = TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as _,
                            dwFlags: TME_LEAVE,
                            hwndTrack: self.hwnd,
                            dwHoverTime: 0,
                        };
                        self.tracking = TrackMouseEvent(&mut t).is_ok();
                    }
                }
                self.update_hover(scene, s, x, y)?;
            }
            WM_MOUSELEAVE => {
                self.tracking = false;
                self.pressed = None;
                self.update_hover(scene, s, -1., -1.)?;
            }
            WM_LBUTTONDOWN | WM_MBUTTONDOWN => {
                self.feedback = None;
                if self.rename.is_some() {
                    self.finish_rename(scene, s, false)?;
                }
                self.pressed = Some(self.plan.hit(x, y, !self.query.is_empty()));
            }
            WM_LBUTTONUP => {
                let hit = self.plan.hit(x, y, !self.query.is_empty());
                let pressed = self.pressed.take();
                if let (Some(Hit::Card(card)), Hit::Desktop(idx)) = (pressed, hit) {
                    self.feedback = Some(self.drop_card(s, card, idx));
                    self.reflow(scene, dock_hwnd, clock, s, true)?;
                } else if pressed == Some(hit) {
                    return self.activate_hit(scene, dock_hwnd, clock, s, hit);
                }
            }
            WM_MBUTTONUP => {
                let hit = self.plan.hit(x, y, !self.query.is_empty());
                if self.pressed.take() == Some(hit) {
                    if let Hit::Card(i) | Hit::Close(i) = hit {
                        if let Some(card) = self.cards.get(i) {
                            return Ok(Outcome::CloseWindow(card.hwnd));
                        }
                    }
                }
            }
            WM_RBUTTONUP => {
                self.pressed = None;
                if let Hit::Desktop(index) = self.plan.hit(x, y, !self.query.is_empty()) {
                    self.start_rename(scene, s, index)?;
                    return Ok(Outcome::Keep);
                }
                return Ok(Outcome::Dismiss);
            }
            WM_MOUSEWHEEL => {
                let delta = (msg.wParam.0 >> 16) as i16;
                if delta != 0 && self.plan.pages > 1 {
                    let step = if delta < 0 { 1 } else { -1 };
                    self.page =
                        (self.page as i32 + step).rem_euclid(self.plan.pages as i32) as usize;
                    self.reflow(scene, dock_hwnd, clock, s, true)?;
                }
            }
            _ => (),
        }
        Ok(Outcome::Keep)
    }

    fn update_hover(&mut self, scene: &Scene, s: &State, x: f32, y: f32) -> Result<()> {
        let next = self.plan.hit(x, y, !self.query.is_empty());
        let prev_hot = self.hot;
        let prev_sel = self.selected;
        self.hot = next;
        if let Hit::Card(i) | Hit::Close(i) = next {
            self.selected = Some(i);
        }
        if self.selected != prev_sel {
            self.focus_locked = false;
            self.sync_focus_ring(scene, true)?;
        }
        if prev_hot != next || self.selected != prev_sel {
            self.sync_card_headers(scene, s)?;
            if matches!(prev_hot, Hit::SearchClear) || matches!(next, Hit::SearchClear) {
                self.paint_search(scene)?;
            }
            if matches!(prev_hot, Hit::Desktop(_) | Hit::NewDesktop | Hit::Page(_))
                || matches!(next, Hit::Desktop(_) | Hit::NewDesktop | Hit::Page(_))
            {
                self.paint_strip(scene)?;
            }
        }
        Ok(())
    }

    fn activate_hit(
        &mut self,
        scene: &Scene,
        dock_hwnd: HWND,
        clock: &mut preview::Clock,
        s: &State,
        hit: Hit,
    ) -> Result<Outcome> {
        match hit {
            Hit::Empty => Ok(Outcome::Dismiss),
            Hit::SearchBar => Ok(Outcome::Keep),
            Hit::SearchClear => {
                self.query.clear();
                self.page = 0;
                self.reflow(scene, dock_hwnd, clock, s, true)?;
                Ok(Outcome::Keep)
            }
            Hit::Card(i) => Ok(self
                .cards
                .get(i)
                .map_or(Outcome::Dismiss, |c| Outcome::Activate(c.hwnd))),
            Hit::Close(i) => Ok(self
                .cards
                .get(i)
                .map_or(Outcome::Keep, |c| Outcome::CloseWindow(c.hwnd))),
            Hit::Desktop(target) => {
                let current = self.desktops.iter().position(|d| d.active).unwrap_or(0);
                if target == current {
                    Ok(Outcome::Dismiss)
                } else {
                    Ok(Outcome::SwitchDesktop(target as isize - current as isize))
                }
            }
            Hit::NewDesktop => Ok(Outcome::NewDesktop),
            Hit::Page(step) => {
                if self.plan.pages > 1 {
                    self.page =
                        (self.page as i32 + step).rem_euclid(self.plan.pages as i32) as usize;
                    self.reflow(scene, dock_hwnd, clock, s, true)?;
                }
                Ok(Outcome::Keep)
            }
        }
    }

    pub fn handle_key(
        &mut self,
        scene: &Scene,
        dock_hwnd: HWND,
        clock: &mut preview::Clock,
        s: &State,
        key: u16,
    ) -> Result<Outcome> {
        let ctrl =
            unsafe { GetKeyState(VK_CONTROL.0 as i32) < 0 && GetKeyState(VK_MENU.0 as i32) >= 0 };
        let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 };
        if self.rename.is_some() {
            if key == VK_ESCAPE.0 || key == VK_RETURN.0 {
                self.finish_rename(scene, s, key == VK_RETURN.0)?;
            }
            return Ok(Outcome::Keep);
        }
        if key == VK_F2.0 {
            let idx = match self.hot {
                Hit::Desktop(idx) => idx,
                _ => self
                    .desktops
                    .iter()
                    .position(|d| d.active)
                    .unwrap_or_default(),
            };
            self.start_rename(scene, s, idx)?;
            return Ok(Outcome::Keep);
        }
        if ctrl && matches!(key, k if k == VK_LEFT.0 || k == VK_RIGHT.0) {
            return Ok(Outcome::SwitchDesktop(if key == VK_LEFT.0 {
                -1
            } else {
                1
            }));
        }
        if ctrl && key == VK_W.0 {
            if let Some(card) = self.selected.and_then(|i| self.cards.get(i)) {
                return Ok(Outcome::CloseWindow(card.hwnd));
            }
            return Ok(Outcome::Keep);
        }
        if ctrl && key == VK_BACK.0 && !self.query.is_empty() {
            self.query.clear();
            self.page = 0;
            self.reflow(scene, dock_hwnd, clock, s, true)?;
            return Ok(Outcome::Keep);
        }
        if ctrl && key == VK_V.0 {
            if crate::typing::paste(dock_hwnd, &mut self.query) {
                self.page = 0;
                self.reflow(scene, dock_hwnd, clock, s, true)?;
            }
            return Ok(Outcome::Keep);
        }
        match key {
            k if k == VK_ESCAPE.0 => {
                if !self.query.is_empty() {
                    self.query.clear();
                    self.page = 0;
                    self.reflow(scene, dock_hwnd, clock, s, true)?;
                    return Ok(Outcome::Keep);
                }
                return Ok(Outcome::Dismiss);
            }
            k if k == VK_RETURN.0 => {
                if let Some(card) = self.selected.and_then(|i| self.cards.get(i)) {
                    return Ok(Outcome::Activate(card.hwnd));
                }
                return Ok(Outcome::Dismiss);
            }
            k if k == VK_DELETE.0 && self.query.is_empty() => {
                if let Some(card) = self.selected.and_then(|i| self.cards.get(i)) {
                    return Ok(Outcome::CloseWindow(card.hwnd));
                }
            }
            k if (k == VK_PRIOR.0 || k == VK_NEXT.0) && self.plan.pages > 1 => {
                let step = if k == VK_PRIOR.0 { -1 } else { 1 };
                self.page = (self.page as i32 + step).rem_euclid(self.plan.pages as i32) as usize;
                self.reflow(scene, dock_hwnd, clock, s, true)?;
            }
            x if x == VK_LEFT.0
                || x == VK_RIGHT.0
                || x == VK_UP.0
                || x == VK_DOWN.0
                || x == VK_TAB.0
                || x == VK_HOME.0
                || x == VK_END.0 =>
            {
                let next = self.plan.step(self.selected, key, shift);
                if next != self.selected {
                    self.selected = next;
                    self.focus_locked = false;
                    self.sync_focus_ring(scene, true)?;
                    self.sync_card_headers(scene, s)?;
                }
            }
            _ => (),
        }
        Ok(Outcome::Keep)
    }

    pub fn handle_char(
        &mut self,
        scene: &Scene,
        dock_hwnd: HWND,
        clock: &mut preview::Clock,
        s: &State,
        ch: char,
    ) -> Result<()> {
        if let Some((edit, _)) = &mut self.rename {
            if ch == '\u{8}' {
                edit.backspace()
            } else {
                edit.push_char(ch)
            }
            self.paint_strip(scene)?;
            return self.paint_search(scene);
        }
        self.feedback = None;
        if ch == '\u{8}' {
            if self.query.pop().is_none() {
                return Ok(());
            }
        } else if !ch.is_control() && self.query.chars().count() < 80 {
            self.query.push(ch);
        } else {
            return Ok(());
        }
        self.page = 0;
        self.reflow(scene, dock_hwnd, clock, s, true)
    }
}

/// Execute a virtual desktop step (`Win+Ctrl+Left/Right`) or creation (`Win+Ctrl+D`).
pub fn switch_virtual_desktop(delta: isize) {
    let key = if delta < 0 { VK_LEFT } else { VK_RIGHT };
    let steps = delta.unsigned_abs().min(12);
    if steps == 0 {
        return;
    }
    if steps == 1 {
        let _ = winkey::desktop_shortcut(key);
        return;
    }
    let _ = std::thread::Builder::new()
        .name("glint-desktop-switch".into())
        .spawn(move || {
            for i in 0..steps {
                let _ = winkey::desktop_shortcut(key);
                if i + 1 < steps {
                    std::thread::sleep(Duration::from_millis(35));
                }
            }
        });
}

pub fn create_virtual_desktop() {
    let _ = winkey::desktop_shortcut(VK_D);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desktops(n: usize, active: usize) -> Vec<DesktopInfo> {
        (0..n)
            .map(|i| DesktopInfo {
                name: format!("Desktop {}", i + 1),
                active: i == active,
            })
            .collect()
    }

    fn overlap(a: Box2, b: Box2) -> bool {
        let x = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
        let y = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
        x > 0.5 && y > 0.5
    }

    #[test]
    fn grid_never_overlaps_or_exceeds_viewport_across_resolutions() {
        for (w, h, dock) in [
            (360., 500., 68.),
            (800., 500., 68.),
            (960., 540., 74.),
            (1080., 1920., 80.),
            (1280., 720., 72.),
            (1440., 900., 74.),
            (1920., 1080., 74.),
            (2560., 1440., 128.),
            (3440., 1440., 74.),
        ] {
            for count in [0usize, 1, 2, 3, 4, 5, 6, 7, 9, 12, 25] {
                for d_count in [1usize, 2, 4, 9] {
                    let ds = desktops(d_count, d_count - 1);
                    let plan = GridPlan::compute(w, h, dock, count, 0, &ds);
                    assert!(
                        plan.search.x >= 0.
                            && plan.search.x + plan.search.w <= w + 0.5
                            && plan.search.y >= 0.,
                        "search OOB at {w}x{h}"
                    );
                    assert!(
                        plan.strip.x >= 0.
                            && plan.strip.x + plan.strip.w <= w + 0.5
                            && plan.strip.y + plan.strip.h <= h - dock.min(h * 0.36) + 1.5,
                        "strip OOB at {w}x{h} d={d_count}: {:?} dock={dock}",
                        plan.strip
                    );
                    let inside_strip = |r: Box2| {
                        r.x >= plan.strip.x - 0.5
                            && r.x + r.w <= plan.strip.x + plan.strip.w + 0.5
                            && r.y >= plan.strip.y - 0.5
                            && r.y + r.h <= plan.strip.y + plan.strip.h + 0.5
                    };
                    for chip in &plan.desktop_chips {
                        assert!(
                            inside_strip(chip.rect),
                            "desktop chip OOB at {w}x{h} count={count}: {:?} vs {:?}",
                            chip.rect,
                            plan.strip
                        );
                    }
                    assert!(
                        inside_strip(plan.new_desktop),
                        "new_desktop OOB at {w}x{h} count={count}: {:?} vs {:?}",
                        plan.new_desktop,
                        plan.strip
                    );
                    if let Some(prev) = plan.prev_page {
                        assert!(
                            inside_strip(prev),
                            "prev_page OOB at {w}x{h} count={count}: {:?} vs {:?}",
                            prev,
                            plan.strip
                        );
                    }
                    if let Some(next) = plan.next_page {
                        assert!(
                            inside_strip(next),
                            "next_page OOB at {w}x{h} count={count}: {:?} vs {:?}",
                            next,
                            plan.strip
                        );
                    }
                    for (i, a) in plan.cards.iter().enumerate() {
                        assert!(
                            a.frame.x >= 0.
                                && a.frame.x + a.frame.w <= w + 0.5
                                && a.frame.y >= plan.search.y + plan.search.h - 0.5
                                && a.frame.y + a.frame.h <= plan.strip.y + 0.5,
                            "card {i} OOB at {w}x{h} count={count}: {:?}",
                            a.frame
                        );
                        for b in &plan.cards[i + 1..] {
                            assert!(
                                !overlap(a.frame, b.frame),
                                "cards overlap at {w}x{h} count={count}: {:?} vs {:?}",
                                a.frame,
                                b.frame
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn five_windows_center_bottom_row_and_support_spatial_arrows() {
        let plan = GridPlan::compute(1920., 1080., 74., 5, 0, &desktops(2, 0));
        assert_eq!(plan.cards.len(), 5);
        assert_eq!(plan.cards[0].row, 0);
        assert_eq!(plan.cards[2].row, 0);
        assert_eq!(plan.cards[3].row, 1);
        assert_eq!(plan.cards[4].row, 1);
        // Bottom row of 2 is horizontally centered under the top row of 3.
        let top_mid = (plan.cards[0].frame.x + plan.cards[2].frame.x + plan.cards[2].frame.w) * 0.5;
        let bot_mid = (plan.cards[3].frame.x + plan.cards[4].frame.x + plan.cards[4].frame.w) * 0.5;
        assert!((top_mid - bot_mid).abs() < 1.5);
        // Spatial down/up round-trips symmetrically across the 3-over-2 grid.
        assert_eq!(plan.step(Some(0), VK_DOWN.0, false), Some(3));
        assert_eq!(plan.step(Some(3), VK_UP.0, false), Some(0));
        assert_eq!(plan.step(Some(2), VK_DOWN.0, false), Some(4));
        assert_eq!(plan.step(Some(4), VK_UP.0, false), Some(2));
        // Vertical wrap-around from top row reaches bottom row symmetrically.
        assert_eq!(plan.step(Some(0), VK_UP.0, false), Some(3));
        assert_eq!(plan.step(Some(2), VK_UP.0, false), Some(4));
    }

    #[test]
    fn filtering_ranks_prefixes_and_preserves_mru_order() {
        let mk = |name: &str, exe: &str| Window {
            hwnd: HWND::default(),
            name: name.into(),
            exe: exe.into(),
            path: String::new(),
            pid: 1,
        };
        let wins = vec![
            mk("D:CODE — Mozilla Firefox", "firefox"),
            mk("ChatGPT", "chatgpt"),
            mk("#chat | general — Discord", "discord"),
            mk("Windows PowerShell", "pwsh"),
            mk("Glint Code Optimization", "antigravity"),
        ];
        let apps = vec![
            "Firefox".into(),
            "ChatGPT".into(),
            "Discord".into(),
            "Terminal".into(),
            "Antigravity".into(),
        ];
        assert_eq!(filter_windows(&wins, &apps, "   "), vec![0, 1, 2, 3, 4]);
        // "chat" prefix hits ChatGPT first (prefix), then Discord (#chat word prefix).
        assert_eq!(filter_windows(&wins, &apps, "chat"), vec![1, 2]);
        // "term" hits Terminal via friendly app name.
        assert_eq!(filter_windows(&wins, &apps, "term"), vec![3]);
        // "fire" hits Firefox via app/exe.
        assert_eq!(filter_windows(&wins, &apps, "fire"), vec![0]);
    }

    #[test]
    fn virtual_desktop_registry_guid_parsing_handles_custom_names_and_empty() {
        let g1 = [
            0x78, 0x56, 0x34, 0x12, 0xbc, 0x9a, 0xf0, 0xde, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66,
            0x77, 0x88,
        ];
        let g2 = [1u8; 16];
        let mut ids = Vec::new();
        ids.extend_from_slice(&g1);
        ids.extend_from_slice(&g2);
        let mut names = HashMap::new();
        names.insert(
            "{12345678-9ABC-DEF0-1122-334455667788}".into(),
            "Work".into(),
        );
        let parsed = parse_desktop_guids(&ids, &g2, &names);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "Work");
        assert!(!parsed[0].active);
        assert_eq!(parsed[1].name, "Desktop 2");
        assert!(parsed[1].active);

        let fallback = parse_desktop_guids(&[], &[], &HashMap::new());
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[0].name, "Desktop 1");
        assert!(fallback[0].active);
    }

    #[test]
    fn hit_testing_and_pagination_stay_aligned_on_narrow_and_wide_screens() {
        let ds = desktops(3, 1);
        let wide = GridPlan::compute(1920., 1080., 74., 25, 1, &ds);
        assert_eq!(wide.max_per_page, 12);
        assert_eq!(wide.pages, 3);
        assert_eq!(wide.page, 1);
        assert_eq!(wide.cards.len(), 12);
        // Clear button only triggers when a query is active.
        let cx = wide.search_clear.x + wide.search_clear.w * 0.5;
        let cy = wide.search_clear.y + wide.search_clear.h * 0.5;
        assert_eq!(wide.hit(cx, cy, false), Hit::SearchBar);
        assert_eq!(wide.hit(cx, cy, true), Hit::SearchClear);
        // Close button takes priority over the card frame.
        let c0 = wide.cards[0];
        assert_eq!(
            wide.hit(c0.close.x + 10., c0.close.y + 10., false),
            Hit::Close(0)
        );
        assert_eq!(
            wide.hit(c0.thumb.x + 12., c0.thumb.y + 12., false),
            Hit::Card(0)
        );
        // Desktop chips, New desktop, pagination arrows, and empty backdrop hit cleanly.
        let chip = &wide.desktop_chips[1];
        assert_eq!(
            wide.hit(chip.rect.x + 10., chip.rect.y + 10., false),
            Hit::Desktop(1)
        );
        assert_eq!(
            wide.hit(wide.new_desktop.x + 10., wide.new_desktop.y + 10., false),
            Hit::NewDesktop
        );
        let prev = wide.prev_page.unwrap();
        let next = wide.next_page.unwrap();
        assert_eq!(wide.hit(prev.x + 10., prev.y + 10., false), Hit::Page(-1));
        assert_eq!(wide.hit(next.x + 10., next.y + 10., false), Hit::Page(1));
        assert_eq!(wide.hit(4., 4., false), Hit::Empty);

        // Narrow screen keeps search_clear strictly left of the compact count badge and inside search.
        let narrow = GridPlan::compute(360., 500., 68., 10, 99, &ds);
        assert_eq!(narrow.max_per_page, 6);
        assert_eq!(narrow.page, 1); // clamped to last valid page
        assert_eq!(narrow.cards.len(), 4);
        let badge_left = narrow.search.x + narrow.search.w - search_badge_w(narrow.search.w) - 8.;
        assert!(narrow.search_clear.x >= narrow.search.x + 44.);
        assert!(narrow.search_clear.x + narrow.search_clear.w <= badge_left + 0.5);
    }

    #[test]
    fn spring_ease_and_focus_ring_geometry_stay_smooth_and_concentric() {
        assert_eq!(spring_ease(-0.5), 0.);
        assert_eq!(spring_ease(0.), 0.);
        assert_eq!(spring_ease(1.), 1.);
        assert_eq!(spring_ease(1.5), 1.);
        let mut prev = 0.;
        for i in 1..=100 {
            let v = spring_ease(i as f32 / 100.);
            assert!((prev..=1.).contains(&v), "non-monotone at step {i}: {v}");
            prev = v;
        }
        // Smooth launch (zero initial jerk) — first 7% of duration stays well below 20%.
        assert!(spring_ease(0.07) < 0.15);
        // Reaches decisive glide by midpoint and settles smoothly near the end.
        let mid = spring_ease(0.45);
        assert!((0.72..0.88).contains(&mid));
        assert!(spring_ease(0.85) > 0.97);

        // Constants match the literal offsets baked into FocusRing ExpressionAnimations.
        assert_eq!(RING_OUTSET, 1.);
        assert_eq!(RING_PAD, 4.);
        assert_eq!(GLOW_INSET, 2.);

        let card = b(120., 160., 520., 333.);
        let (rim_vis, rim_stroke, rim_r, glow, glow_r) = ring_geometry(card);
        // Rim arc center matches card corner center exactly (mathematically concentric).
        assert!((rim_stroke.x + rim_r - (card.x + CARD_RADIUS)).abs() < 0.001);
        assert!((rim_stroke.y + rim_r - (card.y + CARD_RADIUS)).abs() < 0.001);
        // Glow arc center matches card corner center exactly and stays inside card bounds.
        assert!((glow.x + glow_r - (card.x + CARD_RADIUS)).abs() < 0.001);
        assert!((glow.y + glow_r - (card.y + CARD_RADIUS)).abs() < 0.001);
        assert!(glow.x > card.x && glow.x + glow.w < card.x + card.w);
        // Padded ShapeVisual leaves ample margin around the 1.5px stroke on all 4 sides.
        assert!(rim_stroke.x - rim_vis.x >= 3.);
        assert!((rim_vis.x + rim_vis.w) - (rim_stroke.x + rim_stroke.w) >= 3.);
        assert!(rim_stroke.y - rim_vis.y >= 3.);
        assert!((rim_vis.y + rim_vis.h) - (rim_stroke.y + rim_stroke.h) >= 3.);

        // Center scaling preserves exact center and collapses cleanly to identity at 1.0.
        let scaled = center_scale(card, 0.955);
        assert!(((scaled.x + scaled.w * 0.5) - (card.x + card.w * 0.5)).abs() < 0.001);
        assert!(((scaled.y + scaled.h * 0.5) - (card.y + card.h * 0.5)).abs() < 0.001);
        assert_eq!(center_scale(card, 1.), card);
    }
}
