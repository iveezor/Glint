//! Route Win+Tab to Workspace and optionally a bare Windows tap to Home.
//!
//! The shell still sees ordinary modifier downs and unrelated chords. No key
//! history, character translation, app injection or system settings changes.
use crate::suite::{
    vaults::hotkey_remap::{parse_vk_name, KeyChord, ModifierMask},
    SuiteConfig,
};
use std::{
    cell::Cell,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::JoinHandle,
};
use windows::Win32::{
    Foundation::*,
    Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY},
    System::{
        LibraryLoader::GetModuleHandleW,
        Threading::{
            GetCurrentThreadId, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
        },
    },
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

pub const TOGGLE: u32 = WM_APP + 5;
pub const WORKSPACE: u32 = WM_APP + 106;

/// Conflict-safe Glint 1.0 global hotkey binding registered via `RegisterHotKey(MOD_NOREPEAT)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SuiteHotkeySpec {
    pub id: i32,
    pub feature: crate::suite::FeatureId,
    pub mods: HOT_KEY_MODIFIERS,
    pub vk: u32,
    pub label: &'static str,
}

/// All 12 conflict-safe Glint 1.0 Suite global hotkeys (IDs `101..=112`, strictly gated by
/// Gaming Auto-Yield `#20` and `SuiteConfig::is_enabled`).
pub const SUITE_HOTKEYS: [SuiteHotkeySpec; 12] = [
    SuiteHotkeySpec {
        id: 101,
        feature: crate::suite::FeatureId::F01CommandPalette,
        mods: HOT_KEY_MODIFIERS(MOD_NOREPEAT.0 | MOD_ALT.0),
        vk: VK_SPACE.0 as u32,
        label: "Alt+Space",
    },
    SuiteHotkeySpec {
        id: 102,
        feature: crate::suite::FeatureId::F02ClipboardVault,
        mods: HOT_KEY_MODIFIERS(MOD_NOREPEAT.0 | MOD_WIN.0 | MOD_SHIFT.0),
        vk: 0x56, // 'V'
        label: "Win+Shift+V",
    },
    SuiteHotkeySpec {
        id: 103,
        feature: crate::suite::FeatureId::F03AudioStudio,
        mods: HOT_KEY_MODIFIERS(MOD_NOREPEAT.0 | MOD_CONTROL.0 | MOD_SHIFT.0),
        vk: 0x4D, // 'M'
        label: "Ctrl+Shift+M",
    },
    SuiteHotkeySpec {
        id: 104,
        feature: crate::suite::FeatureId::F05CaptureStudio,
        mods: HOT_KEY_MODIFIERS(MOD_NOREPEAT.0 | MOD_WIN.0 | MOD_SHIFT.0),
        vk: 0x53, // 'S'
        label: "Win+Shift+S",
    },
    SuiteHotkeySpec {
        id: 105,
        feature: crate::suite::FeatureId::F26ColorPickerRuler,
        mods: HOT_KEY_MODIFIERS(MOD_NOREPEAT.0 | MOD_WIN.0 | MOD_SHIFT.0),
        vk: 0x43, // 'C'
        label: "Win+Shift+C",
    },
    SuiteHotkeySpec {
        id: 106,
        feature: crate::suite::FeatureId::F30WindowPinPip,
        mods: HOT_KEY_MODIFIERS(MOD_NOREPEAT.0 | MOD_WIN.0 | MOD_CONTROL.0),
        vk: 0x54, // 'T'
        label: "Win+Ctrl+T",
    },
    SuiteHotkeySpec {
        id: 107,
        feature: crate::suite::FeatureId::F21PowerOverlay,
        mods: HOT_KEY_MODIFIERS(MOD_NOREPEAT.0 | MOD_CONTROL.0 | MOD_ALT.0),
        vk: VK_END.0 as u32,
        label: "Ctrl+Alt+End",
    },
    SuiteHotkeySpec {
        id: 108,
        feature: crate::suite::FeatureId::F42StreamerShield,
        mods: HOT_KEY_MODIFIERS(MOD_NOREPEAT.0 | MOD_WIN.0 | MOD_SHIFT.0),
        vk: 0x42, // 'B'
        label: "Win+Shift+B",
    },
    SuiteHotkeySpec {
        id: 109,
        feature: crate::suite::FeatureId::F15EmojiPicker,
        mods: HOT_KEY_MODIFIERS(MOD_NOREPEAT.0 | MOD_WIN.0 | MOD_SHIFT.0),
        vk: 0x45, // 'E'
        label: "Win+Shift+E",
    },
    SuiteHotkeySpec {
        id: 110,
        feature: crate::suite::FeatureId::F08GlintPocket,
        mods: HOT_KEY_MODIFIERS(MOD_NOREPEAT.0 | MOD_WIN.0 | MOD_SHIFT.0),
        vk: 0x50, // 'P'
        label: "Win+Shift+P",
    },
    SuiteHotkeySpec {
        id: 111,
        feature: crate::suite::FeatureId::F11MaterialStudio,
        mods: HOT_KEY_MODIFIERS(MOD_NOREPEAT.0 | MOD_WIN.0 | MOD_SHIFT.0),
        vk: 0x4D, // 'M'
        label: "Win+Shift+M",
    },
    SuiteHotkeySpec {
        id: 112,
        feature: crate::suite::FeatureId::F20GamingAutoYield,
        mods: HOT_KEY_MODIFIERS(MOD_NOREPEAT.0 | MOD_WIN.0 | MOD_SHIFT.0),
        vk: 0x47, // 'G'
        label: "Win+Shift+G",
    },
];

