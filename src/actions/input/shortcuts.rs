//! RegisterHotKey owns only explicit bindings. Reconcile app-scoped rules on
//! foreground changes, then verify the exact destination again before replay.
use super::{
    editor::{self, Target},
    set_input, Job, Outcome, Page,
};
use crate::{
    suite::{bus::SUITE_WAKE_MSG, vaults::hotkey_remap::*, FeatureId::*, SuiteConfig},
    winkey::{self, configured_shortcut, parse_shortcut, SuiteHotkeySpec, SUITE_HOTKEYS},
    App,
};
use std::{cell::Cell, sync::atomic::Ordering};
use windows::Win32::{
    Foundation::*,
    UI::{
        Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK},
        Input::KeyboardAndMouse::*,
        WindowsAndMessaging::*,
    },
};

const SNIPPET: i32 = 2100;
const FIRST: i32 = 2110;
const LIMIT: usize = 190;
const PREFIX: &str = "glint-live-";
const EXPAND: KeyChord = KeyChord::new(
    ModifierMask(ModifierMask::CTRL.0 | ModifierMask::ALT.0),
    VK_SPACE.0,
);

struct Registration {
    hwnd: HWND,
    id: i32,
    source: KeyChord,
}
impl Drop for Registration {
    fn drop(&mut self) {
        unsafe {
            let _ = UnregisterHotKey(Some(self.hwnd), self.id);
        }
    }
}

thread_local! { static DESTINATION:Cell<HWND>=Cell::default(); }
unsafe extern "system" fn changed(
    _: HWINEVENTHOOK,
    _: u32,
    _: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    let hwnd = DESTINATION.get();
    if !hwnd.is_invalid() {
        let _ = PostMessageW(Some(hwnd), SUITE_WAKE_MSG, WPARAM(0), LPARAM(0));
    }
}

struct ForegroundHook(HWINEVENTHOOK);
impl Drop for ForegroundHook {
    fn drop(&mut self) {
        DESTINATION.set(HWND::default());
        unsafe {
            let _ = UnhookWinEvent(self.0);
        }
    }
}

#[derive(Default)]
pub(super) struct Bindings {
    active: Vec<Registration>,
    hook: Option<ForegroundHook>,
    replay: Option<Job<()>>,
    retry_at: u64,
}

impl Bindings {
    pub(super) fn snippets_active(&self) -> bool {
        self.active.iter().any(|r| r.id == SNIPPET)
    }
}

fn local_rules(engine: &HotkeyRemapper) -> impl Iterator<Item = &RemapRule> {
    engine
        .rules
        .iter()
        .filter(|r| r.id.starts_with(PREFIX))
        .take(LIMIT)
}

fn allowed_target(ch: KeyChord) -> bool {
    // Limit replay to editing and navigation shortcuts, never system sequences,
    // credentials, arbitrary macros, application launches or synthetic Enter.
    matches!(ch.modifiers, ModifierMask::CTRL | ModifierMask::SHIFT)
        && matches!(
            VIRTUAL_KEY(ch.vk),
            VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_HOME | VK_END | VK_PRIOR | VK_NEXT
        )
        || ch.modifiers == ModifierMask::CTRL
            && matches!(
                VIRTUAL_KEY(ch.vk),
                VK_A | VK_B | VK_C | VK_F | VK_G | VK_I | VK_U
            )
}

fn chords(rule: &RemapRule) -> Option<(KeyChord, KeyChord)> {
    let (RemapTrigger::Chord(from), RemapTarget::Chord(to)) = (rule.trigger, &rule.target) else {
        return None;
    };
    (from != *to && parse_shortcut(&from.label()) == Some(from) && allowed_target(*to))
        .then_some((from, *to))
}

fn overlaps(config: &SuiteConfig, ch: KeyChord, skip: Option<i32>) -> bool {
    ch == EXPAND
        || SUITE_HOTKEYS
            .iter()
            .any(|&spec| Some(spec.id) != skip && configured_shortcut(spec, config) == Some(ch))
}

