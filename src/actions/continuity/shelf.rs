//! A modeless drop surface remains available when Explorer gets focus.
//! It keeps a presentation copy of paths only. The canonical shelf belongs
//! to the suite. No window procedure ever borrows App during an OLE loop.
use super::{F08GlintPocket, F12PhoneBridge, Page};
use crate::{
    phone,
    suite::{
        bus::SUITE_WAKE_MSG,
        continuity::{
            now_epoch_ms,
            pocket::{self, PocketShelf, MAX_POCKET_ITEMS},
        },
    },
    App,
};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
};
use windows::{
    core::{w, HSTRING},
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{GetStockObject, DEFAULT_GUI_FONT},
        System::{
            Com::IDataObject,
            Ole::{OleInitialize, OleUninitialize, DROPEFFECT_COPY},
        },
        UI::{
            Input::KeyboardAndMouse::DragDetect,
            Shell::{
                BHID_DataObject, DefSubclassProc, DragFinish, IShellItem, RemoveWindowSubclass,
                SHCreateItemFromParsingName, SHDoDragDrop, SetWindowSubclass, HDROP,
            },
            WindowsAndMessaging::*,
        },
    },
};

#[derive(Default)]
pub(super) struct State {
    window: Option<Box<DropWindow>>,
    selection: Vec<PathBuf>,
    connection: Option<u32>,
}

fn selected(shelf: &PocketShelf) -> Vec<PathBuf> {
    shelf
        .items()
        .iter()
        .filter(|i| i.selected)
        .map(|i| i.path.clone())
        .collect()
}

#[cfg(test)]
#[test]
fn empty_selection_never_shares_everything() {
    let mut shelf = PocketShelf::new();
    shelf.stage_paths(
        [std::env::temp_dir().join("glint-missing-selection-fixture.txt")],
        1,
    );
    assert_eq!(selected(&shelf).len(), 1);
    shelf.toggle_select(shelf.items()[0].id);
    assert!(selected(&shelf).is_empty());
    assert_eq!(shelf.len(), 1);
}

fn stage(shelf: &mut PocketShelf, paths: Vec<PathBuf>) -> usize {
    shelf.stage_paths(
        paths.into_iter().filter(|p| {
            use std::path::{Component, Prefix};
            // A drop can originate in another app. Do not perform network
            // lookups for UNC paths or stage Win32 device names.
            p.is_absolute()
                && matches!(p.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)))
                && p.exists()
        }),
        now_epoch_ms(),
    )
}

pub(super) fn page(app: &mut App) -> Page {
    let shelf = &app.suite.continuity.pocket;
    let state = &mut app.actions.continuity.shelf;
    state.selection = selected(shelf);
    state.connection = app.s.quick.phone.connection();
    let count = state.selection.len();
    let mut page = Page::new(
        format!(
            "{} staged · {} selected · Originals stay in place",
            shelf.len(),
            count
        ),
        "",
    );
    page.row(
        1,
        "Open floating drop shelf",
        "Drop files from Explorer or drag a row out to copy it",
    );
    page.row(
        2,
        "Choose files",
        "Add local files to this session without moving or uploading",
    );
    if count != 0 {
        page.row(
            3,
            format!("Copy {count} selected to clipboard"),
            "Paste in Explorer with Ctrl+V",
        );
        if app.suite.config.is_enabled(F12PhoneBridge) {
            if state.connection.is_some() {
                page.confirm(
                    4,
                    format!("Offer {count} selected to paired phone"),
                    "Files only · Review or withdraw offers in Phone controls",
                );
            } else {
                page.row(
                    5,
                    "Pair a phone to share files",
                    "Return here after approving the matching code",
                );
            }
        }
        page.row(
            6,
            "Remove selected from Pocket",
            "Only references are removed",
        );
    }
    if !shelf.is_empty() {
        page.row(
            7,
            if count == shelf.len() {
                "Deselect all"
            } else {
                "Select all"
            },
            "Choose individual files below",
        );
    }
    for item in shelf.items() {
        let mark = if item.selected { "✓" } else { "○" };
        let size = if item.is_dir {
            "Folder".into()
        } else {
            pocket::format_bytes(item.size_bytes)
        };
        page.row(
            100 + item.id as u32,
            format!("{mark}  {}", item.file_name),
            format!("{size} · {}", item.path.display()),
        );
    }
    page
}

