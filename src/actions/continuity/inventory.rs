use super::{
    finished, open_settings, spawn, F34SmartStartAuditor, F43AppUninstaller, FeatureId, Page,
};
use crate::{
    suite::continuity::{
        app_cleaner::{self, InstalledApp, LeftoverCandidate},
        pocket::format_bytes,
        startup_audit::{self, StartupEntry, StartupSource, StartupState},
    },
    App,
};
use std::thread::JoinHandle;

struct List<T> {
    scan: Option<JoinHandle<Vec<T>>>,
    selected: Option<T>,
    loaded: bool,
    error: Option<String>,
}

impl<T> Default for List<T> {
    fn default() -> Self {
        Self {
            scan: None,
            selected: None,
            loaded: false,
            error: None,
        }
    }
}

impl<T: Send + 'static> List<T> {
    fn start(&mut self, scan: impl FnOnce() -> Vec<T> + Send + 'static) -> Result<(), String> {
        if self.scan.is_some() {
            return Err("Scan already running.".into());
        }
        self.scan = Some(spawn("inventory", scan)?);
        self.error = None;
        self.selected = None;
        Ok(())
    }

    fn poll(&mut self, refresh: &mut bool) -> Option<Vec<T>> {
        let result = finished(&mut self.scan)?;
        *refresh = true;
        match result {
            Ok(items) => {
                self.loaded = true;
                Some(items)
            }
            Err(e) => {
                self.error = Some(e);
                None
            }
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    startup: List<StartupEntry>,
    apps: List<InstalledApp>,
    folders: Option<Vec<LeftoverCandidate>>,
    finding: Option<JoinHandle<Vec<LeftoverCandidate>>>,
}

pub(super) fn tick(app: &mut App, now_ms: u64) {
    let state = &mut app.actions.continuity.inventory;
    let domain = &mut app.suite.continuity;
    if !app.suite.config.is_enabled(F34SmartStartAuditor) {
        state.startup = List::default();
    } else if let Some(items) = state.startup.poll(&mut app.actions.refresh) {
        domain.startup_audit.ingest_snapshot(items, now_ms);
    }
    if !app.suite.config.is_enabled(F43AppUninstaller) {
        state.apps = List::default();
        state.finding = None;
        state.folders = None;
    } else {
        if let Some(items) = state.apps.poll(&mut app.actions.refresh) {
            domain.app_cleaner.set_installed_apps(items);
        }
        if let Some(result) = finished(&mut state.finding) {
            app.actions.refresh = true;
            match result {
                Ok(found) => state.folders = Some(found),
                Err(error) => state.apps.error = Some(error),
            }
        }
    }
}

const RESCAN: u32 = 1;
const BACK: u32 = 2;
const SETTINGS: u32 = 3;
const TOGGLE: u32 = 4;
const FOLDERS: u32 = 5;
const ACKNOWLEDGE: u32 = 6;
const ITEM: u32 = 100;

fn scan_startup() -> Vec<StartupEntry> {
    startup_audit::enumerate_startup_entries_live(true)
}

fn scan_apps() -> Vec<InstalledApp> {
    app_cleaner::enumerate_installed_apps_live(true)
}

pub(super) fn page(app: &mut App, id: FeatureId, input: &str) -> Page {
    let state = &mut app.actions.continuity.inventory;
    let domain = &app.suite.continuity;
    let query = input.trim().to_lowercase();
    if id == F34SmartStartAuditor {
        let list = &mut state.startup;
        if !list.loaded && list.scan.is_none() && list.error.is_none() {
            list.error = list.start(scan_startup).err();
        }
        if list.scan.is_some() {
            return Page::new("Reading startup folders, Run keys and scheduled tasks…", "");
        }
        if let Some(item) = list.selected.as_ref() {
            let mut page = Page::new(
                format!("{} · {} · {:?}", item.name, item.source.label(), item.state),
                "",
            );
            page.row(
                BACK,
                "Back to startup entries",
                format!(
                    "{} · Estimated {} ms, {} MB",
                    item.impact.impact.label(),
                    item.impact.estimated_delay_ms,
                    item.impact.estimated_ram_mb
                ),
            );
            if item.source == StartupSource::HkcuRun && item.state != StartupState::Delayed60s {
                let verb = if item.state == StartupState::Disabled {
                    "Restore"
                } else {
                    "Disable"
                };
                page.confirm(
                    TOGGLE,
                    format!("{verb} {} at sign-in", item.name),
                    "Current user only · Undo here after restart · Original Run entry stays intact",
                );
            }
            page.row(
                SETTINGS,
                "Open Windows Startup Apps",
                "Review startup permissions in Windows",
            );
            if domain
                .startup_audit
                .pending_alerts()
                .iter()
                .any(|a| a.entry.id == item.id)
            {
                page.row(
                    ACKNOWLEDGE,
                    "Dismiss new startup alert",
                    "Leave the startup setting unchanged",
                );
            }
            // Never display full command lines. They can include access tokens.
            if let Some(path) = &item.executable_path {
                page.row(7, "Startup target", path.to_string_lossy());
            }
            for reason in &item.impact.reasons {
                page.row(
                    8,
                    reason,
                    "Impact is estimated from application and startup metadata",
                );
            }
            return page;
        }
        let items = domain.startup_audit.entries();
        let mut page = Page::new(
            list.error.clone().unwrap_or_else(|| {
                format!(
                    "{} entries · {} high impact · Estimates only",
                    items.len(),
                    domain.startup_audit.high_impact_count()
                )
            }),
            "Filter by startup name or source",
        );
        page.row(
            RESCAN,
            "Rescan startup entries",
            "Run keys, startup folders and scheduled tasks",
        );
        page.row(
            SETTINGS,
            "Open Windows Startup Apps",
            "Manage other Windows startup entries",
        );
        let alerts = domain.startup_audit.pending_alerts();
        for (i, item) in items.iter().enumerate() {
            if matches_query(&query, &item.name, item.source.label()) {
                let name = if alerts.iter().any(|a| a.entry.id == item.id) {
                    format!("New · {}", item.name)
                } else {
                    item.name.clone()
                };
                page.row(
                    ITEM + i as u32,
                    name,
                    format!(
                        "{} · {:?} · {} · ~{} ms",
                        item.source.label(),
                        item.state,
                        item.impact.impact.label(),
                        item.impact.estimated_delay_ms
                    ),
                );
            }
        }
        return page;
    }
    let list = &mut state.apps;
    if !list.loaded && list.scan.is_none() && list.error.is_none() {
        list.error = list.start(scan_apps).err();
    }
    if list.scan.is_some() {
        return Page::new("Reading installed desktop apps and Store packages…", "");
    }
    if let Some(item) = list.selected.as_ref() {
        let mut page = Page::new(format!("{} · {}", item.display_name, identity(item)), "");
        page.row(
            BACK,
            "Back to installed apps",
            "No files selected for removal",
        );
        if app_cleaner::is_protected_app(item) {
            page.row(
                7,
                "Protected application",
                "No cleanup or uninstall action available here",
            );
            return page;
        }
        page.confirm(
            SETTINGS,
            "Continue to Windows Installed apps",
            format!("Find {} and confirm removal in Windows", item.display_name),
        );
        if state.finding.is_some() {
            page.row(
                7,
                "Checking local and roaming AppData…",
                "Folder names and sizes only",
            );
        } else if let Some(found) = &state.folders {
            page.row(
                FOLDERS,
                format!("{} possible data folders · Rescan", found.len()),
                "Name matches may be shared with other apps. Glint leaves them in place.",
            );
            for (i, folder) in found.iter().enumerate() {
                page.row(
                    ITEM + i as u32,
                    folder.path.to_string_lossy(),
                    format!(
                        "{} · {} files · Inspect in Explorer",
                        format_bytes(folder.size_bytes),
                        folder.file_count
                    ),
                );
            }
        } else {
            page.row(
                FOLDERS,
                "Review possible AppData folders",
                list.error
                    .as_deref()
                    .unwrap_or("Read-only scan · No folders are deleted or moved"),
            );
        }
        if let Some(path) = &item.install_location {
            page.row(7, "Reported installation folder", path.to_string_lossy());
        }
        return page;
    }
    let items = domain.app_cleaner.installed_apps();
    let mut page = Page::new(
        list.error.clone().unwrap_or_else(|| {
            format!(
                "{} apps · Choose one to review. Only Windows can remove it.",
                items.len()
            )
        }),
        "Filter by app or publisher",
    );
    page.row(
        RESCAN,
        "Rescan installed apps",
        "Check for changes after using Windows Settings",
    );
    for (i, item) in items.iter().enumerate() {
        if matches_query(&query, &item.display_name, &item.publisher) {
            page.row(ITEM + i as u32, &item.display_name, identity(item));
        }
    }
    page
}

fn matches_query(query: &str, name: &str, source: &str) -> bool {
    query.is_empty() || name.to_lowercase().contains(query) || source.to_lowercase().contains(query)
}

fn identity(item: &InstalledApp) -> String {
    let publisher = if item.publisher.is_empty() {
        "Publisher unknown"
    } else {
        &item.publisher
    };
    let mut fields = vec![publisher.to_owned(), item.source.label().into()];
    if !item.version.is_empty() {
        fields.push(item.version.clone());
    }
    if item.estimated_size_bytes > 0 {
        fields.push(format!("~{}", format_bytes(item.estimated_size_bytes)));
    }
    fields.join(" · ")
}

pub(super) fn run(app: &mut App, id: FeatureId, key: u32) -> Result<String, String> {
    let state = &mut app.actions.continuity.inventory;
    let domain = &mut app.suite.continuity;
    let stale = "Selection changed. Rescan and select again.";
    if id == F34SmartStartAuditor {
        let audit = &mut domain.startup_audit;
        let list = &mut state.startup;
        match key {
            RESCAN => {
                list.start(scan_startup)?;
                return Ok("Scanning…".into());
            }
            BACK => list.selected = None,
            SETTINGS => return open_settings("ms-settings:startupapps", "Startup Apps"),
            TOGGLE => {
                let entry = list.selected.as_ref().ok_or(stale)?;
                if !audit.entries().contains(entry) {
                    return Err(stale.into());
                }
                let target = if entry.state == StartupState::Disabled {
                    StartupState::Enabled
                } else {
                    StartupState::Disabled
                };
                let updated = audit.set_entry_state(&entry.id, target, true)?;
                list.selected = Some(updated);
                return Ok(format!("Verified {target:?} for the next sign-in."));
            }
            ACKNOWLEDGE => {
                let entry = list.selected.as_ref().ok_or(stale)?;
                let id = audit
                    .pending_alerts()
                    .iter()
                    .find(|a| a.entry.id == entry.id)
                    .ok_or(stale)?
                    .id
                    .clone();
                audit.resolve_alert(&id, true, false)?;
                return Ok("Alert dismissed.".into());
            }
            7 | 8 => return Ok("Estimates are based on the detected startup target.".into()),
            ITEM.. => {
                list.selected = Some(
                    audit
                        .entries()
                        .get((key - ITEM) as usize)
                        .ok_or(stale)?
                        .clone(),
                );
            }
            _ => return Err(stale.into()),
        }
        return Ok(String::new());
    }
    let list = &mut state.apps;
    if matches!(key, RESCAN | BACK) {
        state.finding = None;
        state.folders = None;
        list.selected = None;
        if key == RESCAN {
            list.start(scan_apps)?;
        }
        return Ok(String::new());
    }
    if list.selected.is_none() && key >= ITEM {
        list.selected = Some(
            domain
                .app_cleaner
                .installed_apps()
                .get((key - ITEM) as usize)
                .ok_or(stale)?
                .clone(),
        );
        return Ok(String::new());
    }
    let item = list.selected.as_ref().ok_or(stale)?;
    if app_cleaner::is_protected_app(item) || !domain.app_cleaner.installed_apps().contains(item) {
        return Err("Protected or unavailable application.".into());
    }
    match key {
        SETTINGS => open_settings("ms-settings:appsfeatures", "Installed apps"),
        FOLDERS if state.finding.is_none() => {
            let item = item.clone();
            state.finding = Some(spawn("app-data-review", move || {
                let mut plan = app_cleaner::discover_leftovers_in_roots(
                    &item,
                    &app_cleaner::user_appdata_roots(),
                );
                for candidate in &mut plan.leftovers {
                    candidate.selected = false;
                }
                plan.leftovers
            })?);
            Ok("Reviewing folder names and sizes…".into())
        }
        7 => Ok(identity(item)),
        ITEM.. => {
            let folder = state
                .folders
                .as_ref()
                .and_then(|v| v.get((key - ITEM) as usize))
                .ok_or(stale)?;
            let path = &folder.path;
            if path.is_absolute()
                && path.is_dir()
                && !app_cleaner::is_protected_path(path)
                && crate::shell::launch(&path.to_string_lossy())
            {
                Ok("Opened folder for inspection.".into())
            } else {
                Err("Folder unavailable.".into())
            }
        }
        _ => Err(stale.into()),
    }
}