fn collides(engine: &HotkeyRemapper, ch: KeyChord, skip: Option<&str>) -> bool {
    local_rules(engine).any(|r| {
        r.enabled
            && Some(r.id.as_str()) != skip
            && chords(r).is_some_and(|(a, b)| a == ch || b == ch)
    })
}

fn available(app: &App) -> bool {
    !app.s.demo && !app.hidden && !app.suite.gaming_yield.should_block_edge_wake()
}

fn desired(app: &App) -> Vec<(i32, KeyChord)> {
    let mut want = Vec::new();
    if !available(app) {
        return want;
    }
    let config = &app.suite.config;
    let engine = &app.suite.vaults.hotkeys;
    if config.is_enabled(F19TextSnippets) && app.suite.vaults.snippets.enabled {
        want.push((SNIPPET, EXPAND));
    }
    if config.is_enabled(F38HotkeyRemapper)
        && engine.enabled
        && local_rules(engine).any(|r| r.enabled)
    {
        let exe = query_foreground_exe();
        if exe.is_none() || is_foreground_elevated() {
            return want;
        }
        for (i, rule) in local_rules(engine).enumerate() {
            if !rule.enabled || !rule.scope.matches(exe.as_deref()) {
                continue;
            }
            if let Some((from, to)) = chords(rule) {
                if !overlaps(config, from, None)
                    && !overlaps(config, to, None)
                    && !collides(engine, from, Some(&rule.id))
                    && !collides(engine, to, Some(&rule.id))
                {
                    want.push((FIRST + i as i32, from));
                }
            }
        }
    }
    want
}

fn register(hwnd: HWND, id: i32, ch: KeyChord) -> Result<Registration, String> {
    unsafe { RegisterHotKey(Some(hwnd), id, winkey::modifiers(ch), ch.vk.into()) }
        .map_err(|_| format!("{} is unavailable or already in use", ch.label()))?;
    Ok(Registration {
        hwnd,
        id,
        source: ch,
    })
}

pub(super) fn sync(app: &mut App, now: u64) {
    let config = &app.suite.config;
    let remap = available(app) && config.is_enabled(F38HotkeyRemapper);
    winkey::EXPLORER_SPACE.store(
        available(app) && config.is_enabled(F10QuickLook),
        Ordering::Relaxed,
    );
    let want = desired(app);
    let state = &mut app.actions.input.shortcuts;
    let hwnd = app.v.hwnd;
    if remap
        && local_rules(&app.suite.vaults.hotkeys).any(|r| r.enabled && r.scope.is_app_specific())
    {
        if state.hook.is_none() {
            let hook = unsafe {
                SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_SYSTEM_FOREGROUND,
                    None,
                    Some(changed),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                )
            };
            if !hook.is_invalid() {
                DESTINATION.set(hwnd);
                state.hook = Some(ForegroundHook(hook));
            }
        }
    } else {
        state.hook = None;
    }
    let before = state.active.len();
    state.active.retain(|r| want.contains(&(r.id, r.source)));
    if before != state.active.len() || !remap {
        state.replay = None;
    }
    if now >= state.retry_at || before != state.active.len() {
        state.retry_at = 0;
        for (id, ch) in want {
            if !state.active.iter().any(|r| r.id == id) {
                match register(hwnd, id, ch) {
                    Ok(reg) => state.active.push(reg),
                    Err(_) => state.retry_at = now.saturating_add(5000),
                }
            }
        }
    }
    let changed = before != state.active.len();
    if let Some(Err(e)) = Job::take(&mut state.replay) {
        let _ = app.note(&e);
    }
    if changed {
        super::refresh(app, F38HotkeyRemapper);
        super::refresh(app, F19TextSnippets);
    }
}

