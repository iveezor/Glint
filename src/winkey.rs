//! Route Win+Tab to Workspace and optionally a bare Windows tap to Home.
//!
//! The shell still sees ordinary modifier downs and unrelated chords. No key
//! history, character translation, app injection or system settings changes.
use std::{
    cell::Cell,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};
use windows::Win32::{
    Foundation::*,
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

pub const TOGGLE: u32 = WM_APP + 5;
pub const WORKSPACE: u32 = WM_APP + 106;
const MARK: usize = 0x474C_494E_5457_494E;
const MASK: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);
pub static ENABLED: AtomicBool = AtomicBool::new(false);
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
fn input(vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                dwFlags: flags,
                dwExtraInfo: MARK,
                ..Default::default()
            },
        },
    }
}
/// Only named shell commands selected from Glint use this path.
/// Tag both sides of each chord so the bare-Win router ignores them.
pub fn shell_shortcut(key: VIRTUAL_KEY, shift: bool) -> bool {
    unsafe {
        if [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN, key]
            .iter()
            .any(|v| GetAsyncKeyState(v.0 as i32) < 0)
        {
            return false;
        }
        let mut keys = vec![VK_LWIN];
        if shift {
            keys.push(VK_SHIFT);
        }
        keys.push(key);
        let batch = keys
            .iter()
            .map(|&v| input(v, KEYBD_EVENT_FLAGS(0)))
            .chain(keys.iter().rev().map(|&v| input(v, KEYEVENTF_KEYUP)))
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
            let mut tap = STATE.get();
            let win = vk == VK_LWIN.0 || vk == VK_RWIN.0;
            if tap.held != 0 || win || vk == VK_TAB.0 {
                let active = !crate::shell::HIDDEN.load(Ordering::Relaxed);
                let modified = (win || vk == VK_TAB.0)
                    && [VK_CONTROL, VK_MENU, VK_SHIFT]
                        .iter()
                        .any(|k| GetAsyncKeyState(k.0 as i32) < 0);
                let mut switch = SWITCH.get();
                let (claim, send) = switch.event(vk, down, tap.held, active && !modified);
                let solo = tap.event(
                    vk,
                    down,
                    !active || modified || !ENABLED.load(Ordering::Relaxed),
                );
                STATE.set(tap);
                if claim {
                    if !send
                        || PostMessageW(Some(TARGET.get()), WORKSPACE, WPARAM(0), LPARAM(0)).is_ok()
                    {
                        SWITCH.set(switch);
                        return LRESULT(1);
                    }
                }
                let mask = win && !down && switch.mask == vk;
                if mask {
                    switch.mask = 0;
                    SWITCH.set(switch);
                }
                if solo || mask {
                    // Explorer saw the Win down but not the consumed Tab.
                    // Mask Start, then pass the corresponding release once.
                    let seq = [
                        input(MASK, KEYBD_EVENT_FLAGS(0)),
                        input(MASK, KEYEVENTF_KEYUP),
                        input(VIRTUAL_KEY(vk), KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP),
                    ];
                    if SendInput(&seq, size_of::<INPUT>() as i32) == seq.len() as u32 {
                        if solo && !mask {
                            let _ = PostMessageW(Some(TARGET.get()), TOGGLE, WPARAM(0), LPARAM(0));
                        }
                        return LRESULT(1);
                    }
                }
            }
        }
    }
    CallNextHookEx(None, code, w, l)
}
pub struct Router(u32);
impl Router {
    pub fn install(hwnd: HWND) -> Option<Self> {
        let target = hwnd.0 as usize;
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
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
        rx.recv().ok().map(Self)
    }
}
impl Drop for Router {
    fn drop(&mut self) {
        unsafe {
            ENABLED.store(false, Ordering::Relaxed);
            let _ = PostThreadMessageW(self.0, WM_QUIT, WPARAM(0), LPARAM(0));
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
}
