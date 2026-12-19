//! One native UI thread per tool. Input and painting are dispatched locally,
//! so neither a drag nor an open preview blocks the main dock's message pump.
use super::{
    studio::FreezeFrame, ColorSample, Completed, Control, Ordering, RgbaImage, Tool, Work,
};
use crate::suite::{
    capture::color_ruler::measure_edges_sobel,
    overlays::privacy_shield::{query_window_capture_excluded, set_window_capture_excluded},
    window_mgr::{
        tiling::PixelRect,
        window_pin::{LiveDwmRegionPip, RegionPipSession, MIN_CROP_SIDE_PX},
    },
};
use std::sync::OnceLock;
use windows::{
    core::{w, HSTRING},
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Input::KeyboardAndMouse::{GetAsyncKeyState, ReleaseCapture, SetCapture},
            WindowsAndMessaging::*,
        },
    },
};

pub(super) fn escape_down() -> bool {
    unsafe { GetAsyncKeyState(27) < 0 }
}

fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}
fn width(r: RECT) -> i32 {
    r.right - r.left
}
fn height(r: RECT) -> i32 {
    r.bottom - r.top
}
fn desktop() -> RECT {
    unsafe {
        rect(
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}
fn centered(w: i32, h: i32) -> RECT {
    unsafe {
        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTOPRIMARY);
        let area = if GetMonitorInfoW(monitor, &mut info).as_bool() {
            info.rcWork
        } else {
            desktop()
        };
        let w = w.min(width(area));
        let h = h.min(height(area));
        rect(
            area.left + (width(area) - w) / 2,
            area.top + (height(area) - h) / 2,
            w,
            h,
        )
    }
}

const CLOSE: u32 = WM_APP + 1;
unsafe extern "system" fn procedure(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_CLOSE => {
            let _ = PostMessageW(Some(h), CLOSE, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
        _ => DefWindowProcW(h, msg, w, l),
    }
}

struct Window {
    hwnd: HWND,
    excluded: bool,
    sensitive: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WindowKind {
    Preview,
    ExplorerPreview,
    Selection,
    Curtain,
    Recorder,
}
impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

impl Window {
    fn new(title: &str, area: RECT, kind: WindowKind, control: &Control) -> Result<Self, String> {
        let popup = matches!(
            kind,
            WindowKind::Selection | WindowKind::Curtain | WindowKind::Recorder
        );
        let passive = matches!(kind, WindowKind::ExplorerPreview | WindowKind::Recorder);
        let sensitive = kind != WindowKind::Curtain;
        static CLASS: OnceLock<Result<(), String>> = OnceLock::new();
        unsafe {
            let instance = GetModuleHandleW(None).map_err(|e| e.to_string())?.into();
            let name = w!("GlintOrbitMediaWindow");
            CLASS
                .get_or_init(|| {
                    let wc = WNDCLASSW {
                        hInstance: instance,
                        lpszClassName: name,
                        lpfnWndProc: Some(procedure),
                        hCursor: LoadCursorW(None, IDC_ARROW).map_err(|e| e.to_string())?,
                        style: CS_HREDRAW | CS_VREDRAW,
                        ..Default::default()
                    };
                    if RegisterClassW(&wc) == 0 {
                        Err(windows::core::Error::from_thread().to_string())
                    } else {
                        Ok(())
                    }
                })
                .clone()?;
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                name,
                &HSTRING::from(title),
                if popup { WS_POPUP } else { WS_OVERLAPPEDWINDOW },
                area.left,
                area.top,
                width(area),
                height(area),
                None,
                None,
                Some(instance),
                None,
            )
            .map_err(|e| e.to_string())?;
            let mut window = Self {
                hwnd,
                excluded: false,
                sensitive,
            };
            window.apply_shield(control)?;
            if SetTimer(Some(hwnd), 1, 200, None) == 0 {
                return Err("Could not start window timer".into());
            }
            if passive {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
            }
            window.redraw();
            Ok(window)
        }
    }
    fn apply_shield(&mut self, control: &Control) -> Result<(), String> {
        let requested = self.sensitive && control.shield.load(Ordering::Acquire);
        if self.excluded != requested {
            set_window_capture_excluded(self.hwnd, requested)?;
            if query_window_capture_excluded(self.hwnd)? != requested {
                return Err("Windows could not verify capture exclusion".into());
            }
            self.excluded = requested;
        }
        Ok(())
    }
    fn redraw(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }
    fn area(&self) -> RECT {
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut r);
        }
        r
    }
    fn paint(&self, draw: impl FnOnce(HDC, RECT)) {
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(self.hwnd, &mut ps);
            if !dc.is_invalid() {
                let _ = SetBkMode(dc, TRANSPARENT);
                let _ = SetTextColor(dc, COLORREF(0xfff7ee));
                let font = CreateFontW(
                    -19,
                    0,
                    0,
                    0,
                    500,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET,
                    OUT_DEFAULT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    CLEARTYPE_QUALITY,
                    0,
                    w!("Segoe UI"),
                );
                let old = SelectObject(dc, font.into());
                draw(dc, self.area());
                let _ = SelectObject(dc, old);
                let _ = DeleteObject(font.into());
            }
            let _ = EndPaint(self.hwnd, &ps);
        }
    }
    // All tools run on a dedicated thread. Keep dispatching unrelated messages
    // (including COM) and expose only tool input to the outer interaction loop.
    fn next(&mut self, control: &Control) -> Result<Option<MSG>, String> {
        unsafe {
            while !control.cancelled() {
                let mut msg = MSG::default();
                match GetMessageW(&mut msg, None, 0, 0).0 {
                    -1 => return Err(windows::core::Error::from_thread().to_string()),
                    0 => break,
                    _ => {}
                }
                if msg.hwnd == self.hwnd {
                    match msg.message {
                        CLOSE | WM_RBUTTONDOWN => break,
                        WM_KEYDOWN if msg.wParam.0 == 27 => break,
                        WM_TIMER => {
                            self.apply_shield(control)?;
                            return Ok(Some(msg));
                        }
                        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEWHEEL | WM_PAINT
                        | WM_KEYDOWN => return Ok(Some(msg)),
                        _ => {}
                    }
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        Ok(None)
    }
}

const NAVY: COLORREF = COLORREF(0x25190f);
const CYAN: COLORREF = COLORREF(0xf4de76);
fn fill(dc: HDC, r: RECT, tint: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(tint);
        FillRect(dc, &r, brush);
        let _ = DeleteObject(brush.into());
    }
}
fn rim(dc: HDC, r: RECT) {
    unsafe {
        let brush = CreateSolidBrush(CYAN);
        FrameRect(dc, &r, brush);
        let _ = DeleteObject(brush.into());
    }
}
fn text(dc: HDC, mut r: RECT, value: &str, flags: DRAW_TEXT_FORMAT) {
    let mut wide: Vec<u16> = value.encode_utf16().collect();
    unsafe {
        DrawTextW(dc, &mut wide, &mut r, flags | DT_NOPREFIX);
    }
}

struct Bitmap {
    width: i32,
    height: i32,
    bgra: Vec<u8>,
}
impl Bitmap {
    fn from_image(image: &RgbaImage) -> Self {
        Self {
            width: image.width as i32,
            height: image.height as i32,
            bgra: image.to_bgra(true),
        }
    }
    fn render(&self, dc: HDC, dst: RECT) {
        if width(dst) < 1 || height(dst) < 1 {
            return;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: self.width,
                biHeight: -self.height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let _ = SetStretchBltMode(dc, COLORONCOLOR);
            StretchDIBits(
                dc,
                dst.left,
                dst.top,
                width(dst),
                height(dst),
                0,
                0,
                self.width,
                self.height,
                Some(self.bgra.as_ptr().cast()),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
        }
    }
}

fn local_point(screen: POINT, frame: &FreezeFrame) -> (i32, i32) {
    (
        (screen.x - frame.origin_px.0).clamp(0, frame.image.width as i32 - 1),
        (screen.y - frame.origin_px.1).clamp(0, frame.image.height as i32 - 1),
    )
}

fn selection(tool: Tool, img: &RgbaImage, anchor: Option<(i32, i32)>, point: (i32, i32)) -> RECT {
    let (x, y) = point;
    let (a, b) = anchor.unwrap_or(point);
    if matches!(tool, Tool::Color(_)) {
        return rect(x, y, 1, 1);
    }
    if matches!(tool, Tool::Ruler) && (a - x).abs() <= 2 && (b - y).abs() <= 2 {
        if let Ok(m) = measure_edges_sobel(img, (x, y), 24.0) {
            let (l, t, w, h) = m.bounds_px;
            return rect(l as i32, t as i32, w as i32, h as i32);
        }
    }
    rect(a.min(x), b.min(y), (a - x).abs() + 1, (b - y).abs() + 1)
}

fn paint_selector(
    dc: HDC,
    img: &RgbaImage,
    tool: Tool,
    area: RECT,
    point: (i32, i32),
    dragging: bool,
) {
    let (x, y) = point;
    let is_color = matches!(tool, Tool::Color(_));
    let message = match tool {
        Tool::Color(fmt) => ColorSample::from_rgba(img.get_pixel_clamped(x, y)).format_as(fmt),
        Tool::Ruler => format!("{} × {} px · Click or drag", width(area), height(area)),
        _ if dragging => format!("{} × {} px · Release to use", width(area), height(area)),
        Tool::Clip => "Drag to record 10s · Esc cancels".into(),
        Tool::Gif => "Drag to record 5s · Esc cancels".into(),
        _ => "Drag a region · Esc cancels".into(),
    };
    if dragging || matches!(tool, Tool::Ruler) {
        rim(dc, area);
    }
    let size = if is_color { 148 } else { 42 };
    let left = (if x + 315 > img.width as i32 {
        x - 310
    } else {
        x + 20
    })
    .max(0);
    let top = (if y + size + 24 > img.height as i32 {
        y - 20 - size
    } else {
        y + 20
    })
    .max(0);
    let card = rect(left, top, 290, size);
    fill(dc, card, NAVY);
    rim(dc, card);
    text(
        dc,
        rect(left + 4, top + size - 38, 282, 36),
        &message,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
    if is_color {
        for dy in -4..=4 {
            for dx in -4..=4 {
                let [r, g, b, _] = img.get_pixel_clamped(x + dx, y + dy);
                let color = COLORREF(u32::from_le_bytes([r, g, b, 0]));
                fill(
                    dc,
                    rect(left + 139 + dx * 11, top + 52 + dy * 11, 11, 11),
                    color,
                );
            }
        }
        rim(dc, rect(left + 138, top + 51, 13, 13));
    }
}

pub(super) fn select(frame: &FreezeFrame, tool: Tool, ctrl: &Control) -> Result<RECT, String> {
    let img = &frame.image;
    let bitmap = Bitmap::from_image(img);
    let screen = rect(
        frame.origin_px.0,
        frame.origin_px.1,
        bitmap.width,
        bitmap.height,
    );
    let mut window = Window::new("Glint · Selection", screen, WindowKind::Selection, ctrl)?;
    let mut initial = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut initial);
    }
    let mut pos = local_point(initial, frame);
    let mut start = None;
    let cross = unsafe { LoadCursorW(None, IDC_CROSS) }.map_err(|e| e.to_string())?;
    while let Some(msg) = window.next(ctrl)? {
        match msg.message {
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
                unsafe {
                    let _ = SetCursor(Some(cross));
                }
                pos = local_point(msg.pt, frame);
                if msg.message == WM_LBUTTONDOWN {
                    start = Some(pos);
                    unsafe {
                        let _ = SetCapture(window.hwnd);
                    }
                } else if msg.message == WM_LBUTTONUP && start.is_some() {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    let chosen = selection(tool, img, start, pos);
                    if width(chosen) <= 1
                        && height(chosen) <= 1
                        && !matches!(tool, Tool::Color(_) | Tool::Ruler)
                    {
                        start = None;
                    } else {
                        return Ok(chosen);
                    }
                }
                window.redraw();
            }
            WM_PAINT => {
                let area = selection(tool, img, start, pos);
                window.paint(|dc, _| {
                    bitmap.render(dc, rect(0, 0, bitmap.width, bitmap.height));
                    paint_selector(dc, img, tool, area, pos, start.is_some());
                });
            }
            WM_TIMER if unsafe { GetForegroundWindow() } != window.hwnd && start.is_some() => break,
            _ => {}
        }
    }
    Err("Selection cancelled".into())
}