pub fn suite_hotkey_by_id(id: i32) -> Option<SuiteHotkeySpec> {
    SUITE_HOTKEYS.into_iter().find(|h| h.id == id)
}

/// Unlike the permissive import parser, require one final key and unique modifiers.
pub(crate) fn parse_shortcut(value: &str) -> Option<KeyChord> {
    let mut parts = value.split('+').map(str::trim);
    let vk = parse_vk_name(parts.next_back()?)?;
    if matches!(
        VIRTUAL_KEY(vk),
        VK_CONTROL | VK_SHIFT | VK_MENU | VK_LWIN | VK_RWIN | VK_CAPITAL | VK_F12
    ) {
        return None;
    }
    let mut mods = ModifierMask::NONE;
    for part in parts {
        let flag = match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => ModifierMask::CTRL,
            "alt" => ModifierMask::ALT,
            "shift" => ModifierMask::SHIFT,
            "win" => ModifierMask::WIN,
            "hyper" if mods.is_empty() => ModifierMask::HYPER,
            _ => return None,
        };
        if mods.contains(flag) {
            return None;
        }
        mods |= flag;
    }
    if mods.is_empty()
        || mods == ModifierMask::SHIFT
        || (vk == VK_TAB.0 && (mods == ModifierMask::ALT || mods == ModifierMask::WIN))
    {
        return None;
    }
    Some(KeyChord::new(mods, vk))
}

pub(crate) fn modifiers(chord: KeyChord) -> HOT_KEY_MODIFIERS {
    let mut flags = MOD_NOREPEAT;
    for (mask, flag) in [
        (ModifierMask::ALT, MOD_ALT),
        (ModifierMask::SHIFT, MOD_SHIFT),
        (ModifierMask::CTRL, MOD_CONTROL),
        (ModifierMask::WIN, MOD_WIN),
    ] {
        if chord.modifiers.contains(mask) {
            flags |= flag;
        }
    }
    flags
}

pub(crate) fn configured_shortcut(spec: SuiteHotkeySpec, config: &SuiteConfig) -> Option<KeyChord> {
    if !config.is_enabled(crate::suite::FeatureId::F38HotkeyRemapper) {
        return parse_shortcut(spec.label);
    }
    parse_shortcut(
        config
            .hotkey_overrides
            .get(&spec.feature)
            .map_or(spec.label, String::as_str),
    )
}

/// Return only the bindings actually acquired from Windows. Avoid claiming the
/// OS default chords named in feature metadata when the shell specifies others.
pub(crate) unsafe fn register_enabled_suite_hotkeys(hwnd: HWND, config: &SuiteConfig) -> Vec<i32> {
    let mut active = Vec::with_capacity(SUITE_HOTKEYS.len());
    for spec in SUITE_HOTKEYS {
        if !config.is_enabled(spec.feature) {
            continue;
        }
        let Some(chord) = configured_shortcut(spec, config) else {
            continue;
        };
        if RegisterHotKey(Some(hwnd), spec.id, modifiers(chord), u32::from(chord.vk)).is_ok() {
            active.push(spec.id);
        }
    }
    active
}

pub unsafe fn unregister_suite_hotkeys(hwnd: HWND, ids: &[i32]) {
    for &id in ids {
        let _ = UnregisterHotKey(Some(hwnd), id);
    }
}
const MARK: usize = 0x474C_494E_5457_494E;
const MASK: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);
pub static ENABLED: AtomicBool = AtomicBool::new(false);
pub(crate) static EXPLORER_SPACE: AtomicBool = AtomicBool::new(false);
pub(crate) const QUICK_LOOK: i32 = 2101;
thread_local! {
    static TARGET: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static STATE: Cell<Tap> = const { Cell::new(Tap{held:0,chord:false}) };
}

