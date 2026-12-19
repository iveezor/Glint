//! Feature #7: All 8 Flagship Net-New Interactive Pro Live Widgets (zero duplication
//! with Glint's existing 24 core widgets in `widget_art::NAMES`):
//!
//! 1. [`WeatherRadarWidget`]: Open-Meteo JSON parser + WinHTTP TLS client (zero API key)
//!    + Fritsch–Carlson monotone cubic hourly temperature spline + UV & rain probability.
//! 2. [`GpuTelemetryWidget`]: Real DXGI `IDXGIFactory4` / `IDXGIAdapter3::QueryVideoMemoryInfo`
//!    live VRAM usage + adapter name + dynamic `nvml.dll` optional load (`LoadLibraryExW` +
//!    `GetProcAddress`) for GPU °C / core load / fan speed with graceful fallback.
//! 3. [`GithubPulseWidget`]: CI badge (`Passing`/`Failing`/`Pending`), 7×12 contribution
//!    heatmap matrix parser, open PR count, and safe 1-click HTTPS URL launcher.
//! 4. [`CloudAgendaWidget`]: Upcoming meetings with time-until badge, ICS `VEVENT` parser,
//!    and 1-click validated `Join` URL launcher.
//! 5. [`StickyNoteWidget`]: Interactive clickable Markdown checklist & freeform note
//!    persisted atomically to `%LOCALAPPDATA%\Glint\notes\sticky.md` (warm-amber Nightfall).
//! 6. [`NetworkNvmeWidget`]: Real Win32 `GetIfTable2` delta `↓ / ↑ Mbps` live throughput
//!    spline + multi-drive fixed-disk free space (`GetDiskFreeSpaceExW` across `A:..Z:`).
//! 7. [`WorldClocksScrubberWidget`]: User-configurable IANA/UTC cities + interactive
//!    `-12h..+12h` drag-scrubber comparing meeting times and work-hour overlaps live.
//! 8. [`FocusStreakWidget`]: Weekly deep-work consistency radial ring & streak counter
//!    synced with Focus sessions and atomically persisted.

use crate::{shell, suite::widgets_v2::engine_v2::write_atomic_bytes, theme_studio::ThemeTokens};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    ffi::c_void,
    fs, io,
    path::{Path, PathBuf},
    ptr,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows::{
    core::{s, w, Interface, HSTRING, PCWSTR},
    Win32::{
        Foundation::{FreeLibrary, HMODULE, NO_ERROR},
        Graphics::Dxgi::{
            CreateDXGIFactory1, IDXGIAdapter3, IDXGIFactory4, DXGI_ADAPTER_FLAG_SOFTWARE,
            DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL,
            DXGI_QUERY_VIDEO_MEMORY_INFO,
        },
        NetworkManagement::{
            IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2},
            Ndis::IfOperStatusUp,
        },
        Networking::WinHttp::{
            WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
            WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
            WinHttpSetOption, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            WINHTTP_DISABLE_AUTHENTICATION, WINHTTP_DISABLE_COOKIES, WINHTTP_DISABLE_REDIRECTS,
            WINHTTP_FLAG_REFRESH, WINHTTP_FLAG_SECURE, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2,
            WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3, WINHTTP_OPTION_DISABLE_FEATURE,
            WINHTTP_OPTION_SECURE_PROTOCOLS, WINHTTP_QUERY_CONTENT_LENGTH,
            WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_FLAG_NUMBER64, WINHTTP_QUERY_STATUS_CODE,
        },
        Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives},
        System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32},
    },
};

const DRIVE_FIXED_TYPE: u32 = 3;
const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
const MAX_HTTP_BODY_BYTES: usize = 256 * 1024;
const STICKY_NOTE_REL_PATH: &str = "notes\\sticky.md";
const FOCUS_STREAK_FILE: &str = "focus-streak.json";

// ============================================================================
// Shared Fritsch–Carlson Monotone Cubic Hermite Spline
// ============================================================================

/// Direct2D-ready cubic Bézier segment derived from Fritsch–Carlson tangents.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CubicBezierSegment {
    pub p0: (f32, f32),
    pub cp1: (f32, f32),
    pub cp2: (f32, f32),
    pub p3: (f32, f32),
}

/// Pure-Rust Fritsch–Carlson monotone cubic Hermite spline (zero overshoot on monotone spans).
#[derive(Clone, Debug, PartialEq)]
pub struct FritschCarlsonSpline {
    xs: Vec<f32>,
    ys: Vec<f32>,
    tangents: Vec<f32>,
}

impl FritschCarlsonSpline {
    /// Fits a monotone cubic Hermite spline to strictly increasing-x `(x, y)` knots.
    pub fn fit(points: &[(f32, f32)]) -> Option<Self> {
        if points.len() < 2 {
            return None;
        }
        let mut clean: Vec<(f32, f32)> = points
            .iter()
            .copied()
            .filter(|(x, y)| x.is_finite() && y.is_finite())
            .collect();
        if clean.len() < 2 {
            return None;
        }
        clean.sort_by(|a, b| a.0.total_cmp(&b.0));
        // Deduplicate nearly-identical x coordinates to preserve strict monotonicity.
        let mut xs: Vec<f32> = Vec::with_capacity(clean.len());
        let mut ys: Vec<f32> = Vec::with_capacity(clean.len());
        for (x, y) in clean {
            if let Some(&last_x) = xs.last() {
                if (x - last_x).abs() <= 1e-4 {
                    if let Some(last_y) = ys.last_mut() {
                        *last_y = y;
                    }
                    continue;
                }
            }
            xs.push(x);
            ys.push(y);
        }
        let n = xs.len();
        if n < 2 {
            return None;
        }

        let mut d = vec![0.0f32; n - 1];
        for i in 0..n - 1 {
            let dx = xs[i + 1] - xs[i];
            d[i] = if dx.abs() > 1e-5 {
                (ys[i + 1] - ys[i]) / dx
            } else {
                0.0
            };
        }

        let mut m = vec![0.0f32; n];
        m[0] = d[0];
        m[n - 1] = d[n - 2];
        for i in 1..n - 1 {
            if d[i - 1] * d[i] <= 0.0 {
                m[i] = 0.0;
            } else {
                // Weighted harmonic mean for non-uniform knot spacing (Fritsch–Butland).
                let h0 = xs[i] - xs[i - 1];
                let h1 = xs[i + 1] - xs[i];
                let w1 = 2.0 * h1 + h0;
                let w2 = h1 + 2.0 * h0;
                m[i] = (w1 + w2) / (w1 / d[i - 1] + w2 / d[i]);
            }
        }

        for i in 0..n - 1 {
            let di = d[i];
            if di.abs() < 1e-6 {
                m[i] = 0.0;
                m[i + 1] = 0.0;
            } else {
                let alpha = m[i] / di;
                let beta = m[i + 1] / di;
                let r2 = alpha * alpha + beta * beta;
                if r2 > 9.0 {
                    let tau = 3.0 / r2.sqrt();
                    m[i] = tau * alpha * di;
                    m[i + 1] = tau * beta * di;
                }
            }
        }

        Some(Self {
            xs,
            ys,
            tangents: m,
        })
    }

    pub fn domain(&self) -> (f32, f32) {
        let first = self.xs.first().copied().unwrap_or(0.0);
        let last = self.xs.last().copied().unwrap_or(first);
        (first, last)
    }

    /// Evaluates the Hermite cubic at `x` (clamped to knot domain).
    pub fn eval(&self, x: f32) -> f32 {
        let n = self.xs.len();
        if x <= self.xs[0] {
            return self.ys[0];
        }
        if x >= self.xs[n - 1] {
            return self.ys[n - 1];
        }
        let idx = match self.xs.binary_search_by(|k| k.total_cmp(&x)) {
            Ok(i) => return self.ys[i],
            Err(ins) => ins.saturating_sub(1).min(n - 2),
        };
        let y0 = self.ys[idx];
        let y1 = self.ys[idx + 1];
        if (y1 - y0).abs() <= f32::EPSILON {
            return y0;
        }
        let h = (self.xs[idx + 1] - self.xs[idx]).max(1e-6);
        let t = ((x - self.xs[idx]) / h).clamp(0.0, 1.0);
        let t2 = t * t;
        let t3 = t2 * t;
        let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
        let h10 = t3 - 2.0 * t2 + t;
        let h01 = -2.0 * t3 + 3.0 * t2;
        let h11 = t3 - t2;
        let val =
            h00 * y0 + h10 * h * self.tangents[idx] + h01 * y1 + h11 * h * self.tangents[idx + 1];
        val.clamp(y0.min(y1), y0.max(y1))
    }

    /// Samples `samples` uniformly spaced points across the full knot domain.
    pub fn sample_uniform(&self, samples: usize) -> Vec<(f32, f32)> {
        let count = samples.max(2);
        let (x0, x1) = self.domain();
        let span = x1 - x0;
        (0..count)
            .map(|i| {
                let x = x0 + span * (i as f32 / (count - 1) as f32);
                (x, self.eval(x))
            })
            .collect()
    }

    /// Exports exact Direct2D cubic Bézier segments matching `paint.rs::curve_sparkline`.
    pub fn bezier_segments(&self) -> Vec<CubicBezierSegment> {
        let mut out = Vec::with_capacity(self.xs.len().saturating_sub(1));
        for i in 0..self.xs.len().saturating_sub(1) {
            let dx = self.xs[i + 1] - self.xs[i];
            out.push(CubicBezierSegment {
                p0: (self.xs[i], self.ys[i]),
                cp1: (
                    self.xs[i] + dx / 3.0,
                    self.ys[i] + self.tangents[i] * dx / 3.0,
                ),
                cp2: (
                    self.xs[i + 1] - dx / 3.0,
                    self.ys[i + 1] - self.tangents[i + 1] * dx / 3.0,
                ),
                p3: (self.xs[i + 1], self.ys[i + 1]),
            });
        }
        out
    }
}

// ============================================================================
// RAII WinHTTP Helper (TLS 1.2/1.3, Zero Cookies, Strict Caps)
// ============================================================================

struct WinHttpHandle(*mut c_void);

impl WinHttpHandle {
    fn open(raw: *mut c_void) -> Option<Self> {
        (!raw.is_null()).then_some(Self(raw))
    }
}

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

