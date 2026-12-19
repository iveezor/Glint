//! Feature #9: External Monitor DDC/CI Studio & Native Circadian Night Shift.
//!
//! Pure native Rust + Win32 implementation:
//! - Real Win32 `Dxva2` (`GetNumberOfPhysicalMonitorsFromHMONITOR`,
//!   `GetPhysicalMonitorsFromHMONITOR`, `GetMonitorBrightness`, `SetMonitorBrightness`,
//!   `GetVCPFeatureAndVCPFeatureReply`, `SetVCPFeature`, `DestroyPhysicalMonitors`).
//! - VCP `0x10` Luminance, `0x12` Contrast, `0x60` Input Source (`DP 1`, `DP 2`, `HDMI 1`,
//!   `HDMI 2`, `USB-C`).
//! - `Link All` proportional multi-monitor brightness sync.
//! - Debounced async I²C writer thread (`~40ms` coalescing per `(monitor_id, vcp_code)`) for
//!   buttery 60fps UI sliders without saturating slow monitor DDC/CI buses.
//! - Native Circadian Night Shift (`6500K <-> 2700K`) Kelvin-to-RGB ramp applied cleanly via
//!   GDI `GetDeviceGammaRamp` / `SetDeviceGammaRamp` with sunrise/sunset smoothstep curve and
//!   instant original-ramp restoration.

use crate::{
    paint::{b, Box2},
    theme_studio::ResponsiveMetrics,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    mem::size_of,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc, Mutex, Weak,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows::{
    core::{BOOL, HSTRING, PCWSTR},
    Win32::{
        Devices::Display::{
            DestroyPhysicalMonitors, GetMonitorBrightness, GetNumberOfPhysicalMonitorsFromHMONITOR,
            GetPhysicalMonitorsFromHMONITOR, GetVCPFeatureAndVCPFeatureReply, SetMonitorBrightness,
            SetVCPFeature, PHYSICAL_MONITOR,
        },
        Foundation::{LPARAM, RECT},
        Graphics::Gdi::{
            CreateDCW, DeleteDC, EnumDisplayMonitors, GetDC, GetMonitorInfoW, ReleaseDC, HDC,
            HMONITOR, MONITORINFO, MONITORINFOEXW,
        },
    },
};

pub const VCP_LUMINANCE: u8 = 0x10;
pub const VCP_CONTRAST: u8 = 0x12;
pub const VCP_INPUT_SOURCE: u8 = 0x60;

pub const MIN_NIGHT_SHIFT_KELVIN: u16 = 2700;
pub const MAX_NIGHT_SHIFT_KELVIN: u16 = 6500;
pub const DEFAULT_I2C_DEBOUNCE_MS: u64 = 40;

#[link(name = "gdi32")]
unsafe extern "system" {
    fn GetDeviceGammaRamp(hdc: HDC, lp_ramp: *mut u16) -> i32;
    fn SetDeviceGammaRamp(hdc: HDC, lp_ramp: *const u16) -> i32;
}

/// Standard MCCS VCP `0x60` external monitor input source codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorInputSource {
    DisplayPort1,
    DisplayPort2,
    Hdmi1,
    Hdmi2,
    UsbC,
    Custom(u16),
}

impl MonitorInputSource {
    pub const PRESETS: [Self; 5] = [
        Self::DisplayPort1,
        Self::DisplayPort2,
        Self::Hdmi1,
        Self::Hdmi2,
        Self::UsbC,
    ];

    pub const fn vcp_code(self) -> u16 {
        match self {
            Self::DisplayPort1 => 0x0F,
            Self::DisplayPort2 => 0x10,
            Self::Hdmi1 => 0x11,
            Self::Hdmi2 => 0x12,
            Self::UsbC => 0x1B,
            Self::Custom(code) => code,
        }
    }

    pub const fn from_vcp_code(code: u16) -> Self {
        match code & 0x00FF {
            0x0F => Self::DisplayPort1,
            0x10 => Self::DisplayPort2,
            0x11 => Self::Hdmi1,
            0x12 => Self::Hdmi2,
            0x19..=0x1B => Self::UsbC,
            other => Self::Custom(other),
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::DisplayPort1 => "DP 1".into(),
            Self::DisplayPort2 => "DP 2".into(),
            Self::Hdmi1 => "HDMI 1".into(),
            Self::Hdmi2 => "HDMI 2".into(),
            Self::UsbC => "USB-C".into(),
            Self::Custom(c) => format!("Input 0x{c:02X}"),
        }
    }
}

/// Live physical monitor descriptor discovered via `EnumDisplayMonitors` + `Dxva2`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhysicalMonitorInfo {
    pub id: String,
    pub device_name: String,
    pub description: String,
    pub physical_index: usize,
    pub primary: bool,
    pub ddcci_supported: bool,
    pub brightness: u8,
    pub min_brightness: u32,
    pub max_brightness: u32,
    pub contrast: Option<u8>,
    pub current_input: Option<MonitorInputSource>,
    pub bounds: (i32, i32, i32, i32),
}

/// Single DDC/CI write operation queued onto the debounced async I²C writer thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DdcWriteOp {
    Brightness { monitor_id: String, percent: u8 },
    Contrast { monitor_id: String, percent: u8 },
    InputSource { monitor_id: String, vcp_code: u16 },
}

impl DdcWriteOp {
    pub fn key(&self) -> (String, u8) {
        match self {
            Self::Brightness { monitor_id, .. } => (monitor_id.clone(), VCP_LUMINANCE),
            Self::Contrast { monitor_id, .. } => (monitor_id.clone(), VCP_CONTRAST),
            Self::InputSource { monitor_id, .. } => (monitor_id.clone(), VCP_INPUT_SOURCE),
        }
    }
}

/// Coalesces rapid bursts of DDC/CI slider updates so only the latest write per
/// `(monitor_id, vcp_code)` is sent over I²C.
pub fn coalesce_ddc_writes(ops: &[DdcWriteOp]) -> Vec<DdcWriteOp> {
    let mut latest: BTreeMap<(String, u8), DdcWriteOp> = BTreeMap::new();
    for op in ops {
        latest.insert(op.key(), op.clone());
    }
    latest.into_values().collect()
}

/// Proportional multi-monitor `Link All` brightness sync engine.
#[derive(Clone, Debug, Default)]
pub struct LinkedBrightnessSync {
    pub enabled: bool,
    baselines: BTreeMap<String, u8>,
}

impl LinkedBrightnessSync {
    pub fn set_enabled(&mut self, enabled: bool, monitors: &[PhysicalMonitorInfo]) {
        self.enabled = enabled;
        self.baselines.clear();
        if enabled {
            for m in monitors {
                self.baselines.insert(m.id.clone(), m.brightness.min(100));
            }
        }
    }

