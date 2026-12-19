//! Shared Studio action browser. Build lists outside the paint pass. Each row
//! retains its domain key, so pagination never changes the target of a click.
pub(crate) mod capture;
pub(crate) mod continuity;
pub(crate) mod devices;
pub(crate) mod input;
pub(crate) mod live;
mod panel;
pub(crate) mod productivity;
pub(crate) mod windows;

use crate::{
    model::Mode,
    suite::{
        ui_surface::{SuitePanelTab, SuiteUiCmd},
        FeatureId,
    },
    App,
};
use ::windows::core::Result as WinResult;

#[derive(Default)]
pub(crate) struct Actions {
    pub capture: capture::State,
    pub continuity: continuity::State,
    pub devices: devices::State,
    pub input: input::State,
    pub live: live::State,
    pub productivity: productivity::State,
    pub windows: windows::State,
    pub refresh: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    key: u32,
    title: String,
    detail: String,
    confirm: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Page {
    pub summary: String,
    pub hint: String,
    rows: Vec<Row>,
}

impl Page {
    pub fn new(summary: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            summary: summary.into(),
            hint: hint.into(),
            rows: Vec::new(),
        }
    }
    pub fn row(&mut self, key: u32, title: impl Into<String>, detail: impl Into<String>) {
        self.rows.push(Row {
            key,
            title: title.into(),
            detail: detail.into(),
            confirm: false,
        });
    }
    pub fn confirm(&mut self, key: u32, title: impl Into<String>, detail: impl Into<String>) {
        self.rows.push(Row {
            key,
            title: title.into(),
            detail: detail.into(),
            confirm: true,
        });
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Detail {
    pub id: FeatureId,
    pub input: String,
    page: Page,
    selected: usize,
    pending: Option<usize>,
    message: String,
    error: bool,
}
impl Detail {
    fn select(&mut self, offset: isize) {
        self.selected = self
            .selected
            .saturating_add_signed(offset)
            .min(self.page.rows.len().saturating_sub(1));
        self.pending = None;
    }
    fn activate(&mut self, index: usize) -> Option<u32> {
        let row = self.page.rows.get(index)?;
        self.selected = index;
        if row.confirm && self.pending != Some(index) {
            self.pending = Some(index);
            return None;
        }
        self.pending = None;
        Some(row.key)
    }
}

// One exhaustive routing table for list construction and invocation.
macro_rules! route {
    ($id:expr, $func:ident, $($arg:expr),+) => {{
        use FeatureId::*;
        match $id {
            F05CaptureStudio | F10QuickLook | F26ColorPickerRuler | F30WindowPinPip | F37BatchConverter | F41QrTool | F42StreamerShield => capture::$func($($arg),+),
            F08GlintPocket | F12PhoneBridge | F33TransferInterceptor | F34SmartStartAuditor | F43AppUninstaller => continuity::$func($($arg),+),
            F03AudioStudio | F09MonitorStudio | F13SystemTrayHub | F32NetworkVpnSwitcher | F39AudioCodecGuard | F45GlintAcoustics | F48MediaVisualizer => devices::$func($($arg),+),
            F01CommandPalette | F15EmojiPicker | F19TextSnippets | F35DevCommandHub | F36AiQuickAsk | F38HotkeyRemapper | F44TranslatorDictionary => input::$func($($arg),+),
            F06DynamicPill | F20GamingAutoYield | F21PowerOverlay | F22KeepAwake | F49EyeCareGuard | F50PrismCompanion => live::$func($($arg),+),
            F07WidgetEngine | F23CalendarSync | F24WidgetMarketplace | F25FocusStudio | F27TodayTasksPro | F28ActivityMonitorPro | F29ProfileSync | F40WallpaperReactive | F46SmartHomeControls => productivity::$func($($arg),+),
            F04WindowTiling | F14MultiMonitorDocks | F16ExposePro | F17FastAltTab | F18DockBadges | F31DockStacks | F47TopMenuBar => windows::$func($($arg),+),
            F02ClipboardVault | F11MaterialStudio => unreachable!("dedicated Studio tab"),
        }
    }};
}

pub(crate) fn tick(app: &mut App, now_ms: u64) -> bool {
    if app.s.demo {
        return false;
    }
    capture::tick(app, now_ms);
    continuity::tick(app, now_ms);
    devices::tick(app, now_ms);
    input::tick(app, now_ms);
    live::tick(app, now_ms);
    productivity::tick(app, now_ms);
    windows::tick(app, now_ms);
    if std::mem::take(&mut app.actions.refresh) {
        if app
            .s
            .suite_ui
            .detail
            .as_ref()
            .is_some_and(|d| d.pending.is_some())
        {
            app.actions.refresh = true;
            return false;
        }
        if let Some(view) = &mut app.s.suite_ui.detail {
            if !app.s.suite_ui.status_banner.is_empty() {
                view.message = std::mem::take(&mut app.s.suite_ui.status_banner);
                view.error = false;
            }
            app.refresh_detail(false);
            return true;
        }
    }
    false
}

impl App {
    pub(crate) fn run_suite_feature(&mut self, id: FeatureId) -> WinResult<()> {
        if !self.suite.config.is_enabled(id) {
            self.s.suite_ui.status_banner = format!("Enable {} in Overview first", id.meta().title);
            self.s.suite_ui.overview_page =
                (id.meta().rank as usize - 1) / crate::suite::ui_surface::OVERVIEW_PER_PAGE;
            return self.handle_suite_cmd(SuiteUiCmd::OpenTab(SuitePanelTab::Overview));
        }
        match id {
            FeatureId::F02ClipboardVault => {
                return self.handle_suite_cmd(SuiteUiCmd::OpenTab(SuitePanelTab::Clipboard))
            }
            FeatureId::F11MaterialStudio => {
                return self.handle_suite_cmd(SuiteUiCmd::OpenTab(SuitePanelTab::Material))
            }
            _ => {}
        }
        self.s.suite_ui.detail = None;
        self.s.suite_ui.status_banner.clear();
        let page = if self.s.demo {
            Page::new("Preview mode · live controls are unavailable", "")
        } else {
            route!(id, page, self, id, "")
        };
        self.s.suite_ui.detail = Some(Detail {
            id,
            input: String::new(),
            page,
            selected: 0,
            pending: None,
            message: String::new(),
            error: false,
        });
        self.sync_suite_ui(true)?;
        self.mode(Mode::Suite(SuitePanelTab::Overview))
    }

    fn refresh_detail(&mut self, edit: bool) -> bool {
        let Some(view) = self.s.suite_ui.detail.as_ref() else {
            return false;
        };
        if self.s.demo || view.pending.is_some() {
            return false;
        }
        let id = view.id;
        let input = view.input.clone();
        let page = route!(id, page, self, id, &input);
        let Some(view) = self.s.suite_ui.detail.as_mut() else {
            return false;
        };
        if edit {
            view.selected = 0;
            view.message.clear();
        }
        if view.page == page {
            return edit;
        }
        view.page = page;
        view.select(0);
        true
    }

    pub(crate) fn detail_action(&mut self, index: usize) -> WinResult<()> {
        let Some(view) = self.s.suite_ui.detail.as_mut() else {
            return Ok(());
        };
        let id = view.id;
        if self.s.demo || !self.suite.config.is_enabled(id) {
            return Ok(());
        }
        let Some(key) = view.activate(index) else {
            return self.v.draw(&self.s);
        };
        let input = view.input.clone();
        self.s.suite_ui.status_banner.clear();
        let result: Result<String, String> = route!(id, run, self, id, key, &input);
        if result.is_err() {
            devices::cue(self, "error");
        }
        if let Some(view) = self.s.suite_ui.detail.as_mut().filter(|d| d.id == id) {
            view.error = result.is_err();
            view.message = result.unwrap_or_else(|e| e);
            self.refresh_detail(false);
            self.sync_suite_ui(true)?;
            return self.v.draw(&self.s);
        }
        if let Err(e) = result {
            return self.note(&e);
        }
        Ok(())
    }

    pub(crate) fn detail_key(&mut self, key: u16) -> WinResult<()> {
        let rows = panel::capacity(self.v.layout.main.h);
        let Some(view) = self.s.suite_ui.detail.as_mut() else {
            return Ok(());
        };
        match key {
            27 if view.pending.take().is_some() => {}
            27 => return self.handle_suite_cmd(SuiteUiCmd::OpenTab(SuitePanelTab::Overview)),
            13 => {
                let index = view.selected;
                return self.detail_action(index);
            }
            38 => view.select(-1),
            40 | 9 => view.select(1),
            33 => view.select(-(rows as isize)),
            34 => view.select(rows as isize),
            36 => view.select(isize::MIN),
            35 => view.select(isize::MAX),
            116 => {
                view.pending = None;
                self.refresh_detail(false);
            }
            _ => return Ok(()),
        }
        self.v.draw(&self.s)
    }

    pub(crate) fn detail_char(&mut self, ch: char) -> WinResult<()> {
        let Some(view) = self.s.suite_ui.detail.as_mut() else {
            return Ok(());
        };
        if view.page.hint.is_empty() {
            return Ok(());
        }
        match ch {
            '\u{8}' => {
                view.input.pop();
            }
            '\u{16}' => {
                crate::typing::paste_long(self.v.hwnd, &mut view.input);
            }
            '\u{15}' => view.input.clear(),
            c if !c.is_control() && view.input.chars().count() < 4096 => view.input.push(c),
            _ => return Ok(()),
        }
        view.pending = None;
        self.refresh_detail(true);
        self.v.draw(&self.s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn confirmation_is_bound_to_the_selected_target() {
        let mut page = Page::new("Choose", "");
        page.confirm(17, "One", "");
        page.confirm(9, "Two", "");
        let mut v = Detail {
            id: FeatureId::F21PowerOverlay,
            input: String::new(),
            page,
            selected: 0,
            pending: None,
            message: String::new(),
            error: false,
        };
        assert_eq!(v.activate(0), None);
        assert_eq!(v.activate(1), None);
        v.select(-1);
        assert_eq!(v.activate(0), None);
        assert_eq!(v.activate(0), Some(17));
        assert_eq!(v.activate(90), None);
    }
}
