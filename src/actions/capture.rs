//! Interactive capture, file preview, PiP and privacy commands for Studio.
//! Native windows have independent message loops. Only completed operations
//! update Studio, and each worker can be cancelled when its feature is disabled.
mod barcode;
mod files;
mod native;

use super::Page;
use crate::{
    model::Mode,
    shell,
    suite::{
        capture::{
            batch_convert::{self, BatchSummary},
            capture_studio::{self as studio, CaptureRegion, RgbaImage},
            color_ruler::{ColorCopyFormat, ColorSample},
        },
        overlays::privacy_shield::{query_window_capture_excluded, SensitiveSurfaceKind},
        palette::qr_tool::{self, QrEccLevel, QrMatrix},
        vaults::clipboard_vault::write_clipboard_unicode_text,
        CaptureKind,
        FeatureId::{self, *},
    },
    App, PREVIOUS,
};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HWND, RECT},
    UI::WindowsAndMessaging::GetWindowRect,
};

type Outcome = Result<String, String>;
type Work = Result<Completed, String>;
type BroadcastProbe = JoinHandle<(Vec<String>, Vec<String>)>;
enum Completed {
    Status(String),
    Color(ColorSample, String),
    Batch(BatchSummary),
    Saved(PathBuf),
}

#[derive(Clone, Default)]
struct Control {
    cancelled: Arc<AtomicBool>,
    shield: Arc<AtomicBool>,
}
impl Control {
    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
    fn stop(&self) {
        self.cancelled.store(true, Ordering::Release)
    }
}
struct Job {
    id: FeatureId,
    control: Control,
    handle: JoinHandle<Work>,
}
impl Drop for State {
    fn drop(&mut self) {
        for job in &self.jobs {
            job.control.stop();
        }
        self.opacity.clear();
    }
}
#[derive(Default)]
pub(crate) struct State {
    jobs: Vec<Job>,
    saved: Option<PathBuf>,
    last: Option<(FeatureId, String)>,
    opacity: native::WindowOpacity,
    auto_shield: bool,
    last_probe: u64,
    probe: Option<BroadcastProbe>,
}

fn launch(
    app: &mut App,
    id: FeatureId,
    task: impl FnOnce(Control) -> Work + Send + 'static,
) -> Outcome {
    let state = &mut app.actions.capture;
    if state
        .jobs
        .iter()
        .any(|j| j.id == id && !j.handle.is_finished())
    {
        return Err("Finish or cancel the open tool first".into());
    }
    let control = Control::default();
    control.shield.store(
        app.suite.overlays.privacy_shield.is_shield_active(),
        Ordering::Release,
    );
    let worker = control.clone();
    let handle = thread::Builder::new()
        .name(format!("glint-{}", id.meta().slug))
        .spawn(move || task(worker))
        .map_err(|e| e.to_string())?;
    state.jobs.push(Job {
        id,
        control,
        handle,
    });
    state.last = None;
    Ok(format!("Opening {}", id.meta().title))
}