    /// Computes new brightness levels for all monitors when `anchor_id` is dragged to `target_pct`.
    pub fn compute_targets(
        &mut self,
        monitors: &[PhysicalMonitorInfo],
        anchor_id: &str,
        target_pct: u8,
    ) -> Vec<(String, u8)> {
        let clamped = target_pct.min(100);
        if !self.enabled || monitors.len() <= 1 {
            return vec![(anchor_id.to_owned(), clamped)];
        }
        // Snapshot baselines lazily if new monitors joined after enabling Link All.
        for m in monitors {
            self.baselines
                .entry(m.id.clone())
                .or_insert_with(|| m.brightness.min(100));
        }

        let anchor_base = self.baselines.get(anchor_id).copied().unwrap_or_else(|| {
            monitors
                .iter()
                .find(|m| m.id == anchor_id)
                .map_or(50, |m| m.brightness)
        });

        let mut out = Vec::with_capacity(monitors.len());
        for m in monitors {
            if m.id == anchor_id {
                out.push((m.id.clone(), clamped));
                continue;
            }
            let base = self.baselines.get(&m.id).copied().unwrap_or(m.brightness);
            let next = if anchor_base > 0 {
                // Proportional scaling preserving relative luminance balance across monitors.
                let ratio = f32::from(clamped) / f32::from(anchor_base);
                (f32::from(base) * ratio).round().clamp(0.0, 100.0) as u8
            } else {
                // Recover smoothly from 0% without trapping secondary displays at 0%.
                clamped
            };
            out.push((m.id.clone(), next));
        }
        out
    }
}

// ============================================================================
// Native Circadian Night Shift (`6500K <-> 2700K`) + GDI Gamma Ramp
// ============================================================================

/// Win32 GDI `RAMP` layout (`3 × 256` 16-bit entries for `Get/SetDeviceGammaRamp`).
#[repr(C)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GammaRamp {
    pub red: [u16; 256],
    pub green: [u16; 256],
    pub blue: [u16; 256],
}

impl Default for GammaRamp {
    fn default() -> Self {
        Self::identity()
    }
}

impl GammaRamp {
    /// Exact linear 1:1 identity ramp (`0, 257, 514, ..., 65535`).
    pub fn identity() -> Self {
        let mut ramp = [0u16; 256];
        for (i, slot) in ramp.iter_mut().enumerate() {
            *slot = (i as u16) * 257;
        }
        Self {
            red: ramp,
            green: ramp,
            blue: ramp,
        }
    }

    /// Generates a smooth, strictly monotonic color-temperature gamma ramp for `kelvin` (`2700..=6500`).
    pub fn for_kelvin(kelvin: u16) -> Self {
        Self::blended(&Self::identity(), kelvin, 1.0)
    }

    /// Applies color temperature multipliers over an existing base calibration ramp so ICC curves
    /// remain intact and reversible.
    pub fn blended(base: &Self, kelvin: u16, strength: f32) -> Self {
        let s = strength.clamp(0.0, 1.0);
        let (r_k, g_k, b_k) = kelvin_to_rgb_multipliers(kelvin);
        let r_mult = 1.0 + (r_k - 1.0) * s;
        let g_mult = 1.0 + (g_k - 1.0) * s;
        let b_mult = 1.0 + (b_k - 1.0) * s;

        let mut out = Self::identity();
        for i in 0..256 {
            out.red[i] = ((f32::from(base.red[i]) * r_mult).round()).clamp(0.0, 65535.0) as u16;
            out.green[i] = ((f32::from(base.green[i]) * g_mult).round()).clamp(0.0, 65535.0) as u16;
            out.blue[i] = ((f32::from(base.blue[i]) * b_mult).round()).clamp(0.0, 65535.0) as u16;
        }
        out
    }

    pub fn is_monotonic(&self) -> bool {
        self.red.windows(2).all(|w| w[0] <= w[1])
            && self.green.windows(2).all(|w| w[0] <= w[1])
            && self.blue.windows(2).all(|w| w[0] <= w[1])
    }
}

/// Converts correlated color temperature (`2700K..=6500K`) into normalized `(R, G, B)` white-point
/// multipliers in `0.0..=1.0`, normalized so `6500K` is exact neutral white `(1.0, 1.0, 1.0)`.
pub fn kelvin_to_rgb_multipliers(kelvin: u16) -> (f32, f32, f32) {
    let k = f32::from(kelvin.clamp(MIN_NIGHT_SHIFT_KELVIN, MAX_NIGHT_SHIFT_KELVIN));
    if k >= 6499.5 {
        return (1.0, 1.0, 1.0);
    }
    let raw = raw_tanner_helland(k);
    let ref65 = raw_tanner_helland(6500.0);
    let r = (raw.0 / ref65.0).clamp(0.0, 1.0);
    let g = (raw.1 / ref65.1).clamp(0.0, 1.0);
    let b = (raw.2 / ref65.2).clamp(0.0, 1.0);
    // Keep max channel pinned at 1.0 so luminance doesn't needlessly dim at daylight temperatures.
    let max_c = r.max(g).max(b).max(0.001);
    (
        (r / max_c).clamp(0.0, 1.0),
        (g / max_c).clamp(0.0, 1.0),
        (b / max_c).clamp(0.0, 1.0),
    )
}

fn raw_tanner_helland(kelvin: f32) -> (f32, f32, f32) {
    let t = (kelvin / 100.0).clamp(10.0, 400.0);
    let r = if t <= 66.0 {
        255.0
    } else {
        (329.698_73 * (t - 60.0).powf(-0.133_204_76)).clamp(0.0, 255.0)
    };
    let g = if t <= 66.0 {
        (99.470_8 * t.ln() - 161.119_57).clamp(0.0, 255.0)
    } else {
        (288.122_16 * (t - 60.0).powf(-0.075_514_85)).clamp(0.0, 255.0)
    };
    let b = if t >= 66.0 {
        255.0
    } else if t <= 19.0 {
        0.0
    } else {
        (138.517_73 * (t - 10.0).ln() - 305.044_8).clamp(0.0, 255.0)
    };
    (r / 255.0, g / 255.0, b / 255.0)
}

/// Circadian sunrise/sunset Night Shift configuration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CircadianNightShift {
    pub enabled: bool,
    pub auto_schedule: bool,
    pub day_kelvin: u16,
    pub night_kelvin: u16,
    pub current_kelvin: u16,
    pub sunrise_hour: f32,
    pub sunset_hour: f32,
    pub transition_hours: f32,
}

impl Default for CircadianNightShift {
    fn default() -> Self {
        Self {
            enabled: false,
            auto_schedule: true,
            day_kelvin: MAX_NIGHT_SHIFT_KELVIN,
            night_kelvin: 3400,
            current_kelvin: MAX_NIGHT_SHIFT_KELVIN,
            sunrise_hour: 7.0,
            sunset_hour: 19.5,
            transition_hours: 1.0,
        }
    }
}

