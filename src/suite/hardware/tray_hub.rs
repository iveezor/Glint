//! Feature #13: Native System Tray Overflow & Peripheral Battery Health Hub.
//!
//! Pure native Rust + Win32/WinRT implementation:
//! - **Native UI Automation (`IUIAutomation`) Tray Icon Enumerator**: reads `Shell_TrayWnd` and
//!   `NotifyIconOverflowWindow` cleanly without DLL injection into `explorer.exe`, supporting
//!   left-click (`IUIAutomationInvokePattern` / coordinate proxy) and right-click context menu
//!   dispatch.
//! - **Persistent Pin / Overflow / Hide Rules**: atomic JSON persistence under
//!   `%LOCALAPPDATA%\Glint\tray-rules.json`.
//! - **Multi-Source Peripheral Battery Health Hub**:
//!   1. PnP Bluetooth Battery Property (`DEVPKEY_Bluetooth_DeviceBatteryLevel` via
//!      `SetupDiGetClassDevsW` + `SetupDiGetDevicePropertyW`).
//!   2. XInput Wireless Gamepads (`XInputGetBatteryInformation`).
//!   3. WinRT BLE GATT Battery Service (`0x180F` / `0x2A19`).
//! - **Low-Battery (<15%) Alert Engine** with 25% charge hysteresis emitting Center-Pill
//!   `LiveActivityFrame` alerts.

use crate::{
    paint::{b, Box2},
    shell,
    suite::{bus::LiveActivityFrame, hardware::audio_studio::ComGuard},
    theme_studio::ResponsiveMetrics,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs, io,
    mem::size_of,
    path::{Path, PathBuf},
};
use windows::{
    core::{Interface, GUID, HSTRING, PCWSTR},
    Devices::{
        Bluetooth::{
            BluetoothConnectionStatus, BluetoothLEDevice,
            GenericAttributeProfile::{
                GattCharacteristicUuids, GattCommunicationStatus, GattServiceUuids,
            },
        },
        Enumeration::DeviceInformation,
    },
    Storage::Streams::DataReader,
    Win32::{
        Devices::{
            DeviceAndDriverInstallation::{
                SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
                SetupDiGetDevicePropertyW, DIGCF_ALLCLASSES, DIGCF_PRESENT, HDEVINFO,
                SP_DEVINFO_DATA,
            },
            Properties::DEVPROPTYPE,
        },
        Foundation::{DEVPROPKEY, HWND},
        System::{
            Com::{CoCreateInstance, CLSCTX_ALL},
            Variant::VARIANT,
        },
        UI::{
            Accessibility::{
                CUIAutomation, IUIAutomation, IUIAutomationElement3, IUIAutomationInvokePattern,
                TreeScope_Subtree, UIA_ButtonControlTypeId, UIA_ControlTypePropertyId,
                UIA_InvokePatternId,
            },
            Input::XboxController::{
                XInputGetBatteryInformation, BATTERY_DEVTYPE_GAMEPAD, BATTERY_LEVEL_EMPTY,
                BATTERY_LEVEL_FULL, BATTERY_LEVEL_LOW, BATTERY_LEVEL_MEDIUM, BATTERY_TYPE_ALKALINE,
                BATTERY_TYPE_DISCONNECTED, BATTERY_TYPE_NIMH, BATTERY_TYPE_WIRED,
                XINPUT_BATTERY_INFORMATION,
            },
            WindowsAndMessaging::{FindWindowExW, FindWindowW},
        },
    },
};

const TRAY_RULES_FILENAME: &str = "tray-rules.json";
pub const LOW_BATTERY_THRESHOLD_PCT: u8 = 15;
pub const LOW_BATTERY_REARM_PCT: u8 = 25;

// `DEVPKEY_Bluetooth_DeviceBatteryLevel`: {104EA319-6EE2-4701-BD47-8DDBF425BBE5}, pid 2
const DEVPKEY_BLUETOOTH_BATTERY_LEVEL: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5),
    pid: 2,
};
// `DEVPKEY_Device_FriendlyName`: {A45C254E-DF1C-4EFD-8020-67D146A850E0}, pid 14
const DEVPKEY_DEVICE_FRIENDLY_NAME: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 14,
};
// `DEVPKEY_NAME`: {B725F130-47EF-101A-A5F1-02608C9EEBAC}, pid 10
const DEVPKEY_NAME: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0xb725f130_47ef_101a_a5f1_02608c9eebac),
    pid: 10,
};
// `DEVPKEY_Device_InstanceId`: {78C34FC8-104A-4ACA-9EA4-524D52996E57}, pid 256
const DEVPKEY_DEVICE_INSTANCE_ID: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x78c34fc8_104a_4aca_9ea4_524d52996e57),
    pid: 256,
};

/// Native shell container where a tray button was discovered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayContainer {
    Taskbar,
    Overflow,
}

/// Discovered Windows notification-area tray icon entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrayIconEntry {
    pub key: String,
    pub name: String,
    pub automation_id: String,
    pub container: TrayContainer,
    pub bounds: (i32, i32, i32, i32),
    pub source_hwnd: isize,
}