/// Performs a secure HTTPS GET request via WinHTTP with strict size and timeout limits.
pub(crate) fn winhttp_https_get(
    host: &str,
    path_and_query: &str,
    extra_headers: Option<&str>,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if host.is_empty() || host.contains('/') || host.contains('\\') || host.contains(' ') {
        return Err("invalid HTTPS host".into());
    }
    if !path_and_query.starts_with('/') {
        return Err("HTTPS path must start with '/'".into());
    }
    let cap = max_bytes.clamp(1024, MAX_HTTP_BODY_BYTES);
    unsafe {
        let session = WinHttpHandle::open(WinHttpOpen(
            w!("GlintWidgets/1.0"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))
        .ok_or_else(|| "WinHttpOpen failed".to_owned())?;

        let protocols = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
        if WinHttpSetOption(
            Some(session.0),
            WINHTTP_OPTION_SECURE_PROTOCOLS,
            Some(&protocols.to_ne_bytes()),
        )
        .is_err()
        {
            let tls12 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2;
            WinHttpSetOption(
                Some(session.0),
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                Some(&tls12.to_ne_bytes()),
            )
            .map_err(|e| format!("failed to configure TLS 1.2: {e}"))?;
        }

        WinHttpSetTimeouts(session.0, 5_000, 6_000, 6_000, 10_000)
            .map_err(|e| format!("WinHttpSetTimeouts failed: {e}"))?;

        let host_w = HSTRING::from(host);
        let conn = WinHttpHandle::open(WinHttpConnect(session.0, &host_w, 443, 0))
            .ok_or_else(|| format!("WinHttpConnect failed for {host}"))?;

        let path_w = HSTRING::from(path_and_query);
        let req = WinHttpHandle::open(WinHttpOpenRequest(
            conn.0,
            w!("GET"),
            &path_w,
            PCWSTR::null(),
            PCWSTR::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE | WINHTTP_FLAG_REFRESH,
        ))
        .ok_or_else(|| "WinHttpOpenRequest failed".to_owned())?;

        let disable =
            WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_AUTHENTICATION;
        WinHttpSetOption(
            Some(req.0),
            WINHTTP_OPTION_DISABLE_FEATURE,
            Some(&disable.to_ne_bytes()),
        )
        .map_err(|e| format!("WinHttpSetOption failed: {e}"))?;

        let headers_utf16: Option<Vec<u16>> = extra_headers.map(|s| s.encode_utf16().collect());
        let header_slice = headers_utf16.as_deref();
        WinHttpSendRequest(req.0, header_slice, None, 0, 0, 0)
            .map_err(|e| format!("WinHttpSendRequest failed: {e}"))?;
        WinHttpReceiveResponse(req.0, ptr::null_mut())
            .map_err(|e| format!("WinHttpReceiveResponse failed: {e}"))?;

        let mut status = 0u32;
        let mut status_len = size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(ptr::addr_of_mut!(status).cast()),
            &mut status_len,
            ptr::null_mut(),
        )
        .map_err(|e| format!("WinHttpQueryHeaders status failed: {e}"))?;
        if status != 200 {
            return Err(format!("HTTP {status} from {host}"));
        }

        let mut content_len = 0u64;
        let mut cl_size = size_of::<u64>() as u32;
        let initial_cap = if WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER64,
            PCWSTR::null(),
            Some(ptr::addr_of_mut!(content_len).cast()),
            &mut cl_size,
            ptr::null_mut(),
        )
        .is_ok()
        {
            if content_len as usize > cap {
                return Err(format!("HTTP payload exceeds cap ({content_len} > {cap})"));
            }
            (content_len as usize).min(64 * 1024)
        } else {
            16 * 1024
        };

        let start = Instant::now();
        let mut body = Vec::with_capacity(initial_cap);
        let mut chunk = [0u8; 16 * 1024];
        loop {
            let mut read = 0u32;
            WinHttpReadData(
                req.0,
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                &mut read,
            )
            .map_err(|e| format!("WinHttpReadData failed: {e}"))?;
            if read == 0 {
                return Ok(body);
            }
            if start.elapsed() > Duration::from_secs(20) || body.len() + read as usize > cap {
                return Err("HTTP response exceeded timeout or byte budget".into());
            }
            body.extend_from_slice(&chunk[..read as usize]);
        }
    }
}

// ============================================================================
// 1. WeatherRadarWidget (Open-Meteo Zero-Key + Fritsch-Carlson Spline)
// ============================================================================

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WeatherLocation {
    pub name: String,
    pub latitude: f64,
    pub longitude: f64,
}