pub(crate) fn tick(app: &mut App, now_ms: u64) {
    let state = &mut app.actions.capture;
    let shield = &mut app.suite.overlays.privacy_shield;
    if !app.suite.config.is_enabled(F30WindowPinPip) {
        state.opacity.clear();
    }
    if !app.suite.config.is_enabled(F42StreamerShield) {
        state.auto_shield = false;
        state.probe = None;
    }
    if state.auto_shield {
        if state.probe.as_ref().is_some_and(|p| p.is_finished()) {
            if let Some(Ok((processes, titles))) = state.probe.take().map(JoinHandle::join) {
                let active = shield.evaluate_broadcast_snapshot(&processes, &titles);
                if active && query_window_capture_excluded(app.v.hwnd) != Ok(true) {
                    app.s.suite_ui.status_banner =
                        "Notifications redacted · dock capture exclusion unavailable".into();
                }
                app.actions.refresh = true;
            }
        }
        if state.probe.is_none() && now_ms.saturating_sub(state.last_probe) >= 5000 {
            state.last_probe = now_ms;
            state.probe = thread::Builder::new()
                .name("glint-share-status".into())
                .spawn(|| {
                    use crate::suite::overlays::{
                        caffeine::enumerate_running_processes,
                        privacy_shield::enumerate_visible_window_titles,
                    };
                    (
                        enumerate_running_processes(),
                        enumerate_visible_window_titles(),
                    )
                })
                .ok();
        }
    }
    let mut i = 0;
    while i < state.jobs.len() {
        let job = &state.jobs[i];
        if !app.suite.config.is_enabled(job.id)
            || (job.id == F42StreamerShield && !shield.panic_blur_state().active)
        {
            job.control.stop();
        }
        job.control
            .shield
            .store(shield.is_shield_active(), Ordering::Release);
        if !job.handle.is_finished() {
            i += 1;
            continue;
        }
        let job = state.jobs.swap_remove(i);
        if job.id == F42StreamerShield {
            shield.set_panic_blur(false, now_ms);
        }
        let outcome = job
            .handle
            .join()
            .unwrap_or_else(|_| Err("Tool stopped unexpectedly".into()));
        let failed = outcome.is_err();
        let text = match outcome {
            Ok(Completed::Status(s)) => s,
            Ok(Completed::Saved(path)) => {
                let message = format!("Saved {}", base(&path));
                state.saved = Some(path);
                message
            }
            Ok(Completed::Color(color, value)) => {
                app.suite.capture.color_ruler.history.record(color);
                format!("Copied {value}")
            }
            Ok(Completed::Batch(results)) => {
                let msg = format!(
                    "Converted {} of {} · See Batch Converter for details",
                    results.succeeded_count,
                    results.items.len()
                );
                app.suite.capture.batch.last_summary = Some(results);
                msg
            }
            Err(e) => e,
        };
        if app.s.mode == Mode::Bar
            && app.suite.config.is_enabled(F06DynamicPill)
            && !shield.is_shield_active()
            && matches!(
                job.id,
                F05CaptureStudio
                    | F26ColorPickerRuler
                    | F41QrTool
                    | F37BatchConverter
                    | F10QuickLook
                    | F30WindowPinPip
            )
        {
            // Never put an OCR or QR payload, file path, or error containing
            // user data in a globally visible live activity.
            use crate::suite::bus::{DirtyFlags, LiveActivityFrame};
            let title = if failed {
                if text.ends_with("cancelled") {
                    "Cancelled".to_owned()
                } else {
                    "Tool failed · See Studio".to_owned()
                }
            } else {
                text.clone()
            };
            let status = LiveActivityFrame {
                id: "glint-capture-result".into(),
                title,
                subtitle: None,
                progress: None,
                accent_argb: None,
                priority: 62,
                expires_in_secs: Some(5),
            };
            app.suite
                .overlays
                .live_activity
                .push_activity(status, now_ms);
            app.suite.bus.mark_dirty(DirtyFlags::CENTER_PILL);
        }
        state.last = Some((job.id, text.clone()));
        if let Some(detail) = app
            .s
            .suite_ui
            .detail
            .as_mut()
            .filter(|view| view.id == job.id)
        {
            detail.error = failed;
            detail.message = text.clone();
            app.actions.refresh = true;
        }
        app.s.suite_ui.status_banner = text;
    }
}