/// User visibility rule for a tray icon.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayVisibility {
    Pinned,
    #[default]
    Overflow,
    Hidden,
}

/// Click action dispatched onto a native tray icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayClickKind {
    Left,
    Right,
}

/// Partitioned tray icons ready for Nightfall Tray Hub rendering.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PartitionedTrayIcons {
    pub pinned: Vec<TrayIconEntry>,
    pub overflow: Vec<TrayIconEntry>,
    pub hidden: Vec<TrayIconEntry>,
}

/// Persistent JSON pin/overflow/hide rules under `%LOCALAPPDATA%\Glint\tray-rules.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrayRuleStore {
    #[serde(default)]
    pub rules: BTreeMap<String, TrayVisibility>,
}

impl TrayRuleStore {
    pub fn storage_path() -> PathBuf {
        shell::data_file(TRAY_RULES_FILENAME)
    }

    pub fn load_from(path: &Path) -> io::Result<Self> {
        let raw = fs::read_to_string(path)?;
        serde_json::from_str(&raw).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let Some(parent) = path.parent() else {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid path"));
        };
        fs::create_dir_all(parent)?;
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).map_err(|_| io::Error::other("randomness unavailable"))?;
        let tmp = parent.join(format!(
            "{TRAY_RULES_FILENAME}.{}.{:016x}.tmp",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));
        fs::write(&tmp, json.as_bytes())?;
        if fs::rename(&tmp, path).is_ok() {
            return Ok(());
        }
        let res = fs::write(path, json.as_bytes());
        let _ = fs::remove_file(&tmp);
        res
    }

    pub fn set_rule(&mut self, key: &str, visibility: TrayVisibility) {
        let norm = normalize_tray_key(key);
        if norm.is_empty() {
            return;
        }
        if visibility == TrayVisibility::Overflow {
            self.rules.remove(&norm);
        } else {
            self.rules.insert(norm, visibility);
        }
    }

    pub fn visibility_for(&self, icon: &TrayIconEntry) -> TrayVisibility {
        let k = normalize_tray_key(&icon.key);
        if let Some(&v) = self.rules.get(&k) {
            return v;
        }
        let n = normalize_tray_key(&icon.name);
        if let Some(&v) = self.rules.get(&n) {
            return v;
        }
        match icon.container {
            TrayContainer::Taskbar => TrayVisibility::Pinned,
            TrayContainer::Overflow => TrayVisibility::Overflow,
        }
    }

    pub fn partition(&self, icons: &[TrayIconEntry]) -> PartitionedTrayIcons {
        let mut out = PartitionedTrayIcons::default();
        for icon in icons {
            match self.visibility_for(icon) {
                TrayVisibility::Pinned => out.pinned.push(icon.clone()),
                TrayVisibility::Overflow => out.overflow.push(icon.clone()),
                TrayVisibility::Hidden => out.hidden.push(icon.clone()),
            }
        }
        out
    }
}

