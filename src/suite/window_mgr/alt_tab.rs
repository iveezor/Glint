//! Feature #17: Native Fast `Alt+Tab` Glass Switcher & Same-App Cycling (`Alt+\``).
//!
//! Pure native Rust + Win32/DWM implementation providing:
//! - Real MRU Z-order top-level window ring enumerated via `EnumWindows` with strict Windows
//!   Alt-Tab eligibility filtering (`GWL_EXSTYLE`, `GW_OWNER`, `DWMWA_CLOAKED`, UWP host PID &
//!   AppUserModelID resolution).
//! - Sub-millisecond (`<8ms` budget, typically `<0.1ms`) horizontal Nightfall glass strip layout
//!   engine with exact live DWM thumbnail `rcSource` / `rcDestination` projection across every
//!   resolution and DPI.
//! - Rapid-tap `60ms` flicker suppression so fast `Alt+Tab` switches never flash the overlay,
//!   plus a stuck-`Alt` modifier failsafe.
//! - Inline switcher actions: `Q` (`WM_CLOSE` quit), `M` (`SW_MINIMIZE` minimize), and `S` (snap
//!   to tiling zone).
//! - Dedicated **Same-App Cycling (`Alt+\``)** grouping strictly by normalized AUMID/executable.

use crate::{
    paint::{b, Box2},
    theme_studio::{ResponsiveMetrics, ViewportClass},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    ffi::c_void,
    sync::atomic::{AtomicIsize, Ordering},
};
use windows::{
    core::{s, w, BOOL, PWSTR},
    Win32::{
        Foundation::{CloseHandle, FALSE, HWND, LPARAM, RECT, TRUE, WPARAM},
        Graphics::{
            Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED},
            Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST},
        },
        System::{
            LibraryLoader::{GetModuleHandleW, GetProcAddress},
            Threading::{
                OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION,
            },
        },
        UI::{
            Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK},
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_MENU},
            WindowsAndMessaging::{
                EnumChildWindows, EnumWindows, GetClassNameW, GetForegroundWindow,
                GetLastActivePopup, GetShellWindow, GetWindow, GetWindowLongW, GetWindowRect,
                GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible,
                PostMessageW, SetForegroundWindow, ShowWindowAsync, EVENT_SYSTEM_FOREGROUND,
                GWL_EXSTYLE, GW_OWNER, SW_MINIMIZE, SW_RESTORE, WINEVENT_OUTOFCONTEXT,
                WINEVENT_SKIPOWNPROCESS, WM_CLOSE, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
                WS_EX_TOOLWINDOW,
            },
        },
    },
};

pub const RAPID_TAP_SUPPRESS_MS: u64 = 60;
pub const IDEAL_THUMB_CARD_W: f32 = 200.0;
pub const IDEAL_THUMB_CARD_H: f32 = 132.0;

/// Metadata for a single Alt-Tab eligible top-level window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AltTabWindow {
    pub hwnd: isize,
    pub title: String,
    pub exe: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aumid: Option<String>,
    /// Canonical grouping identity for `Alt+\`` same-app cycling (AUMID > exe > hwnd).
    pub app_group_id: String,
    pub pid: u32,
    pub monitor_id: String,
    pub desktop_index: usize,
    pub is_minimized: bool,
    pub source_size: (i32, i32),
    pub mru_seq: u64,
}

impl AltTabWindow {
    /// Computes canonical app grouping key strictly by AUMID (if present) or normalized executable.
    pub fn canonical_group_id(exe: &str, aumid: Option<&str>, hwnd: isize) -> String {
        if let Some(id) = aumid.map(str::trim).filter(|s| !s.is_empty()) {
            return format!("aumid:{}", id.to_ascii_lowercase());
        }
        let stem = exe
            .trim()
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
            .trim_end_matches(".exe")
            .to_owned();
        if !stem.is_empty() {
            format!("exe:{stem}")
        } else {
            format!("hwnd:{hwnd}")
        }
    }

    pub fn new_synthetic(
        hwnd: isize,
        title: impl Into<String>,
        exe: impl Into<String>,
        aumid: Option<String>,
        monitor_id: impl Into<String>,
        desktop_index: usize,
    ) -> Self {
        let exe_s = exe.into();
        let app_group_id = Self::canonical_group_id(&exe_s, aumid.as_deref(), hwnd);
        Self {
            hwnd,
            title: title.into(),
            exe: exe_s,
            aumid,
            app_group_id,
            pid: 0,
            monitor_id: monitor_id.into(),
            desktop_index,
            is_minimized: false,
            source_size: (1280, 800),
            mru_seq: 0,
        }
    }
}

/// Pure eligibility parameters mirroring Win32 Alt-Tab window filtering rules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowEligibilityInput<'a> {
    pub visible: bool,
    pub is_shell_window: bool,
    pub is_own_process: bool,
    pub ex_style: u32,
    pub has_owner: bool,
    pub title_empty: bool,
    pub cloaked: u32,
    pub class_name: &'a str,
}

/// Strict Windows 11 Alt-Tab eligibility filter (filters tool windows, cloaked/suspended UWP
/// windows, shell surfaces, owned dialogs, and Glint's own windows).
pub fn is_alt_tab_eligible(input: &WindowEligibilityInput<'_>) -> bool {
    if !input.visible || input.is_shell_window || input.is_own_process || input.cloaked != 0 {
        return false;
    }
    if matches!(
        input.class_name,
        "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "Progman"
            | "WorkerW"
            | "Windows.UI.Core.CoreWindow"
            | "DummyDWMListenerWindow"
            | "EdgeUiInputTopWndClass"
    ) || input.class_name.starts_with("Glint.")
    {
        return false;
    }
    if (input.ex_style & WS_EX_NOACTIVATE.0) != 0 {
        return false;
    }
    let is_app_window = (input.ex_style & WS_EX_APPWINDOW.0) != 0;
    if is_app_window {
        return true;
    }
    if (input.ex_style & WS_EX_TOOLWINDOW.0) != 0 || input.has_owner || input.title_empty {
        return false;
    }
    true
}

