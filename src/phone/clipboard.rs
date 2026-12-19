//! Manual, per-connection text exchange. The transport never reads or writes
//! the Windows clipboard. Only a local action can take an incoming offer.
use super::{Phone, Request, Stage};
use crate::suite::vaults::clipboard_vault::{
    evaluate_privacy_policy, read_live_clipboard_snapshot, PrivacyDecision, RawClipboardPayload,
    FMT_CAN_INCLUDE_IN_HISTORY, FMT_CAN_UPLOAD_TO_CLOUD, FMT_EXCLUDE_FROM_MONITOR,
};
use std::{
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use windows::{
    core::HSTRING,
    Win32::{
        Foundation::{GlobalFree, HANDLE, HWND},
        System::{
            DataExchange::{
                CloseClipboard, EmptyClipboard, GetClipboardSequenceNumber, OpenClipboard,
                RegisterClipboardFormatW, SetClipboardData,
            },
            Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT},
            Ole::CF_UNICODETEXT,
        },
    },
};

const EXPIRED: &str = "Text offer expired or withdrawn.";
const LIMIT: usize = 2048;
const LIFETIME: Duration = Duration::from_secs(60);

pub(super) fn next_id() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone)]
pub(super) struct Offer {
    pub id: u32,
    chars: usize,
    created: Instant,
    // Coalesced UI snapshots must lose access immediately on revocation.
    value: Arc<Mutex<Option<String>>>,
}

impl Offer {
    pub fn new(text: String) -> Result<Self, &'static str> {
        validate(&text)?;
        Ok(Self {
            id: next_id(),
            chars: text.chars().count(),
            created: Instant::now(),
            value: Arc::new(Mutex::new(Some(text))),
        })
    }

    pub fn expired(&self) -> bool {
        self.created.elapsed() >= LIFETIME
    }

    pub fn withdraw(&self) {
        if let Ok(mut value) = self.value.lock() {
            value.take();
        }
    }

    fn take(&self, id: u32) -> Result<String, &'static str> {
        if id != self.id || self.expired() {
            return Err(EXPIRED);
        }
        self.value
            .lock()
            .map_err(|_| EXPIRED)?
            .take()
            .ok_or(EXPIRED)
    }
}

fn validate(text: &str) -> Result<(), &'static str> {
    if text.trim().is_empty()
        || text.len() > LIMIT
        || text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err("Use plain text up to 2 KiB.");
    }
    Ok(())
}

pub(super) enum Command {
    Enable,
    Revoke,
    Send(String),
    Dismiss(u32),
}

impl Phone {
    pub(crate) fn connection(&self) -> Option<u32> {
        (self.view.stage == Stage::Paired && self.view.online).then_some(self.view.connection)
    }

    pub(crate) fn text_enabled(&self) -> bool {
        self.connection().is_some() && self.view.text_enabled
    }

    pub(crate) fn text_offer(&self) -> Option<(u32, usize)> {
        let offer = self.view.text_offer.as_ref()?;
        (self.text_enabled() && !offer.expired()).then_some((offer.id, offer.chars))
    }

    fn request_text(&self, command: Command) -> Result<(), String> {
        let offline = "Connect and approve a phone first.";
        let connection = self.connection().ok_or(offline)?;
        self.service
            .as_ref()
            .ok_or(offline)?
            .tx
            .send(Request::Text(connection, command))
            .map_err(|_| offline.to_owned())
    }

    pub(crate) fn allow_text(&self, enable: bool) -> Result<(), String> {
        self.request_text(if enable {
            Command::Enable
        } else {
            Command::Revoke
        })
    }

    pub(crate) fn dismiss_text(&self, id: u32) -> Result<(), String> {
        self.request_text(Command::Dismiss(id))
    }

    pub(crate) fn import_text(&self, id: u32, hwnd: HWND) -> Result<(), String> {
        if !self.text_enabled() {
            return Err(EXPIRED.into());
        }
        let value = self.view.text_offer.as_ref().ok_or(EXPIRED)?.take(id)?;
        let _ = self.dismiss_text(id);
        write_private_text(hwnd, &value)
    }

    pub(crate) fn export_text(&self, seq: u32, ignored: &[String]) -> Result<(), String> {
        if !self.text_enabled() || seq == 0 || seq != sequence() {
            return Err("Clipboard or connection changed. Review again.".into());
        }
        let snapshot = read_live_clipboard_snapshot(seq).map_err(|_| "Clipboard unavailable.")?;
        let policy =
            evaluate_privacy_policy(&snapshot.privacy, snapshot.source_app.as_deref(), ignored);
        if seq != sequence()
            || !matches!(
                policy,
                PrivacyDecision::Allow {
                    cloud_sync_allowed: true
                }
            )
        {
            return Err("Clipboard changed or sharing was blocked.".into());
        }
        let Some(RawClipboardPayload::Text { text, .. }) = snapshot.payload else {
            return Err("Copy unprotected plain text first.".into());
        };
        validate(&text)?;
        self.request_text(Command::Send(text))
    }
}

pub(crate) fn sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

// Mark imported text private *before* publishing it. A failure to publish
// any privacy format must leave no text for clipboard history to capture.
fn write_private_text(hwnd: HWND, value: &str) -> Result<(), String> {
    unsafe fn publish(format: u32, data: &[u16]) -> Result<(), String> {
        let size = std::mem::size_of_val(data);
        let handle = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, size).map_err(|e| e.to_string())?;
        let dest = GlobalLock(handle);
        if !dest.is_null() {
            std::ptr::copy_nonoverlapping(data.as_ptr(), dest.cast(), data.len());
            let _ = GlobalUnlock(handle);
            if SetClipboardData(format, Some(HANDLE(handle.0))).is_ok() {
                return Ok(());
            }
        }
        let _ = GlobalFree(Some(handle));
        Err("Could not publish private clipboard text.".into())
    }
    let wide: Vec<_> = value.encode_utf16().chain([0]).collect();
    unsafe {
        let formats = [
            FMT_EXCLUDE_FROM_MONITOR,
            FMT_CAN_INCLUDE_IN_HISTORY,
            FMT_CAN_UPLOAD_TO_CLOUD,
        ]
        .map(|name| RegisterClipboardFormatW(&HSTRING::from(name)));
        if formats.contains(&0) || hwnd.is_invalid() {
            return Err("Clipboard privacy unavailable.".into());
        }
        OpenClipboard(Some(hwnd)).map_err(|_| "Clipboard busy. Ask the phone to resend.")?;
        let result = (|| {
            EmptyClipboard().map_err(|e| e.to_string())?;
            for format in formats {
                publish(format, &[0, 0])?;
            }
            publish(CF_UNICODETEXT.0.into(), &wide)
        })();
        let _ = CloseClipboard();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn text_is_bounded_single_use_and_revocable_across_snapshots() {
        for value in ["".into(), "\r\n".into(), "a\0b".into(), "😀".repeat(513)] {
            assert!(Offer::new(value).is_err());
        }
        let mut offer = Offer::new("שלום\nhello".into()).unwrap();
        assert!(offer.take(offer.id + 1).is_err());
        assert_eq!(offer.clone().take(offer.id).unwrap(), "שלום\nhello");
        assert!(offer.take(offer.id).is_err());
        offer = Offer::new("private".into()).unwrap();
        offer.clone().withdraw();
        assert!(offer.take(offer.id).is_err());
        offer = Offer::new("expired".into()).unwrap();
        offer.created -= LIFETIME;
        assert!(offer.take(offer.id).is_err());
    }
}
