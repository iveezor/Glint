//! Feature #45: Tactile Spatial Micro-Audio & Mechanical Key Feedback ("Glint Acoustics").
//!
//! Strictly opt-in (`enabled: false` by default!) pure-Rust procedural audio engine:
//! - Synthesizes whisper-quiet **Glint Glass UI crystal ticks** (`Snap`, `Pin`, `Capture`,
//!   `Complete`) with zero external `.wav` assets.
//! - Synthesizes **3 mechanical switch profiles** (`ThockyLinear`, `HolyPandaTactile`,
//!   `QuietTopre`) with horizontal keyboard stereo panning (constant-power pan law mapped from
//!   Win32 virtual-key column) and organic micro-pitch variation (`±3.5%`).
//! - Ultra-low-latency shared-mode WASAPI playback worker (`IAudioClient` + `IAudioRenderClient`),
//!   spawned strictly on demand (0 threads & 0% CPU when disabled!).
//! - Automatically muted during active voice calls, Gaming Auto-Yield (#20), or Presentation Mode.

use crate::suite::hardware::audio_studio::ComGuard;
use serde::{Deserialize, Serialize};
use std::{
    f32::consts::{FRAC_PI_4, TAU},
    sync::{
        mpsc::{self, Receiver, Sender},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows::{
    core::GUID,
    Win32::{
        Media::Audio::{
            eMultimedia, eRender, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator,
            MMDeviceEnumerator, AUDCLNT_SHAREMODE_SHARED, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
        },
        System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL},
    },
};

pub const SYNTH_SAMPLE_RATE: u32 = 48_000;
const WAVE_FORMAT_PCM_TAG: u16 = 0x0001;
const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 0x0003;
const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;
const SUBTYPE_IEEE_FLOAT: GUID = GUID::from_u128(0x0000_0003_0000_0010_8000_00aa_0038_9b71);
const SUBTYPE_PCM: GUID = GUID::from_u128(0x0000_0001_0000_0010_8000_00aa_0038_9b71);

/// Glint Glass tactile UI micro-sound cues.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiSoundCue {
    /// Window snap zone lock (#4) — crisp crystalline tick.
    Snap,
    /// Pin to Glint Pocket / Always-on-Top (#8, #30) — double frosted chime.
    Pin,
    /// Capture Studio snip (#5) — subtle optical shutter click.
    Capture,
    /// Focus timer / transfer complete (#25, #33) — ascending nightfall triad.
    Complete,
    /// A short descending interval for a rejected action.
    Error,
}

/// Mechanical keyboard switch acoustic profiles ("Klack" opt-in mode).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeySwitchProfile {
    #[default]
    ThockyLinear,
    HolyPandaTactile,
    QuietTopre,
}

impl KeySwitchProfile {
    pub const ALL: [Self; 3] = [Self::ThockyLinear, Self::HolyPandaTactile, Self::QuietTopre];

    pub const fn label(self) -> &'static str {
        match self {
            Self::ThockyLinear => "Thocky Linear",
            Self::HolyPandaTactile => "Holy Panda Tactile",
            Self::QuietTopre => "Quiet Topre",
        }
    }
}

/// Stereo floating-point PCM buffer produced by the procedural synthesizer.
#[derive(Clone, Debug, PartialEq)]
pub struct StereoPcm {
    pub sample_rate: u32,
    pub frames: Vec<[f32; 2]>,
}

impl StereoPcm {
    pub fn duration_ms(&self) -> f32 {
        if self.sample_rate == 0 {
            return 0.0;
        }
        (self.frames.len() as f32 / self.sample_rate as f32) * 1000.0
    }

    pub fn peak_abs(&self) -> f32 {
        self.frames
            .iter()
            .fold(0.0f32, |acc, &[l, r]| acc.max(l.abs()).max(r.abs()))
    }

    pub fn rms_left_right(&self) -> (f32, f32) {
        if self.frames.is_empty() {
            return (0.0, 0.0);
        }
        let (mut sum_l, mut sum_r) = (0.0f64, 0.0f64);
        for &[l, r] in &self.frames {
            sum_l += f64::from(l) * f64::from(l);
            sum_r += f64::from(r) * f64::from(r);
        }
        let n = self.frames.len() as f64;
        ((sum_l / n).sqrt() as f32, (sum_r / n).sqrt() as f32)
    }