#[derive(Default)]
pub(super) struct Sheet {
    pub title: String,
    pub image: Option<RgbaImage>,
    pub body: String,
}

pub(super) fn preview(title: &str, image: RgbaImage, ctrl: Control) -> Work {
    show_sheet(
        Sheet {
            title: title.into(),
            image: Some(image),
            body: String::new(),
        },
        ctrl,
        false,
        |_| Ok(None),
    )
}

fn fit(w: i32, h: i32, bounds: RECT) -> RECT {
    let scale =
        (width(bounds) as f64 / w.max(1) as f64).min(height(bounds) as f64 / h.max(1) as f64);
    let w = (w as f64 * scale).round() as i32;
    let h = (h as f64 * scale).round() as i32;
    rect(
        bounds.left + (width(bounds) - w) / 2,
        bounds.top + (height(bounds) - h) / 2,
        w,
        h,
    )
}

pub(super) fn show_sheet(
    mut sheet: Sheet,
    ctrl: Control,
    explorer: bool,
    mut navigate: impl FnMut(u32) -> Result<Option<Sheet>, String>,
) -> Work {
    let mut bitmap = sheet.image.take().map(|i| Bitmap::from_image(&i));
    let (w, h) = bitmap.as_ref().map_or((840, 620), |b| {
        (
            (b.width + 32).clamp(360, 900),
            (b.height + 64).clamp(280, 800),
        )
    });
    let owner = unsafe { GetForegroundWindow() };
    let kind = if explorer {
        WindowKind::ExplorerPreview
    } else {
        WindowKind::Preview
    };
    let mut window = Window::new(&sheet.title, centered(w, h), kind, &ctrl)?;
    let mut scroll = 0usize;
    while let Some(msg) = window.next(&ctrl)? {
        match msg.message {
            WM_TIMER if explorer => {
                let active = unsafe { GetForegroundWindow() };
                if (active != owner && active != window.hwnd) || escape_down() {
                    break;
                }
            }
            WM_KEYDOWN if msg.wParam.0 == 32 => break,
            WM_MOUSEWHEEL | WM_KEYDOWN => {
                let key = msg.wParam.0 as u32;
                let delta = if msg.message == WM_MOUSEWHEEL {
                    if (key >> 16) as i16 > 0 {
                        -3
                    } else {
                        3
                    }
                } else if let Some(next) = navigate(key)? {
                    sheet = next;
                    bitmap = sheet.image.take().map(|i| Bitmap::from_image(&i));
                    unsafe {
                        let _ = SetWindowTextW(window.hwnd, &HSTRING::from(&sheet.title));
                    }
                    scroll = 0;
                    0
                } else {
                    match key {
                        38 => -1,
                        40 => 1,
                        33 => -20,
                        34 => 20,
                        _ => 0,
                    }
                };
                scroll = scroll
                    .saturating_add_signed(delta)
                    .min(sheet.body.lines().count().saturating_sub(1));
                window.redraw();
            }
            WM_PAINT => {
                window.paint(|dc, r| {
                    fill(dc, r, NAVY);
                    if let Some(image) = &bitmap {
                        image.render(dc, fit(image.width, image.height, r));
                    } else {
                        let body = sheet
                            .body
                            .lines()
                            .skip(scroll)
                            .take(128)
                            .collect::<Vec<_>>()
                            .join("\n");
                        text(
                            dc,
                            rect(18, 12, width(r) - 36, height(r) - 24),
                            &body,
                            DT_LEFT | DT_WORDBREAK | DT_EXPANDTABS,
                        );
                    }
                });
            }
            _ => {}
        }
    }
    Ok(Completed::Status("Preview closed".into()))
}

