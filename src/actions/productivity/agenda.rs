use super::*;
use crate::suite::productivity::{
    calendar_sync::{fetch_ics_over_winhttp, CalendarSource, CivilDateTime, CredentialVault},
    tasks_v2::parse_natural_task,
};
use std::sync::mpsc::{self, Receiver};
use windows::Win32::{
    Foundation::SYSTEMTIME,
    System::Time::{SystemTimeToTzSpecificLocalTime, TzSpecificLocalTimeToSystemTime},
};

fn convert(epoch: i64, local: bool) -> i64 {
    let d = CivilDateTime::from_epoch_seconds(epoch);
    let src = SYSTEMTIME {
        wYear: d.year as u16,
        wMonth: d.month.into(),
        wDay: d.day.into(),
        wHour: d.hour.into(),
        wMinute: d.minute.into(),
        wSecond: d.second.into(),
        ..Default::default()
    };
    let mut dst = SYSTEMTIME::default();
    let convert = if local {
        SystemTimeToTzSpecificLocalTime
    } else {
        TzSpecificLocalTimeToSystemTime
    };
    if unsafe { convert(None, &src, &mut dst) }.is_err() {
        return epoch;
    }
    CivilDateTime::new(
        dst.wYear.into(),
        dst.wMonth as u8,
        dst.wDay as u8,
        dst.wHour as u8,
        dst.wMinute as u8,
        dst.wSecond as u8,
    )
    .to_epoch_seconds()
    .unwrap_or(epoch)
}
pub(super) fn when(epoch: i64) -> String {
    let d = CivilDateTime::from_epoch_seconds(convert(epoch, true));
    format!(
        "{:02}/{:02} · {:02}:{:02}",
        d.month, d.day, d.hour, d.minute
    )
}