    pub fn to_i16_interleaved(&self) -> Vec<i16> {
        let mut out = Vec::with_capacity(self.frames.len() * 2);
        for &[l, r] in &self.frames {
            out.push((l.clamp(-1.0, 1.0) * 32767.0).round() as i16);
            out.push((r.clamp(-1.0, 1.0) * 32767.0).round() as i16);
        }
        out
    }
}

/// Configuration for Feature #45 Glint Acoustics — strictly **off by default**.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AcousticsConfig {
    /// Strictly opt-in (`false` by default).
    pub enabled: bool,
    pub ui_sounds_enabled: bool,
    pub mechanical_keys_enabled: bool,
    pub key_profile: KeySwitchProfile,
    /// Master acoustic ceiling (`0.0..=1.0`, default `0.35` for whisper-quiet polish).
    pub volume: f32,
    pub mute_during_calls: bool,
    pub mute_during_gaming_yield: bool,
}

impl Default for AcousticsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            ui_sounds_enabled: true,
            mechanical_keys_enabled: false,
            key_profile: KeySwitchProfile::ThockyLinear,
            volume: 0.35,
            mute_during_calls: true,
            mute_during_gaming_yield: true,
        }
    }
}

/// Constant-power stereo pan law (`pan` in `-1.0..=+1.0`).
pub fn constant_power_pan(pan: f32) -> (f32, f32) {
    let p = pan.clamp(-1.0, 1.0);
    let angle = (p + 1.0) * FRAC_PI_4;
    (angle.cos(), angle.sin())
}

/// Maps a Win32 Virtual-Key code (`VK_*`) to horizontal keyboard stereo pan (`-0.72..=+0.72`).
pub fn vk_to_keyboard_pan(vk_code: u32) -> f32 {
    // Normalized column index `0.0` (left edge Esc/Tab/Caps/Shift) .. `1.0` (right edge Enter/Numpad).
    let col: f32 = match vk_code {
        // Left modifiers & Esc / Tab / ~
        0x1B | 0xC0 | 0x09 | 0x14 | 0xA0 | 0xA2 | 0x5B => 0.04,
        // Row 1 numbers 1..=0, -, =, Backspace
        0x31 => 0.10,
        0x32 => 0.18,
        0x33 => 0.26,
        0x34 => 0.34,
        0x35 => 0.42,
        0x36 => 0.50,
        0x37 => 0.58,
        0x38 => 0.66,
        0x39 => 0.74,
        0x30 => 0.80,
        0xBD => 0.86,
        0xBB => 0.90,
        0x08 => 0.94, // Backspace
        // Top alpha row Q..P, [, ], \
        0x51 => 0.12, // Q
        0x57 => 0.20, // W
        0x45 => 0.28, // E
        0x52 => 0.36, // R
        0x54 => 0.44, // T
        0x59 => 0.52, // Y
        0x55 => 0.60, // U
        0x49 => 0.68, // I
        0x4F => 0.76, // O
        0x50 => 0.84, // P
        0xDB => 0.89,
        0xDD => 0.93,
        0xDC => 0.96,
        // Home row A..L, ;, ', Enter
        0x41 => 0.14, // A
        0x53 => 0.22, // S
        0x44 => 0.30, // D
        0x46 => 0.38, // F
        0x47 => 0.46, // G
        0x48 => 0.54, // H
        0x4A => 0.62, // J
        0x4B => 0.70, // K
        0x4C => 0.78, // L
        0xBA => 0.85,
        0xDE => 0.90,
        0x0D => 0.94, // Enter
        // Bottom row Z..M, ,, ., /
        0x5A => 0.18, // Z
        0x58 => 0.26, // X
        0x43 => 0.34, // C
        0x56 => 0.42, // V
        0x42 => 0.50, // B
        0x4E => 0.58, // N
        0x4D => 0.66, // M
        0xBC => 0.74,
        0xBE => 0.82,
        0xBF => 0.88,
        0xA1 | 0xA3 => 0.93,
        // Spacebar centered
        0x20 => 0.50,
        // Arrow keys & Numpad on far right
        0x25..=0x28 | 0x60..=0x6F => 0.96,
        // Function keys F1..F12
        0x70..=0x7B => 0.10 + ((vk_code - 0x70) as f32 / 11.0) * 0.82,
        _ => 0.50,
    };
    ((col * 2.0) - 1.0) * 0.72
}