impl Default for WeatherLocation {
    fn default() -> Self {
        Self {
            name: "Seattle".into(),
            latitude: 47.6062,
            longitude: -122.3321,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HourlyForecastPoint {
    pub iso_time: String,
    pub hour_label: String,
    pub temp_c: f32,
    pub rain_prob_pct: u8,
    pub uv_index: f32,
    pub weather_code: u16,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WeatherSnapshot {
    pub location: WeatherLocation,
    pub current_temp_c: f32,
    pub feels_like_c: f32,
    pub weather_code: u16,
    pub condition_label: String,
    pub uv_index_now: f32,
    pub uv_index_max: f32,
    pub rain_prob_now_pct: u8,
    pub rain_prob_peak_pct: u8,
    pub hourly: Vec<HourlyForecastPoint>,
    pub temperature_spline: Vec<(f32, f32)>,
    pub fetched_epoch_ms: u64,
}

#[derive(Deserialize)]
struct OpenMeteoPayload {
    current: Option<OpenMeteoCurrent>,
    hourly: Option<OpenMeteoHourly>,
}

#[derive(Deserialize)]
struct OpenMeteoCurrent {
    temperature_2m: Option<f32>,
    apparent_temperature: Option<f32>,
    weather_code: Option<u16>,
    precipitation_probability: Option<f32>,
    uv_index: Option<f32>,
}

#[derive(Deserialize)]
struct OpenMeteoHourly {
    #[serde(default)]
    time: Vec<String>,
    #[serde(default)]
    temperature_2m: Vec<f32>,
    #[serde(default)]
    precipitation_probability: Vec<f32>,
    #[serde(default)]
    uv_index: Vec<f32>,
    #[serde(default)]
    weather_code: Vec<u16>,
}

/// Interactive Weather Radar & Hourly Temperature Curve widget (#7.1).
#[derive(Clone, Debug, Default)]
pub struct WeatherRadarWidget {
    pub location: WeatherLocation,
    pub use_fahrenheit: bool,
    pub snapshot: Option<WeatherSnapshot>,
    pub last_error: Option<String>,
}

impl WeatherRadarWidget {
    pub fn open_meteo_query_path(loc: &WeatherLocation) -> String {
        let lat = loc.latitude.clamp(-90.0, 90.0);
        let lon = loc.longitude.clamp(-180.0, 180.0);
        format!(
            "/v1/forecast?latitude={lat:.4}&longitude={lon:.4}&current=temperature_2m,apparent_temperature,weather_code,precipitation_probability,uv_index&hourly=temperature_2m,precipitation_probability,uv_index,weather_code&forecast_days=2&timezone=auto"
        )
    }

    pub fn wmo_condition_label(code: u16) -> &'static str {
        match code {
            0 => "Clear Sky",
            1 | 2 => "Partly Cloudy",
            3 => "Overcast",
            45 | 48 => "Fog",
            51 | 53 | 55 | 56 | 57 => "Drizzle",
            61 | 63 | 65 | 66 | 67 => "Rain",
            71 | 73 | 75 | 77 => "Snow",
            80..=82 => "Rain Showers",
            85 | 86 => "Snow Showers",
            95 | 96 | 99 => "Thunderstorm",
            _ => "Fair",
        }
    }

    /// Parses an Open-Meteo `/v1/forecast` JSON response and builds its monotone cubic spline.
    pub fn parse_open_meteo_json(
        json: &str,
        location: WeatherLocation,
    ) -> Result<WeatherSnapshot, String> {
        let parsed: OpenMeteoPayload =
            serde_json::from_str(json).map_err(|e| format!("invalid Open-Meteo JSON: {e}"))?;
        let hourly_raw = parsed
            .hourly
            .ok_or_else(|| "Open-Meteo payload missing `hourly` block".to_owned())?;
        let count = hourly_raw
            .time
            .len()
            .min(hourly_raw.temperature_2m.len())
            .min(24);
        if count == 0 {
            return Err("Open-Meteo payload contains zero hourly forecast points".into());
        }

        let mut hourly = Vec::with_capacity(count);
        let mut knots = Vec::with_capacity(count);
        let mut uv_max = 0.0f32;
        let mut rain_peak = 0u8;

        for i in 0..count {
            let iso = hourly_raw.time[i].clone();
            let hour_label = iso
                .split('T')
                .nth(1)
                .map(|s| s.chars().take(5).collect::<String>())
                .unwrap_or_else(|| format!("{i:02}:00"));
            let temp_c = hourly_raw.temperature_2m[i];
            let rain = hourly_raw
                .precipitation_probability
                .get(i)
                .copied()
                .unwrap_or(0.0)
                .clamp(0.0, 100.0)
                .round() as u8;
            let uv = hourly_raw
                .uv_index
                .get(i)
                .copied()
                .unwrap_or(0.0)
                .clamp(0.0, 16.0);
            let wcode = hourly_raw.weather_code.get(i).copied().unwrap_or(0);
            uv_max = uv_max.max(uv);
            rain_peak = rain_peak.max(rain);
            knots.push((i as f32, temp_c));
            hourly.push(HourlyForecastPoint {
                iso_time: iso,
                hour_label,
                temp_c,
                rain_prob_pct: rain,
                uv_index: uv,
                weather_code: wcode,
            });
        }

        let spline_pts = FritschCarlsonSpline::fit(&knots)
            .map(|sp| sp.sample_uniform((count * 3).clamp(12, 72)))
            .unwrap_or(knots);

        let cur = parsed.current;
        let current_temp_c = cur
            .as_ref()
            .and_then(|c| c.temperature_2m)
            .unwrap_or(hourly[0].temp_c);
        let feels_like_c = cur
            .as_ref()
            .and_then(|c| c.apparent_temperature)
            .unwrap_or(current_temp_c);
        let weather_code = cur
            .as_ref()
            .and_then(|c| c.weather_code)
            .unwrap_or(hourly[0].weather_code);
        let rain_prob_now_pct = cur
            .as_ref()
            .and_then(|c| c.precipitation_probability)
            .map(|p| p.clamp(0.0, 100.0).round() as u8)
            .unwrap_or(hourly[0].rain_prob_pct);
        let uv_index_now = cur
            .as_ref()
            .and_then(|c| c.uv_index)
            .unwrap_or(hourly[0].uv_index)
            .clamp(0.0, 16.0);

        Ok(WeatherSnapshot {
            location,
            current_temp_c,
            feels_like_c,
            weather_code,
            condition_label: Self::wmo_condition_label(weather_code).to_owned(),
            uv_index_now,
            uv_index_max: uv_max,
            rain_prob_now_pct,
            rain_prob_peak_pct: rain_peak,
            hourly,
            temperature_spline: spline_pts,
            fetched_epoch_ms: now_epoch_ms(),
        })
    }

    /// Fetches live forecast from `api.open-meteo.com` via WinHTTP (zero API key).
    pub fn refresh_live(&mut self) -> Result<&WeatherSnapshot, String> {
        let path = Self::open_meteo_query_path(&self.location);
        let raw = winhttp_https_get("api.open-meteo.com", &path, None, MAX_HTTP_BODY_BYTES)?;
        let text =
            String::from_utf8(raw).map_err(|e| format!("non-UTF-8 Open-Meteo response: {e}"))?;
        match Self::parse_open_meteo_json(&text, self.location.clone()) {
            Ok(snap) => {
                self.last_error = None;
                self.snapshot = Some(snap);
                self.snapshot
                    .as_ref()
                    .ok_or_else(|| "snapshot missing after update".to_owned())
            }
            Err(err) => {
                self.last_error = Some(err.clone());
                Err(err)
            }
        }
    }

    pub fn format_temp(&self, temp_c: f32) -> String {
        if self.use_fahrenheit {
            format!("{:.0}°F", temp_c * 1.8 + 32.0)
        } else {
            format!("{:.0}°C", temp_c)
        }
    }
}

// ============================================================================
// 2. GpuTelemetryWidget (Real DXGI IDXGIAdapter3 + Optional Dynamic nvml.dll)
// ============================================================================

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GpuTelemetrySnapshot {
    pub adapter_name: String,
    pub vendor_id: u32,
    pub dedicated_vram_used_bytes: u64,
    pub dedicated_vram_budget_bytes: u64,
    pub dedicated_vram_total_bytes: u64,
    pub shared_vram_used_bytes: u64,
    pub vram_usage_ratio: f32,
    pub is_software_adapter: bool,
    pub gpu_load_pct: Option<u8>,
    pub mem_controller_load_pct: Option<u8>,
    pub temp_c: Option<f32>,
    pub fan_pct: Option<u8>,
    pub fan_rpm: Option<u32>,
    pub nvml_active: bool,
    pub sampled_epoch_ms: u64,
}

impl GpuTelemetrySnapshot {
    pub fn vram_summary(&self) -> String {
        let used_gb = self.dedicated_vram_used_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
        let denom = self
            .dedicated_vram_total_bytes
            .max(self.dedicated_vram_budget_bytes) as f64
            / (1024.0 * 1024.0 * 1024.0);
        format!("{used_gb:.1} / {denom:.1} GB")
    }
}

struct DynamicLib(HMODULE);

impl DynamicLib {
    fn load_system(name: PCWSTR) -> Option<Self> {
        unsafe {
            LoadLibraryExW(name, None, LOAD_LIBRARY_SEARCH_SYSTEM32)
                .ok()
                .map(Self)
        }
    }

    unsafe fn symbol(&self, name: windows::core::PCSTR) -> Option<*const c_void> {
        GetProcAddress(self.0, name).map(|f| f as *const c_void)
    }
}

impl Drop for DynamicLib {
    fn drop(&mut self) {
        unsafe {
            let _ = FreeLibrary(self.0);
        }
    }
}

#[repr(C)]
#[derive(Default)]
struct NvmlUtilization {
    gpu: u32,
    memory: u32,
}

#[repr(C)]
struct NvmlFanSpeedInfo {
    version: u32,
    fan: u32,
    speed: u32,
}

type NvmlInitFn = unsafe extern "C" fn() -> u32;
type NvmlShutdownFn = unsafe extern "C" fn() -> u32;
type NvmlGetHandleFn = unsafe extern "C" fn(u32, *mut *mut c_void) -> u32;
type NvmlGetUtilFn = unsafe extern "C" fn(*mut c_void, *mut NvmlUtilization) -> u32;
type NvmlGetTempFn = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> u32;
type NvmlGetFanPctFn = unsafe extern "C" fn(*mut c_void, *mut u32) -> u32;
type NvmlGetFanRpmFn = unsafe extern "C" fn(*mut c_void, *mut NvmlFanSpeedInfo) -> u32;

struct NvmlSessionGuard {
    shutdown: NvmlShutdownFn,
}

impl Drop for NvmlSessionGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.shutdown)();
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct NvmlReadings {
    gpu_load_pct: Option<u8>,
    mem_load_pct: Option<u8>,
    temp_c: Option<f32>,
    fan_pct: Option<u8>,
    fan_rpm: Option<u32>,
}

/// Optional dynamic `nvml.dll` telemetry probe (NVIDIA GPUs); returns `None` cleanly on AMD/Intel/VMs.
fn probe_nvml_optional() -> Option<NvmlReadings> {
    let lib = DynamicLib::load_system(w!("nvml.dll"))?;
    unsafe {
        let init_ptr = lib.symbol(s!("nvmlInit_v2"))?;
        let shutdown_ptr = lib.symbol(s!("nvmlShutdown"))?;
        let handle_ptr = lib.symbol(s!("nvmlDeviceGetHandleByIndex_v2"))?;

        let nvml_init: NvmlInitFn = std::mem::transmute(init_ptr);
        let nvml_shutdown: NvmlShutdownFn = std::mem::transmute(shutdown_ptr);
        let nvml_get_handle: NvmlGetHandleFn = std::mem::transmute(handle_ptr);

        if nvml_init() != 0 {
            return None;
        }
        let _guard = NvmlSessionGuard {
            shutdown: nvml_shutdown,
        };

        let mut device: *mut c_void = ptr::null_mut();
        if nvml_get_handle(0, &mut device) != 0 || device.is_null() {
            return None;
        }

        let mut readings = NvmlReadings::default();

        if let Some(util_ptr) = lib.symbol(s!("nvmlDeviceGetUtilizationRates")) {
            let f: NvmlGetUtilFn = std::mem::transmute(util_ptr);
            let mut util = NvmlUtilization::default();
            if f(device, &mut util) == 0 {
                readings.gpu_load_pct = Some(util.gpu.min(100) as u8);
                readings.mem_load_pct = Some(util.memory.min(100) as u8);
            }
        }
        if let Some(temp_ptr) = lib.symbol(s!("nvmlDeviceGetTemperature")) {
            let f: NvmlGetTempFn = std::mem::transmute(temp_ptr);
            let mut temp = 0u32;
            // NVML_TEMPERATURE_GPU == 0
            if f(device, 0, &mut temp) == 0 && temp < 150 {
                readings.temp_c = Some(temp as f32);
            }
        }
        if let Some(fan_ptr) = lib.symbol(s!("nvmlDeviceGetFanSpeed")) {
            let f: NvmlGetFanPctFn = std::mem::transmute(fan_ptr);
            let mut pct = 0u32;
            if f(device, &mut pct) == 0 && pct <= 100 {
                readings.fan_pct = Some(pct as u8);
            }
        }
        if let Some(rpm_ptr) = lib.symbol(s!("nvmlDeviceGetFanSpeedRPM")) {
            let f: NvmlGetFanRpmFn = std::mem::transmute(rpm_ptr);
            // NVML_STRUCT_VERSION(nvmlFanSpeedInfo_t, 1) == (size | (1 << 24))
            let mut info = NvmlFanSpeedInfo {
                version: (size_of::<NvmlFanSpeedInfo>() as u32) | (1 << 24),
                fan: 0,
                speed: 0,
            };
            if f(device, &mut info) == 0 && info.speed < 25_000 {
                readings.fan_rpm = Some(info.speed);
            }
        }

        Some(readings)
    }
}

/// Real DXGI `IDXGIFactory4` / `IDXGIAdapter3::QueryVideoMemoryInfo` probe + optional NVML enrichment.
pub fn probe_gpu_telemetry_live() -> Result<GpuTelemetrySnapshot, String> {
    let factory: IDXGIFactory4 =
        unsafe { CreateDXGIFactory1() }.map_err(|e| format!("CreateDXGIFactory1 failed: {e}"))?;

    let mut best_hw: Option<(u64, GpuTelemetrySnapshot)> = None;
    let mut fallback_sw: Option<GpuTelemetrySnapshot> = None;

    for idx in 0..16u32 {
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(idx) }) else {
            break;
        };
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        let is_software = (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0;
        let name_end = desc
            .Description
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(desc.Description.len());
        let adapter_name = String::from_utf16_lossy(&desc.Description[..name_end])
            .trim()
            .to_owned();

        let (local_used, local_budget, shared_used) = match adapter.cast::<IDXGIAdapter3>() {
            Ok(adapter3) => {
                let mut local = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                let mut non_local = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                let _ = unsafe {
                    adapter3.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut local)
                };
                let _ = unsafe {
                    adapter3.QueryVideoMemoryInfo(
                        0,
                        DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL,
                        &mut non_local,
                    )
                };
                (local.CurrentUsage, local.Budget, non_local.CurrentUsage)
            }
            Err(_) => (0, desc.DedicatedVideoMemory as u64, 0),
        };

        let total = desc.DedicatedVideoMemory as u64;
        let denom = local_budget.max(total).max(1);
        let ratio = (local_used as f64 / denom as f64).clamp(0.0, 1.0) as f32;

        let snap = GpuTelemetrySnapshot {
            adapter_name,
            vendor_id: desc.VendorId,
            dedicated_vram_used_bytes: local_used,
            dedicated_vram_budget_bytes: local_budget,
            dedicated_vram_total_bytes: total,
            shared_vram_used_bytes: shared_used,
            vram_usage_ratio: ratio,
            is_software_adapter: is_software,
            gpu_load_pct: None,
            mem_controller_load_pct: None,
            temp_c: None,
            fan_pct: None,
            fan_rpm: None,
            nvml_active: false,
            sampled_epoch_ms: now_epoch_ms(),
        };

        if is_software {
            if fallback_sw.is_none() {
                fallback_sw = Some(snap);
            }
        } else {
            let score = total.max(local_budget);
            if best_hw.as_ref().is_none_or(|(best_s, _)| score > *best_s) {
                best_hw = Some((score, snap));
            }
        }
    }