fn base(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

const FORMATS: [(ColorCopyFormat, &str); 5] = [
    (ColorCopyFormat::Hex, "Hex"),
    (ColorCopyFormat::Rgb, "RGB"),
    (ColorCopyFormat::Hsl, "HSL"),
    (ColorCopyFormat::Oklch, "OKLCH"),
    (ColorCopyFormat::Tailwind, "Nearest Tailwind color"),
];

pub(crate) fn page(app: &mut App, id: FeatureId, input: &str) -> Page {
    let (desc, hint) = match id {
        F05CaptureStudio => ("Drag a region on any screen. Escape cancels.", ""),
        F10QuickLook => (
            "Preview a local file without starting its associated app.",
            "Optional local file path",
        ),
        F26ColorPickerRuler => ("Click a pixel to copy its value. Escape cancels.", ""),
        F30WindowPinPip => ("Use the last active window outside Glint.", ""),
        F37BatchConverter => (
            "Choose a preset, then select files. Originals are preserved.",
            "",
        ),
        F41QrTool => (
            "Generate locally or decode a code from your screen.",
            "Text or link for your QR code",
        ),
        F42StreamerShield => ("Redact notifications or cover the desktop while away.", ""),
        _ => ("Unavailable", ""),
    };
    let state = &app.actions.capture;
    let summary = state
        .last
        .as_ref()
        .filter(|(f, _)| *f == id)
        .map_or(desc, |(_, s)| s.as_str());
    let mut page = Page::new(summary, hint);
    if state.jobs.iter().any(|j| j.id == id) {
        page.row(
            99,
            "Close active tool",
            "A conversion already writing files will finish safely",
        );
    }
    match id {
        F05CaptureStudio => {
            page.row(1, "Snip to clipboard", "Copy the selection as a PNG");
            page.row(2, "Save snip", "Save a new PNG in Pictures → Glint");
            page.row(
                3,
                "Extract text",
                "Copy recognized text with offline Windows OCR",
            );
            page.row(
                4,
                "Pin a snapshot",
                "Keep a draggable copy above other windows",
            );
            page.row(
                5,
                "Record a 10-second MP4",
                "Silent H.264 · up to 60 fps · Esc cancels",
            );
            page.row(
                9,
                "Record a 5-second GIF",
                "Save a silent animation in Pictures → Glint",
            );
            page.row(
                6,
                "Copy window area",
                "Capture the visible bounds of your last app",
            );
            page.row(
                7,
                "Copy primary screen",
                "Capture the primary display as a PNG",
            );
            if let Some(path) = &state.saved {
                page.row(8, "Show saved files", base(path));
            }
        }
        F10QuickLook => {
            page.row(
                1,
                "Preview Explorer selection",
                "Select a file in Explorer first",
            );
            page.row(
                2,
                "Choose a file",
                "Images, PDFs, documents, archives and more",
            );
            if !input.trim().is_empty() {
                page.row(3, "Preview path", input);
            }
        }
        F26ColorPickerRuler => {
            page.row(
                6,
                "Pixel ruler",
                "Drag to measure or click to snap to edges",
            );
            for (i, (_, name)) in FORMATS.iter().enumerate() {
                page.row(1 + i as u32, format!("Pick · {name}"), "Click to copy");
            }
            let history = &app.suite.capture.color_ruler.history;
            if let Some(report) = history.compare_swatches(0, 1) {
                page.row(7, "Copy contrast of last two picks", report.summary_badge());
            }
            for (i, c) in history.swatches().iter().enumerate() {
                page.row(20 + i as u32, c.hex(), c.rgb_css());
            }
        }
        F30WindowPinPip => {
            page.row(
                1,
                "Toggle always on top",
                "Pin or unpin the last active window",
            );
            page.row(
                2,
                "Live region",
                "Drag a crop inside that window for a live PiP",
            );
            page.row(3, "Lower opacity", "Reduce window opacity by 10%");
            page.row(4, "Raise opacity", "Increase window opacity by 10%");
            page.row(
                5,
                "Restore opacity",
                "Remove Glint's transparency adjustment",
            );
        }
        F37BatchConverter => {
            if let Some(result) = &app.suite.capture.batch.last_summary {
                for (i, item) in result.items.iter().enumerate() {
                    let title = base(&item.source);
                    let detail = if let Some(e) = &item.error {
                        format!("Failed · {e}")
                    } else {
                        format!("{} · Show folder", base(&item.output))
                    };
                    page.row(100 + i as u32, title, detail);
                }
            }
            for (i, (_, name)) in files::PRESETS.iter().enumerate() {
                page.row(
                    i as u32 + 1,
                    *name,
                    "Choose files · save alongside originals",
                );
            }
        }
        F41QrTool => {
            page.row(1, "Preview QR code", "Show a scannable card");
            page.row(2, "Copy PNG", "Copy a QR image to the clipboard");
            page.row(
                3,
                "Scan from screen",
                "Copy QR or upright EAN-8/13 text. Links stay closed.",
            );
        }
        F42StreamerShield => {
            let active = app.suite.overlays.privacy_shield.is_shield_active();
            let excluded = query_window_capture_excluded(app.v.hwnd).unwrap_or(false);
            page.row(
                1,
                "Toggle streamer shield",
                match (active, excluded) {
                    (true, true) => "Notifications redacted · dock exclusion verified",
                    (true, false) => "Notifications redacted · dock capture exclusion unavailable",
                    _ => "Redact notifications and request dock capture exclusion",
                },
            );
            page.row(
                2,
                "Privacy curtain",
                "Cover all screens · press Escape or click to return",
            );
            page.row(
                3,
                if state.auto_shield {
                    "Stop detecting broadcasts"
                } else {
                    "Detect broadcasts automatically"
                },
                "Check local processes and window titles every five seconds",
            );
        }
        _ => {}
    }
    page
}

fn target(app: &App) -> Result<HWND, String> {
    let h = shell::foreground(app.v.hwnd, PREVIOUS.get());
    if h.0.is_null() {
        Err("Activate an app window first".into())
    } else {
        Ok(h)
    }
}

fn close_panel(app: &mut App) -> Result<(), String> {
    if app.s.mode != Mode::Bar {
        app.mode(Mode::Bar).map_err(|e| e.to_string())?;
        app.restore_focus();
    }
    Ok(())
}

pub(crate) fn run(app: &mut App, id: FeatureId, key: u32, input: &str) -> Outcome {
    if app.s.demo || !app.suite.config.is_enabled(id) {
        return Err("Enable this feature outside demo mode first".into());
    }
    if key == 99
        || (id == F10QuickLook
            && key == 1
            && app
                .actions
                .capture
                .jobs
                .iter()
                .any(|j| j.id == id && !j.handle.is_finished()))
    {
        let job = app
            .actions
            .capture
            .jobs
            .iter()
            .find(|j| j.id == id)
            .ok_or("Tool already closed")?;
        job.control.stop();
        return Ok("Close requested".into());
    }
    match id {
        F05CaptureStudio if key == 8 => files::show_folder(
            app.actions
                .capture
                .saved
                .as_deref()
                .ok_or("No saved capture")?,
        ),
        F05CaptureStudio if key == 2 => select(app, Tool::Save),
        F05CaptureStudio if key == 9 => select(app, Tool::Gif),
        F05CaptureStudio => {
            use CaptureKind::*;
            let modes = [
                Region,
                Region,
                LiveOcr,
                PinToScreen,
                RecordClip,
                Window,
                Screen,
            ];
            start(
                app,
                *modes
                    .get(key.wrapping_sub(1) as usize)
                    .ok_or("Unknown mode")?,
            )
        }
        F10QuickLook => {
            let path = input.trim().trim_matches('"').to_owned();
            if key == 1 {
                close_panel(app)?;
            }
            launch(app, id, move |ctrl| files::quick_look(key, &path, ctrl))
        }
        F26ColorPickerRuler if key == 6 => select(app, Tool::Ruler),
        F26ColorPickerRuler if (1..=5).contains(&key) => {
            select(app, Tool::Color(FORMATS[(key - 1) as usize].0))
        }
        F26ColorPickerRuler => {
            let history = &app.suite.capture.color_ruler.history;
            let value = if key == 7 {
                history
                    .compare_swatches(0, 1)
                    .ok_or("Pick two colors first")?
                    .summary_badge()
            } else {
                history
                    .swatches()
                    .get(key.wrapping_sub(20) as usize)
                    .ok_or("Choose a swatch")?
                    .hex()
            };
            write_clipboard_unicode_text(&value)?;
            Ok(format!("Copied {value}"))
        }
        F30WindowPinPip => {
            let h = target(app)?;
            if key == 2 {
                return select(app, Tool::Pip(h.0 as isize));
            }
            if (3..=5).contains(&key) {
                return app.actions.capture.opacity.adjust(h, key);
            }
            let pin = &mut app.suite.window_mgr.pin;
            let raw = h.0 as isize;
            let requested = pin
                .toggle_always_on_top(raw, true)
                .ok_or("Windows did not apply the pin change")?;
            Ok(if requested {
                "Window pinned"
            } else {
                "Window unpinned"
            }
            .into())
        }
        F37BatchConverter if key >= 100 => {
            let item = app
                .suite
                .capture
                .batch
                .last_summary
                .as_ref()
                .and_then(|b| b.items.get((key - 100) as usize))
                .ok_or("Result no longer available")?;
            if let Some(e) = &item.error {
                return Err(e.clone());
            }
            files::show_folder(&item.output)
        }
        F37BatchConverter => launch(app, id, move |ctrl| files::convert(key, ctrl)),
        F41QrTool if key == 1 => {
            let code = QrMatrix::generate(input, QrEccLevel::Medium)?;
            launch(app, id, move |ctrl| {
                let (w, h, pixels) = code.render_rgba(6, 4);
                native::preview(
                    "Glint · QR code",
                    RgbaImage::from_raw(w as u32, h as u32, pixels)?,
                    ctrl,
                )
            })
        }
        F41QrTool if key == 2 => copy_qr(input),
        F41QrTool if key == 3 => select(app, Tool::Qr),
        F42StreamerShield if key == 3 => {
            let state = &mut app.actions.capture;
            let shield = &mut app.suite.overlays.privacy_shield;
            if !state.auto_shield {
                shield.register_sensitive_window(
                    app.v.hwnd.0 as isize,
                    SensitiveSurfaceKind::PrivateWidgets,
                )?;
            }
            state.auto_shield = !state.auto_shield;
            shield.set_auto_detect(state.auto_shield);
            state.last_probe = 0;
            state.probe = None;
            Ok(if state.auto_shield {
                "Broadcast detection on for this session"
            } else {
                "Broadcast detection off"
            }
            .into())
        }
        F42StreamerShield if key == 1 => {
            let shield = &mut app.suite.overlays.privacy_shield;
            let active = shield.toggle_manual_shield();
            let h = app.v.hwnd;
            let result = shield
                .register_sensitive_window(h.0 as isize, SensitiveSurfaceKind::PrivateWidgets);
            for job in &app.actions.capture.jobs {
                job.control.shield.store(active, Ordering::Release);
            }
            if result.is_err() || query_window_capture_excluded(h) != Ok(active) {
                return Err(if active {
                    "Notifications redacted, but dock capture exclusion failed"
                } else {
                    "Could not verify clearing dock capture exclusion"
                }
                .into());
            }
            Ok(if active {
                "Notifications redacted · dock exclusion verified"
            } else {
                "Streamer shield off"
            }
            .into())
        }
        F42StreamerShield if key == 2 => {
            if let Some(job) = app.actions.capture.jobs.iter().find(|j| j.id == id) {
                job.control.stop();
                return Ok("Closing privacy curtain".into());
            }
            let msg = launch(app, id, native::veil)?;
            app.suite
                .overlays
                .privacy_shield
                .set_panic_blur(true, crate::suite::vaults::clipboard_vault::now_epoch_ms());
            Ok(msg)
        }
        _ => Err("Unknown tool".into()),
    }
}

pub(crate) fn copy_qr(text: &str) -> Outcome {
    let png = QrMatrix::generate(text, QrEccLevel::Medium)?.to_png_bytes(6);
    studio::copy_png_to_clipboard(&png)?;
    Ok("QR image copied as PNG".into())
}

#[derive(Clone, Copy)]
enum Tool {
    Snip,
    Save,
    Ocr,
    Pin,
    Clip,
    Gif,
    Window(isize),
    Primary,
    Color(ColorCopyFormat),
    Ruler,
    Qr,
    Pip(isize),
}
impl Tool {
    fn feature(self) -> FeatureId {
        match self {
            Self::Color(_) | Self::Ruler => F26ColorPickerRuler,
            Self::Pip(_) => F30WindowPinPip,
            Self::Qr => F41QrTool,
            _ => F05CaptureStudio,
        }
    }
}

pub(crate) fn start(app: &mut App, mode: CaptureKind) -> Outcome {
    use CaptureKind::*;
    let tool = match mode {
        Region => Tool::Snip,
        Screen => Tool::Primary,
        Window => Tool::Window(target(app)?.0 as isize),
        LiveOcr => Tool::Ocr,
        RecordClip => Tool::Clip,
        PinToScreen => Tool::Pin,
    };
    select(app, tool)
}

fn window_rect(raw: isize) -> Result<RECT, String> {
    let mut r = RECT::default();
    unsafe { GetWindowRect(HWND(raw as _), &mut r) }.map_err(|_| "Original window closed")?;
    if r.right <= r.left || r.bottom <= r.top {
        return Err("Window has no visible area".into());
    }
    Ok(r)
}
fn select(app: &mut App, tool: Tool) -> Outcome {
    if app.s.demo || !app.suite.config.is_enabled(tool.feature()) {
        return Err("This tool is disabled".into());
    }
    close_panel(app)?;
    launch(app, tool.feature(), move |control| {
        // Wait for Studio's close transition before capturing physical pixels.
        thread::sleep(Duration::from_millis(280));
        if control.cancelled() {
            return Err("Cancelled".into());
        }
        let region = match tool {
            Tool::Window(raw) | Tool::Pip(raw) => {
                let r = window_rect(raw)?;
                CaptureRegion::Rect {
                    x: r.left,
                    y: r.top,
                    width: (r.right - r.left) as u32,
                    height: (r.bottom - r.top) as u32,
                }
            }
            Tool::Primary => {
                use windows::Win32::UI::WindowsAndMessaging::{
                    GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN,
                };
                CaptureRegion::Rect {
                    x: 0,
                    y: 0,
                    width: unsafe { GetSystemMetrics(SM_CXSCREEN) } as u32,
                    height: unsafe { GetSystemMetrics(SM_CYSCREEN) } as u32,
                }
            }
            _ => CaptureRegion::VirtualDesktop,
        };
        let frame = studio::capture_screen_freeze(region)?;
        let region = match tool {
            Tool::Window(_) | Tool::Primary => RECT {
                left: 0,
                top: 0,
                right: frame.image.width as i32,
                bottom: frame.image.height as i32,
            },
            _ => native::select(&frame, tool, &control)?,
        };
        if control.cancelled() {
            return Err("Cancelled".into());
        }
        let (x, y) = (region.left, region.top);
        let (width, height) = ((region.right - x) as u32, (region.bottom - y) as u32);
        let (screen_x, screen_y) = (frame.origin_px.0 + x, frame.origin_px.1 + y);
        match tool {
            Tool::Color(format) => {
                let color = ColorSample::from_rgba(frame.image.get_pixel_clamped(x, y));
                let value = color.format_as(format);
                write_clipboard_unicode_text(&value)?;
                return Ok(Completed::Color(color, value));
            }
            Tool::Ruler => {
                let value = format!("{width} × {height} px");
                write_clipboard_unicode_text(&value)?;
                return Ok(Completed::Status(format!("Copied {value}")));
            }
            Tool::Pip(raw) => {
                let source = (frame.image.width as i32, frame.image.height as i32);
                drop(frame);
                return native::pip(raw, source, region, control);
            }
            Tool::Clip | Tool::Gif => {
                drop(frame);
                if matches!(tool, Tool::Clip) {
                    return video(screen_x, screen_y, width, height, &control);
                }
                return record(screen_x, screen_y, width, height, &control);
            }
            _ => {}
        }
        let image = frame.image.crop(x, y, width, height)?;
        drop(frame);
        match tool {
            Tool::Pin => native::preview("Glint · Pinned snip", image, control),
            Tool::Ocr => {
                let text = studio::run_live_ocr(&image)?.full_text;
                if text.trim().is_empty() {
                    return Err("No text recognized in the selection".into());
                }
                write_clipboard_unicode_text(&text)?;
                Ok(Completed::Status(format!(
                    "Copied {} characters",
                    text.chars().count()
                )))
            }
            Tool::Qr => {
                let text = scan(&image)?;
                write_clipboard_unicode_text(&text)?;
                Ok(Completed::Status(
                    "Code copied without opening links".into(),
                ))
            }
            Tool::Save => save("png", &studio::encode_png_wic(&image)?),
            _ => {
                studio::copy_png_to_clipboard(&studio::encode_png_wic(&image)?)?;
                Ok(Completed::Status(format!("Copied {width} × {height} PNG")))
            }
        }
    })
}

fn scan(image: &RgbaImage) -> Outcome {
    let luma: Vec<u8> = image
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| {
            ((u32::from(p[0]) * 54 + u32::from(p[1]) * 183 + u32::from(p[2]) * 19) / 256) as u8
        })
        .collect();
    let (w, h) = (image.width as usize, image.height as usize);
    if let Some(barcode) = barcode::read(&luma, w, h) {
        return Ok(barcode);
    }
    Ok(qr_tool::decode_qr_from_luma(&luma, w, h)?.payload)
}