fn next_prng(state: &mut u32) -> f32 {
    let mut x = if *state == 0 { 0x6d2b_79f5 } else { *state };
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *state = x;
    (x as i32 as f32) / 2_147_483_648.0
}

/// Synthesizes a whisper-quiet Glint Glass UI crystal sound cue in pure Rust.
pub fn synthesize_ui_cue(cue: UiSoundCue, volume: f32, pan: f32) -> StereoPcm {
    let sr = SYNTH_SAMPLE_RATE;
    let sr_f = sr as f32;
    let vol = volume.clamp(0.0, 1.0);
    let (gain_l, gain_r) = constant_power_pan(pan);

    let duration_s = match cue {
        UiSoundCue::Snap => 0.028,
        UiSoundCue::Pin => 0.042,
        UiSoundCue::Capture => 0.024,
        UiSoundCue::Complete => 0.140,
        UiSoundCue::Error => 0.092,
    };
    let n = (duration_s * sr_f).round() as usize;
    let mut frames = Vec::with_capacity(n);
    let mut rng = 0x51a7_3c11u32 ^ (cue as u32).wrapping_mul(0x9e37_79b9);
    let mut lp_noise = 0.0f32;

    for i in 0..n {
        let t = i as f32 / sr_f;
        let sample = match cue {
            UiSoundCue::Snap => {
                let attack = (t / 0.0012).min(1.0);
                let env = attack * (-t / 0.0065).exp();
                let glass = 0.65 * (TAU * 2480.0 * t).sin() + 0.35 * (TAU * 3720.0 * t).sin();
                let air = next_prng(&mut rng) * (-t / 0.0018).exp() * 0.18;
                (glass * 0.28 + air) * env
            }
            UiSoundCue::Pin => {
                // Two micro-spaced glass ticks (0ms and 11ms) creating a magnetic lock feel.
                let env1 = (t / 0.001).min(1.0) * (-t / 0.006).exp();
                let s1 = (TAU * 1760.0 * t).sin() * env1 * 0.24;
                let s2 = if t >= 0.011 {
                    let t2 = t - 0.011;
                    let env2 = (t2 / 0.001).min(1.0) * (-t2 / 0.0085).exp();
                    ((TAU * 2640.0 * t2).sin() * 0.7 + (TAU * 3960.0 * t2).sin() * 0.3)
                        * env2
                        * 0.26
                } else {
                    0.0
                };
                s1 + s2
            }
            UiSoundCue::Capture => {
                // Soft optical shutter click: bandpass impulse + damped crystal resonance.
                let n_raw = next_prng(&mut rng);
                lp_noise = lp_noise * 0.62 + n_raw * 0.38;
                let hp = n_raw - lp_noise;
                let click = hp * (-t / 0.0022).exp() * 0.34;
                let body = (TAU * 3100.0 * t).sin() * (-t / 0.0045).exp() * 0.16;
                let settle = if t >= 0.008 {
                    let t2 = t - 0.008;
                    (TAU * 1920.0 * t2).sin() * (-t2 / 0.0035).exp() * 0.10
                } else {
                    0.0
                };
                click + body + settle
            }
            UiSoundCue::Error => {
                let (frequency, dt) = if t < 0.038 {
                    (660., t)
                } else {
                    (440., t - 0.038)
                };
                let env = (dt / 0.002).min(1.) * (-dt / 0.010).exp();
                (TAU * frequency * dt).sin() * env * 0.22
            }
            UiSoundCue::Complete => {
                // Gentle ascending triad (A5 880Hz -> C#6 1108.7Hz -> E6 1318.5Hz).
                let notes = [(0.000f32, 880.0f32), (0.036, 1108.73), (0.072, 1318.51)];
                let mut acc = 0.0f32;
                for (start, freq) in notes {
                    if t >= start {
                        let dt = t - start;
                        let env = (dt / 0.003).min(1.0) * (-dt / 0.026).exp();
                        acc += ((TAU * freq * dt).sin() * 0.82
                            + (TAU * freq * 2.0 * dt).sin() * 0.18)
                            * env
                            * 0.16;
                    }
                }
                acc
            }
        };
        let scaled = (sample * vol).clamp(-0.95, 0.95);
        frames.push([scaled * gain_l, scaled * gain_r]);
    }

    StereoPcm {
        sample_rate: sr,
        frames,
    }
}

