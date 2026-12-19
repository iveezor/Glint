//! Passive status never starts a Wi-Fi scan or Bluetooth discovery. Only an
//! explicit click on Networks reads the Windows network list. Pairing and
//! credential entry are left to the system.
use std::{
    ptr::{addr_of, null_mut},
    slice,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use windows::{
    core::*,
    Devices::{
        Bluetooth::*,
        Enumeration::{DeviceInformation, DeviceWatcher, DeviceWatcherStatus},
        Radios::*,
    },
    Foundation::TypedEventHandler,
    Networking::Connectivity::{NetworkConnectivityLevel, NetworkInformation},
    Win32::{
        Foundation::{ERROR_ACCESS_DENIED, HANDLE, WIN32_ERROR},
        NetworkManagement::WiFi::*,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Wifi,
    Bluetooth,
}
impl Kind {
    fn native(self) -> RadioKind {
        match self {
            Self::Wifi => RadioKind::WiFi,
            Self::Bluetooth => RadioKind::Bluetooth,
        }
    }
}
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Switch {
    On,
    Off,
    Locked,
    Missing,
    #[default]
    Loading,
}
impl Switch {
    pub fn text(self) -> &'static str {
        match self {
            Self::On => "On",
            Self::Off => "Off",
            Self::Locked => "Disabled",
            Self::Missing => "Unavailable",
            Self::Loading => "Checking…",
        }
    }
    pub fn available(self) -> bool {
        matches!(self, Self::On | Self::Off)
    }
}
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct Wireless {
    pub wifi: Switch,
    pub bluetooth: Switch,
    pub connected: String,
    pub internet: bool,
    pub bars: Option<u8>,
    pub devices: Option<Vec<String>>,
}
impl Wireless {
    pub fn state(&self, kind: Kind) -> Switch {
        match kind {
            Kind::Wifi => self.wifi,
            Kind::Bluetooth => self.bluetooth,
        }
    }
}
fn radios() -> Result<Vec<Radio>> {
    let all = Radio::GetRadiosAsync()?.join()?;
    Ok((0..all.Size()?).filter_map(|i| all.GetAt(i).ok()).collect())
}
fn status(list: &[Radio], kind: Kind) -> Switch {
    let mut state = Switch::Missing;
    for r in list.iter().filter(|r| r.Kind().ok() == Some(kind.native())) {
        match r.State() {
            Ok(RadioState::On) => return Switch::On,
            Ok(RadioState::Off) => state = Switch::Off,
            Ok(RadioState::Disabled) if state == Switch::Missing => state = Switch::Locked,
            _ => (),
        }
    }
    state
}
fn read_profiles(out: &mut Wireless) -> Result<()> {
    let profiles = NetworkInformation::GetConnectionProfiles()?;
    for i in 0..profiles.Size()? {
        let Ok(profile) = profiles.GetAt(i) else {
            continue;
        };
        if !profile.IsWlanConnectionProfile().unwrap_or(false) {
            continue;
        }
        let Ok(level) = profile.GetNetworkConnectivityLevel() else {
            continue;
        };
        if level == NetworkConnectivityLevel::None {
            continue;
        }
        out.connected = profile
            .ProfileName()
            .map(|s| s.to_string())
            .unwrap_or_else(|_| "Connected".into());
        out.bars = profile
            .GetSignalBars()
            .and_then(|r| r.Value())
            .ok()
            .map(|n| n.min(5));
        out.internet = level == NetworkConnectivityLevel::InternetAccess;
        if out.internet {
            break;
        }
    }
    Ok(())
}
fn bluetooth_connected_filters() -> [Result<HSTRING>; 2] {
    [
        BluetoothDevice::GetDeviceSelectorFromConnectionStatus(
            BluetoothConnectionStatus::Connected,
        ),
        BluetoothLEDevice::GetDeviceSelectorFromConnectionStatus(
            BluetoothConnectionStatus::Connected,
        ),
    ]
}
pub(crate) fn connected_devices() -> Option<Vec<String>> {
    let mut names = vec![];
    let mut success = false;
    for query in bluetooth_connected_filters().into_iter().flatten() {
        let Ok(items) = DeviceInformation::FindAllAsyncAqsFilter(&query).and_then(|op| op.join())
        else {
            continue;
        };
        success = true;
        for i in 0..items.Size().unwrap_or(0) {
            if let Ok(name) = items.GetAt(i).and_then(|d| d.Name()) {
                let label = name.to_string();
                if !label.trim().is_empty() {
                    names.push(label);
                }
            }
        }
    }
    names.sort();
    names.dedup();
    success.then_some(names)
}
struct DeviceWatch {
    watcher: DeviceWatcher,
    added: Option<i64>,
    removed: Option<i64>,
    completed: Option<i64>,
}
impl Drop for DeviceWatch {
    fn drop(&mut self) {
        if let Some(tok) = self.added.take() {
            let _ = self.watcher.RemoveAdded(tok);
        }
        if let Some(tok) = self.removed.take() {
            let _ = self.watcher.RemoveRemoved(tok);
        }
        if let Some(tok) = self.completed.take() {
            let _ = self.watcher.RemoveEnumerationCompleted(tok);
        }
        if matches!(
            self.watcher.Status(),
            Ok(DeviceWatcherStatus::Started | DeviceWatcherStatus::EnumerationCompleted)
        ) {
            let _ = self.watcher.Stop();
        }
    }
}
/// Passive PnP watchers for connected Classic and BLE Bluetooth devices.
/// Fires only on real connect/disconnect transitions without RF discovery.
pub struct BluetoothWatch {
    _watches: Vec<DeviceWatch>,
}
impl BluetoothWatch {
    pub fn start(on_change: impl Fn() + Send + Sync + 'static) -> Option<Self> {
        let notify = Arc::new(on_change);
        let mut watches = Vec::with_capacity(2);
        for query in bluetooth_connected_filters().into_iter().flatten() {
            let Ok(watcher) = DeviceInformation::CreateWatcherAqsFilter(&query) else {
                continue;
            };
            let ready = Arc::new(AtomicBool::new(false));
            let added = {
                let notify = Arc::clone(&notify);
                let ready = Arc::clone(&ready);
                watcher
                    .Added(&TypedEventHandler::new(move |_, _| {
                        if ready.load(Ordering::Acquire) {
                            notify();
                        }
                        Ok(())
                    }))
                    .ok()
            };
            let removed = {
                let notify = Arc::clone(&notify);
                let ready = Arc::clone(&ready);
                watcher
                    .Removed(&TypedEventHandler::new(move |_, _| {
                        if ready.load(Ordering::Acquire) {
                            notify();
                        }
                        Ok(())
                    }))
                    .ok()
            };
            let completed = {
                let notify = Arc::clone(&notify);
                let ready = Arc::clone(&ready);
                watcher
                    .EnumerationCompleted(&TypedEventHandler::new(move |_, _| {
                        ready.store(true, Ordering::Release);
                        notify();
                        Ok(())
                    }))
                    .ok()
            };
            let handle = DeviceWatch {
                watcher,
                added,
                removed,
                completed,
            };
            if handle.added.is_some()
                && handle.removed.is_some()
                && handle.completed.is_some()
                && handle.watcher.Start().is_ok()
            {
                watches.push(handle);
            }
        }
        (!watches.is_empty()).then_some(Self { _watches: watches })
    }
}
pub fn read(detail: bool) -> Wireless {
    let list = radios().unwrap_or_default();
    let mut out = Wireless {
        wifi: status(&list, Kind::Wifi),
        bluetooth: status(&list, Kind::Bluetooth),
        ..Default::default()
    };
    if out.wifi == Switch::On {
        let _ = read_profiles(&mut out);
    }
    if detail && out.bluetooth == Switch::On {
        out.devices = connected_devices();
    }
    out
}
pub type Permission = Box<dyn FnOnce() -> bool + Send>;
// Called on the foreground UI thread in response to a user's click. Only
// the worker waits on the Windows permission dialog.
pub fn request() -> Permission {
    let pending = Radio::RequestAccessAsync().and_then(|op| AgileReference::new(&op));
    Box::new(move || {
        pending
            .and_then(|agile| agile.resolve())
            .and_then(|op| op.join())
            .ok()
            == Some(RadioAccessStatus::Allowed)
    })
}
pub fn toggle(kind: Kind, on: bool, permission: Permission) -> Option<&'static str> {
    if !permission() {
        return Some("Radio access denied. Use Windows settings.");
    }
    let wanted = if on { RadioState::On } else { RadioState::Off };
    let mut found = false;
    for r in radios().unwrap_or_default() {
        if r.Kind().ok() != Some(kind.native()) {
            continue;
        }
        let Ok(current) = r.State() else { continue };
        if !matches!(current, RadioState::On | RadioState::Off) {
            continue;
        }
        found = true;
        if current != wanted
            && r.SetStateAsync(wanted).and_then(|op| op.join()).ok()
                != Some(RadioAccessStatus::Allowed)
        {
            return Some("Windows couldn’t change this radio.");
        }
    }
    (!found).then_some("This radio is unavailable.")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Network {
    pub name: String,
    pub quality: u32,
    pub secure: bool,
    pub connected: bool,
    adapter: GUID,
    profile: Vec<u16>,
}
impl Network {
    // Windows can name a saved profile differently from its broadcast SSID.
    pub fn matches_profile(&self, name: &str) -> bool {
        self.name == name
            || (self.saved()
                && self.profile[..self.profile.len() - 1]
                    .iter()
                    .copied()
                    .eq(name.encode_utf16()))
    }
    pub fn saved(&self) -> bool {
        self.profile.len() > 1
    }
    pub fn sample(name: &str, quality: u32, saved: bool, connected: bool) -> Self {
        Self {
            name: name.into(),
            quality,
            secure: true,
            connected,
            adapter: GUID::zeroed(),
            profile: if saved { vec![1, 0] } else { vec![] },
        }
    }
}
struct Client(HANDLE);
impl Drop for Client {
    fn drop(&mut self) {
        unsafe {
            WlanCloseHandle(self.0, None);
        }
    }
}
struct Memory<T>(*mut T);
impl<T> Drop for Memory<T> {
    fn drop(&mut self) {
        unsafe {
            if !self.0.is_null() {
                WlanFreeMemory(self.0.cast());
            }
        }
    }
}
fn open() -> Result<Client> {
    unsafe {
        let mut client = HANDLE::default();
        let mut version = 0;
        WIN32_ERROR(WlanOpenHandle(2, None, &mut version, &mut client)).ok()?;
        Ok(Client(client))
    }
}
// Windows returns variable-length buffers whose last field is an inline array.
pub fn nearby() -> Result<Vec<Network>> {
    let client = open()?;
    unsafe {
        let mut list = Memory(null_mut());
        WIN32_ERROR(WlanEnumInterfaces(client.0, None, &mut list.0)).ok()?;
        if list.0.is_null() {
            return Ok(vec![]);
        }
        let ids = slice::from_raw_parts(
            addr_of!((*list.0).InterfaceInfo).cast::<WLAN_INTERFACE_INFO>(),
            (*list.0).dwNumberOfItems as usize,
        );
        let mut results = vec![];
        let mut failure = None;
        for interface in ids {
            let mut nets = Memory(null_mut());
            let code = WIN32_ERROR(WlanGetAvailableNetworkList(
                client.0,
                &interface.InterfaceGuid,
                0,
                None,
                &mut nets.0,
            ));
            if let Err(e) = code.ok() {
                if code == ERROR_ACCESS_DENIED {
                    return Err(e);
                }
                failure = Some(e);
                continue;
            }
            if nets.0.is_null() {
                continue;
            }
            let items = slice::from_raw_parts(
                addr_of!((*nets.0).Network).cast::<WLAN_AVAILABLE_NETWORK>(),
                (*nets.0).dwNumberOfItems as usize,
            );
            for n in items {
                let ssid = &n.dot11Ssid;
                let bytes = &ssid.ucSSID[..(ssid.uSSIDLength as usize).min(ssid.ucSSID.len())];
                if bytes.is_empty() {
                    continue;
                }
                let name = String::from_utf8_lossy(bytes).replace(char::is_control, "�");
                let mut profile = vec![];
                if n.dwFlags & WLAN_AVAILABLE_NETWORK_HAS_PROFILE != 0
                    && n.bNetworkConnectable.as_bool()
                {
                    profile.extend(n.strProfileName.into_iter().take_while(|c| *c != 0));
                    profile.push(0);
                }
                results.push(Network {
                    name,
                    profile,
                    quality: n.wlanSignalQuality.min(100),
                    secure: n.bSecurityEnabled.as_bool(),
                    connected: n.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0,
                    adapter: interface.InterfaceGuid,
                });
            }
        }
        if let Some(e) = failure.filter(|_| results.is_empty()) {
            return Err(e);
        }
        results.sort_by_key(|n| (!n.connected, !n.saved(), 100 - n.quality, n.name.clone()));
        let mut seen = std::collections::HashSet::new();
        results.retain(|n| seen.insert((n.name.clone(), n.secure)));
        Ok(results)
    }
}
pub fn connect(network: &Network) -> Result<()> {
    if !network.saved() || network.connected {
        return Err(windows::Win32::Foundation::E_INVALIDARG.into());
    }
    let client = open()?;
    let params = WLAN_CONNECTION_PARAMETERS {
        wlanConnectionMode: wlan_connection_mode_profile,
        strProfile: PCWSTR(network.profile.as_ptr()),
        dot11BssType: dot11_BSS_type_any,
        ..Default::default()
    };
    unsafe { WIN32_ERROR(WlanConnect(client.0, &network.adapter, &params, None)).ok() }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_renamed_profile_is_still_identified() {
        let mut n = Network::sample("Studio", 81, true, false);
        n.profile = "Studio 2".encode_utf16().chain([0]).collect();
        assert!(n.matches_profile("Studio"));
        assert!(n.matches_profile("Studio 2"));
        assert!(!n.matches_profile("Studio 3"));
        let other = Network::sample("Guest", 45, false, false);
        assert!(!other.saved() && !other.matches_profile(""));
    }
}
