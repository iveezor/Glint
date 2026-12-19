//! Taskbar destinations. Glint owns the surface, while Windows continues
//! to own virtual desktops, clipboard history, notifications and tray apps.
use super::*;
use windows::Win32::{
    Globalization::{GetLocaleInfoW, LOCALE_SENGLISHLANGUAGENAME},
    System::Com::{CoCreateInstance, CLSCTX_ALL},
    UI::Shell::{IShellDispatch4, Shell},
};

pub const WIDTH: f32 = 422.;
pub const HEIGHT: f32 = 494.;
pub const RETURN_TRAY: usize = 16;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Board,
    Month,
    Explorer,
    Notifications,
    Widgets,
    Gallery,
    TaskView,
    Tray,
    Clipboard,
    Cast,
    Snip,
    Keyboard,
    Search,
    Power,
}
use Tool::*;
impl Tool {
    pub fn route(path: &str) -> Option<Self> {
        match path {
            "glint:tools" => Some(Board),
            "glint:calendar" => Some(Month),
            "glint:notifications" => Some(Notifications),
            "glint:widgets" => Some(Gallery),
            "glint:tasks" => Some(TaskView),
            "glint:tray" => Some(Tray),
            "glint:clipboard" => Some(Clipboard),
            "glint:cast" => Some(Cast),
            "glint:shutdown" => Some(Power),
            _ => None,
        }
    }
    fn chord(self) -> Option<(VIRTUAL_KEY, bool)> {
        Some((
            match self {
                Notifications => VK_N,
                Widgets => VK_W,
                TaskView => VK_TAB,
                Clipboard => VK_V,
                Snip | Search => VK_S,
                Keyboard => VK_SPACE,
                Cast => VK_K,
                Tray => VK_B,
                _ => return None,
            },
            self == Snip,
        ))
    }
}

fn language() -> String {
    unsafe {
        let previous = PREVIOUS.get();
        let thread = if previous.is_invalid() {
            0
        } else {
            GetWindowThreadProcessId(previous, None)
        };
        let id = GetKeyboardLayout(thread).0 as u32 & 0xffff;
        let mut text = [0u16; 128];
        let n = GetLocaleInfoW(id, LOCALE_SENGLISHLANGUAGENAME, Some(&mut text));
        if n > 1 {
            return String::from_utf16_lossy(&text[..(n - 1) as usize]);
        }
    }
    "Current input".into()
}

