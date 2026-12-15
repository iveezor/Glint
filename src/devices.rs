//! Dedicated blocking lanes so a stalled device driver or radio consent
//! dialog never holds up the dock, input, or another kind of control.
use crate::{
    audio::{self, Channel, Edit, Sound},
    backlight::Backlight,
    radios::{self, Kind, Network, Permission, Wireless},
};
use std::{
    sync::mpsc::{self, Receiver, Sender},
    thread,
};
use windows::Win32::{
    Foundation::{E_ACCESSDENIED, HWND, LPARAM, WPARAM},
    System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
    UI::WindowsAndMessaging::{PostMessageW, WM_APP},
};
pub const READY: u32 = WM_APP + 6;
pub enum Update {
    Audio(Sound, bool, bool, Option<&'static str>),
    Light(Option<u8>, Option<&'static str>),
    Radio(Wireless, bool, Option<&'static str>),
    Networks(std::result::Result<Vec<Network>, &'static str>),
    Joined(Option<&'static str>),
}
struct AudioJob {
    full: bool,
    mixer: bool,
    streaming: bool,
    edit: Option<(Channel, String, Edit)>,
}
enum RadioJob {
    Read(bool),
    Set(Kind, bool, Permission),
    Networks,
    Join(Network),
}
type Seq = u64;
type Delivery = (usize, Seq, Update);
type Queue<T> = Sender<(Seq, T)>;
fn start<T: Send + 'static>(
    hwnd: usize,
    tx: Sender<Delivery>,
    lane: usize,
    worker: impl FnOnce(Receiver<(Seq, T)>, Box<dyn Fn(Seq, Update)>) + Send + 'static,
) -> Queue<T> {
    let (send, rx) = mpsc::channel();
    thread::spawn(move || unsafe {
        if RoInitialize(RO_INIT_MULTITHREADED).is_err() {
            return;
        }
        worker(
            rx,
            Box::new(move |seq, data| {
                if tx.send((lane, seq, data)).is_ok() {
                    let _ = PostMessageW(Some(HWND(hwnd as _)), READY, WPARAM(0), LPARAM(0));
                }
            }),
        );
        RoUninitialize();
    });
    send
}

pub struct Service {
    hwnd: usize,
    tx: Sender<Delivery>,
    rx: Receiver<Delivery>,
    audio: Queue<AudioJob>,
    light: Option<Queue<(Option<u8>, bool)>>,
    radio: Queue<RadioJob>,
    latest: [Seq; 3],
}
fn merge(list: &mut Vec<(Channel, String, Edit)>, next: (Channel, String, Edit)) {
    // Coalesce only writes of the same kind to the very same device.
    if let Some(current) = list.iter_mut().find(|p| {
        p.0 == next.0
            && p.1 == next.1
            && std::mem::discriminant(&p.2) == std::mem::discriminant(&next.2)
    }) {
        *current = next;
    } else {
        list.push(next);
    }
}
impl Service {
    pub fn new(hwnd: HWND) -> Self {
        let hwnd = hwnd.0 as usize;
        let (tx, rx) = mpsc::channel();
        let audio = start::<AudioJob>(hwnd, tx.clone(), 0, |jobs, send| {
            while let Ok(first) = jobs.recv() {
                let mut edits = vec![];
                let (mut last, mut full, mut mixer, mut streaming) = (0, false, false, false);
                for (seq, job) in std::iter::once(first).chain(jobs.try_iter()) {
                    (last, full, mixer, streaming) = (seq, job.full, job.mixer, job.streaming);
                    if let Some(edit) = job.edit {
                        merge(&mut edits, edit);
                    }
                }
                let mut error = None;
                for (channel, id, edit) in edits {
                    if audio::apply(channel, &id, edit).is_err() {
                        error = Some("Audio device changed or became unavailable.");
                    }
                }
                // Pointer-up always enqueues a non-streaming read. Avoid listing
                // every app session and querying its process on each drag step.
                if streaming && error.is_none() {
                    continue;
                }
                send(
                    last,
                    Update::Audio(audio::read(full, mixer), full, mixer, error),
                );
            }
        });
        let radio = start::<RadioJob>(hwnd, tx.clone(), 2, |jobs, send| {
            while let Ok((seq, job)) = jobs.recv() {
                match job {
                    RadioJob::Read(detail) => {
                        send(seq, Update::Radio(radios::read(detail), detail, None))
                    }
                    RadioJob::Set(kind, on, permission) => {
                        let err = radios::toggle(kind, on, permission);
                        send(
                            seq,
                            Update::Radio(
                                radios::read(kind == Kind::Bluetooth),
                                kind == Kind::Bluetooth,
                                err,
                            ),
                        );
                    }
                    RadioJob::Networks => send(
                        seq,
                        Update::Networks(radios::nearby().map_err(|e| {
                            if e.code() == E_ACCESSDENIED {
                                "Allow location access or use Windows Wi-Fi."
                            } else {
                                "Couldn’t read networks. Try Windows Wi-Fi."
                            }
                        })),
                    ),
                    RadioJob::Join(network) => {
                        let err = radios::connect(&network)
                            .err()
                            .map(|_| "Couldn’t connect. Check Windows Wi-Fi.");
                        send(seq, Update::Joined(err));
                    }
                }
            }
        });
        Self {
            hwnd,
            tx,
            rx,
            audio,
            radio,
            light: None,
            latest: [0; 3],
        }
    }
    pub fn audio(
        &mut self,
        full: bool,
        mixer: bool,
        streaming: bool,
        edit: Option<(Channel, String, Edit)>,
    ) -> bool {
        if edit.is_some() {
            self.latest[0] += 1;
        }
        self.audio
            .send((
                self.latest[0],
                AudioJob {
                    full,
                    mixer,
                    streaming,
                    edit,
                },
            ))
            .is_ok()
    }
    pub fn light(&mut self, level: Option<u8>, streaming: bool) -> bool {
        if level.is_some() {
            self.latest[1] += 1;
        }
        // WMI is only initialized when Quick settings actually needs it.
        let lane = self.light.get_or_insert_with(|| {
            start::<(Option<u8>, bool)>(self.hwnd, self.tx.clone(), 1, |jobs, send| {
                let mut wmi = None;
                while let Ok((mut seq, (mut change, mut moving))) = jobs.recv() {
                    for (newer, (value, dragging)) in jobs.try_iter() {
                        moving = dragging;
                        seq = newer;
                        change = value.or(change);
                    }
                    if wmi.is_none() {
                        wmi = Backlight::open().ok();
                    }
                    let mut error = None;
                    let mut value = None;
                    if let Some(panel) = &wmi {
                        if let Some(level) = change {
                            if panel.set(level).is_err() {
                                error = Some("Brightness couldn’t be changed.");
                            }
                        }
                        if moving && error.is_none() {
                            continue;
                        }
                        value = panel.read().ok();
                    }
                    if value.is_none() {
                        wmi = None;
                    }
                    send(seq, Update::Light(value, error));
                }
            })
        });
        lane.send((self.latest[1], (level, streaming))).is_ok()
    }
    pub fn wireless(&self, detail: bool) {
        let _ = self.radio.send((self.latest[2], RadioJob::Read(detail)));
    }
    pub fn radio(&mut self, kind: Kind, on: bool) -> bool {
        self.latest[2] += 1;
        self.radio
            .send((self.latest[2], RadioJob::Set(kind, on, radios::request())))
            .is_ok()
    }
    pub fn networks(&self) -> bool {
        self.radio
            .send((self.latest[2], RadioJob::Networks))
            .is_ok()
    }
    pub fn join(&self, net: Network) -> bool {
        self.radio
            .send((self.latest[2], RadioJob::Join(net)))
            .is_ok()
    }
    pub fn next(&self) -> Option<Update> {
        while let Ok((lane, seq, update)) = self.rx.try_recv() {
            if self.latest[lane] == seq {
                return Some(update);
            }
        }
        None
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slider_bursts_coalesce_without_losing_mutes_or_other_devices() {
        let mut changes = vec![];
        for n in 0..=100 {
            merge(&mut changes, (Channel::Output, "A".into(), Edit::Level(n)));
        }
        merge(
            &mut changes,
            (Channel::Output, "A".into(), Edit::Mute(true)),
        );
        merge(&mut changes, (Channel::Output, "B".into(), Edit::Level(70)));
        assert_eq!(changes.len(), 3);
        assert_eq!(changes[0].2, Edit::Level(100));
        assert_eq!(changes[1].2, Edit::Mute(true));
        assert_eq!(changes[2].1, "B");
    }
    #[test]
    #[ignore = "read-only checks on a Windows laptop with an internal display"]
    fn laptop_read_only() {
        unsafe {
            RoInitialize(RO_INIT_MULTITHREADED).unwrap();
        }
        let s = audio::read(true, true);
        let wifi = radios::read(true);
        let displays = crate::screens::discover();
        eprintln!("output={} mic={} apps={} wifi={:?} connected={} bluetooth={:?} device_count={:?} displays={}",
            s.output.is_some(),s.mic.is_some(),s.apps.len(),wifi.wifi,!wifi.connected.is_empty(),wifi.bluetooth,wifi.devices.as_ref().map(Vec::len),displays.len());
        assert!(s
            .output
            .is_some_and(|v| !v.name.is_empty() && !v.id.is_empty() && v.level <= 100));
        assert!(s
            .mic
            .is_some_and(|v| !v.name.is_empty() && !v.id.is_empty() && v.level <= 100));
        assert!(!displays.is_empty());
        // Exercise the actual worker queues too, with no device writes and
        // no network-list permission requests. A null HWND posts to the worker.
        let mut service = Service::new(HWND::default());
        assert!(service.audio(true, true, false, None));
        assert!(service.light(None, false));
        service.wireless(true);
        let mut replies = [false; 3];
        for _ in 0..3 {
            let (_, _, reply) = service
                .rx
                .recv_timeout(std::time::Duration::from_secs(6))
                .unwrap();
            match reply {
                Update::Audio(s, true, true, None) => {
                    replies[0] = s.output.is_some() && s.mic.is_some();
                }
                Update::Radio(w, true, None) => {
                    replies[1] = w.wifi == wifi.wifi && w.bluetooth == wifi.bluetooth;
                }
                Update::Light(Some(n), None) => {
                    replies[2] = n <= 100;
                }
                _ => panic!("Unexpected worker reply"),
            }
        }
        assert_eq!(replies, [true; 3]);
        drop(service);
        let panel = Backlight::open().unwrap();
        eprintln!("internal_brightness={:?}", panel.read());
        panel.validate().unwrap();
        drop(panel);
        unsafe {
            RoUninitialize();
        }
    }
}
