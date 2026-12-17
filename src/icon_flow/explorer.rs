//! Keep desktop COM objects and item identifiers inside one apartment.
//! No ListView messages, selection changes or changes to Explorer preferences.
use super::*;
use windows::{
    core::{Interface, Result},
    Win32::{
        Foundation::{HWND, S_FALSE},
        Graphics::Gdi::ClientToScreen,
        System::{
            Com::{CoCreateInstance, CoTaskMemFree, IServiceProvider, CLSCTX_LOCAL_SERVER},
            Variant::VARIANT,
        },
        UI::{
            Shell::{
                Common::ITEMIDLIST, IFolderView2, ILGetSize, IShellBrowser, IShellWindows,
                SID_STopLevelBrowser, ShellWindows, CSIDL_DESKTOP, FWF_AUTOARRANGE, FWF_NOICONS,
                SVGIO_ALLVIEW, SVSI_NOTAKEFOCUS, SVSI_POSITIONITEM, SWC_DESKTOP, SWFO_NEEDDISPATCH,
            },
            WindowsAndMessaging::{
                GetAncestor, GetWindowLongW, IsWindow, GA_ROOT, GWL_EXSTYLE, WS_EX_LAYOUTRTL,
            },
        },
    },
};

pub(crate) unsafe fn open() -> Result<(IFolderView2, HWND)> {
    let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
    let mut hwnd = 0;
    let dispatch = windows.FindWindowSW(
        &VARIANT::from(CSIDL_DESKTOP as i32),
        &VARIANT::default(),
        SWC_DESKTOP,
        &mut hwnd,
        SWFO_NEEDDISPATCH,
    )?;
    let service: IServiceProvider = dispatch.cast()?;
    let browser: IShellBrowser = service.QueryService(&SID_STopLevelBrowser)?;
    let view = browser.QueryActiveShellView()?;
    let handle = view.GetWindow()?;
    let folder: IFolderView2 = view.cast()?;

    Ok((folder, handle))
}

struct Item(*const ITEMIDLIST);
impl Drop for Item {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(Some(self.0.cast())) }
    }
}

pub(super) struct Desktop {
    view: IFolderView2,
    window: HWND,
    items: Vec<Item>,
    offset: POINT,
    pub(super) flags: u32,
    pub(super) pitch: POINT,
    pub(super) keys: Vec<u64>,
    pub(super) positions: Vec<POINT>,
}
impl Desktop {
    pub(super) fn read() -> Option<Self> {
        unsafe {
            let (view, window) = open().ok()?;
            let flags = view.GetCurrentFolderFlags().ok()?;
            let mut d = Self {
                view,
                window,
                items: vec![],
                offset: POINT::default(),
                flags,
                pitch: POINT::default(),
                positions: vec![],
                keys: vec![],
            };
            if d.hidden() {
                return Some(d);
            }
            if !ClientToScreen(window, &mut d.offset).as_bool() {
                return None;
            }
            d.view.GetSpacing(&mut d.pitch).ok()?;
            let count = d.view.ItemCount(SVGIO_ALLVIEW).ok()?;
            if !(0..=2048).contains(&count)
                || !(12..=2048).contains(&d.pitch.x)
                || !(12..=2048).contains(&d.pitch.y)
            {
                return None;
            }
            let mut seen = std::collections::HashSet::new();
            for i in 0..count {
                let item = Item(d.view.Item(i).ok()?);
                if item.0.is_null() {
                    return None;
                }
                let len = ILGetSize(Some(item.0)) as usize;
                if !(3..=65536).contains(&len) {
                    return None;
                }
                // Store a token only. Never persist file names, PIDLs or paths.
                let id = signature(std::slice::from_raw_parts(item.0.cast::<u8>(), len));
                if !seen.insert(id) {
                    return None;
                }
                d.keys.push(id);
                d.items.push(item);
                d.positions.push(d.read_position(i as usize)?);
            }
            Some(d)
        }
    }
    pub(super) fn hidden(&self) -> bool {
        self.flags & FWF_NOICONS.0 as u32 != 0
    }
    pub(super) fn occupied(&self) -> Vec<RECT> {
        self.positions
            .iter()
            .map(|p| RECT {
                left: p.x,
                top: p.y,
                right: p.x + self.pitch.x,
                bottom: p.y + self.pitch.y,
            })
            .collect()
    }
    fn read_position(&self, i: usize) -> Option<POINT> {
        let p = unsafe { self.view.GetItemPosition(self.items.get(i)?.0).ok()? };
        let p = POINT {
            x: p.x.checked_add(self.offset.x)?,
            y: p.y.checked_add(self.offset.y)?,
        };
        (p.x.unsigned_abs() < 1_000_000 && p.y.unsigned_abs() < 1_000_000).then_some(p)
    }
    pub(super) fn allowed(&self) -> bool {
        unsafe {
            let v = &self.view;
            let mut anchor = POINT::default();
            let mut pitch = POINT::default();
            // The generated Result<()> wrapper discards S_FALSE. Only this
            // explicit value permits arranging a manual desktop.
            self.flags & (FWF_NOICONS.0 | FWF_AUTOARRANGE.0) as u32 == 0
                && IsWindow(Some(self.window)).as_bool()
                && !GetAncestor(self.window, GA_ROOT).0.is_null()
                && GetWindowLongW(self.window, GWL_EXSTYLE) as u32 & WS_EX_LAYOUTRTL.0 == 0
                && ClientToScreen(self.window, &mut anchor).as_bool()
                && anchor == self.offset
                && v.GetCurrentFolderFlags().ok() == Some(self.flags)
                && (Interface::vtable(&**v).GetAutoArrange)(Interface::as_raw(v)) == S_FALSE
                && v.GetSpacing(&mut pitch).is_ok()
                && pitch == self.pitch
                && v.ItemCount(SVGIO_ALLVIEW).ok() == Some(self.items.len() as i32)
        }
    }
    pub(super) fn verify(&self, points: &[POINT]) -> bool {
        self.allowed()
            && points.len() == self.items.len()
            && points
                .iter()
                .enumerate()
                .all(|(i, &p)| self.read_position(i) == Some(p))
    }
    pub(super) fn apply(&self, from: &[POINT], to: &[POINT]) -> bool {
        if from.len() != self.items.len() || to.len() != from.len() {
            return false;
        }
        let mut ids = Vec::new();
        let mut pos = Vec::new();
        for (i, (&a, b)) in from.iter().zip(to).enumerate() {
            if a != *b {
                ids.push(self.items[i].0);
                pos.push(POINT {
                    x: b.x - self.offset.x,
                    y: b.y - self.offset.y,
                });
            }
        }
        if ids.is_empty() {
            return true;
        }
        unsafe {
            self.view
                .SelectAndPositionItems(
                    ids.len() as u32,
                    ids.as_ptr(),
                    Some(pos.as_ptr()),
                    (SVSI_POSITIONITEM.0 | SVSI_NOTAKEFOCUS.0) as u32,
                )
                .is_ok()
        }
    }
    pub(super) fn refresh(&self) -> Option<Vec<POINT>> {
        if !self.allowed() {
            return None;
        }
        (0..self.items.len())
            .map(|i| self.read_position(i))
            .collect()
    }
}