    let mut chosen = best_hw
        .map(|(_, s)| s)
        .or(fallback_sw)
        .ok_or_else(|| "no DXGI graphics adapter enumerated".to_owned())?;

    // Optional NVML enrichment (never fails DXGI telemetry on non-NVIDIA hardware).
    if let Some(nvml) = probe_nvml_optional() {
        chosen.gpu_load_pct = nvml.gpu_load_pct;
        chosen.mem_controller_load_pct = nvml.mem_load_pct;
        chosen.temp_c = nvml.temp_c;
        chosen.fan_pct = nvml.fan_pct;
        chosen.fan_rpm = nvml.fan_rpm;
        chosen.nvml_active = true;
    }

    Ok(chosen)
}

/// Interactive Pro GPU / VRAM / Temp Telemetry widget (#7.2).
#[derive(Clone, Debug, Default)]
pub struct GpuTelemetryWidget {
    pub latest: Option<GpuTelemetrySnapshot>,
    pub vram_history: VecDeque<f32>,
    pub last_error: Option<String>,
}

impl GpuTelemetryWidget {
    pub fn refresh_live(&mut self) -> Result<&GpuTelemetrySnapshot, String> {
        match probe_gpu_telemetry_live() {
            Ok(snap) => {
                self.vram_history.push_back(snap.vram_usage_ratio);
                while self.vram_history.len() > 24 {
                    self.vram_history.pop_front();
                }
                self.last_error = None;
                self.latest = Some(snap);
                self.latest
                    .as_ref()
                    .ok_or_else(|| "GPU snapshot missing".to_owned())
            }
            Err(err) => {
                self.last_error = Some(err.clone());
                Err(err)
            }
        }
    }
}

// ============================================================================
// 3. GithubPulseWidget (CI Badge, 7x12 Heatmap Matrix, Open PRs & Launcher)
// ============================================================================

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CiStatus {
    Passing,
    Failing,
    Pending,
    #[default]
    Unknown,
}

impl CiStatus {
    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::Passing => "CI Passing",
            Self::Failing => "CI Failing",
            Self::Pending => "CI Running",
            Self::Unknown => "CI Unknown",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubPulseSnapshot {
    pub owner: String,
    pub repo: String,
    pub ci_status: CiStatus,
    pub workflow_name: String,
    pub open_prs: u32,
    pub heatmap: [[u8; 12]; 7],
    pub total_contributions_84d: u32,
    pub repo_url: String,
    pub actions_url: String,
    pub pulls_url: String,
}

impl Default for GithubPulseSnapshot {
    fn default() -> Self {
        Self::for_repo("iveezor", "Glint")
    }
}

impl GithubPulseSnapshot {
    pub fn for_repo(owner: &str, repo: &str) -> Self {
        let clean_owner = sanitize_github_ident(owner);
        let clean_repo = sanitize_github_ident(repo);
        let base = format!("https://github.com/{clean_owner}/{clean_repo}");
        Self {
            owner: clean_owner,
            repo: clean_repo,
            ci_status: CiStatus::Unknown,
            workflow_name: String::new(),
            open_prs: 0,
            heatmap: [[0; 12]; 7],
            total_contributions_84d: 0,
            actions_url: format!("{base}/actions"),
            pulls_url: format!("{base}/pulls"),
            repo_url: base,
        }
    }
}

#[derive(Deserialize)]
struct GhWorkflowRuns {
    #[serde(default)]
    workflow_runs: Vec<GhWorkflowRun>,
}

#[derive(Deserialize)]
struct GhWorkflowRun {
    #[serde(default)]
    name: String,
    #[serde(default)]
    status: String,
    conclusion: Option<String>,
}

#[derive(Deserialize)]
struct GhHeatmapPayload {
    #[serde(default)]
    weeks: Vec<GhHeatmapWeek>,
    #[serde(default)]
    counts: Vec<u32>,
}

#[derive(Deserialize)]
struct GhHeatmapWeek {
    #[serde(default)]
    contribution_days: Vec<GhHeatmapDay>,
}

#[derive(Deserialize)]
struct GhHeatmapDay {
    #[serde(default)]
    contribution_count: u32,
}

/// Interactive GitHub & CI/CD Pulse widget (#7.3).
#[derive(Clone, Debug, Default)]
pub struct GithubPulseWidget {
    pub snapshot: GithubPulseSnapshot,
}

impl GithubPulseWidget {
    pub fn new(owner: &str, repo: &str) -> Self {
        Self {
            snapshot: GithubPulseSnapshot::for_repo(owner, repo),
        }
    }

    /// Parses GitHub Actions `/actions/runs` JSON into a `(CiStatus, workflow_name)` badge.
    pub fn parse_workflow_runs_json(json: &str) -> Result<(CiStatus, String), String> {
        let parsed: GhWorkflowRuns =
            serde_json::from_str(json).map_err(|e| format!("invalid GitHub runs JSON: {e}"))?;
        let Some(run) = parsed.workflow_runs.first() else {
            return Ok((CiStatus::Unknown, String::new()));
        };
        let status = match (
            run.status.to_ascii_lowercase().as_str(),
            run.conclusion
                .as_deref()
                .map(str::to_ascii_lowercase)
                .as_deref(),
        ) {
            ("queued" | "in_progress" | "waiting" | "pending", _) => CiStatus::Pending,
            (_, Some("success")) => CiStatus::Passing,
            (_, Some("failure" | "timed_out" | "action_required" | "cancelled")) => {
                CiStatus::Failing
            }
            _ => CiStatus::Unknown,
        };
        Ok((status, run.name.clone()))
    }

    /// Parses GitHub `/pulls?state=open` JSON array and returns open PR count.
    pub fn parse_open_prs_json(json: &str) -> Result<u32, String> {
        let items: Vec<serde_json::Value> =
            serde_json::from_str(json).map_err(|e| format!("invalid GitHub PRs JSON: {e}"))?;
        Ok(items.len() as u32)
    }

    /// Parses either GitHub GraphQL `weeks[].contribution_days[]` or a flat daily `counts[]`
    /// array into a normalized `7x12` (row=weekday `0..7`, col=week `0..12`) intensity matrix (`0..=4`).
    pub fn parse_heatmap_matrix_json(json: &str) -> Result<([[u8; 12]; 7], u32), String> {
        let payload: GhHeatmapPayload =
            serde_json::from_str(json).map_err(|e| format!("invalid heatmap JSON: {e}"))?;
        let mut raw_grid = [[0u32; 12]; 7];
        let mut total = 0u32;
        let mut max_day = 0u32;

        if !payload.weeks.is_empty() {
            let start = payload.weeks.len().saturating_sub(12);
            for (col, week) in payload.weeks[start..].iter().enumerate().take(12) {
                for (row, day) in week.contribution_days.iter().enumerate().take(7) {
                    raw_grid[row][col] = day.contribution_count;
                    total = total.saturating_add(day.contribution_count);
                    max_day = max_day.max(day.contribution_count);
                }
            }
        } else if !payload.counts.is_empty() {
            let slice = if payload.counts.len() > 84 {
                &payload.counts[payload.counts.len() - 84..]
            } else {
                &payload.counts[..]
            };
            let offset = 84usize.saturating_sub(slice.len());
            for (idx, &count) in slice.iter().enumerate() {
                let slot = offset + idx;
                let col = slot / 7;
                let row = slot % 7;
                if col < 12 && row < 7 {
                    raw_grid[row][col] = count;
                    total = total.saturating_add(count);
                    max_day = max_day.max(count);
                }
            }
        } else {
            return Err("heatmap JSON must provide `weeks` or `counts`".into());
        }

        let mut levels = [[0u8; 12]; 7];
        for row in 0..7 {
            for col in 0..12 {
                let c = raw_grid[row][col];
                levels[row][col] = if c == 0 {
                    0
                } else if max_day <= 4 {
                    (c as u8).clamp(1, 4)
                } else {
                    let frac = c as f32 / max_day as f32;
                    if frac <= 0.25 {
                        1
                    } else if frac <= 0.50 {
                        2
                    } else if frac <= 0.75 {
                        3
                    } else {
                        4
                    }
                };
            }
        }
        Ok((levels, total))
    }

    pub fn apply_payloads(
        &mut self,
        runs_json: Option<&str>,
        prs_json: Option<&str>,
        heatmap_json: Option<&str>,
    ) -> Result<(), String> {
        if let Some(runs) = runs_json {
            let (status, workflow) = Self::parse_workflow_runs_json(runs)?;
            self.snapshot.ci_status = status;
            self.snapshot.workflow_name = workflow;
        }
        if let Some(prs) = prs_json {
            self.snapshot.open_prs = Self::parse_open_prs_json(prs)?;
        }
        if let Some(hm) = heatmap_json {
            let (matrix, total) = Self::parse_heatmap_matrix_json(hm)?;
            self.snapshot.heatmap = matrix;
            self.snapshot.total_contributions_84d = total;
        }
        Ok(())
    }

    /// Validates that `url` is a safe `https://github.com/...` URL before 1-click launch.
    pub fn validate_github_url(url: &str) -> Result<String, String> {
        let trimmed = url.trim();
        if !trimmed.starts_with("https://github.com/") {
            return Err("only https://github.com/ URLs are permitted".into());
        }
        if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err("URL contains invalid control or whitespace characters".into());
        }
        Ok(trimmed.to_owned())
    }

    pub fn launch_target(&self, target: &str) -> Result<bool, String> {
        let url = match target {
            "actions" => &self.snapshot.actions_url,
            "pulls" => &self.snapshot.pulls_url,
            _ => &self.snapshot.repo_url,
        };
        let valid = Self::validate_github_url(url)?;
        Ok(shell::launch(&valid))
    }
}

fn sanitize_github_ident(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .take(64)
        .collect()
}

