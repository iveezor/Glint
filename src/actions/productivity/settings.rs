use super::*;
use crate::{
    suite::productivity::profile_sync::{
        default_profiles_dir, normalize_path_for_export, DockProfileConfig, GlintProfileSnapshot,
        PathEnvironment, PinnedAppEntry, WidgetPlacementSnapshot,
    },
    theme_studio::save_active_theme,
    widgets::CORE_MASK,
};

fn capture(app: &App) -> GlintProfileSnapshot {
    let env = PathEnvironment::from_system();
    let theme = app.suite.theme_studio.active().clone();
    let dock = DockProfileConfig {
        dock_scale: theme.tokens.optics.dock_scale,
        dock_spacing: theme.tokens.optics.dock_spacing,
        pinned_apps: app
            .s
            .dock
            .iter()
            .filter_map(|i| app.s.apps.get(*i))
            .map(|it| PinnedAppEntry {
                name: it.name.clone(),
                path: normalize_path_for_export(&it.path, None, &env),
            })
            .collect(),
        ..Default::default()
    };
    let widgets = (0..24)
        .filter(|i| app.s.widgets.enabled & (1 << i) != 0)
        .map(|i| WidgetPlacementSnapshot {
            widget_id: format!("core-{i}"),
            column: 0,
            row: 0,
            stack_group: None,
            workspace_profile: None,
        })
        .collect();
    GlintProfileSnapshot {
        profile_name: format!("Glint · {}", theme.name),
        exported_epoch_s: now_epoch_secs(),
        theme,
        dock,
        widgets,
        ..Default::default()
    }
}
fn resolve(app: &App, snap: &GlintProfileSnapshot) -> Vec<usize> {
    let mut pins = Vec::new();
    for pin in &snap.dock.pinned_apps {
        if let Some(i) = app
            .s
            .apps
            .iter()
            .position(|x| x.path.eq_ignore_ascii_case(&pin.path.portable))
            .or_else(|| {
                app.s
                    .apps
                    .iter()
                    .position(|x| x.name.eq_ignore_ascii_case(&pin.name))
            })
        {
            if !pins.contains(&i) {
                pins.push(i)
            }
        }
    }
    pins
}
fn classic(snap: &GlintProfileSnapshot) -> u32 {
    snap.widgets
        .iter()
        .filter_map(|w| w.widget_id.strip_prefix("core-")?.parse::<u32>().ok())
        .filter(|i| *i < 24)
        .fold(0, |m, i| m | (1 << i))
}
fn backup() -> PathBuf {
    default_profiles_dir().join("before-restore.glintprofile")
}
pub(super) fn page(app: &App) -> Page {
    let mut p = Page::new(
        "Portable theme, dock pins and built-in desktop widgets",
        "Absolute .glintprofile path · blank for local backup",
    );
    p.row(
        1,
        "Save a new profile",
        "Save in a synced folder to share across your PCs",
    );
    p.row(
        2,
        "Preview profile",
        "Find installed apps and show any missing pins",
    );
    if let Some(s) = &app.actions.productivity.preview {
        let pins = resolve(app, s);
        let names = pins
            .iter()
            .map(|&i| app.s.apps[i].name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        p.confirm(
            3,
            format!(
                "Apply {} · {} pins · {} widgets",
                s.theme.name,
                pins.len(),
                classic(s).count_ones()
            ),
            format!(
                "{} missing · {}",
                s.dock.pinned_apps.len() - pins.len(),
                names
            ),
        );
        p.row(4, "Discard preview", "Keep current settings");
    }
    if backup().exists() {
        p.row(
            5,
            "Preview previous settings",
            "Restore point created before the last import",
        );
    }
    p
}

fn persist(s: &GlintProfileSnapshot, names: &[String]) -> Result<(), String> {
    save_active_theme(&s.theme).map_err(error)?;
    if !shell::save("dock.txt", names) || !shell::save("widgets.txt", &[classic(s).to_string()]) {
        return Err("Could not write dock or widget preferences".into());
    }
    Ok(())
}
fn apply(app: &mut App, snap: GlintProfileSnapshot) -> Reply {
    snap.validate().map_err(error)?;
    let pins = resolve(app, &snap);
    if pins.len() > 9 {
        return Err("A maximum of nine pins can be restored".into());
    }
    if pins.is_empty() && !snap.dock.pinned_apps.is_empty() {
        return Err("None of these apps are installed".into());
    }
    let mask = classic(&snap) | (app.s.widgets.enabled & !CORE_MASK);
    if mask.count_ones() > 6 {
        return Err("Hide some Studio widgets before importing".into());
    }
    let previous = capture(app);
    previous.export_to_file(&backup()).map_err(error)?;
    let names: Vec<_> = pins.iter().map(|i| app.s.apps[*i].name.clone()).collect();
    if let Err(e) = persist(&snap, &names) {
        let old = previous
            .dock
            .pinned_apps
            .iter()
            .map(|p| p.name.clone())
            .collect::<Vec<_>>();
        if let Err(undo) = persist(&previous, &old) {
            return Err(format!("{e} · Restore failed · {undo}"));
        }
        return Err(e);
    }
    app.suite
        .theme_studio
        .apply_theme(snap.theme.clone())
        .map_err(error)?;
    app.s.remember_dock();
    app.s.dock = pins;
    app.s.regroup();
    let pins = &app.s.dock;
    app.s.groups.sort_by_key(|g| {
        g.catalog()
            .and_then(|i| pins.iter().position(|x| *x == i))
            .unwrap_or(usize::MAX)
    });
    app.s.widgets.enabled = mask;
    app.widgets.sync(app.v.hwnd, &app.v.scene, &app.s, mask);
    app.arrange_icons();
    app.suite.productivity.profile_sync.active_snapshot = snap;
    app.actions.productivity.preview = None;
    app.reconcile_windows().map_err(error)?;
    Ok("Applied profile · previous settings saved".into())
}
pub(super) fn run(app: &mut App, key: u32, input: &str) -> Reply {
    match key {
        1 | 2 | 5 => {
            let file = if key == 5 {
                backup()
            } else if input.is_empty() {
                default_profiles_dir().join("my-desktop.glintprofile")
            } else {
                path(input, "glintprofile")?
            };
            if key == 1 {
                if file.exists() {
                    return Err("File exists. Choose a new name.".into());
                }
                let s = capture(app);
                s.export_to_file(&file).map_err(error)?;
                return Ok(format!("Saved {}", file.display()));
            }
            let mut snap = GlintProfileSnapshot::import_from_file(&file).map_err(error)?;
            snap.resolve_paths(&PathEnvironment::from_system(), |p| {
                app.s.apps.iter().any(|it| it.path.eq_ignore_ascii_case(p))
            });
            app.actions.productivity.preview = Some(snap);
            Ok("Review the proposed changes before applying".into())
        }
        3 => apply(
            app,
            app.actions
                .productivity
                .preview
                .clone()
                .ok_or("Preview first")?,
        ),
        4 => {
            app.actions.productivity.preview = None;
            Ok("Kept current desktop".into())
        }
        _ => Err("Select a profile action".into()),
    }
}