fn normalize_tray_key(raw: &str) -> String {
    raw.trim()
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

fn is_shell_chrome_button(name: &str, automation_id: &str) -> bool {
    let n = name.trim().to_ascii_lowercase();
    let a = automation_id.trim().to_ascii_lowercase();
    if n.is_empty() {
        return true;
    }
    matches!(
        n.as_str(),
        "start"
            | "search"
            | "task view"
            | "widgets"
            | "show desktop"
            | "show hidden icons"
            | "system tray chevron"
            | "notification chevron"
    ) || a.starts_with("appid:")
        || a.contains("chevron")
        || a == "startbutton"
        || a == "searchbutton"
        || a == "taskviewbutton"
}

// ============================================================================
// UI Automation System Tray Enumeration & Click Dispatch
// ============================================================================

/// Enumerates live Windows notification-area tray icons via `IUIAutomation` across
/// `Shell_TrayWnd` (`TrayNotifyWnd`) and `NotifyIconOverflowWindow`.
pub fn enumerate_system_tray_icons() -> Vec<TrayIconEntry> {
    let _com = ComGuard::enter();
    let Ok(uia) =
        (unsafe { CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_ALL) })
    else {
        return Vec::new();
    };

    let mut targets: Vec<(HWND, TrayContainer)> = Vec::new();
    unsafe {
        let tray_class = HSTRING::from("Shell_TrayWnd");
        if let Ok(tray_hwnd) = FindWindowW(PCWSTR(tray_class.as_ptr()), PCWSTR::null()) {
            if !tray_hwnd.0.is_null() {
                let notify_class = HSTRING::from("TrayNotifyWnd");
                let notify_hwnd = FindWindowExW(
                    Some(tray_hwnd),
                    None,
                    PCWSTR(notify_class.as_ptr()),
                    PCWSTR::null(),
                )
                .ok()
                .filter(|h| !h.0.is_null())
                .unwrap_or(tray_hwnd);
                targets.push((notify_hwnd, TrayContainer::Taskbar));
            }
        }
        for overflow_cls in [
            "NotifyIconOverflowWindow",
            "TopLevelWindowForOverflowXamlIsland",
        ] {
            let cls_w = HSTRING::from(overflow_cls);
            if let Ok(hwnd) = FindWindowW(PCWSTR(cls_w.as_ptr()), PCWSTR::null()) {
                if !hwnd.0.is_null() {
                    targets.push((hwnd, TrayContainer::Overflow));
                }
            }
        }
    }

    let Ok(button_cond) = (unsafe {
        uia.CreatePropertyCondition(
            UIA_ControlTypePropertyId,
            &VARIANT::from(UIA_ButtonControlTypeId.0),
        )
    }) else {
        return Vec::new();
    };

    let mut seen = HashSet::new();
    let mut results = Vec::new();

    for (hwnd, container) in targets {
        unsafe {
            let Ok(root) = uia.ElementFromHandle(hwnd) else {
                continue;
            };
            let Ok(found) = root.FindAll(TreeScope_Subtree, &button_cond) else {
                continue;
            };
            let len = found.Length().unwrap_or(0);
            for i in 0..len {
                let Ok(elem) = found.GetElement(i) else {
                    continue;
                };
                let name = elem
                    .CurrentName()
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                let automation_id = elem
                    .CurrentAutomationId()
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                let class = elem
                    .CurrentClassName()
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                // On Windows 11 the entire taskbar may be the UIA root.
                // Never treat ordinary pinned task buttons as notification icons.
                if container == TrayContainer::Taskbar
                    && !class.contains("NotifyIcon")
                    && !class.contains("TrayIcon")
                    && !automation_id.to_ascii_lowercase().contains("trayicon")
                    && !automation_id.to_ascii_lowercase().contains("notifyicon")
                    && !matches!(class.as_str(), "ToolbarWindow32" | "Button")
                {
                    continue;
                }
                if is_shell_chrome_button(&name, &automation_id) {
                    continue;
                }
                let rect = elem.CurrentBoundingRectangle().unwrap_or_default();
                let key = if !automation_id.trim().is_empty()
                    && !automation_id.eq_ignore_ascii_case("SystemTrayIcon")
                {
                    normalize_tray_key(&automation_id)
                } else {
                    normalize_tray_key(&name)
                };
                if key.is_empty() || !seen.insert((key.clone(), container)) {
                    continue;
                }
                results.push(TrayIconEntry {
                    key,
                    name: name.trim().to_owned(),
                    automation_id,
                    container,
                    bounds: (rect.left, rect.top, rect.right, rect.bottom),
                    source_hwnd: hwnd.0 as isize,
                });
            }
        }
    }

    results.sort_by_key(|a| a.name.to_lowercase());
    results
}

/// Resolve the live UIA element again instead of sending clicks to coordinates
/// which could now belong to another application after an Explorer refresh.
pub fn dispatch_tray_click(icon: &TrayIconEntry, click: TrayClickKind) -> Result<(), String> {
    let current = enumerate_system_tray_icons()
        .into_iter()
        .find(|i| {
            i.key == icon.key
                && i.name == icon.name
                && i.automation_id == icon.automation_id
                && i.container == icon.container
                && i.source_hwnd == icon.source_hwnd
        })
        .ok_or("Tray changed. Refresh and select the icon again.")?;
    dispatch_button(Some(&current), click)
}

pub(crate) fn toggle_overflow() -> Result<(), String> {
    dispatch_button(None, TrayClickKind::Left)
}

fn matches_button(icon: Option<&TrayIconEntry>, name: &str, id: &str) -> bool {
    if let Some(icon) = icon {
        return name.trim() == icon.name && id == icon.automation_id;
    }
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "show hidden icons" | "system tray chevron" | "notification chevron"
    ) || matches!(
        id.to_ascii_lowercase().as_str(),
        "systemtrayiconchevron"
            | "systemtray.chevronbutton"
            | "systemtraychevron"
            | "chevronbutton"
    )
}

fn dispatch_button(icon: Option<&TrayIconEntry>, click: TrayClickKind) -> Result<(), String> {
    let _com = ComGuard::enter();
    unsafe {
        let hwnd = if let Some(icon) = icon {
            HWND(icon.source_hwnd as *mut _)
        } else {
            FindWindowW(windows::core::w!("Shell_TrayWnd"), PCWSTR::null())
                .map_err(|_| "Windows tray unavailable")?
        };
        let uia: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_ALL).map_err(|e| e.to_string())?;
        let root = uia.ElementFromHandle(hwnd).map_err(|e| e.to_string())?;
        let cond = uia
            .CreatePropertyCondition(
                UIA_ControlTypePropertyId,
                &VARIANT::from(UIA_ButtonControlTypeId.0),
            )
            .map_err(|e| e.to_string())?;
        let buttons = root
            .FindAll(TreeScope_Subtree, &cond)
            .map_err(|e| e.to_string())?;
        let mut target = None;
        for i in 0..buttons.Length().map_err(|e| e.to_string())? {
            let Ok(button) = buttons.GetElement(i) else {
                continue;
            };
            let name = button
                .CurrentName()
                .map(|s| s.to_string())
                .unwrap_or_default();
            let id = button
                .CurrentAutomationId()
                .map(|s| s.to_string())
                .unwrap_or_default();
            if !matches_button(icon, &name, &id) {
                continue;
            }
            if target.is_some() {
                return Err("Ambiguous tray icon. Open it from Windows.".into());
            }
            target = Some(button);
        }
        let target = target.ok_or("Windows did not expose this tray button")?;
        match click {
            TrayClickKind::Left => target
                .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                .and_then(|p| p.Invoke()),
            TrayClickKind::Right => target
                .cast::<IUIAutomationElement3>()
                .and_then(|p| p.ShowContextMenu()),
        }
        .map_err(|e| format!("Explorer rejected this tray action. {e}"))
    }
}