impl CircadianNightShift {
    /// Smoothly computes target Kelvin at local 24h time (`0.0..=24.0`) across sunrise/sunset.
    pub fn kelvin_at_hour(&self, local_hour: f32) -> u16 {
        if !self.enabled {
            return MAX_NIGHT_SHIFT_KELVIN;
        }
        if !self.auto_schedule {
            return self
                .current_kelvin
                .clamp(MIN_NIGHT_SHIFT_KELVIN, MAX_NIGHT_SHIFT_KELVIN);
        }
        let h = local_hour.rem_euclid(24.0);
        let span = self.transition_hours.clamp(0.25, 3.0);
        let half = span * 0.5;
        let dawn_start = self.sunrise_hour - half;
        let dawn_end = self.sunrise_hour + half;
        let dusk_start = self.sunset_hour - half;
        let dusk_end = self.sunset_hour + half;

        // `daylight` = 1.0 at midday, 0.0 at night.
        let daylight = if h < dawn_start || h >= dusk_end {
            0.0
        } else if h < dawn_end {
            smoothstep((h - dawn_start) / span)
        } else if h <= dusk_start {
            1.0
        } else {
            1.0 - smoothstep((h - dusk_start) / span)
        };

        let night = f32::from(
            self.night_kelvin
                .clamp(MIN_NIGHT_SHIFT_KELVIN, MAX_NIGHT_SHIFT_KELVIN),
        );
        let day = f32::from(
            self.day_kelvin
                .clamp(MIN_NIGHT_SHIFT_KELVIN, MAX_NIGHT_SHIFT_KELVIN),
        );
        (night + (day - night) * daylight).round() as u16
    }
}

fn smoothstep(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Captures the current display gamma ramp via GDI `GetDeviceGammaRamp` (read-only).
pub fn capture_gamma_ramp(device_name: Option<&str>) -> Option<GammaRamp> {
    let mut ramp = GammaRamp::identity();
    let ok = unsafe {
        match device_name {
            Some(dev) if !dev.is_empty() => {
                let driver = HSTRING::from("DISPLAY");
                let dev_w = HSTRING::from(dev);
                let hdc = CreateDCW(
                    PCWSTR(driver.as_ptr()),
                    PCWSTR(dev_w.as_ptr()),
                    PCWSTR::null(),
                    None,
                );
                if hdc.is_invalid() {
                    return None;
                }
                let r = GetDeviceGammaRamp(hdc, std::ptr::from_mut(&mut ramp).cast()) != 0;
                let _ = DeleteDC(hdc);
                r
            }
            _ => {
                let hdc = GetDC(None);
                if hdc.is_invalid() {
                    return None;
                }
                let r = GetDeviceGammaRamp(hdc, std::ptr::from_mut(&mut ramp).cast()) != 0;
                let _ = ReleaseDC(None, hdc);
                r
            }
        }
    };
    ok.then_some(ramp)
}

/// Applies a `GammaRamp` via GDI `SetDeviceGammaRamp` on a specific display or primary desktop DC.
pub fn apply_gamma_ramp(device_name: Option<&str>, ramp: &GammaRamp) -> Result<(), String> {
    if !ramp.is_monotonic() {
        return Err("refusing to apply non-monotonic gamma ramp".into());
    }
    let ok = unsafe {
        match device_name {
            Some(dev) if !dev.is_empty() => {
                let driver = HSTRING::from("DISPLAY");
                let dev_w = HSTRING::from(dev);
                let hdc = CreateDCW(
                    PCWSTR(driver.as_ptr()),
                    PCWSTR(dev_w.as_ptr()),
                    PCWSTR::null(),
                    None,
                );
                if hdc.is_invalid() {
                    return Err(format!("CreateDCW failed for `{dev}`"));
                }
                let r = SetDeviceGammaRamp(hdc, std::ptr::from_ref(ramp).cast()) != 0;
                let _ = DeleteDC(hdc);
                r
            }
            _ => {
                let hdc = GetDC(None);
                if hdc.is_invalid() {
                    return Err("GetDC(None) failed".into());
                }
                let r = SetDeviceGammaRamp(hdc, std::ptr::from_ref(ramp).cast()) != 0;
                let _ = ReleaseDC(None, hdc);
                r
            }
        }
    };
    if ok {
        Ok(())
    } else {
        Err(
            "SetDeviceGammaRamp rejected by display driver (driver may require wide-range gamma)"
                .into(),
        )
    }
}

// ============================================================================
// Debounced Async DDC/CI I²C Writer Thread (~40ms coalescing)
// ============================================================================

enum WriterMsg {
    Write(DdcWriteOp, String),
    Shutdown,
}

/// Background debounced I²C writer coalescing 60fps UI slider updates into ~40ms DDC/CI bursts.
pub struct DebouncedDdcWriter {
    tx: Sender<WriterMsg>,
    join: Option<JoinHandle<()>>,
    flushed_batches: Arc<AtomicU64>,
    results: Receiver<(DdcWriteOp, Result<(), String>)>,
}

impl DebouncedDdcWriter {
    pub fn start(debounce_ms: u64) -> Self {
        let (tx, rx) = mpsc::channel();
        let flushed_batches = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&flushed_batches);
        let (report, results) = mpsc::channel();
        let debounce = Duration::from_millis(debounce_ms.clamp(10, 250));
        let join = thread::Builder::new()
            .name("glint-ddcci-i2c".into())
            .spawn(move || ddc_writer_loop(rx, debounce, counter, report))
            .ok();
        Self {
            tx,
            join,
            flushed_batches,
            results,
        }
    }

    fn enqueue(&self, op: DdcWriteOp, expected_name: &str) -> bool {
        self.tx
            .send(WriterMsg::Write(op, expected_name.into()))
            .is_ok()
    }

    pub fn flushed_batches(&self) -> u64 {
        self.flushed_batches.load(Ordering::Acquire)
    }
}

