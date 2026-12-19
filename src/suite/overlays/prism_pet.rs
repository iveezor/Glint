//! Feature #50: Interactive Desktop Ambient Companion (Opt-In Nightfall Origami Prism / Fox).
//!
//! Strictly hidden & disabled by default (`opt-in`). When enabled:
//! - Pure mathematical Nightfall Origami Prism & Luminescent Fox geometric vector sprite
//!   perched gracefully atop the active dock capsule.
//! - Deterministic second-order spring physics smoothly tracking cursor gaze, curling up
//!   to nap during Focus sessions, and performing a joyful spring hop with Glacier starlight
//!   burst particles upon task or Pomodoro completion.
//! - Yields at **0.0% CPU** (short-circuiting all physics & particle updates with
//!   `needs_repaint = false`) when disabled, during Gaming Auto-Yield (`#20`), or under
//!   `ReduceMotion`.

use crate::{
    paint::{b, Box2},
    theme_studio::{ResponsiveMetrics, ThemeTokens},
};
use serde::{Deserialize, Serialize};

const MAX_STARLIGHT_PARTICLES: usize = 32;
const CELEBRATION_BURST_COUNT: usize = 18;
const CELEBRATION_DURATION_SECS: f32 = 1.65;

/// Nightfall Glacier starlight particle palette.
const STARLIGHT_PALETTE: [u32; 4] = [0xffa7_ccff, 0xffb8_f2ff, 0xfffa_fbfd, 0xffff_ba8e];

// ============================================================================
// Deterministic Spring Physics & PRNG
// ============================================================================

/// Second-order damped harmonic oscillator (`a = k*(target - x) - c*v`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Spring1D {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
    pub stiffness: f32,
    pub damping: f32,
}

impl Spring1D {
    pub const fn new(initial: f32, stiffness: f32, damping: f32) -> Self {
        Self {
            value: initial,
            velocity: 0.0,
            target: initial,
            stiffness,
            damping,
        }
    }

    /// Semi-implicit Euler integration with clamped `dt` for unconditional stability.
    pub fn step(&mut self, dt_secs: f32) {
        let dt = dt_secs.clamp(0.0, 0.05);
        if dt <= 0.0 {
            return;
        }
        let force = self.stiffness * (self.target - self.value) - self.damping * self.velocity;
        self.velocity += force * dt;
        self.value += self.velocity * dt;
    }

    pub fn is_settled(&self, eps: f32) -> bool {
        (self.target - self.value).abs() <= eps && self.velocity.abs() <= eps
    }
}

/// Deterministic 2D spring used for smooth cursor gaze tracking.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Spring2D {
    pub x: Spring1D,
    pub y: Spring1D,
}

impl Spring2D {
    pub const fn new(stiffness: f32, damping: f32) -> Self {
        Self {
            x: Spring1D::new(0.0, stiffness, damping),
            y: Spring1D::new(0.0, stiffness, damping),
        }
    }

    pub fn set_target(&mut self, tx: f32, ty: f32) {
        self.x.target = tx;
        self.y.target = ty;
    }

    pub fn step(&mut self, dt_secs: f32) {
        self.x.step(dt_secs);
        self.y.step(dt_secs);
    }
}

/// Pure deterministic xorshift64 PRNG for reproducible Glacier starlight bursts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DeterministicRng(u64);

impl DeterministicRng {
    const fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9e37_79b9_7f4a_7c15
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    /// Returns a uniform float in `[0.0, 1.0)`.
    fn next_unit(&mut self) -> f32 {
        let bits = (self.next_u64() >> 40) as u32;
        bits as f32 / (1u32 << 24) as f32
    }
}

// ============================================================================
// Companion Species, Moods, Particles & Geometry
// ============================================================================

/// Selectable minimalist Nightfall origami companion form.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompanionSpecies {
    #[default]
    OrigamiPrism,
    LuminescentFox,
}

/// Behavioral state of the ambient companion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompanionMood {
    #[default]
    Hidden,
    Perching,
    Gazing,
    Napping,
    Celebrating,
}