// ============================================================================
// Multi-Source Wireless Peripheral Battery Health Hub
// ============================================================================

/// Hardware source providing a peripheral battery reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatterySource {
    BluetoothPnp,
    XInputGamepad,
    BluetoothGatt,
}

/// Visual icon category for a wireless peripheral.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeripheralKind {
    Mouse,
    Keyboard,
    Headset,
    Gamepad,
    Stylus,
    Other,
}

impl PeripheralKind {
    pub fn infer(name: &str, source: BatterySource) -> Self {
        if source == BatterySource::XInputGamepad {
            return Self::Gamepad;
        }
        let lower = name.to_ascii_lowercase();
        if lower.contains("mouse")
            || lower.contains("mx master")
            || lower.contains("superlight")
            || lower.contains("g pro")
            || lower.contains("viper")
            || lower.contains("deathadder")
        {
            Self::Mouse
        } else if lower.contains("keyboard")
            || lower.contains("keychron")
            || lower.contains("nuphy")
            || lower.contains("hhkb")
            || lower.contains("mx keys")
        {
            Self::Keyboard
        } else if lower.contains("airpods")
            || lower.contains("headphone")
            || lower.contains("headset")
            || lower.contains("buds")
            || lower.contains("wh-1000")
            || lower.contains("wf-1000")
            || lower.contains("bose")
            || lower.contains("beats")
        {
            Self::Headset
        } else if lower.contains("controller")
            || lower.contains("dualsense")
            || lower.contains("dualshock")
            || lower.contains("xbox")
            || lower.contains("gamepad")
            || lower.contains("8bitdo")
        {
            Self::Gamepad
        } else if lower.contains("pen") || lower.contains("stylus") {
            Self::Stylus
        } else {
            Self::Other
        }
    }
}

/// Live wireless peripheral battery entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeripheralBattery {
    pub id: String,
    pub name: String,
    pub percent: u8,
    pub charging: bool,
    pub kind: PeripheralKind,
    pub source: BatterySource,
    pub low_battery: bool,
    pub detail: String,
}

impl PeripheralBattery {
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        percent: u8,
        charging: bool,
        source: BatterySource,
        detail: impl Into<String>,
    ) -> Self {
        let name_str = name.into();
        let pct = percent.min(100);
        let kind = PeripheralKind::infer(&name_str, source);
        Self {
            id: id.into(),
            name: name_str,
            percent: pct,
            charging,
            kind,
            source,
            low_battery: pct < LOW_BATTERY_THRESHOLD_PCT && !charging,
            detail: detail.into(),
        }
    }
}

/// Low-battery (<15%) peripheral alert convertible directly into a Center Pill Live Activity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LowBatteryAlert {
    pub device_id: String,
    pub device_name: String,
    pub percent: u8,
    pub kind: PeripheralKind,
}

impl LowBatteryAlert {
    pub fn to_live_activity(&self) -> LiveActivityFrame {
        LiveActivityFrame {
            id: format!("low-battery:{}", self.device_id),
            title: format!("{} · {}% Battery", self.device_name, self.percent),
            subtitle: Some("Connect charger soon".into()),
            progress: Some(f32::from(self.percent) / 100.0),
            accent_argb: Some(0xffff_6b7a), // Nightfall coral warning
            priority: 85,
            expires_in_secs: Some(20),
        }
    }
}

struct DevInfoGuard(HDEVINFO);

impl Drop for DevInfoGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = SetupDiDestroyDeviceInfoList(self.0);
            }
        }
    }
}

unsafe fn read_devprop_string(
    dev_info: HDEVINFO,
    dev_data: &SP_DEVINFO_DATA,
    key: &DEVPROPKEY,
) -> Option<String> {
    let mut prop_type = DEVPROPTYPE::default();
    let mut needed = 0u32;
    let _ = SetupDiGetDevicePropertyW(
        dev_info,
        dev_data,
        key,
        &mut prop_type,
        None,
        Some(&mut needed),
        0,
    );
    if !(2..=4096).contains(&needed) {
        return None;
    }
    let mut buf = vec![0u8; needed as usize];
    SetupDiGetDevicePropertyW(
        dev_info,
        dev_data,
        key,
        &mut prop_type,
        Some(&mut buf),
        Some(&mut needed),
        0,
    )
    .ok()?;
    let words: Vec<u16> = buf
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .take_while(|&w| w != 0)
        .collect();
    let s = String::from_utf16_lossy(&words).trim().to_owned();
    (!s.is_empty()).then_some(s)
}