impl Drop for DebouncedDdcWriter {
    fn drop(&mut self) {
        let _ = self.tx.send(WriterMsg::Shutdown);
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

fn ddc_writer_loop(
    rx: Receiver<WriterMsg>,
    debounce: Duration,
    flushed_batches: Arc<AtomicU64>,
    report: Sender<(DdcWriteOp, Result<(), String>)>,
) {
    while let Ok(first) = rx.recv() {
        let mut pending = BTreeMap::new();
        match first {
            WriterMsg::Shutdown => break,
            WriterMsg::Write(op, name) => {
                pending.insert(op.key(), (op, name));
            }
        }
        let deadline = Instant::now() + debounce;
        let mut shutting_down = false;
        loop {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            match rx.recv_timeout(deadline - now) {
                Ok(WriterMsg::Write(op, name)) => {
                    pending.insert(op.key(), (op, name));
                }
                Ok(WriterMsg::Shutdown) => {
                    shutting_down = true;
                    break;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    shutting_down = true;
                    break;
                }
            }
        }
        if shutting_down {
            break;
        }
        for (mut op, name) in pending.into_values() {
            let result = execute_ddc_write_live(&mut op, &name);
            if report.send((op, result)).is_err() {
                return;
            }
        }
        flushed_batches.fetch_add(1, Ordering::AcqRel);
    }
}

// ============================================================================
// Win32 Dxva2 Monitor Enumeration & VCP Control
// ============================================================================

struct PhysicalMonitorGuard(Vec<PHYSICAL_MONITOR>);

impl Drop for PhysicalMonitorGuard {
    fn drop(&mut self) {
        if !self.0.is_empty() {
            unsafe {
                let _ = DestroyPhysicalMonitors(&self.0);
            }
        }
    }
}

struct EnumMonitorEntry {
    hmonitor: HMONITOR,
    device_name: String,
    primary: bool,
    bounds: (i32, i32, i32, i32),
}

fn enumerate_hmonitors() -> Vec<EnumMonitorEntry> {
    unsafe extern "system" fn callback(
        hmon: HMONITOR,
        _: HDC,
        _: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let out = &mut *(lparam.0 as *mut Vec<EnumMonitorEntry>);
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(hmon, std::ptr::addr_of_mut!(info).cast::<MONITORINFO>()).as_bool() {
            let len = info
                .szDevice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(info.szDevice.len());
            let device_name = String::from_utf16_lossy(&info.szDevice[..len]);
            let r = info.monitorInfo.rcMonitor;
            out.push(EnumMonitorEntry {
                hmonitor: hmon,
                device_name,
                primary: (info.monitorInfo.dwFlags & 1) != 0,
                bounds: (r.left, r.top, r.right, r.bottom),
            });
        }
        BOOL(1)
    }

    let mut entries: Vec<EnumMonitorEntry> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(callback),
            LPARAM((&mut entries as *mut Vec<EnumMonitorEntry>) as isize),
        );
    }
    entries.sort_by_key(|e| (!e.primary, e.bounds.0, e.bounds.1));
    entries
}

fn open_physical_monitors(hmon: HMONITOR) -> Option<PhysicalMonitorGuard> {
    unsafe {
        let mut count = 0u32;
        GetNumberOfPhysicalMonitorsFromHMONITOR(hmon, &mut count).ok()?;
        if count == 0 || count > 16 {
            return None;
        }
        let mut arr = vec![PHYSICAL_MONITOR::default(); count as usize];
        GetPhysicalMonitorsFromHMONITOR(hmon, &mut arr).ok()?;
        Some(PhysicalMonitorGuard(arr))
    }
}

fn wide_slice_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_owned()
}

fn normalize_vcp_to_pct(current: u32, min: u32, max: u32) -> u8 {
    if max <= min {
        return current.min(100) as u8;
    }
    let span = (max - min) as f32;
    let rel = current.saturating_sub(min) as f32;
    ((rel / span) * 100.0).round().clamp(0.0, 100.0) as u8
}

fn pct_to_vcp_value(percent: u8, min: u32, max: u32) -> u32 {
    if max <= min {
        return u32::from(percent.min(100));
    }
    let span = (max - min) as f32;
    min + ((f32::from(percent.min(100)) / 100.0) * span).round() as u32
}

/// Safe read-only probe of all connected monitors via `EnumDisplayMonitors` + `Dxva2`.
pub fn probe_physical_monitors() -> Vec<PhysicalMonitorInfo> {
    let hmonitors = enumerate_hmonitors();
    let mut results = Vec::new();
    for entry in hmonitors {
        let Some(guard) = open_physical_monitors(entry.hmonitor) else {
            results.push(PhysicalMonitorInfo {
                id: format!("{}#0", entry.device_name),
                device_name: entry.device_name,
                description: "Generic Display".into(),
                physical_index: 0,
                primary: entry.primary,
                ddcci_supported: false,
                brightness: 100,
                min_brightness: 0,
                max_brightness: 100,
                contrast: None,
                current_input: None,
                bounds: entry.bounds,
            });
            continue;
        };

        for (idx, pm) in guard.0.iter().enumerate() {
            let raw_desc = pm.szPhysicalMonitorDescription;
            let desc = wide_slice_to_string(&raw_desc);
            let description = if desc.is_empty() {
                format!("Display {}", idx + 1)
            } else {
                desc
            };
            let (ddcci_supported, brightness, min_b, max_b) = unsafe {
                let (mut min_v, mut cur_v, mut max_v) = (0u32, 0u32, 100u32);
                if GetMonitorBrightness(pm.hPhysicalMonitor, &mut min_v, &mut cur_v, &mut max_v)
                    != 0
                {
                    (
                        true,
                        normalize_vcp_to_pct(cur_v, min_v, max_v),
                        min_v,
                        max_v,
                    )
                } else {
                    let (mut vcp_cur, mut vcp_max) = (0u32, 100u32);
                    if GetVCPFeatureAndVCPFeatureReply(
                        pm.hPhysicalMonitor,
                        VCP_LUMINANCE,
                        None,
                        &mut vcp_cur,
                        Some(&mut vcp_max),
                    ) != 0
                    {
                        (
                            true,
                            normalize_vcp_to_pct(vcp_cur, 0, vcp_max.max(1)),
                            0,
                            vcp_max.max(1),
                        )
                    } else {
                        (false, 100, 0, 100)
                    }
                }
            };

            let contrast = if ddcci_supported {
                unsafe {
                    let (mut cur, mut max) = (0u32, 100u32);
                    (GetVCPFeatureAndVCPFeatureReply(
                        pm.hPhysicalMonitor,
                        VCP_CONTRAST,
                        None,
                        &mut cur,
                        Some(&mut max),
                    ) != 0)
                        .then(|| normalize_vcp_to_pct(cur, 0, max.max(1)))
                }
            } else {
                None
            };

            let current_input = if ddcci_supported {
                unsafe {
                    let mut cur = 0u32;
                    (GetVCPFeatureAndVCPFeatureReply(
                        pm.hPhysicalMonitor,
                        VCP_INPUT_SOURCE,
                        None,
                        &mut cur,
                        None,
                    ) != 0)
                        .then(|| MonitorInputSource::from_vcp_code((cur & 0xFF) as u16))
                }
            } else {
                None
            };

            results.push(PhysicalMonitorInfo {
                id: format!("{}#{idx}", entry.device_name),
                device_name: entry.device_name.clone(),
                description,
                physical_index: idx,
                primary: entry.primary && idx == 0,
                ddcci_supported,
                brightness,
                min_brightness: min_b,
                max_brightness: max_b,
                contrast,
                current_input,
                bounds: entry.bounds,
            });
        }
    }
    results
}

