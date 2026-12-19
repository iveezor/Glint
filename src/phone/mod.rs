//! On-demand local phone transfer. No listener exists until the user starts
//! pairing. The window thread only exchanges commands and coalesced snapshots.
pub(crate) mod clipboard;
mod files;
mod network;
pub mod panel;
mod picker;
mod server;
mod transfer;
mod wire;

pub(crate) use picker::choose_for_pocket;
use qrcodegen::QrCode;
use std::{
    io,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Sender},
        Arc, Mutex,
    },
    thread,
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::{
        Shell::FOLDERID_Downloads,
        WindowsAndMessaging::{PostMessageW, WM_APP},
    },
};

pub const READY: u32 = WM_APP + 11;
fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut out = [0; N];
    getrandom::fill(&mut out).map_err(|_| io::Error::other("Randomness unavailable"))?;
    Ok(out)
}
fn downloads() -> PathBuf {
    PathBuf::from(crate::shell::folder(&FOLDERID_Downloads))
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    #[default]
    Idle,
    Starting,
    Scan,
    Confirm,
    Paired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tap {
    Start,
    Switch,
    Stop,
    Allow(u32),
    Choose,
    Downloads,
    Remove(u32),
    Cancel(u32),
    Turn(i32),
}

enum Request {
    #[cfg(test)]
    DropConnection,
    Tap(Tap),
    Text(u32, clipboard::Command),
    Files(Result<Vec<PathBuf>, &'static str>),
}

#[derive(Clone)]
struct Progress {
    id: u32,
    name: String,
    size: u64,
    done: u64,
    rate: u64,
    receiving: bool,
}
#[derive(Default, Clone)]
struct Snapshot {
    stage: Stage,
    qr: Option<Arc<QrCode>>,
    network: String,
    alternatives: bool,
    seconds: u64,
    device: &'static str,
    online: bool,
    code: u32,
    connection: u32,
    text_enabled: bool,
    text_offer: Option<clipboard::Offer>,
    progress: Option<Progress>,
    offers: Vec<(u32, String, u64)>,
    received: u32,
    sent: u32,
    message: String,
}
#[derive(Clone)]
struct Relay {
    hwnd: usize,
    slot: Arc<Mutex<Option<Snapshot>>>,
}
impl Relay {
    fn post(&self, state: Snapshot) {
        if let Ok(mut slot) = self.slot.lock() {
            if slot.replace(state).is_none() && self.hwnd != 0 && Arc::strong_count(&self.slot) > 1
            {
                unsafe {
                    let _ = PostMessageW(Some(HWND(self.hwnd as _)), READY, WPARAM(0), LPARAM(0));
                }
            }
        }
    }
    fn take(&self) -> Option<Snapshot> {
        self.slot.lock().ok()?.take()
    }
}

struct Service {
    relay: Relay,
    tx: Sender<Request>,
    stop: Arc<AtomicBool>,
}
impl Drop for Service {
    fn drop(&mut self) {
        // Wake the worker without blocking the UI thread on slow disk flushes or sockets.
        self.stop.store(true, Ordering::Release);
    }
}

#[derive(Default)]
pub struct Phone {
    view: Snapshot,
    disabled: bool,
    service: Option<Service>,
    picking: Arc<AtomicBool>,
    adapter: usize,
    offset: usize,
}
impl Phone {
    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        let disabled = !enabled;
        if self.disabled != disabled {
            self.disabled = disabled;
            self.stop();
        }
    }
    pub(crate) fn status_message(&self) -> &str {
        &self.view.message
    }
    pub(crate) fn offer_pocket_files(&self, paths: Vec<PathBuf>) -> Result<(), String> {
        if self.connection().is_none() {
            return Err("Connect and approve your phone first.".into());
        }
        if paths.is_empty() || self.view.offers.len() + paths.len() > files::MAX_FILES {
            return Err("Share 1 to 32 files at a time, including existing offers.".into());
        }
        self.service
            .as_ref()
            .ok_or("No phone session.")?
            .tx
            .send(Request::Files(Ok(paths)))
            .map_err(|_| "Phone session ended.".to_owned())
    }
    pub fn widget_transfer(&self) -> Option<(u64, u64)> {
        self.view.progress.as_ref().map(|p| (p.done, p.size))
    }
    pub fn widget_status(&self) -> &'static str {
        if self.disabled {
            return "Phone off";
        }
        match self.view.stage {
            Stage::Idle => "Link phone",
            Stage::Starting => "Starting",
            Stage::Scan => "Scan QR",
            Stage::Confirm => "Confirm",
            Stage::Paired => match &self.view.progress {
                Some(p) if p.receiving => "Receiving",
                Some(_) => "Sending",
                None if self.view.online => "Connected",
                None => "Offline",
            },
        }
    }
    pub fn active(&self) -> bool {
        self.view.stage != Stage::Idle
    }
    pub fn picking(&self) -> bool {
        self.picking.load(Ordering::Acquire)
    }
    pub fn stop(&mut self) {
        if let Some(offer) = &self.view.text_offer {
            offer.withdraw();
        }
        self.service.take();
        self.view = Snapshot::default();
        self.offset = 0;
    }
    fn start(&mut self, hwnd: HWND) {
        self.stop();
        self.view.stage = Stage::Starting;
        let relay = Relay {
            hwnd: hwnd.0 as _,
            slot: Default::default(),
        };
        let (tx, rx) = mpsc::channel();
        let stop = Arc::<AtomicBool>::default();
        let which = self.adapter;
        let worker = thread::Builder::new().name("phone-transfer".into()).spawn({
            let relay = relay.clone();
            let stop = stop.clone();
            move || {
                let links = network::links();
                let message = if links.is_empty() {
                    "Connect this PC to Wi-Fi or Ethernet first."
                } else {
                    let link = links[which % links.len()];
                    server::run(link, links.len() > 1, downloads(), rx, stop, relay.clone())
                };
                relay.post(Snapshot {
                    message: message.into(),
                    ..Default::default()
                });
            }
        });
        if worker.is_ok() {
            self.service = Some(Service { relay, tx, stop });
        } else {
            self.view = Snapshot {
                message: "Couldn’t start phone transfer.".into(),
                ..Default::default()
            };
        }
    }
    pub fn refresh(&mut self) -> bool {
        let Some(view) = self.service.as_ref().and_then(|s| s.relay.take()) else {
            return false;
        };
        let transition = view.stage != self.view.stage;
        self.view = view;
        self.offset = self
            .offset
            .min(self.view.offers.len().saturating_sub(1) / 2 * 2);
        if self.view.stage == Stage::Idle {
            self.service.take();
        }
        transition
    }
    pub fn tap(&mut self, hwnd: HWND, action: Tap, demo: bool) {
        if demo {
            self.view.message = "Use the installed dock to pair a phone.".into();
            return;
        }
        if self.disabled && action != Tap::Stop {
            self.view.message = "Enable Phone Bridge in Studio first.".into();
            return;
        }
        match action {
            Tap::Start => self.start(hwnd),
            Tap::Switch => {
                self.adapter = self.adapter.wrapping_add(1);
                self.start(hwnd);
            }
            Tap::Stop => self.stop(),
            Tap::Turn(change) => {
                let count = self.view.offers.len().div_ceil(2).max(1) as i32;
                self.offset = ((self.offset as i32 / 2 + change).rem_euclid(count) * 2) as usize;
            }
            Tap::Downloads => {
                let path = downloads();
                if path.is_absolute() {
                    crate::shell::launch(&path.to_string_lossy());
                }
            }
            Tap::Choose => {
                if let Some(service) = &self.service {
                    picker::open(&self.picking, &service.tx);
                }
            }
            other => {
                if let Some(service) = &self.service {
                    let _ = service.tx.send(Request::Tap(other));
                }
            }
        }
    }
}

#[cfg(test)]
mod qa;