pub(super) fn titles(tasks: &TodayTasksManager) -> Vec<String> {
    tasks
        .tasks()
        .iter()
        .filter(|t| !t.completed)
        .map(|t| t.title.clone())
        .collect()
}
pub(super) fn reminders(tasks: &TodayTasksManager) -> usize {
    tasks.tasks().iter().filter(|t| t.reminded).count()
}
fn add(tasks: &mut TodayTasksManager, input: &str, now: i64) -> Reply {
    if input.contains(['\r', '\n']) || input.trim().is_empty() {
        return Err("Enter one task".into());
    }
    let (item, _) = tasks.quick_add(input, now).map_err(error)?;
    if item.due_epoch_s.is_some() {
        let parsed = parse_natural_task(input, convert(now, true));
        if let Some(saved) = tasks.task_mut(&item.id) {
            saved.due_epoch_s = parsed.due_epoch_s.map(|t| convert(t, false));
        }
    }
    Ok(item.id)
}
// Match each open task at most once, including duplicate titles.
pub(super) fn merge_today(
    tasks: &mut TodayTasksManager,
    lines: &[String],
    complete_removed: bool,
    now: i64,
) -> bool {
    let mut open: Vec<_> = tasks
        .tasks()
        .iter()
        .filter(|t| !t.completed)
        .map(|t| (t.id.clone(), t.title.clone()))
        .collect();
    let mut dirty = false;
    for (i, title) in lines.iter().enumerate() {
        if let Some(pos) = open.iter().position(|t| t.1 == *title) {
            open.remove(pos);
            continue;
        }
        let title = title.trim();
        if title.is_empty() {
            continue;
        }
        if !complete_removed || add(tasks, title, now).is_err() {
            // Never reinterpret saved titles ("Call today", tags) as new
            // commands or create another reminder every time Glint starts.
            if let Ok((item, _)) = tasks.quick_add("Task", now) {
                if let Some(task) = tasks.task_mut(&item.id) {
                    task.title = title.into();
                }
            } else {
                continue;
            }
        }
        let last = tasks.tasks().len() - 1;
        if i < last {
            tasks.reorder_task(last, i, now);
        }
        dirty = true;
    }
    if complete_removed {
        for (id, _) in open {
            dirty |= tasks.toggle_completed(&id, now).is_ok();
        }
    }
    dirty
}
pub(super) fn tasks(app: &App) -> Page {
    let tasks = &app.suite.productivity.tasks;
    if let Some(t) = tasks
        .tasks()
        .iter()
        .find(|t| Some(&t.id) == app.actions.productivity.task_id.as_ref())
    {
        let mut p = Page::new(&t.title, "Enter a subtask or a new title");
        p.row(3, "Back to Today", "Show the complete list");
        p.row(
            4,
            if t.completed {
                "Reopen task"
            } else {
                "Mark complete"
            },
            format!("{} · {} tags", t.priority.label(), t.tags.len()),
        );
        p.row(5, "Add subtask", "Use the text above");
        for (i, s) in t.subtasks.iter().enumerate() {
            p.row(
                10000 + i as u32,
                &s.title,
                if s.completed {
                    "Done · Reopen"
                } else {
                    "Mark complete"
                },
            );
        }
        p.row(6, "Move to top", "Put first in Today");
        p.row(7, "Rename task", "Keep the existing date and tags");
        p.confirm(8, "Delete task", "Remove this task and its subtasks");
        return p;
    }
    let mut p = Page::new(
        format!(
            "{} open · {} completed",
            titles(tasks).len(),
            tasks.tasks().iter().filter(|t| t.completed).count()
        ),
        "Task · e.g. Review notes tomorrow at 9am #work",
    );
    p.row(1, "Add to Today", "Use due dates, tags and !high priority");
    p.confirm(
        2,
        "Sync Markdown",
        "Merge both ways with a local .md file path above",
    );
    for (i, t) in tasks.tasks().iter().enumerate() {
        let (done, total) = t.subtask_counts();
        let detail = format!(
            "{} · {} · {done}/{total} subtasks",
            if t.completed {
                "Complete"
            } else {
                t.priority.label()
            },
            t.due_epoch_s
                .map(when)
                .unwrap_or_else(|| "No deadline".into())
        );
        p.row(100 + i as u32, &t.title, detail)
    }
    p
}
pub(super) fn task_action(app: &mut App, key: u32, input: &str) -> Reply {
    let now = now_epoch_secs();
    let state = &mut app.actions.productivity;
    let mut tasks = app.suite.productivity.tasks.clone();
    let mut message = "Updated Today".to_owned();
    match key {
        1 => {
            add(&mut tasks, input, now)?;
        }
        2 => {
            let file = path(input, "md")?;
            if file.exists() {
                read_text(&file, 8 * 1024 * 1024)?;
            }
            if tasks.scratchpad.linked_vault_path.as_ref() != Some(&file) {
                tasks.scratchpad = Default::default();
            }
            let report = tasks.sync_with_markdown_file(&file, now).map_err(error)?;
            message = format!(
                "Imported {} · added {} to Markdown",
                report.imported_from_disk, report.appended_to_disk
            );
        }
        3 => {
            state.task_id = None;
            return Ok("Today".into());
        }
        k if k >= 100 && state.task_id.is_none() => {
            let task = tasks
                .tasks()
                .get((k - 100) as usize)
                .ok_or("Task changed")?;
            state.task_id = Some(task.id.clone());
            return Ok(task.title.clone());
        }
        _ => {
            let id = state.task_id.as_deref().ok_or("Select a task")?;
            let pos = tasks
                .tasks()
                .iter()
                .position(|t| t.id == id)
                .ok_or("Task changed")?;
            match key {
                4 => {
                    tasks.toggle_completed(id, now).map_err(error)?;
                }
                5 | 7 if input.is_empty() || input.contains(['\r', '\n']) => {
                    return Err("Enter a single line".into())
                }
                5 => {
                    tasks.add_subtask(id, input, now).map_err(error)?;
                }
                6 => {
                    tasks.reorder_task(pos, 0, now);
                }
                7 => {
                    let task = tasks.task_mut(id).ok_or("Task changed")?;
                    task.title = input.into();
                    task.updated_epoch_s = now;
                }
                8 => {
                    tasks.remove_task(id);
                    state.task_id = None;
                }
                k if k >= 10000 => {
                    let task = tasks.task_mut(id).ok_or("Task changed")?;
                    let sub = task
                        .subtasks
                        .get((k - 10000) as usize)
                        .ok_or("Subtask changed")?
                        .id
                        .clone();
                    task.toggle_subtask(&sub, now);
                }
                _ => return Err("Choose a task action".into()),
            }
        }
    }
    tasks
        .save_to(&TodayTasksManager::default_path())
        .map_err(error)?;
    app.s.tasks = titles(&tasks);
    state.reminders = reminders(&tasks);
    app.suite.productivity.tasks = tasks;
    app.repaint_widgets((1 << 8) | (1 << 11));
    if !shell::save("today.txt", &app.s.tasks) {
        return Err("Tasks saved but the Today list could not be updated".into());
    }
    Ok(message)
}

