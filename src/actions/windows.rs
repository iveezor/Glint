//! Desktop actions keep the identities of the targets seen by the user.
mod files;
mod rails;
mod switcher;

use super::Page;
use crate::{
    model::{Action, Mode},
    shell,
    suite::{
        shell_dock::multi_monitor::{
            monitor_handle_at_point, monitor_handle_for_window, MultiMonitorWindowMode,
        },
        window_mgr::{tiling, LayoutPreset, MonitorCanvas, ResolvedZone},
        ActionOutcome,
        FeatureId::{self, *},
        SuiteAction,
    },
    App,
};
use ::windows::Win32::{
    Foundation::HWND,
    UI::{
        Input::KeyboardAndMouse::{GetKeyState, VK_SHIFT},
        WindowsAndMessaging::{MSG, WM_RBUTTONUP},
    },
};
pub(crate) use switcher::switch_key;

#[derive(Default)]
pub(crate) struct State {
    placements: Vec<Placement>,
    windows: Vec<shell::Window>,
    rails: rails::Rails,
    switcher: switcher::Switcher,
    files: files::Files,
    last_refresh: Option<u64>,
}

struct Placement {
    target: shell::Window,
    monitor: MonitorCanvas,
    zone: ResolvedZone,
}

pub(crate) fn page(app: &mut App, id: FeatureId, input: &str) -> Page {
    match id {
        F04WindowTiling => tiling_page(app),
        F14MultiMonitorDocks => {
            let mut p = Page::new(
                format!(
                    "{} displays · {} additional docks",
                    app.s.quick.monitors.len(),
                    app.actions.windows.rails.dock_count()
                ),
                "",
            );
            let mode = app.suite.shell_dock.multi_monitor.mode;
            for (i, (m, name, desc)) in [
                (
                    MultiMonitorWindowMode::PerMonitorOnly,
                    "Windows on each display",
                    "Show local windows alongside pinned applications",
                ),
                (
                    MultiMonitorWindowMode::MirrorAll,
                    "Mirror all apps",
                    "Reach all applications from any display",
                ),
                (
                    MultiMonitorWindowMode::PrimaryFullSideMinimal,
                    "Compact side docks",
                    "Show only local windows on secondary displays",
                ),
            ]
            .into_iter()
            .enumerate()
            {
                p.row(
                    i as u32,
                    name,
                    if mode == m {
                        format!("Active · {desc}")
                    } else {
                        desc.to_string()
                    },
                );
            }
            p.row(
                3,
                "Refresh connected screens",
                "Rebuild positions after a display or scaling change",
            );
            p
        }
        F16ExposePro => {
            let mut p = Page::new(
                "Workspace · Right-click a desktop or press F2 to rename it",
                "",
            );
            p.row(
                0,
                "Show all windows",
                "Drag a card onto a desktop to move it · Type to filter",
            );
            p.row(1, "Create a desktop", "Windows shortcut · Ctrl + Win + D");
            for (i, d) in crate::expose::read_virtual_desktops(false)
                .into_iter()
                .enumerate()
            {
                p.row(
                    10 + i as u32,
                    d.name,
                    if d.active {
                        "Current desktop"
                    } else {
                        "Switch to this desktop"
                    },
                );
            }
            p
        }
        F17FastAltTab => {
            let mut p = Page::new(
                "Hold Alt to cycle · Shift reverses · Alt + grave cycles one app · Esc cancels",
                "Filter open windows",
            );
            if input.is_empty() {
                if app.actions.windows.switcher.enabled() {
                    p.row(
                        0,
                        "Use the Windows switcher",
                        "Restore the system Alt + Tab shortcut",
                    );
                } else {
                    p.confirm(
                        0,
                        "Use the Glint switcher",
                        "Replace Alt + Tab and Alt + grave for this Glint session",
                    );
                }
            }
            let term = input.to_lowercase();
            app.actions.windows.windows = app
                .s
                .wins
                .iter()
                .filter(|w| {
                    w.name.to_lowercase().contains(&term) || w.exe.to_lowercase().contains(&term)
                })
                .cloned()
                .collect();
            for (idx, w) in app.actions.windows.windows.iter().enumerate() {
                p.row(100 + idx as u32, &w.name, &w.exe);
            }
            p
        }
        F18DockBadges | F31DockStacks => files::page(app, id, input),
        F47TopMenuBar => {
            let cfg = &app.suite.shell_dock.topbar.config;
            let mut p = Page::new(
                format!(
                    "{} menu bars · Launch apps, view Today and switch windows",
                    app.actions.windows.rails.top_count()
                ),
                "",
            );
            p.row(
                0,
                if cfg.reserve_work_area {
                    "Float over windows"
                } else {
                    "Reserve space above windows"
                },
                "Adjust maximized windows using the Windows appbar",
            );
            p.row(
                1,
                if cfg.show_cpu_chip {
                    "Hide CPU load"
                } else {
                    "Show CPU load"
                },
                "Activity Monitor shortcut",
            );
            p.row(
                2,
                if cfg.show_battery {
                    "Hide battery"
                } else {
                    "Show battery"
                },
                "Current charge when a battery is present",
            );
            p
        }
        _ => Page::new("Window tools are unavailable", ""),
    }
}