/// Per-frame environment inputs for the Prism Companion state machine.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PrismTickContext {
    /// Current pointer coordinates in logical DIPs, if cursor is on this monitor.
    pub cursor_dip: Option<(f32, f32)>,
    /// True during active Focus Studio / Pomodoro sessions (companion curls up to nap).
    pub focus_active: bool,
    /// True when Gaming Auto-Yield (`#20`) is active (strict 0% CPU yield).
    pub gaming_yielding: bool,
    /// True when user enabled Reduce Motion (strict 0% CPU yield / static rest).
    pub reduce_motion: bool,
}

/// Result returned from `PrismCompanion::step` indicating whether any repaint is needed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrismStepOutcome {
    /// Disabled, Gaming Auto-Yield, or Reduce Motion: 0% CPU, zero physics executed.
    YieldedZeroCpu,
    /// Active & stepped; caller should repaint companion overlay when `needs_repaint` is true.
    Updated { needs_repaint: bool },
}

impl PrismStepOutcome {
    pub const fn needs_repaint(self) -> bool {
        matches!(
            self,
            Self::Updated {
                needs_repaint: true
            }
        )
    }
}

/// Single Glacier starlight particle emitted on task or Pomodoro celebration.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct StarlightParticle {
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
    pub age: f32,
    pub lifetime: f32,
    pub size: f32,
    pub alpha: f32,
    pub argb: u32,
}

/// Single flat-shaded origami polygon facet ready for Direct2D path rendering.
#[derive(Clone, Debug, PartialEq)]
pub struct PrismFacet {
    pub points: Vec<(f32, f32)>,
    pub fill_argb: u32,
    pub rim_argb: u32,
}

/// Complete computed vector sprite frame anchored atop the dock capsule.
#[derive(Clone, Debug, PartialEq)]
pub struct CompanionGeometry {
    pub bounds: Box2,
    pub anchor: (f32, f32),
    pub mood: CompanionMood,
    pub species: CompanionSpecies,
    pub facets: Vec<PrismFacet>,
    pub eye_left: (f32, f32),
    pub eye_right: (f32, f32),
    pub glow_radius: f32,
    pub glow_alpha: f32,
}

/// Stateful controller for Feature #50 Interactive Desktop Ambient Companion.
pub struct PrismCompanion {
    enabled: bool,
    species: CompanionSpecies,
    mood: CompanionMood,
    anchor_fraction_x: f32,
    clock_secs: f32,
    celebration_remaining_secs: f32,
    celebration_count: u32,
    gaze: Spring2D,
    hop: Spring1D,
    curl: Spring1D,
    tilt: Spring1D,
    particles: Vec<StarlightParticle>,
    rng: DeterministicRng,
}

impl Default for PrismCompanion {
    fn default() -> Self {
        Self::new()
    }
}

impl PrismCompanion {
    /// Creates the companion strictly **disabled & hidden** by default (opt-in Feature #50).
    pub const fn new() -> Self {
        Self {
            enabled: false,
            species: CompanionSpecies::OrigamiPrism,
            mood: CompanionMood::Hidden,
            anchor_fraction_x: 0.5,
            clock_secs: 0.0,
            celebration_remaining_secs: 0.0,
            celebration_count: 0,
            gaze: Spring2D::new(72.0, 14.0),
            hop: Spring1D::new(0.0, 180.0, 16.0),
            curl: Spring1D::new(0.0, 48.0, 12.0),
            tilt: Spring1D::new(0.0, 90.0, 15.0),
            particles: Vec::new(),
            rng: DeterministicRng::new(0x50_676c_696e_7450),
        }
    }

    /// Deterministic seed override for reproducible testing.
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.rng = DeterministicRng::new(seed);
        self
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn is_visible(&self) -> bool {
        self.enabled && self.mood != CompanionMood::Hidden
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if enabled {
            if self.mood == CompanionMood::Hidden {
                self.mood = CompanionMood::Perching;
            }
        } else {
            self.mood = CompanionMood::Hidden;
            self.reset_motion();
        }
    }

    pub fn reset_motion(&mut self) {
        self.celebration_remaining_secs = 0.0;
        self.particles.clear();
        self.hop = Spring1D::new(0.0, 180.0, 16.0);
        self.tilt = Spring1D::new(0.0, 90.0, 16.0);
        self.curl = Spring1D::new(0.0, 48.0, 12.0);
        self.gaze = Spring2D::new(72.0, 14.0);
        if self.enabled {
            self.mood = CompanionMood::Perching;
        }
    }

