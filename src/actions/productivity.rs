//! Studio pages that share the live productivity controllers, desktop cards and Today list.
use super::Page;
use crate::{
    shell,
    suite::{
        productivity::{
            calendar_sync::{now_epoch_secs, CalendarSyncManager},
            focus_v2::FocusAnalyticsStore,
            tasks_v2::TodayTasksManager,
        },
        FeatureId::{self, *},
    },
    App,
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
mod agenda;
mod cards;
mod lights;
mod sessions;
mod settings;
mod solar;
pub(crate) use cards::studio_click;

#[derive(Default)]
pub(crate) struct State {
    loaded: bool,
    load_errors: BTreeMap<FeatureId, String>,
    task_id: Option<String>,
    reminders: usize,
    feeds: agenda::Feeds,
    cards: cards::Board,
    light: lights::Lights,
    wallpaper: solar::Sun,
    preview: Option<crate::suite::productivity::profile_sync::GlintProfileSnapshot>,
    last_shield_check: u64,
}
type Reply = Result<String, String>;

fn error(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn path(input: &str, ext: &str) -> Result<PathBuf, String> {
    let path = Path::new(input.trim().trim_matches('"'));
    if !path.is_absolute()
        || path.to_string_lossy().starts_with(r"\\")
        || !path
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case(ext))
    {
        return Err(format!("Enter a local absolute .{ext} path"));
    }
    Ok(path.to_owned())
}
fn read_text(p: &Path, max: u64) -> Reply {
    use std::io::Read;
    let file = std::fs::File::open(p).map_err(error)?;
    let mut raw = String::new();
    file.take(max + 1).read_to_string(&mut raw).map_err(error)?;
    if raw.len() as u64 > max {
        return Err("File is too large".into());
    }
    Ok(raw)
}

fn load(app: &mut App) {
    let state = &mut app.actions.productivity;
    if state.loaded || app.s.demo {
        return;
    }
    state.loaded = true;
    let prod = &mut app.suite.productivity;
    let config = &app.suite.config;
    let file = TodayTasksManager::default_path();
    if file.exists() {
        match TodayTasksManager::load_from(&file) {
            Ok(manager) => prod.tasks = manager,
            Err(e) => {
                state.load_errors.insert(F27TodayTasksPro, error(e));
            }
        }
    }
    prod.tasks.enabled = config.is_enabled(F27TodayTasksPro);
    if prod.tasks.enabled && !state.load_errors.contains_key(&F27TodayTasksPro) {
        // A pre-upgrade plain-text list must not discard previously saved annotations.
        if agenda::merge_today(&mut prod.tasks, &app.s.tasks, false, now_epoch_secs()) {
            if let Err(e) = prod.tasks.save_to(&file) {
                state.load_errors.insert(F27TodayTasksPro, error(e));
            }
        }
        app.s.tasks = agenda::titles(&prod.tasks);
    }
    state.reminders = agenda::reminders(&prod.tasks);
    let file = CalendarSyncManager::cache_path();
    if file.exists() {
        match CalendarSyncManager::load_cache_from(&file) {
            Ok(manager) => prod.calendar = manager,
            Err(e) => {
                state.load_errors.insert(F23CalendarSync, error(e));
            }
        }
    }
    prod.calendar.enabled = config.is_enabled(F23CalendarSync);
    let file = FocusAnalyticsStore::default_path();
    if file.exists() {
        match FocusAnalyticsStore::load_from(&file) {
            Ok(log) => prod.focus.analytics = log,
            Err(e) => {
                state.load_errors.insert(F25FocusStudio, error(e));
            }
        }
    }
    prod.focus.enabled = config.is_enabled(F25FocusStudio);
    if let Err(e) = cards::load(app) {
        app.actions
            .productivity
            .load_errors
            .insert(F07WidgetEngine, e);
    }
    if let Err(e) = lights::load(app) {
        app.actions
            .productivity
            .load_errors
            .insert(F46SmartHomeControls, e);
    }
}
pub(crate) fn page(app: &mut App, id: FeatureId, input: &str) -> Page {
    load(app);
    if let Some(err) = app.actions.productivity.load_errors.get(&id) {
        return Page::new(format!("Saved data unavailable · {err}"), "");
    }
    match id {
        F07WidgetEngine | F24WidgetMarketplace => cards::page(app, id, input),
        F23CalendarSync => agenda::events(app),
        F25FocusStudio => sessions::focus(app),
        F27TodayTasksPro => agenda::tasks(app),
        F28ActivityMonitorPro => sessions::activity(app, input),
        F29ProfileSync => settings::page(app),
        F40WallpaperReactive => solar::page(app),
        F46SmartHomeControls => lights::page(app),
        _ => Page::new("Choose a productivity tool", ""),
    }
}
pub(crate) fn run(app: &mut App, id: FeatureId, key: u32, input: &str) -> Reply {
    if app.s.demo || !app.suite.config.is_enabled(id) {
        return Err("Enable this feature first".into());
    }
    load(app);
    if let Some(e) = app.actions.productivity.load_errors.get(&id) {
        return Err(e.to_owned());
    }
    let input = input.trim();
    match id {
        F07WidgetEngine | F24WidgetMarketplace => cards::run(app, id, key, input),
        F23CalendarSync => agenda::calendar_action(app, key, input),
        F25FocusStudio => sessions::focus_action(app, key, input),
        F27TodayTasksPro => agenda::task_action(app, key, input),
        F28ActivityMonitorPro => sessions::activity_action(app, key),
        F29ProfileSync => settings::run(app, key, input),
        F40WallpaperReactive => solar::run(app, key, input),
        F46SmartHomeControls => lights::run(app, key, input),
        _ => Err("Unknown productivity tool".into()),
    }
}

pub(crate) fn today_changed(app: &mut App) {
    if app.s.demo || !app.suite.config.is_enabled(F27TodayTasksPro) {
        return;
    }
    // At startup the Today list may already contain the edit that triggered this hook.
    let current = app.s.tasks.clone();
    load(app);
    if app
        .actions
        .productivity
        .load_errors
        .contains_key(&F27TodayTasksPro)
    {
        app.s.tasks = current;
        return;
    }
    let tasks = &mut app.suite.productivity.tasks;
    agenda::merge_today(tasks, &current, true, now_epoch_secs());
    app.s.tasks = agenda::titles(tasks);
    if let Err(e) = tasks.save_to(&TodayTasksManager::default_path()) {
        app.s.suite_ui.status_banner = error(e);
    }
}

pub(crate) fn tick(app: &mut App, now_ms: u64) {
    if app.s.demo {
        return;
    }
    load(app);
    sessions::tick(app, now_ms);
    agenda::tick(app, now_ms);
    cards::tick(app, now_ms);
    solar::tick(app, now_ms);
    lights::tick(app);
}