pub(super) fn run(app: &mut App, key: u32) -> Result<String, String> {
    let shelf = &mut app.suite.continuity.pocket;
    let state = &mut app.actions.continuity.shelf;
    if matches!(key, 3 | 4 | 6)
        && (state.selection.is_empty() || selected(shelf) != state.selection)
    {
        return Err("Selection changed. Review your files again.".into());
    }
    match key {
        1 => {
            if state.window.as_ref().is_none_or(|w| w.closed.get()) {
                state.window = Some(DropWindow::create(app.v.hwnd)?);
            }
            if let Some(window) = &state.window {
                window.sync(shelf);
                unsafe {
                    let _ = SetForegroundWindow(window.hwnd);
                }
            }
            Ok("Drag a row to copy. Esc cancels a drag.".into())
        }
        2 => {
            let room = MAX_POCKET_ITEMS.saturating_sub(shelf.len());
            if room == 0 {
                return Err("Pocket is full.".into());
            }
            let paths = phone::choose_for_pocket(app.v.hwnd, room)?;
            if paths.is_empty() {
                return Ok("Cancelled.".into());
            }
            let added = stage(shelf, paths);
            if added == 0 {
                return Err("Choose new local files. Network paths are skipped.".into());
            }
            Ok(format!("Added {added} new items."))
        }
        3 => {
            if !state.selection.iter().all(|p| p.exists()) {
                return Err("A selected item is missing. Check your selection.".into());
            }
            pocket::copy_files_with_owner(&state.selection, Some(app.v.hwnd))?;
            Ok("Ready to paste in Explorer.".into())
        }
        4 if app.suite.config.is_enabled(F12PhoneBridge) => {
            if app.s.quick.phone.connection() != state.connection {
                return Err("Phone changed. Review your selection again.".into());
            }
            if !state.selection.iter().all(|p| p.is_file()) {
                return Err("Select existing files only. Folders cannot be shared.".into());
            }
            app.s
                .quick
                .phone
                .offer_pocket_files(state.selection.clone())?;
            Ok("Queued files. Check Phone controls for results.".into())
        }
        5 if app.suite.config.is_enabled(F12PhoneBridge) => {
            app.quick_page(crate::quick::Page::Phone, app.v.layout.quick())
                .map_err(|e| e.to_string())?;
            Ok("Approve your phone and return to Pocket.".into())
        }
        6 | 7 => {
            let all = shelf.len() == state.selection.len();
            let ids: Vec<_> = shelf
                .items()
                .iter()
                .filter(|i| {
                    if key == 6 {
                        i.selected
                    } else {
                        i.selected == all
                    }
                })
                .map(|i| i.id)
                .collect();
            for id in ids {
                if key == 6 {
                    shelf.remove_item(id);
                } else {
                    shelf.toggle_select(id);
                }
            }
            if let Some(w) = &state.window {
                w.sync(shelf);
            }
            Ok(String::new())
        }
        100.. => {
            shelf
                .toggle_select(u64::from(key - 100))
                .ok_or("Item no longer staged.")?;
            Ok(String::new())
        }
        _ => Err("Refresh Pocket.".into()),
    }
}

pub(super) fn tick(app: &mut App) {
    let state = &mut app.actions.continuity.shelf;
    if !app.suite.config.is_enabled(F08GlintPocket) {
        *state = State::default();
        return;
    }
    if app
        .s
        .suite_ui
        .detail
        .as_ref()
        .is_some_and(|d| d.id == F08GlintPocket)
        && state.connection != app.s.quick.phone.connection()
    {
        app.actions.refresh = true;
    }
    let Some(window) = &state.window else {
        return;
    };
    let incoming = window.pending.take();
    let shelf = &mut app.suite.continuity.pocket;
    if !incoming.is_empty() {
        let count = stage(shelf, incoming);
        window.status(&format!("{count} added · Drag a row out to copy"));
        app.actions.refresh = true;
    }
    if window.closed.get() {
        state.window = None;
    } else {
        window.sync(shelf);
    }
}

struct DropWindow {
    hwnd: HWND,
    dock: HWND,
    closed: Cell<bool>,
    initialized: Cell<bool>,
    rows: RefCell<Vec<PathBuf>>,
    pending: RefCell<Vec<PathBuf>>,
}