pub(super) fn pip(source: isize, size: (i32, i32), crop: RECT, ctrl: Control) -> Work {
    if width(crop) < MIN_CROP_SIDE_PX || height(crop) < MIN_CROP_SIDE_PX {
        return Err("Choose a region at least 16 × 16 px".into());
    }
    let source_window = HWND(source as _);
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(source_window, Some(&mut pid));
    }
    if pid == 0 || pid == std::process::id() {
        return Err("The selected window is unavailable".into());
    }
    let bounds = fit(width(crop), height(crop), rect(0, 0, 560, 420));
    let mut window = Window::new(
        "Glint · Live region",
        centered(width(bounds).max(240) + 20, height(bounds).max(120) + 44),
        WindowKind::Preview,
        &ctrl,
    )?;
    let session = RegionPipSession::new(
        1,
        source,
        size,
        PixelRect::new(crop.left, crop.top, crop.right, crop.bottom),
        (0, 0),
        width(bounds),
    )
    .ok_or("Invalid crop")?;
    let live = LiveDwmRegionPip::attach(window.hwnd, session)
        .map_err(|e| format!("Cannot mirror this window. {e}"))?;
    let mut last = RECT::default();
    while let Some(msg) = window.next(&ctrl)? {
        if msg.message == WM_TIMER {
            let mut current = 0;
            unsafe {
                GetWindowThreadProcessId(source_window, Some(&mut current));
            }
            if current != pid {
                break;
            }
        }
        if msg.message == WM_PAINT {
            window.paint(|dc, r| fill(dc, r, NAVY));
        }
        let client = window.area();
        if client != last && width(client) > 0 && height(client) > 0 {
            let r = fit(width(crop), height(crop), client);
            let mut properties = live.session.thumbnail_properties();
            properties.rcDestination = r;
            unsafe {
                windows::Win32::Graphics::Dwm::DwmUpdateThumbnailProperties(
                    live.thumbnail_handle(),
                    &properties,
                )
            }
            .map_err(|e| e.to_string())?;
            last = client;
        }
    }
    drop(live);
    Ok(Completed::Status("Live region closed".into()))
}

