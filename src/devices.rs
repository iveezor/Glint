//! Dedicated blocking lanes so a stalled device driver or radio consent
//! dialog never holds up the dock, input, or another kind of control.
use crate::{
    audio::{self, Channel, Edit, Sound},
    backlight::Backlight,
    radios::{self, Kind, Network, Permission, Wireless},
};
use std::{
    cell::Cell,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    thread,
    time::{Duration, Instant},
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
enum RadioMsg {
    Job(Seq, RadioJob),
    Watch,
    Shutdown,
}
struct WatchGuard {
    watch: Option<radios::BluetoothWatch>,
    was_on: bool,
    failed: bool,
    watching: Arc<AtomicBool>,
    pending: Arc<AtomicBool>,
    tx: Sender<RadioMsg>,
}
impl WatchGuard {
    fn sync(&mut self, state: &mut Wireless, detail: &mut bool) {
        if state.bluetooth == radios::Switch::On {
            if !*detail && !self.was_on {
                state.devices = radios::connected_devices();
                *detail = true;
            }
            if self.watch.is_none() && !self.failed {
                let tx = self.tx.clone();
                let flag = Arc::clone(&self.pending);
                self.watch = radios::BluetoothWatch::start(move || {
                    if !flag.swap(true, Ordering::AcqRel) {
                        let _ = tx.send(RadioMsg::Watch);
                    }
                });
                if self.watch.is_some() {
                    self.watching.store(true, Ordering::Relaxed);
                } else {
                    self.failed = true;
                    self.watching.store(false, Ordering::Relaxed);
                }
            }
            self.was_on = true;
        } else {
            self.watch = None;
            self.was_on = false;
            self.failed = false;
            self.watching.store(false, Ordering::Relaxed);
        }
    }
}
const LANE_AUDIO: usize = 0;
const LANE_LIGHT: usize = 1;
const LANE_RADIO: usize = 2;
const LANE_NETWORKS: usize = 3;
const LANE_JOIN: usize = 4;

type Seq = u64;
type Delivery = (usize, Seq, Update);
type Queue<T> = Sender<(Seq, T)>;
fn start<T: Send + 'static>(
    hwnd: usize,
    tx: Sender<Delivery>,
    worker: impl FnOnce(Receiver<(Seq, T)>, Box<dyn Fn(usize, Seq, Update)>) + Send + 'static,
) -> Queue<T> {
    let (send, rx) = mpsc::channel();
    thread::spawn(move || unsafe {
        if RoInitialize(RO_INIT_MULTITHREADED).is_err() {
            return;
        }
        worker(
            rx,
            Box::new(move |lane, seq, data| {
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
    radio: Sender<RadioMsg>,
    bt_watching: Arc<AtomicBool>,
    latest: [Cell<Seq>; 5],
}
impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.radio.send(RadioMsg::Shutdown);
    }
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
        let audio = start::<AudioJob>(hwnd, tx.clone(), |jobs, send| {
            let mut enum_dev = None;
            while let Ok(first) = jobs.recv() {
                let mut edits = vec![];
                let (mut last, mut full, mut mixer, mut streaming) = (0, false, false, false);
                for (seq, job) in std::iter::once(first).chain(jobs.try_iter()) {
                    last = seq;
                    full |= job.full;
                    mixer |= job.mixer;
                    streaming = job.streaming;
                    if let Some(edit) = job.edit {
                        merge(&mut edits, edit);
                    }
                }
                let was_cached = enum_dev.is_some();
                if !was_cached {
                    enum_dev = audio::enumerator().ok();
                }
                let mut error = None;
                for (channel, id, edit) in edits {
                    let applied = enum_dev
                        .as_ref()
                        .is_some_and(|dev| audio::apply_with(dev, channel, &id, edit).is_ok());
                    if !applied {
                        enum_dev = audio::enumerator().ok();
                        let retry = enum_dev
                            .as_ref()
                            .is_some_and(|dev| audio::apply_with(dev, channel, &id, edit).is_ok());
                        if !retry {
                            error = Some("Audio device changed or became unavailable.");
                        }
                    }
                }
                // Pointer-up always enqueues a non-streaming read. Avoid listing
                // every app session and querying its process on each drag step.
                if streaming && error.is_none() {
                    continue;
                }
                let mut sound = enum_dev
                    .as_ref()
                    .map(|dev| audio::read_with(dev, full, mixer))
                    .unwrap_or_default();
                if sound.output.is_none() && (!full || sound.mic.is_none()) {
                    enum_dev = None;
                    if let Some(Ok(dev)) = was_cached.then(audio::enumerator) {
                        sound = audio::read_with(&dev, full, mixer);
                        if sound.output.is_some() || (full && sound.mic.is_some()) {
                            enum_dev = Some(dev);
                        }
                    }
                }
                send(LANE_AUDIO, last, Update::Audio(sound, full, mixer, error));
            }
        });
        let (radio, radio_rx) = mpsc::channel::<RadioMsg>();
        let bt_watching = Arc::new(AtomicBool::new(false));
        {
            let radio_tx = radio.clone();
            let watching = Arc::clone(&bt_watching);
            let tx = tx.clone();
            thread::spawn(move || unsafe {
                if RoInitialize(RO_INIT_MULTITHREADED).is_err() {
                    return;
                }
                let send = |lane: usize, seq: Seq, data: Update| {
                    if tx.send((lane, seq, data)).is_ok() {
                        let _ = PostMessageW(Some(HWND(hwnd as _)), READY, WPARAM(0), LPARAM(0));
                    }
                };
                let mut guard = WatchGuard {
                    watch: None,
                    was_on: false,
                    failed: false,
                    watching,
                    pending: Arc::new(AtomicBool::new(false)),
                    tx: radio_tx,
                };
                let mut last_radio_seq: Seq = 0;
                let mut pending: Option<RadioMsg> = None;
                loop {
                    let Some(msg) = pending.take().or_else(|| radio_rx.recv().ok()) else {
                        break;
                    };
                    match msg {
                        RadioMsg::Shutdown => break,
                        RadioMsg::Watch => {
                            guard.pending.store(false, Ordering::Release);
                            let mut seq = last_radio_seq;
                            while let Ok(incoming) = radio_rx.try_recv() {
                                match incoming {
                                    RadioMsg::Watch => {
                                        guard.pending.store(false, Ordering::Release);
                                    }
                                    RadioMsg::Job(newer, RadioJob::Read(_)) => {
                                        seq = newer;
                                        last_radio_seq = newer;
                                    }
                                    other => {
                                        pending = Some(other);
                                        break;
                                    }
                                }
                            }
                            let mut detail = true;
                            let mut state = radios::read(detail);
                            guard.sync(&mut state, &mut detail);
                            send(LANE_RADIO, seq, Update::Radio(state, detail, None));
                        }
                        RadioMsg::Job(mut seq, job) => match job {
                            RadioJob::Read(mut detail) => {
                                last_radio_seq = seq;
                                while let Ok(incoming) = radio_rx.try_recv() {
                                    match incoming {
                                        RadioMsg::Job(newer, RadioJob::Read(more)) => {
                                            seq = newer;
                                            last_radio_seq = newer;
                                            detail |= more;
                                        }
                                        RadioMsg::Watch => {
                                            guard.pending.store(false, Ordering::Release);
                                            detail = true;
                                        }
                                        other => {
                                            pending = Some(other);
                                            break;
                                        }
                                    }
                                }
                                let mut state = radios::read(detail);
                                guard.sync(&mut state, &mut detail);
                                send(LANE_RADIO, seq, Update::Radio(state, detail, None));
                            }
                            RadioJob::Set(kind, on, permission) => {
                                last_radio_seq = seq;
                                let err = radios::toggle(kind, on, permission);
                                let mut detail = kind == Kind::Bluetooth;
                                let mut state = radios::read(detail);
                                guard.sync(&mut state, &mut detail);
                                send(LANE_RADIO, seq, Update::Radio(state, detail, err));
                            }
                            RadioJob::Networks => send(
                                LANE_NETWORKS,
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
                                send(LANE_JOIN, seq, Update::Joined(err));
                            }
                        },
                    }
                }
                drop(guard);
                RoUninitialize();
            });
        }
        Self {
            hwnd,
            tx,
            rx,
            audio,
            radio,
            bt_watching,
            light: None,
            latest: std::array::from_fn(|_| Cell::new(0)),
        }
    }
    fn bump(&self, lane: usize) -> Seq {
        let next = self.latest[lane].get() + 1;
        self.latest[lane].set(next);
        next
    }
    pub fn audio(
        &mut self,
        full: bool,
        mixer: bool,
        streaming: bool,
        edit: Option<(Channel, String, Edit)>,
    ) -> bool {
        let seq = if edit.is_some() {
            self.bump(LANE_AUDIO)
        } else {
            self.latest[LANE_AUDIO].get()
        };
        self.audio
            .send((
                seq,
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
        let seq = if level.is_some() {
            self.bump(LANE_LIGHT)
        } else {
            self.latest[LANE_LIGHT].get()
        };
        // WMI is only initialized when Quick settings actually needs it.
        let lane = self.light.get_or_insert_with(|| {
            start::<(Option<u8>, bool)>(self.hwnd, self.tx.clone(), |jobs, send| {
                let mut wmi: Option<Backlight> = None;
                let mut missing_until: Option<Instant> = None;
                while let Ok((mut seq, (mut change, mut moving))) = jobs.recv() {
                    for (newer, (value, dragging)) in jobs.try_iter() {
                        moving = dragging;
                        seq = newer;
                        change = value.or(change);
                    }
                    if change.is_none()
                        && !moving
                        && missing_until.is_some_and(|until| Instant::now() < until)
                    {
                        send(LANE_LIGHT, seq, Update::Light(None, None));
                        continue;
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
                        match panel.read() {
                            Ok(n) => {
                                value = Some(n);
                                missing_until = None;
                            }
                            Err(e) if Backlight::is_missing(&e) => {
                                missing_until = Some(Instant::now() + Duration::from_secs(60));
                            }
                            Err(_) => {
                                wmi = None;
                                missing_until = None;
                            }
                        }
                    } else if change.is_some() {
                        error = Some("Brightness couldn’t be changed.");
                    } else {
                        missing_until = Some(Instant::now() + Duration::from_secs(60));
                    }
                    send(LANE_LIGHT, seq, Update::Light(value, error));
                }
            })
        });
        lane.send((seq, (level, streaming))).is_ok()
    }
    pub fn watching_bluetooth(&self) -> bool {
        self.bt_watching.load(Ordering::Relaxed)
    }
    pub fn wireless(&self, detail: bool) {
        let _ = self.radio.send(RadioMsg::Job(
            self.latest[LANE_RADIO].get(),
            RadioJob::Read(detail),
        ));
    }
    pub fn radio(&mut self, kind: Kind, on: bool) -> bool {
        let seq = self.bump(LANE_RADIO);
        self.radio
            .send(RadioMsg::Job(
                seq,
                RadioJob::Set(kind, on, radios::request()),
            ))
            .is_ok()
    }
    pub fn networks(&self) -> bool {
        let seq = self.bump(LANE_NETWORKS);
        self.radio
            .send(RadioMsg::Job(seq, RadioJob::Networks))
            .is_ok()
    }
    pub fn join(&self, net: Network) -> bool {
        let seq = self.bump(LANE_JOIN);
        self.radio
            .send(RadioMsg::Job(seq, RadioJob::Join(net)))
            .is_ok()
    }
    pub fn next(&self) -> Option<Update> {
        while let Ok((lane, seq, update)) = self.rx.try_recv() {
            if self.latest[lane].get() == seq {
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