fn verify_vcp(read: bool, expected: u32, actual: u32) -> Result<(), String> {
    if !read {
        Err("Write sent, readback unavailable".into())
    } else if expected != actual {
        Err(format!("Expected {expected}, read {actual}"))
    } else {
        Ok(())
    }
}

fn execute_ddc_write_live(op: &mut DdcWriteOp, expected_name: &str) -> Result<(), String> {
    let target_id = op.key().0;
    let hmonitors = enumerate_hmonitors();
    for entry in hmonitors {
        let Some(guard) = open_physical_monitors(entry.hmonitor) else {
            continue;
        };
        for (idx, pm) in guard.0.iter().enumerate() {
            let id = format!("{}#{idx}", entry.device_name);
            if id != target_id {
                continue;
            }
            let raw_name = pm.szPhysicalMonitorDescription;
            let mut actual = wide_slice_to_string(&raw_name);
            if actual.is_empty() {
                actual = format!("Display {}", idx + 1);
            }
            if actual != expected_name {
                return Err("Display changed. Rescan before adjusting.".into());
            }
            unsafe {
                return match op {
                    DdcWriteOp::Brightness { percent, .. } => {
                        let (mut min_v, mut cur_v, mut max_v) = (0u32, 0u32, 100u32);
                        let high_level = GetMonitorBrightness(
                            pm.hPhysicalMonitor,
                            &mut min_v,
                            &mut cur_v,
                            &mut max_v,
                        ) != 0;
                        if !high_level {
                            min_v = 0;
                            if GetVCPFeatureAndVCPFeatureReply(
                                pm.hPhysicalMonitor,
                                VCP_LUMINANCE,
                                None,
                                &mut cur_v,
                                Some(&mut max_v),
                            ) == 0
                            {
                                return Err("Brightness unavailable".into());
                            }
                        }
                        if max_v <= min_v {
                            return Err("Invalid brightness range".into());
                        }
                        let raw = pct_to_vcp_value(*percent, min_v, max_v);
                        if (high_level && SetMonitorBrightness(pm.hPhysicalMonitor, raw) != 0)
                            || SetVCPFeature(pm.hPhysicalMonitor, VCP_LUMINANCE, raw) != 0
                        {
                            let read = if high_level {
                                GetMonitorBrightness(
                                    pm.hPhysicalMonitor,
                                    &mut min_v,
                                    &mut cur_v,
                                    &mut max_v,
                                )
                            } else {
                                GetVCPFeatureAndVCPFeatureReply(
                                    pm.hPhysicalMonitor,
                                    VCP_LUMINANCE,
                                    None,
                                    &mut cur_v,
                                    Some(&mut max_v),
                                )
                            };
                            verify_vcp(read != 0, raw, cur_v)?;
                            *percent = normalize_vcp_to_pct(cur_v, min_v, max_v);
                            Ok(())
                        } else {
                            Err(format!("DDC/CI brightness write failed on `{target_id}`"))
                        }
                    }
                    DdcWriteOp::Contrast { percent, .. } => {
                        let (mut cur, mut max) = (0u32, 100u32);
                        let raw = if GetVCPFeatureAndVCPFeatureReply(
                            pm.hPhysicalMonitor,
                            VCP_CONTRAST,
                            None,
                            &mut cur,
                            Some(&mut max),
                        ) != 0
                        {
                            if max == 0 {
                                return Err("Invalid contrast range".into());
                            }
                            pct_to_vcp_value(*percent, 0, max)
                        } else {
                            return Err("Contrast unavailable".into());
                        };
                        if SetVCPFeature(pm.hPhysicalMonitor, VCP_CONTRAST, raw) != 0 {
                            let read = GetVCPFeatureAndVCPFeatureReply(
                                pm.hPhysicalMonitor,
                                VCP_CONTRAST,
                                None,
                                &mut cur,
                                None,
                            );
                            verify_vcp(read != 0, raw, cur)?;
                            *percent = normalize_vcp_to_pct(cur, 0, max);
                            Ok(())
                        } else {
                            Err(format!("DDC/CI contrast write failed on `{target_id}`"))
                        }
                    }
                    DdcWriteOp::InputSource { vcp_code, .. } => {
                        if SetVCPFeature(
                            pm.hPhysicalMonitor,
                            VCP_INPUT_SOURCE,
                            u32::from(*vcp_code),
                        ) != 0
                        {
                            let mut cur = 0;
                            let read = GetVCPFeatureAndVCPFeatureReply(
                                pm.hPhysicalMonitor,
                                VCP_INPUT_SOURCE,
                                None,
                                &mut cur,
                                None,
                            );
                            verify_vcp(read != 0, u32::from(*vcp_code), cur)
                        } else {
                            Err(format!("DDC/CI input switch failed on `{target_id}`"))
                        }
                    }
                };
            }
        }
    }
    Err(format!("monitor `{target_id}` not found"))
}

// ============================================================================
// Monitor Studio Controller & Responsive Layout
// ============================================================================

/// Stateful controller for Feature #9 External Monitor DDC/CI Studio & Circadian Night Shift.
pub struct MonitorStudioController {
    monitors: Vec<PhysicalMonitorInfo>,
    link_sync: LinkedBrightnessSync,
    night_shift: CircadianNightShift,
    calibration: Arc<Mutex<Calibration>>,
    power: Option<PowerSubscription>,
    writer: Option<DebouncedDdcWriter>,
    pub(crate) reports: BTreeMap<(String, u8), String>,
    pub(crate) gamma_error: Option<String>,
}

impl Default for MonitorStudioController {
    fn default() -> Self {
        Self::new()
    }
}

impl MonitorStudioController {
    pub fn new() -> Self {
        Self {
            monitors: Vec::new(),
            link_sync: LinkedBrightnessSync::default(),
            night_shift: CircadianNightShift::default(),
            calibration: Arc::default(),
            power: None,
            writer: None,
            reports: BTreeMap::new(),
            gamma_error: None,
        }
    }

    pub fn monitors(&self) -> &[PhysicalMonitorInfo] {
        &self.monitors
    }

    pub fn night_shift(&self) -> &CircadianNightShift {
        &self.night_shift
    }

    pub fn is_link_all_enabled(&self) -> bool {
        self.link_sync.enabled
    }

    pub fn refresh_monitors(&mut self) -> &[PhysicalMonitorInfo] {
        self.monitors = probe_physical_monitors();
        &self.monitors
    }

    pub(crate) fn accept_scan(&mut self, monitors: Vec<PhysicalMonitorInfo>) {
        self.monitors = monitors;
        self.reports
            .retain(|(id, _), _| self.monitors.iter().any(|display| display.id == *id));
        self.set_link_all(self.is_link_all_enabled());
    }

    pub fn set_link_all(&mut self, enabled: bool) {
        self.link_sync.set_enabled(enabled, &self.monitors);
    }