/// A visible cancel affordance while recording. Never capture the badge.
pub(super) struct RecordingBadge(Window);
impl RecordingBadge {
    pub(super) fn show() -> Result<Self, String> {
        let control = Control::default();
        control.shield.store(true, Ordering::Release);
        let center = centered(330, 42);
        let mut area = desktop();
        unsafe {
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let monitor = MonitorFromPoint(
                POINT {
                    x: center.left,
                    y: center.top,
                },
                MONITOR_DEFAULTTOPRIMARY,
            );
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                area = info.rcWork;
            }
        }
        let badge = Window::new(
            "Glint · Recording",
            rect(center.left, area.top + 16, 330, 42),
            WindowKind::Recorder,
            &control,
        )?;
        Ok(Self(badge))
    }

    pub(super) fn update(&self, seconds: u64) -> Result<(), String> {
        self.0.redraw();
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                match msg.message {
                    WM_PAINT if msg.hwnd == self.0.hwnd => self.0.paint(|dc, r| {
                        fill(dc, r, NAVY);
                        rim(dc, r);
                        text(
                            dc,
                            r,
                            &format!("●  Recording  ·  {seconds}s  ·  Click to cancel"),
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                        );
                    }),
                    CLOSE | WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_QUIT => {
                        return Err("Recording cancelled".into())
                    }
                    _ => {
                        DispatchMessageW(&msg);
                    }
                }
            }
        }
        Ok(())
    }
}

