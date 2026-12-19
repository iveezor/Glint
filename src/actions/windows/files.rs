//! Studio list models for folder stacks and native Recent destinations.
use super::{reset_cursor, App, F18DockBadges, F31DockStacks, FeatureId, Page};
use crate::{
    shell,
    suite::shell_dock::{
        badges::{BadgeKind, TaskbarProgressState},
        stacks::{DockStack, StackSortOrder, StackSource},
    },
};
use ::windows::{
    core::HSTRING,
    Win32::{
        System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER},
        UI::Shell::{
            ApplicationDocumentLists, Common::IObjectArray, IApplicationDocumentLists, IShellItem,
            ADLT_RECENT, SIGDN_FILESYSPATH,
        },
    },
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(super) struct Files {
    current: Option<DockStack>,
    sort: StackSortOrder,
    choices: Vec<(String, String)>,
    selected: Option<(String, String)>,
    recent: Vec<PathBuf>,
    counts: BTreeMap<String, u32>,
    progress: BTreeMap<String, u8>,
}

const FOLDERS: [(&str, &str); 4] = [
    ("downloads", "Downloads"),
    ("desktop", "Desktop"),
    ("documents", "Documents"),
    ("screenshots", "Screenshots"),
];

fn folder(path: PathBuf, sort: StackSortOrder) -> Result<DockStack, String> {
    if !path.is_absolute() || std::fs::read_dir(&path).is_err() {
        return Err("Folder unavailable · choose a readable local folder".into());
    }
    let mut stack = DockStack::folder("browse", path.display().to_string(), path);
    stack.sort_order = sort;
    stack.refresh();
    Ok(stack)
}

fn path_row(p: &mut Page, key: u32, name: &str, path: &Path, detail: &str) {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if path.is_dir()
        || matches!(
            ext.as_str(),
            "txt"
                | "md"
                | "pdf"
                | "png"
                | "jpg"
                | "jpeg"
                | "gif"
                | "webp"
                | "bmp"
                | "mp3"
                | "wav"
                | "mp4"
                | "mkv"
                | "docx"
                | "pptx"
                | "xlsx"
                | "csv"
        )
    {
        p.row(key, name, detail);
    } else {
        p.confirm(key, format!("Open {name}"), path.display().to_string());
    }
}

fn stack_page(files: &Files, input: &str) -> Page {
    let mut p = Page::new(
        files
            .current
            .as_ref()
            .map_or("Browse a folder stack", |s| &s.title),
        "Filter by name or enter a folder path",
    );
    let term = input.trim().to_lowercase();
    if Path::new(input.trim()).is_absolute() {
        p.row(1, "Browse folder", input.trim());
        return p;
    }
    if let Some(stack) = &files.current {
        if term.is_empty() {
            p.row(
                2,
                "All stacks",
                "Downloads · Desktop · Documents · Screenshots",
            );
            p.row(
                3,
                "Refresh folder",
                format!("{} items", stack.entries.len()),
            );
            p.row(
                4,
                match files.sort {
                    StackSortOrder::NewestFirst => "Sort by name",
                    StackSortOrder::NameAsc => "Sort by size",
                    StackSortOrder::SizeDesc => "Sort by newest",
                },
                "Change the order of this list",
            );
            p.row(5, "Open in Explorer", &stack.title);
            if let StackSource::Folder { path } = &stack.source {
                if let Some(parent) = path.parent() {
                    p.row(6, "Parent folder", parent.display().to_string())
                }
            }
        }
        for (i, entry) in stack
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.name.to_lowercase().contains(&term))
        {
            let detail = if entry.is_dir {
                "Browse folder".into()
            } else {
                format!("{:?} · {} KB", entry.kind, entry.size_bytes.div_ceil(1024))
            };
            path_row(&mut p, 100 + i as u32, &entry.name, &entry.path, &detail);
        }
    } else {
        for (i, (_, label)) in FOLDERS
            .iter()
            .enumerate()
            .filter(|(_, (_, name))| name.to_lowercase().contains(&term))
        {
            p.row(10 + i as u32, *label, "Browse files and subfolders");
        }
    }
    p
}

