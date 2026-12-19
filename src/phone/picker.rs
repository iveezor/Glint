use super::{files::MAX_FILES, Request};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
        Arc,
    },
    thread,
};
use windows::{
    core::{w, Result},
    Win32::{
        Foundation::{ERROR_CANCELLED, HWND},
        System::Com::*,
        UI::Shell::*,
    },
};

struct PickingGuard(Arc<AtomicBool>);
impl Drop for PickingGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub(super) fn open(picking: &Arc<AtomicBool>, tx: &Sender<Request>) {
    if picking.swap(true, Ordering::AcqRel) {
        return;
    }
    let picking_flag = picking.clone();
    let tx_send = tx.clone();
    if thread::Builder::new()
        .name("phone-file-picker".into())
        .spawn(move || {
            let guard = PickingGuard(picking_flag);
            let result = unsafe {
                if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() {
                    let paths = pick(None, MAX_FILES);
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
            drop(guard);
            let _ = tx_send.send(Request::Files(result));
        })
        .is_err()
    {
        picking.store(false, Ordering::Release);
        let _ = tx.send(Request::Files(Err("Couldn't start the file picker.")));
    }
}
pub(crate) fn choose_for_pocket(
    hwnd: HWND,
    limit: usize,
) -> std::result::Result<Vec<PathBuf>, String> {
    match unsafe { pick(Some(hwnd), limit) } {
        Ok(files) if files.len() > limit => Err(format!("Choose up to {limit} more items.")),
        Ok(files) => Ok(files),
        Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => Ok(vec![]),
        Err(e) => Err(format!("Could not open the file picker. {e}")),
    }
}

unsafe fn pick(owner: Option<HWND>, limit: usize) -> Result<Vec<PathBuf>> {
    let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
    if owner.is_some() {
        dialog.SetTitle(w!("Choose files for Glint Pocket"))?;
        dialog.SetOkButtonLabel(w!("Add to Pocket"))?;
    } else {
        dialog.SetTitle(w!("Send files to your phone"))?;
        dialog.SetOkButtonLabel(w!("Share with phone"))?;
    }
    dialog.SetOptions(
        dialog.GetOptions()?
            | FOS_ALLOWMULTISELECT
            | FOS_FILEMUSTEXIST
            | FOS_FORCEFILESYSTEM
            | FOS_NOCHANGEDIR
            | FOS_DONTADDTORECENT
            | FOS_NODEREFERENCELINKS,
    )?;
    // Phone's worker has no cross-thread owner. Pocket runs on the dock STA.
    dialog.Show(owner)?;
    let items = dialog.GetResults()?;
    let mut out = vec![];
    for i in 0..items.GetCount()?.min(limit as u32 + 1) {
        let ptr = items.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let name = ptr.to_string();
        CoTaskMemFree(Some(ptr.0.cast()));
        out.push(PathBuf::from(name?));
    }
    Ok(out)
}