fn target(app: &App) -> Option<&shell::Window> {
    [crate::PREVIOUS.get(), app.s.active_hwnd]
        .into_iter()
        .find_map(|hwnd| app.s.wins.iter().find(|w| w.hwnd == hwnd && w.alive()))
}

fn tiling_page(app: &mut App) -> Page {
    let mgr = &app.suite.window_mgr.tiling;
    let selected = target(app).cloned();
    let mut p = Page::new(
        selected.as_ref().map_or_else(
            || "Focus an application before choosing a snap zone".to_string(),
            |w| format!("Snap  ·  {}", w.name),
        ),
        "",
    );
    let mut placements = Vec::new();
    if let Some(target) = selected {
        let active = monitor_handle_for_window(target.hwnd);
        let mut monitors: Vec<_> = app.s.quick.monitors.iter().collect();
        monitors.sort_by_key(|m| {
            let r = m.bounds;
            monitor_handle_at_point(
                r.left + (r.right - r.left) / 2,
                r.top + (r.bottom - r.top) / 2,
            ) != active
        });
        for m in monitors {
            let monitor = MonitorCanvas::from_monitor(m);
            for zone in mgr.resolve_zones_for(&monitor, None) {
                p.row(
                    1000 + placements.len() as u32,
                    &zone.label,
                    format!("{} · {}", m.name, zone.dimension_badge),
                );
                placements.push(Placement {
                    target: target.clone(),
                    monitor: monitor.clone(),
                    zone,
                });
            }
        }
    }
    app.actions.windows.placements = placements;
    for (i, preset) in LayoutPreset::ALL.iter().enumerate() {
        p.row(
            i as u32,
            format!("Layout · {}", preset.display_name()),
            if mgr.active_layout_id == preset.id() {
                "Selected"
            } else {
                "Show snap zones for this layout"
            },
        );
    }
    for (i, profile) in mgr.store.profiles.iter().take(900).enumerate() {
        p.confirm(
            100 + i as u32,
            format!("Apply {}", profile.name),
            "May change window positions, audio, displays, widgets, home and gaming settings",
        );
    }
    p
}

fn reset_cursor(app: &mut App) {
    if let Some(d) = &mut app.s.suite_ui.detail {
        d.selected = 0;
        d.input.clear();
    }
}

