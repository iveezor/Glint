use super::{F08GlintPocket, F33TransferInterceptor, Page};
use crate::{
    suite::{
        bus::{DirtyFlags, SuiteBus},
        continuity::{
            copy_monitor::{
                format_eta, format_rate, CopyMonitor, TransferItem, TransferSource, TransferState,
            },
            now_epoch_ms,
            pocket::format_bytes,
        },
    },
    App,
};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
};

struct Worker {
    request: SyncSender<u64>,
    reply: Receiver<CopyMonitor>,
    busy: bool,
}

impl Worker {
    fn start(mut monitor: CopyMonitor, bus: SuiteBus) -> Result<Self, String> {
        let (request, work) = mpsc::sync_channel(1);
        let (result, reply) = mpsc::sync_channel(1);
        // The worker waits for the app tick. No timer or UIA calls on the
        // window thread, no queue growth if Explorer or Downloads stalls.
        super::spawn("transfer-monitor", move || {
            while let Ok(time) = work.recv() {
                let was_active = !monitor.active_transfers().is_empty();
                let unavailable = monitor.downloads_unavailable;
                monitor.poll_downloads_dir(time);
                monitor.poll_explorer_live(time);
                if result.send(monitor.clone()).is_err() {
                    break;
                }
                if was_active
                    || !monitor.active_transfers().is_empty()
                    || unavailable != monitor.downloads_unavailable
                {
                    bus.mark_dirty(DirtyFlags::CENTER_PILL);
                }
            }
        })?;
        Ok(Self {
            request,
            reply,
            busy: false,
        })
    }
}

#[derive(Default)]
pub(super) struct State {
    worker: Option<Worker>,
    next_poll: u64,
    failed: bool,
    // Keep the target displayed by Studio even if history changes while
    // the user is deciding whether to add it to Pocket.
    targets: Vec<PathBuf>,
}

pub(super) fn tick(app: &mut App, now_ms: u64) {
    let state = &mut app.actions.continuity.transfers;
    let suite = &mut app.suite;
    let monitor = &mut suite.continuity.copy_monitor;
    if !suite.config.is_enabled(F33TransferInterceptor) {
        if state.worker.is_some() || state.failed {
            *state = State::default();
            *monitor = CopyMonitor::with_downloads_dir(monitor.downloads_dir().to_owned());
            suite
                .overlays
                .live_activity
                .clear_activity("glint-transfer");
            suite.bus.mark_dirty(DirtyFlags::CENTER_PILL);
        }
        return;
    }
    if suite.gaming_yield.should_suspend_polls() || suite.gaming_yield.should_yield_gpu() {
        return;
    }
    if let Some(worker) = &mut state.worker {
        match worker.reply.try_recv() {
            Ok(fresh) => {
                worker.busy = false;
                if suite.overlays.live_activity.is_enabled() {
                    let live = &mut suite.overlays.live_activity;
                    if let Some(frame) = fresh.public_activity(now_ms) {
                        live.push_activity(frame, now_ms);
                    } else {
                        live.clear_activity("glint-transfer");
                    }
                }
                if !fresh.active_transfers().is_empty() {
                    state.next_poll = state.next_poll.min(now_ms.saturating_add(450));
                }
                *monitor = fresh;
                if app
                    .s
                    .suite_ui
                    .detail
                    .as_ref()
                    .is_some_and(|d| d.id == F33TransferInterceptor)
                {
                    app.actions.refresh = true;
                }
            }
            Err(TryRecvError::Disconnected) => {
                state.worker = None;
                state.failed = true;
                state.next_poll = now_ms.saturating_add(10_000);
                app.actions.refresh = true;
            }
            Err(TryRecvError::Empty) => {}
        }
    }
    if now_ms < state.next_poll && state.next_poll - now_ms < 15_000 {
        return;
    }
    if state.worker.is_none() {
        state.worker = Worker::start(monitor.clone(), suite.bus.clone()).ok();
        state.failed = state.worker.is_none();
    }
    let Some(worker) = state.worker.as_mut() else {
        state.next_poll = now_ms.saturating_add(10_000);
        return;
    };
    if !worker.busy && worker.request.try_send(now_ms).is_ok() {
        worker.busy = true;
        state.next_poll = now_ms.saturating_add(if monitor.active_transfers().is_empty() {
            1800
        } else {
            450
        });
    }
}