/// Source 1: Probes PnP `DEVPKEY_Bluetooth_DeviceBatteryLevel` across all present devices.
pub fn probe_pnp_bluetooth_batteries() -> Vec<PeripheralBattery> {
    let mut out = Vec::new();
    unsafe {
        let Ok(dev_info) =
            SetupDiGetClassDevsW(None, PCWSTR::null(), None, DIGCF_PRESENT | DIGCF_ALLCLASSES)
        else {
            return out;
        };
        let _guard = DevInfoGuard(dev_info);
        let mut index = 0u32;
        loop {
            let mut dev_data = SP_DEVINFO_DATA {
                cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInfo(dev_info, index, &mut dev_data).is_err() {
                break;
            }
            index += 1;

            let mut prop_type = DEVPROPTYPE::default();
            let mut byte_buf = [0u8; 4];
            let mut required = 0u32;
            let res = SetupDiGetDevicePropertyW(
                dev_info,
                &dev_data,
                &DEVPKEY_BLUETOOTH_BATTERY_LEVEL,
                &mut prop_type,
                Some(&mut byte_buf),
                Some(&mut required),
                0,
            );
            if res.is_err() || required == 0 {
                continue;
            }
            let pct = byte_buf[0];
            if pct > 100 {
                continue;
            }
            let name = read_devprop_string(dev_info, &dev_data, &DEVPKEY_DEVICE_FRIENDLY_NAME)
                .or_else(|| read_devprop_string(dev_info, &dev_data, &DEVPKEY_NAME))
                .unwrap_or_else(|| format!("Bluetooth Peripheral #{index}"));
            let id = read_devprop_string(dev_info, &dev_data, &DEVPKEY_DEVICE_INSTANCE_ID)
                .unwrap_or_else(|| format!("bt-pnp:{name}"));
            out.push(PeripheralBattery::new(
                id,
                name,
                pct,
                false,
                BatterySource::BluetoothPnp,
                "Bluetooth PnP",
            ));
        }
    }
    out
}

/// Source 2: Probes XInput wireless/wired controllers (`0..4`) via `XInputGetBatteryInformation`.
pub fn probe_xinput_gamepads() -> Vec<PeripheralBattery> {
    let mut out = Vec::new();
    for slot in 0..4u32 {
        let mut info = XINPUT_BATTERY_INFORMATION::default();
        let code = unsafe { XInputGetBatteryInformation(slot, BATTERY_DEVTYPE_GAMEPAD, &mut info) };
        if code != 0 || info.BatteryType == BATTERY_TYPE_DISCONNECTED {
            continue;
        }
        let (percent, charging, detail) = match info.BatteryType {
            BATTERY_TYPE_WIRED => (100u8, true, "Xbox Controller · Wired"),
            BATTERY_TYPE_ALKALINE | BATTERY_TYPE_NIMH => {
                let pct = match info.BatteryLevel {
                    BATTERY_LEVEL_EMPTY => 5,
                    BATTERY_LEVEL_LOW => 14,
                    BATTERY_LEVEL_MEDIUM => 60,
                    BATTERY_LEVEL_FULL => 100,
                    _ => 50,
                };
                let label = if info.BatteryType == BATTERY_TYPE_NIMH {
                    "Xbox Controller · Rechargeable"
                } else {
                    "Xbox Controller · Alkaline"
                };
                (pct, false, label)
            }
            _ => continue,
        };
        out.push(PeripheralBattery::new(
            format!("xinput-pad-{slot}"),
            format!("Xbox Controller {}", slot + 1),
            percent,
            charging,
            BatterySource::XInputGamepad,
            detail,
        ));
    }
    out
}

/// Source 3: Probes connected BLE devices exposing the GATT Battery Service (`0x180F` / `0x2A19`).
pub fn probe_gatt_batteries() -> Vec<PeripheralBattery> {
    let mut out = Vec::new();
    let Ok(selector) = BluetoothLEDevice::GetDeviceSelectorFromConnectionStatus(
        BluetoothConnectionStatus::Connected,
    ) else {
        return out;
    };
    let Ok(devices) = DeviceInformation::FindAllAsyncAqsFilter(&selector).and_then(|op| op.join())
    else {
        return out;
    };
    let Ok(battery_svc_uuid) = GattServiceUuids::Battery() else {
        return out;
    };
    let Ok(battery_char_uuid) = GattCharacteristicUuids::BatteryLevel() else {
        return out;
    };

    let count = devices.Size().unwrap_or(0);
    for i in 0..count {
        let Ok(dev_info) = devices.GetAt(i) else {
            continue;
        };
        let Ok(dev_id) = dev_info.Id() else { continue };
        let name = dev_info
            .Name()
            .map(|s| s.to_string())
            .unwrap_or_else(|_| format!("BLE Device {}", i + 1));
        let Ok(le_dev) = BluetoothLEDevice::FromIdAsync(&dev_id).and_then(|op| op.join()) else {
            continue;
        };
        let Ok(svc_res) = le_dev
            .GetGattServicesForUuidAsync(battery_svc_uuid)
            .and_then(|op| op.join())
        else {
            continue;
        };
        if svc_res.Status().ok() != Some(GattCommunicationStatus::Success) {
            continue;
        }
        let Ok(services) = svc_res.Services() else {
            continue;
        };
        if services.Size().unwrap_or(0) == 0 {
            continue;
        }
        let Ok(svc) = services.GetAt(0) else { continue };
        let Ok(char_res) = svc
            .GetCharacteristicsForUuidAsync(battery_char_uuid)
            .and_then(|op| op.join())
        else {
            continue;
        };
        if char_res.Status().ok() != Some(GattCommunicationStatus::Success) {
            continue;
        }
        let Ok(chars) = char_res.Characteristics() else {
            continue;
        };
        let Ok(ch) = chars.GetAt(0) else { continue };
        let Ok(read_res) = ch.ReadValueAsync().and_then(|op| op.join()) else {
            continue;
        };
        if read_res.Status().ok() != Some(GattCommunicationStatus::Success) {
            continue;
        }
        let Ok(buf) = read_res.Value() else { continue };
        let Ok(reader) = DataReader::FromBuffer(&buf) else {
            continue;
        };
        if let Ok(pct) = reader.ReadByte() {
            if pct <= 100 {
                out.push(PeripheralBattery::new(
                    dev_id.to_string(),
                    name,
                    pct,
                    false,
                    BatterySource::BluetoothGatt,
                    "Bluetooth LE GATT",
                ));
            }
        }
    }
    out
}

/// Strips redundant Windows Bluetooth audio profile suffixes (e.g. `Hands-Free AG`, `Stereo`)
/// so a dual-profile headset renders once under its clean base name.
pub fn canonical_peripheral_name(name: &str) -> String {
    const SUFFIXES: &[&str] = &[
        " hands-free ag audio",
        " hands-free ag",
        " hands-free audio",
        " hands-free",
        " stereo",
        " avrcp transport",
        " headset",
    ];
    let mut trimmed = name.trim().to_owned();
    loop {
        let lower = trimmed.to_ascii_lowercase();
        let mut stripped = false;
        for suf in SUFFIXES {
            if lower.ends_with(suf) && trimmed.len() > suf.len() {
                trimmed.truncate(trimmed.len() - suf.len());
                trimmed = trimmed.trim_end_matches([' ', '-', '·', ':']).to_owned();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    trimmed
}

/// Merges batteries across PnP, XInput, and GATT, deduplicating matching & Bluetooth suffix names cleanly.
pub fn merge_peripheral_batteries(
    pnp: Vec<PeripheralBattery>,
    xinput: Vec<PeripheralBattery>,
    gatt: Vec<PeripheralBattery>,
) -> Vec<PeripheralBattery> {
    let mut merged: Vec<PeripheralBattery> = Vec::new();
    let mut index_by_canon: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();

    // Prioritize GATT (direct BLE characteristic read) -> PnP -> XInput.
    for mut item in gatt.into_iter().chain(pnp).chain(xinput) {
        let canon = canonical_peripheral_name(&item.name);
        let key = canon.to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        // Normalize display name to the cleanest base device name when a profile suffix was attached.
        if canon.len() < item.name.trim().len() {
            item.name = canon;
        }
        if let Some(&existing_idx) = index_by_canon.get(&key) {
            // Prefer shorter base name if a cleaner entry arrives later.
            if item.name.len() < merged[existing_idx].name.len() {
                merged[existing_idx].name = item.name;
            }
        } else {
            index_by_canon.insert(key, merged.len());
            merged.push(item);
        }
    }
    merged.sort_by(|a, b| {
        b.low_battery
            .cmp(&a.low_battery)
            .then_with(|| a.percent.cmp(&b.percent))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    merged
}

/// Stateful controller for Feature #13 Native System Tray Overflow & Peripheral Battery Hub.
pub struct TrayHubController {
    open: bool,
    rules: TrayRuleStore,
    icons: Vec<TrayIconEntry>,
    batteries: Vec<PeripheralBattery>,
    alerted_low_ids: HashSet<String>,
}

impl Default for TrayHubController {
    fn default() -> Self {
        Self::new()
    }
}

impl TrayHubController {
    pub fn new() -> Self {
        let rules = TrayRuleStore::load_from(&TrayRuleStore::storage_path()).unwrap_or_default();
        Self {
            open: false,
            rules,
            icons: Vec::new(),
            batteries: Vec::new(),
            alerted_low_ids: HashSet::new(),
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn set_open(&mut self, open: bool) {
        self.open = open;
    }

    pub fn rules(&self) -> &TrayRuleStore {
        &self.rules
    }

    pub fn set_icon_rule(&mut self, key: &str, visibility: TrayVisibility) {
        self.rules.set_rule(key, visibility);
        let _ = self.rules.save_to(&TrayRuleStore::storage_path());
    }

    pub fn icons(&self) -> &[TrayIconEntry] {
        &self.icons
    }

    pub fn partitioned_icons(&self) -> PartitionedTrayIcons {
        self.rules.partition(&self.icons)
    }

    pub fn batteries(&self) -> &[PeripheralBattery] {
        &self.batteries
    }

    pub(crate) fn accept_scan(
        &mut self,
        icons: Vec<TrayIconEntry>,
        batteries: Vec<PeripheralBattery>,
    ) -> Vec<LowBatteryAlert> {
        self.icons = icons;
        self.update_batteries(batteries)
    }

    /// Refreshes native UIA tray icons and multi-source peripheral batteries.
    /// Returns any newly triggered low-battery (<15%) alerts!
    pub fn refresh_live(&mut self, include_gatt: bool) -> Vec<LowBatteryAlert> {
        self.icons = enumerate_system_tray_icons();
        let pnp = probe_pnp_bluetooth_batteries();
        let xinput = probe_xinput_gamepads();
        let gatt = if include_gatt {
            probe_gatt_batteries()
        } else {
            Vec::new()
        };
        let merged = merge_peripheral_batteries(pnp, xinput, gatt);
        self.update_batteries(merged)
    }

    /// Pure deterministic battery state + low-battery (<15%) hysteresis alert evaluator.
    pub fn update_batteries(&mut self, next: Vec<PeripheralBattery>) -> Vec<LowBatteryAlert> {
        let mut alerts = Vec::new();
        for dev in &next {
            if dev.percent < LOW_BATTERY_THRESHOLD_PCT && !dev.charging {
                if self.alerted_low_ids.insert(dev.id.clone()) {
                    alerts.push(LowBatteryAlert {
                        device_id: dev.id.clone(),
                        device_name: dev.name.clone(),
                        percent: dev.percent,
                        kind: dev.kind,
                    });
                }
            } else if dev.charging || dev.percent >= LOW_BATTERY_REARM_PCT {
                self.alerted_low_ids.remove(&dev.id);
            }
        }
        self.batteries = next;
        alerts
    }
}

/// Responsive Nightfall System Tray & Peripheral Battery Hub layout (#13).
#[derive(Clone, Debug, PartialEq)]
pub struct TrayHubLayout {
    pub card: Box2,
    pub tray_grid: Box2,
    pub tray_columns: usize,
    pub battery_strip: Box2,
}

impl TrayHubLayout {
    pub fn compute(metrics: &ResponsiveMetrics, anchor_x: f32, battery_count: usize) -> Self {
        let pad = 14.0_f32;
        let batt_row_h = 34.0_f32;
        let ideal_batt_h = if battery_count == 0 {
            42.0
        } else {
            (battery_count.min(4) as f32) * batt_row_h + 16.0
        };
        let ideal_h = (pad * 2.0 + 188.0 + 10.0 + ideal_batt_h).min(metrics.popup_card_max_h);
        let card = metrics.dock_anchored_panel(metrics.popup_card_w, ideal_h, anchor_x);
        let inner_w = (card.w - 2.0 * pad).max(160.0);
        let batt_h = ideal_batt_h.min(card.h * 0.48);
        let battery_strip = b(
            card.x + pad,
            card.y + card.h - pad - batt_h,
            inner_w,
            batt_h,
        );
        let tray_h = (battery_strip.y - (card.y + pad) - 8.0).max(52.0);
        let tray_grid = b(card.x + pad, card.y + pad, inner_w, tray_h);
        let tray_columns = ((inner_w / 52.0).floor() as usize).clamp(4, 7);

        Self {
            card,
            tray_grid,
            tray_columns,
            battery_strip,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_action_never_matches_id_or_name_alone() {
        let icon = TrayIconEntry {
            key: "one".into(),
            automation_id: "SystemTrayIcon".into(),
            name: "One".into(),
            container: TrayContainer::Overflow,
            bounds: (0, 0, 0, 0),
            source_hwnd: 0,
        };
        assert!(matches_button(Some(&icon), "One", "SystemTrayIcon"));
        assert!(!matches_button(Some(&icon), "Two", "SystemTrayIcon"));
        assert!(!matches_button(Some(&icon), "One", "other"));
        assert!(!matches_button(None, "One", "SystemTrayIcon"));
    }

    #[test]
    fn tray_rules_persist_and_partition_pinned_overflow_hidden() {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let path = std::env::temp_dir().join(format!(
            "glint-tray-rules-{}-{:016x}.json",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));

        let mut store = TrayRuleStore::default();
        store.set_rule("discord", TrayVisibility::Pinned);
        store.set_rule("onedrive", TrayVisibility::Hidden);
        store.save_to(&path).unwrap();
        let loaded = TrayRuleStore::load_from(&path).unwrap();
        assert_eq!(loaded, store);
        let _ = fs::remove_file(&path);

        let icons = vec![
            TrayIconEntry {
                key: "discord".into(),
                name: "Discord".into(),
                automation_id: "discord".into(),
                container: TrayContainer::Overflow,
                bounds: (0, 0, 32, 32),
                source_hwnd: 1,
            },
            TrayIconEntry {
                key: "steam".into(),
                name: "Steam".into(),
                automation_id: "steam".into(),
                container: TrayContainer::Overflow,
                bounds: (32, 0, 64, 32),
                source_hwnd: 1,
            },
            TrayIconEntry {
                key: "onedrive".into(),
                name: "OneDrive".into(),
                automation_id: "onedrive".into(),
                container: TrayContainer::Taskbar,
                bounds: (64, 0, 96, 32),
                source_hwnd: 1,
            },
        ];
        let part = loaded.partition(&icons);
        assert_eq!(part.pinned.len(), 1);
        assert_eq!(part.pinned[0].name, "Discord");
        assert_eq!(part.overflow.len(), 1);
        assert_eq!(part.overflow[0].name, "Steam");
        assert_eq!(part.hidden.len(), 1);
        assert_eq!(part.hidden[0].name, "OneDrive");
    }

    #[test]
    fn low_battery_alerts_fire_below_15_percent_with_hysteresis() {
        let mut hub = TrayHubController::new();
        let mouse_low = PeripheralBattery::new(
            "m1",
            "Logitech G Pro X Superlight",
            12,
            false,
            BatterySource::BluetoothPnp,
            "BT",
        );
        let pods_ok = PeripheralBattery::new(
            "a1",
            "AirPods Pro",
            92,
            false,
            BatterySource::BluetoothGatt,
            "GATT",
        );
        assert_eq!(mouse_low.kind, PeripheralKind::Mouse);
        assert_eq!(pods_ok.kind, PeripheralKind::Headset);
        assert!(mouse_low.low_battery);
        assert!(!pods_ok.low_battery);

        let alerts1 = hub.update_batteries(vec![mouse_low.clone(), pods_ok.clone()]);
        assert_eq!(alerts1.len(), 1);
        let frame = alerts1[0].to_live_activity();
        assert!(frame.title.contains("12%"));

        // Polling again at 11% does NOT spam a duplicate alert.
        let mut mouse_11 = mouse_low.clone();
        mouse_11.percent = 11;
        assert!(hub.update_batteries(vec![mouse_11]).is_empty());

        // Charging re-arms the alert threshold cleanly.
        let mouse_charging = PeripheralBattery::new(
            "m1",
            "Logitech G Pro X Superlight",
            30,
            true,
            BatterySource::BluetoothPnp,
            "Charging",
        );
        assert!(hub.update_batteries(vec![mouse_charging]).is_empty());
        assert_eq!(hub.update_batteries(vec![mouse_low]).len(), 1);
    }

    #[test]
    fn live_pnp_xinput_and_uia_tray_safe_probes() {
        let pnp = probe_pnp_bluetooth_batteries();
        for b in &pnp {
            assert!(b.percent <= 100);
            assert!(!b.name.is_empty());
        }
        let pads = probe_xinput_gamepads();
        for p in &pads {
            assert!(p.percent <= 100);
            assert_eq!(p.kind, PeripheralKind::Gamepad);
        }
        let tray = enumerate_system_tray_icons();
        for item in &tray {
            assert!(!item.name.is_empty());
        }
    }

    #[test]
    fn tray_hub_layout_fits_all_9_viewports() {
        let profiles = [
            (1280u32, 720u32, 96u32),
            (1366, 768, 96),
            (1920, 1080, 96),
            (1920, 1080, 120),
            (2560, 1440, 144),
            (3440, 1440, 96),
            (3840, 2160, 192),
            (1080, 1920, 96),
            (1080, 1920, 144),
        ];
        for (w, h, dpi) in profiles {
            let m = ResponsiveMetrics::for_viewport(w, h, dpi);
            let layout = TrayHubLayout::compute(&m, m.viewport_w * 0.85, 4);
            assert!(m.is_non_overlapping(layout.card), "{w}x{h}@{dpi}");
            assert!(layout.tray_grid.y + layout.tray_grid.h <= layout.battery_strip.y + 0.01);
            assert!(layout.tray_columns >= 4);
        }
    }

    #[test]
    fn peripheral_battery_merge_deduplicates_bluetooth_hands_free_and_stereo_suffixes() {
        assert_eq!(
            canonical_peripheral_name("Mojo Waves Hands-Free AG"),
            "Mojo Waves"
        );
        assert_eq!(canonical_peripheral_name("Mojo Waves Stereo"), "Mojo Waves");
        assert_eq!(
            canonical_peripheral_name("WH-1000XM5 Hands-Free AG Audio"),
            "WH-1000XM5"
        );

        let pnp = vec![
            PeripheralBattery::new(
                "bt-hfp",
                "Mojo Waves Hands-Free AG",
                100,
                false,
                BatterySource::BluetoothPnp,
                "Bluetooth HFP",
            ),
            PeripheralBattery::new(
                "bt-base",
                "Mojo Waves",
                100,
                false,
                BatterySource::BluetoothPnp,
                "Bluetooth",
            ),
            PeripheralBattery::new(
                "bt-stereo",
                "Mojo Waves Stereo",
                100,
                false,
                BatterySource::BluetoothPnp,
                "Bluetooth A2DP",
            ),
        ];
        let merged = merge_peripheral_batteries(pnp, Vec::new(), Vec::new());
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].name, "Mojo Waves");
        assert_eq!(merged[0].percent, 100);
    }
}