/// Synthesizes a spatialized mechanical key switch sound with organic micro-pitch variation.
pub fn synthesize_key_click(
    profile: KeySwitchProfile,
    vk_code: u32,
    stroke_index: u32,
    volume: f32,
) -> StereoPcm {
    let sr = SYNTH_SAMPLE_RATE;
    let sr_f = sr as f32;
    let vol = volume.clamp(0.0, 1.0);
    let pan = vk_to_keyboard_pan(vk_code);
    let (gain_l, gain_r) = constant_power_pan(pan);

    // Deterministic organic micro-pitch (`±3.5%`) and micro-velocity (`±6%`) per keystroke.
    let mut seed = vk_code
        .wrapping_mul(0x9e37_79b9)
        .wrapping_add(stroke_index.wrapping_mul(0x85eb_ca6b))
        ^ 0x243f_6a88;
    let pitch_mul = 1.0 + next_prng(&mut seed) * 0.035;
    let vel_mul = 1.0 + next_prng(&mut seed) * 0.06;

    // Larger keys (Space/Enter/Backspace) have subtly deeper resonant cavities.
    let cavity_mul = match vk_code {
        0x20 => 0.82,
        0x0D | 0x08 | 0xA0 | 0xA1 => 0.90,
        _ => 1.0,
    };

    let duration_s = match profile {
        KeySwitchProfile::ThockyLinear => 0.034,
        KeySwitchProfile::HolyPandaTactile => 0.038,
        KeySwitchProfile::QuietTopre => 0.028,
    };
    let n = (duration_s * sr_f).round() as usize;
    let mut frames = Vec::with_capacity(n);
    let mut lp1 = 0.0f32;
    let mut lp2 = 0.0f32;

    for i in 0..n {
        let t = i as f32 / sr_f;
        let noise = next_prng(&mut seed);
        lp1 = lp1 * 0.82 + noise * 0.18;
        lp2 = lp2 * 0.93 + lp1 * 0.07;

        let raw = match profile {
            KeySwitchProfile::ThockyLinear => {
                // Deep damped polycarbonate bottom-out thock + subtle stem impact.
                let body_f = 310.0 * pitch_mul * cavity_mul;
                let sub_f = 175.0 * pitch_mul * cavity_mul;
                let attack = (t / 0.0007).min(1.0);
                let body = (TAU * body_f * t).sin() * (-t / 0.0075).exp() * 0.34
                    + (TAU * sub_f * t).sin() * (-t / 0.011).exp() * 0.24;
                let impact = (lp1 - lp2) * (-t / 0.0020).exp() * 0.30;
                (body + impact) * attack
            }
            KeySwitchProfile::HolyPandaTactile => {
                // Pronounced tactile leaf bump at 0ms + rounded bottom-out thock at 5ms.
                let bump_f = 1480.0 * pitch_mul;
                let bump = (TAU * bump_f * t).sin() * (-t / 0.0026).exp() * 0.28
                    + (noise - lp1) * (-t / 0.0014).exp() * 0.18;
                let bottom = if t >= 0.0045 {
                    let dt = t - 0.0045;
                    let f1 = 560.0 * pitch_mul * cavity_mul;
                    let f2 = 260.0 * pitch_mul * cavity_mul;
                    ((TAU * f1 * dt).sin() * 0.26 + (TAU * f2 * dt).sin() * 0.22 + lp2 * 0.20)
                        * (-dt / 0.007).exp()
                } else {
                    0.0
                };
                bump + bottom
            }
            KeySwitchProfile::QuietTopre => {
                // Silky muffled rubber-dome collapse with very gentle amplitude.
                let dome_f = 220.0 * pitch_mul * cavity_mul;
                let attack = (t / 0.0016).min(1.0);
                let thump = (TAU * dome_f * t).sin() * (-t / 0.0068).exp() * 0.24;
                let whisper = (TAU * 920.0 * pitch_mul * t).sin() * (-t / 0.0022).exp() * 0.08;
                let velvet = lp2 * (-t / 0.0045).exp() * 0.22;
                (thump + whisper + velvet) * attack
            }
        };

        let scaled = (raw * vel_mul * vol).clamp(-0.95, 0.95);
        frames.push([scaled * gain_l, scaled * gain_r]);
    }

    StereoPcm {
        sample_rate: sr,
        frames,
    }
}