fn content_path(path: &Path) -> bool {
    // Resolve only concrete local paths. Never replay shell verbs, command
    // lines or an embedded task's optional arguments from a jump list.
    let mut components = path.components();
    let Some(std::path::Component::Prefix(prefix)) = components.next() else {
        return false;
    };
    matches!(prefix.kind(), std::path::Prefix::Disk(_)) && path.has_root()
}

fn native_recent(id: &str) -> Vec<PathBuf> {
    let mut items = Vec::new();
    unsafe {
        let Ok(lists) = CoCreateInstance::<_, IApplicationDocumentLists>(
            &ApplicationDocumentLists,
            None,
            CLSCTX_INPROC_SERVER,
        ) else {
            return items;
        };
        if lists.SetAppID(&HSTRING::from(id)).is_err() {
            return items;
        }
        let Ok(list) = lists.GetList::<IObjectArray>(ADLT_RECENT, 12) else {
            return items;
        };
        for i in 0..list.GetCount().unwrap_or(0).min(12) {
            let Ok(item) = list.GetAt::<IShellItem>(i) else {
                continue;
            };
            let Ok(ptr) = item.GetDisplayName(SIGDN_FILESYSPATH) else {
                continue;
            };
            let name = ptr.to_string();
            CoTaskMemFree(Some(ptr.0.cast()));
            if let Ok(name) = name {
                let path = PathBuf::from(name);
                if content_path(&path) {
                    items.push(path)
                }
            }
        }
    }
    items
}

fn select_app(app: &mut App, name: String, path: String) {
    let id = path.strip_prefix("shell:AppsFolder\\").unwrap_or(&path);
    let mut recent = native_recent(id);
    if recent.is_empty() {
        let store = &mut app.suite.shell_dock.badges.jump_lists;
        let menu = store.build_menu(id, &name, false, false, None, None);
        recent = menu
            .pinned_destinations
            .into_iter()
            .chain(menu.recent_destinations)
            .filter(|e| e.arguments.is_empty())
            .map(|e| PathBuf::from(e.path))
            .filter(|p| content_path(p))
            .collect();
    }
    let files = &mut app.actions.windows.files;
    files.selected = Some((name, path));
    files.recent = recent;
}

pub(super) fn jump_to(app: &mut App, index: usize) -> ::windows::core::Result<()> {
    let Some(g) = app.s.groups.get(index) else {
        return Ok(());
    };
    let it = g.item(&app.s);
    select_app(app, it.name.clone(), it.path.clone());
    app.run_suite_feature(F18DockBadges)
}

pub(super) fn page(app: &mut App, id: FeatureId, input: &str) -> Page {
    let files = &mut app.actions.windows.files;
    if id == F31DockStacks {
        if app.s.suite_ui.detail.is_none() && files.current.is_none() {
            files.current =
                DockStack::known_folder_path("downloads").and_then(|p| folder(p, files.sort).ok());
        }
        return stack_page(files, input);
    }
    let term = input.trim().to_lowercase();
    if let Some((name, path)) = &files.selected {
        let mut p = Page::new(
            format!("{} · {} recent items", name, files.recent.len()),
            "Filter recent destinations",
        );
        if term.is_empty() {
            p.row(1, "All dock apps", "View another jump list");
            p.row(2, "Refresh recent items", "Read Windows destinations");
            if !path.is_empty() {
                p.row(
                    3,
                    format!("Open {name}"),
                    "Use the registered launch target",
                );
            }
        }
        for (i, path) in files
            .recent
            .iter()
            .enumerate()
            .filter(|(_, path)| path.to_string_lossy().to_lowercase().contains(&term))
        {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            path_row(
                &mut p,
                100 + i as u32,
                &name,
                path,
                &path.display().to_string(),
            );
        }
        return p;
    }
    let mut p = Page::new(
        "Window title counts and progress · Shift + right-click a dock app for recents",
        "Filter dock apps",
    );
    files.choices.clear();
    for group in &app.s.groups {
        let app = group.item(&app.s);
        if !app.name.to_lowercase().contains(&term) {
            continue;
        }
        p.row(
            100 + files.choices.len() as u32,
            &app.name,
            "View native jump list",
        );
        files.choices.push((app.name.clone(), app.path.clone()));
    }
    p
}