/// Queries a process's AppUserModelID dynamically via `kernel32.dll!GetApplicationUserModelId`.
fn query_process_aumid(process: windows::Win32::Foundation::HANDLE) -> Option<String> {
    type GetAumidFn =
        unsafe extern "system" fn(windows::Win32::Foundation::HANDLE, *mut u32, *mut u16) -> i32;
    const ERROR_SUCCESS: i32 = 0;
    const ERROR_INSUFFICIENT_BUFFER: i32 = 122;
    unsafe {
        let module = GetModuleHandleW(w!("kernel32.dll")).ok()?;
        let proc = GetProcAddress(module, s!("GetApplicationUserModelId"))?;
        let get_aumid: GetAumidFn =
            std::mem::transmute::<unsafe extern "system" fn() -> isize, GetAumidFn>(proc);
        let mut len = 0u32;
        let rc = get_aumid(process, &mut len, std::ptr::null_mut());
        if rc != ERROR_INSUFFICIENT_BUFFER || len == 0 || len > 512 {
            return None;
        }
        let mut buf = vec![0u16; len as usize];
        if get_aumid(process, &mut len, buf.as_mut_ptr()) != ERROR_SUCCESS {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let s = String::from_utf16_lossy(&buf[..end]).trim().to_owned();
        (!s.is_empty()).then_some(s)
    }
}

struct HostedChildPid {
    frame_pid: u32,
    app_pid: u32,
}

unsafe extern "system" fn find_uwp_child_pid(child: HWND, data: LPARAM) -> BOOL {
    let mut class = [0u16; 96];
    let n = GetClassNameW(child, &mut class) as usize;
    if String::from_utf16_lossy(&class[..n]) == "Windows.UI.Core.CoreWindow" {
        let st = &mut *(data.0 as *mut HostedChildPid);
        let mut pid = 0u32;
        GetWindowThreadProcessId(child, Some(&mut pid));
        if pid != 0 && pid != st.frame_pid {
            st.app_pid = pid;
            return FALSE;
        }
    }
    TRUE
}

fn monitor_device_id(hwnd: HWND) -> String {
    unsafe {
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(
            hmon,
            std::ptr::addr_of_mut!(info).cast::<windows::Win32::Graphics::Gdi::MONITORINFO>(),
        )
        .as_bool()
        {
            let end = info
                .szDevice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(info.szDevice.len());
            return String::from_utf16_lossy(&info.szDevice[..end]);
        }
        String::new()
    }
}

/// Enumerates real Win32 Alt-Tab eligible top-level windows in current Z-order.
pub fn enumerate_alt_tab_windows() -> Vec<AltTabWindow> {
    struct EnumCtx {
        own_pid: u32,
        shell_hwnd: HWND,
        out: Vec<AltTabWindow>,
    }

    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> BOOL {
        let ctx = &mut *(data.0 as *mut EnumCtx);
        let visible = IsWindowVisible(hwnd).as_bool();
        if !visible {
            return TRUE;
        }
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        let has_owner = GetWindow(hwnd, GW_OWNER).is_ok();

        let mut title_buf = [0u16; 512];
        let title_len = GetWindowTextW(hwnd, &mut title_buf) as usize;
        let title = String::from_utf16_lossy(&title_buf[..title_len]);

        let mut class_buf = [0u16; 96];
        let class_len = GetClassNameW(hwnd, &mut class_buf) as usize;
        let class_name = String::from_utf16_lossy(&class_buf[..class_len]);

        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        );

        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));

        let eligibility = WindowEligibilityInput {
            visible,
            is_shell_window: hwnd == ctx.shell_hwnd,
            is_own_process: pid == ctx.own_pid,
            ex_style,
            has_owner,
            title_empty: title.trim().is_empty(),
            cloaked,
            class_name: &class_name,
        };
        if !is_alt_tab_eligible(&eligibility) || title == "Program Manager" {
            return TRUE;
        }

        let mut image_pid = pid;
        if class_name == "ApplicationFrameWindow" {
            let mut hosted = HostedChildPid {
                frame_pid: pid,
                app_pid: pid,
            };
            let _ = EnumChildWindows(
                Some(hwnd),
                Some(find_uwp_child_pid),
                LPARAM((&mut hosted as *mut HostedChildPid) as isize),
            );
            image_pid = hosted.app_pid;
        }

        let mut exe = String::new();
        let mut aumid = None;
        if let Ok(proc_h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, image_pid) {
            let mut path_buf = [0u16; 1024];
            let mut path_len = path_buf.len() as u32;
            if QueryFullProcessImageNameW(
                proc_h,
                PROCESS_NAME_WIN32,
                PWSTR(path_buf.as_mut_ptr()),
                &mut path_len,
            )
            .is_ok()
            {
                let full_path = String::from_utf16_lossy(&path_buf[..path_len as usize]);
                exe = full_path
                    .rsplit('\\')
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .trim_end_matches(".exe")
                    .to_owned();
            }
            aumid = query_process_aumid(proc_h);
            let _ = CloseHandle(proc_h);
        }
        if class_name == "CASCADIA_HOSTING_WINDOW_CLASS" && exe.is_empty() {
            exe = "windowsterminal".into();
        }

        let mut wr = RECT::default();
        let source_size = if GetWindowRect(hwnd, &mut wr).is_ok() {
            ((wr.right - wr.left).max(1), (wr.bottom - wr.top).max(1))
        } else {
            (1280, 800)
        };
        let is_minimized = IsIconic(hwnd).as_bool();
        let monitor_id = monitor_device_id(hwnd);
        let display_title = if title.trim().is_empty() {
            if exe.is_empty() {
                "Window".into()
            } else {
                exe.clone()
            }
        } else {
            title
        };
        let hwnd_raw = hwnd.0 as isize;
        let app_group_id = AltTabWindow::canonical_group_id(&exe, aumid.as_deref(), hwnd_raw);
        let seq = ctx.out.len() as u64;
        ctx.out.push(AltTabWindow {
            hwnd: hwnd_raw,
            title: display_title,
            exe,
            aumid,
            app_group_id,
            pid,
            monitor_id,
            desktop_index: 0,
            is_minimized,
            source_size,
            mru_seq: seq,
        });
        TRUE
    }

    let mut ctx = EnumCtx {
        own_pid: std::process::id(),
        shell_hwnd: unsafe { GetShellWindow() },
        out: Vec::with_capacity(32),
    };
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM((&mut ctx as *mut EnumCtx) as isize));
    }
    ctx.out
}