// ============================================================================
// Low-Latency Shared-Mode WASAPI Micro-Player
// ============================================================================

enum PlaybackMsg {
    Buffer(StereoPcm),
    Shutdown,
}

type PlaybackStatus = Arc<Mutex<Option<String>>>;

struct WasapiPlaybackWorker {
    last_error: PlaybackStatus,
    tx: Sender<PlaybackMsg>,
    join: Option<JoinHandle<()>>,
}

impl WasapiPlaybackWorker {
    fn spawn() -> Option<Self> {
        let (tx, rx) = mpsc::channel();
        let last_error = PlaybackStatus::default();
        let report = last_error.clone();
        let join = thread::Builder::new()
            .name("glint-acoustics-wasapi".into())
            .spawn(move || playback_worker_loop(rx, report))
            .ok()?;
        Some(Self {
            tx,
            join: Some(join),
            last_error,
        })
    }

    fn send(&self, pcm: StereoPcm) -> bool {
        self.tx.send(PlaybackMsg::Buffer(pcm)).is_ok()
    }
}

impl Drop for WasapiPlaybackWorker {
    fn drop(&mut self) {
        let _ = self.tx.send(PlaybackMsg::Shutdown);
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

fn playback_worker_loop(rx: Receiver<PlaybackMsg>, report: PlaybackStatus) {
    let _com = ComGuard::enter();
    while let Ok(msg) = rx.recv() {
        match msg {
            PlaybackMsg::Shutdown => break,
            PlaybackMsg::Buffer(pcm) => {
                // Coalesce burst if user typed faster than buffer playback to avoid audio lag.
                let mut latest = pcm;
                let mut stop = false;
                while let Ok(next) = rx.try_recv() {
                    match next {
                        PlaybackMsg::Buffer(b) => latest = b,
                        PlaybackMsg::Shutdown => {
                            stop = true;
                            break;
                        }
                    }
                }
                if stop {
                    break;
                }
                let result = play_pcm_wasapi_once(&latest);
                if let Ok(mut status) = report.lock() {
                    *status = result.err();
                }
            }
        }
    }
}

fn play_pcm_wasapi_once(pcm: &StereoPcm) -> Result<(), String> {
    if pcm.frames.is_empty() {
        return Ok(());
    }
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| e.to_string())?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .map_err(|e| e.to_string())?;
        let client: IAudioClient = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| e.to_string())?;
        let mix_ptr = client.GetMixFormat().map_err(|e| e.to_string())?;
        if mix_ptr.is_null() {
            return Err("WASAPI GetMixFormat returned null".into());
        }
        let mix_fmt = std::ptr::read_unaligned(mix_ptr);
        let is_float = is_ieee_float_format(mix_ptr, &mix_fmt);
        let is_pcm16 = !is_float && mix_fmt.wBitsPerSample == 16;
        let out_channels = mix_fmt.nChannels.max(1) as usize;
        let out_rate = mix_fmt.nSamplesPerSec.max(8_000);