/// The preset tiles and the full profile list share the same confirmation.
pub(crate) fn workspace(app: &mut App, idx: u8) -> ::windows::core::Result<()> {
    app.run_suite_feature(F04WindowTiling)?;
    let Some(name) = ["coding", "design", "focus", "gaming"]
        .get(idx as usize)
        .copied()
    else {
        return Ok(());
    };
    if let Some(view) = app
        .s
        .suite_ui
        .detail
        .as_mut()
        .filter(|view| view.id == F04WindowTiling)
    {
        let row = app
            .suite
            .window_mgr
            .tiling
            .store
            .profiles
            .iter()
            .position(|profile| profile.id.eq_ignore_ascii_case(name))
            .and_then(|i| {
                view.page
                    .rows
                    .iter()
                    .position(|row| row.confirm && row.key == 100 + i as u32)
            });
        if let Some(index) = row {
            view.selected = index;
            view.pending = Some(index);
        }
        app.v.draw(&app.s)?;
    }
    Ok(())
}

pub(crate) fn run(app: &mut App, id: FeatureId, key: u32, input: &str) -> Result<String, String> {
    if app.s.demo || !app.suite.config.is_enabled(id) {
        return Err("Enable this feature in Overview".into());
    }
    match id {
        F04WindowTiling if key >= 1000 => {
            let item = app
                .actions
                .windows
                .placements
                .get((key - 1000) as usize)
                .ok_or("Refresh snap zones")?;
            if !item.target.alive() {
                return Err("That window closed before it could be moved".into());
            }
            let displays = crate::screens::discover();
            let current = displays
                .iter()
                .find(|m| m.id == item.monitor.monitor_id)
                .map(MonitorCanvas::from_monitor);
            if current
                .is_none_or(|m| m.work_area != item.monitor.work_area || m.dpi != item.monitor.dpi)
            {
                return Err("Display changed · choose the zone again".into());
            }
            if !tiling::snap_window_to_zone(item.target.hwnd, &item.zone, item.monitor.dpi)
                .succeeded
            {
                return Err("Window size or position could not be verified".into());
            }
            Ok(format!("Placed in {}", item.zone.label))
        }
        F04WindowTiling if key >= 100 => {
            let name = app
                .suite
                .window_mgr
                .tiling
                .store
                .profiles
                .get((key - 100) as usize)
                .ok_or("Unknown profile")?
                .id
                .clone();
            match app
                .suite
                .dispatch(&SuiteAction::ApplyWorkspaceProfile { profile: name })
            {
                ActionOutcome::Handled { message, .. } => Ok(message),
                ActionOutcome::Rejected { reason, .. } => Err(reason),
                _ => Err("Profile not applied".into()),
            }
        }
        F04WindowTiling => {
            let preset = LayoutPreset::ALL
                .get(key as usize)
                .ok_or("Unknown layout")?;
            let layout = app
                .suite
                .window_mgr
                .tiling
                .set_active_layout(preset.id())
                .map_err(|e| e.to_string())?;
            reset_cursor(app);
            Ok(format!("{} · choose a snap zone", layout.name))
        }
        F14MultiMonitorDocks | F47TopMenuBar => {
            if id == F14MultiMonitorDocks {
                let mode = &mut app.suite.shell_dock.multi_monitor.mode;
                *mode = match key {
                    0 => MultiMonitorWindowMode::PerMonitorOnly,
                    1 => MultiMonitorWindowMode::MirrorAll,
                    2 => MultiMonitorWindowMode::PrimaryFullSideMinimal,
                    3 => *mode,
                    _ => return Err("Unknown display mode".into()),
                }
            } else {
                let cfg = &mut app.suite.shell_dock.topbar.config;
                match key {
                    0 => cfg.reserve_work_area = !cfg.reserve_work_area,
                    1 => cfg.show_cpu_chip = !cfg.show_cpu_chip,
                    2 => cfg.show_battery = !cfg.show_battery,
                    _ => return Err("Unknown menu option".into()),
                }
            }
            rails::sync(app).map_err(|e| e.to_string())?;
            Ok(
                if id == F14MultiMonitorDocks && app.actions.windows.rails.dock_count() == 0 {
                    "Waiting for a second display".into()
                } else {
                    "Updated connected displays".into()
                },
            )
        }
        F16ExposePro => {
            let desktops = crate::expose::read_virtual_desktops(false);
            let from = desktops.iter().position(|d| d.active).unwrap_or(0);
            app.s.suite_ui.detail = None;
            app.mode(Mode::Bar).map_err(|e| e.to_string())?;
            match key {
                0 => app.open_expose().map_err(|e| e.to_string())?,
                1 => crate::expose::create_virtual_desktop(),
                k if k >= 10 && ((k - 10) as usize) < desktops.len() => {
                    crate::expose::switch_virtual_desktop((k - 10) as isize - from as isize)
                }
                _ => return Err("Desktop unavailable".into()),
            }
            Ok(String::new())
        }
        F17FastAltTab if key == 0 => switcher::toggle(app),
        F17FastAltTab if key >= 100 => {
            let win = app
                .actions
                .windows
                .windows
                .get((key - 100) as usize)
                .filter(|w| w.alive())
                .ok_or("Window closed")?
                .hwnd;
            focus(app, win).map_err(|e| e.to_string())?;
            Ok(String::new())
        }
        F18DockBadges | F31DockStacks => files::run(app, id, key, input),
        _ => Err("Unknown window action".into()),
    }
}

