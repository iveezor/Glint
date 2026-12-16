//! A second, windowless invocation watches the primary dock process. It
//! changes only Explorer taskbar visibility. No Explorer
//! termination, appbar settings, registry writes or work-area overrides.
use std::{
    env,
    os::windows::process::CommandExt,
    process::{self, Child, Command},
    time::{Duration, Instant},
};
use windows::{
    core::{w, PCWSTR, PWSTR},
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, WAIT_TIMEOUT},
        System::{SystemInformation::GetWindowsDirectoryW, Threading::*},
        UI::{
            Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK},
            WindowsAndMessaging::*,
        },
    },
};

const REQUEST: PCWSTR = w!("Glint.HidePrimaryTaskbar");
const GUARD: &str = "--taskbar-guard";
const STARTING: PCWSTR = w!("Glint.Starting");
const THREAD: PCWSTR = w!("Glint.TaskbarThread");

#[derive(Default)]
pub struct Controller {
    worker: Option<Child>,
}
impl Controller {
    // Start the independent restoration process while the first frame is built.
    // The grace period is bounded even if renderer initialization stalls.
    pub fn prepare(&mut self, dock: HWND) {
        unsafe {
            let _ = SetPropW(dock, STARTING, Some(HANDLE(dock.0)));
        }
        self.sync(dock, true);
    }
    pub fn shown(&mut self, dock: HWND, hide: bool) {
        unsafe {
            let _ = RemovePropW(dock, STARTING);
        }
        self.sync(dock, hide);
    }
    pub fn sync(&mut self, dock: HWND, hide: bool) {
        unsafe {
            let changed = (GetPropW(dock, REQUEST).0 == dock.0) != hide;
            if !hide {
                let _ = RemovePropW(dock, REQUEST);
            } else if changed && SetPropW(dock, REQUEST, Some(HANDLE(dock.0))).is_err() {
                return;
            }
            if changed {
                let thread = GetPropW(dock, THREAD).0 as u32;
                if thread != 0 {
                    let _ =
                        PostThreadMessageW(thread, WM_NULL, Default::default(), Default::default());
                }
            }
            if !hide {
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
// Explorer's desktop and taskbars can be in different processes. Only accept
// the current shell's bars or a verified Windows Explorer on this desktop.
unsafe fn explorer(pid: u32) -> bool {
    let mut path = [0u16; 1024];
    let n = GetWindowsDirectoryW(Some(&mut path)) as usize;
    if n == 0 || n >= path.len() {
        return false;
    }
    let expected = format!("{}\\explorer.exe", String::from_utf16_lossy(&path[..n]));
    let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
        return false;
    };
    let mut len = path.len() as u32;
    let ok = QueryFullProcessImageNameW(
        process,
        PROCESS_NAME_WIN32,
        PWSTR(path.as_mut_ptr()),
        &mut len,
    )
    .is_ok();
    let _ = CloseHandle(process);
    ok && String::from_utf16_lossy(&path[..len as usize]).eq_ignore_ascii_case(&expected)
}
unsafe fn taskbars() -> Vec<HWND> {
    let shell = pid_of(GetShellWindow());
    let mut bars = Vec::with_capacity(2);
    for class in [w!("Shell_TrayWnd"), w!("Shell_SecondaryTrayWnd")] {
        let mut after = None;
        while let Ok(next) = FindWindowExW(None, after, class, PCWSTR::null()) {
            if after == Some(next) || bars.contains(&next) {
                break;
            }
            after = Some(next);
            let pid = pid_of(next);
            if pid != 0 && (pid == shell || explorer(pid)) {
                bars.push(next);
            }
        }
    }
    bars
}

// This out-of-context hook is scoped to the taskbar process. A window-show
// event wakes the wait below. Re-enumerate and revalidate before touching it.
unsafe extern "system" fn appeared(
    _: HWINEVENTHOOK,
    _: u32,
    _: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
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
    let mut msg = MSG::default();
    let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
    let _ = SetPropW(dock, THREAD, Some(HANDLE(GetCurrentThreadId() as _)));
    let started = Instant::now();
    let mut watched = 0;
    let mut hook = HWINEVENTHOOK::default();
    let mut hidden: Vec<HWND> = vec![];
    loop {
        if pid_of(dock) != pid {
            break;
        }
        let starting =
            started.elapsed() < Duration::from_millis(1500) && GetPropW(dock, STARTING).0 == dock.0;
        let showing = IsWindowVisible(dock).as_bool()
            || starting
            || FindWindowW(crate::setup::CLASS, w!("Glint setup"))
                .is_ok_and(|setup| pid_of(setup) == pid && IsWindowVisible(setup).as_bool());
        let hide = showing && GetPropW(dock, REQUEST).0 == dock.0;
        let bars = taskbars();
        let owner = bars.first().map_or(0, |&b| pid_of(b));
        if owner != watched {
            if !hook.is_invalid() {
                let _ = UnhookWinEvent(hook);
            }
            watched = owner;
            hook = if owner == 0 {
                HWINEVENTHOOK::default()
            } else {
                SetWinEventHook(
                    EVENT_OBJECT_SHOW,
                    EVENT_OBJECT_SHOW,
                    None,
                    Some(appeared),
                    owner,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                )
            };
        }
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
        // Also check periodically for a replacement Explorer or a new monitor.
        // The process handle signals immediately on exit, including a crash.
        let wait = MsgWaitForMultipleObjects(Some(&[parent]), false, 350, QS_ALLINPUT);
        if wait == WAIT_TIMEOUT {
            continue;
        }
        if wait.0 != 1 {
            break;
        }
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&msg);
        }
    }
    if pid_of(dock) == pid {
        let _ = RemovePropW(dock, THREAD);
    }
    if !hook.is_invalid() {
        let _ = UnhookWinEvent(hook);
    }
    let bars = taskbars();
    for bar in hidden {
        // The previous async hide might still be queued on Explorer's thread.
        if bars.contains(&bar) {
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