        let duration_hns: i64 = 200_000; // 20ms shared buffer for low-latency micro-audio.
        let init_res =
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, duration_hns, 0, mix_ptr, None);
        CoTaskMemFree(Some(mix_ptr.cast()));
        init_res.map_err(|e| e.to_string())?;

        if !is_float && !is_pcm16 {
            return Err("unsupported WASAPI mix format".into());
        }

        let buf_frames = client.GetBufferSize().map_err(|e| e.to_string())? as usize;
        let render: IAudioRenderClient = client.GetService().map_err(|e| e.to_string())?;
        let resampled = resample_stereo(&pcm.frames, pcm.sample_rate, out_rate);

        client.Start().map_err(|e| e.to_string())?;
        let mut cursor = 0usize;
        let start = Instant::now();
        while cursor < resampled.len() {
            if start.elapsed() > Duration::from_secs(1) {
                return Err("Audio output stalled".into());
            }
            let padding = client.GetCurrentPadding().map_err(|e| e.to_string())? as usize;
            let avail = buf_frames.saturating_sub(padding);
            if avail == 0 {
                thread::sleep(Duration::from_millis(2));
                continue;
            }
            let chunk = avail.min(resampled.len() - cursor);
            let dst = render.GetBuffer(chunk as u32).map_err(|e| e.to_string())?;
            write_frames_to_wasapi(
                dst,
                &resampled[cursor..cursor + chunk],
                out_channels,
                is_float,
            );
            render
                .ReleaseBuffer(chunk as u32, 0)
                .map_err(|e| e.to_string())?;
            cursor += chunk;
        }
        // Let the tail drain gently (bounded <= 180ms).
        let drain_ms =
            ((resampled.len() as f32 / out_rate as f32) * 1000.0).clamp(5.0, 180.0) as u64;
        thread::sleep(Duration::from_millis(drain_ms));
        let _ = client.Stop();
        Ok(())
    }
}

unsafe fn is_ieee_float_format(ptr: *const WAVEFORMATEX, fmt: &WAVEFORMATEX) -> bool {
    let tag = fmt.wFormatTag;
    if tag == WAVE_FORMAT_IEEE_FLOAT_TAG {
        return true;
    }
    if tag == WAVE_FORMAT_EXTENSIBLE_TAG && fmt.cbSize >= 22 {
        let ext = ptr.cast::<WAVEFORMATEXTENSIBLE>();
        let sub = std::ptr::addr_of!((*ext).SubFormat).read_unaligned();
        return sub == SUBTYPE_IEEE_FLOAT;
    }
    let _ = (WAVE_FORMAT_PCM_TAG, SUBTYPE_PCM);
    false
}

fn resample_stereo(src: &[[f32; 2]], src_rate: u32, dst_rate: u32) -> Vec<[f32; 2]> {
    if src.is_empty() || src_rate == 0 || src_rate == dst_rate {
        return src.to_vec();
    }
    let ratio = f64::from(src_rate) / f64::from(dst_rate);
    let out_len = ((src.len() as f64) / ratio).round().max(1.0) as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = (pos.floor() as usize).min(src.len() - 1);
        let next = (idx + 1).min(src.len() - 1);
        let frac = (pos - idx as f64) as f32;
        let l = src[idx][0] + (src[next][0] - src[idx][0]) * frac;
        let r = src[idx][1] + (src[next][1] - src[idx][1]) * frac;
        out.push([l, r]);
    }
    out
}

unsafe fn write_frames_to_wasapi(
    dst: *mut u8,
    frames: &[[f32; 2]],
    out_channels: usize,
    is_float: bool,
) {
    if is_float {
        let slice = std::slice::from_raw_parts_mut(dst.cast::<f32>(), frames.len() * out_channels);
        for (i, &[l, r]) in frames.iter().enumerate() {
            let base = i * out_channels;
            if out_channels == 1 {
                slice[base] = (l + r) * 0.5;
            } else {
                slice[base] = l;
                slice[base + 1] = r;
                for ch in 2..out_channels {
                    slice[base + ch] = 0.0;
                }
            }
        }
    } else {
        let slice = std::slice::from_raw_parts_mut(dst.cast::<i16>(), frames.len() * out_channels);
        for (i, &[l, r]) in frames.iter().enumerate() {
            let base = i * out_channels;
            let li = (l.clamp(-1.0, 1.0) * 32767.0).round() as i16;
            let ri = (r.clamp(-1.0, 1.0) * 32767.0).round() as i16;
            if out_channels == 1 {
                slice[base] = ((i32::from(li) + i32::from(ri)) / 2) as i16;
            } else {
                slice[base] = li;
                slice[base + 1] = ri;
                for ch in 2..out_channels {
                    slice[base + ch] = 0;
                }
            }
        }
    }
}