#[derive(Default)]
pub(super) struct Feeds {
    pending: Option<Receiver<(CalendarSource, Reply, Option<String>)>>,
    next_check: u64,
    status: String,
}
pub(super) fn events(app: &App) -> Page {
    let feed = &app.actions.productivity.feeds;
    let cal = &app.suite.productivity.calendar;
    let mut page = Page::new(
        format!(
            "{} calendars · {}",
            cal.sources().len(),
            if feed.pending.is_some() {
                "Refreshing…"
            } else {
                &feed.status
            }
        ),
        "Local .ics file path or private HTTPS feed",
    );
    page.confirm(
        1,
        "Subscribe to a calendar",
        "Refresh every 15 min · private URLs in Credential Manager",
    );
    for (i, event) in cal.upcoming_events(now_epoch_secs(), 32).iter().enumerate() {
        let label = event
            .join_link
            .as_ref()
            .map(|m| format!("Join {:?}", m.provider))
            .unwrap_or_else(|| event.location.clone().unwrap_or_else(|| "Details".into()));
        page.row(
            1000 + i as u32,
            &event.summary,
            format!("{} · {label}", when(event.start_epoch_s)),
        );
    }
    for (i, src) in cal.sources().iter().enumerate() {
        page.row(
            100 + i as u32,
            format!("Refresh {}", src.name),
            format!("Last updated {}", when(src.last_synced_epoch_s)),
        );
        page.confirm(
            500 + i as u32,
            format!("Remove {}", src.name),
            "Forget source, local cache and saved feed URL",
        );
    }
    page
}
fn target(id: &str) -> Result<String, String> {
    if !id.starts_with("feed-") || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err("Invalid subscription ID".into());
    }
    CredentialVault::scoped_target("Feeds", id).map_err(error)
}
fn queue(feeds: &mut Feeds, src: CalendarSource, url: Option<String>) -> Reply {
    if feeds.pending.is_some() {
        return Err("A calendar refresh is already running".into());
    }
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("glint-calendar".into())
        .spawn(move || {
            let read = || -> Reply {
                if let Some(file) = &src.ics_url {
                    return read_text(&path(file, "ics")?, 8 * 1024 * 1024);
                }
                let url = match &url {
                    Some(s) => s.clone(),
                    None => String::from_utf8(
                        CredentialVault::read_secret(&target(&src.id)?)
                            .map_err(error)?
                            .ok_or("Subscription URL is missing")?,
                    )
                    .map_err(error)?,
                };
                if !url.starts_with("https://") {
                    return Err("Only HTTPS calendar feeds are supported".into());
                }
                fetch_ics_over_winhttp(&url, None)
                    .map_err(|_| "Unable to refresh calendar feed".into())
            };
            let body = read();
            let _ = tx.send((src, body, url));
        })
        .map_err(error)?;
    feeds.pending = Some(rx);
    Ok("Refreshing calendar…".into())
}
pub(super) fn calendar_action(app: &mut App, key: u32, input: &str) -> Reply {
    let cal = &mut app.suite.productivity.calendar;
    let feeds = &mut app.actions.productivity.feeds;
    if key == 1 {
        if cal.sources().len() >= 64 {
            return Err("Calendar limit reached".into());
        }
        let web = input.starts_with("https://");
        let local = if web { None } else { Some(path(input, "ics")?) };
        let name = local
            .as_ref()
            .and_then(|p| p.file_stem())
            .and_then(|p| p.to_str())
            .map(String::from)
            .unwrap_or_else(|| format!("Online calendar {}", cal.sources().len() + 1));
        let mut random = [0; 8];
        getrandom::fill(&mut random).map_err(error)?;
        let mut src = CalendarSource::ics_feed(
            format!("feed-{:016x}", u64::from_le_bytes(random)),
            name,
            input,
            0xff8cdeff,
        );
        if web {
            src.ics_url = None;
        }
        return queue(feeds, src, web.then(|| input.to_owned()));
    }
    if key >= 1000 {
        let e = cal
            .upcoming_events(now_epoch_secs(), 32)
            .get((key - 1000) as usize)
            .copied()
            .ok_or("Upcoming events changed")?;
        let Some(link) = &e.join_link else {
            return Ok(format!(
                "{} · {}",
                when(e.start_epoch_s),
                e.location.as_deref().unwrap_or("No location")
            ));
        };
        let url = link.url.clone();
        if !url.starts_with("https://") {
            return Err("Only HTTPS meeting links can be opened here".into());
        }
        cal.join_meeting(&url, true).map_err(error)?;
        return Ok("Opening meeting".into());
    }
    let index = if key >= 500 {
        key - 500
    } else {
        key.checked_sub(100).ok_or("Invalid calendar")?
    };
    let src = cal
        .sources()
        .get(index as usize)
        .ok_or("Calendar changed")?
        .clone();
    if key < 500 {
        return queue(feeds, src, None);
    }
    if feeds.pending.is_some() {
        return Err("Wait for the calendar refresh to finish".into());
    }
    let mut next = cal.clone();
    next.remove_source(&src.id);
    next.save_cache_to(&CalendarSyncManager::cache_path())
        .map_err(error)?;
    *cal = next;
    if src.ics_url.is_none() {
        CredentialVault::delete_secret(&target(&src.id)?).map_err(error)?;
    }
    Ok("Removed calendar".into())
}
fn update(
    cal: &mut CalendarSyncManager,
    src: CalendarSource,
    raw: Reply,
    url: Option<String>,
) -> Reply {
    let body = raw?;
    let body = body.trim_start_matches('\u{feff}').trim_start();
    if !body
        .trim_start_matches('\u{feff}')
        .trim_start()
        .starts_with("BEGIN:VCALENDAR")
        || !body.contains("END:VCALENDAR")
    {
        return Err("Invalid ICS calendar".into());
    }
    let mut next = cal.clone();
    next.upsert_source(src.clone());
    let n = next
        .import_ics(&src.id, body, now_epoch_secs())
        .map_err(error)?;
    if let Some(url) = &url {
        CredentialVault::write_secret(&target(&src.id)?, &src.name, url.as_bytes())
            .map_err(error)?;
    }
    if let Err(e) = next.save_cache_to(&CalendarSyncManager::cache_path()) {
        if url.is_some() {
            let _ = CredentialVault::delete_secret(&target(&src.id)?);
        }
        return Err(error(e));
    }
    *cal = next;
    Ok(format!("{} · {} events", src.name, n))
}
pub(super) fn tick(app: &mut App, now_ms: u64) {
    let state = &mut app.actions.productivity;
    let prod = &app.suite.productivity;
    if prod.tasks.enabled && !state.load_errors.contains_key(&F27TodayTasksPro) {
        let count = reminders(&prod.tasks);
        if count != state.reminders {
            if let Err(e) = prod.tasks.save_to(&TodayTasksManager::default_path()) {
                state.load_errors.insert(F27TodayTasksPro, error(e));
            }
            state.reminders = count;
        }
    }
    let cal = &mut app.suite.productivity.calendar;
    let feed = &mut state.feeds;
    if !cal.enabled {
        feed.pending = None;
        return;
    }
    if let Some(rx) = &feed.pending {
        match rx.try_recv() {
            Ok((src, body, url)) => {
                feed.pending = None;
                app.actions.refresh = true;
                feed.status = update(cal, src, body, url).unwrap_or_else(|e| e);
                app.s.suite_ui.status_banner = feed.status.clone();
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                feed.pending = None;
                app.actions.refresh = true;
                feed.status = "Calendar refresh interrupted".into();
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    } else if now_ms >= feed.next_check {
        feed.next_check = now_ms + 60000;
        if let Some(src) = cal
            .sources()
            .iter()
            .filter(|s| {
                s.enabled
                    && s.id.starts_with("feed-")
                    && ((now_ms / 1000) as i64).saturating_sub(s.last_synced_epoch_s) >= 900
            })
            .min_by_key(|s| s.last_synced_epoch_s)
        {
            if let Err(e) = queue(feed, src.clone(), None) {
                feed.status = e;
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn today_keeps_duplicate_tasks_and_subtasks_on_completion() {
        let mut tasks = TodayTasksManager::new();
        let mut titles_in = vec!["Notes".to_string(), "Notes".to_string()];
        assert!(merge_today(&mut tasks, &titles_in, false, 1000));
        assert!(!merge_today(&mut tasks, &titles_in, false, 1001));
        let id = tasks.tasks()[0].id.clone();
        tasks.add_subtask(&id, "Review", 1001).unwrap();
        titles_in.pop();
        assert!(merge_today(&mut tasks, &titles_in, true, 1002));
        assert_eq!(titles(&tasks), titles_in);
        assert_eq!(tasks.tasks()[0].subtasks[0].title, "Review");
        assert!(tasks.tasks()[1].completed);
    }
    #[test]
    fn bad_calendar_cannot_replace_cache() {
        let mut cal = CalendarSyncManager::new();
        let src = CalendarSource::ics_feed("feed-abc", "Work", "old.ics", 1);
        assert!(update(&mut cal, src, Ok("<html>login</html>".into()), None).is_err());
        assert!(cal.sources().is_empty());
    }
}