fn strokes(ch: KeyChord) -> Vec<KeyStroke> {
    let mut keys = ch.modifiers.modifier_vks();
    keys.push(ch.vk);
    keys.iter()
        .copied()
        .map(KeyStroke::down)
        .chain(keys.iter().rev().copied().map(KeyStroke::up))
        .collect()
}

fn replay(app: &mut App, id: i32) -> Outcome {
    let state = &app.actions.input.shortcuts;
    if state.replay.is_some() {
        return Err("Release the previous shortcut".into());
    }
    let registration = state
        .active
        .iter()
        .find(|r| r.id == id)
        .ok_or("Shortcut no longer active")?;
    let target = Target::current().ok_or("Focus a destination app")?;
    let rule = local_rules(&app.suite.vaults.hotkeys)
        .nth((id - FIRST) as usize)
        .ok_or("Rule no longer active")?;
    let (from, to) = chords(rule).ok_or("Unsupported remap")?;
    if registration.source != from || !desired(app).contains(&(id, from)) {
        return Err("Shortcut scope changed".into());
    }
    let scope = rule.scope.clone();
    app.actions.input.shortcuts.replay = Some(Job::start(&app.suite.bus, move |stop| {
        editor::wait_released(target, &stop)?;
        if is_foreground_elevated() || !scope.matches(query_foreground_exe().as_deref()) {
            return Err("Shortcut destination unavailable".into());
        }
        let events = build_keystroke_inputs(&strokes(to));
        target.check(&stop)?;
        if !editor::modifiers_up() || unsafe { GetAsyncKeyState(to.vk.into()) } < 0 {
            return Err("Release the destination keys".into());
        }
        let sent = unsafe { SendInput(&events, size_of::<INPUT>() as i32) } as usize;
        if sent != events.len() {
            if sent > 0 {
                let held = sent.min(events.len() - sent);
                unsafe {
                    SendInput(&events[events.len() - held..], size_of::<INPUT>() as i32);
                }
            }
            return Err("Windows blocked the shortcut".into());
        }
        Ok(())
    })?);
    Ok(String::new())
}

pub(super) fn hotkey(app: &mut App, id: i32) -> bool {
    if !available(app) {
        return false;
    }
    let result = match id {
        SNIPPET
            if app.suite.config.is_enabled(F19TextSnippets)
                && app.actions.input.shortcuts.snippets_active() =>
        {
            editor::selected(app)
        }
        winkey::QUICK_LOOK
            if app.suite.config.is_enabled(F10QuickLook) && editor::explorer_item_focused() =>
        {
            crate::actions::capture::run(app, F10QuickLook, 1, "")
        }
        FIRST..=2299 if app.suite.config.is_enabled(F38HotkeyRemapper) => replay(app, id),
        _ => return false,
    };
    if let Err(e) = result {
        let _ = app.note(&e);
    }
    true
}

enum Edit {
    Shortcut(SuiteHotkeySpec, Option<KeyChord>),
    Remap(RemapRule),
}

fn parse(input: &str) -> Result<Edit, String> {
    let (left, right) = input
        .split_once('=')
        .ok_or("Use #1 = Ctrl+Space or Ctrl+Alt+J = Ctrl+F @ notepad.exe")?;
    let (left, right) = (left.trim(), right.trim());
    if let Some(rank) = left.strip_prefix('#') {
        let spec = SUITE_HOTKEYS
            .into_iter()
            .find(|s| rank.parse::<u8>().ok() == Some(s.feature.meta().rank))
            .ok_or("Choose one of the numbered shortcuts")?;
        let chord = if right.eq_ignore_ascii_case("default") {
            None
        } else {
            Some(parse_shortcut(right).ok_or("Enter a modified shortcut")?)
        };
        return Ok(Edit::Shortcut(spec, chord));
    }
    let (to, scope) = if let Some((to, exe)) = right.split_once('@') {
        let exe = exe.trim().to_ascii_lowercase();
        if !exe.ends_with(".exe") || exe.len() <= 4 || exe.contains(['\\', '/', ':', '@', '*', '?'])
        {
            return Err("Use a filename such as notepad.exe".into());
        }
        (to, AppScope::OnlyIn { apps: vec![exe] })
    } else {
        (right, AppScope::Global)
    };
    let from = parse_shortcut(left).ok_or("Enter a modified source shortcut")?;
    let to = parse_shortcut(to)
        .filter(|c| allowed_target(*c))
        .ok_or("Use Ctrl+A, B, C, F, G, I, U or Ctrl+arrow as the target")?;
    if from == to {
        return Err("Choose a different target".into());
    }
    Ok(Edit::Remap(RemapRule {
        id: format!("{PREFIX}{}-{}", from.modifiers.0, from.vk),
        label: format!("{} → {}", from.label(), to.label()),
        trigger: RemapTrigger::Chord(from),
        target: RemapTarget::Chord(to),
        scope,
        enabled: true,
    }))
}

