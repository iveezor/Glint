//! Read-only Shell snapshots, taken off the dock thread when adding cards.
//! No desktop item is selected, moved, renamed or hidden.
use super::*;
use std::sync::mpsc;
use windows::Win32::{
    System::Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED},
    UI::Shell::{FWF_NOICONS, SVGIO_ALLVIEW},
};

#[derive(Default)]
pub(super) struct Snapshot {
    pub root: isize,
    pub occupied: Vec<RECT>,
}

unsafe fn read() -> Result<Snapshot> {
    let (folder, handle) = crate::icon_flow::explorer::open()?;
    let mut result = Snapshot {
        root: GetAncestor(handle, GA_ROOT).0 as isize,
        occupied: vec![],
    };
    if folder.GetCurrentFolderFlags()? & FWF_NOICONS.0 as u32 != 0 {
        return Ok(result);
    }
    let mut pitch = POINT::default();
    folder.GetSpacing(&mut pitch)?;
    if !(1..=2048).contains(&pitch.x) || !(1..=2048).contains(&pitch.y) {
        return Ok(result);
    }
    for n in 0..folder.ItemCount(SVGIO_ALLVIEW)?.min(2048) {
        let Ok(item) = folder.Item(n) else { continue };
        if item.is_null() {
            continue;
        }
        let pos = folder.GetItemPosition(item);
        CoTaskMemFree(Some(item.cast()));
        if let Ok(mut p) = pos {
            if ClientToScreen(handle, &mut p).as_bool()
                && p.x.abs_diff(0) < 1_000_000
                && p.y.abs_diff(0) < 1_000_000
            {
                result.occupied.push(RECT {
                    left: p.x,
                    top: p.y,
                    right: p.x + pitch.x,
                    bottom: p.y + pitch.y,
                });
            }
        }
    }
    Ok(result)
}

pub(super) fn request(dock: HWND) -> Option<mpsc::Receiver<Snapshot>> {
    let (tx, rx) = mpsc::channel();
    let window = dock.0 as isize;
    std::thread::Builder::new()
        .name("desktop placement".into())
        .spawn(move || unsafe {
            let data = if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() {
                let result = read().unwrap_or_default();
                CoUninitialize();
                result
            } else {
                Snapshot::default()
            };
            if tx.send(data).is_ok() {
                let _ = PostMessageW(Some(HWND(window as _)), REFLOW, WPARAM(0), LPARAM(0));
            }
        })
        .ok()?;
    Some(rx)
}