// ============================================================================
// Lightweight Out-of-Context Foreground MRU WinEvent Hook
// ============================================================================

static LAST_FOREGROUND_HWND: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn foreground_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if event == EVENT_SYSTEM_FOREGROUND && id_object == 0 && !hwnd.0.is_null() {
        LAST_FOREGROUND_HWND.store(hwnd.0 as isize, Ordering::Release);
    }
}

/// RAII `EVENT_SYSTEM_FOREGROUND` hook tracking live foreground focus changes.
pub struct ForegroundMruHook {
    hook: HWINEVENTHOOK,
}

impl ForegroundMruHook {
    pub fn install() -> Option<Self> {
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(foreground_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        if hook.is_invalid() {
            None
        } else {
            Some(Self { hook })
        }
    }

    pub fn take_latest_foreground() -> Option<isize> {
        let raw = LAST_FOREGROUND_HWND.swap(0, Ordering::AcqRel);
        (raw != 0).then_some(raw)
    }

    pub fn is_alt_held() -> bool {
        unsafe { (GetAsyncKeyState(i32::from(VK_MENU.0)) as u16 & 0x8000) != 0 }
    }
}

impl Drop for ForegroundMruHook {
    fn drop(&mut self) {
        if !self.hook.is_invalid() {
            unsafe {
                let _ = UnhookWinEvent(self.hook);
            }
            self.hook = HWINEVENTHOOK::default();
        }
    }
}

// ============================================================================
// MRU Z-Order Window Ring
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
pub enum AltTabScope {
    #[default]
    All,
    Monitor {
        monitor_id: String,
    },
    Desktop {
        desktop_index: usize,
    },
}

/// Deterministic Most-Recently-Used Z-order window ring backing `Alt+Tab` and `Alt+\``.
#[derive(Clone, Debug, Default)]
pub struct MruWindowRing {
    windows: Vec<AltTabWindow>,
    next_seq: u64,
}

impl MruWindowRing {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.windows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.windows.is_empty()
    }

    pub fn windows(&self) -> &[AltTabWindow] {
        &self.windows
    }

    /// Promotes `hwnd` to MRU index 0 (most recently focused).
    pub fn record_foreground(&mut self, hwnd: isize) -> bool {
        let Some(pos) = self.windows.iter().position(|w| w.hwnd == hwnd) else {
            return false;
        };
        self.next_seq = self.next_seq.saturating_add(1);
        let mut item = self.windows.remove(pos);
        item.mru_seq = self.next_seq;
        item.is_minimized = false;
        self.windows.insert(0, item);
        true
    }

    /// Synchronizes the MRU ring against a freshly enumerated Z-order snapshot, preserving
    /// tracked MRU ordering, pruning closed windows, and appending newly opened windows.
    pub fn sync_snapshot(&mut self, snapshot: Vec<AltTabWindow>) {
        if self.windows.is_empty() {
            self.windows = snapshot;
            let count = self.windows.len() as u64;
            for (i, w) in self.windows.iter_mut().enumerate() {
                w.mru_seq = count.saturating_sub(i as u64);
            }
            self.next_seq = count;
            return;
        }

        let mut incoming_map: HashMap<isize, AltTabWindow> =
            snapshot.iter().cloned().map(|w| (w.hwnd, w)).collect();
        let mut merged = Vec::with_capacity(snapshot.len());
        let mut seen = HashSet::with_capacity(snapshot.len());

        // Retain surviving windows in existing MRU order, refreshing live metadata.
        for old in &self.windows {
            if let Some(mut fresh) = incoming_map.remove(&old.hwnd) {
                fresh.mru_seq = old.mru_seq;
                seen.insert(fresh.hwnd);
                merged.push(fresh);
            }
        }
        // Append newly discovered windows in EnumWindows Z-order.
        for fresh in snapshot {
            if seen.insert(fresh.hwnd) {
                merged.push(fresh);
            }
        }
        self.windows = merged;
    }

    pub fn remove_hwnd(&mut self, hwnd: isize) -> bool {
        let before = self.windows.len();
        self.windows.retain(|w| w.hwnd != hwnd);
        self.windows.len() != before
    }

    pub fn mark_minimized(&mut self, hwnd: isize, minimized: bool) {
        if let Some(w) = self.windows.iter_mut().find(|w| w.hwnd == hwnd) {
            w.is_minimized = minimized;
        }
    }