    pub fn species(&self) -> CompanionSpecies {
        self.species
    }

    pub fn set_species(&mut self, species: CompanionSpecies) {
        self.species = species;
    }

    pub fn mood(&self) -> CompanionMood {
        self.mood
    }

    pub fn gaze(&self) -> (f32, f32) {
        (self.gaze.x.value, self.gaze.y.value)
    }

    pub fn hop_offset(&self) -> f32 {
        self.hop.value
    }

    pub fn curl_amount(&self) -> f32 {
        self.curl.value
    }

    pub fn particles(&self) -> &[StarlightParticle] {
        &self.particles
    }

    pub fn celebration_count(&self) -> u32 {
        self.celebration_count
    }

    /// Sets horizontal perch position along the dock capsule (`0.15..=0.85`, default `0.5` center).
    pub fn set_anchor_fraction_x(&mut self, frac: f32) {
        if frac.is_finite() {
            self.anchor_fraction_x = frac.clamp(0.15, 0.85);
        }
    }

    /// Computes the companion's perch point resting cleanly atop the dock capsule.
    pub fn perch_anchor(&self, metrics: &ResponsiveMetrics) -> (f32, f32) {
        let dock = metrics.dock_band();
        let x = (dock.x + dock.w * self.anchor_fraction_x).clamp(
            metrics.safe_margin_x + 28.0,
            metrics.viewport_w - metrics.safe_margin_x - 28.0,
        );
        let y = (dock.y - 2.0).max(metrics.safe_margin_top + 44.0);
        (x, y)
    }

    /// Triggers a Glacier starlight burst & joyful hop (task completion / Pomodoro streak).
    /// Returns `false` if the companion is currently disabled (opt-in respected!).
    pub fn trigger_celebration(&mut self, metrics: &ResponsiveMetrics) -> bool {
        if !self.enabled {
            return false;
        }
        self.mood = CompanionMood::Celebrating;
        self.celebration_remaining_secs = CELEBRATION_DURATION_SECS;
        self.celebration_count = self.celebration_count.saturating_add(1);
        self.hop.velocity = -155.0; // Upward spring impulse in DIPs/sec.
        self.tilt.velocity = 4.2;

        let (ax, ay) = self.perch_anchor(metrics);
        let origin_y = ay - 18.0;
        for i in 0..CELEBRATION_BURST_COUNT {
            if self.particles.len() >= MAX_STARLIGHT_PARTICLES {
                self.particles.remove(0);
            }
            // Fan starlight particles smoothly in an upper arc (-155° .. -25°).
            let frac = i as f32 / (CELEBRATION_BURST_COUNT.saturating_sub(1).max(1) as f32);
            let jitter = (self.rng.next_unit() - 0.5) * 0.24;
            let angle = -std::f32::consts::PI * (0.14 + 0.72 * frac) + jitter;
            let speed = 55.0 + self.rng.next_unit() * 85.0;
            let lifetime = 0.75 + self.rng.next_unit() * 0.65;
            let size = 2.5 + self.rng.next_unit() * 3.5;
            let argb = STARLIGHT_PALETTE[i % STARLIGHT_PALETTE.len()];
            self.particles.push(StarlightParticle {
                x: ax + (self.rng.next_unit() - 0.5) * 8.0,
                y: origin_y,
                vx: angle.cos() * speed,
                vy: angle.sin() * speed,
                age: 0.0,
                lifetime,
                size,
                alpha: 1.0,
                argb,
            });
        }
        true
    }