fn pictures() -> Result<PathBuf, String> {
    use windows::Win32::UI::Shell::FOLDERID_Pictures;
    let pictures = shell::folder(&FOLDERID_Pictures);
    if pictures.is_empty() {
        return Err("Windows Pictures folder unavailable".into());
    }
    let folder = PathBuf::from(pictures).join("Glint");
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    Ok(folder)
}

fn save(extension: &str, bytes: &[u8]) -> Work {
    let folder = pictures()?;
    let stamp = crate::suite::vaults::clipboard_vault::now_epoch_ms();
    let output = folder.join(format!("Glint {stamp}.{extension}"));
    Ok(Completed::Saved(
        batch_convert::save_new(&output, bytes).map_err(|e| e.to_string())?,
    ))
}

fn video(x: i32, y: i32, w: u32, h: u32, control: &Control) -> Work {
    if w < 16 || h < 16 {
        return Err("Select at least 16 × 16 px".into());
    }
    if w > 4096 || h > 4096 || u64::from(w) * u64::from(h) > 4096 * 2160 {
        return Err("Choose a region no larger than 4K".into());
    }
    // A fresh directory prevents the MF sink from replacing an existing movie.
    let stamp = crate::suite::vaults::clipboard_vault::now_epoch_ms();
    let folder = pictures()?.join(format!("Clip {stamp}"));
    std::fs::create_dir(&folder).map_err(|e| e.to_string())?;
    let output = folder.join("Glint.mp4");
    let result = (|| {
        let mut session = studio::MfH264Session::create(&output, w, h, 60, 8_000_000)
            .map_err(|e| format!("H.264 unavailable. Try GIF. {e}"))?;
        let badge = native::RecordingBadge::show()?;
        let _ = unsafe { windows::Win32::Graphics::Dwm::DwmFlush() };
        let start = Instant::now();
        let mut tick = 0;
        while tick < 600 {
            thread::sleep(
                Duration::from_nanos(tick * 1_000_000_000 / 60).saturating_sub(start.elapsed()),
            );
            if control.cancelled() || native::escape_down() {
                return Err("Recording cancelled".to_string());
            }
            let elapsed = start.elapsed();
            if elapsed.as_secs() >= 10 {
                break;
            }
            badge.update(10 - elapsed.as_secs())?;
            let image = studio::capture_rect_bitblt(x, y, w & !1, h & !1)?.image;
            session.write_frame_at(&image, (elapsed.as_nanos() / 100) as i64)?;
            tick = (tick + 1).max((start.elapsed().as_nanos() * 60 / 1_000_000_000) as u64);
        }
        drop(badge);
        session.finalize()?;
        Ok(())
    })();
    if let Err(error) = result {
        let _ = std::fs::remove_file(&output);
        let _ = std::fs::remove_dir(&folder);
        return Err(error);
    }
    Ok(Completed::Saved(output))
}