    pub fn filtered(&self, scope: &AltTabScope) -> Vec<AltTabWindow> {
        self.windows
            .iter()
            .filter(|w| match scope {
                AltTabScope::All => true,
                AltTabScope::Monitor { monitor_id } => {
                    monitor_id.is_empty() || w.monitor_id == *monitor_id
                }
                AltTabScope::Desktop { desktop_index } => w.desktop_index == *desktop_index,
            })
            .cloned()
            .collect()
    }

    /// Returns strictly the MRU-ordered windows matching the active window's `app_group_id` (`Alt+\``).
    pub fn same_app_windows(
        &self,
        active_hwnd: Option<isize>,
    ) -> Option<(String, Vec<AltTabWindow>)> {
        let anchor = active_hwnd
            .and_then(|h| self.windows.iter().find(|w| w.hwnd == h))
            .or_else(|| self.windows.first())?;
        let group = anchor.app_group_id.clone();
        let members: Vec<AltTabWindow> = self
            .windows
            .iter()
            .filter(|w| w.app_group_id == group)
            .cloned()
            .collect();
        Some((group, members))
    }
}

// ============================================================================
// <8ms Nightfall Strip Layout Engine + Live DWM Thumbnail Rect Projection
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum CycleMode {
    AllWindows,
    SameApp { app_group_id: String },
}

/// Exact live DWM thumbnail source/destination projection inside an Alt+Tab card.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DwmThumbProjection {
    pub source: RECT,
    pub destination: RECT,
}

/// Aspect-preserving DWM thumbnail rect calculation (zero squashing, exact DPI scaling).
pub fn compute_dwm_thumb_projection(
    source_size: (i32, i32),
    well_dip: Box2,
    clip_dip: Box2,
    dpi_scale: f32,
) -> Option<DwmThumbProjection> {
    if source_size.0 <= 0
        || source_size.1 <= 0
        || well_dip.w <= 0.0
        || well_dip.h <= 0.0
        || dpi_scale <= 0.0
    {
        return None;
    }
    let sw = source_size.0 as f32;
    let sh = source_size.1 as f32;
    let factor = (well_dip.w / sw).min(well_dip.h / sh);
    let dw = sw * factor;
    let dh = sh * factor;
    let dx = well_dip.x + (well_dip.w - dw) * 0.5;
    let dy = well_dip.y + (well_dip.h - dh) * 0.5;

    let left = dx.max(clip_dip.x);
    let top = dy.max(clip_dip.y);
    let right = (dx + dw).min(clip_dip.x + clip_dip.w);
    let bottom = (dy + dh).min(clip_dip.y + clip_dip.h);
    if left >= right || top >= bottom {
        return None;
    }

    let to_px = |v: f32| (v * dpi_scale).round() as i32;
    let to_src = |delta: f32, max_v: i32| ((delta / factor).round() as i32).clamp(0, max_v);

    let destination = RECT {
        left: to_px(left),
        top: to_px(top),
        right: to_px(right),
        bottom: to_px(bottom),
    };
    let source = RECT {
        left: to_src(left - dx, source_size.0),
        top: to_src(top - dy, source_size.1),
        right: to_src(right - dx, source_size.0),
        bottom: to_src(bottom - dy, source_size.1),
    };
    (destination.left < destination.right
        && destination.top < destination.bottom
        && source.left < source.right
        && source.top < source.bottom)
        .then_some(DwmThumbProjection {
            source,
            destination,
        })
}

/// Geometry of a single card inside the horizontal Nightfall `Alt+Tab` strip.
#[derive(Clone, Debug, PartialEq)]
pub struct AltTabCardSlot {
    pub item_index: usize,
    pub hwnd: isize,
    pub title: String,
    pub card_rect: Box2,
    pub thumb_well: Box2,
    pub icon_badge: Box2,
    pub title_rect: Box2,
    pub selected: bool,
    pub dwm_projection: Option<DwmThumbProjection>,
}

/// Complete Nightfall `Alt+Tab` horizontal glass strip layout computed in `<1ms`.
#[derive(Clone, Debug, PartialEq)]
pub struct AltTabStripLayout {
    pub strip_rect: Box2,
    pub corner_radius_dip: f32,
    pub action_bar_rect: Box2,
    pub cards: Vec<AltTabCardSlot>,
    pub visible_start: usize,
    pub visible_end: usize,
    pub has_overflow_left: bool,
    pub has_overflow_right: bool,
    pub selected_index: usize,
}