pub(super) fn veil(ctrl: Control) -> Work {
    // An opaque privacy curtain never samples or replays sensitive content.
    // It must be visible to recording apps even while the dock is excluded.
    let mut bounds = desktop();
    let mut window = Window::new(
        "Glint · Privacy curtain",
        bounds,
        WindowKind::Curtain,
        &ctrl,
    )?;
    while let Some(msg) = window.next(&ctrl)? {
        match msg.message {
            WM_LBUTTONDOWN => break,
            WM_TIMER => {
                let next = desktop();
                if next != bounds {
                    unsafe {
                        SetWindowPos(
                            window.hwnd,
                            Some(HWND_TOPMOST),
                            next.left,
                            next.top,
                            width(next),
                            height(next),
                            SWP_NOACTIVATE,
                        )
                    }
                    .map_err(|e| e.to_string())?;
                    bounds = next;
                    window.redraw();
                }
            }
            WM_PAINT => window.paint(|dc, r| {
                fill(dc, r, NAVY);
                let x = -bounds.left + unsafe { GetSystemMetrics(SM_CXSCREEN) } / 2;
                let y = -bounds.top + unsafe { GetSystemMetrics(SM_CYSCREEN) } / 2;
                text(
                    dc,
                    rect(x - 280, y - 48, 560, 40),
                    "Glint   ·   Be right back",
                    DT_CENTER | DT_SINGLELINE | DT_VCENTER,
                );
                let _ = unsafe { SetTextColor(dc, CYAN) };
                text(
                    dc,
                    rect(x - 280, y, 560, 40),
                    "Click or press Esc to return",
                    DT_CENTER | DT_SINGLELINE | DT_VCENTER,
                );
            }),
            _ => {}
        }
    }
    Ok(Completed::Status("Privacy curtain dismissed".into()))
}

