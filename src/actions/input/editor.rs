//! Selection-only expansion. No key log, clipboard scraping or simulated Backspace.
use super::{copy, set_input, Job, Outcome, Page};
use crate::{
    model::Mode,
    suite::{
        vaults::{
            emoji_studio::{encode_utf16_unicode_inputs, EmojiStudio, PickerTab, SkinTone},
            hotkey_remap::{is_foreground_elevated, query_foreground_exe},
            snippets::{
                self, EvalContext, EvaluatedSnippet, LocalDateTime, SnippetEngine, SnippetEntry,
                SnippetPack, TemplateEvalResult,
            },
        },
        FeatureId::{self, *},
    },
    App,
};
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::HWND,
    System::Com::*,
    UI::{Accessibility::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

#[derive(Default)]
pub(super) struct Editor {
    target: Option<Target>,
    feature: Option<FeatureId>,
    sending: Option<Job<()>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Target {
    hwnd: isize,
    pid: u32,
    focus: isize,
}

impl Target {
    fn new(hwnd: HWND) -> Option<Self> {
        unsafe {
            let mut pid = 0;
            let thread = GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if thread == 0
                || pid == 0
                || pid == std::process::id()
                || !IsWindowVisible(hwnd).as_bool()
            {
                return None;
            }
            let mut info = GUITHREADINFO {
                cbSize: size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            GetGUIThreadInfo(thread, &mut info).ok()?;
            if info.hwndFocus.is_invalid() {
                return None;
            }
            Some(Self {
                hwnd: hwnd.0 as isize,
                pid,
                focus: info.hwndFocus.0 as isize,
            })
        }
    }

    pub(super) fn current() -> Option<Self> {
        Self::new(unsafe { GetForegroundWindow() })
    }

    pub(super) fn check(self, stop: &AtomicBool) -> Result<(), String> {
        if stop.load(Ordering::Acquire) || Self::current() != Some(self) {
            return Err("Focus changed. Nothing sent.".into());
        }
        Ok(())
    }
}

fn capture_target(app: &mut App, id: FeatureId) {
    if !super::active(app, id) {
        app.actions.input.editor.target =
            Target::current().or_else(|| Target::new(crate::PREVIOUS.get()));
    }
}

fn emoji_query(input: &str) -> (bool, Option<PickerTab>, &str) {
    let input = input.trim();
    let (copy_only, query) = input
        .strip_prefix("copy ")
        .map_or((false, input), |q| (true, q));
    let (first, rest) = query.split_once(' ').unwrap_or((query, ""));
    let tab = (!first.is_empty())
        .then(|| PickerTab::parse(first))
        .flatten();
    (
        copy_only,
        tab,
        if tab.is_some() { rest.trim() } else { query },
    )
}

pub(super) fn emoji_page(app: &mut App, input: &str) -> Page {
    capture_target(app, F15EmojiPicker);
    let (copy_only, tab, query) = emoji_query(input);
    let picker = &app.suite.vaults.emoji;
    let hits = picker.search(query, tab, usize::MAX);
    let verb = if copy_only { "Copy" } else { "Insert" };
    let mut page = Page::new(
        format!(
            "{} matches · {verb} · Use “copy heart” for the clipboard",
            hits.len()
        ),
        "Search by name, symbols, kaomoji or emoji",
    );
    page.row(
        1,
        format!("Skin tone · {}", tone_label(picker)),
        "Cycle through the six tones",
    );
    for (i, hit) in hits.iter().enumerate() {
        page.row(
            10 + i as u32,
            format!("{}   {}", hit.glyph, hit.name),
            format!("{verb} · {} · {}", hit.tab.label(), hit.group),
        );
    }
    if !input.trim().is_empty() && page.rows.len() > 1 {
        page.rows.rotate_left(1);
    }
    page
}

fn tone_label(picker: &EmojiStudio) -> &'static str {
    match picker.prefs.skin_tone {
        SkinTone::Default => "Default",
        SkinTone::Light => "Light",
        SkinTone::MediumLight => "Medium light",
        SkinTone::Medium => "Medium",
        SkinTone::MediumDark => "Medium dark",
        SkinTone::Dark => "Dark",
    }
}

pub(super) fn emoji_run(app: &mut App, key: u32, input: &str) -> Outcome {
    let picker = &mut app.suite.vaults.emoji;
    if key == 1 {
        let current = SkinTone::ALL
            .iter()
            .position(|&t| t == picker.prefs.skin_tone)
            .unwrap_or(0);
        picker.set_skin_tone(SkinTone::ALL[(current + 1) % SkinTone::ALL.len()]);
        return Ok(format!("Skin tone · {}", tone_label(picker)));
    }
    let (copy_only, tab, query) = emoji_query(input);
    let hits = picker.search(query, tab, usize::MAX);
    let hit = hits
        .get(key.wrapping_sub(10) as usize)
        .ok_or("Search again")?;
    if copy_only {
        return copy(&hit.glyph);
    }
    send_from_panel(app, F15EmojiPicker, Insertion::Text(hit.glyph.clone()))
}

fn parse_definition(input: &str) -> Option<(&str, &str)> {
    let (trigger, body) = input.split_once('=')?;
    let (trigger, body) = (trigger.trim(), body.trim());
    if !(2..=32).contains(&trigger.len())
        || !trigger.starts_with(';')
        || !trigger[1..]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        || body.is_empty()
        || body.len() > 4096
        || body.contains('\0')
    {
        return None;
    }
    Some((trigger, body))
}

fn split_values(input: &str) -> (&str, Vec<&str>) {
    let mut pieces = input.split('|').map(str::trim);
    (pieces.next().unwrap_or_default(), pieces.collect())
}

fn evaluate(entry: &SnippetEntry, values: &[&str]) -> Result<EvaluatedSnippet, String> {
    if !entry.enabled {
        return Err("Enable this snippet first".into());
    }
    let mut fields = entry.fill_in_fields();
    let mut template = entry.template.clone();
    // Explicitly supplied text only, even for legacy templates referencing the clipboard.
    if template.to_ascii_lowercase().contains("clipboard") {
        for part in template.clone().split("{{").skip(1) {
            if let Some((token, _)) = part.split_once("}}") {
                if token.trim().eq_ignore_ascii_case("clipboard") {
                    template = template.replace(&format!("{{{{{token}}}}}"), "{{pasted_text}}");
                }
            }
        }
        fields = snippets::extract_fill_in_placeholders(&template);
    }
    if values.len() > fields.len() {
        return Err("Too many fill-in values".into());
    }
    let supplied: BTreeMap<_, _> = fields
        .iter()
        .zip(values)
        .filter(|(_, v)| !v.is_empty())
        .map(|(f, v)| (f.key.clone(), (*v).to_owned()))
        .collect();
    let ctx = EvalContext {
        now: LocalDateTime::now_local(),
        clipboard: String::new(),
    };
    match snippets::evaluate_template(&template, &ctx, &supplied, true) {
        TemplateEvalResult::Ready(s)
            if !s.text.is_empty() && s.text.len() <= 8192 && !s.text.contains('\0') =>
        {
            Ok(s)
        }
        TemplateEvalResult::Ready(_) => Err("Use 1–8192 bytes of text".into()),
        TemplateEvalResult::NeedsFillIn { .. } => Err(format!(
            "Enter {} | {}",
            entry.trigger,
            fields
                .iter()
                .map(|f| f.label.as_str())
                .collect::<Vec<_>>()
                .join(" | ")
        )),
    }
}

pub(super) fn snippet_page(app: &mut App, input: &str) -> Page {
    capture_target(app, F19TextSnippets);
    let snippets = &app.suite.vaults.snippets;
    let summary = if app.actions.input.shortcuts.snippets_active() {
        "Select an abbreviation in your editor and press Ctrl+Alt+Space"
    } else {
        "Shortcut unavailable · Select a snippet below to insert it"
    };
    let mut page = Page::new(
        summary,
        "Search or save a snippet like ;hello = Hi {{name}}",
    );
    if let Some((trigger, body)) = parse_definition(input) {
        let verb = if snippets
            .snippets
            .iter()
            .any(|s| s.trigger.eq_ignore_ascii_case(trigger))
        {
            "Update"
        } else {
            "Save"
        };
        page.confirm(1, format!("{verb} {trigger} locally"), body);
        return page;
    }
    let (query, values) = split_values(input);
    for entry in snippets.search(query, None) {
        let Some(i) = snippets.snippets.iter().position(|s| s.id == entry.id) else {
            continue;
        };
        let base = 10 + 4 * i as u32;
        if entry.enabled {
            let description = match evaluate(entry, &values) {
                Ok(expansion) => format!("Insert · {}", expansion.text.replace('\n', " ")),
                Err(why) => why,
            };
            page.row(
                base,
                format!("{}   {}", entry.trigger, entry.title),
                description,
            );
        }
        if !query.is_empty() || !entry.enabled {
            if entry.enabled {
                page.row(
                    base + 1,
                    format!("Copy {}", entry.trigger),
                    "Keep the text in the clipboard",
                );
            }
            page.row(
                base + 2,
                format!("Edit {}", entry.trigger),
                "Load the template into the input field",
            );
            let verb = if entry.enabled { "Disable" } else { "Enable" };
            page.confirm(
                base + 3,
                format!("{verb} {}", entry.trigger),
                "Keep the template in your library",
            );
        }
    }
    page
}

fn save_snippet(engine: &mut SnippetEngine, entry: SnippetEntry) -> Outcome {
    let path = SnippetEngine::snippets_path();
    match SnippetEngine::load_from(&path) {
        Ok(disk) if disk.snippets != engine.snippets => {
            return Err("Snippet file changed. Reopen Glint before saving.".into())
        }
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(format!("Cannot read the snippet file. {e}"))
        }
        _ => {}
    }
    let old = engine.snippets.clone();
    let name = entry.trigger.clone();
    engine.upsert_snippet(entry);
    if let Err(e) = engine.save() {
        engine.snippets = old;
        return Err(e.to_string());
    }
    Ok(format!("Saved {name}"))
}

pub(super) fn snippet_run(app: &mut App, key: u32, input: &str) -> Outcome {
    let engine = &mut app.suite.vaults.snippets;
    if key == 1 {
        let (trigger, template) = parse_definition(input).ok_or("Enter ;trigger = text")?;
        let mut entry = engine
            .snippets
            .iter()
            .find(|s| s.trigger.eq_ignore_ascii_case(trigger))
            .cloned()
            .unwrap_or_else(|| SnippetEntry {
                id: format!("custom-{trigger}"),
                trigger: trigger.into(),
                title: "Personal".into(),
                template: String::new(),
                pack: SnippetPack::Personal,
                enabled: true,
                case_sensitive: false,
                require_word_boundary: true,
                app_scope: vec![],
                use_count: 0,
            });
        entry.template = template.replace("\\n", "\n");
        let result = save_snippet(engine, entry)?;
        set_input(app, trigger.into());
        return Ok(result);
    }
    let n = key.checked_sub(10).ok_or("Choose a snippet")?;
    let mut entry = engine
        .snippets
        .get((n / 4) as usize)
        .ok_or("Snippet changed")?
        .clone();
    let (_, values) = split_values(input);
    match n % 4 {
        0 => {
            let expanded = evaluate(&entry, &values)?;
            send_from_panel(app, F19TextSnippets, Insertion::Ready(entry, expanded))
        }
        1 => copy(&evaluate(&entry, &values)?.text),
        2 => {
            set_input(
                app,
                format!(
                    "{} = {}",
                    entry.trigger,
                    entry.template.replace('\n', "\\n")
                ),
            );
            Ok("Edit the template and press Enter twice to save".into())
        }
        _ => {
            entry.enabled = !entry.enabled;
            save_snippet(engine, entry)
        }
    }
}

enum Insertion {
    Text(String),
    Ready(SnippetEntry, EvaluatedSnippet),
    Selected(Vec<SnippetEntry>),
}

pub(super) fn selected(app: &mut App) -> Outcome {
    let target = Target::current().ok_or("Focus an editor first")?;
    let entries = app.suite.vaults.snippets.snippets.clone();
    queue(app, F19TextSnippets, target, Insertion::Selected(entries))
}

fn send_from_panel(app: &mut App, id: FeatureId, insertion: Insertion) -> Outcome {
    let target = app
        .actions
        .input
        .editor
        .target
        .ok_or("Focus the destination editor before opening Glint")?;
    if crate::PREVIOUS.get().0 as isize != target.hwnd {
        return Err("Destination changed. Reopen the tool.".into());
    }
    app.s.suite_ui.detail = None;
    app.mode(Mode::Bar).map_err(|e| e.to_string())?;
    app.restore_focus();
    queue(app, id, target, insertion)
}

fn queue(app: &mut App, id: FeatureId, target: Target, insertion: Insertion) -> Outcome {
    let editor = &mut app.actions.input.editor;
    if editor.sending.is_some() {
        return Err("Another insertion is pending".into());
    }
    let started = Instant::now();
    editor.sending = Some(Job::start(&app.suite.bus, move |stop| {
        wait_released(target, &stop)?;
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED)
                .ok()
                .map_err(|e| e.to_string())?;
            let result = insert(target, insertion, &stop, started);
            CoUninitialize();
            result
        }
    })?);
    editor.feature = Some(id);
    Ok("Checking the destination editor".into())
}