fn open(app: &mut App, path: &Path) -> Result<String, String> {
    if !path.exists() {
        return Err("This item moved or was deleted · refresh the list".into());
    }
    let path = path.to_str().ok_or("The path is not valid Unicode")?;
    if !shell::launch(path) {
        return Err("Windows could not open this item".into());
    }
    app.s.suite_ui.detail = None;
    app.mode(crate::model::Mode::Bar)
        .map_err(|e| e.to_string())?;
    Ok(String::new())
}

pub(super) fn run(app: &mut App, id: FeatureId, key: u32, input: &str) -> Result<String, String> {
    let files = &mut app.actions.windows.files;
    if id == F31DockStacks {
        let dir = files.current.as_ref().and_then(|s| match &s.source {
            StackSource::Folder { path } => Some(path.clone()),
            _ => None,
        });
        let path = match key {
            1 => PathBuf::from(input.trim()),
            2 => {
                files.current = None;
                reset_cursor(app);
                return Ok(String::new());
            }
            3 | 4 => {
                if key == 4 {
                    files.sort = match files.sort {
                        StackSortOrder::NewestFirst => StackSortOrder::NameAsc,
                        StackSortOrder::NameAsc => StackSortOrder::SizeDesc,
                        StackSortOrder::SizeDesc => StackSortOrder::NewestFirst,
                    }
                }
                dir.ok_or("Choose a stack")?
            }
            5 => return open(app, &dir.ok_or("Choose a stack")?),
            6 => dir
                .and_then(|p| p.parent().map(Path::to_owned))
                .ok_or("This folder has no parent")?,
            10..=13 => DockStack::known_folder_path(FOLDERS[(key - 10) as usize].0)
                .ok_or("Folder unavailable")?,
            100.. => {
                let item = files
                    .current
                    .as_ref()
                    .and_then(|s| s.entries.get((key - 100) as usize))
                    .ok_or("Refresh this stack")?
                    .clone();
                if !item.is_dir {
                    return open(app, &item.path);
                }
                item.path
            }
            _ => return Err("Choose a folder".into()),
        };
        files.current = Some(folder(path, files.sort)?);
    } else {
        match (files.selected.clone(), key) {
            (_, 1) => files.selected = None,
            (Some((name, path)), 2) => select_app(app, name, path),
            (Some((_, path)), 3) => {
                if !shell::launch(&path) {
                    return Err("Could not start the application".into());
                }
                return Ok("Launch requested".into());
            }
            (Some(_), 100..) => {
                let path = files
                    .recent
                    .get((key - 100) as usize)
                    .ok_or("Refresh recent items")?
                    .clone();
                return open(app, &path);
            }
            (None, 100..) => {
                let (name, path) = files
                    .choices
                    .get((key - 100) as usize)
                    .ok_or("Choose a dock app")?
                    .clone();
                select_app(app, name, path);
            }
            _ => return Err("Choose a dock app".into()),
        }
    }
    reset_cursor(app);
    Ok(String::new())
}

fn title_signals(title: &str) -> (Option<u32>, Option<u8>) {
    let title = title.trim();
    let count = title
        .strip_prefix('(')
        .and_then(|s| s.split_once(')'))
        .and_then(|(n, after)| {
            (n.len() <= 4 && after.starts_with(char::is_whitespace))
                .then(|| n.parse::<u32>().ok())
                .flatten()
        })
        .filter(|n| *n > 0);
    let progress = title.split_whitespace().find_map(|word| {
        let s = word
            .trim_matches(['[', ']', '(', ')', ','])
            .strip_suffix('%')?;
        let n = s.parse::<u8>().ok()?;
        (n <= 100).then_some(n)
    });
    (count, progress)
}