    fn queue(&mut self, op: DdcWriteOp) -> Result<(), String> {
        let key = op.key();
        let Some(display) = self.monitors.iter().find(|m| m.id == key.0) else {
            return Err("Display changed. Refresh first.".into());
        };
        if !display.ddcci_supported
            || (key.1 == VCP_CONTRAST && display.contrast.is_none())
            || (key.1 == VCP_INPUT_SOURCE && display.current_input.is_none())
        {
            return Err(format!("Control unavailable on {}", display.description));
        }
        let writer = self
            .writer
            .get_or_insert_with(|| DebouncedDdcWriter::start(DEFAULT_I2C_DEBOUNCE_MS));
        if !writer.enqueue(op, &display.description) {
            return Err("DDC/CI worker unavailable".into());
        }
        self.reports
            .insert(key, "Waiting for monitor readback".into());
        Ok(())
    }

    pub(crate) fn collect_results(&mut self) -> Option<Result<String, String>> {
        let writer = self.writer.as_ref()?;
        let mut changed = None;
        while let Ok((op, result)) = writer.results.try_recv() {
            let key = op.key();
            if !matches!(changed, Some(Err(_))) {
                changed = Some(match &result {
                    Ok(()) => Ok(format!("{} confirmed", key.0)),
                    Err(error) => Err(format!("{} · {error}", key.0)),
                });
            }
            let status = match result {
                Err(e) => e,
                Ok(()) => {
                    if let Some(display) = self.monitors.iter_mut().find(|m| m.id == key.0) {
                        match op {
                            DdcWriteOp::Brightness { percent, .. } => display.brightness = percent,
                            DdcWriteOp::Contrast { percent, .. } => {
                                display.contrast = Some(percent)
                            }
                            DdcWriteOp::InputSource { vcp_code, .. } => {
                                display.current_input =
                                    Some(MonitorInputSource::from_vcp_code(vcp_code))
                            }
                        }
                    }
                    "Confirmed by monitor".into()
                }
            };
            self.reports.insert(key, status);
        }
        changed
    }

    pub fn set_brightness(&mut self, id: &str, percent: u8) -> Result<usize, String> {
        if !self
            .monitors
            .iter()
            .any(|m| m.id == id && m.ddcci_supported)
        {
            return Err("No DDC/CI brightness on selected display".into());
        }
        let targets = self
            .link_sync
            .compute_targets(&self.monitors, id, percent.min(100));
        let mut sent = 0;
        for (monitor_id, percent) in targets {
            if let Err(err) = self.queue(DdcWriteOp::Brightness {
                monitor_id: monitor_id.clone(),
                percent,
            }) {
                self.reports.insert((monitor_id, VCP_LUMINANCE), err);
            } else {
                sent += 1;
            }
        }
        if sent == 0 {
            Err("No brightness requests queued".into())
        } else {
            Ok(sent)
        }
    }

    pub fn set_contrast(&mut self, id: &str, percent: u8) -> Result<(), String> {
        self.queue(DdcWriteOp::Contrast {
            monitor_id: id.into(),
            percent: percent.min(100),
        })
    }

    pub fn set_input_source(&mut self, id: &str, vcp_code: u16) -> Result<(), String> {
        self.queue(DdcWriteOp::InputSource {
            monitor_id: id.into(),
            vcp_code,
        })
    }

    pub(crate) fn cancel_writes(&mut self) {
        self.writer = None;
        self.reports.clear();
    }

    // Use only one DC per logical display. A desktop-wide write followed by per-monitor
    // capture would save an already-tinted ramp for the primary display.
    fn update_gamma(&mut self, kelvin: u16) -> Result<(), String> {
        if kelvin == MAX_NIGHT_SHIFT_KELVIN {
            return self.restore_ramps();
        }
        if self.power.is_none() {
            self.power = Some(PowerSubscription::register(&self.calibration)?);
        }
        let mut state = self
            .calibration
            .lock()
            .map_err(|_| "Calibration unavailable")?;
        if state.asleep {
            return Err("Night Shift paused during sleep".into());
        }
        let devices = enumerate_hmonitors();
        if devices.is_empty() {
            return Err("No active displays".into());
        }
        let mut errors = Vec::new();
        for device in devices {
            let name = device.device_name;
            if name.is_empty() {
                errors.push("Unknown display".to_string());
                continue;
            }
            if !state.ramps.contains_key(&name) {
                let Some(original) =
                    capture_gamma_ramp(Some(&name)).filter(GammaRamp::is_monotonic)
                else {
                    errors.push(format!("{name} calibration unavailable"));
                    continue;
                };
                state.ramps.insert(name.clone(), original);
            }
            let target = GammaRamp::blended(&state.ramps[&name], kelvin, 1.0);
            if let Err(err) = write_and_verify_gamma(&name, &target) {
                errors.push(format!("{name} {err}"));
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join(" · "))
        }
    }

    pub fn set_night_shift_kelvin(
        &mut self,
        kelvin: u16,
        apply_hardware: bool,
    ) -> Result<(), String> {
        let kelvin = kelvin.clamp(MIN_NIGHT_SHIFT_KELVIN, MAX_NIGHT_SHIFT_KELVIN);
        self.night_shift.enabled = kelvin < MAX_NIGHT_SHIFT_KELVIN;
        self.night_shift.auto_schedule = false;
        self.night_shift.current_kelvin = kelvin;
        let result = if apply_hardware {
            self.update_gamma(kelvin)
        } else {
            Ok(())
        };
        self.gamma_error = result.clone().err();
        result
    }

    pub(crate) fn schedule(&mut self, plan: CircadianNightShift) {
        self.night_shift = plan;
    }

    pub(crate) fn tick_schedule(&mut self, hour: f32) -> Result<(), String> {
        if !self.night_shift.enabled || !self.night_shift.auto_schedule {
            return Ok(());
        }
        let kelvin = self.night_shift.kelvin_at_hour(hour);
        self.night_shift.current_kelvin = kelvin;
        let result = self.update_gamma(kelvin);
        self.gamma_error = result.clone().err();
        result
    }

    fn restore_ramps(&mut self) -> Result<(), String> {
        let result = self
            .calibration
            .lock()
            .map_err(|_| "Calibration unavailable")?
            .restore();
        if result.is_ok() {
            self.power = None;
        }
        result
    }

    pub(crate) fn resumed(&mut self) -> bool {
        self.power.is_some()
            && self
                .calibration
                .lock()
                .is_ok_and(|mut state| std::mem::take(&mut state.resumed))
    }

    /// Restore only captured ramps, retaining failed entries for an explicit retry.
    pub fn restore_night_shift(&mut self, apply_hardware: bool) {
        self.night_shift.enabled = false;
        self.night_shift.current_kelvin = MAX_NIGHT_SHIFT_KELVIN;
        if apply_hardware {
            self.gamma_error = self.restore_ramps().err();
        }
    }
}