pub(super) fn wait_released(target: Target, stop: &AtomicBool) -> Result<(), String> {
    for _ in 0..100 {
        target.check(stop)?;
        if modifiers_up() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(8));
    }
    Err("Release the shortcut keys and try again".into())
}

pub(super) fn modifiers_up() -> bool {
    [VK_LWIN, VK_RWIN, VK_CONTROL, VK_SHIFT, VK_MENU]
        .iter()
        .all(|vk| unsafe { GetAsyncKeyState(vk.0 as i32) >= 0 })
}

fn selected_entry<'a>(entries: &'a [SnippetEntry], text: &str) -> Option<&'a SnippetEntry> {
    if text.is_empty() || text.encode_utf16().count() > 32 {
        return None;
    }
    entries.iter().find(|entry| {
        entry.enabled
            && if entry.case_sensitive {
                entry.trigger == text
            } else {
                entry.trigger.eq_ignore_ascii_case(text)
            }
    })
}

unsafe fn selection(focused: &IUIAutomationElement) -> Result<String, String> {
    let text: IUIAutomationTextPattern = focused
        .GetCurrentPatternAs(UIA_TextPatternId)
        .map_err(|_| "This editor does not expose its selection")?;
    let ranges = text
        .GetSelection()
        .map_err(|_| "Cannot read this selection")?;
    if ranges.Length().ok() != Some(1) {
        return Err("Select one abbreviation".into());
    }
    // One extra UTF-16 unit ensures long selections never match by truncation.
    let value = ranges
        .GetElement(0)
        .and_then(|range| range.GetText(33))
        .map_err(|_| "Cannot read this selection")?;
    Ok(value.to_string())
}

