use super::{
    network::{self, Link},
    random,
    transfer::{cancelled, Transfer},
    wire::{self, Peer},
    Relay, Request, Snapshot, Stage, Tap,
};
use qrcodegen::{QrCode, QrCodeEcc};
use serde_json::json;
use std::{
    io,
    net::TcpListener,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

const PAIR_TIMEOUT: Duration = Duration::from_secs(180);
const IDLE: Duration = Duration::from_secs(15 * 60);
const RECONNECT: Duration = Duration::from_secs(90);
const OFFLINE: &str = "Connection closed. Scan a new code to reconnect.";
const EXPIRED: &str = "Code expired. Get a new one to connect.";
const START_ERROR: &str = "Couldn't start here. Check your network.";
const MAX_HANDSHAKES: usize = 8;
const UI_RATE: Duration = Duration::from_millis(100);

pub fn run(
    link: Link,
    multi: bool,
    dir: PathBuf,
    rx: Receiver<Request>,
    stop: Arc<AtomicBool>,
    relay: Relay,
) -> &'static str {
    let Ok(endpoint) = Endpoint::bind(link) else {
        return START_ERROR;
    };
    endpoint.serve(multi, dir, rx, stop, relay)
}

pub(super) struct Endpoint {
    listener: TcpListener,
    link: Link,
    host: String,
    key: [u8; 32],
}
impl Endpoint {
    pub(super) fn bind(link: Link) -> io::Result<Self> {
        let listener = TcpListener::bind((link.ip, 0))?;
        listener.set_nonblocking(true)?;
        let host = listener.local_addr()?.to_string();
        Ok(Self {
            listener,
            link,
            host,
            key: random()?,
        })
    }
    pub(super) fn url(&self) -> String {
        format!(
            "http://{}/#{}",
            self.host,
            data_encoding::BASE64URL_NOPAD.encode(&self.key)
        )
    }
    pub(super) fn serve(
        self,
        multi: bool,
        dir: PathBuf,
        rx: Receiver<Request>,
        stop: Arc<AtomicBool>,
        relay: Relay,
    ) -> &'static str {
        let Ok(code) = QrCode::encode_text(&self.url(), QrCodeEcc::Medium) else {
            return START_ERROR;
        };
        let mut t = Transfer::new(
            dir,
            Snapshot {
                stage: Stage::Scan,
                qr: Some(Arc::new(code)),
                network: format!("{}  ·  {}", self.link.kind, self.link.ip),
                alternatives: multi,
                seconds: PAIR_TIMEOUT.as_secs(),
                ..Default::default()
            },
        );
        let mut pool: Vec<thread::JoinHandle<()>> = vec![];
        let (tx, new) = mpsc::sync_channel::<Peer>(MAX_HANDSHAKES);
        let created = Instant::now();
        let mut refresh = created;
        let mut network_check = created;
        let mut peer: Option<Peer> = None;
        let mut client = None;
        let mut offline = None;
        relay.post(t.state.clone());
        let reason = 'session: loop {
            if stop.load(Ordering::Acquire) {
                break OFFLINE;
            }
            if t.state.stage == Stage::Paired {
                if t.last_activity.elapsed() >= IDLE {
                    break "Phone disconnected after 15 minutes idle.";
                }
                if offline.is_some_and(|at: Instant| at.elapsed() >= RECONNECT) {
                    break OFFLINE;
                }
            } else if created.elapsed() >= PAIR_TIMEOUT {
                break EXPIRED;
            }
            if network_check.elapsed() >= Duration::from_secs(5) && !self.link.ip.is_loopback() {
                network_check = Instant::now();
                if !network::links().contains(&self.link) {
                    break "Network changed. Pair again on this Wi-Fi.";
                }
            }
            pool.retain(|w| !w.is_finished());
            for _ in 0..MAX_HANDSHAKES {
                let (stream, addr) = match self.listener.accept() {
                    Ok(conn) => conn,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(_) => break 'session OFFLINE,
                };
                if !self.link.accepts(addr.ip()) || pool.len() >= MAX_HANDSHAKES {
                    continue;
                }
                let key = self.key;
                let host = self.host.clone();
                let tx = tx.clone();
                let stop = stop.clone();
                let work = thread::Builder::new()
                    .name("phone-hello".into())
                    .spawn(move || {
                        if let Ok(Some(p)) = wire::connect(stream, &host, &key, stop) {
                            let _ = tx.try_send(p);
                        }
                    });
                if let Ok(worker) = work {
                    pool.push(worker);
                }
            }
            let mut changed = false;
            let mut failed = false;
            if let Some(offer) = t.state.text_offer.as_ref().filter(|o| o.expired()) {
                let id = offer.id;
                if let Some(p) = &mut peer {
                    failed |= t
                        .text_command(p, super::clipboard::Command::Dismiss(id))
                        .is_err();
                    changed = true;
                }
            }
            while let Ok(mut phone) = new.try_recv() {
                if client.is_some_and(|id| id != phone.client) {
                    let _ = phone
                        .json(json!({"op":"end","message":"Another phone is already connected."}));
                    continue;
                }
                if client.is_none() {
                    let Ok(num) = random::<4>() else {
                        break 'session START_ERROR;
                    };
                    t.state.code = u32::from_le_bytes(num) % 1_000_000;
                    t.state.device = phone.device;
                    t.state.qr = None;
                    t.state.stage = Stage::Confirm;
                    client = Some(phone.client);
                }
                t.state.online = true;
                failed = if t.state.stage == Stage::Paired {
                    t.connected(&mut phone).is_err()
                } else {
                    phone
                        .json(json!({"op":"pair","code":format!("{:06}",t.state.code)}))
                        .is_err()
                };
                peer = Some(phone);
                offline = None;
                changed = true;
            }