    /// Advances the deterministic spring-physics & starlight particle simulation.
    ///
    /// Returns `PrismStepOutcome::YieldedZeroCpu` immediately (zero math, zero CPU) whenever
    /// disabled, Gaming Auto-Yield (`#20`) is active, or `ReduceMotion` is enabled.
    pub fn step(
        &mut self,
        dt_secs: f32,
        metrics: &ResponsiveMetrics,
        ctx: PrismTickContext,
    ) -> PrismStepOutcome {
        if !self.enabled || ctx.gaming_yielding || ctx.reduce_motion {
            if !self.enabled {
                self.mood = CompanionMood::Hidden;
                self.particles.clear();
            }
            return PrismStepOutcome::YieldedZeroCpu;
        }

        // Keep the spring integrator stable but age the burst in real time,
        // including a long gap while the dock was tucked away.
        let elapsed = dt_secs.max(0.0);
        let dt = elapsed.min(0.05);
        self.clock_secs += elapsed;
        if elapsed > CELEBRATION_DURATION_SECS && self.celebration_remaining_secs > 0.0 {
            self.reset_motion();
        }
        let (ax, ay) = self.perch_anchor(metrics);

        // Determine active mood & spring targets.
        if self.celebration_remaining_secs > 0.0 {
            self.celebration_remaining_secs = (self.celebration_remaining_secs - elapsed).max(0.0);
            self.mood = CompanionMood::Celebrating;
            self.curl.target = 0.0;
            self.hop.target = 0.0;
            self.gaze.set_target(0.0, -0.35);
            self.tilt.target = 0.0;
        } else if ctx.focus_active {
            self.mood = CompanionMood::Napping;
            self.curl.target = 1.0;
            self.hop.target = 4.0;
            self.gaze.set_target(0.0, 0.25);
            self.tilt.target = -0.14;
        } else if let Some((cx, cy)) = ctx.cursor_dip {
            let dx = (cx - ax) / 240.0;
            let dy = (cy - (ay - 18.0)) / 240.0;
            let dist_sq = dx * dx + dy * dy;
            if dist_sq < 4.5 {
                self.mood = CompanionMood::Gazing;
                self.gaze
                    .set_target(dx.clamp(-1.0, 1.0), dy.clamp(-1.0, 1.0));
                self.tilt.target = (dx * 0.16).clamp(-0.22, 0.22);
            } else {
                self.mood = CompanionMood::Perching;
                self.gaze.set_target(0.0, 0.0);
                self.tilt.target = 0.0;
            }
            self.curl.target = 0.0;
            self.hop.target = (self.clock_secs * 1.8).sin() * 1.6;
        } else {
            self.mood = CompanionMood::Perching;
            self.curl.target = 0.0;
            self.gaze.set_target(0.0, 0.0);
            self.tilt.target = 0.0;
            self.hop.target = (self.clock_secs * 1.8).sin() * 1.6;
        }

        // Integrate springs deterministically.
        self.gaze.step(dt);
        self.hop.step(dt);
        self.curl.step(dt);
        self.tilt.step(dt);

        // Step starlight burst particles with gentle buoyancy + gravity settle.
        const GRAVITY_DIPS_S2: f32 = 125.0;
        for p in &mut self.particles {
            p.age += elapsed;
            p.vy += GRAVITY_DIPS_S2 * dt;
            p.vx *= (1.0 - 1.4 * dt).max(0.0);
            p.x += p.vx * dt;
            p.y += p.vy * dt;
            let life_frac = (p.age / p.lifetime.max(0.01)).clamp(0.0, 1.0);
            let inv = 1.0 - life_frac;
            p.alpha = inv * inv;
        }
        self.particles.retain(|p| p.age < p.lifetime);

        PrismStepOutcome::Updated {
            needs_repaint: true,
        }
    }