unsafe fn insert(
    target: Target,
    insertion: Insertion,
    stop: &AtomicBool,
    started: Instant,
) -> Result<(), String> {
    let blocked = "Choose an editable, non-password field";
    if is_foreground_elevated() {
        return Err("Elevated applications are excluded".into());
    }
    let uia: IUIAutomation =
        CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).map_err(|_| blocked)?;
    let focused = uia.GetFocusedElement().map_err(|_| blocked)?;
    let kind = focused.CurrentControlType().map_err(|_| blocked)?;
    if ![UIA_EditControlTypeId, UIA_DocumentControlTypeId].contains(&kind)
        || focused.CurrentProcessId().ok() != Some(target.pid as i32)
        || focused.CurrentIsPassword().map_err(|_| blocked)?.as_bool()
        || !focused
            .CurrentHasKeyboardFocus()
            .map_err(|_| blocked)?
            .as_bool()
        || !focused.CurrentIsEnabled().map_err(|_| blocked)?.as_bool()
    {
        return Err(blocked.into());
    }
    if let Ok(value) = focused.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
    {
        if value.CurrentIsReadOnly().map_err(|_| blocked)?.as_bool() {
            return Err(blocked.into());
        }
    } else if kind == UIA_DocumentControlTypeId {
        // A document can be a read-only browser or terminal. Require the
        // selected range to positively identify itself as editable.
        let pattern: IUIAutomationTextPattern = focused
            .GetCurrentPatternAs(UIA_TextPatternId)
            .map_err(|_| blocked)?;
        let attr = pattern
            .GetSelection()
            .and_then(|ranges| ranges.GetElement(0))
            .and_then(|range| range.GetAttributeValue(UIA_IsReadOnlyAttributeId))
            .map_err(|_| blocked)?;
        if bool::try_from(&attr).unwrap_or(true) {
            return Err(blocked.into());
        }
    }
    let exe = query_foreground_exe().ok_or(blocked)?;
    target.check(stop)?;
    let mut selected = None;
    let (text, back) = match insertion {
        Insertion::Text(text) => (text, 0),
        Insertion::Ready(entry, expansion) => {
            if !entry.applies_to_app(Some(&exe)) {
                return Err("Snippet unavailable in this app".into());
            }
            (expansion.text, expansion.caret_backtrack_left_arrows)
        }
        Insertion::Selected(entries) => {
            let trigger = selection(&focused)?;
            let entry = selected_entry(&entries, &trigger)
                .ok_or("Select a complete, enabled abbreviation")?;
            if !entry.applies_to_app(Some(&exe)) {
                return Err("Snippet unavailable in this app".into());
            }
            let expansion = evaluate(entry, &[])?;
            selected = Some(trigger);
            (expansion.text, expansion.caret_backtrack_left_arrows)
        }
    };
    let mut batch = encode_utf16_unicode_inputs(&text.replace("\r\n", "\n").replace('\n', "\r"));
    batch.extend(snippets::build_repeated_vk_inputs(VK_LEFT, back));
    if let Some(expected) = selected {
        if selection(&focused)? != expected {
            return Err("Selection changed".into());
        }
    }
    if focused.CurrentIsPassword().map_err(|_| blocked)?.as_bool()
        || !focused
            .CurrentHasKeyboardFocus()
            .map_err(|_| blocked)?
            .as_bool()
        || started.elapsed() > Duration::from_secs(2)
        || !modifiers_up()
    {
        return Err(blocked.into());
    }
    target.check(stop)?;
    if SendInput(&batch, size_of::<INPUT>() as i32) as usize != batch.len() {
        return Err("Windows could not send all the text".into());
    }
    Ok(())
}