fn scope_label(scope: &AppScope) -> String {
    match scope {
        AppScope::OnlyIn { apps } => format!("Only in {}", apps.join(", ")),
        AppScope::ExceptIn { apps } => format!("Except in {}", apps.join(", ")),
        AppScope::Global => "All apps".into(),
    }
}

pub(super) fn page(app: &App, input: &str) -> Page {
    let mut p = Page::new(
        "Edit a shortcut by number or map one chord to another",
        "#1 = Ctrl+Space   or   Ctrl+Alt+J = Ctrl+F @ notepad.exe",
    );
    if !input.trim().is_empty() {
        match parse(input) {
            Ok(Edit::Shortcut(s, c)) => p.confirm(
                1,
                format!("Set {}", s.feature.title()),
                c.map_or_else(|| s.label.to_owned(), |ch| ch.label()),
            ),
            Ok(Edit::Remap(rule)) => p.confirm(1, rule.label, scope_label(&rule.scope)),
            Err(e) => p.row(0, "Shortcut format", e),
        }
    }
    let active = &app.actions.input.shortcuts.active;
    for (i, r) in local_rules(&app.suite.vaults.hotkeys).enumerate() {
        let status = if !r.enabled {
            "Off"
        } else if active.iter().any(|reg| reg.id == FIRST + i as i32) {
            "Active"
        } else if r.scope.is_app_specific() {
            "Waiting for app or chord"
        } else {
            "Unavailable"
        };
        p.confirm(
            100 + i as u32,
            &r.label,
            format!(
                "{status} · {} · {}",
                scope_label(&r.scope),
                if r.enabled { "Disable" } else { "Enable" }
            ),
        );
    }
    for spec in SUITE_HOTKEYS {
        let status = if !app.suite.config.is_enabled(spec.feature) {
            "Feature off"
        } else if app.suite_hotkeys.contains(&spec.id) {
            "Active"
        } else {
            "Unavailable"
        };
        let label = configured_shortcut(spec, &app.suite.config)
            .map_or_else(|| "Invalid".into(), KeyChord::label);
        p.row(
            spec.id as u32 + 500,
            format!("#{}   {label}", spec.feature.meta().rank),
            format!("{status} · Edit · {}", spec.feature.title()),
        );
    }
    p
}

fn save_shortcut(app: &mut App, spec: SuiteHotkeySpec, chord: Option<KeyChord>) -> Outcome {
    let mut cfg = app.suite.config.clone();
    if let Some(ch) = chord {
        cfg.hotkey_overrides.insert(spec.feature, ch.label());
    } else {
        cfg.hotkey_overrides.remove(&spec.feature);
    }
    let ch = configured_shortcut(spec, &cfg).ok_or("Invalid chord")?;
    if overlaps(&cfg, ch, Some(spec.id)) || collides(&app.suite.vaults.hotkeys, ch, None) {
        return Err("Chord reserved by another Glint action".into());
    }
    if configured_shortcut(spec, &app.suite.config) != Some(ch)
        || !app.suite_hotkeys.contains(&spec.id)
    {
        drop(register(app.v.hwnd, 2102, ch)?);
    }
    cfg.save().map_err(|e| e.to_string())?;
    app.suite.config = cfg;
    unsafe {
        winkey::unregister_suite_hotkeys(app.v.hwnd, &app.suite_hotkeys);
        app.suite_hotkeys = winkey::register_enabled_suite_hotkeys(app.v.hwnd, &app.suite.config);
    }
    if app.suite.config.is_enabled(spec.feature) && !app.suite_hotkeys.contains(&spec.id) {
        return Err("Saved, but Windows could not register this chord".into());
    }
    Ok(format!("Saved {}", ch.label()))
}