// ============================================================================
// Acoustics Controller
// ============================================================================

/// Stateful controller for Feature #45 Tactile Spatial Micro-Audio & Mechanical Key Feedback.
pub struct AcousticsController {
    config: AcousticsConfig,
    in_voice_call: bool,
    gaming_yield_active: bool,
    presentation_mode: bool,
    stroke_counter: u32,
    worker: Option<WasapiPlaybackWorker>,
    played_count: u64,
}

impl Default for AcousticsController {
    fn default() -> Self {
        Self::new()
    }
}

impl AcousticsController {
    pub fn new() -> Self {
        Self {
            config: AcousticsConfig::default(), // Strictly OFF by default!
            in_voice_call: false,
            gaming_yield_active: false,
            presentation_mode: false,
            stroke_counter: 0,
            worker: None,
            played_count: 0,
        }
    }

    pub fn config(&self) -> &AcousticsConfig {
        &self.config
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.config.enabled = enabled;
        if !enabled {
            // Immediately stop background playback thread -> 0 threads & 0% CPU when disabled.
            self.worker = None;
        }
    }

    pub fn set_key_profile(&mut self, profile: KeySwitchProfile) {
        self.config.key_profile = profile;
    }

    pub fn set_mechanical_keys_enabled(&mut self, enabled: bool) {
        self.config.mechanical_keys_enabled = enabled;
    }

    pub fn set_volume(&mut self, volume: f32) {
        if volume.is_finite() {
            self.config.volume = volume.clamp(0.0, 1.0);
            if self.is_suppressed() {
                self.worker = None;
            }
        }
    }

    pub fn set_suppression_context(
        &mut self,
        in_voice_call: bool,
        gaming_yield_active: bool,
        presentation_mode: bool,
    ) {
        self.in_voice_call = in_voice_call;
        self.gaming_yield_active = gaming_yield_active;
        self.presentation_mode = presentation_mode;
        if self.is_suppressed() {
            self.worker = None;
        }
    }

    /// True whenever acoustics must remain silent (disabled, call active, gaming yield, or presentation).
    pub fn is_suppressed(&self) -> bool {
        if !self.config.enabled || self.config.volume <= 0.001 || self.presentation_mode {
            return true;
        }
        if self.config.mute_during_calls && self.in_voice_call {
            return true;
        }
        if self.config.mute_during_gaming_yield && self.gaming_yield_active {
            return true;
        }
        false
    }

    pub(crate) fn last_error(&self) -> Option<String> {
        self.worker.as_ref()?.last_error.lock().ok()?.clone()
    }

    pub fn has_active_worker(&self) -> bool {
        self.worker.is_some()
    }

    pub fn played_count(&self) -> u64 {
        self.played_count
    }

    /// Triggers a Glint Glass UI sound cue if enabled and unsuppressed.
    pub fn play_ui_cue(
        &mut self,
        cue: UiSoundCue,
        pan: f32,
        output_to_wasapi: bool,
    ) -> Option<StereoPcm> {
        if self.is_suppressed() || !self.config.ui_sounds_enabled {
            return None;
        }
        let pcm = synthesize_ui_cue(cue, self.config.volume, pan);
        self.played_count = self.played_count.saturating_add(1);
        if output_to_wasapi {
            if self.worker.is_none() {
                self.worker = WasapiPlaybackWorker::spawn();
            }
            if !self.worker.as_ref()?.send(pcm.clone()) {
                self.worker = None;
                return None;
            }
        }
        Some(pcm)
    }