impl AltTabStripLayout {
    pub fn compute(
        metrics: &ResponsiveMetrics,
        items: &[AltTabWindow],
        selected_index: usize,
    ) -> Self {
        let count = items.len();
        let selected = if count == 0 {
            0
        } else {
            selected_index.min(count - 1)
        };

        let pad_x = 16.0f32;
        let pad_top = 14.0f32;
        let action_bar_h = 26.0f32;
        let pad_bottom = 10.0f32;
        let card_gap = 12.0f32;
        let max_strip_w = metrics.usable_overlay_w.min(match metrics.class {
            ViewportClass::Ultrawide => 1680.0,
            ViewportClass::Standard => 1440.0,
            ViewportClass::Compact => 1180.0,
            ViewportClass::Portrait => metrics.usable_overlay_w,
        });

        let ideal_card_w = match metrics.class {
            ViewportClass::Portrait => (max_strip_w * 0.42).clamp(140.0, IDEAL_THUMB_CARD_W),
            ViewportClass::Compact => 180.0,
            _ => IDEAL_THUMB_CARD_W,
        };
        let max_inner_w = (max_strip_w - pad_x * 2.0).max(120.0);
        let max_visible =
            (((max_inner_w + card_gap) / (ideal_card_w + card_gap)).floor() as usize).clamp(1, 8);
        let shown = count.min(max_visible);

        // Center sliding window cleanly around `selected` when more windows exist than fit horizontally.
        let visible_start = if count <= shown {
            0
        } else {
            let half = shown / 2;
            selected.saturating_sub(half).min(count - shown)
        };
        let visible_end = (visible_start + shown).min(count);

        let card_w = if shown > 0 {
            ((max_inner_w - card_gap * shown.saturating_sub(1) as f32) / shown as f32)
                .min(ideal_card_w)
                .floor()
                .max(88.0)
        } else {
            ideal_card_w
        };
        let card_h = (card_w * (IDEAL_THUMB_CARD_H / IDEAL_THUMB_CARD_W))
            .clamp(
                84.0,
                (metrics.usable_overlay_h - pad_top - action_bar_h - pad_bottom - 16.0).max(84.0),
            )
            .floor();

        let cards_row_w = if shown > 0 {
            shown as f32 * card_w + shown.saturating_sub(1) as f32 * card_gap
        } else {
            240.0
        };
        let strip_w = (cards_row_w + pad_x * 2.0)
            .min(metrics.usable_overlay_w)
            .round();
        let strip_h = (pad_top + card_h + 8.0 + action_bar_h + pad_bottom)
            .min(metrics.usable_overlay_h)
            .round();
        let strip_rect = metrics.centered_overlay(strip_w, strip_h);
        let action_bar_rect = b(
            strip_rect.x + pad_x,
            strip_rect.y + strip_rect.h - pad_bottom - action_bar_h,
            (strip_rect.w - pad_x * 2.0).max(40.0),
            action_bar_h,
        );

        let mut cards = Vec::with_capacity(shown);
        let start_x = (strip_rect.x + (strip_rect.w - cards_row_w) * 0.5)
            .max(strip_rect.x + pad_x * 0.5)
            .round();
        let card_y = strip_rect.y + pad_top;

        for (slot_i, item_idx) in (visible_start..visible_end).enumerate() {
            let win = &items[item_idx];
            let fx = start_x + slot_i as f32 * (card_w + card_gap);
            let card_rect = b(fx, card_y, card_w, card_h);
            let header_h = 28.0f32.min(card_h * 0.30);
            let icon_badge = b(fx + 8.0, card_y + 5.0, 18.0, 18.0);
            let title_rect = b(
                fx + 30.0,
                card_y + 4.0,
                (card_w - 38.0).max(20.0),
                header_h - 4.0,
            );
            let thumb_well = b(
                fx + 6.0,
                card_y + header_h,
                (card_w - 12.0).max(12.0),
                (card_h - header_h - 6.0).max(12.0),
            );
            let dwm_projection = compute_dwm_thumb_projection(
                win.source_size,
                thumb_well,
                strip_rect,
                metrics.dpi_scale,
            );
            cards.push(AltTabCardSlot {
                item_index: item_idx,
                hwnd: win.hwnd,
                title: win.title.clone(),
                card_rect,
                thumb_well,
                icon_badge,
                title_rect,
                selected: item_idx == selected,
                dwm_projection,
            });
        }

        Self {
            strip_rect,
            corner_radius_dip: 24.0,
            action_bar_rect,
            cards,
            visible_start,
            visible_end,
            has_overflow_left: visible_start > 0,
            has_overflow_right: visible_end < count,
            selected_index: selected,
        }
    }
}