pub fn draw(c: &Canvas, s: &State, h: &mut ui::Hits) {
    use Action::{Desktop, Open};
    c.bold("Desktop tools", b(22., 10., 202., 42.), 23, WHITE);
    let hub = b(228., 16., 102., 30.);
    c.fill(hub, 10., 0x2c7cc6ff);
    c.border(inset(hub, 0.5), 9.5, 0x70a7ccff, 0.9);
    c.mid("Suite 1.0", hub, 12, WHITE);
    h.push((
        hub,
        Action::Suite(crate::suite::ui_surface::SuiteUiCmd::OpenTab(
            crate::suite::ui_surface::SuitePanelTab::Overview,
        )),
    ));
    for (x, g, action) in [
        (337., "\u{e713}", Open("ms-settings:")),
        (375., "\u{e711}", Action::Dismiss),
    ] {
        let a = b(x, 13., 35., 36.);
        c.sym(g, a, 17, WHITE);
        h.push((a, action));
    }
    for (i, (a, g, t, sub, tint, light)) in [
        (
            Desktop(Explorer),
            "\u{e8b7}",
            "File Explorer",
            "Browse folders",
            0x555984bd,
            0xffffd793,
        ),
        (
            Action::Expose,
            "\u{e7c4}",
            "Task view",
            "Windows & desktops",
            0x554c4eb2,
            0xffbed4ff,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let x = 16. + i as f32 * 200.;
        let r = b(x, 60., 190., 87.);
        tile_surface(c, r, 18.);
        c.fill(r, 18., (tint & 0xffffff) | 0x24000000);
        c.sym(g, b(x + 12., 70., 31., 30.), 23, light);
        c.bold(t, b(x + 48., 70., 135., 30.), 16, WHITE);
        c.text(sub, b(x + 17., 108., 163., 23.), 13, 0xffe0eafb);
        h.push((r, a));
    }
    for (j, (cmd, g, title, color)) in [
        (Notifications, "\u{ea8f}", "Notifications", 0xffffcb8c),
        (Gallery, "\u{e737}", "Widgets", 0xffa0ecd8),
        (Search, "\u{e721}", "Search", 0xffa9d9ff),
        (Clipboard, "\u{e77f}", "Clipboard", 0xffb5d0ff),
        (Cast, "\u{ebc6}", "Cast", 0xffbfb4ff),
        (Snip, "\u{e8c6}", "Screenshot", 0xffffb6ae),
    ]
    .into_iter()
    .enumerate()
    {
        let x = 16. + (j % 3) as f32 * 133.;
        let y = 157. + (j / 3) as f32 * 80.;
        let r = b(x, y, 124., 71.);
        tile_surface(c, r, 15.);
        c.sym(g, b(x, y + 7., 124., 29.), 21, color);
        c.mid(title, b(x + 4., y + 36., 116., 25.), 13, WHITE);
        h.push((r, Desktop(cmd)));
    }
    tile_surface(c, b(16., 318., 390., 105.), 16.);
    let keyboard = if s.demo { "English".into() } else { language() };
    for (i, (cmd, g, label, detail)) in [
        (
            Tray,
            "\u{e70e}",
            "Tray icons",
            "Temporarily show the Windows tray".to_string(),
        ),
        (
            Keyboard,
            "\u{e765}",
            "Next keyboard",
            format!("{keyboard}    ·    Win + Space"),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let y = 318. + i as f32 * 53.;
        c.sym(g, b(25., y, 41., 51.), 17, 0xffd8ebff);
        c.bold(label, b(75., y + 3., 280., 24.), 14, WHITE);
        c.text(&detail, b(75., y + 25., 287., 22.), 12, DIM);
        c.sym("\u{e8a7}", b(363., y, 35., 51.), 13, DIM);
        h.push((b(16., y, 390., 52.), Desktop(cmd)));
    }
    c.line(29., 370., 392., 370., 0x30ffffff, 0.7);
    for (i, (cmd, g, label)) in [
        (
            Open("ms-settings:easeofaccess"),
            "\u{e776}",
            "Accessibility",
        ),
        (Open("taskmgr.exe"), "\u{e9d9}", "Task Manager"),
        (Desktop(Power), "\u{e7e8}", "Power…"),
    ]
    .into_iter()
    .enumerate()
    {
        let (x, w) = [(15., 132.), (149., 142.), (298., 107.)][i];
        let r = b(x, 434., w, 43.);
        c.sym(g, b(x + 2., 434., 29., 43.), 16, WHITE);
        c.bold(label, b(x + 33., 434., w - 33., 43.), 13, WHITE);
        h.push((r, cmd));
    }
}

// A visible handoff gives each tray app its real menu and does not
// scrape other processes, emulate clicks or change any preference.
pub struct TrayVisit {
    start: Instant,
    focused: bool,
    away: Option<Instant>,
    returning: Option<Instant>,
}
impl TrayVisit {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            focused: false,
            away: None,
            returning: None,
        }
    }
    fn in_use(bar: HWND) -> bool {
        unsafe {
            let h = GetForegroundWindow();
            if h == bar {
                return true;
            }
            let mut class = [0u16; 80];
            let n = GetClassNameW(h, &mut class);
            if matches!(
                String::from_utf16_lossy(&class[..n.max(0) as usize]).as_str(),
                "TopLevelWindowForOverflowXamlIsland"
                    | "NotifyIconOverflowWindow"
                    | "#32768"
                    | "Shell_SecondaryTrayWnd"
            ) {
                return true;
            }
            let mut p = POINT::default();
            if GetCursorPos(&mut p).is_err() {
                return false;
            }
            let mut bars = taskbar::taskbars();
            if bars.is_empty() && !bar.is_invalid() {
                bars.push(bar);
            }
            bars.into_iter().any(|b| {
                let mut rect = RECT::default();
                if !IsWindowVisible(b).as_bool() || GetWindowRect(b, &mut rect).is_err() {
                    return false;
                }
                let mut dpi = 0;
                let mut dy = 0;
                let mon = MonitorFromWindow(b, MONITOR_DEFAULTTONEAREST);
                if mon.is_invalid()
                    || GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi, &mut dy).is_err()
                    || dpi == 0
                {
                    dpi = GetDpiForWindow(b);
                }
                if dpi == 0 {
                    dpi = GetDpiForSystem().max(96);
                }
                let margin = (32 * dpi as i32) / 96;
                let slack = (4 * dpi as i32) / 96;
                p.x >= rect.left
                    && p.x < rect.right
                    && p.y >= rect.top - margin
                    && p.y <= rect.bottom + slack
            })
        }
    }
}
impl App {
    pub fn return_tray(&mut self) {
        if self.visit.take().is_some() {
            self.v.cancel(RETURN_TRAY);
            self.taskbar.sync(self.v.hwnd, self.s.hide_taskbar);
            self.track_edges();
        }
    }
    pub fn check_tray(&mut self) -> Result<()> {
        let Some(t) = &mut self.visit else {
            return Ok(());
        };
        let bar = unsafe { FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) }.unwrap_or_default();
        let visible = !bar.is_invalid() && unsafe { IsWindowVisible(bar).as_bool() };
        let ms = t.start.elapsed().as_millis();
        if let Some(end) = t.returning {
            if !self.s.hide_taskbar || !visible || end.elapsed().as_millis() > 1100 {
                self.return_tray();
                if !self.s.auto_hide {
                    self.wake(true)?;
                }
            }
        } else {
            if !t.focused && visible {
                t.focused = true;
                let _ = winkey::shell_shortcut(VK_B, false);
            }
            let active = visible && TrayVisit::in_use(bar);
            if active {
                t.away = None;
            } else if t.away.is_none() {
                t.away = Some(Instant::now());
            }
            if (!visible && ms > 2000)
                || (ms > 3500 && t.away.is_some_and(|a| a.elapsed().as_millis() > 900))
                || ms > 45000
            {
                t.returning = Some(Instant::now());
                self.taskbar.sync(self.v.hwnd, self.s.hide_taskbar);
            }
        }
        if self.visit.is_some() {
            self.v.timer(RETURN_TRAY, 96);
        }
        Ok(())
    }
    pub fn desktop_tool(&mut self, tool: Tool, origin: Box2) -> Result<()> {
        match tool {
            Board => return self.fly(Owner::Board, origin),
            Gallery => return self.open_widgets(),
            Month => {
                self.s.calendar = self.s.now.into();
                self.s.browsing_month = false;
                return self.fly(Owner::Calendar, origin);
            }
            _ => (),
        }
        self.close_expose(false);
        self.mode(Mode::Bar)?;
        if self.s.demo {
            self.restore_focus();
            return Ok(());
        }
        if tool == Tray && self.s.hide_taskbar {
            self.v.tucked = true;
            self.v.cancel(EDGE);
            self.v.scene.shelve(true, true)?;
            self.v.region(false);
            self.visit = Some(TrayVisit::new());
            self.taskbar.sync(self.v.hwnd, false);
            self.v.timer(RETURN_TRAY, 95);
            return Ok(());
        }
        let opened = if tool == Explorer {
            self.restore_focus();
            shell::launch("explorer.exe")
        } else if tool == Power {
            self.restore_focus();
            // Windows owns the choice and confirmation. No shutdown command.
            unsafe {
                CoCreateInstance::<_, IShellDispatch4>(&Shell, None, CLSCTX_ALL)
                    .and_then(|s| s.ShutdownWindows())
                    .is_ok()
            }
        } else {
            // Only restore focus for Keyboard (Win+Space switches the previous
            // app's input layout). Keep Glint foreground for global shortcuts
            // so UIPI does not drop SendInput when PREVIOUS is elevated.
            if tool == Keyboard {
                self.restore_focus();
            }
            tool.chord()
                .is_some_and(|(key, shift)| winkey::shell_shortcut(key, shift))
        };
        if !opened {
            self.mode(Mode::Home)?;
            self.note(match tool {
                Explorer => "Couldn’t open File Explorer.",
                Power => "Couldn’t open Windows power options.",
                _ => "Couldn’t open that control. Release modifier keys and try again.",
            })?;
        }
        Ok(())
    }
    pub fn calendar_change(&mut self, change: calendar::Change) -> Result<()> {
        let Some(f) = self.v.fly.as_mut().filter(|f| f.owner == Owner::Calendar) else {
            return Ok(());
        };
        self.s.browsing_month = matches!(change, calendar::Change::Month(_));
        self.s.calendar.change(change, self.s.now);
        f.navigate(&self.v.scene, None)?;
        f.draw(&self.v.scene, &self.s)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shell_commands_are_explicit() {
        assert_eq!(Snip.chord(), Some((VK_S, true)));
        assert_eq!(Search.chord(), Some((VK_S, false)));
        assert_eq!(Notifications.chord(), Some((VK_N, false)));
        assert_eq!(Power.chord(), None);
        assert_eq!(Explorer.chord(), None);
        assert_eq!(Tool::route("glint:tray"), Some(Tray));
        assert_eq!(Tool::route("glint:unknown"), None);
    }
}
