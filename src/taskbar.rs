//! A second, windowless invocation watches the primary dock process. It
//! changes only Explorer taskbar visibility. No Explorer
//! termination, appbar settings, registry writes or work-area overrides.
use std::{
    env,
    os::windows::process::CommandExt,
    process::{self, Child, Command},
};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, WAIT_TIMEOUT},
        System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE},
        UI::WindowsAndMessaging::*,
    },
};

const REQUEST: PCWSTR = w!("Glint.HidePrimaryTaskbar");
const GUARD: &str = "--taskbar-guard";

#[derive(Default)]
pub struct Controller {
    worker: Option<Child>,
}
impl Controller {
    pub fn sync(&mut self, dock: HWND, hide: bool) {
        unsafe {
            if !hide {
                let _ = RemovePropW(dock, REQUEST);
                return;
            }
            if SetPropW(dock, REQUEST, Some(HANDLE(dock.0))).is_err() {
                return;
            }
        }
        if self
            .worker
            .as_mut()
            .is_some_and(|w| matches!(w.try_wait(), Ok(None)))
        {
            return;
        }
        if let Ok(path) = env::current_exe() {
            self.worker = Command::new(path)
                .arg(GUARD)
                .arg(process::id().to_string())
                .creation_flags(0x08000000)
                .spawn()
                .ok();
        }
    }
}

pub fn is_worker() -> bool {
    let mut args = env::args().skip(1);
    if args.next().as_deref() != Some(GUARD) {
        return false;
    }
    if let Some(pid) = args.next().and_then(|p| p.parse::<u32>().ok()) {
        unsafe {
            watch(pid);
        }
    }
    true
}
unsafe fn pid_of(window: HWND) -> u32 {
    let mut pid = 0;
    GetWindowThreadProcessId(window, Some(&mut pid));
    pid
}
// Only touch taskbars that still belong to this desktop's shell.
unsafe fn taskbars() -> Vec<HWND> {
    let explorer = GetShellWindow();
    if explorer.is_invalid() {
        return Vec::new();
    }
    let shell = pid_of(explorer);
    if shell == 0 {
        return Vec::new();
    }
    let mut bars = Vec::new();
    if let Ok(primary) = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) {
        if pid_of(primary) == shell {
            bars.push(primary);
        }
    }
    let mut after = None;
    while let Ok(next) = FindWindowExW(None, after, w!("Shell_SecondaryTrayWnd"), PCWSTR::null()) {
        if after == Some(next) || bars.contains(&next) {
            break;
        }
        after = Some(next);
        if pid_of(next) == shell {
            bars.push(next);
        }
    }
    bars
}

#[derive(PartialEq, Debug)]
enum Decision {
    Hide,
    Show,
    Leave,
}
fn decide(requested: bool, visible: bool, owned: bool) -> Decision {
    match (requested, visible, owned) {
        (true, true, _) => Decision::Hide,
        (false, false, true) => Decision::Show,
        _ => Decision::Leave,
    }
}
unsafe fn watch(pid: u32) {
    let Ok(dock) = FindWindowW(w!("Glint.Dock"), w!("Glint")) else {
        return;
    };
    if pid == 0 || pid_of(dock) != pid {
        return;
    }
    let Ok(parent) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else {
        return;
    };
    let mut hidden: Vec<HWND> = vec![];
    loop {
        if pid_of(dock) != pid {
            break;
        }
        let hide = IsWindowVisible(dock).as_bool() && GetPropW(dock, REQUEST).0 == dock.0;
        let bars = taskbars();
        hidden.retain(|bar| bars.contains(bar));
        for bar in bars {
            let visible = IsWindowVisible(bar).as_bool();
            let owned = hidden.contains(&bar);
            match decide(hide, visible, owned) {
                Decision::Hide => {
                    if ShowWindowAsync(bar, SW_HIDE).as_bool() && !owned {
                        hidden.push(bar);
                    }
                }
                Decision::Show => {
                    let _ = ShowWindowAsync(bar, SW_SHOWNOACTIVATE);
                }
                Decision::Leave if !hide && visible => hidden.retain(|b| *b != bar),
                Decision::Leave => (),
            }
        }
        // The process handle signals immediately on exit, including a crash.
        if WaitForSingleObject(parent, 220) != WAIT_TIMEOUT {
            break;
        }
    }
    let bars = taskbars();
    for bar in hidden {
        if bars.contains(&bar) && !IsWindowVisible(bar).as_bool() {
            let _ = ShowWindowAsync(bar, SW_SHOWNOACTIVATE);
        }
    }
    let _ = CloseHandle(parent);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn never_expose_an_already_hidden_bar() {
        assert_eq!(decide(true, false, false), Decision::Leave);
        assert_eq!(decide(false, false, false), Decision::Leave);
    }
    #[test]
    fn hide_only_while_requested_and_restore_our_changes() {
        assert_eq!(decide(true, true, false), Decision::Hide);
        assert_eq!(decide(true, false, true), Decision::Leave);
        assert_eq!(decide(true, true, true), Decision::Hide);
        assert_eq!(decide(false, false, true), Decision::Show);
        assert_eq!(decide(false, true, true), Decision::Leave);
    }
}