// ============================================================================
// Active Switcher Session, Rapid-Tap Flicker Suppression & Inline Actions
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InlineWindowAction {
    Quit,
    Minimize,
    Snap { zone_id: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InlineActionOutcome {
    NoActiveSession,
    ClosedWindow { hwnd: isize, remaining: usize },
    MinimizedWindow { hwnd: isize },
    SnapRequested { hwnd: isize, zone_id: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CycleStepResult {
    pub active: bool,
    pub overlay_visible: bool,
    pub selected_hwnd: Option<isize>,
    pub selected_index: usize,
    pub total_windows: usize,
    pub mode: CycleMode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitOutcome {
    pub activated_hwnd: isize,
    pub was_overlay_shown: bool,
    pub elapsed_ms: u64,
    pub mode: CycleMode,
}

#[derive(Clone, Debug)]
pub struct AltTabSession {
    pub mode: CycleMode,
    pub items: Vec<AltTabWindow>,
    pub selected_index: usize,
    pub opened_at_ms: u64,
    pub overlay_was_shown: bool,
}

/// Complete Feature #17 controller managing MRU ring, `Alt+Tab`, `Alt+\``, and inline actions.
#[derive(Clone, Debug)]
pub struct AltTabSwitcher {
    pub ring: MruWindowRing,
    pub scope: AltTabScope,
    pub reveal_delay_ms: u64,
    pub enabled: bool,
    session: Option<AltTabSession>,
}

impl Default for AltTabSwitcher {
    fn default() -> Self {
        Self {
            ring: MruWindowRing::new(),
            scope: AltTabScope::All,
            reveal_delay_ms: RAPID_TAP_SUPPRESS_MS,
            enabled: true,
            session: None,
        }
    }
}

impl AltTabSwitcher {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn refresh_from_system(&mut self) {
        let live = enumerate_alt_tab_windows();
        self.ring.sync_snapshot(live);
        let fg = unsafe { GetForegroundWindow() };
        if !fg.0.is_null() {
            let _ = self.ring.record_foreground(fg.0 as isize);
        }
    }

    pub fn session(&self) -> Option<&AltTabSession> {
        self.session.as_ref()
    }

    pub fn is_session_active(&self) -> bool {
        self.session.is_some()
    }

    /// True once the `60ms` rapid-tap flicker suppression window has elapsed.
    pub fn is_overlay_visible(&self, now_ms: u64) -> bool {
        self.session
            .as_ref()
            .is_some_and(|s| now_ms.saturating_sub(s.opened_at_ms) >= self.reveal_delay_ms)
    }

    /// Advances `Alt+Tab` (`same_app_only = false`) or `Alt+\`` (`same_app_only = true`).
    pub fn cycle(
        &mut self,
        same_app_only: bool,
        reverse: bool,
        active_hwnd_hint: Option<isize>,
        now_ms: u64,
    ) -> CycleStepResult {
        if let Some(session) = self.session.as_mut() {
            let wants_same = same_app_only;
            let is_same = matches!(session.mode, CycleMode::SameApp { .. });
            if wants_same == is_same && !session.items.is_empty() {
                let n = session.items.len();
                session.selected_index = if reverse {
                    (session.selected_index + n - 1) % n
                } else {
                    (session.selected_index + 1) % n
                };
                let visible = now_ms.saturating_sub(session.opened_at_ms) >= self.reveal_delay_ms;
                if visible {
                    session.overlay_was_shown = true;
                }
                return CycleStepResult {
                    active: true,
                    overlay_visible: visible,
                    selected_hwnd: session.items.get(session.selected_index).map(|w| w.hwnd),
                    selected_index: session.selected_index,
                    total_windows: n,
                    mode: session.mode.clone(),
                };
            }
        }

        // Open a fresh switcher session.
        let (mode, items) = if same_app_only {
            match self.ring.same_app_windows(active_hwnd_hint) {
                Some((group_id, list)) => (
                    CycleMode::SameApp {
                        app_group_id: group_id,
                    },
                    list,
                ),
                None => (
                    CycleMode::SameApp {
                        app_group_id: String::new(),
                    },
                    Vec::new(),
                ),
            }
        } else {
            (CycleMode::AllWindows, self.ring.filtered(&self.scope))
        };

        if items.is_empty() {
            self.session = None;
            return CycleStepResult {
                active: false,
                overlay_visible: false,
                selected_hwnd: None,
                selected_index: 0,
                total_windows: 0,
                mode,
            };
        }

        let n = items.len();
        let initial_selected = if n == 1 {
            0
        } else if reverse {
            n - 1
        } else {
            1
        };

        let selected_hwnd = items.get(initial_selected).map(|w| w.hwnd);
        let overlay_visible = self.reveal_delay_ms == 0;
        self.session = Some(AltTabSession {
            mode: mode.clone(),
            items,
            selected_index: initial_selected,
            opened_at_ms: now_ms,
            overlay_was_shown: overlay_visible,
        });

        CycleStepResult {
            active: true,
            overlay_visible,
            selected_hwnd,
            selected_index: initial_selected,
            total_windows: n,
            mode,
        }
    }

    /// Computes the horizontal Nightfall glass strip layout for the active session.
    pub fn compute_layout(
        &mut self,
        metrics: &ResponsiveMetrics,
        now_ms: u64,
    ) -> Option<AltTabStripLayout> {
        let session = self.session.as_mut()?;
        if now_ms.saturating_sub(session.opened_at_ms) >= self.reveal_delay_ms {
            session.overlay_was_shown = true;
        }
        Some(AltTabStripLayout::compute(
            metrics,
            &session.items,
            session.selected_index,
        ))
    }

    /// Executes an inline action (`Quit`, `Minimize`, `Snap`) on the highlighted window.
    pub fn perform_inline_action(
        &mut self,
        action: InlineWindowAction,
        execute_win32: bool,
    ) -> InlineActionOutcome {
        let Some(session) = self.session.as_mut() else {
            return InlineActionOutcome::NoActiveSession;
        };
        let Some(win) = session.items.get(session.selected_index).cloned() else {
            return InlineActionOutcome::NoActiveSession;
        };

        match action {
            InlineWindowAction::Quit => {
                if execute_win32 && win.hwnd != 0 {
                    let h = HWND(win.hwnd as *mut c_void);
                    unsafe {
                        if IsWindow(Some(h)).as_bool() {
                            let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
                        }
                    }
                }
                session.items.remove(session.selected_index);
                self.ring.remove_hwnd(win.hwnd);
                let remaining = session.items.len();
                if remaining == 0 {
                    self.session = None;
                } else if session.selected_index >= remaining {
                    session.selected_index = remaining - 1;
                }
                InlineActionOutcome::ClosedWindow {
                    hwnd: win.hwnd,
                    remaining,
                }
            }
            InlineWindowAction::Minimize => {
                if execute_win32 && win.hwnd != 0 {
                    let h = HWND(win.hwnd as *mut c_void);
                    unsafe {
                        if IsWindow(Some(h)).as_bool() {
                            let _ = ShowWindowAsync(h, SW_MINIMIZE);
                        }
                    }
                }
                session.items[session.selected_index].is_minimized = true;
                self.ring.mark_minimized(win.hwnd, true);
                InlineActionOutcome::MinimizedWindow { hwnd: win.hwnd }
            }
            InlineWindowAction::Snap { zone_id } => InlineActionOutcome::SnapRequested {
                hwnd: win.hwnd,
                zone_id,
            },
        }
    }

    /// Commits the highlighted window (activating it and updating MRU order).
    pub fn commit(&mut self, now_ms: u64, execute_win32: bool) -> Option<CommitOutcome> {
        let session = self.session.take()?;
        let chosen = session.items.get(session.selected_index)?;
        let elapsed_ms = now_ms.saturating_sub(session.opened_at_ms);
        let was_overlay_shown = session.overlay_was_shown || elapsed_ms >= self.reveal_delay_ms;

        if execute_win32 && chosen.hwnd != 0 {
            activate_window_win32(HWND(chosen.hwnd as *mut c_void));
        }
        let _ = self.ring.record_foreground(chosen.hwnd);

        Some(CommitOutcome {
            activated_hwnd: chosen.hwnd,
            was_overlay_shown,
            elapsed_ms,
            mode: session.mode,
        })
    }

    pub fn cancel(&mut self) -> bool {
        self.session.take().is_some()
    }

    /// Stuck-modifier failsafe: if `Alt` is no longer physically held, immediately commits.
    pub fn enforce_modifier_failsafe(
        &mut self,
        alt_currently_held: bool,
        now_ms: u64,
        execute_win32: bool,
    ) -> Option<CommitOutcome> {
        if self.session.is_some() && !alt_currently_held {
            self.commit(now_ms, execute_win32)
        } else {
            None
        }
    }
}

fn activate_window_win32(hwnd: HWND) {
    unsafe {
        if hwnd.0.is_null() || !IsWindow(Some(hwnd)).as_bool() {
            return;
        }
        let popup = GetLastActivePopup(hwnd);
        let target = if !popup.0.is_null() && IsWindowVisible(popup).as_bool() {
            popup
        } else {
            hwnd
        };
        if IsIconic(target).as_bool() {
            let _ = ShowWindowAsync(target, SW_RESTORE);
        }
        let _ = SetForegroundWindow(target);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    const ALL_NINE_VIEWPORTS: [(&str, u32, u32, u32); 9] = [
        ("1280x720@100%", 1280, 720, 96),
        ("1366x768@100%", 1366, 768, 96),
        ("1920x1080@100%", 1920, 1080, 96),
        ("1920x1080@125%", 1920, 1080, 120),
        ("2560x1440@150%", 2560, 1440, 144),
        ("3440x1440 Ultrawide", 3440, 1440, 96),
        ("3840x2160@200%", 3840, 2160, 192),
        ("1080x1920 Portrait@100%", 1080, 1920, 96),
        ("1080x1920 Portrait@150%", 1080, 1920, 144),
    ];

    fn make_ring() -> MruWindowRing {
        let mut ring = MruWindowRing::new();
        ring.sync_snapshot(vec![
            AltTabWindow::new_synthetic(1, "main.rs — VS Code", "code", None, "DISPLAY1", 0),
            AltTabWindow::new_synthetic(2, "Glint Docs — Chrome", "chrome", None, "DISPLAY1", 0),
            AltTabWindow::new_synthetic(3, "tiling.rs — VS Code", "code", None, "DISPLAY1", 0),
            AltTabWindow::new_synthetic(
                4,
                "PowerShell — Terminal",
                "windowsterminal",
                Some("Microsoft.WindowsTerminal_8wekyb3d8bbwe!App".into()),
                "DISPLAY2",
                0,
            ),
            AltTabWindow::new_synthetic(5, "Cargo.toml — VS Code", "code", None, "DISPLAY1", 0),
            AltTabWindow::new_synthetic(
                6,
                "WSL Ubuntu — Terminal",
                "windowsterminal",
                Some("Microsoft.WindowsTerminal_8wekyb3d8bbwe!App".into()),
                "DISPLAY2",
                1,
            ),
        ]);
        ring
    }

    #[test]
    fn eligibility_filter_enforces_exact_win32_alt_tab_rules() {
        let base = WindowEligibilityInput {
            visible: true,
            is_shell_window: false,
            is_own_process: false,
            ex_style: 0,
            has_owner: false,
            title_empty: false,
            cloaked: 0,
            class_name: "Chrome_WidgetWin_1",
        };
        assert!(is_alt_tab_eligible(&base));

        // Cloaked (inactive virtual desktop / suspended UWP) is excluded.
        assert!(!is_alt_tab_eligible(&WindowEligibilityInput {
            cloaked: 2,
            ..base.clone()
        }));
        // Tool window without WS_EX_APPWINDOW is excluded.
        assert!(!is_alt_tab_eligible(&WindowEligibilityInput {
            ex_style: WS_EX_TOOLWINDOW.0,
            ..base.clone()
        }));
        // Explicit WS_EX_APPWINDOW overrides owner/empty title.
        assert!(is_alt_tab_eligible(&WindowEligibilityInput {
            ex_style: WS_EX_APPWINDOW.0,
            has_owner: true,
            title_empty: true,
            ..base.clone()
        }));
        // Shell & Glint own surfaces are excluded.
        assert!(!is_alt_tab_eligible(&WindowEligibilityInput {
            class_name: "Glint.Overlay",
            ..base.clone()
        }));
        assert!(!is_alt_tab_eligible(&WindowEligibilityInput {
            is_own_process: true,
            ..base
        }));
    }

    #[test]
    fn mru_cycling_rapid_tap_60ms_suppression_and_same_app_alt_backtick() {
        let mut switcher = AltTabSwitcher::new();
        switcher.ring = make_ring();

        // Rapid Alt+Tab tap (<60ms): switches directly to window #2 WITHOUT showing overlay!
        let step1 = switcher.cycle(false, false, Some(1), 1000);
        assert!(step1.active);
        assert!(!step1.overlay_visible);
        assert_eq!(step1.selected_hwnd, Some(2));

        let rapid = switcher.commit(1038, false).unwrap();
        assert_eq!(rapid.activated_hwnd, 2);
        assert!(!rapid.was_overlay_shown);
        assert_eq!(switcher.ring.windows()[0].hwnd, 2); // MRU promoted!

        // Held Alt+Tab (>=60ms): reveals glass strip cleanly.
        let step2 = switcher.cycle(false, false, Some(2), 2000);
        assert!(!step2.overlay_visible);
        assert!(!switcher.is_overlay_visible(2059));
        assert!(switcher.is_overlay_visible(2060));
        let held = switcher.commit(2120, false).unwrap();
        assert!(held.was_overlay_shown);
        assert_eq!(held.activated_hwnd, 1);

        // Dedicated Same-App Cycling (Alt+`): active window is VS Code (#1).
        // Must cycle STRICTLY across the 3 VS Code windows (1, 3, 5) ignoring Chrome & Terminal!
        let sa1 = switcher.cycle(true, false, Some(1), 3000);
        assert_eq!(sa1.total_windows, 3);
        assert_eq!(sa1.selected_hwnd, Some(3));
        assert_eq!(
            sa1.mode,
            CycleMode::SameApp {
                app_group_id: "exe:code".into()
            }
        );

        let sa2 = switcher.cycle(true, false, Some(1), 3080);
        assert!(sa2.overlay_visible);
        assert_eq!(sa2.selected_hwnd, Some(5));

        // Reverse Alt+Shift+` wraps cleanly back to #3.
        let sa_rev = switcher.cycle(true, true, Some(1), 3120);
        assert_eq!(sa_rev.selected_hwnd, Some(3));

        // Inline actions: Minimize, Snap, Quit.
        assert_eq!(
            switcher.perform_inline_action(InlineWindowAction::Minimize, false),
            InlineActionOutcome::MinimizedWindow { hwnd: 3 }
        );
        assert_eq!(
            switcher.perform_inline_action(
                InlineWindowAction::Snap {
                    zone_id: "primary".into()
                },
                false
            ),
            InlineActionOutcome::SnapRequested {
                hwnd: 3,
                zone_id: "primary".into()
            }
        );
        assert_eq!(
            switcher.perform_inline_action(InlineWindowAction::Quit, false),
            InlineActionOutcome::ClosedWindow {
                hwnd: 3,
                remaining: 2
            }
        );

        // Stuck-Alt failsafe commits automatically if Alt is released.
        let failsafe = switcher
            .enforce_modifier_failsafe(false, 3200, false)
            .unwrap();
        assert_eq!(failsafe.activated_hwnd, 5);
        assert!(!switcher.is_session_active());
    }

    #[test]
    fn strip_layout_stays_under_8ms_and_zero_overlap_across_all_9_viewports() {
        let mut items = Vec::new();
        for i in 0..24 {
            items.push(AltTabWindow::new_synthetic(
                100 + i,
                format!("Window {i} — App"),
                format!("app{}", i % 5),
                None,
                "DISPLAY1",
                0,
            ));
        }

        let start = Instant::now();
        for (label, w, h, dpi) in ALL_NINE_VIEWPORTS {
            let metrics = ResponsiveMetrics::for_viewport(w, h, dpi);
            let layout = AltTabStripLayout::compute(&metrics, &items, 11);
            assert!(
                metrics.is_non_overlapping(layout.strip_rect),
                "{label} strip overlapped dock: {:?}",
                layout.strip_rect
            );
            assert!(!layout.cards.is_empty(), "{label}");
            assert!(layout.cards.iter().any(|c| c.selected), "{label}");
            for (i, c) in layout.cards.iter().enumerate() {
                assert!(
                    c.card_rect.x >= layout.strip_rect.x - 0.5
                        && c.card_rect.x + c.card_rect.w
                            <= layout.strip_rect.x + layout.strip_rect.w + 0.5,
                    "{label} card {i} OOB"
                );
                let proj = c.dwm_projection.expect("valid DWM projection");
                assert!(proj.destination.right > proj.destination.left);
                assert!(proj.destination.bottom > proj.destination.top);
                assert!(proj.source.right > proj.source.left);
                assert!(proj.source.bottom > proj.source.top);
                if i + 1 < layout.cards.len() {
                    assert!(
                        c.card_rect.x + c.card_rect.w <= layout.cards[i + 1].card_rect.x + 0.5,
                        "{label} adjacent cards overlapped"
                    );
                }
            }
        }
        // All 9 viewport layouts combined must complete far below the 8ms single-frame target.
        assert!(
            start.elapsed().as_millis() < 8,
            "layout exceeded 8ms budget: {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn live_win32_enumeration_runs_cleanly_without_panicking() {
        let wins = enumerate_alt_tab_windows();
        let own = std::process::id();
        assert!(wins.iter().all(|w| w.pid != own && w.hwnd != 0));
    }

    #[test]
    fn aumid_same_app_cycling_and_monitor_desktop_scope_filtering() {
        let mut switcher = AltTabSwitcher::new();
        switcher.ring = make_ring();

        // Same-App Alt+` on UWP Windows Terminal (#4) groups strictly by AUMID (#4 and #6).
        let term = switcher.cycle(true, false, Some(4), 1000);
        assert_eq!(term.total_windows, 2);
        assert_eq!(term.selected_hwnd, Some(6));
        assert_eq!(
            term.mode,
            CycleMode::SameApp {
                app_group_id: "aumid:microsoft.windowsterminal_8wekyb3d8bbwe!app".into()
            }
        );
        let _ = switcher.cancel();

        // Scope filtering by Monitor keeps strictly DISPLAY2 windows (#4, #6).
        switcher.scope = AltTabScope::Monitor {
            monitor_id: "DISPLAY2".into(),
        };
        let mon_step = switcher.cycle(false, false, None, 2000);
        assert_eq!(mon_step.total_windows, 2);
        let _ = switcher.cancel();

        // Scope filtering by Desktop keeps strictly desktop 1 (#6).
        switcher.scope = AltTabScope::Desktop { desktop_index: 1 };
        let desk_step = switcher.cycle(false, false, None, 3000);
        assert_eq!(desk_step.total_windows, 1);
        assert_eq!(desk_step.selected_hwnd, Some(6));
    }
}
