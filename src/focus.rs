//! The focus session owns one locally generated sound loop. The dock uses
//! retained visuals, so pointer polling does no painting or window discovery.
use super::*;
use std::sync::OnceLock;

pub const SESSION: u64 = 25 * 60;
pub fn active(s: &State) -> bool {
    s.timer.is_some_and(|(_, n)| n == SESSION)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sound {
    #[default]
    Brown,
    White,
    Off,
}
impl Sound {
    pub fn next(self) -> Self {
        match self {
            Self::Brown => Self::White,
            Self::White => Self::Off,
            Self::Off => Self::Brown,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Brown => "Brown",
            Self::White => "White",
            Self::Off => "Silent",
        }
    }
}
pub fn draw(c: &Canvas, s: &State) {
    let Some((until, n)) = s.timer else { return };
    let left = until
        .saturating_duration_since(Instant::now())
        .as_secs_f32();
    let progress = (left / n as f32).clamp(0., 1.);
    let ink = 0xff9ce5d0;
    c.fill(b(7., 6., 30., 30.), 15., 0x2225cfb3);
    c.sym("\u{e823}", b(7., 6., 30., 30.), 16, ink);
    // Keep the stop and sound controls in place when a call starts mid-session.
    if s.suite_ui.pill_cam_active {
        c.fill(b(27., 5., 8., 8.), 4., 0xff3ce589);
    }
    if s.suite_ui.pill_mic_active {
        c.fill(
            b(27., 29., 8., 8.),
            4.,
            if s.suite_ui.pill_mic_muted {
                0xffff6b7a
            } else {
                0xffffba6b
            },
        );
    }
    c.bold("Focus", b(47., 3., 58., 25.), 14, WHITE);
    c.mid(
        &s.remaining().unwrap_or_default(),
        b(109., 3., 61., 25.),
        16,
        ink,
    );
    c.fill(b(48., 30., 117., 3.), 1.5, 0x24ffffff);
    c.fill(b(48., 30., (117. * progress).max(3.), 3.), 1.5, ink);
    c.fill(b(180., 5., 99., 32.), 16., 0x13ffffff);
    c.sym(
        if s.soundscape == Sound::Off {
            "\u{e74f}"
        } else {
            "\u{e995}"
        },
        b(185., 5., 28., 32.),
        14,
        DIM,
    );
    c.mid(s.soundscape.label(), b(211., 5., 61., 32.), 13, WHITE);
    c.fill(b(285., 5., 32., 32.), 16., 0x19ffd9ae);
    c.fill(b(295.5, 15.5, 11., 11.), 3., 0xffffd6a9);
}
pub fn control(x: f32) -> Action {
    match x {
        x if x >= 282. => Action::Focus(SESSION),
        x if x >= 177. => Action::Soundscape,
        _ => Action::Show(Mode::Day),
    }
}

// PlaySound uses its own asynchronous playback thread. Keep buffers alive
// even if a device disappears during playback. 384 KB per requested color.
#[link(name = "winmm")]
unsafe extern "system" {
    fn PlaySoundW(data: *const u16, module: usize, flags: u32) -> i32;
}
const RATE: u32 = 24_000;
const SAMPLES: usize = 8 * RATE as usize;
fn loop_wave(kind: Sound) -> Vec<u8> {
    const FADE: usize = 4096;
    let mut buf = Vec::with_capacity(44 + SAMPLES * 2);
    let len = SAMPLES as u32 * 2;
    buf.extend(b"RIFF");
    buf.extend((36 + len).to_le_bytes());
    buf.extend(b"WAVEfmt ");
    buf.extend(16u32.to_le_bytes());
    buf.extend([1, 0, 1, 0]);
    buf.extend(RATE.to_le_bytes());
    buf.extend((RATE * 2).to_le_bytes());
    buf.extend([2, 0, 16, 0]);
    buf.extend(b"data");
    buf.extend(len.to_le_bytes());
    let mut random = 0xab8317cbu32;
    let mut brown = 0f32;
    let mut sample = || {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        let noise = random as i32 as f32 / 2147483648.;
        match kind {
            Sound::White => noise * 735.,
            Sound::Brown => {
                brown = 0.988 * brown + noise * 173.;
                brown
            }
            Sound::Off => 0.,
        }
    };
    let head: [f32; FADE] = std::array::from_fn(|_| sample());
    for i in 0..SAMPLES {
        let raw = sample();
        let j = i + FADE;
        let value = if j >= SAMPLES {
            let k = j - SAMPLES;
            let (a, b) = (k as f32 / FADE as f32 * std::f32::consts::FRAC_PI_2).sin_cos();
            raw * b + head[k] * a
        } else {
            raw
        };
        buf.extend((value as i16).to_le_bytes());
    }
    buf
}
pub struct Audio(Sound);
impl Default for Audio {
    fn default() -> Self {
        Self(Sound::Off)
    }
}
impl Audio {
    pub fn set(&mut self, want: Sound) -> bool {
        if self.0 == want {
            return true;
        }
        if self.0 != Sound::Off {
            unsafe {
                PlaySoundW(std::ptr::null(), 0, 0);
            }
            self.0 = Sound::Off;
        }
        static BROWN: OnceLock<Vec<u8>> = OnceLock::new();
        static WHITE: OnceLock<Vec<u8>> = OnceLock::new();
        let cache = match want {
            Sound::Off => return true,
            Sound::Brown => &BROWN,
            Sound::White => &WHITE,
        };
        let wave = cache.get_or_init(|| loop_wave(want));
        // SND_ASYNC | SND_NODEFAULT | SND_MEMORY | SND_LOOP
        if unsafe { PlaySoundW(wave.as_ptr().cast(), 0, 0x000f) } == 0 {
            return false;
        }
        self.0 = want;
        true
    }
}
impl Drop for Audio {
    fn drop(&mut self) {
        self.set(Sound::Off);
    }
}

// Bit positions match the six dock HIT rectangles in View::region.
pub const ALL: u8 = 63;
pub const CENTER: u8 = 2;
const APPS: u8 = 4;
fn side_at(l: &Layout, x: f32, y: f32) -> u8 {
    // The app row's hover margin reaches into the bottom of Today.
    if l.media.has(x, y) {
        return 0;
    }
    for (rect, mask) in [
        (l.apps, APPS),
        (l.status, 16),
        (l.date, 1),
        (l.cpu, 8),
        (l.desk, 32),
    ] {
        if x >= rect.x - 2.
            && x < rect.x + rect.w + 2.
            && y >= rect.y - 5.
            && y <= rect.y + rect.h + 11.
        {
            return mask;
        }
    }
    0
}
impl View {
    pub fn focus_mask(&mut self, mask: u8) -> Result<()> {
        if self.visible_pills == mask {
            return Ok(());
        }
        let diff = self.visible_pills ^ mask;
        let show = |bit: u8, layer: &Layer| -> Result<()> {
            if diff & bit == 0 {
                return Ok(());
            }
            let visible = mask & bit != 0;
            self.scene.opacity(
                layer,
                if visible { 1. } else { 0. },
                if visible { 95 } else { 145 },
            )
        };
        show(1, &self.date.base)?;
        show(4, &self.apps)?;
        show(8, &self.cpu)?;
        show(16, &self.status)?;
        show(32, &self.desk)?;
        if diff & APPS != 0 {
            for icon in &self.icons {
                show(APPS, icon)?;
            }
        }
        self.visible_pills = mask;
        self.orbit_skin(100)?;
        if mask & APPS == 0 && self.hover.is_some() {
            self.cancel_preview();
            self.lift(None)?;
        }
        self.region(
            self.retired.is_some()
                || self.closing.is_some()
                || self.panel.is_some()
                || self.fly.is_some(),
        );
        Ok(())
    }
    pub fn focus_reflow(&self) -> Result<()> {
        if self.visible_pills & APPS == 0 {
            for l in self.icons.iter().chain(std::iter::once(&self.apps)) {
                l.node.StopAnimation(h!("Opacity"))?;
                l.node.SetOpacity(0.)?;
            }
        }
        Ok(())
    }
}
impl App {
    pub fn focus_audio(&mut self) {
        let desired = if active(&self.s) && !self.s.demo && !self.hidden {
            self.s.soundscape
        } else {
            Sound::Off
        };
        if !self.session_audio.set(desired) {
            self.s.soundscape = Sound::Off;
        }
    }
    pub fn focus_tick(&mut self) -> Result<()> {
        let mut mask = CENTER;
        if self.dock_drag.is_some() || self.v.peek.is_some() {
            mask |= APPS;
        }
        if let Some(f) = &self.v.fly {
            mask |= match f.bay {
                Some(Bay::Status) => 16,
                Some(Bay::Clock) => 1,
                Some(Bay::Desktop) => 32,
                Some(Bay::Activity) => 8,
                Some(Bay::Center) => CENTER,
                None if matches!(f.owner, Owner::App(_) | Owner::Start | Owner::Live(_)) => APPS,
                _ => 0,
            };
        }
        let mut p = POINT::default();
        if unsafe { GetCursorPos(&mut p).is_ok() && ScreenToClient(self.v.hwnd, &mut p).as_bool() }
        {
            let (x, y) = (
                p.x as f32 / self.v.screen.scale,
                p.y as f32 / self.v.screen.scale,
            );
            if !self
                .v
                .fly
                .as_ref()
                .is_some_and(|f| f.layer.bounds.has(x, y))
                && !(self.v.panel.is_some() && self.v.layout.main.has(x, y))
            {
                mask |= side_at(&self.v.layout, x, y);
            }
        }
        self.v.focus_mask(mask)
    }
    pub fn session_change(&mut self) -> Result<()> {
        if let Some(listener) = &self.listener {
            listener.focused(active(&self.s));
        }
        self.focus_audio();
        self.edge.reset();
        self.track_edges();
        if active(&self.s) {
            self.close_expose(false);
            self.suspend_notice()?;
            if self.s.mode != Mode::Bar {
                self.mode(Mode::Bar)?;
            }
            self.restore_focus();
            self.v.focus_mask(CENTER)?;
        } else {
            self.v.focus_mask(ALL)?;
            self.present()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hovering_reveals_only_the_selected_control() {
        for w in [1420., 1440., 1920., 2560.] {
            for slots in [1, 8, 20, 36] {
                let l = Layout::new(w, 807., Mode::Bar).with_pins(slots);
                for (a, mask) in [
                    (l.date, 1),
                    (l.apps, APPS),
                    (l.status, 16),
                    (l.cpu, 8),
                    (l.desk, 32),
                ] {
                    assert_eq!(side_at(&l, a.x + 0.5 * a.w, a.y + a.h * 0.5), mask);
                    assert_eq!(side_at(&l, a.x + 0.5 * a.w, 817.), mask);
                    assert_eq!(side_at(&l, a.x + 0.5 * a.w, a.y - 13.), 0);
                }
                // Today sits above the app row. Its centerline reaches the
                // apps at the seam and stays there to the screen edge.
                let x = l.media.x + 0.5 * l.media.w;
                assert_eq!(side_at(&l, x, l.media.y + l.media.h * 0.5), 0);
                assert_eq!(side_at(&l, x, l.apps.y - 1.), 0);
                assert_eq!(side_at(&l, x, l.apps.y + 1.), APPS);
                assert_eq!(side_at(&l, x, 817.), APPS);
            }
        }
    }
    #[test]
    fn timer_is_not_a_focus_session() {
        let mut s = State::new(true, true);
        s.focus(300);
        assert!(!active(&s));
        s.focus(SESSION);
        assert!(active(&s));
        assert_eq!(control(310.), Action::Focus(SESSION));
        assert_eq!(Sound::Brown.next().next(), Sound::Off);
        s.focus(SESSION);
        assert!(!active(&s));
    }
    #[test]
    fn quiet_seamless_pcm_and_spectral_difference() {
        for color in [Sound::Brown, Sound::White] {
            let wav = loop_wave(color);
            assert_eq!(wav.len(), 44 + SAMPLES * 2);
            assert_eq!(&wav[8..12], b"WAVE");
            let x: Vec<f32> = wav[44..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&p| i16::from_le_bytes(p) as f32)
                .collect();
            let energy = x.iter().map(|v| v * v).sum::<f32>();
            let correlation = x.windows(2).map(|w| w[0] * w[1]).sum::<f32>() / energy;
            let rms = (energy / (x.len() as f32)).sqrt();
            assert!((350.0..850.).contains(&rms));
            assert!(x.iter().all(|v| v.abs() < 4500.));
            assert!(if color == Sound::Brown {
                correlation > 0.95
            } else {
                correlation.abs() < 0.02
            });
            let max_step = if color == Sound::Brown { 240. } else { 1480. };
            assert!((x[0] - x.last().unwrap()).abs() < max_step);
        }
    }
}