    /// Generates pure Nightfall vector origami polygon geometry anchored cleanly above the dock.
    pub fn build_geometry(
        &self,
        metrics: &ResponsiveMetrics,
        tokens: &ThemeTokens,
    ) -> CompanionGeometry {
        let (ax, ay) = self.perch_anchor(metrics);
        let curl = self.curl.value.clamp(0.0, 1.0);
        let cy = (ay - 18.0 + self.hop.value + curl * 5.0)
            .clamp(metrics.safe_margin_top + 20.0, ay - 6.0);
        let cx = ax + self.gaze.x.value * 3.0;
        let tilt = self.tilt.value;
        let (sin_t, cos_t) = tilt.sin_cos();

        let rot = |lx: f32, ly: f32| -> (f32, f32) {
            (cx + lx * cos_t - ly * sin_t, cy + lx * sin_t + ly * cos_t)
        };

        let height_scale = 1.0 - 0.32 * curl;
        let width_scale = 1.0 + 0.16 * curl;
        let primary = tokens.palette.accent_primary;
        let rim = tokens.palette.rim_top;
        let surface = tokens.palette.surface_top;
        let warm = tokens.palette.accent_warm;

        let facets = match self.species {
            CompanionSpecies::OrigamiPrism => {
                let top = rot(0.0, -16.0 * height_scale);
                let left = rot(-14.0 * width_scale, 2.0);
                let right = rot(14.0 * width_scale, 2.0);
                let center = rot(
                    self.gaze.x.value * 2.5,
                    -2.0 * height_scale + self.gaze.y.value * 2.0,
                );
                let bottom = rot(0.0, 14.0 * height_scale);
                vec![
                    PrismFacet {
                        points: vec![top, left, center],
                        fill_argb: primary,
                        rim_argb: rim,
                    },
                    PrismFacet {
                        points: vec![top, center, right],
                        fill_argb: 0xffd0_e8ff,
                        rim_argb: rim,
                    },
                    PrismFacet {
                        points: vec![left, bottom, center],
                        fill_argb: surface,
                        rim_argb: primary,
                    },
                    PrismFacet {
                        points: vec![center, bottom, right],
                        fill_argb: tokens.palette.surface_bottom,
                        rim_argb: primary,
                    },
                ]
            }
            CompanionSpecies::LuminescentFox => {
                let ear_l = rot(-11.0 * width_scale, -16.0 * height_scale);
                let ear_r = rot(11.0 * width_scale, -16.0 * height_scale);
                let crown = rot(0.0, -7.0 * height_scale);
                let cheek_l = rot(-14.0 * width_scale, 2.0);
                let cheek_r = rot(14.0 * width_scale, 2.0);
                let snout = rot(self.gaze.x.value * 2.0, 12.0 * height_scale);
                let tail_tip = rot(18.0 * width_scale, 8.0 - 4.0 * (1.0 - curl));
                vec![
                    PrismFacet {
                        points: vec![ear_l, cheek_l, crown],
                        fill_argb: warm,
                        rim_argb: rim,
                    },
                    PrismFacet {
                        points: vec![ear_r, crown, cheek_r],
                        fill_argb: warm,
                        rim_argb: rim,
                    },
                    PrismFacet {
                        points: vec![crown, cheek_l, snout, cheek_r],
                        fill_argb: primary,
                        rim_argb: rim,
                    },
                    PrismFacet {
                        points: vec![cheek_r, snout, tail_tip],
                        fill_argb: 0xffe8_f4ff,
                        rim_argb: primary,
                    },
                ]
            }
        };

        let eye_dx = self.gaze.x.value * 2.2;
        let eye_dy = self.gaze.y.value * 1.4;
        let eye_left = rot(-4.5 + eye_dx, -1.5 * height_scale + eye_dy);
        let eye_right = rot(4.5 + eye_dx, -1.5 * height_scale + eye_dy);

        let w = 44.0;
        let h = 40.0;
        let bounds = b(
            (cx - w * 0.5).clamp(0.0, (metrics.viewport_w - w).max(0.0)),
            (cy - h * 0.5).clamp(0.0, (metrics.dock_band().y - h).max(0.0)),
            w,
            h,
        );

        let glow_alpha = match self.mood {
            CompanionMood::Hidden => 0.0,
            CompanionMood::Napping => 0.28 + 0.10 * (self.clock_secs * 1.1).sin(),
            CompanionMood::Celebrating => 0.85,
            CompanionMood::Perching | CompanionMood::Gazing => 0.52,
        };

        CompanionGeometry {
            bounds,
            anchor: (ax, ay),
            mood: self.mood,
            species: self.species,
            facets,
            eye_left,
            eye_right,
            glow_radius: if self.mood == CompanionMood::Celebrating {
                30.0
            } else {
                20.0
            },
            glow_alpha,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme_studio::MaterialFamily;

    #[test]
    fn prism_pet_is_disabled_by_default_and_yields_at_zero_cpu() {
        let mut pet = PrismCompanion::new();
        let m = ResponsiveMetrics::for_viewport(1920, 1080, 96);

        assert!(!pet.is_enabled());
        assert!(!pet.is_visible());
        assert_eq!(pet.mood(), CompanionMood::Hidden);
        assert!(!pet.trigger_celebration(&m));
        assert_eq!(
            pet.step(0.016, &m, PrismTickContext::default()),
            PrismStepOutcome::YieldedZeroCpu
        );

        // Once opted in, Gaming Auto-Yield and ReduceMotion MUST both yield at 0% CPU!
        pet.set_enabled(true);
        assert!(pet.is_visible());
        assert_eq!(
            pet.step(
                0.016,
                &m,
                PrismTickContext {
                    gaming_yielding: true,
                    ..Default::default()
                }
            ),
            PrismStepOutcome::YieldedZeroCpu
        );
        assert_eq!(
            pet.step(
                0.016,
                &m,
                PrismTickContext {
                    reduce_motion: true,
                    ..Default::default()
                }
            ),
            PrismStepOutcome::YieldedZeroCpu
        );
    }

    #[test]
    fn prism_pet_physics_are_deterministic_and_cover_gaze_nap_and_starlight_celebration() {
        let m = ResponsiveMetrics::for_viewport(1920, 1080, 96);
        let tokens = MaterialFamily::NightfallObsidian.default_tokens();

        let run_sim = |species: CompanionSpecies| -> (CompanionGeometry, Vec<StarlightParticle>, (f32, f32), f32) {
            let mut pet = PrismCompanion::new().with_seed(42);
            pet.set_species(species);
            pet.set_enabled(true);
            let (ax, ay) = pet.perch_anchor(&m);

            // Gaze right toward cursor for 20 frames.
            for _ in 0..20 {
                let out = pet.step(
                    0.016,
                    &m,
                    PrismTickContext {
                        cursor_dip: Some((ax + 180.0, ay - 90.0)),
                        ..Default::default()
                    },
                );
                assert!(out.needs_repaint());
            }
            assert_eq!(pet.mood(), CompanionMood::Gazing);
            let gaze_after = pet.gaze();
            assert!(gaze_after.0 > 0.25, "expected positive right gaze: {gaze_after:?}");

            // Focus session curls companion up to nap.
            for _ in 0..45 {
                pet.step(
                    0.016,
                    &m,
                    PrismTickContext {
                        focus_active: true,
                        ..Default::default()
                    },
                );
            }
            assert_eq!(pet.mood(), CompanionMood::Napping);
            let nap_curl = pet.curl_amount();
            assert!(nap_curl > 0.7, "expected curled nap state: {nap_curl}");

            // Trigger Glacier starlight celebration burst.
            assert!(pet.trigger_celebration(&m));
            assert_eq!(pet.particles().len(), CELEBRATION_BURST_COUNT);
            for _ in 0..10 {
                pet.step(0.016, &m, PrismTickContext::default());
            }
            assert_eq!(pet.mood(), CompanionMood::Celebrating);
            let particles_mid = pet.particles().to_vec();
            let geom = pet.build_geometry(&m, &tokens);

            // Advance 120 frames (~2.0s) so all starlight particles decay and prune cleanly to 0.
            for _ in 0..120 {
                pet.step(0.016, &m, PrismTickContext::default());
            }
            assert!(pet.particles().is_empty(), "particles must auto-prune");
            (geom, particles_mid, gaze_after, nap_curl)
        };

        // Determinism check: two independent runs produce bitwise-identical geometry & particles.
        let run_a = run_sim(CompanionSpecies::OrigamiPrism);
        let run_b = run_sim(CompanionSpecies::OrigamiPrism);
        assert_eq!(run_a, run_b);
        assert_eq!(run_a.0.facets.len(), 4);

        // LuminescentFox also generates valid 4-facet vector geometry.
        let fox = run_sim(CompanionSpecies::LuminescentFox);
        assert_eq!(fox.0.facets.len(), 4);
    }

    #[test]
    fn prism_pet_perches_above_dock_without_overlap_across_all_nine_resolutions() {
        let tokens = MaterialFamily::NightfallObsidian.default_tokens();
        let mut pet = PrismCompanion::new();
        pet.set_enabled(true);
        for (w, h, dpi) in [
            (1280, 720, 96),
            (1366, 768, 96),
            (1920, 1080, 96),
            (1920, 1080, 120),
            (2560, 1440, 144),
            (3440, 1440, 96),
            (3840, 2160, 192),
            (1080, 1920, 96),
            (1080, 1920, 144),
        ] {
            let m = ResponsiveMetrics::for_viewport(w, h, dpi);
            let geom = pet.build_geometry(&m, &tokens);
            assert!(
                m.is_non_overlapping(geom.bounds),
                "Prism pet overlapped dock or clipped at {w}x{h}@{dpi}: {:?}",
                geom.bounds
            );
        }
    }
}
