use super::{files::MAX_FILES, Request, Service};
use std::{path::PathBuf, sync::atomic::Ordering, thread};
use windows::{
    core::{w, Result},
    Win32::{
        Foundation::{ERROR_CANCELLED, HWND},
        System::Com::*,
        UI::Shell::*,
    },
};

pub(super) fn choose(hwnd: HWND, s: &Service) {
    if s.picking.swap(true, Ordering::AcqRel) {
        return;
    }
    let picking = s.picking.clone();
    let tx = s.tx.clone();
    let owner = hwnd.0 as usize;
    if thread::Builder::new()
        .name("phone-file-picker".into())
        .spawn(move || {
            let result = unsafe {
                if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() {
                    let paths = pick(HWND(owner as _));
                    CoUninitialize();
                    match paths {
                        Ok(files) if files.len() > MAX_FILES => {
                            Err("Select up to 32 files at once.")
                        }
                        Ok(files) => Ok(files),
                        Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => Ok(vec![]),
                        Err(_) => Err("Couldn't open those files. Try again."),
                    }
                } else {
                    Err("Couldn't start the file picker.")
                }
            };
            picking.store(false, Ordering::Release);
            let _ = tx.send(Request::Files(result));
        })
        .is_err()
    {
        s.picking.store(false, Ordering::Release);
        let _ =
            s.tx.send(Request::Files(Err("Couldn't start the file picker.")));
    }
}
unsafe fn pick(owner: HWND) -> Result<Vec<PathBuf>> {
    let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
    dialog.SetTitle(w!("Send files to your phone"))?;
    dialog.SetOkButtonLabel(w!("Share with phone"))?;
    dialog.SetOptions(
        dialog.GetOptions()?
            | FOS_ALLOWMULTISELECT
            | FOS_FILEMUSTEXIST
            | FOS_FORCEFILESYSTEM
            | FOS_NOCHANGEDIR
            | FOS_DONTADDTORECENT
            | FOS_NODEREFERENCELINKS,
    )?;
    dialog.Show(Some(owner))?;
    let items = dialog.GetResults()?;
    let mut out = vec![];
    for i in 0..items.GetCount()?.min(MAX_FILES as u32 + 1) {
        let ptr = items.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let name = ptr.to_string();
        CoTaskMemFree(Some(ptr.0.cast()));
        out.push(PathBuf::from(name?));
    }
    Ok(out)
}