#[derive(Default)]
struct Calibration {
    ramps: BTreeMap<String, GammaRamp>,
    asleep: bool,
    resumed: bool,
}

impl Calibration {
    fn restore(&mut self) -> Result<(), String> {
        let mut errors = Vec::new();
        self.ramps.retain(|name, ramp| {
            if let Err(err) = write_and_verify_gamma(name, ramp) {
                errors.push(format!("{name} {err}"));
                true
            } else {
                false
            }
        });
        if errors.is_empty() {
            Ok(())
        } else {
            Err(format!("Restore unconfirmed · {}", errors.join(" · ")))
        }
    }
}

// The callback can run off the UI thread. A weak reference keeps it independent
// of App and prevents a late notification from dereferencing a dropped owner.
static ACTIVE_CALIBRATION: Mutex<Weak<Mutex<Calibration>>> = Mutex::new(Weak::new());

struct PowerSubscription(windows::Win32::System::Power::HPOWERNOTIFY);

impl PowerSubscription {
    fn register(state: &Arc<Mutex<Calibration>>) -> Result<Self, String> {
        use windows::Win32::{
            Foundation::HANDLE,
            System::Power::{
                PowerRegisterSuspendResumeNotification, DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS,
                HPOWERNOTIFY,
            },
            UI::WindowsAndMessaging::DEVICE_NOTIFY_CALLBACK,
        };
        let mut slot = ACTIVE_CALIBRATION
            .lock()
            .map_err(|_| "Power monitor unavailable")?;
        if slot.upgrade().is_some() {
            return Err("Another Night Shift controller is active".into());
        }
        let mut params = DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
            Callback: Some(power_event),
            ..Default::default()
        };
        let mut handle = std::ptr::null_mut();
        let result = unsafe {
            PowerRegisterSuspendResumeNotification(
                DEVICE_NOTIFY_CALLBACK,
                HANDLE(std::ptr::from_mut(&mut params).cast()),
                &mut handle,
            )
        };
        if result.0 != 0 {
            return Err(format!("Cannot monitor sleep ({})", result.0));
        }
        *slot = Arc::downgrade(state);
        Ok(Self(HPOWERNOTIFY(handle as isize)))
    }
}

impl Drop for PowerSubscription {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::System::Power::PowerUnregisterSuspendResumeNotification(self.0);
        }
        if let Ok(mut slot) = ACTIVE_CALIBRATION.lock() {
            *slot = Weak::new();
        }
    }
}

unsafe extern "system" fn power_event(
    _: *const std::ffi::c_void,
    event: u32,
    _: *const std::ffi::c_void,
) -> u32 {
    use windows::Win32::UI::WindowsAndMessaging::{
        PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PBT_APMSUSPEND,
    };
    if let Some(state) = ACTIVE_CALIBRATION
        .lock()
        .ok()
        .and_then(|slot| slot.upgrade())
    {
        if let Ok(mut state) = state.lock() {
            match event {
                PBT_APMSUSPEND => {
                    state.asleep = true;
                    let _ = state.restore();
                }
                PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => {
                    state.asleep = false;
                    state.resumed = true;
                }
                _ => {}
            }
        }
    }
    0
}

fn write_and_verify_gamma(name: &str, ramp: &GammaRamp) -> Result<(), String> {
    apply_gamma_ramp(Some(name), ramp)?;
    let actual = capture_gamma_ramp(Some(name)).ok_or("Gamma readback unavailable")?;
    // Some drivers quantize the LUT to eight bits.
    if [&ramp.red, &ramp.green, &ramp.blue]
        .into_iter()
        .zip([&actual.red, &actual.green, &actual.blue])
        .any(|(a, b)| a.iter().zip(b).any(|(x, y)| x.abs_diff(*y) > 257))
    {
        return Err("Gamma readback mismatch".into());
    }
    Ok(())
}

impl Drop for MonitorStudioController {
    fn drop(&mut self) {
        if self.power.is_some() {
            self.restore_night_shift(true);
        }
    }
}

/// Responsive layout geometry for the Displays & Circadian Night Shift card (#9).
#[derive(Clone, Debug, PartialEq)]
pub struct MonitorStudioLayout {
    pub panel: Box2,
    pub header_bar: Box2,
    pub monitors_area: Box2,
    pub night_shift_card: Box2,
    pub monitor_card_height: f32,
}

