//! Hardware pages. Keep selected identities with the painted rows. A worker
//! completion or a reordered Windows list cannot change a confirmed target.
use super::Page;
use crate::{
    shell,
    suite::{
        bus::DirtyFlags,
        hardware::{
            acoustics::UiSoundCue,
            audio_studio::{self, AppAudioSession, ComGuard},
            bt_codec,
            ddcci::{self, MonitorInputSource, PhysicalMonitorInfo},
            network_vpn::{self, DnsPreset, VpnProfile},
            tray_hub::{self, PeripheralBattery, TrayClickKind, TrayIconEntry},
        },
        FeatureId::{self, *},
    },
    App,
};
use std::{
    collections::BTreeMap,
    net::Ipv4Addr,
    sync::mpsc::{self, Receiver, TryRecvError},
};

mod display;
mod network;
mod tray;

type Feedback = Result<String, String>;

#[derive(Clone)]
enum Command {
    Settings(&'static str),
    Session(AppAudioSession),
    Output(Option<String>),
    Back,
    Displays,
    Brightness(String, u8),
    Contrast(String, u8),
    Source(String, MonitorInputSource),
    Link(bool),
    Schedule,
    Restore,
    ScanTray(bool),
    Overflow,
    Icon(TrayIconEntry, TrayClickKind),
    Vpn(VpnProfile),
    Adapter(String),
    Dns {
        adapter: String,
        expected: Vec<Ipv4Addr>,
        preset: Option<DnsPreset>,
    },
    Arm(Option<String>),
    RestoreMic,
    Volume(u8),
    Preview(&'static str),
    Visualizer(bool),
}

enum Completed {
    Monitors(Vec<PhysicalMonitorInfo>),
    Tray(Vec<TrayIconEntry>, Vec<PeripheralBattery>),
    Message(Feedback),
}

#[derive(Default)]
pub(crate) struct State {
    rendered: Option<FeatureId>,
    choices: Vec<Command>,
    session: Option<AppAudioSession>,
    adapter: Option<String>,
    dns_originals: BTreeMap<String, Vec<Ipv4Addr>>,
    jobs: BTreeMap<FeatureId, Receiver<Completed>>,
    last_scan: u64,
    last_guard: u64,
    last_schedule: Option<u64>,
    last_status: u64,
    paused: bool,
}

struct Menu {
    page: Page,
    choices: Vec<Command>,
}

impl Menu {
    fn new(summary: impl Into<String>, hint: &str) -> Self {
        Self {
            page: Page::new(summary, hint),
            choices: Vec::new(),
        }
    }
    fn row(&mut self, cmd: Command, title: impl Into<String>, detail: impl Into<String>) {
        self.page.row(self.choices.len() as u32, title, detail);
        self.choices.push(cmd);
    }
    fn confirm(&mut self, cmd: Command, title: impl Into<String>, detail: impl Into<String>) {
        self.page.confirm(self.choices.len() as u32, title, detail);
        self.choices.push(cmd);
    }
}

fn start_job(
    app: &mut App,
    id: FeatureId,
    task: impl FnOnce() -> Completed + Send + 'static,
) -> Feedback {
    if app.actions.devices.jobs.contains_key(&id) {
        return Err("Still working".into());
    }
    let (tx, rx) = mpsc::channel();
    let bus = app.suite.bus.clone();
    std::thread::Builder::new()
        .name(format!("glint-{}", id.slug()))
        .spawn(move || {
            let _com = ComGuard::enter();
            let _ = tx.send(task());
            bus.mark_dirty(match id {
                F09MonitorStudio => DirtyFlags::DISPLAYS,
                F13SystemTrayHub => DirtyFlags::TRAY_BATTERIES,
                F32NetworkVpnSwitcher => DirtyFlags::NETWORK_VPN,
                _ => DirtyFlags::AUDIO,
            });
        })
        .map_err(|e| e.to_string())?;
    app.actions.devices.jobs.insert(id, rx);
    Ok("Waiting for Windows…".into())
}

fn active(app: &App, id: FeatureId) -> bool {
    app.s
        .suite_ui
        .detail
        .as_ref()
        .is_some_and(|view| view.id == id)
}

fn finish_jobs(app: &mut App) {
    let mut ready = Vec::new();
    app.actions.devices.jobs.retain(|id, rx| {
        match rx.try_recv() {
            Err(TryRecvError::Empty) => return true,
            Err(TryRecvError::Disconnected) => {
                ready.push((*id, Completed::Message(Err("Device worker stopped".into()))))
            }
            Ok(result) => ready.push((*id, result)),
        }
        false
    });
    for (id, result) in ready {
        if !app.suite.config.is_enabled(id) {
            continue;
        }
        let message = match result {
            Completed::Monitors(monitors) => {
                let count = monitors.len();
                app.suite.hardware.monitors.accept_scan(monitors);
                Ok(format!("Found {count} displays"))
            }
            Completed::Tray(icons, batteries) => {
                let status = format!("{} icons · {} peripherals", icons.len(), batteries.len());
                let alerts = app.suite.hardware.tray.accept_scan(icons, batteries);
                let now = crate::suite::vaults::clipboard_vault::now_epoch_ms();
                for alert in alerts {
                    app.suite
                        .overlays
                        .live_activity
                        .push_activity(alert.to_live_activity(), now);
                    app.suite.bus.mark_dirty(DirtyFlags::CENTER_PILL);
                }
                Ok(status)
            }
            Completed::Message(message) => message,
        };
        if let Some(view) = app.s.suite_ui.detail.as_mut().filter(|view| view.id == id) {
            view.error = message.is_err();
            view.message = message.unwrap_or_else(|e| e);
            app.actions.refresh = true;
        }
    }
}

pub(crate) fn page(app: &mut App, id: FeatureId, input: &str) -> Page {
    if app.s.demo || !app.suite.config.is_enabled(id) {
        return Page::new("Live controls unavailable", "");
    }
    let opening = !active(app, id);
    if opening {
        app.actions.devices.session = None;
        app.actions.devices.adapter = None;
    }
    let menu = match id {
        F03AudioStudio => audio_page(app),
        F09MonitorStudio => display::page(app, opening, input),
        F13SystemTrayHub => tray::page(app, opening),
        F32NetworkVpnSwitcher => network::page(app),
        F39AudioCodecGuard => codec_page(app),
        F45GlintAcoustics => sounds_page(app),
        F48MediaVisualizer => visualizer_page(app),
        _ => Menu::new("Unavailable", ""),
    };
    app.actions.devices.rendered = Some(id);
    app.actions.devices.choices = menu.choices;
    menu.page
}

pub(crate) fn run(app: &mut App, id: FeatureId, key: u32, input: &str) -> Feedback {
    let state = &app.actions.devices;
    if app.s.demo || !app.suite.config.is_enabled(id) || state.rendered != Some(id) {
        return Err("Controls unavailable".into());
    }
    let cmd = state
        .choices
        .get(key as usize)
        .cloned()
        .ok_or("Refresh the list first")?;
    match cmd {
        Command::Settings(uri) => {
            if shell::launch(uri) {
                Ok("Sent request to Windows Settings".into())
            } else {
                Err("Windows Settings unavailable".into())
            }
        }
        Command::Back => {
            app.actions.devices.session = None;
            app.actions.devices.adapter = None;
            Ok(String::new())
        }
        Command::Session(s) => {
            app.actions.devices.session = Some(s);
            Ok("Choose a playback output".into())
        }
        Command::Output(id) => {
            let session = app
                .actions
                .devices
                .session
                .as_ref()
                .ok_or("Select an app first")?;
            let result = audio_studio::set_app_output(session, id.as_deref());
            app.actions.devices.session = None;
            result
        }
        Command::Arm(target) => {
            let guard = &mut app.suite.hardware.codec_guard;
            if target.is_some() && !guard.is_a2dp_stereo_lock_enabled() {
                return Err("Enable the stereo preference in Audio first".into());
            }
            guard.arm(target);
            if guard.approved_mic().is_none() {
                return Ok("Stopped automatic mic changes".into());
            }
            check_guard(app)
        }
        Command::RestoreMic => {
            if mic_busy(app) {
                return Err("Wait until microphone use ends".into());
            }
            app.suite.hardware.codec_guard.restore()
        }
        Command::Volume(percent) => {
            app.suite
                .hardware
                .acoustics
                .set_volume(f32::from(percent) / 100.);
            Ok(format!("Cue volume · {percent}%"))
        }
        Command::Preview(name) => play(app, name),
        Command::Visualizer(paused) => {
            app.actions.devices.paused = paused;
            sync_playback(app);
            Ok(app.suite.hardware.visualizer.status().into())
        }
        _ => match id {
            F09MonitorStudio => display::run(app, cmd, input),
            F13SystemTrayHub => tray::run(app, cmd),
            F32NetworkVpnSwitcher => network::run(app, cmd),
            _ => Err("Unknown device action".into()),
        },
    }
}

fn audio_page(app: &App) -> Menu {
    let mut menu = Menu::new(
        "Select a playback app · Windows saves its output preference",
        "",
    );
    match audio_studio::routing_sessions() {
        Ok((outputs, sessions)) => {
            if let Some(s) = &app.actions.devices.session {
                menu.page.summary =
                    format!("{} · PID {} · media and console output", s.app_name, s.pid);
                menu.row(
                    Command::Back,
                    "‹ Choose another app",
                    "Refresh playback sessions",
                );
                menu.confirm(
                    Command::Output(None),
                    "Use system default",
                    "Remove this app’s Windows output override",
                );
                for output in outputs {
                    menu.confirm(
                        Command::Output(Some(output.id)),
                        output.name,
                        if output.is_default_multimedia {
                            "Current Windows default".to_owned()
                        } else {
                            output.description
                        },
                    );
                }
            } else {
                if sessions.is_empty() {
                    menu.page.summary = "Start playback in an app, then refresh".into();
                }
                for s in sessions {
                    let endpoint = outputs
                        .iter()
                        .find(|o| Some(&o.id) == s.routed_device_id.as_ref())
                        .map_or("Unknown", |o| o.name.as_str());
                    let title = format!("{} · PID {}", s.app_name, s.pid);
                    let detail = format!(
                        "{} · {endpoint}",
                        if s.active { "Playing" } else { "Idle session" }
                    );
                    menu.row(Command::Session(s), title, detail);
                }
            }
        }
        Err(e) => menu.page.summary = e,
    }
    menu.row(
        Command::Settings(audio_studio::WINDOWS_APP_VOLUME_URI),
        "Windows Volume mixer",
        "Review app overrides, including disconnected devices",
    );
    menu
}

fn mic_busy(app: &App) -> bool {
    app.suite
        .overlays
        .live_activity
        .privacy_snapshot()
        .mic_active
        || audio_studio::capture_in_use().unwrap_or(true)
}

fn check_guard(app: &mut App) -> Feedback {
    let busy = mic_busy(app);
    let guard = &mut app.suite.hardware.codec_guard;
    let result = guard.enforce_live(busy);
    guard.status = match &result {
        Ok(msg) | Err(msg) => msg.clone(),
    };
    result
}

fn codec_page(app: &App) -> Menu {
    let guard = &app.suite.hardware.codec_guard;
    let (_, inputs) = audio_studio::probe_live_endpoints(false);
    let mic = inputs
        .iter()
        .find(|ep| ep.is_default_communications)
        .map_or("Unavailable", |ep| ep.name.as_str());
    let mut menu = Menu::new(format!("Codec unverified · Windows call mic · {mic}"), "");
    if guard.approved_mic().is_some() {
        menu.row(
            Command::Arm(None),
            "Stop automatic switching",
            &guard.status,
        );
    }
    if guard.can_restore() {
        menu.confirm(
            Command::RestoreMic,
            "Restore previous call mic",
            "Stops switching and verifies the previous device is available",
        );
    }
    if guard.is_a2dp_stereo_lock_enabled() {
        for mic in inputs.into_iter().filter(|ep| {
            !bt_codec::is_bluetooth_endpoint(&ep.name, &ep.description)
                && !bt_codec::is_bluetooth_hfp_endpoint(&ep.name, &ep.description)
        }) {
            let armed = guard.approved_mic() == Some(&mic.id);
            menu.confirm(
                Command::Arm(Some(mic.id)),
                format!(
                    "{} · {}",
                    if armed { "Armed" } else { "Use for calls" },
                    mic.name
                ),
                "Until exit · replace the hands-free call default only when idle",
            );
        }
    }
    menu.row(
        Command::Settings("ms-settings:sound"),
        "Windows Sound",
        if guard.is_a2dp_stereo_lock_enabled() {
            "Windows keeps the selected call mic until changed"
        } else {
            "Turn on the stereo preference in the Audio tab first"
        },
    );
    menu
}

fn sounds_page(app: &App) -> Menu {
    let engine = &app.suite.hardware.acoustics;
    let volume = (engine.config().volume * 100.).round() as u8;
    let status = engine.last_error().unwrap_or_else(|| {
        if engine.is_suppressed() {
            "Muted".into()
        } else {
            "Calls, presentations and gaming mute cues".into()
        }
    });
    let mut menu = Menu::new(format!("{volume}% · {status}"), "");
    menu.row(
        Command::Volume(volume.saturating_sub(5)),
        "Quieter",
        "Decrease by 5%",
    );
    menu.row(
        Command::Volume((volume + 5).min(100)),
        "Louder",
        "Increase by 5%",
    );
    menu.row(
        Command::Volume(if volume == 0 { 35 } else { 0 }),
        if volume == 0 {
            "Restore 35%"
        } else {
            "Mute cues"
        },
        "Volume applies until exit",
    );
    for name in ["pin", "open", "close", "error"] {
        menu.row(
            Command::Preview(name),
            format!("Preview {name}"),
            "Play once at the current volume",
        );
    }
    menu
}

fn play(app: &mut App, name: &str) -> Feedback {
    if app.s.demo || !app.suite.config.is_enabled(F45GlintAcoustics) || mic_busy(app) {
        return Err("Cues muted".into());
    }
    let sound = match name {
        "pin" => UiSoundCue::Pin,
        "open" => UiSoundCue::Snap,
        "close" => UiSoundCue::Capture,
        "error" => UiSoundCue::Error,
        _ => return Err("Unknown sound".into()),
    };
    let engine = &mut app.suite.hardware.acoustics;
    if engine.is_suppressed() {
        return Err("Cues muted".into());
    }
    if engine.play_ui_cue(sound, 0., true).is_some() {
        Ok("Cue queued".into())
    } else {
        Err("Unable to queue sound".into())
    }
}

pub(crate) fn cue(app: &mut App, name: &str) {
    let _ = play(app, name);
}

fn visualizer_page(app: &App) -> Menu {
    let paused = app.actions.devices.paused;
    let engine = &app.suite.hardware.visualizer;
    let mut menu = Menu::new(
        if paused {
            "Paused manually"
        } else {
            engine.status()
        },
        "",
    );
    menu.row(
        Command::Visualizer(!paused),
        if paused {
            "Resume on playback"
        } else {
            "Pause visualization"
        },
        "Uses the default output mix during media playback",
    );
    menu.row(
        Command::Settings("ms-settings:sound"),
        "Windows Sound",
        "Select the output to visualize",
    );
    menu
}

fn sync_playback(app: &mut App) {
    let enabled = app.suite.config.is_enabled(F48MediaVisualizer);
    let playing = enabled && !app.actions.devices.paused && app.s.song.playing;
    let yielded = app.suite.gaming_yield.should_yield_gpu();
    let controller = &mut app.suite.hardware.visualizer;
    let before = controller.should_capture();
    controller.bind_bus(&app.suite.bus);
    controller.set_playback_and_gates(
        playing,
        app.suite.config.reduce_motion || !app.s.motion,
        yielded,
    );
    if controller.is_enabled() != enabled {
        controller.set_enabled(enabled);
    }
    if before != controller.should_capture() {
        app.suite.bus.mark_dirty(DirtyFlags::CENTER_PILL);
    }
}

pub(crate) fn tick(app: &mut App, now_ms: u64) {
    if app.s.demo {
        return;
    }
    finish_jobs(app);
    sync_playback(app);
    let cues = app.suite.config.is_enabled(F45GlintAcoustics);
    if app.suite.hardware.acoustics.config().enabled != cues {
        app.suite.hardware.acoustics.set_enabled(cues);
    }
    if app.suite.config.is_enabled(F09MonitorStudio) {
        display::tick(app, now_ms);
    }
    if active(app, F13SystemTrayHub)
        && app.suite.config.is_enabled(F13SystemTrayHub)
        && now_ms.abs_diff(app.actions.devices.last_scan) > 15000
        && !app.actions.devices.jobs.contains_key(&F13SystemTrayHub)
    {
        let _ = tray::scan(app, false, false);
    }
    if !app.suite.config.is_enabled(F39AudioCodecGuard) {
        if app.suite.hardware.codec_guard.approved_mic().is_some() {
            app.suite.hardware.codec_guard.arm(None);
        }
    } else if app.suite.hardware.codec_guard.approved_mic().is_some()
        && now_ms.abs_diff(app.actions.devices.last_guard) >= 3000
    {
        app.actions.devices.last_guard = now_ms;
        let _ = check_guard(app);
        app.actions.refresh |= active(app, F39AudioCodecGuard);
    }
    if (active(app, F48MediaVisualizer) || active(app, F45GlintAcoustics))
        && now_ms.abs_diff(app.actions.devices.last_status) >= 1000
    {
        app.actions.devices.last_status = now_ms;
        app.actions.refresh = true;
    }
}
