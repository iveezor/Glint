//! Local results appear while typing. Only confirmed rows may start a request.
use super::{active, copy, refresh, set_input, Job, Outcome, Page};
use crate::{
    suite::{
        bus::DirtyFlags,
        palette::{ai_ask::*, translator::*},
        FeatureId::{F36AiQuickAsk as AI, F44TranslatorDictionary as LANGUAGE},
    },
    App,
};
use std::sync::{atomic::Ordering, Arc, Mutex};

#[derive(Default)]
pub(super) struct Requests {
    ai: Option<Job<String>>,
    progress: Arc<Mutex<String>>,
    translation: Option<Job<TranslationResult>>,
    translated_query: String,
    translation_error: Option<String>,
}

fn lines(text: &str) -> Vec<String> {
    // The shared panel has two single-line labels per row. Preserve the exact
    // underlying answer for Copy, even when the display wraps long words.
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut width = 0;
    for ch in text.chars() {
        let units = if ch.is_ascii() { 1 } else { 2 };
        if ch == '\n' || width + units > 42 {
            lines.push(std::mem::take(&mut line));
            width = 0;
        }
        if !ch.is_control() {
            width += units;
            line.push(ch);
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

fn answer(page: &mut Page, key: u32, value: &str) {
    for pair in lines(value).chunks(2) {
        page.row(key, &pair[0], pair.get(1).map_or("", String::as_str));
    }
}

fn prompt(input: &str) -> Result<(&str, Option<&str>), String> {
    let (question, context) = input
        .split_once("||")
        .map_or((input, None), |(q, c)| (q, Some(c.trim())));
    if question.trim().is_empty() || context == Some("") || input.len() > 16384 {
        return Err("Enter a question, optionally followed by || and pasted text".into());
    }
    Ok((question.trim(), context))
}

pub(super) fn ai_page(app: &App, input: &str) -> Page {
    let ai = &app.suite.palette.ai_ask;
    if !ai.is_enabled() {
        return Page::new("Enable Quick Ask in Overview first", "");
    }
    let provider = ai.config.provider;
    let mut page = Page::new(
        format!("{} · {}", provider.display_name(), ai.config.model),
        "Ask a question or use question || pasted selection",
    );
    if ai.streaming {
        page.row(
            2,
            "Stop this response",
            "Stops receiving text · Sent prompts cannot be recalled",
        );
    } else if let Some(model) = input.strip_prefix("/model ") {
        page.row(4, "Set model for this session", model);
    } else if !input.trim().is_empty() {
        match prompt(input) {
            Ok((q, context)) => {
                let detail = match context {
                    Some(c) => format!(
                        "{} characters + {} pasted characters",
                        q.chars().count(),
                        c.chars().count()
                    ),
                    None => format!("{} characters · Only the text above", q.chars().count()),
                };
                page.confirm(
                    1,
                    format!("Send to {}", provider.default_base_url()),
                    detail,
                );
            }
            Err(e) => page.row(0, "Incomplete prompt", e),
        }
    }
    if let Some(e) = &ai.last_error {
        page.row(0, "Request failed", e);
    }
    if !ai.streamed_response.is_empty() {
        page.row(
            3,
            if ai.streaming {
                "Copy answer so far"
            } else {
                "Copy answer"
            },
            "Select any line to copy the full text",
        );
        answer(&mut page, 3, &ai.streamed_response);
    }
    if !ai.streaming {
        if !ai.streamed_response.is_empty() || ai.last_error.is_some() {
            page.row(5, "Clear response", "Remove the answer from this panel");
        }
        for (i, p) in AiProvider::ALL.iter().enumerate() {
            let note = if p.requires_api_key() {
                format!("Generic Windows credential · {}", p.credential_target())
            } else {
                "Run Ollama on localhost:11434".into()
            };
            page.row(10 + i as u32, p.display_name(), note);
        }
        page.row(
            6,
            "Change model",
            "Use the model name installed or enabled for your provider",
        );
    }
    page
}

pub(super) fn ai_run(app: &mut App, key: u32, input: &str) -> Outcome {
    let state = &mut app.actions.input.ask;
    let ai = &mut app.suite.palette.ai_ask;
    if !ai.is_enabled() {
        return Err("Quick Ask is disabled".into());
    }
    match key {
        2 => {
            state.ai = None;
            ai.streaming = false;
            state.progress = Arc::default();
            Ok("Stopped receiving this answer".into())
        }
        3 => copy(&ai.streamed_response),
        _ if ai.streaming => Err("Stop the current response first".into()),
        1 => {
            let (question, selection) = prompt(input)?;
            let mut config = ai.config.clone();
            config.base_url = config.provider.default_base_url().into();
            let question = question.to_owned();
            let selection = selection.map(str::to_owned);
            let bus = app.suite.bus.clone();
            state.progress = Arc::default();
            let progress = state.progress.clone();
            state.ai = Some(Job::start(&app.suite.bus, move |stop| {
                let mut ask = AiAskController {
                    config,
                    ..Default::default()
                };
                let spec = ask.prepare_ask(
                    &WinCredSecretStore,
                    AiQuickAction::AskFreeform,
                    &question,
                    selection.as_deref(),
                )?;
                let mut last = std::time::Instant::now();
                stream_cancellable(
                    &spec,
                    || stop.load(Ordering::Acquire),
                    |event| {
                        if let StreamEvent::Delta(s) = event {
                            let Ok(mut buffer) = progress.lock() else {
                                return false;
                            };
                            if buffer.len() + s.len() > 64 * 1024 {
                                return false;
                            }
                            buffer.push_str(s);
                            if last.elapsed().as_millis() >= 60 {
                                bus.mark_dirty(DirtyFlags::COMMAND_PALETTE);
                                last = std::time::Instant::now();
                            }
                        }
                        true
                    },
                )
            })?);
            ai.streamed_response.clear();
            ai.last_error = None;
            ai.streaming = true;
            set_input(app, String::new());
            Ok(String::new())
        }
        4 => {
            let model = input.strip_prefix("/model ").unwrap_or("").trim();
            if model.is_empty()
                || model.len() > 120
                || !model
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_./:".contains(&c))
                || model.contains("..")
            {
                return Err("Enter a valid model name".into());
            }
            ai.config.model = model.to_owned();
            set_input(app, String::new());
            Ok("Model selected".into())
        }
        5 => {
            ai.streamed_response.clear();
            ai.last_error = None;
            Ok(String::new())
        }
        6 => {
            set_input(app, "/model ".into());
            Ok("Type the model name".into())
        }
        10..=13 => {
            let provider = AiProvider::ALL[(key - 10) as usize];
            ai.select_provider(provider, None, None);
            ai.streamed_response.clear();
            ai.last_error = None;
            Ok(if provider.requires_api_key() {
                format!("Credential Manager · {}", provider.credential_target())
            } else {
                "Local Ollama selected".into()
            })
        }
        _ => Err(ai
            .last_error
            .clone()
            .unwrap_or_else(|| "Enter a question".into())),
    }
}

fn lookup(input: &str) -> Option<LanguageQuery> {
    let lower = input.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if let Some(q) = parse_language_query(input) {
        return Some(q);
    }
    if matches!(
        lower.split_whitespace().next(),
        Some("tr" | "translate" | "def" | "define" | "dict")
    ) {
        return None;
    }
    Some(LanguageQuery::Define(input.trim().into()))
}

fn definition(entry: &DictionaryEntry) -> String {
    let mut parts = entry.definitions.clone();
    if !entry.synonyms.is_empty() {
        parts.push(format!("Similar · {}", entry.synonyms.join(", ")));
    }
    if !entry.example.is_empty() {
        parts.push(entry.example.clone());
    }
    parts.join("\n")
}

fn local_value(app: &App, input: &str) -> Option<String> {
    let translator = &app.suite.palette.translator;
    match lookup(input)? {
        LanguageQuery::Define(word) => translator
            .dictionary
            .lookup(&word)
            .map(|entry| definition(&entry)),
        LanguageQuery::Translate { target_lang, text } => {
            if let Some(value) = offline_phrasebook_lookup(&text, target_lang.iso) {
                return Some(value.to_owned());
            }
            translator
                .last_translation
                .as_ref()
                .filter(|r| r.source_text == text && r.target_lang == target_lang.iso)
                .map(|r| r.translated_text.clone())
        }
    }
}

pub(super) fn language_page(app: &App, input: &str) -> Page {
    let state = &app.actions.input.ask;
    let dict = &app.suite.palette.translator.dictionary;
    let mut page = Page::new(
        format!(
            "Offline · {} entries · Phrasebook in 8 languages",
            dict.entry_count()
        ),
        "Type a word or tr es Good morning",
    );
    if state.translation.is_some() {
        page.row(
            2,
            "Stop waiting for the translation",
            "The request may already have been sent",
        );
    }
    match lookup(input) {
        Some(LanguageQuery::Define(word)) => {
            if let Some(entry) = dict.lookup(&word) {
                page.row(
                    1,
                    format!("{}   {}", entry.word, entry.phonetic),
                    format!("{} · Copy entry", entry.part_of_speech),
                );
                answer(&mut page, 1, &definition(&entry));
            } else {
                page.summary = "No exact match in the offline dictionary".into();
                for (i, entry) in dict.suggest(&word, 8).iter().enumerate() {
                    page.row(
                        20 + i as u32,
                        &entry.word,
                        entry.definitions.first().map_or("", String::as_str),
                    );
                }
            }
        }
        Some(LanguageQuery::Translate { target_lang, text }) => {
            if let Some(result) = local_value(app, input) {
                let source = if offline_phrasebook_lookup(&text, target_lang.iso).is_some() {
                    "Offline phrasebook"
                } else {
                    "Provider result"
                };
                page.row(
                    1,
                    format!("{} · {}", target_lang.name, source),
                    "Copy translation",
                );
                answer(&mut page, 1, &result);
            } else {
                page.summary = format!("{} · No offline match", target_lang.name);
                if state.translated_query == input {
                    if let Some(e) = &state.translation_error {
                        page.row(0, "Translation failed", e);
                    }
                }
                if state.translation.is_none() {
                    page.confirm(
                        3,
                        "Send to local LibreTranslate",
                        "localhost:5000 · Send this text once",
                    );
                    page.confirm(
                        4,
                        "Send to DeepL API Free",
                        "Online · Windows credential Glint/Translator/deepl",
                    );
                }
            }
        }
        None => {
            if !input.trim().is_empty() {
                page.summary = "Use a supported language code followed by text".into();
            }
            page.row(5, "Define a word", "Try ephemeral");
            page.row(6, "Translate an English phrase", "Try tr es Good morning");
            page.row(
                7,
                "Phrasebook languages",
                "ja · es · fr · de · ko · zh · it · pt",
            );
        }
    }
    page
}

pub(super) fn language_run(app: &mut App, key: u32, input: &str) -> Outcome {
    match key {
        1 => copy(&local_value(app, input).ok_or("Look up a word first")?),
        2 => {
            app.actions.input.ask.translation = None;
            Ok("Stopped waiting".into())
        }
        3 | 4 => {
            let Some(LanguageQuery::Translate { target_lang, text }) = lookup(input) else {
                return Err("Use tr, a language and a phrase".into());
            };
            let state = &mut app.actions.input.ask;
            if state.translation.is_some() {
                return Err("A translation is pending".into());
            }
            let provider = if key == 3 {
                TranslationProvider::default()
            } else {
                TranslationProvider::DeepL {
                    endpoint: "https://api-free.deepl.com/v2/translate".into(),
                }
            };
            state.translated_query = input.into();
            state.translation_error = None;
            state.translation = Some(Job::start(&app.suite.bus, move |_| {
                translate_with_provider(&provider, &text, target_lang, &WinCredSecretStore)
            })?);
            Ok(String::new())
        }
        5..=7 => {
            set_input(
                app,
                match key {
                    5 => "ephemeral",
                    6 => "tr es Good morning",
                    _ => "tr ",
                }
                .into(),
            );
            Ok(String::new())
        }
        20..=27 => {
            let Some(LanguageQuery::Define(word)) = lookup(input) else {
                return Err("Choose a word".into());
            };
            let entry = app
                .suite
                .palette
                .translator
                .dictionary
                .suggest(&word, 8)
                .get((key - 20) as usize)
                .ok_or("Choose a suggestion")?
                .word
                .clone();
            set_input(app, entry);
            Ok(String::new())
        }
        _ => Err(app
            .actions
            .input
            .ask
            .translation_error
            .clone()
            .unwrap_or_else(|| "Choose a result".into())),
    }
}

pub(super) fn tick(app: &mut App) {
    let show_ai = active(app, AI) && app.suite.config.is_enabled(AI);
    let show_translation = active(app, LANGUAGE) && app.suite.config.is_enabled(LANGUAGE);
    let state = &mut app.actions.input.ask;
    let ai = &mut app.suite.palette.ai_ask;
    let mut changed = false;
    if !show_ai {
        state.ai = None;
        ai.streaming = false;
        ai.streamed_response.clear();
        ai.last_error = None;
        if Arc::strong_count(&state.progress) > 1
            || state.progress.try_lock().is_ok_and(|s| !s.is_empty())
        {
            state.progress = Arc::default();
        }
    } else if let Some(result) = Job::take(&mut state.ai) {
        ai.streaming = false;
        match result {
            Ok(answer) => ai.streamed_response = answer,
            Err(e) => ai.last_error = Some(e),
        }
        state.progress = Arc::default();
        changed = true;
    } else if ai.streaming {
        if let Ok(buffer) = state.progress.try_lock() {
            if buffer.len() != ai.streamed_response.len() {
                ai.streamed_response.clone_from(&buffer);
                changed = true;
            }
        }
    }
    let mut translated = false;
    if !show_translation {
        state.translation = None;
        state.translated_query.clear();
        state.translation_error = None;
        app.suite.palette.translator.last_translation = None;
    } else if let Some(result) = Job::take(&mut state.translation) {
        match result {
            Ok(t) => app.suite.palette.translator.last_translation = Some(t),
            Err(e) => state.translation_error = Some(e),
        }
        translated = true;
    }
    if changed {
        refresh(app, AI);
    }
    if translated {
        refresh(app, LANGUAGE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_explicit_context_is_attached() {
        assert_eq!(prompt("summarize").unwrap(), ("summarize", None));
        assert_eq!(
            prompt("summarize || pasted text").unwrap(),
            ("summarize", Some("pasted text"))
        );
        assert!(prompt(" || ignored").is_err());
        assert!(prompt("question || ").is_err());
    }
    #[test]
    fn offline_examples_and_incomplete_queries() {
        assert!(lookup("tr unknown Hello").is_none());
        assert!(lookup("tr es").is_none());
        assert!(matches!(
            lookup("tr es Good morning"),
            Some(LanguageQuery::Translate { .. })
        ));
        assert!(matches!(
            lookup("ephemeral"),
            Some(LanguageQuery::Define(_))
        ));
        assert_eq!(lines("a🥐\nשלום"), ["a🥐", "שלום"]);
    }
}