    /// Triggers a spatialized mechanical keystroke sound if enabled and unsuppressed.
    pub fn play_keystroke(&mut self, vk_code: u32, output_to_wasapi: bool) -> Option<StereoPcm> {
        if self.is_suppressed() || !self.config.mechanical_keys_enabled {
            return None;
        }
        self.stroke_counter = self.stroke_counter.wrapping_add(1);
        let pcm = synthesize_key_click(
            self.config.key_profile,
            vk_code,
            self.stroke_counter,
            self.config.volume,
        );
        self.played_count = self.played_count.saturating_add(1);
        if output_to_wasapi {
            if self.worker.is_none() {
                self.worker = WasapiPlaybackWorker::spawn();
            }
            if let Some(worker) = &self.worker {
                let _ = worker.send(pcm.clone());
            }
        }
        Some(pcm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acoustics_defaults_strictly_off_and_auto_mutes_during_calls_and_gaming() {
        let mut ctrl = AcousticsController::new();
        assert!(
            !ctrl.config().enabled,
            "Feature #45 must be strictly opt-in!"
        );
        assert!(ctrl.is_suppressed());
        assert!(!ctrl.has_active_worker());
        assert!(ctrl.play_ui_cue(UiSoundCue::Snap, 0.0, false).is_none());

        // Enable opt-in acoustics.
        ctrl.set_enabled(true);
        ctrl.set_mechanical_keys_enabled(true);
        assert!(!ctrl.is_suppressed());
        assert!(ctrl.play_ui_cue(UiSoundCue::Snap, 0.0, false).is_some());
        assert!(ctrl.play_keystroke(0x41, false).is_some());

        // Auto-muted during active voice call.
        ctrl.set_suppression_context(true, false, false);
        assert!(ctrl.is_suppressed());
        assert!(ctrl.play_ui_cue(UiSoundCue::Pin, 0.0, false).is_none());

        // Auto-muted during Gaming Auto-Yield (#20).
        ctrl.set_suppression_context(false, true, false);
        assert!(ctrl.is_suppressed());
        assert!(ctrl.play_keystroke(0x20, false).is_none());

        // Auto-muted during Presentation Mode.
        ctrl.set_suppression_context(false, false, true);
        assert!(ctrl.is_suppressed());
    }

    #[test]
    fn procedural_ui_cues_and_mechanical_switches_generate_clean_spatial_pcm() {
        for cue in [
            UiSoundCue::Snap,
            UiSoundCue::Pin,
            UiSoundCue::Capture,
            UiSoundCue::Complete,
            UiSoundCue::Error,
        ] {
            let pcm = synthesize_ui_cue(cue, 0.4, 0.0);
            assert_eq!(pcm.sample_rate, SYNTH_SAMPLE_RATE);
            assert!(!pcm.frames.is_empty());
            assert!(pcm.peak_abs() > 0.01, "{cue:?} was silent");
            assert!(pcm.peak_abs() < 0.96, "{cue:?} clipped");
            assert_eq!(pcm.to_i16_interleaved().len(), pcm.frames.len() * 2);
        }

        for profile in KeySwitchProfile::ALL {
            let left_key = synthesize_key_click(profile, 0x51 /* Q */, 1, 0.5);
            let right_key = synthesize_key_click(profile, 0x50 /* P */, 1, 0.5);
            let (ll, lr) = left_key.rms_left_right();
            let (rl, rr) = right_key.rms_left_right();
            assert!(
                ll > lr,
                "{profile:?} left key Q must pan left: L={ll} R={lr}"
            );
            assert!(
                rr > rl,
                "{profile:?} right key P must pan right: L={rl} R={rr}"
            );
        }

        // Consecutive keystrokes must have micro-pitch variation (never identical robotic buffers).
        let a = synthesize_key_click(KeySwitchProfile::HolyPandaTactile, 0x46, 1, 0.5);
        let b = synthesize_key_click(KeySwitchProfile::HolyPandaTactile, 0x46, 2, 0.5);
        assert_ne!(a.frames, b.frames);
    }
}