pub(super) fn tick(app: &mut App) {
    let editor = &mut app.actions.input.editor;
    if editor
        .feature
        .is_some_and(|id| !app.suite.config.is_enabled(id))
        || app.hidden
        || app.suite.gaming_yield.should_block_edge_wake()
    {
        editor.sending = None;
    }
    if let Some(Err(e)) = Job::take(&mut editor.sending) {
        let _ = app.note(&e);
    }
}

pub(super) fn explorer_item_focused() -> bool {
    if query_foreground_exe().as_deref() != Some("explorer.exe") {
        return false;
    }
    unsafe {
        let Ok(uia) =
            CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
        else {
            return false;
        };
        let Ok(element) = uia.GetFocusedElement() else {
            return false;
        };
        let Some(target) = Target::current() else {
            return false;
        };
        element.CurrentProcessId().ok() == Some(target.pid as i32)
            && element.CurrentIsPassword().is_ok_and(|v| !v.as_bool())
            && element.CurrentHasKeyboardFocus().is_ok_and(|v| v.as_bool())
            && element.CurrentControlType().is_ok_and(|kind| {
                [UIA_ListItemControlTypeId, UIA_DataItemControlTypeId].contains(&kind)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_complete_enabled_selection_expands() {
        let mut entries = snippets::default_starter_snippets();
        assert!(selected_entry(&entries, ";DATE").is_some());
        assert!(selected_entry(&entries, "test;date").is_none());
        assert!(selected_entry(&entries, ";date ").is_none());
        entries
            .iter_mut()
            .find(|e| e.trigger == ";date")
            .unwrap()
            .enabled = false;
        assert!(selected_entry(&entries, ";date").is_none());
    }
    #[test]
    fn snippet_editor_and_fill_ins_are_explicit() {
        assert_eq!(parse_definition(";hi = x=y"), Some((";hi", "x=y")));
        for text in ["hello", "; = x", ";hi =", ";a b = ok"] {
            assert!(parse_definition(text).is_none());
        }
        let mut entry = snippets::default_starter_snippets().remove(0);
        entry.template = "Hi {{name}} {{clipboard}}".into();
        assert!(evaluate(&entry, &["Ada"]).is_err());
        assert_eq!(
            evaluate(&entry, &["Ada", "there"]).unwrap().text,
            "Hi Ada there"
        );
    }
    #[test]
    fn picker_filters_catalog_and_preserves_copy_intent() {
        let (copy, tab, query) = emoji_query("copy symbols arrow");
        assert!(copy);
        assert_eq!(tab, Some(PickerTab::Symbols));
        assert!(!EmojiStudio::new().search(query, tab, 5).is_empty());
    }
}