pub(super) fn refresh_badges(app: &mut App, now: u64) {
    let mut counts = BTreeMap::new();
    let mut progress = BTreeMap::new();
    let src = &mut app.suite.shell_dock.badges;
    if app.suite.config.is_enabled(F18DockBadges)
        && src.enabled
        && !app.suite.overlays.privacy_shield.is_shield_active()
    {
        use crate::suite::continuity::copy_monitor::TransferSource;
        let explorer_progress = if app
            .suite
            .config
            .is_enabled(FeatureId::F33TransferInterceptor)
        {
            app.suite
                .continuity
                .copy_monitor
                .active_transfers()
                .iter()
                .filter(|t| {
                    matches!(
                        t.source,
                        TransferSource::ExplorerCopy | TransferSource::ExplorerMove
                    )
                })
                .filter_map(|t| t.progress)
                .filter(|v| v.is_finite())
                .map(|v| (100. * v.clamp(0., 1.)).round() as u8)
                .min()
        } else {
            None
        };
        for group in &app.s.groups {
            let label = &group.item(&app.s).name;
            let mut n = 0u32;
            let mut pct = None;
            for win in group.wins.iter().filter_map(|&i| app.s.wins.get(i)) {
                let (count, percent) = title_signals(&win.name);
                n = n.saturating_add(count.unwrap_or(0));
                if win.exe.eq_ignore_ascii_case("explorer") {
                    pct = explorer_progress.or(pct);
                }
                if let Some(value) = percent {
                    pct = Some(pct.unwrap_or(100u8).min(value));
                }
            }
            let queued = app
                .pending
                .iter()
                .chain(app.s.toast.iter())
                .filter(|notice| notice.id.is_some() && notice.app.eq_ignore_ascii_case(label))
                .count();
            n = n.max(queued as u32);
            if n != 0 || pct.is_some() {
                let name = label.to_ascii_lowercase();
                if n != 0 {
                    counts.insert(name.clone(), n);
                }
                if let Some(percent) = pct {
                    progress.insert(name, percent);
                }
            }
        }
    }
    let files = &mut app.actions.windows.files;
    if counts == files.counts && progress == files.progress {
        return;
    }
    // Only release values which this producer supplied. A newer explicitly
    // published activity takes precedence over the window-title fallback.
    for (app, n) in &files.counts {
        if src
            .badges
            .get(app)
            .is_some_and(|b| b.badge == BadgeKind::Count { count: *n })
        {
            src.badges.clear(app, now);
        }
    }
    for (app, pct) in &files.progress {
        if src.progress.get(app).is_some_and(|p| {
            p.state
                == TaskbarProgressState::Normal {
                    value: *pct as f32 / 100.,
                }
        }) {
            src.progress.clear(app);
        }
    }
    for (app, &n) in &counts {
        if !src.badges.get(app).is_some_and(|b| b.badge.is_visible()) {
            src.badges
                .set_badge(app, BadgeKind::Count { count: n }, now);
        }
    }
    for (app, &pct) in &progress {
        if !src.progress.get(app).is_some_and(|p| p.state.is_active()) {
            src.progress.set_progress(
                app,
                TaskbarProgressState::Normal {
                    value: pct as f32 / 100.,
                },
            );
        }
    }
    files.counts = counts;
    files.progress = progress;
    let _ = app.sync_app_overlays_and_repaint();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn title_parses_bounded_signals_only() {
        assert_eq!(
            title_signals("(12) Inbox · [43%] copying"),
            (Some(12), Some(43))
        );
        assert_eq!(title_signals("Project (12) · 101%"), (None, None));
        assert_eq!(title_signals("(0) Inbox · 2.2%"), (None, None));
        assert_eq!(title_signals("100% complete"), (None, Some(100)));
    }
    #[test]
    fn recent_commands_cannot_supply_protocols_or_network_paths() {
        for path in [
            "shell:AppsFolder",
            "https://example.com",
            "\\\\host\\share\\doc.txt",
            "C:local",
        ] {
            assert!(!content_path(Path::new(path)));
        }
        assert!(content_path(Path::new("C:\\Users\\Sample\\doc.txt")));
    }
    #[test]
    fn stack_filter_keeps_original_index_and_executable_confirmation() {
        use crate::suite::shell_dock::stacks::{StackEntry, StackItemKind};
        let mut stack = DockStack::folder("test", "Example", PathBuf::from("C:\\sample"));
        for name in ["doc.pdf", "setup.exe"] {
            let path = PathBuf::from("C:\\sample").join(name);
            stack.entries.push(StackEntry {
                name: name.into(),
                kind: StackItemKind::from_path(&path, false),
                path,
                is_dir: false,
                size_bytes: 12,
                modified_epoch_ms: 1000,
            });
        }
        let files = Files {
            current: Some(stack),
            ..Default::default()
        };
        let p = stack_page(&files, "setup");
        assert_eq!(p.rows.len(), 1);
        assert_eq!(p.rows[0].key, 101);
        assert!(p.rows[0].confirm);
    }
}
