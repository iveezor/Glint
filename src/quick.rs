//! State shared by the dock indicators, quick settings and the launcher.
//! Demo values never read or write device state.
use crate::{
    audio::{Channel, Line},
    radios::{Kind, Network, Switch, Wireless},
    screens::{self, Monitor},
    shell,
};
use std::time::Instant;
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    #[default]
    Main,
    Wifi,
    Networks,
    Bluetooth,
    Sound,
    Mixer,
    Display,
    Power,
    Phone,
}
use Page::*;
impl Page {
    pub fn route(path: &str) -> Option<Self> {
        Some(match path {
            "glint:quick" => Main,
            "glint:wifi" => Wifi,
            "glint:bluetooth" => Bluetooth,
            "glint:sound" => Sound,
            "glint:mixer" => Mixer,
            "glint:display" => Display,
            "glint:power" => Power,
            "glint:phone" => Phone,
            _ => return None,
        })
    }
    pub fn title(self) -> &'static str {
        match self {
            Main => "Quick settings",
            Wifi => "Wi-Fi",
            Networks => "Available networks",
            Bluetooth => "Bluetooth",
            Sound => "Sound",
            Mixer => "Volume mixer",
            Display => "Displays",
            Power => "Power & battery",
            Phone => "Phone transfer",
        }
    }
    pub fn back(self) -> Option<Self> {
        match self {
            Main => None,
            Networks => Some(Wifi),
            Mixer => Some(Sound),
            _ => Some(Main),
        }
    }
    pub fn windows(self) -> &'static str {
        match self {
            Main => "ms-settings:",
            Wifi | Networks => "ms-settings:network-wifi",
            Bluetooth => "ms-settings:bluetooth",
            Sound => "ms-settings:sound",
            Mixer => "ms-settings:apps-volume",
            Display => "ms-settings:display",
            Power => "ms-settings:powersleep",
            Phone => "ms-settings:network-status",
        }
    }
}
pub fn alias_score(route: &str, q: &str) -> Option<u8> {
    let terms: &[&str] = match Page::route(route) {
        Some(Wifi) => &["wifi", "wi fi", "wi-fi", "internet", "network", "wireless"],
        Some(Bluetooth) => &["bt", "pair"],
        Some(Sound) => &[
            "audio",
            "volume",
            "output",
            "microphone",
            "mic",
            "mute",
            "speaker",
            "speakers",
            "headphones",
        ],
        Some(Mixer) => &["mixer", "app volume"],
        Some(Display) => &[
            "monitor",
            "monitors",
            "screen",
            "screens",
            "brightness",
            "projection",
            "project",
            "display",
        ],
        Some(Power) => &["battery", "power"],
        Some(Phone) => &[
            "phone",
            "phone transfer",
            "iphone",
            "android",
            "send files",
            "receive files",
            "file transfer",
            "transfer",
            "qr code",
            "share files",
        ],
        Some(Main) => &["controls", "control center", "quick settings"],
        None if route == "glint:widgets" => &["widget", "widgets", "desktop widgets"],
        _ => &[],
    };
    if terms.contains(&q) {
        Some(0)
    } else if q.chars().count() >= 3 && terms.iter().any(|s| s.starts_with(q)) {
        Some(2)
    } else {
        None
    }
}
#[cfg(test)]
pub fn alias(route: &str, q: &str) -> bool {
    alias_score(route, q).is_some()
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BluetoothPhase {
    Off,
    Searching,
    Connected,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Page(Page),
    Transfer(crate::phone::Tap),
    Radio(Kind),
    Refresh,
    Slide(Channel),
    Mute(Channel),
    Move(i32),
    Networks,
    Connect(usize),
    Pin(usize),
    Follow,
}

#[derive(Default)]
pub struct Controls {
    pub page: Page,
    pub phone: crate::phone::Phone,
    pub mixer_from_sound: bool,
    pub index: usize,
    pub wireless: Wireless,
    pub sound: crate::audio::Sound,
    pub light: Option<u8>,
    pub sound_ready: bool,
    pub light_ready: bool,
    pub devices_ready: bool,
    pub bt_devices_ready: bool,
    pub bt_connected_pulse: u64,
    pub last_devices: Option<Instant>,
    pub mixer_ready: bool,
    pub monitors: Vec<Monitor>,
    pub current: usize,
    pub pin: String,
    pub networks: Vec<Network>,
    pub reading: bool,
    pub denied: bool,
    pub changing: Option<Kind>,
    pub joining: Option<(Network, Instant)>,
    pub message: &'static str,
}
impl Controls {
    pub fn new(demo: bool) -> Self {
        if !demo {
            let monitors = screens::discover();
            let pin = shell::load("display.txt")
                .into_iter()
                .next()
                .unwrap_or_default();
            let current = screens::preferred(&monitors, &pin, "");
            return Self {
                monitors,
                pin,
                current,
                ..Default::default()
            };
        }
        let line = |name: &str, level: u8, muted: bool| Line {
            id: name.into(),
            name: name.into(),
            level,
            muted,
        };
        let rect = windows::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: 2880,
            bottom: 1800,
        };
        let second = windows::Win32::Foundation::RECT {
            left: 2880,
            top: 100,
            right: 5440,
            bottom: 1540,
        };
        Self {
            wireless: Wireless {
                wifi: Switch::On,
                bluetooth: Switch::On,
                connected: "Northlake".into(),
                internet: true,
                bars: Some(5),
                devices: Some(vec!["Studio headphones".into(), "Travel mouse".into()]),
            },
            sound: crate::audio::Sound {
                output: Some(line("Studio headphones", 54, false)),
                mic: Some(line("Microphone array", 78, false)),
                apps: vec![
                    line("Browser", 64, false),
                    line("Music", 46, false),
                    line("System sounds", 22, true),
                    line("Video call", 80, false),
                ],
            },
            light: Some(72),
            sound_ready: true,
            light_ready: true,
            devices_ready: true,
            bt_devices_ready: true,
            mixer_ready: true,
            monitors: vec![
                Monitor {
                    id: "a".into(),
                    name: "Laptop".into(),
                    bounds: rect,
                    work: rect,
                    primary: true,
                    dpi: 192,
                    hz: 120,
                },
                Monitor {
                    id: "b".into(),
                    name: "Studio display".into(),
                    bounds: second,
                    work: second,
                    primary: false,
                    dpi: 120,
                    hz: 144,
                },
            ],
            ..Default::default()
        }
    }
    pub fn samples(&mut self) {
        self.networks = vec![
            Network::sample("Northlake", 96, true, false),
            Network::sample("Studio", 87, true, false),
            Network::sample("Maple guest", 72, false, false),
            Network::sample("Library", 51, false, false),
            Network::sample("Courtyard", 46, false, false),
            Network::sample("Green room", 34, false, false),
        ];
        for n in &mut self.networks {
            n.connected = n.name == self.wireless.connected;
        }
    }
    pub fn back(&self) -> Option<Page> {
        if self.page == Mixer && !self.mixer_from_sound {
            Some(Main)
        } else {
            self.page.back()
        }
    }
    pub fn set_page(&mut self, page: Page) {
        self.page = page;
        self.index = 0;
        self.message = "";
        if page != Networks {
            self.networks.clear();
            self.reading = false;
            self.denied = false;
        }
    }
    pub fn pages(&self) -> usize {
        let (n, per) = match self.page {
            Display => (self.monitors.len(), 2),
            Mixer => (self.sound.apps.len(), 4),
            Networks => (self.networks.len(), 5),
            Bluetooth => (self.wireless.devices.as_ref().map_or(0, Vec::len), 4),
            _ => (1, 1),
        };
        n.div_ceil(per).max(1)
    }
    pub fn validate_index(&mut self) {
        self.index = self.index.min(self.pages() - 1);
    }
    pub fn level(&self, c: Channel) -> Option<u8> {
        if c == Channel::Brightness {
            self.light
        } else {
            self.sound.line(c).map(|l| l.level)
        }
    }
    pub fn bluetooth_phase(&self) -> BluetoothPhase {
        if self.changing == Some(Kind::Bluetooth) {
            return if self.wireless.bluetooth == Switch::Off {
                BluetoothPhase::Searching
            } else {
                BluetoothPhase::Off
            };
        }
        if self.wireless.bluetooth != Switch::On {
            return BluetoothPhase::Off;
        }
        if self
            .wireless
            .devices
            .as_ref()
            .is_some_and(|devices| !devices.is_empty())
        {
            BluetoothPhase::Connected
        } else {
            BluetoothPhase::Searching
        }
    }
    pub fn simulate_switch(&mut self, kind: Kind, on: bool) {
        let v = if on { Switch::On } else { Switch::Off };
        match kind {
            Kind::Wifi => {
                self.wireless.wifi = v;
                self.wireless.connected = if on {
                    "Northlake".into()
                } else {
                    String::new()
                };
                self.wireless.internet = on;
            }
            Kind::Bluetooth => {
                let prev = self.wireless.devices.as_ref().map_or(0, Vec::len);
                self.wireless.bluetooth = v;
                self.wireless.devices =
                    on.then(|| vec!["Studio headphones".into(), "Travel mouse".into()]);
                self.bt_devices_ready = on;
                if on && prev == 0 {
                    self.bt_connected_pulse = self.bt_connected_pulse.wrapping_add(1);
                }
            }
        }
    }
    pub fn destination(&self, x: i32, y: i32) -> Option<usize> {
        if !self.pin.is_empty() || self.monitors.len() < 2 {
            return None;
        }
        self.monitors
            .iter()
            .position(|d| d.contains(x, y))
            .filter(|idx| *idx != self.current)
    }
}
pub fn percent(x: f32, start: f32, width: f32) -> u8 {
    ((x - start) / width.max(1.) * 100.).round().clamp(0., 100.) as u8
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search_routes_and_page_stack() {
        assert!(alias("glint:wifi", "wifi"));
        assert!(alias("glint:widgets", "widgets"));
        assert_eq!(
            crate::desktop::Tool::route("glint:widgets"),
            Some(crate::desktop::Tool::Gallery)
        );
        assert!(alias("glint:sound", "microphone"));
        assert!(alias("glint:display", "screen"));
        assert_eq!(Page::route("glint:mixer").unwrap().back(), Some(Sound));
        assert_eq!(Networks.back(), Some(Wifi));
        assert_eq!(Main.back(), None);
    }
    #[test]
    fn sliders_and_paging_clamp() {
        assert_eq!(percent(-400., 10., 50.), 0);
        assert_eq!(percent(35., 10., 50.), 50);
        assert_eq!(percent(60., 10., 50.), 100);
        assert_eq!(percent(670., 10., 50.), 100);
        let mut q = Controls::new(true);
        q.set_page(Networks);
        q.samples();
        assert_eq!(q.pages(), 2);
        q.index = 1;
        q.networks.clear();
        q.validate_index();
        assert_eq!(q.index, 0);
    }
    #[test]
    fn follow_only_changes_screens_when_unpinned() {
        let mut q = Controls::new(true);
        assert_eq!(q.destination(3300, 800), Some(1));
        assert_eq!(q.destination(3000, 10), None);
        q.pin = "a".into();
        assert_eq!(q.destination(3300, 800), None);
    }
    #[test]
    fn bluetooth_phase_distinguishes_off_searching_and_connected() {
        let mut q = Controls::default();
        assert_eq!(q.bluetooth_phase(), BluetoothPhase::Off);
        q.wireless.bluetooth = Switch::Off;
        q.changing = Some(Kind::Bluetooth);
        assert_eq!(q.bluetooth_phase(), BluetoothPhase::Searching);
        q.changing = None;
        q.wireless.bluetooth = Switch::On;
        assert_eq!(q.bluetooth_phase(), BluetoothPhase::Searching);
        q.wireless.devices = Some(vec![]);
        assert_eq!(q.bluetooth_phase(), BluetoothPhase::Searching);
        q.wireless.devices = Some(vec!["AirPods".into()]);
        assert_eq!(q.bluetooth_phase(), BluetoothPhase::Connected);
        q.changing = Some(Kind::Bluetooth);
        assert_eq!(q.bluetooth_phase(), BluetoothPhase::Off);
    }
}