/// Track only windows whose layered style was added by this feature, and
/// relinquish a window if another app changes its opacity in the meantime.
#[derive(Default)]
pub(super) struct WindowOpacity(std::collections::BTreeMap<isize, (u32, u8)>);

fn owner_pid(hwnd: HWND) -> u32 {
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid
}

fn has_opacity(hwnd: HWND, pct: u8) -> bool {
    use crate::suite::window_mgr::window_pin::opacity_pct_to_alpha;
    unsafe {
        let layered = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_LAYERED.0 != 0;
        if pct == 100 {
            return !layered;
        }
        let mut alpha = 0;
        let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS::default();
        layered
            && GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), Some(&mut flags)).is_ok()
            && flags == LWA_ALPHA
            && alpha == opacity_pct_to_alpha(pct)
    }
}

fn apply_opacity(hwnd: HWND, pct: u8) -> bool {
    use crate::suite::window_mgr::window_pin::apply_layered_and_ghost_win32;
    let transparent =
        unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32 & WS_EX_TRANSPARENT.0 != 0;
    apply_layered_and_ghost_win32(hwnd, pct, false, false, transparent) && has_opacity(hwnd, pct)
}

impl WindowOpacity {
    pub(super) fn adjust(&mut self, hwnd: HWND, key: u32) -> super::Outcome {
        let raw = hwnd.0 as isize;
        let pid = owner_pid(hwnd);
        let previous = self
            .0
            .get(&raw)
            .filter(|(p, _)| *p == pid)
            .map_or(100, |(_, opacity)| *opacity);
        if pid == 0 || pid == std::process::id() || !has_opacity(hwnd, previous) {
            self.0.remove(&raw);
            return Err("This window manages its own transparency".into());
        }
        let next = match key {
            3 => previous.saturating_sub(10).max(25),
            4 => (previous + 10).min(100),
            _ => 100,
        };
        if previous != next && !apply_opacity(hwnd, next) {
            let _ = apply_opacity(hwnd, previous);
            return Err("Windows could not change this window's opacity".into());
        }
        if next == 100 {
            self.0.remove(&raw);
        } else {
            self.0.insert(raw, (pid, next));
        }
        Ok(format!("Window opacity {next}%"))
    }
    pub(super) fn clear(&mut self) {
        for (raw, (pid, opacity)) in std::mem::take(&mut self.0) {
            let hwnd = HWND(raw as _);
            if owner_pid(hwnd) == pid && has_opacity(hwnd, opacity) {
                let _ = apply_opacity(hwnd, 100);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn physical_points_use_virtual_origin_and_drag_can_reverse() {
        let frame = FreezeFrame {
            image: RgbaImage::new(128, 64).unwrap(),
            origin_px: (-1600, -480),
            source: super::super::studio::CaptureSourceKind::Synthetic,
            capture_ms: 0.,
        };
        let p = local_point(POINT { x: -1597, y: -474 }, &frame);
        assert_eq!(p, (3, 6));
        let r = selection(Tool::Snip, &frame.image, Some((18, 11)), p);
        assert_eq!(r, rect(3, 6, 16, 6));
        assert_eq!(local_point(POINT { x: 200, y: -999 }, &frame), (127, 0));
    }
    #[test]
    fn pip_remains_letterboxed_in_wide_and_tall_windows() {
        assert_eq!(fit(160, 90, rect(0, 0, 320, 360)), rect(0, 90, 320, 180));
        assert_eq!(fit(160, 90, rect(0, 0, 640, 180)), rect(160, 0, 320, 180));
    }
}