            while let Ok(command) = rx.try_recv() {
                changed = true;
                match command {
                    Request::Text(connection, command)
                        if t.state.stage == Stage::Paired
                            && t.state.connection == connection
                            && !failed
                            && !stop.load(Ordering::Acquire) =>
                    {
                        if let Some(p) = &mut peer {
                            failed |= t.text_command(p, command).is_err();
                        }
                    }
                    Request::Tap(Tap::Allow(code))
                        if t.state.stage == Stage::Confirm
                            && code == t.state.code
                            && t.state.online =>
                    {
                        if let Some(p) = &mut peer {
                            t.state.stage = Stage::Paired;
                            t.last_activity = Instant::now();
                            failed |= t.connected(p).is_err();
                        }
                    }
                    Request::Files(paths) if t.state.stage == Stage::Paired => {
                        t.files(paths);
                        if let Some(p) = &mut peer {
                            failed |= t.list(p).is_err();
                        }
                    }
                    Request::Tap(Tap::Remove(id)) => {
                        let active = t.remove(id);
                        if let Some(p) = &mut peer {
                            if active {
                                failed |= p.json(cancelled(id)).is_err();
                            }
                            failed |= t.list(p).is_err();
                        }
                    }
                    Request::Tap(Tap::Cancel(id)) if t.cancel(id) => {
                        if let Some(p) = &mut peer {
                            failed |= p.json(cancelled(id)).is_err();
                        }
                    }
                    #[cfg(test)]
                    Request::DropConnection => {
                        failed = true;
                    }
                    _ => (),
                }
            }

            let was_busy = t.state.progress.is_some();
            if let Some(p) = &mut peer {
                for _ in 0..24 {
                    if failed || stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let bytes = match p.read() {
                        Ok(Some(data)) => data,
                        Ok(None) => break,
                        Err(_) => {
                            failed = true;
                            break;
                        }
                    };
                    // A phone can dismiss the pairing request before approval.
                    // No file or metadata operation is routed until approval.
                    if t.state.stage != Stage::Paired {
                        if bytes == b"\0{\"op\":\"bye\"}" {
                            break 'session "Pairing cancelled on the phone.";
                        }
                        failed = true;
                        break;
                    }
                    changed |= bytes.first() == Some(&0) && !was_busy;
                    match t.packet(p, &bytes) {
                        Ok(false) => break 'session OFFLINE,
                        Ok(true) => (),
                        Err(_) => {
                            failed = true;
                            break;
                        }
                    }
                }
                if !failed {
                    failed = t.pump(p).is_err();
                }
            }
            if failed {
                t.pause();
                peer = None;
                offline = Some(Instant::now());
                changed = true;
            }
            let busy = t.state.progress.is_some();
            if t.state.stage != Stage::Paired {
                let secs = PAIR_TIMEOUT
                    .as_secs()
                    .saturating_sub(created.elapsed().as_secs());
                changed |= secs != t.state.seconds;
                t.state.seconds = secs;
            }
            if changed || busy != was_busy || (busy && refresh.elapsed() >= UI_RATE) {
                relay.post(t.state.clone());
                refresh = Instant::now();
            }
            // Once the browser is authenticated this wait normally ends on
            // socket readiness. No frame-rate polling or idle dock work.
            let mut fds = [network::poll(&self.listener, false); 2];
            let n = if let Some(p) = &peer {
                fds[1] = network::poll(p.stream(), false);
                2
            } else {
                1
            };
            if !network::wait(&mut fds[..n], if busy { 8 } else { 65 }) {
                break OFFLINE;
            }
        };
        t.revoke_text();
        if let Some(mut p) = peer {
            let _=p.json(json!({"op":"end","message":if reason==EXPIRED{"Pairing code expired."}else{"Disconnected from Glint."}}));
        }
        stop.store(true, Ordering::Release);
        reason
    }
}