fn detail(item: &TransferItem) -> String {
    let mut parts = vec![match item.source {
        TransferSource::BrowserDownload => "Download".to_string(),
        TransferSource::ExplorerCopy => "Explorer copy".to_string(),
        TransferSource::ExplorerMove => "Explorer move".to_string(),
    }];
    match item.state {
        TransferState::Paused => parts.push("Paused".into()),
        TransferState::Completed => parts.push("Complete".into()),
        TransferState::Cancelled => parts.push("Cancelled".into()),
        TransferState::Ended => parts.push("Ended · completion unverified".into()),
        TransferState::InProgress => {}
    }
    if let Some(p) = item.progress {
        parts.push(format!("{:.0}%", p * 100.));
    }
    if item.bytes_transferred > 0 {
        parts.push(format_bytes(item.bytes_transferred));
    }
    if item.state == TransferState::InProgress {
        if item.bytes_per_sec > 0. {
            parts.push(format_rate(item.bytes_per_sec));
        }
        if let Some(eta) = item.eta_secs {
            parts.push(format!("{} left", format_eta(eta)));
        }
    }
    parts.join(" · ")
}

pub(super) fn page(app: &mut App) -> Page {
    let state = &mut app.actions.continuity.transfers;
    let monitor = &app.suite.continuity.copy_monitor;
    let active = monitor.active_transfers();
    let summary = if state.failed {
        "Transfer monitor unavailable. Retrying…".into()
    } else if monitor.downloads_unavailable {
        "Downloads unavailable · Checking Explorer".into()
    } else {
        format!(
            "{} active · Explorer and Downloads · Cancel in the source app",
            active.len()
        )
    };
    let mut page = Page::new(summary, "");
    state.targets.clear();
    if let Some((done, total)) = app.s.quick.phone.widget_transfer() {
        page.row(
            2,
            format!("Phone · {}", app.s.quick.phone.widget_status()),
            format!(
                "{} of {} · Open transfer controls",
                format_bytes(done),
                format_bytes(total)
            ),
        );
    }
    for item in active {
        page.row(3, &item.file_name, detail(item));
    }
    page.row(1, "Open Downloads", "Show the monitored folder in Explorer");
    for item in monitor.completed_transfers() {
        if let Some(path) = item
            .target_path
            .as_ref()
            .filter(|_| app.suite.config.is_enabled(F08GlintPocket))
        {
            state.targets.push(path.clone());
            page.row(
                100 + state.targets.len() as u32,
                &item.file_name,
                format!("{} · Add to Pocket", detail(item)),
            );
        } else {
            page.row(3, &item.file_name, detail(item));
        }
    }
    for item in monitor.ended_transfers() {
        page.row(3, &item.file_name, detail(item));
    }
    page
}

pub(super) fn run(app: &mut App, key: u32) -> Result<String, String> {
    match key {
        1 => {
            let path = app.suite.continuity.copy_monitor.downloads_dir();
            if path.is_absolute() && path.is_dir() && crate::shell::launch(&path.to_string_lossy())
            {
                Ok("Opened Downloads.".into())
            } else {
                Err("Downloads is unavailable.".into())
            }
        }
        2 => {
            app.quick_page(crate::quick::Page::Phone, app.v.layout.quick())
                .map_err(|e| e.to_string())?;
            Ok("Opened phone controls.".into())
        }
        3 => Ok("Use Explorer or your browser to manage this transfer.".into()),
        101.. if app.suite.config.is_enabled(F08GlintPocket) => {
            let path = app
                .actions
                .continuity
                .transfers
                .targets
                .get(key as usize - 101)
                .filter(|p| p.is_file())
                .ok_or("Download is no longer available.")?;
            if app
                .suite
                .continuity
                .pocket
                .stage_paths([path], now_epoch_ms())
                == 0
            {
                return Err("Already staged or Pocket is full.".into());
            }
            Ok("Staged in Glint Pocket.".into())
        }
        _ => Err("Refresh transfers.".into()),
    }
}