#[derive(Clone, Copy, Debug, Default)]
struct Tap {
    held: u16,
    chord: bool,
}
impl Tap {
    fn event(&mut self, key: u16, down: bool, modified: bool) -> bool {
        let win = key == VK_LWIN.0 || key == VK_RWIN.0;
        if !win {
            if self.held != 0 && down {
                self.chord = true;
            }
            return false;
        }
        if down {
            if self.held == 0 {
                self.held = key;
                self.chord = modified;
            } else if self.held != key {
                self.chord = true;
            }
            return false;
        }
        if key != self.held {
            return false;
        }
        let solo = !self.chord && !modified;
        *self = Self::default();
        solo
    }
}
fn input(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                dwExtraInfo: MARK,
                ..Default::default()
            },
        },
    }
}
unsafe fn foreground_elevated() -> bool {
    let fg = GetForegroundWindow();
    if fg.is_invalid() {
        return false;
    }
    let mut pid = 0;
    GetWindowThreadProcessId(fg, Some(&mut pid));
    if pid == 0 || pid == std::process::id() {
        return false;
    }
    let process = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
        Ok(h) => h,
        Err(e) => return e.code() == E_ACCESSDENIED,
    };
    let mut token = HANDLE::default();
    let elevated = match OpenProcessToken(process, TOKEN_QUERY, &mut token) {
        Ok(()) => {
            let mut info = TOKEN_ELEVATION::default();
            let mut len = 0u32;
            let ok = GetTokenInformation(
                token,
                TokenElevation,
                Some((&mut info as *mut TOKEN_ELEVATION).cast()),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut len,
            )
            .is_ok();
            let _ = CloseHandle(token);
            ok && info.TokenIsElevated != 0
        }
        Err(e) => e.code() == E_ACCESSDENIED,
    };
    let _ = CloseHandle(process);
    elevated
}
/// Only named shell commands selected from Glint use this path.
/// Tag both sides of each chord so the bare-Win router ignores them.
pub fn shell_shortcut(key: VIRTUAL_KEY, shift: bool) -> bool {
    send_chord(key, shift, false)
}
/// Official Windows virtual-desktop chord (`Win + Ctrl + key`).
pub fn desktop_shortcut(key: VIRTUAL_KEY) -> bool {
    send_chord(key, false, true)
}
fn send_chord(key: VIRTUAL_KEY, shift: bool, ctrl: bool) -> bool {
    unsafe {
        if [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN, key]
            .iter()
            .any(|v| GetAsyncKeyState(v.0 as i32) < 0)
        {
            return false;
        }
        let mut keys = Vec::with_capacity(4);
        keys.push(VK_LWIN);
        if ctrl {
            keys.push(VK_CONTROL);
        }
        if shift {
            keys.push(VK_SHIFT);
        }
        keys.push(key);
        let event = |v: VIRTUAL_KEY, up: bool| {
            let ext = matches!(v, VK_LWIN | VK_RWIN | VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN);
            let scan = MapVirtualKeyW(v.0 as u32, MAPVK_VK_TO_VSC) as u16;
            let mut flags = KEYBD_EVENT_FLAGS(0);
            if ext {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            if up {
                flags |= KEYEVENTF_KEYUP;
            }
            input(v, scan, flags)
        };
        let batch = keys
            .iter()
            .map(|&v| event(v, false))
            .chain(keys.iter().rev().map(|&v| event(v, true)))
            .collect::<Vec<_>>();
        let sent = SendInput(&batch, size_of::<INPUT>() as i32) as usize;
        if sent > 0 && sent < batch.len() {
            let held = sent.min(batch.len() - sent);
            let _ = SendInput(&batch[batch.len() - held..], size_of::<INPUT>() as i32);
        }
        sent == batch.len()
    }
}
// Only a plain Win+Tab chord is claimed. Let shifted shortcuts through,
// pair the swallowed down/up and ignore hardware key repeats.
#[derive(Default, Copy, Clone)]
struct Switch {
    tab: bool,
    mask: u16,
}
impl Switch {
    fn event(&mut self, key: u16, down: bool, win: u16, active: bool) -> (bool, bool) {
        if key != VK_TAB.0 {
            return (false, false);
        }
        if self.tab {
            self.tab = down;
            return (true, false);
        }
        if active && win != 0 && down {
            self.tab = true;
            self.mask = win;
            return (true, true);
        }
        (false, false)
    }
}
thread_local! {
    static SWITCH:Cell<Switch>=const{Cell::new(Switch{tab:false,mask:0})};
}

unsafe extern "system" fn tap(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let data = &*(l.0 as *const KBDLLHOOKSTRUCT);
        if data.dwExtraInfo != MARK {
            let vk = data.vkCode as u16;
            let down = matches!(w.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            if crate::actions::windows::switch_key(TARGET.get(), data, down) {
                return LRESULT(1);
            }
            // Never consume Space. Limit wakeups to a physical, unmodified press
            // in Explorer. The UI thread checks the actual focused list item.
            if vk == VK_SPACE.0
                && down
                && !data.flags.contains(LLKHF_INJECTED)
                && EXPLORER_SPACE.load(Ordering::Relaxed)
                && [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN, VK_SPACE]
                    .iter()
                    .all(|k| GetAsyncKeyState(k.0 as i32) >= 0)
            {
                let fg = GetForegroundWindow();
                let mut class = [0u16; 32];
                let len = GetClassNameW(fg, &mut class);
                if len > 0
                    && class[..len as usize]
                        .iter()
                        .copied()
                        .eq("CabinetWClass".encode_utf16())
                {
                    let _ = PostMessageW(
                        Some(TARGET.get()),
                        WM_HOTKEY,
                        WPARAM(QUICK_LOOK as usize),
                        LPARAM(0),
                    );
                }
            }
            let mut tap = STATE.get();
            let win = vk == VK_LWIN.0 || vk == VK_RWIN.0;
            if tap.held != 0 || win || vk == VK_TAB.0 {
                let mut switch = SWITCH.get();
                // Recover if the tracked Win key was released on a secure desktop
                // (e.g. Win+L or UAC) where this hook never saw its KEYUP.
                if tap.held != 0 && down && win && GetAsyncKeyState(tap.held as i32) >= 0 {
                    tap = Tap::default();
                    switch = Switch::default();
                    SWITCH.set(switch);
                }
                let active = !crate::shell::HIDDEN.load(Ordering::Relaxed);
                let modified = (win || vk == VK_TAB.0)
                    && [VK_CONTROL, VK_MENU, VK_SHIFT]
                        .iter()
                        .any(|k| GetAsyncKeyState(k.0 as i32) < 0);
                let allow_switch = active
                    && !modified
                    && (vk != VK_TAB.0
                        || !down
                        || tap.held == 0
                        || switch.tab
                        || !foreground_elevated());
                let (claim, send) = switch.event(vk, down, tap.held, allow_switch);
                let solo = tap.event(
                    vk,
                    down,
                    !active || modified || !ENABLED.load(Ordering::Relaxed),
                );
                STATE.set(tap);
                if claim
                    && (!send
                        || PostMessageW(Some(TARGET.get()), WORKSPACE, WPARAM(0), LPARAM(0))
                            .is_ok())
                {
                    SWITCH.set(switch);
                    return LRESULT(1);
                }
                let mask = win && !down && switch.mask == vk;
                if mask {
                    switch.mask = 0;
                    SWITCH.set(switch);
                }
                if (solo || mask) && !foreground_elevated() {
                    // Explorer saw the Win down but not the consumed Tab.
                    // Mask Start, then pass the corresponding release once.
                    let seq = [
                        input(MASK, 0, KEYBD_EVENT_FLAGS(0)),
                        input(MASK, 0, KEYEVENTF_KEYUP),
                        input(
                            VIRTUAL_KEY(vk),
                            data.scanCode as u16,
                            KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP,
                        ),
                    ];
                    let sent = SendInput(&seq, size_of::<INPUT>() as i32);
                    if sent == seq.len() as u32 {
                        if solo && !mask {
                            let _ = PostMessageW(Some(TARGET.get()), TOGGLE, WPARAM(0), LPARAM(0));
                        }
                        return LRESULT(1);
                    }
                    if sent == 1 {
                        let up = [input(MASK, 0, KEYEVENTF_KEYUP)];
                        let _ = SendInput(&up, size_of::<INPUT>() as i32);
                    }
                }
            }
        }
    }
    CallNextHookEx(None, code, w, l)
}
pub struct Router {
    thread: u32,
    handle: Option<JoinHandle<()>>,
}
impl Router {
    pub fn install(hwnd: HWND) -> Option<Self> {
        let target = hwnd.0 as usize;
        let (tx, rx) = mpsc::sync_channel(1);
        let handle = std::thread::Builder::new()
            .name("Glint shortcuts".into())
            .spawn(move || unsafe {
                TARGET.set(HWND(target as _));
                let module = GetModuleHandleW(None).ok().map(Into::into);
                let Ok(hook) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(tap), module, 0) else {
                    return;
                };
                let mut msg = MSG::default();
                let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                if tx.send(GetCurrentThreadId()).is_ok() {
                    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                        DispatchMessageW(&msg);
                    }
                }
                let _ = UnhookWindowsHookEx(hook);
            })
            .ok()?;
        let Ok(thread) = rx.recv() else {
            let _ = handle.join();
            return None;
        };
        Some(Self {
            thread,
            handle: Some(handle),
        })
    }
}
impl Drop for Router {
    fn drop(&mut self) {
        unsafe {
            ENABLED.store(false, Ordering::Relaxed);
            let _ = PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workspace_once_per_press() {
        for win in [VK_LWIN.0, VK_RWIN.0] {
            let mut s = Switch::default();
            let tab = VK_TAB.0;
            assert_eq!(s.event(tab, true, 0, true), (false, false));
            assert_eq!(s.event(tab, true, win, false), (false, false));
            assert_eq!(s.event(tab, true, win, true), (true, true));
            assert_eq!(s.event(tab, true, win, true), (true, false));
            assert_eq!(s.event(tab, false, 0, false), (true, false));
            assert_eq!(s.event(tab, false, 0, true), (false, false));
            assert_eq!(s.event(tab, true, win, true), (true, true));
        }
    }
    #[test]
    fn both_windows_keys_and_repeat() {
        for k in [VK_LWIN.0, VK_RWIN.0] {
            let mut t = Tap::default();
            assert!(!t.event(k, true, false));
            assert!(!t.event(k, true, false));
            assert!(t.event(k, false, false));
            assert!(!t.event(k, false, false));
        }
    }
    #[test]
    fn shortcuts_are_not_taps() {
        for other in [
            VK_E, VK_D, VK_R, VK_L, VK_LEFT, VK_TAB, VK_SPACE, VK_SHIFT, VK_RWIN,
        ] {
            let mut t = Tap::default();
            t.event(VK_LWIN.0, true, false);
            assert!(!t.event(other.0, true, false));
            assert!(!t.event(other.0, false, false));
            assert!(!t.event(VK_LWIN.0, false, false));
        }
        let mut t = Tap::default();
        t.event(VK_RWIN.0, true, true);
        assert!(!t.event(VK_RWIN.0, false, false));
    }
    #[test]
    fn suite_hotkeys_are_unique_norepeat_and_resolvable() {
        use std::collections::HashSet;
        assert_eq!(SUITE_HOTKEYS.len(), 12);
        let mut ids = HashSet::new();
        let mut chords = HashSet::new();
        for spec in SUITE_HOTKEYS {
            let chord = configured_shortcut(spec, &SuiteConfig::default()).unwrap();
            assert_eq!(u32::from(chord.vk), spec.vk);
            assert_eq!(modifiers(chord), spec.mods);
            assert!((101..=112).contains(&spec.id));
            assert!(ids.insert(spec.id), "duplicate hotkey id {}", spec.id);
            assert!(
                chords.insert((spec.mods.0, spec.vk)),
                "duplicate hotkey chord for {}",
                spec.label
            );
            assert_ne!(
                spec.mods.0 & MOD_NOREPEAT.0,
                0,
                "hotkey {} must include MOD_NOREPEAT",
                spec.label
            );
            assert_eq!(suite_hotkey_by_id(spec.id), Some(spec));
        }
        assert_eq!(suite_hotkey_by_id(1), None);
        assert_eq!(suite_hotkey_by_id(999), None);
    }
    #[test]
    fn hotkey_overrides_require_a_complete_modified_chord() {
        for bad in [
            "A",
            "Shift+L",
            "Ctrl++A",
            "Alt+A+B",
            "Ctrl+Ctrl+X",
            "Ctrl+Win",
            "Ctrl+F12",
        ] {
            assert_eq!(parse_shortcut(bad), None);
        }
        let mut cfg = SuiteConfig::default();
        let spec = SUITE_HOTKEYS[0];
        cfg.hotkey_overrides
            .insert(spec.feature, "Ctrl + Shift + K".into());
        let ch = configured_shortcut(spec, &cfg).unwrap();
        assert_eq!(ch.vk, VK_K.0);
        assert_eq!(modifiers(ch), MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT);
        cfg.set_enabled(crate::suite::FeatureId::F38HotkeyRemapper, false);
        assert_eq!(configured_shortcut(spec, &cfg), parse_shortcut(spec.label));
    }
}