fn gif_size(w: u32, h: u32) -> (u32, u32) {
    let scale = (640.0 / w as f64).min(480.0 / h as f64).min(1.);
    (
        ((w as f64 * scale).round() as u32).max(1),
        ((h as f64 * scale).round() as u32).max(1),
    )
}

fn record(x: i32, y: i32, w: u32, h: u32, control: &Control) -> Work {
    // Keep the working set bounded even for multi-screen selections. At 10 fps
    // a five-second 640×480 clip holds at most 59 MiB of uncompressed frames.
    let size = gif_size(w, h);
    let mut frames = Vec::with_capacity(50);
    let badge = native::RecordingBadge::show()?;
    let _ = unsafe { windows::Win32::Graphics::Dwm::DwmFlush() };
    let started = Instant::now();
    for i in 0..50 {
        let next = Duration::from_millis(i * 100);
        thread::sleep(next.saturating_sub(started.elapsed()));
        if control.cancelled() || native::escape_down() {
            return Err("Recording cancelled".into());
        }
        if started.elapsed() >= Duration::from_secs(5) {
            break;
        }
        badge.update(5 - started.elapsed().as_secs().min(5))?;
        let image = studio::capture_rect_bitblt(x, y, w, h)?.image;
        frames.push(if size == (w, h) {
            image
        } else {
            image.resize_bilinear(size.0, size.1)?
        });
    }
    drop(badge);
    let delay =
        (started.elapsed().as_millis() / frames.len().max(1) as u128 / 10).clamp(10, 500) as u16;
    let bytes = studio::encode_animated_gif(&frames, delay)?;
    save("gif", &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clip_size_never_upscales_or_exceeds_budget() {
        assert_eq!(gif_size(2560, 1440), (640, 360));
        assert_eq!(gif_size(240, 320), (240, 320));
        assert_eq!(gif_size(1, 12000), (1, 480));
    }

    #[test]
    fn qr_png_and_screen_scan_agree() {
        let payload = "Glint Orbit";
        let matrix = QrMatrix::generate(payload, QrEccLevel::Medium).unwrap();
        let png = matrix.to_png_bytes(6);
        let image = studio::decode_image_wic(&png, None).unwrap();
        assert_eq!(scan(&image).unwrap(), payload);
    }
}