fn save_remap(app: &mut App, rule: RemapRule) -> Outcome {
    let engine = &mut app.suite.vaults.hotkeys;
    let (from, to) = chords(&rule).ok_or("Invalid shortcut")?;
    if rule.enabled {
        for ch in [from, to] {
            if overlaps(&app.suite.config, ch, None) || collides(engine, ch, Some(&rule.id)) {
                return Err("Conflicts with another shortcut or remap".into());
            }
        }
        if !app
            .actions
            .input
            .shortcuts
            .active
            .iter()
            .any(|r| r.source == from)
        {
            drop(register(app.v.hwnd, 2102, from)?);
        }
    }
    if local_rules(engine).count() >= LIMIT && !engine.rules.iter().any(|r| r.id == rule.id) {
        return Err("Remap limit reached".into());
    }
    match HotkeyRemapper::load_from(&HotkeyRemapper::config_path()) {
        Ok(disk) if disk.rules != engine.rules => {
            return Err("Rules changed on disk. Reopen Glint before saving.".into())
        }
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
        _ => {}
    }
    let old = engine.rules.clone();
    engine.upsert_rule(rule);
    if let Err(e) = engine.save() {
        engine.rules = old;
        engine.rebuild_tables();
        return Err(e.to_string());
    }
    app.actions.input.shortcuts.replay = None;
    app.actions.input.shortcuts.retry_at = 0;
    sync(app, 0);
    Ok("Remap saved".into())
}

pub(super) fn run(app: &mut App, key: u32, input: &str) -> Outcome {
    if key >= 600 {
        let spec = winkey::suite_hotkey_by_id((key - 500) as i32).ok_or("Invalid shortcut")?;
        set_input(app, format!("#{} = ", spec.feature.meta().rank));
        return Ok("Enter a chord or type default to reset".into());
    }
    let result = if key >= 100 {
        let mut r = local_rules(&app.suite.vaults.hotkeys)
            .nth((key - 100) as usize)
            .ok_or("Choose a rule")?
            .clone();
        r.enabled = !r.enabled;
        save_remap(app, r)
    } else {
        match parse(input)? {
            Edit::Shortcut(s, ch) => save_shortcut(app, s, ch),
            Edit::Remap(r) => save_remap(app, r),
        }
    }?;
    set_input(app, String::new());
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rules_require_an_explicit_source_and_a_safe_target() {
        for bad in [
            "A = Ctrl+F",
            "Ctrl+J = Ctrl+J",
            "Ctrl+Alt+J = Alt+F4",
            "Ctrl+J = Ctrl+F @ *.exe",
            "#19 = Ctrl+H",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        let Edit::Remap(rule) = parse("Ctrl+Alt+J = Ctrl+F @ notepad.exe").unwrap() else {
            panic!()
        };
        assert!(rule.scope.matches(Some("NOTEPAD.EXE")));
        assert!(!rule.scope.matches(Some("code.exe")));
        let (from, to) = chords(&rule).unwrap();
        let mut engine = HotkeyRemapper::new();
        engine.upsert_rule(rule);
        assert!(collides(&engine, from, None) && collides(&engine, to, None));
        let events = strokes(to);
        assert_eq!(events.len(), 4);
        assert_eq!(events[0].vk, events[3].vk);
        assert!(events[0].down && !events[3].down);
    }
}
