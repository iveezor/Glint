//! Opt-in loopback harness for browser tests. Compiled only by cargo test.
//! All inputs live under a disposable directory supplied by the test runner.
use super::*;
use serde_json::json;
use std::{
    env, fs,
    net::Ipv4Addr,
    time::{Duration, Instant},
};

#[test]
fn redraws_are_coalesced() {
    let relay = Relay {
        hwnd: 0,
        slot: Default::default(),
    };
    for received in 0..1000 {
        relay.post(Snapshot {
            received,
            ..Default::default()
        });
    }
    assert_eq!(relay.take().unwrap().received, 999);
    assert!(relay.take().is_none());
}
#[test]
fn demo_and_unopened_pages_have_no_service() {
    let mut phone = Phone::default();
    assert!(!phone.active());
    phone.tap(HWND::default(), Tap::Start, true);
    assert!(!phone.active());
    assert!(phone.service.is_none());
}
#[test]
fn disabling_phone_revokes_approval() {
    let mut phone = Phone::default();
    phone.view.stage = Stage::Paired;
    phone.view.online = true;
    phone.view.text_enabled = true;
    phone.view.text_offer = Some(clipboard::Offer::new("fixture".into()).unwrap());
    assert!(phone.text_offer().is_some());
    phone.set_enabled(false);
    assert!(!phone.active());
    assert!(!phone.text_enabled());
    assert!(phone.text_offer().is_none());
    assert!(phone.disabled);
    assert!(phone.service.is_none());
}

#[test]
#[ignore = "interactive fixture for the browser integration suite"]
fn loopback_browser() {
    let Some(root) = env::var_os("GLINT_PHONE_QA").map(PathBuf::from) else {
        return;
    };
    assert!(root.is_absolute());
    let downloads = root.join("in");
    fs::create_dir(&downloads).unwrap();
    let endpoint = server::Endpoint::bind(network::Link {
        ip: Ipv4Addr::LOCALHOST,
        prefix: 8,
        kind: "Test",
    })
    .unwrap();
    let url = endpoint.url();
    let relay = Relay {
        hwnd: 0,
        slot: Default::default(),
    };
    let stop = Arc::<AtomicBool>::default();
    let (tx, rx) = mpsc::channel();
    let worker = thread::spawn({
        let relay = relay.clone();
        let stop = stop.clone();
        move || endpoint.serve(false, downloads, rx, stop, relay)
    });
    fs::write(root.join("url"), url).unwrap();
    let start = Instant::now();
    let mut snapshot = Snapshot::default();
    while !worker.is_finished() && start.elapsed().as_secs() < 240 && !root.join("stop").exists() {
        if let Some(s) = relay.take() {
            snapshot = s;
            let status = json!({
                "stage":format!("{:?}",snapshot.stage),
                "online":snapshot.online,"device":snapshot.device,"code":snapshot.code,
                "received":snapshot.received,"sent":snapshot.sent,"offers":snapshot.offers,
                "bytes":snapshot.progress.as_ref().map(|p|p.done),"message":snapshot.message,
                "textEnabled":snapshot.text_enabled,"textPending":snapshot.text_offer.is_some()
            });
            let tmp = root.join("state.json.tmp");
            let state = root.join("state.json");
            fs::write(&tmp, status.to_string()).unwrap();
            for attempt in 0..20 {
                match fs::rename(&tmp, &state) {
                    Ok(()) => break,
                    Err(e) if attempt == 19 => panic!("rename state.json: {e}"),
                    Err(_) => thread::sleep(Duration::from_millis(5)),
                }
            }
        }
        let signal = root.join("action");
        if let Ok(command) = fs::read_to_string(&signal) {
            if !command.is_empty() {
                let request = match command.trim() {
                    "drop" => Some(Request::DropConnection),
                    "approve" => Some(Request::Tap(Tap::Allow(snapshot.code))),
                    "wrong" => Some(Request::Tap(Tap::Allow(snapshot.code + 1))),
                    "enable-text" => Some(Request::Text(
                        snapshot.connection,
                        clipboard::Command::Enable,
                    )),
                    "send-text" => Some(Request::Text(
                        snapshot.connection,
                        clipboard::Command::Send("Glint 🪄\nשלום".into()),
                    )),
                    "dismiss-text" => snapshot.text_offer.as_ref().map(|o| {
                        Request::Text(snapshot.connection, clipboard::Command::Dismiss(o.id))
                    }),
                    "cancel" => snapshot
                        .progress
                        .as_ref()
                        .map(|p| Request::Tap(Tap::Cancel(p.id))),
                    "remove" => snapshot
                        .offers
                        .first()
                        .map(|p| Request::Tap(Tap::Remove(p.0))),
                    "offer" => Some(Request::Files(Ok(fs::read_dir(root.join("out"))
                        .unwrap()
                        .filter_map(|p| p.ok().map(|e| e.path()))
                        .collect()))),
                    _ => None,
                };
                if let Some(request) = request {
                    let _ = tx.send(request);
                }
                fs::remove_file(signal).unwrap();
            }
        }
        thread::sleep(Duration::from_millis(16));
    }
    stop.store(true, Ordering::Release);
    let _ = worker.join().unwrap();
}