// ============================================================================
// 4. CloudAgendaWidget (Upcoming Meetings, Time-Until Badge & 1-Click Join)
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgendaEvent {
    pub id: String,
    pub title: String,
    pub calendar_name: String,
    pub calendar_accent_argb: u32,
    pub start_epoch_secs: i64,
    pub end_epoch_secs: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgendaTimeBadge {
    pub label: String,
    pub in_progress: bool,
    pub urgent_imminent: bool,
}

/// Interactive Cloud Calendar Agenda widget (#7.4).
#[derive(Clone, Debug, Default)]
pub struct CloudAgendaWidget {
    pub events: Vec<AgendaEvent>,
}

impl CloudAgendaWidget {
    pub fn upsert_event(&mut self, event: AgendaEvent) {
        if let Some(slot) = self.events.iter_mut().find(|e| e.id == event.id) {
            *slot = event;
        } else {
            self.events.push(event);
        }
        self.events.sort_by_key(|e| e.start_epoch_secs);
    }

    /// Returns upcoming or currently-active meetings ordered chronologically.
    pub fn upcoming(&self, now_epoch_secs: i64, max_items: usize) -> Vec<&AgendaEvent> {
        self.events
            .iter()
            .filter(|e| e.end_epoch_secs > now_epoch_secs)
            .take(max_items)
            .collect()
    }

    pub fn time_until_badge(event: &AgendaEvent, now_epoch_secs: i64) -> AgendaTimeBadge {
        if now_epoch_secs >= event.start_epoch_secs && now_epoch_secs < event.end_epoch_secs {
            let left_mins = ((event.end_epoch_secs - now_epoch_secs) + 59) / 60;
            return AgendaTimeBadge {
                label: format!("Now · {left_mins}m left"),
                in_progress: true,
                urgent_imminent: true,
            };
        }
        let delta_secs = (event.start_epoch_secs - now_epoch_secs).max(0);
        let mins = (delta_secs + 59) / 60;
        if mins <= 1 {
            AgendaTimeBadge {
                label: "in 1m".into(),
                in_progress: false,
                urgent_imminent: true,
            }
        } else if mins < 60 {
            AgendaTimeBadge {
                label: format!("in {mins}m"),
                in_progress: false,
                urgent_imminent: mins <= 10,
            }
        } else if mins < 24 * 60 {
            let h = mins / 60;
            let rem = mins % 60;
            let label = if rem == 0 {
                format!("in {h}h")
            } else {
                format!("in {h}h {rem}m")
            };
            AgendaTimeBadge {
                label,
                in_progress: false,
                urgent_imminent: false,
            }
        } else {
            let days = mins / (24 * 60);
            AgendaTimeBadge {
                label: if days == 1 {
                    "Tomorrow".into()
                } else {
                    format!("in {days}d")
                },
                in_progress: false,
                urgent_imminent: false,
            }
        }
    }

    /// Validates an HTTPS meeting link before 1-click Join launch.
    pub fn validate_join_url(url: &str) -> Result<String, String> {
        let trimmed = url.trim();
        if !trimmed.starts_with("https://") {
            return Err("meeting Join URL must use https://".into());
        }
        if trimmed.len() > 1024 || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err("meeting Join URL is malformed".into());
        }
        Ok(trimmed.to_owned())
    }

    pub fn join_event(&self, event_id: &str, launch_live: bool) -> Result<String, String> {
        let event = self
            .events
            .iter()
            .find(|e| e.id == event_id)
            .ok_or_else(|| format!("meeting `{event_id}` not found"))?;
        let raw_url = event
            .join_url
            .as_deref()
            .ok_or_else(|| format!("meeting `{}` has no Join URL", event.title))?;
        let valid = Self::validate_join_url(raw_url)?;
        if launch_live && !shell::launch(&valid) {
            return Err(format!("failed to launch browser for {valid}"));
        }
        Ok(valid)
    }

    /// Parses basic RFC 5545 `.ics` `VEVENT` entries and extracts embedded meeting URLs.
    pub fn import_ics(&mut self, ics: &str, calendar_name: &str, accent_argb: u32) -> usize {
        let mut imported = 0usize;
        let mut in_event = false;
        let mut uid = String::new();
        let mut summary = String::new();
        let mut start: Option<i64> = None;
        let mut end: Option<i64> = None;
        let mut join_url = None;
        let mut location = None;

        for raw_line in ics.lines() {
            let line = raw_line.trim();
            if line.eq_ignore_ascii_case("BEGIN:VEVENT") {
                in_event = true;
                uid.clear();
                summary.clear();
                start = None;
                end = None;
                join_url = None;
                location = None;
                continue;
            }
            if line.eq_ignore_ascii_case("END:VEVENT") {
                if in_event && !summary.is_empty() {
                    if let Some(s) = start {
                        let e = end.unwrap_or(s + 1800).max(s + 60);
                        let id = if uid.is_empty() {
                            format!("ics-{s}-{imported}")
                        } else {
                            uid.clone()
                        };
                        self.upsert_event(AgendaEvent {
                            id,
                            title: summary.clone(),
                            calendar_name: calendar_name.to_owned(),
                            calendar_accent_argb: accent_argb,
                            start_epoch_secs: s,
                            end_epoch_secs: e,
                            join_url: join_url.clone(),
                            location: location.clone(),
                        });
                        imported += 1;
                    }
                }
                in_event = false;
                continue;
            }
            if !in_event {
                continue;
            }
            if let Some((key, value)) = line.split_once(':') {
                let key_base = key.split(';').next().unwrap_or(key);
                if key_base.eq_ignore_ascii_case("UID") {
                    uid = value.trim().to_owned();
                } else if key_base.eq_ignore_ascii_case("SUMMARY") {
                    summary = value.trim().to_owned();
                } else if key_base.eq_ignore_ascii_case("DTSTART") {
                    start = parse_ics_utc_timestamp(value.trim());
                } else if key_base.eq_ignore_ascii_case("DTEND") {
                    end = parse_ics_utc_timestamp(value.trim());
                } else if key_base.eq_ignore_ascii_case("LOCATION") {
                    let loc = value.trim().to_owned();
                    if join_url.is_none() {
                        join_url = extract_https_url(&loc);
                    }
                    location = Some(loc);
                } else if (key_base.eq_ignore_ascii_case("URL")
                    || key_base.eq_ignore_ascii_case("DESCRIPTION"))
                    && join_url.is_none()
                {
                    join_url = extract_https_url(value);
                }
            }
        }
        imported
    }
}

fn extract_https_url(text: &str) -> Option<String> {
    let idx = text.find("https://")?;
    let rest = &text[idx..];
    let end = rest
        .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | ']'))
        .unwrap_or(rest.len());
    let cand = &rest[..end];
    CloudAgendaWidget::validate_join_url(cand).ok()
}

fn parse_ics_utc_timestamp(raw: &str) -> Option<i64> {
    // Format: YYYYMMDDTHHMMSSZ (or without trailing Z)
    let clean = raw.trim_end_matches('Z');
    if clean.len() < 15 || clean.as_bytes().get(8) != Some(&b'T') {
        return None;
    }
    let year: i32 = clean.get(0..4)?.parse().ok()?;
    let month: u32 = clean.get(4..6)?.parse().ok()?;
    let day: u32 = clean.get(6..8)?.parse().ok()?;
    let hour: u32 = clean.get(9..11)?.parse().ok()?;
    let min: u32 = clean.get(11..13)?.parse().ok()?;
    let sec: u32 = clean.get(13..15)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 59 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + i64::from(hour) * 3_600 + i64::from(min) * 60 + i64::from(sec))
}

// ============================================================================
// 5. StickyNoteWidget (Clickable Checklist, Warm-Amber Nightfall, Atomic MD)
// ============================================================================

/// Warm-amber Nightfall glass color tokens for the Sticky Note widget.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StickyNoteStyle {
    pub surface_top: u32,
    pub surface_bottom: u32,
    pub accent_amber: u32,
    pub ink_primary: u32,
    pub ink_checked: u32,
}

impl StickyNoteStyle {
    pub fn nightfall_amber(tokens: &ThemeTokens) -> Self {
        if tokens.palette.is_light {
            Self {
                surface_top: 0xf0fff7e6,
                surface_bottom: 0xf0fbeccf,
                accent_amber: 0xffd97706,
                ink_primary: 0xff2b1e0f,
                ink_checked: 0xff7c6549,
            }
        } else {
            Self {
                surface_top: 0xf228211a,
                surface_bottom: 0xf21c1714,
                accent_amber: tokens.palette.accent_warm,
                ink_primary: tokens.palette.ink_primary,
                ink_checked: tokens.palette.ink_muted,
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StickyLine {
    Heading(String),
    Checklist { checked: bool, text: String },
    Text(String),
}

/// Interactive Markdown checklist & freeform Sticky Note widget (#7.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StickyNoteWidget {
    pub title: String,
    pub lines: Vec<StickyLine>,
}

impl Default for StickyNoteWidget {
    fn default() -> Self {
        Self::from_markdown("# Quick Notes\n- [ ] Review PR #42\n- [x] Ship Widget Engine 2.0\n")
    }
}

impl StickyNoteWidget {
    pub fn default_path() -> PathBuf {
        shell::data_file(STICKY_NOTE_REL_PATH)
    }

    pub fn from_markdown(md: &str) -> Self {
        let mut title = "Sticky Note".to_owned();
        let mut lines = Vec::new();
        for raw in md.lines() {
            let trimmed = raw.trim_end();
            if let Some(h) = trimmed.strip_prefix("# ") {
                if title == "Sticky Note" && !h.trim().is_empty() {
                    title = h.trim().to_owned();
                }
                lines.push(StickyLine::Heading(h.trim().to_owned()));
            } else if let Some(rest) = trimmed
                .strip_prefix("- [ ] ")
                .or_else(|| trimmed.strip_prefix("* [ ] "))
            {
                lines.push(StickyLine::Checklist {
                    checked: false,
                    text: rest.to_owned(),
                });
            } else if let Some(rest) = trimmed
                .strip_prefix("- [x] ")
                .or_else(|| trimmed.strip_prefix("- [X] "))
                .or_else(|| trimmed.strip_prefix("* [x] "))
                .or_else(|| trimmed.strip_prefix("* [X] "))
            {
                lines.push(StickyLine::Checklist {
                    checked: true,
                    text: rest.to_owned(),
                });
            } else {
                lines.push(StickyLine::Text(trimmed.to_owned()));
            }
        }
        Self { title, lines }
    }

    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        for (i, line) in self.lines.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            match line {
                StickyLine::Heading(h) => {
                    out.push_str("# ");
                    out.push_str(h);
                }
                StickyLine::Checklist { checked, text } => {
                    out.push_str(if *checked { "- [x] " } else { "- [ ] " });
                    out.push_str(text);
                }
                StickyLine::Text(t) => out.push_str(t),
            }
        }
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out
    }

    /// Toggles the `n`-th checklist item (0-based among checklist rows).
    pub fn toggle_checklist_item(&mut self, check_index: usize) -> bool {
        let mut seen = 0usize;
        for line in &mut self.lines {
            if let StickyLine::Checklist { checked, .. } = line {
                if seen == check_index {
                    *checked = !*checked;
                    return true;
                }
                seen += 1;
            }
        }
        false
    }

    pub fn add_checklist_item(&mut self, text: &str) {
        let clean = text.trim();
        if !clean.is_empty() {
            self.lines.push(StickyLine::Checklist {
                checked: false,
                text: clean.to_owned(),
            });
        }
    }

    pub fn completion_counts(&self) -> (usize, usize) {
        let mut done = 0usize;
        let mut total = 0usize;
        for line in &self.lines {
            if let StickyLine::Checklist { checked, .. } = line {
                total += 1;
                if *checked {
                    done += 1;
                }
            }
        }
        (done, total)
    }

    pub fn save_atomic(&self, path: &Path) -> io::Result<()> {
        write_atomic_bytes(path, self.to_markdown().as_bytes())
    }

    pub fn load_from(path: &Path) -> io::Result<Self> {
        let md = fs::read_to_string(path)?;
        Ok(Self::from_markdown(&md))
    }
}

// ============================================================================
// 6. NetworkNvmeWidget (Real Win32 GetIfTable2 + Multi-Drive GetDiskFreeSpaceExW)
// ============================================================================

struct MibTableGuard(*mut MIB_IF_TABLE2);

impl Drop for MibTableGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                FreeMibTable(self.0.cast());
            }
        }
    }
}