fn focus(app: &mut App, win: HWND) -> ::windows::core::Result<()> {
    app.s.suite_ui.detail = None;
    app.close_expose(false);
    app.mode(Mode::Bar)?;
    shell::activate(win);
    Ok(())
}

/// Called before Glint parks the UI and stops the background timer.
pub(crate) fn suspend(app: &mut App) {
    app.actions.windows.rails = rails::Rails::default();
    app.actions.windows.last_refresh = None;
    switcher::sync(app);
}

pub(crate) fn tick(app: &mut App, now_ms: u64) {
    if app.s.demo {
        return;
    }
    switcher::sync(app);
    if app
        .actions
        .windows
        .last_refresh
        .is_some_and(|last| now_ms >= last && now_ms - last < 750)
    {
        return;
    }
    app.actions.windows.last_refresh = Some(now_ms);
    files::refresh_badges(app, now_ms);
    let counters = (
        app.actions.windows.rails.dock_count(),
        app.actions.windows.rails.top_count(),
    );
    if let Err(e) = rails::sync(app) {
        if app
            .s
            .suite_ui
            .detail
            .as_ref()
            .is_some_and(|d| matches!(d.id, F14MultiMonitorDocks | F47TopMenuBar))
        {
            app.s.suite_ui.status_banner = format!("Couldn't update displays · {e}");
        }
    }
    if counters
        != (
            app.actions.windows.rails.dock_count(),
            app.actions.windows.rails.top_count(),
        )
        && app
            .s
            .suite_ui
            .detail
            .as_ref()
            .is_some_and(|d| matches!(d.id, F14MultiMonitorDocks | F47TopMenuBar))
    {
        app.actions.refresh = true;
    }
}

pub(crate) fn event(app: &mut App, msg: &MSG) -> ::windows::core::Result<bool> {
    if app.s.demo {
        return Ok(false);
    }
    if switcher::event(app, msg)? || rails::event(app, msg)? {
        return Ok(true);
    }
    if msg.message == WM_RBUTTONUP
        && !app.v.tucked
        && !app.hidden
        && app.suite.config.is_enabled(F18DockBadges)
        && unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 }
    {
        let (x, y) = crate::point(msg.lParam);
        let k = app.v.screen.scale;
        if let Action::Dock(i @ 1..) = app.v.hit(x / k, y / k) {
            app.press = None;
            files::jump_to(app, i - 1)?;
            return Ok(true);
        }
    }
    Ok(false)
}