impl MonitorStudioLayout {
    pub fn compute(metrics: &ResponsiveMetrics, anchor_x: f32, monitor_count: usize) -> Self {
        let pad = 16.0_f32;
        let header_h = 36.0_f32;
        let night_h = 98.0_f32;
        let card_h = 104.0_f32;
        let ideal_h = (pad * 2.0
            + header_h
            + 8.0
            + (monitor_count.clamp(1, 3) as f32) * card_h
            + 12.0
            + night_h)
            .min(metrics.audio_panel_max_h);
        let panel = metrics.dock_anchored_panel(metrics.audio_panel_w, ideal_h, anchor_x);
        let inner_w = (panel.w - 2.0 * pad).max(160.0);

        let header_bar = b(panel.x + pad, panel.y + pad, inner_w, header_h);
        let night_h_clamped = night_h.min((panel.h - header_h - pad * 2.0 - 40.0).max(52.0));
        let night_shift_card = b(
            panel.x + pad,
            panel.y + panel.h - pad - night_h_clamped,
            inner_w,
            night_h_clamped,
        );
        let mon_y = header_bar.y + header_bar.h + 8.0;
        let mon_h = (night_shift_card.y - mon_y - 8.0).max(40.0);
        let monitors_area = b(panel.x + pad, mon_y, inner_w, mon_h);

        Self {
            panel,
            header_bar,
            monitors_area,
            night_shift_card,
            monitor_card_height: card_h.min(mon_h),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_only_publishes_confirmed_values() {
        let (tx, _requests) = mpsc::channel();
        let (report, results) = mpsc::channel();
        let writer = DebouncedDdcWriter {
            tx,
            join: None,
            flushed_batches: Arc::new(AtomicU64::new(0)),
            results,
        };
        let mut controller = MonitorStudioController::new();
        controller.writer = Some(writer);
        controller.monitors.push(PhysicalMonitorInfo {
            id: "test".into(),
            device_name: "unit".into(),
            description: "test".into(),
            physical_index: 0,
            primary: false,
            ddcci_supported: true,
            brightness: 20,
            min_brightness: 0,
            max_brightness: 100,
            contrast: None,
            current_input: None,
            bounds: (0, 0, 0, 0),
        });
        let op = DdcWriteOp::Brightness {
            monitor_id: "test".into(),
            percent: 40,
        };
        assert_eq!(controller.set_brightness("test", 40), Ok(1));
        assert_eq!(controller.monitors[0].brightness, 20);
        report
            .send((op.clone(), Err("Disconnected".into())))
            .unwrap();
        assert!(controller.collect_results().unwrap().is_err());
        assert_eq!(controller.monitors[0].brightness, 20);
        report.send((op, Ok(()))).unwrap();
        assert!(controller.collect_results().unwrap().is_ok());
        assert_eq!(controller.monitors[0].brightness, 40);
    }

    #[test]
    fn no_monitor_success_without_readback() {
        assert!(verify_vcp(true, 42, 42).is_ok());
        assert!(verify_vcp(false, 42, 42).is_err());
        assert!(verify_vcp(true, 42, 43).is_err());
        let mut controller = MonitorStudioController::new();
        assert!(controller.set_brightness("missing", 45).is_err());
        assert!(controller.writer.is_none());
    }

    #[test]
    fn kelvin_to_gamma_ramp_is_identity_at_6500k_and_warm_monotonic_at_2700k() {
        let (r65, g65, b65) = kelvin_to_rgb_multipliers(6500);
        assert!((r65 - 1.0).abs() < 1e-4);
        assert!((g65 - 1.0).abs() < 1e-4);
        assert!((b65 - 1.0).abs() < 1e-4);
        assert_eq!(GammaRamp::for_kelvin(6500), GammaRamp::identity());

        let (r27, g27, b27) = kelvin_to_rgb_multipliers(2700);
        assert!((r27 - 1.0).abs() < 1e-4);
        assert!(g27 < 0.78 && g27 > 0.55, "2700K green={g27}");
        assert!(b27 < 0.45 && b27 > 0.20, "2700K blue={b27}");
        assert!(b27 < g27 && g27 < r27);

        // Verify strict monotonicity across temperature sweep and every ramp channel.
        let mut prev_b = 1.01f32;
        for k in [6500u16, 5500, 4500, 3500, 2700] {
            let (_, _, b_mult) = kelvin_to_rgb_multipliers(k);
            assert!(b_mult <= prev_b, "blue must drop as kelvin drops ({k}K)");
            prev_b = b_mult;
            let ramp = GammaRamp::for_kelvin(k);
            assert!(ramp.is_monotonic(), "ramp must be monotonic at {k}K");
            assert_eq!(ramp.red[0], 0);
            assert_eq!(ramp.red[255], 65535);
            assert!(ramp.blue[255] <= ramp.green[255]);
            assert!(ramp.green[255] <= ramp.red[255]);
        }
    }

    #[test]
    fn circadian_sunrise_sunset_curve_transitions_smoothly() {
        let sched = CircadianNightShift {
            enabled: true,
            auto_schedule: true,
            day_kelvin: 6500,
            night_kelvin: 2900,
            current_kelvin: 2900,
            sunrise_hour: 7.0,
            sunset_hour: 19.0,
            transition_hours: 1.0,
        };
        assert_eq!(sched.kelvin_at_hour(2.0), 2900);
        assert_eq!(sched.kelvin_at_hour(13.0), 6500);
        let dawn = sched.kelvin_at_hour(7.0);
        assert!((dawn as i32 - 4700).abs() <= 5, "dawn midpoint={dawn}");
        let dusk = sched.kelvin_at_hour(19.0);
        assert!((dusk as i32 - 4700).abs() <= 5, "dusk midpoint={dusk}");
        assert_eq!(sched.kelvin_at_hour(23.0), 2900);
    }

    #[test]
    fn linked_brightness_sync_scales_monitors_proportionally_and_coalesces_writes() {
        let monitors = vec![
            PhysicalMonitorInfo {
                id: "mon-a".into(),
                device_name: r"\\.\DISPLAY1".into(),
                description: "LG UltraGear 4K".into(),
                physical_index: 0,
                primary: true,
                ddcci_supported: true,
                brightness: 80,
                min_brightness: 0,
                max_brightness: 100,
                contrast: Some(70),
                current_input: Some(MonitorInputSource::DisplayPort1),
                bounds: (0, 0, 3840, 2160),
            },
            PhysicalMonitorInfo {
                id: "mon-b".into(),
                device_name: r"\\.\DISPLAY2".into(),
                description: "Dell UltraSharp".into(),
                physical_index: 0,
                primary: false,
                ddcci_supported: true,
                brightness: 40,
                min_brightness: 0,
                max_brightness: 100,
                contrast: Some(65),
                current_input: Some(MonitorInputSource::UsbC),
                bounds: (3840, 0, 6400, 1440),
            },
        ];

        let mut link = LinkedBrightnessSync::default();
        link.set_enabled(true, &monitors);
        // Dragging mon-a from 80 -> 40 halves mon-b from 40 -> 20!
        let targets = link.compute_targets(&monitors, "mon-a", 40);
        assert_eq!(targets, vec![("mon-a".into(), 40), ("mon-b".into(), 20)]);

        // Coalescing a 60fps slider drag collapses 100 ops into 2 writes (one per monitor/VCP).
        let mut burst = Vec::new();
        for p in 1..=50u8 {
            burst.push(DdcWriteOp::Brightness {
                monitor_id: "mon-a".into(),
                percent: p,
            });
            burst.push(DdcWriteOp::Brightness {
                monitor_id: "mon-b".into(),
                percent: p / 2,
            });
        }
        burst.push(DdcWriteOp::InputSource {
            monitor_id: "mon-a".into(),
            vcp_code: MonitorInputSource::Hdmi1.vcp_code(),
        });
        let coalesced = coalesce_ddc_writes(&burst);
        assert_eq!(coalesced.len(), 3);
        assert!(coalesced.contains(&DdcWriteOp::Brightness {
            monitor_id: "mon-a".into(),
            percent: 50,
        }));
        assert!(coalesced.contains(&DdcWriteOp::Brightness {
            monitor_id: "mon-b".into(),
            percent: 25,
        }));
    }

    #[test]
    fn live_ddcci_and_gamma_safe_read_only_probe() {
        let monitors = probe_physical_monitors();
        assert!(
            !monitors.is_empty(),
            "at least one display monitor must enumerate"
        );
        for m in &monitors {
            assert!(!m.id.is_empty());
            assert!(m.brightness <= 100);
        }
        // Safe read-only gamma capture never modifies user display output.
        if let Some(ramp) = capture_gamma_ramp(None) {
            assert!(ramp.red[255] >= ramp.red[0]);
        }
    }

    #[test]
    fn monitor_studio_layout_fits_all_9_viewports() {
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
            let layout = MonitorStudioLayout::compute(&m, m.viewport_w * 0.7, 3);
            assert!(m.is_non_overlapping(layout.panel), "{w}x{h}@{dpi}");
            assert!(layout.header_bar.y + layout.header_bar.h <= layout.monitors_area.y + 0.01);
            assert!(
                layout.monitors_area.y + layout.monitors_area.h <= layout.night_shift_card.y + 0.01
            );
        }
    }
}