/// Raw cumulative network byte counters probed via Win32 `GetIfTable2`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkCounters {
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub active_interfaces: usize,
    pub timestamp_ms: u64,
}

/// Probes real Win32 `GetIfTable2` cumulative RX/TX octets across active non-loopback interfaces.
pub fn probe_network_counters_live() -> Result<NetworkCounters, String> {
    let mut table_ptr: *mut MIB_IF_TABLE2 = ptr::null_mut();
    let err = unsafe { GetIfTable2(&mut table_ptr) };
    if err != NO_ERROR || table_ptr.is_null() {
        return Err(format!("GetIfTable2 failed with code {}", err.0));
    }
    let _guard = MibTableGuard(table_ptr);
    let rows = unsafe {
        let count = (*table_ptr).NumEntries as usize;
        std::slice::from_raw_parts((*table_ptr).Table.as_ptr(), count)
    };

    let mut rx_hw = 0u64;
    let mut tx_hw = 0u64;
    let mut active_hw = 0usize;
    let mut rx_all = 0u64;
    let mut tx_all = 0u64;
    let mut active_all = 0usize;

    for row in rows {
        if row.OperStatus != IfOperStatusUp || row.Type == IF_TYPE_SOFTWARE_LOOPBACK {
            continue;
        }
        rx_all = rx_all.saturating_add(row.InOctets);
        tx_all = tx_all.saturating_add(row.OutOctets);
        active_all += 1;

        // Bit 0 of InterfaceAndOperStatusFlags is HardwareInterface.
        let is_hardware = (row.InterfaceAndOperStatusFlags._bitfield & 1) != 0;
        if is_hardware {
            rx_hw = rx_hw.saturating_add(row.InOctets);
            tx_hw = tx_hw.saturating_add(row.OutOctets);
            active_hw += 1;
        }
    }

    let (rx_bytes, tx_bytes, active_interfaces) = if active_hw > 0 {
        (rx_hw, tx_hw, active_hw)
    } else {
        (rx_all, tx_all, active_all)
    };

    Ok(NetworkCounters {
        rx_bytes,
        tx_bytes,
        active_interfaces,
        timestamp_ms: now_epoch_ms(),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StorageHealth {
    Healthy,
    Warning,
    Critical,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DriveStorageInfo {
    pub letter: char,
    pub root: String,
    pub free_bytes: u64,
    pub total_bytes: u64,
    pub used_ratio: f32,
    pub health: StorageHealth,
}

impl DriveStorageInfo {
    pub fn classify_health(used_ratio: f32) -> StorageHealth {
        if used_ratio >= 0.95 {
            StorageHealth::Critical
        } else if used_ratio >= 0.85 {
            StorageHealth::Warning
        } else {
            StorageHealth::Healthy
        }
    }

    pub fn free_gb(&self) -> f64 {
        self.free_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
    }

    pub fn total_gb(&self) -> f64 {
        self.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
    }
}

/// Scans all mounted fixed local drives (`A:\`..=`Z:\`) via `GetLogicalDrives` +
/// `GetDriveTypeW` + `GetDiskFreeSpaceExW`.
pub fn probe_fixed_drives_live() -> Vec<DriveStorageInfo> {
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for idx in 0..26u32 {
        if (mask & (1 << idx)) == 0 {
            continue;
        }
        let letter = (b'A' + idx as u8) as char;
        let root = format!("{letter}:\\");
        let root_w = HSTRING::from(root.as_str());
        if unsafe { GetDriveTypeW(&root_w) } != DRIVE_FIXED_TYPE {
            continue;
        }
        let (mut free_bytes, mut total_bytes) = (0u64, 0u64);
        let ok = unsafe {
            GetDiskFreeSpaceExW(&root_w, Some(&mut free_bytes), Some(&mut total_bytes), None)
                .is_ok()
        };
        if ok && total_bytes > 0 {
            let clamped_free = free_bytes.min(total_bytes);
            let used_ratio =
                ((total_bytes - clamped_free) as f64 / total_bytes as f64).clamp(0.0, 1.0) as f32;
            out.push(DriveStorageInfo {
                letter,
                root,
                free_bytes: clamped_free,
                total_bytes,
                used_ratio,
                health: DriveStorageInfo::classify_health(used_ratio),
            });
        }
    }
    out
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ThroughputSample {
    pub down_mbps: f32,
    pub up_mbps: f32,
}

/// Interactive Network Throughput & Multi-Drive NVMe Health widget (#7.6).
#[derive(Clone, Debug, Default)]
pub struct NetworkNvmeWidget {
    prev_counters: Option<NetworkCounters>,
    pub history: VecDeque<ThroughputSample>,
    pub current: ThroughputSample,
    pub drives: Vec<DriveStorageInfo>,
    pub active_interfaces: usize,
}

impl NetworkNvmeWidget {
    /// Computes delta Mbps from a new `NetworkCounters` sample and appends to rolling history.
    pub fn ingest_counters(&mut self, next: NetworkCounters) -> ThroughputSample {
        self.active_interfaces = next.active_interfaces;
        let sample = if let Some(prev) = self.prev_counters {
            let dt_ms = next.timestamp_ms.saturating_sub(prev.timestamp_ms);
            if dt_ms >= 50 {
                let dt_secs = dt_ms as f64 / 1_000.0;
                let drx = next.rx_bytes.saturating_sub(prev.rx_bytes) as f64;
                let dtx = next.tx_bytes.saturating_sub(prev.tx_bytes) as f64;
                ThroughputSample {
                    down_mbps: ((drx * 8.0) / (dt_secs * 1_000_000.0)) as f32,
                    up_mbps: ((dtx * 8.0) / (dt_secs * 1_000_000.0)) as f32,
                }
            } else {
                self.current
            }
        } else {
            ThroughputSample::default()
        };
        self.prev_counters = Some(next);
        self.current = sample;
        self.history.push_back(sample);
        while self.history.len() > 24 {
            self.history.pop_front();
        }
        sample
    }

    pub fn refresh_live(&mut self) -> Result<ThroughputSample, String> {
        self.drives = probe_fixed_drives_live();
        let counters = probe_network_counters_live()?;
        Ok(self.ingest_counters(counters))
    }

    pub fn download_spline(&self, samples: usize) -> Vec<(f32, f32)> {
        let knots: Vec<(f32, f32)> = self
            .history
            .iter()
            .enumerate()
            .map(|(i, s)| (i as f32, s.down_mbps))
            .collect();
        FritschCarlsonSpline::fit(&knots)
            .map(|sp| sp.sample_uniform(samples))
            .unwrap_or(knots)
    }

    pub fn upload_spline(&self, samples: usize) -> Vec<(f32, f32)> {
        let knots: Vec<(f32, f32)> = self
            .history
            .iter()
            .enumerate()
            .map(|(i, s)| (i as f32, s.up_mbps))
            .collect();
        FritschCarlsonSpline::fit(&knots)
            .map(|sp| sp.sample_uniform(samples))
            .unwrap_or(knots)
    }
}

// ============================================================================
// 7. WorldClocksScrubberWidget (Configurable IANA/UTC Cities + -12h..+12h Scrub)
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldClockCity {
    pub city: String,
    pub iana_zone: String,
    /// Fixed or current UTC offset in minutes (supports half-hour zones like IST `+330`).
    pub utc_offset_minutes: i32,
}

impl WorldClockCity {
    pub fn from_iana_preset(iana_zone: &str) -> Option<Self> {
        let needle = iana_zone.trim();
        let presets: &[(&str, &str, i32)] = &[
            ("UTC", "UTC", 0),
            ("America/Los_Angeles", "San Francisco", -480),
            ("America/Denver", "Denver", -420),
            ("America/Chicago", "Chicago", -360),
            ("America/New_York", "New York", -300),
            ("America/Sao_Paulo", "São Paulo", -180),
            ("Atlantic/Reykjavik", "Reykjavík", 0),
            ("Europe/London", "London", 0),
            ("Europe/Paris", "Paris", 60),
            ("Europe/Berlin", "Berlin", 60),
            ("Asia/Dubai", "Dubai", 240),
            ("Asia/Kolkata", "Mumbai", 330),
            ("Asia/Singapore", "Singapore", 480),
            ("Asia/Tokyo", "Tokyo", 540),
            ("Asia/Seoul", "Seoul", 540),
            ("Australia/Sydney", "Sydney", 600),
            ("Pacific/Auckland", "Auckland", 720),
        ];
        presets
            .iter()
            .find(|(zone, city, _)| {
                zone.eq_ignore_ascii_case(needle) || city.eq_ignore_ascii_case(needle)
            })
            .map(|(zone, city, offset)| Self {
                city: (*city).to_owned(),
                iana_zone: (*zone).to_owned(),
                utc_offset_minutes: *offset,
            })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoneDayPhase {
    WorkHours,
    Evening,
    Night,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorldClockReading {
    pub city: String,
    pub iana_zone: String,
    pub hour_24: u8,
    pub minute: u8,
    pub formatted_24h: String,
    pub formatted_12h: String,
    pub day_delta: i32,
    pub day_delta_label: String,
    pub phase: ZoneDayPhase,
}

/// Interactive Configurable World Clocks & `-12h..+12h` Meeting Time Scrubber (#7.7).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldClocksScrubberWidget {
    pub cities: Vec<WorldClockCity>,
    /// Interactive scrubber offset in minutes clamped strictly to `-720..=+720` (`-12h..+12h`).
    pub scrub_offset_minutes: i32,
    pub use_24h: bool,
}

impl Default for WorldClocksScrubberWidget {
    fn default() -> Self {
        let mut cities = Vec::new();
        for zone in ["America/New_York", "Europe/London", "Asia/Tokyo"] {
            if let Some(c) = WorldClockCity::from_iana_preset(zone) {
                cities.push(c);
            }
        }
        Self {
            cities,
            scrub_offset_minutes: 0,
            use_24h: true,
        }
    }
}

impl WorldClocksScrubberWidget {
    pub const MIN_SCRUB_MINUTES: i32 = -720;
    pub const MAX_SCRUB_MINUTES: i32 = 720;

    pub fn add_city(&mut self, city: WorldClockCity) -> Result<(), String> {
        if city.city.trim().is_empty() {
            return Err("city name must be non-empty".into());
        }
        if !(-720..=840).contains(&city.utc_offset_minutes) {
            return Err("UTC offset out of range [-12h, +14h]".into());
        }
        if self.cities.len() >= 8 {
            return Err("world clocks supports at most 8 simultaneous cities".into());
        }
        if self
            .cities
            .iter()
            .any(|c| c.iana_zone.eq_ignore_ascii_case(&city.iana_zone))
        {
            return Err(format!("timezone `{}` already added", city.iana_zone));
        }
        self.cities.push(city);
        Ok(())
    }

    pub fn remove_city(&mut self, iana_zone: &str) -> bool {
        let before = self.cities.len();
        self.cities
            .retain(|c| !c.iana_zone.eq_ignore_ascii_case(iana_zone));
        self.cities.len() != before
    }

    pub fn set_scrub_minutes(&mut self, minutes: i32) {
        self.scrub_offset_minutes = minutes.clamp(Self::MIN_SCRUB_MINUTES, Self::MAX_SCRUB_MINUTES);
    }

    /// Sets scrubber position from normalized drag value `t` in `0.0..=1.0` (`-12h..+12h`),
    /// snapping cleanly to 15-minute increments for effortless meeting comparisons.
    pub fn set_scrub_normalized(&mut self, t: f32) {
        let clamped = if t.is_finite() {
            t.clamp(0.0, 1.0)
        } else {
            0.5
        };
        let raw_mins = -720.0 + clamped * 1440.0;
        let snapped = ((raw_mins / 15.0).round() as i32) * 15;
        self.set_scrub_minutes(snapped);
    }

    pub fn reset_scrub(&mut self) {
        self.scrub_offset_minutes = 0;
    }

    pub fn evaluate_at(&self, utc_epoch_secs: i64) -> Vec<WorldClockReading> {
        let scrubbed_utc_secs = utc_epoch_secs + i64::from(self.scrub_offset_minutes) * 60;
        let base_utc_day = utc_epoch_secs.div_euclid(86_400);

        self.cities
            .iter()
            .map(|c| {
                let local_secs = scrubbed_utc_secs + i64::from(c.utc_offset_minutes) * 60;
                let local_day = local_secs.div_euclid(86_400);
                let secs_in_day = local_secs.rem_euclid(86_400);
                let hour_24 = (secs_in_day / 3_600) as u8;
                let minute = ((secs_in_day % 3_600) / 60) as u8;
                let day_delta = (local_day - base_utc_day) as i32;
                let day_delta_label = match day_delta {
                    0 => "Today".to_owned(),
                    d if d > 0 => format!("+{d}d"),
                    d => format!("{d}d"),
                };
                let (h12, suffix) = match hour_24 {
                    0 => (12, "AM"),
                    1..=11 => (hour_24, "AM"),
                    12 => (12, "PM"),
                    _ => (hour_24 - 12, "PM"),
                };
                let phase = if (9..18).contains(&hour_24) {
                    ZoneDayPhase::WorkHours
                } else if (7..9).contains(&hour_24) || (18..22).contains(&hour_24) {
                    ZoneDayPhase::Evening
                } else {
                    ZoneDayPhase::Night
                };
                WorldClockReading {
                    city: c.city.clone(),
                    iana_zone: c.iana_zone.clone(),
                    hour_24,
                    minute,
                    formatted_24h: format!("{hour_24:02}:{minute:02}"),
                    formatted_12h: format!("{h12}:{minute:02} {suffix}"),
                    day_delta,
                    day_delta_label,
                    phase,
                }
            })
            .collect()
    }

    /// True if all selected cities are currently inside working hours (`09:00..18:00`) at the scrub offset.
    pub fn all_in_work_hours(&self, utc_epoch_secs: i64) -> bool {
        let readings = self.evaluate_at(utc_epoch_secs);
        !readings.is_empty() && readings.iter().all(|r| r.phase == ZoneDayPhase::WorkHours)
    }
}

// ============================================================================
// 8. FocusStreakWidget (Weekly Consistency Radial Ring & Streak Counter)
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FocusDayEntry {
    /// Day index (`days since Unix epoch`) for exact contiguous streak arithmetic.
    pub epoch_day: i64,
    pub focused_minutes: u32,
    pub sessions_completed: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FocusStreakSummary {
    pub current_streak_days: u32,
    pub best_streak_days: u32,
    pub weekly_focused_minutes: u32,
    pub weekly_goal_minutes: u32,
    pub radial_progress: f32,
    pub daily_ring_segments: [f32; 7],
}

/// Interactive Focus & Habit Streak radial ring widget (#7.8).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FocusStreakWidget {
    pub daily_goal_minutes: u32,
    pub entries: Vec<FocusDayEntry>,
}

impl Default for FocusStreakWidget {
    fn default() -> Self {
        Self {
            daily_goal_minutes: 90,
            entries: Vec::new(),
        }
    }
}

impl FocusStreakWidget {
    pub fn default_path() -> PathBuf {
        shell::data_file(FOCUS_STREAK_FILE)
    }

    pub fn today_epoch_day() -> i64 {
        (now_epoch_ms() / 1_000 / 86_400) as i64
    }

    pub fn record_session(&mut self, epoch_day: i64, minutes: u32) {
        if minutes == 0 {
            return;
        }
        if let Some(existing) = self.entries.iter_mut().find(|e| e.epoch_day == epoch_day) {
            existing.focused_minutes = existing.focused_minutes.saturating_add(minutes);
            existing.sessions_completed = existing.sessions_completed.saturating_add(1);
        } else {
            self.entries.push(FocusDayEntry {
                epoch_day,
                focused_minutes: minutes,
                sessions_completed: 1,
            });
            self.entries.sort_by_key(|e| e.epoch_day);
        }
        // Retain the latest 365 logged days to keep storage tiny.
        if self.entries.len() > 365 {
            let drain = self.entries.len() - 365;
            self.entries.drain(0..drain);
        }
    }

    pub fn summary(&self, today_epoch_day: i64) -> FocusStreakSummary {
        let daily_goal = self.daily_goal_minutes.max(1);
        let weekly_goal = daily_goal.saturating_mul(7);

        let mut segments = [0.0f32; 7];
        let mut weekly_total = 0u32;
        for (i, seg) in segments.iter_mut().enumerate() {
            let day = today_epoch_day - (6 - i as i64);
            let mins = self
                .entries
                .iter()
                .find(|e| e.epoch_day == day)
                .map_or(0, |e| e.focused_minutes);
            weekly_total = weekly_total.saturating_add(mins);
            *seg = (mins as f32 / daily_goal as f32).clamp(0.0, 1.0);
        }

        // Compute current streak ending today (or yesterday if today hasn't logged yet).
        let qual_days: Vec<i64> = self
            .entries
            .iter()
            .filter(|e| e.focused_minutes >= daily_goal)
            .map(|e| e.epoch_day)
            .collect();

        let mut best_streak = 0u32;
        let mut run = 0u32;
        let mut prev_day: Option<i64> = None;
        for &d in &qual_days {
            if prev_day.is_some_and(|p| d == p + 1) {
                run += 1;
            } else {
                run = 1;
            }
            best_streak = best_streak.max(run);
            prev_day = Some(d);
        }

        let mut current_streak = 0u32;
        let mut cursor = if qual_days.contains(&today_epoch_day) {
            today_epoch_day
        } else {
            today_epoch_day - 1
        };
        while qual_days.contains(&cursor) {
            current_streak += 1;
            cursor -= 1;
        }

        FocusStreakSummary {
            current_streak_days: current_streak,
            best_streak_days: best_streak,
            weekly_focused_minutes: weekly_total,
            weekly_goal_minutes: weekly_goal,
            radial_progress: (weekly_total as f32 / weekly_goal as f32).clamp(0.0, 1.0),
            daily_ring_segments: segments,
        }
    }

    pub fn save_atomic(&self, path: &Path) -> io::Result<()> {
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        write_atomic_bytes(path, json.as_bytes())
    }

    pub fn load_from(path: &Path) -> io::Result<Self> {
        let raw = fs::read_to_string(path)?;
        serde_json::from_str(&raw).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }
}

/// Unified holder for all 8 flagship net-new Pro Live Widgets.
#[derive(Clone, Debug, Default)]
pub struct ProWidgetStore {
    pub weather: WeatherRadarWidget,
    pub gpu: GpuTelemetryWidget,
    pub github: GithubPulseWidget,
    pub agenda: CloudAgendaWidget,
    pub sticky_note: StickyNoteWidget,
    pub network_nvme: NetworkNvmeWidget,
    pub world_clocks: WorldClocksScrubberWidget,
    pub focus_streak: FocusStreakWidget,
}

impl ProWidgetStore {
    /// Refreshes strictly local hardware telemetry widgets (DXGI GPU, GetIfTable2, Fixed Drives).
    pub fn refresh_local_telemetry(&mut self) {
        let _ = self.gpu.refresh_live();
        let _ = self.network_nvme.refresh_live();
    }
}

// ============================================================================
// Utilities
// ============================================================================

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Howard Hinnant civil-from-days inverse: days since 1970-01-01.
fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let y = i64::from(year) - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fritsch_carlson_spline_is_strictly_monotone_and_interpolates_knots() {
        // Step-like monotone dataset where naive cubic splines overshoot badly!
        let knots = [
            (0.0, 10.0),
            (1.0, 10.0),
            (2.0, 10.5),
            (3.0, 18.0),
            (4.0, 22.0),
            (5.0, 22.0),
        ];
        let spline = FritschCarlsonSpline::fit(&knots).unwrap();
        for &(x, y) in &knots {
            assert!((spline.eval(x) - y).abs() < 1e-4, "knot mismatch at {x}");
        }
        let samples = spline.sample_uniform(120);
        for pair in samples.windows(2) {
            assert!(
                pair[1].1 >= pair[0].1 - 1e-4,
                "Fritsch-Carlson spline violated monotonicity: {} -> {}",
                pair[0].1,
                pair[1].1
            );
            assert!(
                (10.0..=22.001).contains(&pair[1].1),
                "Fritsch-Carlson overshoot detected: {}",
                pair[1].1
            );
        }
        assert_eq!(spline.bezier_segments().len(), knots.len() - 1);
    }

    #[test]
    fn weather_radar_parses_open_meteo_json_with_spline_uv_and_rain() {
        let payload = r#"{
            "current": {
                "temperature_2m": 16.4,
                "apparent_temperature": 15.8,
                "weather_code": 61,
                "precipitation_probability": 70,
                "uv_index": 3.2
            },
            "hourly": {
                "time": ["2026-12-18T08:00","2026-12-18T09:00","2026-12-18T10:00","2026-12-18T11:00","2026-12-18T12:00"],
                "temperature_2m": [14.0, 15.2, 16.4, 18.1, 19.5],
                "precipitation_probability": [20, 45, 70, 80, 35],
                "uv_index": [1.0, 2.2, 3.2, 5.4, 6.1],
                "weather_code": [2, 3, 61, 63, 2]
            }
        }"#;
        let snap =
            WeatherRadarWidget::parse_open_meteo_json(payload, WeatherLocation::default()).unwrap();
        assert_eq!(snap.condition_label, "Rain");
        assert_eq!(snap.rain_prob_now_pct, 70);
        assert_eq!(snap.rain_prob_peak_pct, 80);
        assert!((snap.uv_index_max - 6.1).abs() < 1e-3);
        assert_eq!(snap.hourly.len(), 5);
        assert!(snap.temperature_spline.len() >= 12);
    }

    #[test]
    fn live_dxgi_gpu_telemetry_probe_succeeds() {
        let snap = probe_gpu_telemetry_live().expect("DXGI must enumerate at least one adapter");
        assert!(!snap.adapter_name.is_empty());
        assert!((0.0..=1.0).contains(&snap.vram_usage_ratio));
        assert!(!snap.vram_summary().is_empty());
    }

    #[test]
    fn live_get_if_table2_and_fixed_drives_probes_succeed() {
        let c1 = probe_network_counters_live().expect("GetIfTable2 probe must succeed");
        let c2 = NetworkCounters {
            rx_bytes: c1.rx_bytes.saturating_add(1_250_000), // 10 Mb in 1s = 10 Mbps
            tx_bytes: c1.tx_bytes.saturating_add(250_000),   // 2 Mb in 1s = 2 Mbps
            active_interfaces: c1.active_interfaces,
            timestamp_ms: c1.timestamp_ms.saturating_add(1_000),
        };
        let mut net = NetworkNvmeWidget::default();
        net.ingest_counters(c1);
        let rate = net.ingest_counters(c2);
        assert!((rate.down_mbps - 10.0).abs() < 0.05);
        assert!((rate.up_mbps - 2.0).abs() < 0.05);
        assert!(net.download_spline(16).len() == 16);

        let drives = probe_fixed_drives_live();
        assert!(
            !drives.is_empty(),
            "expected at least one fixed drive (C:\\)"
        );
        for d in &drives {
            assert!(d.total_bytes > 0);
            assert!(d.free_bytes <= d.total_bytes);
            assert!((0.0..=1.0).contains(&d.used_ratio));
        }
    }

    #[test]
    fn github_pulse_parses_ci_prs_and_7x12_heatmap_and_validates_urls() {
        let mut gh = GithubPulseWidget::new("iveezor", "Glint");
        let runs = r#"{"workflow_runs":[{"name":"CI Rust Windows","status":"completed","conclusion":"success"}]}"#;
        let prs = r#"[{"number":1},{"number":2},{"number":3}]"#;
        let counts: Vec<u32> = (0..84).map(|i| i % 9).collect();
        let hm = serde_json::json!({ "counts": counts }).to_string();

        gh.apply_payloads(Some(runs), Some(prs), Some(&hm)).unwrap();
        assert_eq!(gh.snapshot.ci_status, CiStatus::Passing);
        assert_eq!(gh.snapshot.ci_status.badge_label(), "CI Passing");
        assert_eq!(gh.snapshot.open_prs, 3);
        assert!(gh.snapshot.total_contributions_84d > 0);
        for row in gh.snapshot.heatmap {
            for level in row {
                assert!(level <= 4);
            }
        }
        assert!(GithubPulseWidget::validate_github_url("https://github.com/iveezor/Glint").is_ok());
        assert!(GithubPulseWidget::validate_github_url("javascript:alert(1)").is_err());
        assert!(GithubPulseWidget::validate_github_url("https://evil.example/x").is_err());
    }

    #[test]
    fn cloud_agenda_ics_import_time_until_badge_and_join_validation() {
        let mut agenda = CloudAgendaWidget::default();
        let ics = "\
BEGIN:VCALENDAR\r\n\
BEGIN:VEVENT\r\n\
UID:standup-1\r\n\
SUMMARY:Glint Design Review\r\n\
DTSTART:20261218T100000Z\r\n\
DTEND:20261218T103000Z\r\n\
LOCATION:https://meet.google.com/abc-defg-hij\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";
        assert_eq!(agenda.import_ics(ics, "Work", 0xffa7ccff), 1);
        let ev = &agenda.events[0];
        let badge_soon = CloudAgendaWidget::time_until_badge(ev, ev.start_epoch_secs - 240);
        assert_eq!(badge_soon.label, "in 4m");
        assert!(badge_soon.urgent_imminent);

        let badge_now = CloudAgendaWidget::time_until_badge(ev, ev.start_epoch_secs + 600);
        assert!(badge_now.in_progress);
        assert_eq!(badge_now.label, "Now · 20m left");

        let url = agenda.join_event("standup-1", false).unwrap();
        assert_eq!(url, "https://meet.google.com/abc-defg-hij");
        assert!(CloudAgendaWidget::validate_join_url("http://insecure.example").is_err());
    }

    #[test]
    fn sticky_note_checklist_toggle_and_atomic_markdown_persistence() {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).unwrap();
        let path = std::env::temp_dir().join(format!(
            "glint-sticky-{}-{:016x}.md",
            std::process::id(),
            u64::from_le_bytes(nonce)
        ));

        let mut note = StickyNoteWidget::from_markdown(
            "# Sprint\n- [ ] Wire Activity Monitor\n- [x] Build Engine 2.0\nPlain line",
        );
        assert_eq!(note.completion_counts(), (1, 2));
        assert!(note.toggle_checklist_item(0));
        assert_eq!(note.completion_counts(), (2, 2));
        note.add_checklist_item("Run clippy");
        assert_eq!(note.completion_counts(), (2, 3));

        note.save_atomic(&path).unwrap();
        let loaded = StickyNoteWidget::load_from(&path).unwrap();
        assert_eq!(loaded, note);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn world_clocks_scrubber_shifts_across_minus_12h_to_plus_12h_and_detects_overlap() {
        let mut clocks = WorldClocksScrubberWidget::default();
        // Replace Tokyo with Berlin to test clean 3-zone transatlantic meeting overlap.
        assert!(clocks.remove_city("Asia/Tokyo"));
        clocks
            .add_city(WorldClockCity::from_iana_preset("Europe/Berlin").unwrap())
            .unwrap();

        // Base UTC: 2026-12-18 14:00:00Z -> NY 09:00, London 14:00, Berlin 15:00 (all WorkHours!)
        let base_utc = days_from_civil(2026, 12, 18) * 86_400 + 14 * 3_600;
        assert!(clocks.all_in_work_hours(base_utc));

        // Scrub +12h -> clamped at +720m -> NY 21:00, London 02:00 (+1d), Berlin 03:00 (+1d)
        clocks.set_scrub_minutes(999);
        assert_eq!(clocks.scrub_offset_minutes, 720);
        let shifted = clocks.evaluate_at(base_utc);
        assert_eq!(shifted[0].formatted_24h, "21:00");
        assert_eq!(shifted[1].formatted_24h, "02:00");
        assert_eq!(shifted[1].day_delta, 1);
        assert!(!clocks.all_in_work_hours(base_utc));

        // Scrub -12h via normalized slider 0.0 -> -720m
        clocks.set_scrub_normalized(0.0);
        assert_eq!(clocks.scrub_offset_minutes, -720);
        let back = clocks.evaluate_at(base_utc);
        assert_eq!(back[0].formatted_24h, "21:00");
        assert_eq!(back[0].day_delta, -1);
    }

    #[test]
    fn focus_streak_calculates_weekly_radial_ring_and_consecutive_streak() {
        let mut streak = FocusStreakWidget {
            daily_goal_minutes: 60,
            entries: Vec::new(),
        };
        let today = 20_500;
        streak.record_session(today - 3, 60);
        streak.record_session(today - 2, 75);
        streak.record_session(today - 1, 90);
        streak.record_session(today, 45);
        streak.record_session(today, 25); // total today = 70 >= 60

        let s = streak.summary(today);
        assert_eq!(s.current_streak_days, 4);
        assert_eq!(s.best_streak_days, 4);
        assert_eq!(s.weekly_focused_minutes, 295);
        assert_eq!(s.weekly_goal_minutes, 420);
        assert!((s.radial_progress - (295.0 / 420.0)).abs() < 1e-4);
        assert_eq!(s.daily_ring_segments[6], 1.0);
        assert_eq!(s.daily_ring_segments[0], 0.0);
    }
}
