use super::*;
use crate::{
    suite::{
        capture::{
            capture_studio::encode_png_wic,
            wallpaper_engine::{
                evaluate_solar_state, extract_wallpaper_palette, render_solar_wallpaper_frame,
                MonitorWallpaper, SolarPackId, SolarState, WallpaperPalette,
                Win32DesktopWallpaper as Desktop,
            },
        },
        productivity::calendar_sync::days_from_civil,
        widgets_v2::engine_v2::write_atomic_bytes,
    },
    theme_studio::GlintThemeFile,
};
use std::sync::mpsc::{self, Receiver};

struct Frame {
    png: Vec<u8>,
    palette: WallpaperPalette,
    solar: SolarState,
}
#[derive(Default)]
pub(super) struct Sun {
    active: bool,
    pending: Option<Receiver<Result<Frame, String>>>,
    next: u64,
    status: String,
    original_theme: Option<(GlintThemeFile, u64)>,
    alternate: bool,
}
fn originals() -> PathBuf {
    shell::data_file("wallpaper-restore.json")
}
fn frame_path(alt: bool) -> PathBuf {
    shell::data_file(if alt { "solar-a.png" } else { "solar-b.png" })
}
fn our_frame(file: &Path) -> bool {
    file == frame_path(true) || file == frame_path(false)
}
fn backup() -> Result<Vec<MonitorWallpaper>, String> {
    serde_json::from_str(&read_text(&originals(), 256 * 1024)?).map_err(error)
}
fn snapshot(
    current: &[MonitorWallpaper],
    old: &[MonitorWallpaper],
) -> Result<Vec<MonitorWallpaper>, String> {
    if current.is_empty() {
        return Err("No connected displays".into());
    }
    let mut next = old.to_vec();
    for screen in current {
        if our_frame(&screen.wallpaper_path) {
            if !next.iter().any(|m| m.monitor_id == screen.monitor_id) {
                return Err("Original wallpaper unavailable".into());
            }
            continue;
        }
        if !screen.wallpaper_path.is_file() {
            return Err("Choose a static picture on each display first".into());
        }
        next.retain(|d| d.monitor_id != screen.monitor_id);
        next.push(screen.clone())
    }
    Ok(next)
}
fn start(app: &mut App, now_ms: u64) -> Reply {
    let sun = &mut app.actions.productivity.wallpaper;
    if sun.pending.is_some() {
        return Err("A frame is still rendering".into());
    }
    let current = Desktop::list_monitors()?;
    let old = if originals().exists() {
        backup()?
    } else {
        Vec::new()
    };
    if sun.active
        && current.iter().any(|m| {
            !our_frame(&m.wallpaper_path)
                && old
                    .iter()
                    .any(|d| m.monitor_id == d.monitor_id && d.wallpaper_path != m.wallpaper_path)
        })
    {
        return Err("Paused because the Windows background changed".into());
    }
    let restore = snapshot(&current, &old)?;
    write_atomic_bytes(&originals(), &serde_json::to_vec(&restore).map_err(error)?)
        .map_err(error)?;
    let time = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let year = time.wYear.into();
    let day =
        days_from_civil(year, time.wMonth as u8, time.wDay as u8) - days_from_civil(year, 1, 1) + 1;
    let hour = time.wHour as f64 + time.wMinute as f64 / 60.;
    let wp = &app.suite.capture.wallpaper;
    let solar = evaluate_solar_state(day as u16, hour, wp.latitude_deg);
    let pack = wp.active_pack;
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("glint-solar".into())
        .spawn(move || {
            let result = render_solar_wallpaper_frame(pack, &solar, 1920, 1080).and_then(|img| {
                Ok(Frame {
                    png: encode_png_wic(&img)?,
                    palette: extract_wallpaper_palette(&img, 8),
                    solar,
                })
            });
            let _ = tx.send(result);
        })
        .map_err(error)?;
    sun.pending = Some(rx);
    sun.active = true;
    sun.next = now_ms + 900_000;
    Ok("Rendering solar wallpaper…".into())
}
fn tint(app: &mut App, palette: &WallpaperPalette) -> Reply {
    let studio = &mut app.suite.theme_studio;
    let sun = &mut app.actions.productivity.wallpaper;
    let base = sun
        .original_theme
        .as_ref()
        .filter(|(_, revision)| *revision == studio.revision())
        .map(|(theme, _)| theme)
        .unwrap_or_else(|| studio.active())
        .clone();
    let mut next = base.clone();
    next.tokens = palette.apply_to_theme(base.tokens, app.suite.capture.wallpaper.tint_strength);
    let revision = studio.apply_theme(next).map_err(error)?;
    sun.original_theme = Some((base, revision));
    Ok("Matched dock tint to the wallpaper".into())
}
fn apply(app: &mut App, frame: Frame) -> Reply {
    let sun = &mut app.actions.productivity.wallpaper;
    let old = backup()?;
    let current = Desktop::list_monitors()?;
    for screen in &current {
        if !old.iter().any(|m| {
            m.monitor_id == screen.monitor_id
                && (our_frame(&screen.wallpaper_path) || m.wallpaper_path == screen.wallpaper_path)
        }) {
            return Err("Display configuration changed".into());
        }
    }
    sun.alternate = !sun.alternate;
    let file = frame_path(sun.alternate);
    write_atomic_bytes(&file, &frame.png).map_err(error)?;
    for m in &current {
        Desktop::apply_wallpaper(Some(&m.monitor_id), &file)?;
    }
    let wp = &mut app.suite.capture.wallpaper;
    wp.current_wallpaper_path = Some(file);
    wp.last_solar = Some(frame.solar);
    wp.last_palette = Some(frame.palette.clone());
    if wp.reactive_tint_enabled {
        tint(app, &frame.palette)?;
    }
    Ok(format!(
        "{:?} · refreshed every 15 minutes",
        frame.solar.phase
    ))
}
fn revert_tint(app: &mut App) -> Result<(), String> {
    if let Some((theme, rev)) = app.actions.productivity.wallpaper.original_theme.take() {
        if app.suite.theme_studio.revision() == rev {
            app.suite.theme_studio.apply_theme(theme).map_err(error)?;
        }
    }
    Ok(())
}
fn restore(app: &mut App) -> Reply {
    let sun = &mut app.actions.productivity.wallpaper;
    sun.active = false;
    sun.pending = None;
    revert_tint(app)?;
    if !originals().exists() {
        return Ok("Restored original dock tint".into());
    }
    let old = backup()?;
    let mut restored = 0;
    for m in Desktop::list_monitors()? {
        if !our_frame(&m.wallpaper_path) {
            continue;
        }
        let file = &old
            .iter()
            .find(|d| d.monitor_id == m.monitor_id)
            .ok_or("Original image unavailable")?
            .wallpaper_path;
        if !file.is_absolute() || file.to_string_lossy().starts_with(r"\\") {
            return Err("Choose a local wallpaper in Windows".into());
        }
        Desktop::apply_wallpaper(Some(&m.monitor_id), file)?;
        restored += 1;
    }
    Ok(format!("Solar off · restored {restored} displays"))
}
pub(super) fn page(app: &App) -> Page {
    let sun = &app.actions.productivity.wallpaper;
    let wp = &app.suite.capture.wallpaper;
    let mut p = Page::new(
        format!(
            "{} · {}",
            if sun.active { "Solar on" } else { "Solar off" },
            sun.status
        ),
        "Optional latitude for sunrise and sunset",
    );
    if sun.active || sun.original_theme.is_some() || originals().exists() {
        p.row(
            1,
            "Stop and restore",
            "Restore Glint-managed images and temporary dock tint",
        )
    }
    p.row(
        2,
        "Match my wallpaper",
        "Sample the current image and tint the dock for this session",
    );
    p.row(
        3,
        if wp.reactive_tint_enabled {
            "Disable reactive tint"
        } else {
            "Enable reactive tint"
        },
        "Tint the dock each time the solar wallpaper changes",
    );
    for (i, pack) in SolarPackId::ALL.into_iter().enumerate() {
        p.confirm(
            10 + i as u32,
            pack.display_name(),
            format!(
                "Change all static wallpapers · local time · {:.1}°",
                wp.latitude_deg
            ),
        );
    }
    p
}
pub(super) fn run(app: &mut App, key: u32, input: &str) -> Reply {
    let wp = &mut app.suite.capture.wallpaper;
    match key {
        1 => restore(app),
        2 => {
            let (palette, _) =
                wp.analyze_current_wallpaper(&Desktop, app.suite.theme_studio.tokens())?;
            tint(app, &palette)
        }
        3 => {
            wp.reactive_tint_enabled = !wp.reactive_tint_enabled;
            if !wp.reactive_tint_enabled {
                revert_tint(app)?;
            }
            Ok("Changed reactive tint".into())
        }
        10..=12 => {
            if !input.is_empty() {
                wp.latitude_deg = input
                    .parse::<f64>()
                    .ok()
                    .filter(|x| (-90.0..=90.0).contains(x))
                    .ok_or("Latitude must be from −90 to 90")?;
            }
            wp.active_pack = SolarPackId::ALL[(key - 10) as usize];
            start(app, crate::suite::vaults::clipboard_vault::now_epoch_ms())
        }
        _ => Err("Choose a wallpaper".into()),
    }
}
pub(super) fn tick(app: &mut App, now_ms: u64) {
    let sun = &mut app.actions.productivity.wallpaper;
    if !sun.active && sun.original_theme.is_none() {
        return;
    }
    let result = if !app.suite.config.is_enabled(F40WallpaperReactive) {
        restore(app)
    } else if let Some(rx) = &sun.pending {
        match rx.try_recv() {
            Ok(frame) => {
                sun.pending = None;
                frame.and_then(|f| apply(app, f))
            }
            Err(mpsc::TryRecvError::Empty) => return,
            Err(_) => {
                sun.pending = None;
                Err("Wallpaper render interrupted".into())
            }
        }
    } else if sun.active && now_ms >= sun.next {
        start(app, now_ms)
    } else {
        return;
    };
    let sun = &mut app.actions.productivity.wallpaper;
    if result.is_err() {
        sun.active = false;
    }
    sun.status = result.unwrap_or_else(|e| e);
    app.actions.refresh = true;
}