impl DropWindow {
    fn create(dock: HWND) -> Result<Box<Self>, String> {
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_ACCEPTFILES | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                w!("LISTBOX"),
                w!("Glint Pocket · Drop files here"),
                WS_OVERLAPPEDWINDOW | WS_VSCROLL | WINDOW_STYLE(LBS_NOINTEGRALHEIGHT as u32),
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                460,
                260,
                None,
                None,
                None,
                None,
            )
            .map_err(|e| e.to_string())?;
            let window = Box::new(Self {
                hwnd,
                dock,
                closed: Cell::new(false),
                initialized: Cell::new(false),
                rows: RefCell::default(),
                pending: RefCell::default(),
            });
            // The Box is stable until Drop removes the subclass synchronously.
            if !SetWindowSubclass(
                hwnd,
                Some(window_proc),
                1,
                std::ptr::from_ref(&*window) as usize,
            )
            .as_bool()
            {
                return Err("Could not attach the drop shelf.".into());
            }
            let font = GetStockObject(DEFAULT_GUI_FONT);
            SendMessageW(hwnd, WM_SETFONT, Some(WPARAM(font.0 as usize)), None);
            let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
            Ok(window)
        }
    }

    fn status(&self, message: &str) {
        if !self.closed.get() {
            unsafe {
                let _ = SetWindowTextW(
                    self.hwnd,
                    &HSTRING::from(format!("Glint Pocket · {message}")),
                );
            }
        }
    }

    fn sync(&self, shelf: &PocketShelf) {
        if self.closed.get()
            || (self.initialized.get()
                && self
                    .rows
                    .borrow()
                    .iter()
                    .eq(shelf.items().iter().map(|i| &i.path)))
        {
            return;
        }
        unsafe {
            self.initialized.set(true);
            SendMessageW(self.hwnd, LB_RESETCONTENT, None, None);
            self.rows.borrow_mut().clear();
            let add = |text: &str| {
                let wide = HSTRING::from(text);
                SendMessageW(
                    self.hwnd,
                    LB_ADDSTRING,
                    None,
                    Some(LPARAM(wide.as_ptr() as isize)),
                )
                .0 >= 0
            };
            if shelf.is_empty() {
                add("  Drop files here. Drag a file out to copy it.");
            }
            for item in shelf.items() {
                if add(&format!(
                    "  {}   ·   {}",
                    item.file_name,
                    item.path.display()
                )) {
                    self.rows.borrow_mut().push(item.path.clone());
                }
            }
        }
    }
}

impl Drop for DropWindow {
    fn drop(&mut self) {
        if !self.closed.get() {
            unsafe {
                let _ = RemoveWindowSubclass(self.hwnd, Some(window_proc), 1);
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

unsafe fn drag_copy(hwnd: HWND, path: &Path) -> windows::core::Result<bool> {
    OleInitialize(None)?;
    let result = (|| {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None)?;
        let data: IDataObject = item.BindToHandler(None, &BHID_DataObject)?;
        let effect = SHDoDragDrop(Some(hwnd), &data, None, DROPEFFECT_COPY)?;
        Ok(effect == DROPEFFECT_COPY)
    })();
    OleUninitialize();
    result
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    data: usize,
) -> LRESULT {
    let window = &*(data as *const DropWindow);
    match msg {
        WM_DROPFILES => {
            let drop = HDROP(w.0 as _);
            let paths = pocket::extract_paths_from_hdrop(drop);
            DragFinish(drop);
            let mut pending = window.pending.borrow_mut();
            let room = MAX_POCKET_ITEMS.saturating_sub(pending.len());
            pending.extend(paths.into_iter().take(room));
            let _ = PostMessageW(Some(window.dock), SUITE_WAKE_MSG, WPARAM(0), LPARAM(0));
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let hit = SendMessageW(hwnd, LB_ITEMFROMPOINT, None, Some(l)).0;
            let mut rect = RECT::default();
            let index = WPARAM(hit as usize);
            let y = (l.0 >> 16) as i16 as i32;
            let path = window.rows.borrow().get(index.0).cloned();
            if let Some(path) = path.filter(|_| {
                SendMessageW(
                    hwnd,
                    LB_GETITEMRECT,
                    Some(index),
                    Some(LPARAM(std::ptr::from_mut(&mut rect) as isize)),
                )
                .0 != LB_ERR as isize
                    && y >= rect.top
                    && y < rect.bottom
            }) {
                SendMessageW(hwnd, LB_SETCURSEL, Some(index), None);
                let mut pt = Default::default();
                if GetCursorPos(&mut pt).is_ok()
                    && DragDetect(hwnd, pt).as_bool()
                    && !window.closed.get()
                {
                    window.status(match drag_copy(hwnd, &path) {
                        Ok(true) => "Copy handed off",
                        Ok(false) => "Drag cancelled",
                        Err(_) => "Could not drag this file",
                    });
                }
                return LRESULT(0);
            }
        }
        WM_KEYDOWN if w.0 == 27 => {
            let _ = DestroyWindow(hwnd);
            return LRESULT(0);
        }
        WM_NCDESTROY => {
            window.closed.set(true);
            let _ = RemoveWindowSubclass(hwnd, Some(window_proc), 1);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, w, l)
}
