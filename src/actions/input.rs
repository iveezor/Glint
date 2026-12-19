//! Interactive search, typing tools and explicit, cancellable requests.
mod ask;
mod editor;
mod shortcuts;
mod tools;

use super::Page;
use crate::{
    model::Mode,
    suite::{
        bus::{DirtyFlags, SuiteBus},
        palette::dev_hub::copy_text_to_clipboard,
        FeatureId::{self, *},
    },
    App,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, TryRecvError},
    Arc,
};

#[derive(Default)]
pub(crate) struct State {
    shortcuts: shortcuts::Bindings,
    editor: editor::Editor,
    tools: tools::Hub,
    ask: ask::Requests,
    palette_answer: Option<(String, String)>,
    index_ready: bool,
}

type Outcome = Result<String, String>;

pub(crate) fn page(app: &mut App, id: FeatureId, input: &str) -> Page {
    match id {
        F01CommandPalette => {
            let count = app.suite.palette.palette.file_index.len();
            let mut page = Page::new(
                format!("{count} indexed items · Apps, files, answers and commands"),
                "Search apps, files and commands",
            );
            page.row(
                1,
                "Open search",
                "Try a filename, 12 * 7, or define ephemeral",
            );
            app.actions.input.palette_answer = None;
            if !input.is_empty() {
                let snap = app.suite.palette.palette.set_query(input);
                if let Some(answer) = snap.answer_card {
                    if answer.kind == crate::suite::palette::evaluators::EvalKind::QrPreview {
                        if app.suite.config.is_enabled(F41QrTool) {
                            page.row(3, answer.primary, "Copy QR image");
                        }
                    } else {
                        page.row(2, answer.primary, format!("{} · Copy result", answer.badge));
                    }
                    app.actions.input.palette_answer = Some((input.into(), answer.copy_text));
                }
            }
            page
        }
        F15EmojiPicker => editor::emoji_page(app, input),
        F19TextSnippets => editor::snippet_page(app, input),
        F35DevCommandHub => tools::page(app, input),
        F36AiQuickAsk => ask::ai_page(app, input),
        F38HotkeyRemapper => shortcuts::page(app, input),
        F44TranslatorDictionary => ask::language_page(app, input),
        _ => Page::new("Unsupported tool", ""),
    }
}

pub(crate) fn run(app: &mut App, id: FeatureId, key: u32, input: &str) -> Outcome {
    if app.s.demo || !app.suite.config.is_enabled(id) {
        return Err("This tool is disabled".into());
    }
    match id {
        F01CommandPalette if key == 1 => {
            app.s.suite_ui.detail = None;
            app.s.query = input.to_owned();
            if input.is_empty() {
                app.s.results.clear();
                app.mode(Mode::Search)
            } else {
                app.results()
            }
            .map_err(|e| e.to_string())?;
            Ok(String::new())
        }
        F01CommandPalette if key == 2 || (key == 3 && app.suite.config.is_enabled(F41QrTool)) => {
            let (_, payload) = app
                .actions
                .input
                .palette_answer
                .as_ref()
                .filter(|(q, _)| q == input)
                .ok_or("Refresh the result")?;
            if key == 2 {
                copy(payload)
            } else {
                crate::actions::capture::copy_qr(payload)
            }
        }
        F15EmojiPicker => editor::emoji_run(app, key, input),
        F19TextSnippets => editor::snippet_run(app, key, input),
        F35DevCommandHub => tools::run(app, key, input),
        F36AiQuickAsk => ask::ai_run(app, key, input),
        F38HotkeyRemapper => shortcuts::run(app, key, input),
        F44TranslatorDictionary => ask::language_run(app, key, input),
        _ => Err("Choose an available action".into()),
    }
}

pub(crate) fn tick(app: &mut App, now_ms: u64) {
    if app.s.demo {
        return;
    }
    shortcuts::sync(app, now_ms);
    editor::tick(app);
    tools::tick(app);
    ask::tick(app);
    if !active(app, F01CommandPalette) {
        app.actions.input.palette_answer = None;
    }
    let index = &mut app.suite.palette.palette.file_index;
    let ready = app.suite.config.is_enabled(F01CommandPalette)
        && index.backend() == crate::suite::palette::mft_index::IndexBackend::DirectoryScanFallback;
    let was_ready = std::mem::replace(&mut app.actions.input.index_ready, ready);
    if ready && (!was_ready || index.poll_refresh(&app.suite.bus)) {
        if app.s.mode == Mode::Search
            && !app.s.query.is_empty()
            && unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() }
                == app.v.hwnd
        {
            let _ = app.results();
        }
        refresh(app, F01CommandPalette);
    }
}

pub(crate) fn hotkey(app: &mut App, id: i32) -> bool {
    shortcuts::hotkey(app, id)
}

fn active(app: &App, id: FeatureId) -> bool {
    matches!(app.s.mode, Mode::Suite(_))
        && app.s.suite_ui.detail.as_ref().is_some_and(|d| d.id == id)
}

fn refresh(app: &mut App, id: FeatureId) {
    app.actions.refresh |= active(app, id);
}

fn set_input(app: &mut App, text: String) {
    if let Some(view) = &mut app.s.suite_ui.detail {
        view.input = text;
        view.selected = 0;
    }
}

fn copy(text: &str) -> Outcome {
    copy_text_to_clipboard(text)?;
    Ok("Copied to the clipboard".into())
}

/// The result goes into the receiver before posting the coalesced UI wake.
/// Dropping a job cancels its work cooperatively and discards late results.
struct Job<T> {
    stop: Arc<AtomicBool>,
    rx: Receiver<Result<T, String>>,
}

impl<T: Send + 'static> Job<T> {
    fn start(
        bus: &SuiteBus,
        task: impl FnOnce(Arc<AtomicBool>) -> Result<T, String> + Send + 'static,
    ) -> Result<Self, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        let stop = Arc::<AtomicBool>::default();
        let cancelled = stop.clone();
        let wake = bus.clone();
        std::thread::Builder::new()
            .name("Glint input".into())
            .spawn(move || {
                if !cancelled.load(Ordering::Acquire) && tx.send(task(cancelled)).is_ok() {
                    wake.mark_dirty(DirtyFlags::COMMAND_PALETTE);
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { stop, rx })
    }

    fn take(slot: &mut Option<Self>) -> Option<Result<T, String>> {
        let result = match slot.as_ref()?.rx.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("The background task stopped".into()),
        };
        *slot = None;
        Some(result)
    }
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}
