//! The sample-domain chain, run on the playback thread for every buffer without allocating.
//!
//! Order: pre-amp, equalizer (tone first, so later level decisions see it); compressor; mono (before
//! virtualizer and crossfeed, which model one speaker pair);
//! virtualizer, crossfeed; balance (after crossfeed, which would otherwise leak the louder side back);
//! volume boost; limiter last, so it sees every boost.

use crate::prelude::*;

use crate::compressor::{Compressor, CompressorSettings};
use crate::dither::Dither;
use crate::spatial::Virtualizer;
use crate::types::{EqBand, EqKind, NamedPreset, PresetKind};

pub(crate) const CH_BOTH: i32 = 0;
pub(crate) const CH_LEFT: i32 = 1;
pub(crate) const CH_RIGHT: i32 = 2;

const MAX_CHANNELS: usize = 8;
/// Most stereo filters run in one pass over a block ([`Biquad::run2_chain`]).
/// Five fits in 27 NEON registers (zero spills) and splits a 10-band equalizer into two passes.
const CHAIN: usize = 5;
/// Attenuation of the quiet side at balance ±1 (then muted); linear in dB in between.
const BALANCE_RANGE_DB: f64 = 24.0;
/// Mono sum gain (-3 dB): uncorrelated material keeps its level; centred gains 3 dB for the limiter.
const MONO_SUM: f64 = core::f64::consts::FRAC_1_SQRT_2;
/// The bass boost preset's low shelf: half-gain point and gentle slope (lifts bass, leaves voices).
const BASS_HZ: f32 = 100.0;
const BASS_SLOPE: f32 = 0.8;
pub const VOLUME_BOOST_MAX_DB: f64 = 12.0;
/// Limiter soft knee width, centred on the threshold; below it the limiter is bit-exact.
const KNEE_DB: f64 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    pub kind: EqKind,
    pub freq: f64,
    pub gain_db: f64,
    /// Q, or the slope S for the `*ShelfSlope` kinds.
    pub q: f64,
    /// `CH_BOTH`, `CH_LEFT` or `CH_RIGHT`.
    pub channel: i32,
}

/// `v` unless NaN or infinite (which would poison filter state).
#[inline]
fn finite(v: f64, fallback: f64) -> f64 {
    if v.is_finite() {
        v
    } else {
        fallback
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    /// Channel bitmask this filter applies to.
    chans: u8,
}

impl Biquad {
    /// Frames after which what it kept of older ones is a millionth of it, by its slowest pole.
    fn memory_frames(&self) -> f64 {
        let half = self.a1 / 2.0;
        let d = half * half - self.a2;
        let pole = if d > 0.0 { half.abs() + d.sqrt() } else { self.a2.max(0.0).sqrt() };
        if pole <= 0.0 { 0.0 } else { (1e-6f64).ln() / pole.min(1.0 - 1e-9).ln() }
    }

    /// One transposed direct form II step with state `s`.
    #[inline(always)]
    fn tick(&self, s: &mut [f64; 2], x: f64) -> f64 {
        let y = self.b0 * x + s[0];
        s[0] = self.b1 * x - self.a1 * y + s[1];
        s[1] = self.b2 * x - self.a2 * y;
        y
    }

    /// [`Biquad::tick`] over a channel's samples in place, the state kept in registers.
    #[inline]
    fn run(&self, s: &mut [f64; 2], x: &mut [f64]) {
        let (b0, b1, b2, a1, a2) = (self.b0, self.b1, self.b2, self.a1, self.a2);
        let [mut s0, mut s1] = *s;
        for v in x.iter_mut() {
            let i = *v;
            let y = b0 * i + s0;
            s0 = b1 * i - a1 * y + s1;
            s1 = b2 * i - a2 * y;
            *v = y;
        }
        *s = [s0, s1];
    }

    /// [`Biquad::tick`] over one channel of interleaved stereo pairs, state kept in registers.
    #[inline]
    fn run_side(&self, s: &mut [f64; 2], pairs: &mut [[f64; 2]], ch: usize) {
        let (b0, b1, b2, a1, a2) = (self.b0, self.b1, self.b2, self.a1, self.a2);
        let [mut s0, mut s1] = *s;
        for p in pairs.iter_mut() {
            let i = p[ch];
            let y = b0 * i + s0;
            s0 = b1 * i - a1 * y + s1;
            s1 = b2 * i - a2 * y;
            p[ch] = y;
        }
        *s = [s0, s1];
    }

    /// [`Biquad::run`] over interleaved stereo pairs: two channels that do not wait on each other.
    #[inline]
    fn run2(&self, s: &mut [[f64; 2]], pairs: &mut [[f64; 2]]) {
        #[cfg(target_arch = "aarch64")]
        {
            use core::arch::aarch64::*;
            // SAFETY: NEON is part of every aarch64 target; pointers come from valid `[f64; 2]` pairs.
            unsafe {
                let (b0, b1, b2, a1, a2) = (vdupq_n_f64(self.b0), vdupq_n_f64(self.b1), vdupq_n_f64(self.b2), vdupq_n_f64(self.a1), vdupq_n_f64(self.a2));
                let mut s0 = vcombine_f64(vdup_n_f64(s[0][0]), vdup_n_f64(s[1][0]));
                let mut s1 = vcombine_f64(vdup_n_f64(s[0][1]), vdup_n_f64(s[1][1]));
                for p in pairs.iter_mut() {
                    let x = vld1q_f64(p.as_ptr());
                    let y = vaddq_f64(vmulq_f64(b0, x), s0);
                    s0 = vaddq_f64(vsubq_f64(vmulq_f64(b1, x), vmulq_f64(a1, y)), s1);
                    s1 = vsubq_f64(vmulq_f64(b2, x), vmulq_f64(a2, y));
                    vst1q_f64(p.as_mut_ptr(), y);
                }
                s[0] = [vgetq_lane_f64::<0>(s0), vgetq_lane_f64::<0>(s1)];
                s[1] = [vgetq_lane_f64::<1>(s0), vgetq_lane_f64::<1>(s1)];
            }
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            let (b0, b1, b2, a1, a2) = (self.b0, self.b1, self.b2, self.a1, self.a2);
            let ([mut l0, mut l1], [mut r0, mut r1]) = (s[0], s[1]);
            for p in pairs.iter_mut() {
                let (i, j) = (p[0], p[1]);
                let y = b0 * i + l0;
                let z = b0 * j + r0;
                l0 = b1 * i - a1 * y + l1;
                r0 = b1 * j - a1 * z + r1;
                l1 = b2 * i - a2 * y;
                r1 = b2 * j - a2 * z;
                *p = [y, z];
            }
            (s[0], s[1]) = ([l0, l1], [r0, r1]);
        }
    }

    /// The first `N` filters of `fs` in series over interleaved stereo pairs in one pass, pipelined
    /// across adjacent frames so filter `k` processes frame `t - k` while filter `0` processes frame `t`.
    /// Every filter sees the exact same inputs in the same order with the same non-fused arithmetic, so
    /// the output is bit-for-bit identical while all `N` filters execute in parallel.
    #[cfg(not(target_arch = "aarch64"))]
    #[inline(always)]
    fn run2_chain<const N: usize>(fs: &[Biquad], st: &mut [[[f64; 2]; MAX_CHANNELS]], pairs: &mut [[f64; 2]]) {
        let fs: [Biquad; N] = fs[..N].try_into().expect("N filters");
        let mut s: [[[f64; 2]; 2]; N] = core::array::from_fn(|k| [st[k][0], st[k][1]]);
        let step = |f: &Biquad, s: &mut [[f64; 2]; 2], x: [f64; 2]| -> [f64; 2] {
            let (i, j) = (x[0], x[1]);
            let y = f.b0 * i + s[0][0];
            let z = f.b0 * j + s[1][0];
            s[0][0] = f.b1 * i - f.a1 * y + s[0][1];
            s[1][0] = f.b1 * j - f.a1 * z + s[1][1];
            s[0][1] = f.b2 * i - f.a2 * y;
            s[1][1] = f.b2 * j - f.a2 * z;
            [y, z]
        };
        let len = pairs.len();
        if len < N {
            for p in pairs.iter_mut() {
                let mut x = *p;
                for k in 0..N {
                    x = step(&fs[k], &mut s[k], x);
                }
                *p = x;
            }
        } else {
            let mut pipe = [[0.0f64; 2]; N];
            for (t, &pair) in pairs.iter().enumerate().take(N - 1) {
                for k in (1..=t).rev() {
                    pipe[k] = step(&fs[k], &mut s[k], pipe[k - 1]);
                }
                pipe[0] = step(&fs[0], &mut s[0], pair);
            }
            for t in (N - 1)..len {
                let mut next = [[0.0f64; 2]; N];
                let x = pairs[t];
                next[N - 1] = step(&fs[N - 1], &mut s[N - 1], pipe[N - 2]);
                for k in 1..N - 1 {
                    next[k] = step(&fs[k], &mut s[k], pipe[k - 1]);
                }
                next[0] = step(&fs[0], &mut s[0], x);
                pairs[t - (N - 1)] = next[N - 1];
                pipe = next;
            }
            for r in 0..N - 1 {
                pairs[len - (N - 1) + r] = step(&fs[N - 1], &mut s[N - 1], pipe[N - 2]);
                for k in ((r + 1)..N - 1).rev() {
                    pipe[k] = step(&fs[k], &mut s[k], pipe[k - 1]);
                }
            }
        }
        for (s, st) in s.iter().zip(st.iter_mut()) {
            (st[0], st[1]) = (s[0], s[1]);
        }
    }

    /// [`Biquad::run2_chain`] with left and right as the two lanes of one NEON register, pipelined
    /// across adjacent frames. Coefficients are packed two per register (`vmulq_laneq_f64`) so all
    /// filters and states stay in registers with zero spills. Separate multiplies and adds (never
    /// fused), so the result is bit-exact.
    #[cfg(target_arch = "aarch64")]
    #[inline(always)]
    fn run2_chain<const N: usize>(fs: &[Biquad], st: &mut [[[f64; 2]; MAX_CHANNELS]], pairs: &mut [[f64; 2]]) {
        use core::arch::aarch64::*;
        // SAFETY: NEON is part of every aarch64 target; pointers come from valid `[f64; 2]` pairs.
        unsafe {
            let pair = |l: f64, r: f64| vcombine_f64(vdup_n_f64(l), vdup_n_f64(r));
            let b01: [float64x2_t; N] = core::array::from_fn(|k| pair(fs[k].b0, fs[k].b1));
            let b2a1: [float64x2_t; N] = core::array::from_fn(|k| pair(fs[k].b2, fs[k].a1));
            // Pack a2 pairs across consecutive filters: 3 registers for N = 5 instead of 5.
            let a2p: [float64x2_t; 3] = [
                pair(fs[0].a2, if N > 1 { fs[1].a2 } else { 0.0 }),
                pair(if N > 2 { fs[2].a2 } else { 0.0 }, if N > 3 { fs[3].a2 } else { 0.0 }),
                pair(if N > 4 { fs[4].a2 } else { 0.0 }, 0.0),
            ];
            let mut s0: [float64x2_t; N] = core::array::from_fn(|k| pair(st[k][0][0], st[k][1][0]));
            let mut s1: [float64x2_t; N] = core::array::from_fn(|k| pair(st[k][0][1], st[k][1][1]));
            macro_rules! tick {
                ($k:expr, $x:expr) => {{
                    let x = $x;
                    let y = vaddq_f64(vmulq_laneq_f64::<0>(x, b01[$k]), s0[$k]);
                    s0[$k] = vaddq_f64(vsubq_f64(vmulq_laneq_f64::<1>(x, b01[$k]), vmulq_laneq_f64::<1>(y, b2a1[$k])), s1[$k]);
                    let a2y = if $k % 2 == 0 { vmulq_laneq_f64::<0>(y, a2p[$k / 2]) } else { vmulq_laneq_f64::<1>(y, a2p[$k / 2]) };
                    s1[$k] = vsubq_f64(vmulq_laneq_f64::<0>(x, b2a1[$k]), a2y);
                    y
                }};
            }
            let len = pairs.len();
            if len < N {
                for p in pairs.iter_mut() {
                    let mut x = vld1q_f64(p.as_ptr());
                    for k in 0..N {
                        x = tick!(k, x);
                    }
                    vst1q_f64(p.as_mut_ptr(), x);
                }
            } else {
                let mut pipe = [vdupq_n_f64(0.0); N];
                for (t, p) in pairs.iter().enumerate().take(N - 1) {
                    for k in (1..=t).rev() {
                        pipe[k] = tick!(k, pipe[k - 1]);
                    }
                    pipe[0] = tick!(0, vld1q_f64(p.as_ptr()));
                }
                let ptr = pairs.as_mut_ptr();
                for t in (N - 1)..len {
                    let x = vld1q_f64((*ptr.add(t)).as_ptr());
                    let y = tick!(N - 1, pipe[N - 2]);
                    vst1q_f64((*ptr.add(t - (N - 1))).as_mut_ptr(), y);
                    for k in (1..N - 1).rev() {
                        pipe[k] = tick!(k, pipe[k - 1]);
                    }
                    pipe[0] = tick!(0, x);
                }
                for r in 0..N - 1 {
                    let y = tick!(N - 1, pipe[N - 2]);
                    vst1q_f64((*ptr.add(len - (N - 1) + r)).as_mut_ptr(), y);
                    for k in ((r + 1)..N - 1).rev() {
                        pipe[k] = tick!(k, pipe[k - 1]);
                    }
                }
            }
            for k in 0..N {
                st[k][0] = [vgetq_lane_f64::<0>(s0[k]), vgetq_lane_f64::<0>(s1[k])];
                st[k][1] = [vgetq_lane_f64::<1>(s0[k]), vgetq_lane_f64::<1>(s1[k])];
            }
        }
    }

    /// RBJ cookbook filters.
    fn new(rate: f64, band: &Band) -> Self {
        let a = 10f64.powf(band.gain_db / 40.0);
        let w = 2.0 * core::f64::consts::PI * band.freq / rate;
        let (sin, cos) = (w.sin(), w.cos());
        let q = band.q.clamp(0.05, 40.0);
        let alpha = sin / (2.0 * q);
        let slope_alpha = || {
            let s = band.q.clamp(0.05, 1.0);
            sin / 2.0 * ((a + 1.0 / a) * (1.0 / s - 1.0) + 2.0).max(0.0).sqrt()
        };
        let low_shelf = |k: f64| {
            (
                a * ((a + 1.0) - (a - 1.0) * cos + k),
                2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                a * ((a + 1.0) - (a - 1.0) * cos - k),
                (a + 1.0) + (a - 1.0) * cos + k,
                -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                (a + 1.0) + (a - 1.0) * cos - k,
            )
        };
        let high_shelf = |k: f64| {
            (
                a * ((a + 1.0) + (a - 1.0) * cos + k),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                a * ((a + 1.0) + (a - 1.0) * cos - k),
                (a + 1.0) - (a - 1.0) * cos + k,
                2.0 * ((a - 1.0) - (a + 1.0) * cos),
                (a + 1.0) - (a - 1.0) * cos - k,
            )
        };
        let (b0, b1, b2, a0, a1, a2) = match band.kind {
            EqKind::LowShelf => low_shelf(2.0 * a.sqrt() * alpha),
            EqKind::HighShelf => high_shelf(2.0 * a.sqrt() * alpha),
            EqKind::LowShelfSlope => low_shelf(2.0 * a.sqrt() * slope_alpha()),
            EqKind::HighShelfSlope => high_shelf(2.0 * a.sqrt() * slope_alpha()),
            EqKind::LowPass => ((1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            EqKind::HighPass => ((1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            // Constant 0 dB peak gain.
            EqKind::BandPass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            EqKind::Notch => (1.0, -2.0 * cos, 1.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            EqKind::AllPass => (1.0 - alpha, -2.0 * cos, 1.0 + alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            EqKind::Peaking => (1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a),
        };
        let chans = match band.channel {
            CH_LEFT => 0b0000_0001,
            CH_RIGHT => 0b0000_0010,
            _ => u8::MAX,
        };
        Biquad { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0, chans }
    }
}

/// The normalised `[b0, b1, b2, a1, a2]` the chain uses for `band`, for filter design code.
pub(crate) fn band_coefficients(rate: f64, band: &Band) -> [f64; 5] {
    let b = Biquad::new(rate, band);
    [b.b0, b.b1, b.b2, b.a1, b.a2]
}

/// The dB gain of `band`'s biquad at `freq` and `rate`.
pub(crate) fn band_db(rate: f64, band: &Band, freq: f64) -> f64 {
    let c = band_coefficients(rate, band);
    let w = core::f64::consts::TAU * freq / rate;
    let (c1, s1, c2, s2) = (w.cos(), w.sin(), (2.0 * w).cos(), (2.0 * w).sin());
    let (nr, ni) = (c[0] + c[1] * c1 + c[2] * c2, -(c[1] * s1 + c[2] * s2));
    let (dr, di) = (1.0 + c[3] * c1 + c[4] * c2, -(c[3] * s1 + c[4] * s2));
    10.0 * ((nr * nr + ni * ni) / (dr * dr + di * di)).max(1e-30).log10()
}

/// bs2b's cutoff and level limits.
/// bs2b's level limits, dB.
const CROSSFEED_DB: (f64, f64) = (1.0, 15.0);
/// bs2b's default setting (`BS2B_DEFAULT_CLEVEL`): 700 Hz, 4.5 dB, the crossfeed nori offers.
const CROSSFEED_HZ: f64 = 700.0;
pub const CROSSFEED_NATURAL_DB: f64 = 4.5;

/// bs2b headphone crossfeed (Boris Mikhaylov): each ear gets the other channel low-passed at `cut_hz`,
/// `level_db` down in the bass, with a compensating high shelf on the direct path. Stereo only.
#[derive(Clone, Copy, Default)]
struct Crossfeed {
    a0_lo: f64,
    b1_lo: f64,
    a0_hi: f64,
    a1_hi: f64,
    b1_hi: f64,
    gain: f64,
    lo: [f64; 2],
    hi: [f64; 2],
    last: [f64; 2],
}

impl Crossfeed {
    fn new(rate: f64, level_db: f64) -> Self {
        let level_db = finite(level_db, CROSSFEED_NATURAL_DB).clamp(CROSSFEED_DB.0, CROSSFEED_DB.1);
        let cut_hz = CROSSFEED_HZ.min(rate * 0.45);
        let gb_lo = level_db * -5.0 / 6.0 - 3.0;
        let gb_hi = level_db / 6.0 - 3.0;
        let g_lo = 10f64.powf(gb_lo / 20.0);
        let g_hi = 1.0 - 10f64.powf(gb_hi / 20.0);
        let cut_hi = cut_hz * 2f64.powf((gb_lo - 20.0 * g_hi.log10()) / 12.0);
        let x_lo = (-2.0 * core::f64::consts::PI * cut_hz / rate).exp();
        let x_hi = (-2.0 * core::f64::consts::PI * cut_hi / rate).exp();
        Crossfeed {
            a0_lo: g_lo * (1.0 - x_lo),
            b1_lo: x_lo,
            a0_hi: 1.0 - g_hi * (1.0 - x_hi),
            a1_hi: -x_hi,
            b1_hi: x_hi,
            gain: 1.0 / (1.0 - g_hi + g_lo),
            ..Default::default()
        }
    }

    /// Same coefficients (state ignored).
    fn same(&self, o: &Crossfeed) -> bool {
        (self.a0_lo, self.b1_lo, self.a0_hi, self.a1_hi, self.b1_hi, self.gain) == (o.a0_lo, o.b1_lo, o.a0_hi, o.a1_hi, o.b1_hi, o.gain)
    }

    #[inline]
    fn frame(&mut self, l: f64, r: f64) -> (f64, f64) {
        for (c, x) in [l, r].into_iter().enumerate() {
            self.lo[c] = self.a0_lo * x + self.b1_lo * self.lo[c];
            self.hi[c] = self.a0_hi * x + self.a1_hi * self.last[c] + self.b1_hi * self.hi[c];
            self.last[c] = x;
        }
        ((self.hi[0] + self.lo[1]) * self.gain, (self.hi[1] + self.lo[0]) * self.gain)
    }
}

/// Look-ahead peak limiter: the gain follows the incoming frame while output comes from the delay line.
/// Below the knee the gain is exactly 1, so samples pass bit-exact (only delayed).
struct Limiter {
    /// Ring of `frames * channels`.
    delay: Vec<f64>,
    pos: usize,
    frames: usize,
    channels: usize,
    thresh_lin: f64,
    thresh_db: f64,
    knee_start: f64,
    knee_end: f64,
    attack: f64,
    release: f64,
    decay: f64,
    /// Peak hold for the look-ahead length, so release waits until the peak has left the delay line.
    env: f64,
    hold: usize,
    /// `curve(env)`, recomputed only when the envelope moves.
    want: f64,
    gain: f64,
    /// Smallest gain in the last buffer (UI meter).
    meter: f64,
}

/// `clone_from` keeps the delay line's memory (a change of the sound copies the state without allocating).
impl Clone for Limiter {
    fn clone(&self) -> Self {
        Limiter { delay: self.delay.clone(), ..*self }
    }

    fn clone_from(&mut self, o: &Self) {
        let mut delay = core::mem::take(&mut self.delay);
        delay.clone_from(&o.delay);
        *self = Limiter { delay, ..*o };
    }
}

impl Limiter {
    fn frames_for(rate: f64, lookahead_ms: f64) -> usize {
        ((finite(lookahead_ms, 5.0).clamp(0.5, 20.0) / 1000.0 * rate) as usize).max(1)
    }

    fn new(rate: f64, channels: usize, frames: usize) -> Self {
        let mut l = Limiter {
            delay: vec![0.0; frames * channels],
            pos: 0,
            frames,
            channels,
            thresh_lin: 1.0,
            thresh_db: 0.0,
            knee_start: 1.0,
            knee_end: 1.0,
            attack: 1.0,
            release: 1.0,
            decay: 1.0,
            env: 0.0,
            hold: 0,
            want: 1.0,
            gain: 1.0,
            meter: 1.0,
        };
        l.tune(rate, 0.0, 100.0);
        l
    }

    /// Retunes coefficients, keeping the delay line and gain.
    fn tune(&mut self, rate: f64, thresh_db: f64, release_ms: f64) {
        let thresh_db = finite(thresh_db, -1.0).clamp(-40.0, 0.0);
        let per_sample = (-1.0 / (finite(release_ms, 100.0).clamp(5.0, 2000.0) / 1000.0 * rate)).exp();
        self.thresh_db = thresh_db;
        self.thresh_lin = 10f64.powf(thresh_db / 20.0);
        self.knee_start = 10f64.powf((thresh_db - KNEE_DB / 2.0) / 20.0);
        self.knee_end = 10f64.powf((thresh_db + KNEE_DB / 2.0) / 20.0);
        // Within 0.1 % of the target over the look-ahead.
        self.attack = 1.0 - 0.001f64.powf(1.0 / self.frames as f64);
        self.release = 1.0 - per_sample;
        self.decay = per_sample;
        self.want = self.curve(self.env);
    }

    fn release_ms(&self, rate: f64) -> f64 {
        -1000.0 / (self.decay.ln() * rate)
    }

    /// Static curve: 1 below the knee, quadratic through it, hard ceiling above.
    #[inline]
    fn curve(&self, env: f64) -> f64 {
        if env <= self.knee_start {
            1.0
        } else if env >= self.knee_end {
            self.thresh_lin / env // = 10^(-(env_db - thresh_db)/20), without the logarithms
        } else {
            let over = 20.0 * env.log10() - self.thresh_db + KNEE_DB / 2.0;
            10f64.powf(-(over * over / (2.0 * KNEE_DB)) / 20.0)
        }
    }

    /// The gain follower after a frame peaking at `peak`; the state is passed in so a block keeps it in
    /// registers.
    #[inline(always)]
    fn follow(&self, peak: f64, env: &mut f64, hold: &mut usize, want: &mut f64, gain: &mut f64) {
        if peak >= *env {
            (*env, *hold) = (peak, self.frames);
            *want = self.curve(*env);
        } else if *hold > 0 {
            *hold -= 1;
        } else {
            *env *= self.decay;
            *want = self.curve(*env);
        }
        let want = *want;
        // At rest (the usual case) the gain stays 1 without its update.
        if want != 1.0 || *gain != 1.0 {
            *gain += (want - *gain) * if want < *gain { self.attack } else { self.release };
            if *gain > 1.0 - 1e-7 {
                *gain = 1.0; // snap back to bit-exact
            }
        }
    }

    /// The gain for the frame leaving the delay line, peaking at `leaving`. The follower lands within
    /// 0.1 %, which can still overshoot a large peak (up to 0.13 dB): the leaving frame's gain is also
    /// held to the curve for its own peak.
    #[inline(always)]
    fn leaving_gain(&self, leaving: f64, gain: f64) -> f64 {
        if leaving * gain > self.knee_start {
            gain.min(self.curve(leaving))
        } else {
            gain
        }
    }

    #[inline]
    fn frame(&mut self, x: &mut [f64]) {
        let peak = x.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        let (mut env, mut hold, mut want, mut gain) = (self.env, self.hold, self.want, self.gain);
        self.follow(peak, &mut env, &mut hold, &mut want, &mut gain);
        (self.env, self.hold, self.want, self.gain) = (env, hold, want, gain);
        let slot = self.pos * self.channels;
        let leaving = self.delay[slot..slot + self.channels].iter().fold(0.0f64, |m, v| m.max(v.abs()));
        let gain = self.leaving_gain(leaving, self.gain);
        for (c, v) in x.iter_mut().enumerate() {
            let out = self.delay[slot + c];
            self.delay[slot + c] = *v;
            *v = out * gain;
        }
        self.pos = if self.pos + 1 == self.frames { 0 } else { self.pos + 1 };
        self.meter = self.meter.min(self.gain);
    }

    /// [`Limiter::frame`] over interleaved stereo pairs, walking the delay ring in contiguous runs.
    fn block2(&mut self, pairs: &mut [[f64; 2]]) {
        let mut delay = core::mem::take(&mut self.delay);
        let (mut pos, mut env, mut hold, mut want, mut gain, mut meter) = (self.pos, self.env, self.hold, self.want, self.gain, self.meter);
        let (frames, knee_start, decay) = (self.frames, self.knee_start, self.decay);
        let slots = delay.as_chunks_mut::<2>().0;
        let mut at = 0;
        while at < pairs.len() {
            let run = (frames - pos).min(pairs.len() - at);
            let p_run = &mut pairs[at..at + run];
            let s_run = &mut slots[pos..pos + run];
            // Below the knee at rest the limiter only delays: the gain stays 1 and the envelope follows the
            // peaks as in `follow`, so a lower threshold later still finds them.
            let below = |&[l, r]: &[f64; 2]| l.abs() <= knee_start && r.abs() <= knee_start;
            let quiet = gain == 1.0 && env <= knee_start && s_run.iter().all(below) && {
                let (mut e, mut h) = (env, hold);
                let calm = p_run.iter().all(|p| {
                    let peak = p[0].abs().max(p[1].abs());
                    if peak >= e {
                        (e, h) = (peak, frames);
                    } else if h > 0 {
                        h -= 1;
                    } else {
                        e *= decay;
                    }
                    below(p)
                });
                if calm {
                    (env, hold) = (e, h);
                }
                calm
            };
            if quiet {
                p_run.swap_with_slice(s_run);
            } else {
                for (p, slot) in p_run.iter_mut().zip(s_run.iter_mut()) {
                    self.follow(p[0].abs().max(p[1].abs()), &mut env, &mut hold, &mut want, &mut gain);
                    let g = self.leaving_gain(slot[0].abs().max(slot[1].abs()), gain);
                    let out = core::mem::replace(slot, *p);
                    *p = [out[0] * g, out[1] * g];
                    meter = meter.min(gain);
                }
            }
            pos += run;
            if pos == frames {
                pos = 0;
            }
            at += run;
        }
        (self.pos, self.env, self.hold, self.want, self.gain, self.meter) = (pos, env, hold, want, gain, meter);
        self.delay = delay;
    }

    fn reset(&mut self) {
        self.delay.fill(0.0);
        (self.pos, self.env, self.hold, self.want, self.gain, self.meter) = (0, 0.0, 0, 1.0, 1.0, 1.0);
    }
}

/// Crossfade length from the old chain to the new after a settings change.
const CHANGE_FADE_MS: f64 = 10.0;

/// One configuration of the chain with its state; two run side by side during a change fade.
struct Stages {
    channels: usize,
    /// Only bands that change something.
    filters: Vec<Biquad>,
    /// Per filter, per channel.
    state: Vec<[[f64; 2]; MAX_CHANNELS]>,
    preamp: f64,
    compressor: Option<Compressor>,
    virtualizer: Option<Virtualizer>,
    crossfeed: Option<Crossfeed>,
    mono: bool,
    balance: (f64, f64),
    /// Volume boost, linear.
    boost: f64,
    limiter: Option<Limiter>,
}

/// `clone_from` keeps the memory of every buffer.
impl Clone for Stages {
    fn clone(&self) -> Self {
        Stages { filters: self.filters.clone(), state: self.state.clone(), virtualizer: self.virtualizer.clone(), limiter: self.limiter.clone(), ..*self }
    }

    fn clone_from(&mut self, o: &Self) {
        let (mut filters, mut state, mut virtualizer, mut limiter) = (core::mem::take(&mut self.filters), core::mem::take(&mut self.state), self.virtualizer.take(), self.limiter.take());
        filters.clone_from(&o.filters);
        state.clone_from(&o.state);
        virtualizer.clone_from(&o.virtualizer);
        limiter.clone_from(&o.limiter);
        *self = Stages { filters, state, virtualizer, limiter, ..*o };
    }
}

impl Stages {
    /// Each channel keeps the history of its unchanged filter prefix. A band on the
    /// other side can appear or disappear without changing this channel's signal.
    fn set_filters(&mut self, filters: impl Iterator<Item = Biquad>) {
        // Build the new chain in the same buffers so repeated retunes reuse the space.
        let len = self.filters.len();
        self.filters.extend(filters);
        let (old, new) = self.filters.split_at(len);
        self.state.resize(self.filters.len(), Default::default());
        let (history, fresh) = self.state.split_at_mut(len);
        for ch in 0..self.channels {
            let bit = 1u8 << ch;
            let before = old.iter().zip(history.iter()).filter(|(f, _)| f.chans & bit != 0);
            let after = new.iter().zip(fresh.iter_mut()).filter(|(f, _)| f.chans & bit != 0);
            for ((a, src), (b, dst)) in before.zip(after) {
                // Both route here. Only the coefficients matter for this channel.
                if (Biquad { chans: b.chans, ..*a }) != *b {
                    break;
                }
                dst[ch] = src[ch];
            }
        }
        self.filters.drain(..len);
        self.state.drain(..len);
    }

    fn is_identity(&self) -> bool {
        self.filters.is_empty()
            && self.compressor.is_none()
            && self.virtualizer.is_none()
            && self.boost == 1.0
            && self.crossfeed.is_none()
            && self.limiter.is_none()
            && !self.mono
            && self.balance == (1.0, 1.0)
            && (self.preamp - 1.0).abs() < 1e-6
    }

    /// Whether the two sound the same (a retuned limiter glides by itself, so it does not count).
    fn sounds_like(&self, o: &Stages) -> bool {
        self.filters == o.filters
            && self.preamp == o.preamp
            && self.compressor.as_ref().map(Compressor::settings) == o.compressor.as_ref().map(Compressor::settings)
            && self.virtualizer.as_ref().map(Virtualizer::strength) == o.virtualizer.as_ref().map(Virtualizer::strength)
            && self.boost == o.boost
            && self.mono == o.mono
            && self.balance == o.balance
            && match (&self.crossfeed, &o.crossfeed) {
                (Some(a), Some(b)) => a.same(b),
                (a, b) => a.is_none() && b.is_none(),
            }
            && self.limiter.as_ref().map(|l| l.frames) == o.limiter.as_ref().map(|l| l.frames)
    }

    #[inline]
    fn sample(&mut self, ch: usize, x: f64) -> f64 {
        let mut x = x * self.preamp;
        let bit = 1u8 << ch;
        for (f, st) in self.filters.iter().zip(self.state.iter_mut()) {
            if f.chans & bit != 0 {
                x = f.tick(&mut st[ch], x);
            }
        }
        x
    }

    /// Everything after the filters, on one frame.
    #[inline]
    fn output_stage(&mut self, f: &mut [f64]) {
        if let Some(c) = self.compressor.as_mut() {
            c.block(f, 1);
        }
        if self.channels == 2 {
            if self.mono {
                let m = (f[0] + f[1]) * MONO_SUM;
                (f[0], f[1]) = (m, m);
            }
            if let Some(v) = self.virtualizer.as_mut() {
                (f[0], f[1]) = v.frame(f[0], f[1]);
            }
            if let Some(cf) = self.crossfeed.as_mut() {
                (f[0], f[1]) = cf.frame(f[0], f[1]);
            }
            f[0] *= self.balance.0;
            f[1] *= self.balance.1;
        }
        if self.boost != 1.0 {
            f.iter_mut().for_each(|v| *v *= self.boost);
        }
        if let Some(l) = self.limiter.as_mut() {
            l.frame(f);
        }
    }

    #[inline]
    fn frame(&mut self, f: &mut [f64]) {
        for (c, v) in f.iter_mut().enumerate() {
            *v = self.sample(c, *v);
        }
        self.output_stage(f);
    }

    /// [`Stages::frame`] over interleaved stereo pairs (direct NEON loads/stores).
    fn block_stereo(&mut self, pairs: &mut [[f64; 2]]) {
        self.block2(pairs);
        let stereo = self.mono || self.virtualizer.is_some() || self.crossfeed.is_some() || self.balance != (1.0, 1.0);
        if stereo || self.compressor.is_some() || self.boost != 1.0 || self.limiter.is_some() {
            self.block_output2(pairs);
        }
    }

    /// [`Stages::frame`] over `frames` frames held channel after channel (non-stereo).
    fn block(&mut self, planar: &mut [f64], frames: usize) {
        self.block_each(planar, frames);
        self.block_output(planar, frames);
    }

    /// Stereo: filters on both sides run both at once on interleaved pairs.
    fn block2(&mut self, pairs: &mut [[f64; 2]]) {
        if self.preamp != 1.0 {
            let preamp = self.preamp;
            for p in pairs.iter_mut() {
                p[0] *= preamp;
                p[1] *= preamp;
            }
        }
        let mut k = 0;
        while k < self.filters.len() {
            // Consecutive filters on both sides run together, up to CHAIN at once.
            let (fs, st) = (&self.filters[k..], &mut self.state[k..]);
            let both = fs.iter().take(CHAIN).take_while(|f| f.chans & 3 == 3).count();
            match (both, fs[0].chans & 3) {
                (2, _) => Biquad::run2_chain::<2>(fs, st, pairs),
                (3, _) => Biquad::run2_chain::<3>(fs, st, pairs),
                (4, _) => Biquad::run2_chain::<4>(fs, st, pairs),
                (CHAIN, _) => Biquad::run2_chain::<CHAIN>(fs, st, pairs),
                (_, 3) => fs[0].run2(&mut st[0][..2], pairs),
                (_, 1) => fs[0].run_side(&mut st[0][0], pairs, 0),
                (_, 2) => fs[0].run_side(&mut st[0][1], pairs, 1),
                _ => {}
            }
            k += both.max(1);
        }
    }

    fn block_each(&mut self, planar: &mut [f64], frames: usize) {
        for c in 0..self.channels {
            let x = &mut planar[c * frames..(c + 1) * frames];
            if self.preamp != 1.0 {
                x.iter_mut().for_each(|v| *v *= self.preamp);
            }
            let bit = 1u8 << c;
            for (f, st) in self.filters.iter().zip(self.state.iter_mut()) {
                if f.chans & bit != 0 {
                    f.run(&mut st[c], x);
                }
            }
        }
    }

    /// The output stage over the block when it does anything: frame by frame, or stage by stage in stereo.
    fn block_output(&mut self, planar: &mut [f64], frames: usize) {
        if !(self.compressor.is_some() || self.boost != 1.0 || self.limiter.is_some()) {
            return;
        }
        let mut frame = [0f64; MAX_CHANNELS];
        let n = self.channels;
        for k in 0..frames {
            for (c, v) in frame[..n].iter_mut().enumerate() {
                *v = planar[c * frames + k];
            }
            self.output_stage(&mut frame[..n]);
            for (c, v) in frame[..n].iter().enumerate() {
                planar[c * frames + k] = *v;
            }
        }
    }

    /// [`Stages::output_stage`] in stereo, a stage at a time over the block: each stage keeps only its
    /// own state, so every frame gets the same arithmetic in the same order, except the compressor's
    /// interpolated gain.
    fn block_output2(&mut self, pairs: &mut [[f64; 2]]) {
        if let Some(c) = self.compressor.as_mut() {
            c.block_stereo(pairs);
        }
        if self.mono {
            for p in pairs.iter_mut() {
                let m = (p[0] + p[1]) * MONO_SUM;
                *p = [m, m];
            }
        }
        if let Some(v) = self.virtualizer.as_mut() {
            for p in pairs.iter_mut() {
                let (l, r) = v.frame(p[0], p[1]);
                *p = [l, r];
            }
        }
        if let Some(cf) = self.crossfeed.as_mut() {
            for p in pairs.iter_mut() {
                let (l, r) = cf.frame(p[0], p[1]);
                *p = [l, r];
            }
        }
        if self.balance != (1.0, 1.0) {
            let (bl, br) = self.balance;
            for p in pairs.iter_mut() {
                p[0] *= bl;
                p[1] *= br;
            }
        }
        if self.boost != 1.0 {
            let boost = self.boost;
            for p in pairs.iter_mut() {
                p[0] *= boost;
                p[1] *= boost;
            }
        }
        if let Some(l) = self.limiter.as_mut() {
            l.block2(pairs);
        }
    }

    fn reset(&mut self) {
        self.state.iter_mut().for_each(|s| *s = [[0.0; 2]; MAX_CHANNELS]);
        if let Some(c) = self.compressor.as_mut() {
            c.reset();
        }
        if let Some(v) = self.virtualizer.as_mut() {
            v.reset();
        }
        if let Some(c) = self.crossfeed.as_mut() {
            (c.lo, c.hi, c.last) = ([0.0; 2], [0.0; 2], [0.0; 2]);
        }
        if let Some(l) = self.limiter.as_mut() {
            l.reset();
        }
    }
}

/// The whole sample-domain chain. A settings change while playing crossfades from the old chain (kept
/// running) to the new over [`CHANGE_FADE_MS`] instead of clicking; a new limiter first fills its
/// look-ahead. No fade before the first sample or after a reset.
pub struct Equalizer {
    rate: f64,
    channels: usize,
    now: Stages,
    /// The chain before the last change, run during the fade.
    was: Stages,
    /// A retune while both chains are audible warms up silently until the fade ends.
    /// Keep its buffers for the next drag. Only the last requested setting matters.
    spare: Option<Box<Stages>>,
    queued: bool,
    /// Frames into the fade (negative while a new limiter fills); `None` when not fading.
    fade: Option<i64>,
    fade_len: i64,
    /// Samples have passed since the last reset, so changes must fade.
    live: bool,
    /// For 16-bit output ([`Equalizer::process_i16`]).
    dither: Dither,
    /// The samples being run, channel after channel (scratch).
    planar: Vec<f64>,
}

#[cfg(test)]
impl Clone for Equalizer {
    fn clone(&self) -> Self {
        Equalizer { now: self.now.clone(), was: self.was.clone(), spare: if self.queued { self.spare.clone() } else { None }, planar: Vec::new(), ..*self }
    }
}

/// Left and right gain for a balance in -1 (hard left) to 1 (hard right).
fn balance_gains(balance: f64) -> (f64, f64) {
    let b = finite(balance, 0.0).clamp(-1.0, 1.0);
    let att = if b.abs() >= 1.0 { 0.0 } else { 10f64.powf(-b.abs() * BALANCE_RANGE_DB / 20.0) };
    if b >= 0.0 {
        (att, 1.0)
    } else {
        (1.0, att)
    }
}

impl Equalizer {
    pub fn new(rate: u32, channels: usize) -> Self {
        let channels = channels.clamp(1, MAX_CHANNELS);
        let stages = Stages {
            channels,
            filters: Vec::new(),
            state: Vec::new(),
            preamp: 1.0,
            compressor: None,
            virtualizer: None,
            crossfeed: None,
            mono: false,
            balance: (1.0, 1.0),
            boost: 1.0,
            limiter: None,
        };
        Equalizer {
            rate: rate as f64,
            channels,
            now: stages.clone(),
            was: stages,
            spare: None,
            queued: false,
            fade: None,
            fade_len: ((rate as f64 * CHANGE_FADE_MS / 1000.0).round() as i64).max(1),
            live: false,
            dither: Dither::new(),
            planar: Vec::new(),
        }
    }

    /// Replacing the incoming filters while they are already audible would cut their history
    /// mid-wave. Finish this fade before fading to the latest retune, at most 10 ms later.
    fn change_eq(&mut self, apply: impl Fn(&mut Stages, f64)) {
        if !self.queued && self.fade.is_none_or(|at| at <= 0) {
            self.change(apply);
            return;
        }
        let next = match self.spare.as_deref_mut() {
            Some(s) => {
                if !self.queued {
                    s.clone_from(&self.now);
                }
                s
            }
            None => self.spare.insert(Box::new(self.now.clone())).as_mut(),
        };
        apply(next, self.rate);
        self.queued = !next.sounds_like(&self.now);
    }

    fn change(&mut self, apply: impl Fn(&mut Stages, f64)) {
        // Keep output routing, effects and limiter timing in sync across both destinations.
        if self.queued {
            apply(self.spare.as_mut().unwrap(), self.rate);
        }
        if !self.live {
            apply(&mut self.now, self.rate);
            return;
        }
        if self.fade.is_none() {
            self.was.clone_from(&self.now);
        }
        let lookahead = self.now.limiter.as_ref().map(|l| l.frames);
        apply(&mut self.now, self.rate);
        let delay = self.now.limiter.as_ref().map_or(0, |l| l.frames as i64);
        // A changed limiter delays the change by its look-ahead: the fade waits for it.
        if delay as usize != lookahead.unwrap_or(0) && delay > 0 || self.fade.is_none() && !self.now.sounds_like(&self.was) {
            self.fade = Some(-delay);
        }
    }

    /// Samples have passed through the chain this replaces: changes fade from the first.
    pub fn continuing(&mut self) {
        self.live = true;
    }

    /// `crossfeed_db` 0 turns crossfeed off; typical values are 3 to 6.
    pub fn configure(&mut self, bands: &[Band], preamp_db: f64, crossfeed_db: f64) {
        self.change_eq(|s, rate| {
            let channels = s.channels;
            let active = bands.iter().filter(|b| {
                // Side bands need two channels.
                let routable = b.channel == CH_BOTH || (channels >= 2 && (b.channel == CH_LEFT || b.channel == CH_RIGHT));
                let shaped = !b.kind.uses_gain() || b.gain_db.abs() >= 0.05;
                routable && shaped && b.freq > 0.0 && b.freq < rate / 2.0 && b.q.is_finite()
            });
            s.set_filters(active.map(|b| Biquad::new(rate, &Band { gain_db: b.gain_db.clamp(-24.0, 24.0), ..*b })));
            Self::rest(s, rate, preamp_db, crossfeed_db);
        });
    }

    /// The graphic equalizer instead of the parametric one (`sliders` per `graphic::LAYOUTS`).
    pub fn configure_graphic(&mut self, sliders: &[f64], preamp_db: f64, crossfeed_db: f64) {
        self.change_eq(|s, rate| {
            // Not clamped to ±24 dB: the design needs larger opposing gains and bounds them itself.
            s.set_filters(crate::graphic::design(rate, sliders).iter().map(|b| Biquad::new(rate, b)));
            Self::rest(s, rate, preamp_db, crossfeed_db);
        });
    }

    fn rest(s: &mut Stages, rate: f64, preamp_db: f64, crossfeed_db: f64) {
        s.preamp = 10f64.powf(finite(preamp_db, 0.0).clamp(-30.0, 12.0) / 20.0);
        s.crossfeed = (crossfeed_db > 0.0 && s.channels == 2).then(|| Crossfeed::new(rate, crossfeed_db));
    }

    /// Configures the effects; running ones are retuned keeping state. Boosts need the limiter
    /// ([`Effects::guard`]), which the caller enables via [`Equalizer::configure_output`].
    pub fn configure_effects(&mut self, e: &Effects) {
        self.change(|s, rate| {
            s.compressor = match (e.compressor, s.compressor.take()) {
                (Some(c), Some(mut old)) => {
                    old.tune(rate, c);
                    Some(old)
                }
                (Some(c), None) => Some(Compressor::new(rate, c)),
                (None, _) => None,
            };
            let width = finite(e.virtualizer, 0.0).clamp(0.0, 1.0);
            s.virtualizer = match (width > 0.0 && s.channels == 2, s.virtualizer.take()) {
                (true, Some(mut v)) => {
                    v.tune(width);
                    Some(v)
                }
                (true, None) => Some(Virtualizer::new(rate, width)),
                (false, _) => None,
            };
            s.boost = 10f64.powf(finite(e.boost_db, 0.0).clamp(0.0, VOLUME_BOOST_MAX_DB) / 20.0);
        });
    }

    /// The output stage. `balance` -1 (left) to 1 (right); mono and balance need stereo. `lookahead_ms <= 0`
    /// turns the limiter off.
    pub fn configure_output(&mut self, balance: f64, mono: bool, threshold_db: f64, release_ms: f64, lookahead_ms: f64) {
        self.change(|s, rate| {
            s.mono = mono && s.channels == 2;
            s.balance = if s.channels == 2 { balance_gains(balance) } else { (1.0, 1.0) };
            if lookahead_ms <= 0.0 {
                s.limiter = None;
                return;
            }
            let frames = Limiter::frames_for(rate, lookahead_ms);
            let mut l = s.limiter.take().filter(|l| l.frames == frames).unwrap_or_else(|| Limiter::new(rate, s.channels, frames));
            l.tune(rate, threshold_db, release_ms);
            s.limiter = Some(l);
        });
    }

    /// The chain would not change any sample.
    pub fn is_identity(&self) -> bool {
        self.fade.is_none() && self.now.is_identity()
    }

    /// Frames held back by the limiter's look-ahead (push this much silence at end of stream).
    pub fn delay_frames(&self) -> usize {
        self.now.limiter.as_ref().map_or(0, |l| l.frames)
    }

    /// Limiter's peak gain reduction in the last buffer, dB.
    pub fn gain_reduction_db(&self) -> f32 {
        self.now.limiter.as_ref().map_or(0.0, |l| (-20.0 * l.meter.log10()) as f32)
    }

    /// Compressor's largest gain reduction in the last buffer, dB.
    pub fn compression_db(&self) -> f32 {
        self.now.compressor.as_ref().map_or(0.0, |c| c.meter_db as f32)
    }

    /// How much of the music before a frame it must have heard to make that frame as if it had heard all of
    /// it, ms: until its filters have forgotten the rest, and the followed levels differ by a hundredth of a dB
    /// at most (after 20 dB of reduction).
    pub fn warm_up_ms(&self) -> u32 {
        // In release times: the compressor's detector lets go in one step, the limiter's in two.
        const COMPRESSOR: f64 = 7.6;
        const LIMITER: f64 = 10.0;
        let s = &self.now;
        let filters = s.filters.iter().map(Biquad::memory_frames).fold(0.0, f64::max) / self.rate * 1000.0;
        let compressor = s.compressor.as_ref().map_or(0.0, |c| (c.settings().release_ms + c.settings().attack_ms) * COMPRESSOR);
        let limiter = s.limiter.as_ref().map_or(0.0, |l| l.release_ms(self.rate) * LIMITER);
        filters.max(compressor).max(limiter).ceil() as u32
    }

    /// The processing loop, generic over sample format via `load` and `store(value, channel)`; `gain`
    /// scales the input first.
    #[inline]
    fn run<T: Copy>(&mut self, input: &[T], output: &mut [T], load: impl Fn(T) -> f64, mut store: impl FnMut(f64, usize) -> T, gain: f64) {
        let len = input.len().min(output.len());
        let (input, output) = (&input[..len], &mut output[..len]);
        self.live |= len > 0;
        if gain == 1.0 && self.is_identity() {
            output.copy_from_slice(input);
            return;
        }
        let n = self.channels;
        if let Some(l) = self.now.limiter.as_mut() {
            l.meter = 1.0;
        }
        if let Some(c) = self.now.compressor.as_mut() {
            c.meter_db = 0.0;
        }
        if self.queued {
            let next = self.spare.as_mut().unwrap();
            if let Some(l) = next.limiter.as_mut() {
                l.meter = 1.0;
            }
            if let Some(c) = next.compressor.as_mut() {
                c.meter_db = 0.0;
            }
        }
        if self.fade.is_none() {
            let frames = len / n;
            let mut planar = core::mem::take(&mut self.planar);
            // Every sample is written over: only a longer buffer grows it.
            if planar.len() < frames * n {
                planar.resize(frames * n, 0.0);
            }
            // Stereo stays interleaved as `[f64; 2]` pairs; other channel counts are planar.
            if n == 2 {
                let pairs = planar[..frames * 2].as_chunks_mut::<2>().0;
                for (p, &[x, y]) in pairs.iter_mut().zip(input.as_chunks::<2>().0) {
                    *p = [load(x) * gain, load(y) * gain];
                }
                self.now.block_stereo(pairs);
                for (y, &[l, r]) in output.as_chunks_mut::<2>().0.iter_mut().zip(pairs.iter()) {
                    *y = [store(l, 0), store(r, 1)];
                }
            } else {
                if frames > 0 {
                    for (c, lane) in planar[..frames * n].chunks_exact_mut(frames).enumerate() {
                        lane.iter_mut().zip(input[c..].iter().step_by(n)).for_each(|(p, &v)| *p = load(v) * gain);
                    }
                }
                self.now.block(&mut planar[..frames * n], frames);
                for (k, y) in output.chunks_exact_mut(n).enumerate() {
                    for (c, v) in y.iter_mut().enumerate() {
                        *v = store(planar[c * frames + k], c);
                    }
                }
            }
            self.planar = planar;
            let tail = len - len % n;
            output[tail..].copy_from_slice(&input[tail..]);
            return;
        }
        let mut frame = [0f64; MAX_CHANNELS];
        let mut old = [0f64; MAX_CHANNELS];
        for (x, y) in input.chunks_exact(n).zip(output.chunks_exact_mut(n)) {
            for (c, v) in x.iter().enumerate() {
                frame[c] = load(*v) * gain;
            }
            match self.fade {
                None => self.now.frame(&mut frame[..n]),
                Some(at) => {
                    if self.queued {
                        let mut warm = frame;
                        self.spare.as_mut().unwrap().frame(&mut warm[..n]);
                    }
                    old[..n].copy_from_slice(&frame[..n]);
                    self.was.frame(&mut old[..n]);
                    self.now.frame(&mut frame[..n]);
                    // Raised cosine.
                    let g = if at < 0 { 0.0 } else { 0.5 - 0.5 * (core::f64::consts::PI * (at + 1) as f64 / self.fade_len as f64).cos() };
                    for (v, o) in frame[..n].iter_mut().zip(&old[..n]) {
                        *v = o + g * (*v - o);
                    }
                    self.fade = (at + 1 < self.fade_len).then_some(at + 1);
                    if self.fade.is_none() && self.queued {
                        self.queued = false;
                        core::mem::swap(&mut self.was, &mut self.now);
                        core::mem::swap(&mut self.now, self.spare.as_mut().unwrap());
                        self.fade = Some(-(self.delay_frames() as i64));
                    }
                }
            }
            for (c, v) in y.iter_mut().enumerate() {
                *v = store(frame[c], c);
            }
        }
        // A partial trailing frame passes through.
        let tail = len - len % n;
        output[tail..].copy_from_slice(&input[tail..]);
    }

    /// Stereo 16-bit fast path (no fade, unlinked dither): folds `gain / I16_SCALE`, skips `planar`
    /// when the chain is identity, and keeps both dither generators in registers.
    #[inline]
    fn run_stereo_i16<T: Copy>(&mut self, input: &[T], output: &mut [T], gain: f64, load: impl Fn(T) -> i16, wrap: impl FnMut(i16) -> T) {
        let len = input.len().min(output.len());
        let (input, output) = (&input[..len], &mut output[..len]);
        self.live |= len > 0;
        if self.now.is_identity() {
            if gain == 1.0 {
                output.copy_from_slice(input);
                return;
            }
            let (in_pairs, in_tail) = input.as_chunks::<2>();
            let (out_pairs, out_tail) = output.as_chunks_mut::<2>();
            self.dither.stereo_gain_i16(in_pairs, out_pairs, gain, load, wrap);
            out_tail.copy_from_slice(in_tail);
            return;
        }
        if let Some(l) = self.now.limiter.as_mut() {
            l.meter = 1.0;
        }
        if let Some(c) = self.now.compressor.as_mut() {
            c.meter_db = 0.0;
        }
        let frames = len / 2;
        let mut planar = core::mem::take(&mut self.planar);
        if planar.len() < frames * 2 {
            planar.resize(frames * 2, 0.0);
        }
        let scale = gain / I16_SCALE;
        let pairs = planar[..frames * 2].as_chunks_mut::<2>().0;
        for (p, &[x, y]) in pairs.iter_mut().zip(input.as_chunks::<2>().0) {
            *p = [load(x) as f64 * scale, load(y) as f64 * scale];
        }
        self.now.block_stereo(pairs);
        let (out_pairs, out_tail) = output.as_chunks_mut::<2>();
        self.dither.stereo_to_i16(pairs, out_pairs, wrap);
        self.planar = planar;
        out_tail.copy_from_slice(&input[frames * 2..]);
    }

    /// 16-bit processing, scaled to full scale 1.0 (exact, and the limiter's ceiling needs it) and dithered
    /// back ([`crate::dither`]); unchanged samples come back as they were.
    pub fn process_i16(&mut self, input: &[i16], output: &mut [i16]) {
        if self.channels == 2 && !self.now.mono && self.fade.is_none() {
            self.run_stereo_i16(input, output, 1.0, |x| x, |y| y);
            return;
        }
        let mut d = self.dither;
        // Mono: both channels share one noise and stay identical.
        if self.now.mono {
            self.run(input, output, |x| x as f64 / I16_SCALE, |y, c| d.to_i16_linked(c, y), 1.0);
        } else {
            self.run(input, output, |x| x as f64 / I16_SCALE, |y, c| d.to_i16(c, y), 1.0);
        }
        self.dither = d;
    }

    /// Float processing (f64 inside, so 24-bit sources keep full precision).
    pub fn process_f32(&mut self, input: &[f32], output: &mut [f32]) {
        self.run(input, output, |x| x as f64, |y, _| y as f32, 1.0);
    }

    /// [`Equalizer::process_i16`] or, with `float`, [`Equalizer::process_f32`] over little-endian samples
    /// as the player carries them, scaled by `gain` (a song's ReplayGain) first.
    pub fn process_bytes(&mut self, input: &[u8], output: &mut [u8], float: bool, gain: f32) {
        let gain = gain as f64;
        if float {
            self.run(input.as_chunks::<4>().0, output.as_chunks_mut::<4>().0, |x| f32::from_le_bytes(x) as f64, |y, _| (y as f32).to_le_bytes(), gain);
            return;
        }
        let (input, output) = (input.as_chunks::<2>().0, output.as_chunks_mut::<2>().0);
        if self.channels == 2 && !self.now.mono && self.fade.is_none() {
            self.run_stereo_i16(input, output, gain, i16::from_le_bytes, i16::to_le_bytes);
            return;
        }
        let mut d = self.dither;
        let load = |x: [u8; 2]| i16::from_le_bytes(x) as f64 / I16_SCALE;
        if self.now.mono {
            self.run(input, output, load, |y, c| d.to_i16_linked(c, y).to_le_bytes(), gain);
        } else {
            self.run(input, output, load, |y, c| d.to_i16(c, y).to_le_bytes(), gain);
        }
        self.dither = d;
    }

    /// New stream (seek, flush): clears state and any fade.
    pub fn reset(&mut self) {
        if self.queued {
            core::mem::swap(&mut self.now, self.spare.as_mut().unwrap());
            self.queued = false;
        }
        self.now.reset();
        self.fade = None;
        self.live = false;
        self.dither.reset();
    }
}

/// Effects besides the equalizer, each off at 0 or `None`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Effects {
    pub compressor: Option<CompressorSettings>,
    /// Strength, 0 to 1.
    pub virtualizer: f64,
    /// 0 to [`VOLUME_BOOST_MAX_DB`].
    pub boost_db: f64,
}

impl Effects {
    /// Whether any of them touches the samples.
    pub fn on(&self) -> bool {
        self.compressor.is_some() || self.virtualizer > 0.0 || self.boost_db > 0.0
    }

    /// Whether they add level, requiring the limiter.
    pub fn guard(&self) -> bool {
        self.boost_db > 0.0 || self.compressor.is_some_and(|c| c.makeup_db > 0.0)
    }
}

/// Full scale for 16-bit samples: `i16::MIN` maps to exactly -1.0.
const I16_SCALE: f64 = 32768.0;

fn band(kind: EqKind, freq: f32, gain_db: f32, q: f32) -> EqBand {
    EqBand { kind, freq, gain_db, q }
}

/// Automatic pre-amp: cut by the largest boost.
pub fn auto_preamp_db(bands: impl IntoIterator<Item = (EqKind, f32)>) -> f32 {
    -bands.into_iter().filter(|&(k, _)| k.uses_gain()).map(|(_, g)| g).fold(0f32, f32::max)
}

/// The bass boost preset's shelf at `gain_db`.
pub fn bass_shelf(gain_db: f32) -> EqBand {
    band(EqKind::LowShelfSlope, BASS_HZ, gain_db, BASS_SLOPE)
}

/// The built-in curves; each boosting preset carries a pre-amp that cancels its boost.
pub fn eq_presets() -> Vec<NamedPreset> {
    let preset = |kind: PresetKind, preamp_db: f32, bands: Vec<EqBand>| NamedPreset { kind, preamp_db, bands };
    vec![
        preset(PresetKind::Flat, 0.0, vec![]),
        preset(PresetKind::BassBoost, -6.0, vec![bass_shelf(6.0)]),
        preset(PresetKind::BassCut, 0.0, vec![band(EqKind::LowShelf, 110.0, -6.0, 0.7)]),
        preset(PresetKind::TrebleBoost, -5.0, vec![band(EqKind::HighShelf, 6000.0, 5.0, 0.7)]),
        preset(PresetKind::TrebleCut, 0.0, vec![band(EqKind::HighShelf, 6000.0, -5.0, 0.7)]),
        preset(
            PresetKind::VocalBoost,
            -4.0,
            vec![band(EqKind::Peaking, 300.0, -2.0, 1.0), band(EqKind::Peaking, 2500.0, 4.0, 1.2), band(EqKind::Peaking, 5000.0, 2.0, 1.5)],
        ),
        preset(
            PresetKind::Loudness,
            -7.0,
            vec![band(EqKind::LowShelfSlope, 80.0, 7.0, 0.8), band(EqKind::Peaking, 1000.0, -2.0, 1.0), band(EqKind::HighShelfSlope, 10000.0, 5.0, 0.8)],
        ),
        // Cut what small drivers only rattle on, restore body an octave up.
        preset(
            PresetKind::SmallSpeakers,
            -4.0,
            vec![band(EqKind::HighPass, 90.0, 0.0, 0.71), band(EqKind::Peaking, 220.0, 4.0, 1.0), band(EqKind::Peaking, 3000.0, 2.0, 1.2)],
        ),
    ]
}

impl From<&EqBand> for Band {
    fn from(b: &EqBand) -> Self {
        Band { kind: b.kind, freq: b.freq as f64, gain_db: b.gain_db as f64, q: b.q as f64, channel: CH_BOTH }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_preamp_offsets_largest_boost() {
        assert_eq!(auto_preamp_db([(EqKind::Peaking, 4.5), (EqKind::LowShelf, 6.0), (EqKind::HighPass, 12.0)]), -6.0, "a pass filter's gain is not a boost");
        assert_eq!(auto_preamp_db([(EqKind::Peaking, -3.0)]), 0.0, "cuts need no room");
        assert_eq!(auto_preamp_db([]), 0.0);
    }

    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
    }

    fn tone(freq: f64) -> Vec<f32> {
        tone_at(freq, 0.25)
    }

    fn tone_at(freq: f64, amplitude: f64) -> Vec<f32> {
        (0..48000).map(|i| (amplitude * (2.0 * core::f64::consts::PI * freq * i as f64 / 48000.0).sin()) as f32).collect()
    }

    fn b(kind: EqKind, freq: f64, gain_db: f64, q: f64) -> Band {
        Band { kind, freq, gain_db, q, channel: CH_BOTH }
    }

    fn gain_at(eq: &mut Equalizer, freq: f64) -> f64 {
        let x = tone(freq);
        let mut y = vec![0f32; x.len()];
        eq.reset();
        eq.process_f32(&x, &mut y);
        20.0 * (rms(&y[9600..]) / rms(&x[9600..])).log10()
    }

    /// Per-channel gain in dB for a centred stereo tone.
    fn stereo_gain_at(eq: &mut Equalizer, freq: f64) -> (f64, f64) {
        let m = tone(freq);
        let x: Vec<f32> = m.iter().flat_map(|s| [*s, *s]).collect();
        let mut y = vec![0f32; x.len()];
        eq.reset();
        eq.process_f32(&x, &mut y);
        let l: Vec<f32> = y.iter().step_by(2).skip(4800).copied().collect();
        let r: Vec<f32> = y.iter().skip(1).step_by(2).skip(4800).copied().collect();
        let ref_rms = rms(&m[4800..]);
        (20.0 * (rms(&l) / ref_rms).log10(), 20.0 * (rms(&r) / ref_rms).log10())
    }

    fn peak(x: &[f32]) -> f64 {
        x.iter().fold(0f64, |m, v| m.max(v.abs() as f64))
    }

    #[test]
    fn flat_is_identity() {
        let mut eq = Equalizer::new(48000, 1);
        eq.configure(&[], 0.0, 0.0);
        assert!(eq.is_identity());
        let x = tone(1000.0);
        let mut y = vec![0f32; x.len()];
        eq.process_f32(&x, &mut y);
        assert_eq!(x, y);
    }

    /// Each band kind's response: (bands, pre-amp, [(Hz, lowest dB, highest dB)]).
    #[test]
    fn band_responses() {
        let near = |db: f64, tol: f64| (db - tol, db + tol);
        let below = |db: f64| (-200.0, db);
        type Want = (f64, (f64, f64));
        let cases: &[(&str, Band, f64, &[Want])] = &[
            ("peaking", b(EqKind::Peaking, 1000.0, -12.0, 1.41), 0.0, &[(1000.0, near(-12.0, 0.5)), (8000.0, near(0.0, 0.5))]),
            ("low shelf and pre-amp", b(EqKind::LowShelf, 200.0, 6.0, 0.71), -3.0, &[(40.0, near(3.0, 0.5)), (5000.0, near(-3.0, 0.5))]),
            ("high shelf", b(EqKind::HighShelf, 4000.0, -6.0, 0.71), 0.0, &[(16000.0, near(-6.0, 0.6)), (200.0, near(0.0, 0.5))]),
            ("low slope shelf", b(EqKind::LowShelfSlope, 250.0, 8.0, 1.0), 0.0, &[(40.0, near(8.0, 0.6)), (250.0, near(4.0, 0.6)), (8000.0, near(0.0, 0.3))]),
            ("high slope shelf", b(EqKind::HighShelfSlope, 3000.0, -8.0, 1.0), 0.0, &[(16000.0, near(-8.0, 0.7)), (100.0, near(0.0, 0.3))]),
            ("low pass", b(EqKind::LowPass, 1000.0, 0.0, 0.707), 0.0, &[(100.0, near(0.0, 0.2)), (1000.0, near(-3.0, 0.6)), (8000.0, below(-15.0))]),
            ("high pass", b(EqKind::HighPass, 1000.0, 0.0, 0.707), 0.0, &[(10000.0, near(0.0, 0.2)), (1000.0, near(-3.0, 0.6)), (125.0, below(-15.0))]),
            ("band pass", b(EqKind::BandPass, 1000.0, 0.0, 2.0), 0.0, &[(1000.0, near(0.0, 0.2)), (100.0, below(-12.0)), (10000.0, below(-12.0))]),
            ("notch", b(EqKind::Notch, 1000.0, 0.0, 8.0), 0.0, &[(1000.0, below(-20.0)), (250.0, near(0.0, 0.4)), (4000.0, near(0.0, 0.4))]),
            ("all pass", b(EqKind::AllPass, 1000.0, 0.0, 0.707), 0.0, &[(100.0, near(0.0, 0.2)), (1000.0, near(0.0, 0.2)), (5000.0, near(0.0, 0.2)), (15000.0, near(0.0, 0.2))]),
        ];
        for (what, band, preamp, want) in cases {
            let mut eq = Equalizer::new(48000, 1);
            eq.configure(&[*band], *preamp, 0.0);
            for &(f, (lo, hi)) in *want {
                let g = gain_at(&mut eq, f);
                assert!(g >= lo && g <= hi, "{what}: {g:.2} dB at {f} Hz, wanted {lo}..{hi}");
            }
        }
        // The all pass moves the phase even though the level stays.
        let mut eq = Equalizer::new(48000, 1);
        eq.configure(&[b(EqKind::AllPass, 1000.0, 0.0, 0.707)], 0.0, 0.0);
        let x = tone(1000.0);
        let mut y = vec![0f32; x.len()];
        eq.process_f32(&x, &mut y);
        assert!(!eq.is_identity() && x[24000..] != y[24000..]);
    }

    #[test]
    fn bad_settings_are_harmless() {
        let mut eq = Equalizer::new(48000, 2);
        let bad = [b(EqKind::Peaking, f64::NAN, 6.0, 1.0), b(EqKind::Peaking, 30000.0, 6.0, 1.0), b(EqKind::Peaking, -100.0, 6.0, 1.0), b(EqKind::Peaking, 1000.0, f64::NAN, 1.0), b(EqKind::Peaking, 1000.0, 6.0, f64::NAN)];
        eq.configure(&bad, f64::NAN, 0.0);
        assert!(eq.is_identity(), "no band survived, so the processor can be skipped");
        eq.configure_output(f64::NAN, false, f64::NAN, -5.0, f64::INFINITY);
        let x: Vec<f32> = tone(1000.0).iter().flat_map(|s| [*s, *s]).collect();
        let mut y = vec![0f32; x.len()];
        eq.process_f32(&x, &mut y);
        assert!(y.iter().all(|v| v.is_finite()), "bad limiter settings must not poison the output");
    }

    #[test]
    fn side_routed_bands() {
        let mut eq = Equalizer::new(48000, 2);
        eq.configure(&[Band { channel: CH_LEFT, ..b(EqKind::Peaking, 1000.0, 12.0, 1.0) }], 0.0, 0.0);
        let (l, r) = stereo_gain_at(&mut eq, 1000.0);
        assert!((l - 12.0).abs() < 0.5 && r.abs() < 0.2, "left only: {l} / {r}");

        eq.configure(&[Band { channel: CH_RIGHT, ..b(EqKind::Peaking, 1000.0, -12.0, 1.0) }], 0.0, 0.0);
        let (l, r) = stereo_gain_at(&mut eq, 1000.0);
        assert!(l.abs() < 0.2 && (r + 12.0).abs() < 0.5, "right only: {l} / {r}");

        eq.configure(&[b(EqKind::HighShelf, 4000.0, 8.0, 0.71)], 0.0, 0.0);
        let m = tone(4000.0);
        let x: Vec<f32> = m.iter().flat_map(|s| [*s, *s]).collect();
        let mut y = vec![0f32; x.len()];
        eq.reset();
        eq.process_f32(&x, &mut y);
        assert!(y.as_chunks::<2>().0.iter().all(|f| f[0] == f[1]), "both-channel band kept the centre centred");

        let mut mono = Equalizer::new(48000, 1);
        mono.configure(&[Band { channel: CH_RIGHT, ..b(EqKind::Peaking, 1000.0, 12.0, 1.0) }], 0.0, 0.0);
        assert!(mono.is_identity());
    }

    /// The block path is the frame-by-frame chain, sample for sample: bands on both sides and on one
    /// (in runs of every length), and every output stage acting but the compressor, whose gain a block
    /// interpolates (`compressor::tests::interpolated_gain_follows_exact`).
    #[test]
    fn stereo_block_is_frame_by_frame() {
        let side = |channel, band: Band| Band { channel, ..band };
        let bands = [
            b(EqKind::Peaking, 60.0, 5.0, 1.0),
            b(EqKind::LowShelf, 120.0, -3.0, 0.7),
            side(CH_LEFT, b(EqKind::Peaking, 300.0, 4.0, 2.0)),
            b(EqKind::Peaking, 700.0, -4.0, 1.4),
            b(EqKind::Peaking, 1500.0, 6.0, 1.0),
            b(EqKind::Notch, 2500.0, 0.0, 4.0),
            b(EqKind::Peaking, 4000.0, 3.0, 1.4),
            b(EqKind::HighShelf, 8000.0, 4.0, 0.7),
            side(CH_RIGHT, b(EqKind::Peaking, 10000.0, -6.0, 1.0)),
            b(EqKind::Peaking, 12000.0, 2.0, 1.0),
            b(EqKind::Peaking, 14000.0, -2.0, 1.0),
        ];
        let mut eq = Equalizer::new(48000, 2);
        eq.configure(&bands, -2.0, 0.0);
        // The compressor is left out: its gain is interpolated over runs of frames.
        eq.configure_effects(&Effects { virtualizer: 0.5, boost_db: 3.0, ..Effects::default() });
        eq.configure_output(0.3, false, -3.0, 80.0, 2.0);
        // Loud and quiet stretches, so the limiter moves.
        let x: Vec<f64> = (0..48000).flat_map(|i| {
            let level = if (i / 6000) % 2 == 0 { 0.9 } else { 0.01 };
            let t = i as f64 / 48000.0;
            [level * (440.0 * core::f64::consts::TAU * t).sin(), level * (0.7 * (3000.0 * core::f64::consts::TAU * t).sin() + 0.3 * (90.0 * core::f64::consts::TAU * t).sin())]
        }).collect();
        let mut framed = eq.now.clone();
        let want: Vec<f64> = x.as_chunks::<2>().0.iter().flat_map(|&(mut f)| {
            framed.frame(&mut f);
            f
        }).collect();
        let mut blocked = eq.now.clone();
        let mut got = Vec::new();
        for chunk in x.chunks(2 * 1000) {
            let mut pairs: Vec<[f64; 2]> = chunk.as_chunks::<2>().0.to_vec();
            blocked.block_stereo(&mut pairs);
            got.extend(pairs.into_iter().flatten());
        }
        assert!(blocked.limiter.as_ref().unwrap().meter < 1.0, "the limiter acted");
        assert!(got == want, "first difference at {:?}", got.iter().zip(&want).position(|(a, b)| a != b));
    }

    /// Every filter path runs the transposed direct form II step as written here, to the bit: one to five
    /// filters on both sides, some on one side, mono, over blocks of none to six frames and longer, on input
    /// whose terms cancel (1e-20 survives in the state) and on subnormal input.
    #[test]
    fn filters_round_as_written() {
        fn tick(f: &Biquad, s: &mut [f64; 2], x: f64) -> f64 {
            let y = f.b0 * x + s[0];
            s[0] = f.b1 * x - f.a1 * y + s[1];
            s[1] = f.b2 * x - f.a2 * y;
            y
        }
        let cancel = Biquad { b0: 1.0, b1: 0.5, b2: 1.0, a1: 0.5, a2: 0.0, chans: 3 };
        let designed: Vec<Biquad> = [b(EqKind::Peaking, 60.0, 5.0, 1.0), b(EqKind::LowShelf, 120.0, -3.0, 0.7), b(EqKind::Peaking, 700.0, -4.0, 1.4), b(EqKind::HighShelf, 8000.0, 4.0, 0.7)]
            .iter()
            .map(|band| Biquad::new(48000.0, band))
            .collect();
        let tone = (0..300).map(|i| ((i as f64 * 0.37).sin() * 0.5) as f32);
        let mono: Vec<f32> = [1e-20, 1.0, 0.0, 0.0, f32::MIN_POSITIVE / 64.0, -f32::MIN_POSITIVE / 4096.0, 0.0].into_iter().chain(tone).collect();
        for channels in [1, 2] {
            for count in 1..=5 {
                for sided in [false, true] {
                    let mut filters: Vec<Biquad> = core::iter::once(cancel).chain(designed[..count - 1].iter().copied()).collect();
                    if sided {
                        if channels == 1 {
                            continue;
                        }
                        // One filter on the left alone, the last on the right alone.
                        filters[count / 2].chans = 1;
                        filters[count - 1].chans = if count > 1 { 2 } else { 1 };
                    }
                    let x: Vec<f32> = mono.iter().flat_map(|&v| [v, -0.5 * v].into_iter().take(channels)).collect();
                    let mut state = vec![[[0.0; 2]; 2]; count];
                    let want: Vec<f32> = x
                        .chunks(channels)
                        .flat_map(|frame| {
                            let mut frame = frame.to_vec();
                            for (c, v) in frame.iter_mut().enumerate() {
                                let mut y = *v as f64;
                                for (f, s) in filters.iter().zip(state.iter_mut()) {
                                    if f.chans & (1 << c) != 0 {
                                        y = tick(f, &mut s[c], y);
                                    }
                                }
                                *v = y as f32;
                            }
                            frame
                        })
                        .collect();
                    for block in [1, 2, 3, 4, 5, 6, 64] {
                        let mut eq = Equalizer::new(48000, channels);
                        eq.configure(&[], 0.0, 0.0);
                        eq.now.filters = filters.clone();
                        eq.now.state = vec![[[0.0; 2]; MAX_CHANNELS]; count];
                        let mut got = vec![0f32; x.len()];
                        eq.process_f32(&[], &mut []);
                        for (x, y) in x.chunks(block * channels).zip(got.chunks_mut(block * channels)) {
                            eq.process_f32(x, y);
                        }
                        let bits = |v: &[f32]| v.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
                        assert!(bits(&got) == bits(&want), "{channels} channels, {count} filters, sided {sided}, blocks of {block}: first difference at {:?}", got.iter().zip(&want).position(|(a, b)| a.to_bits() != b.to_bits()));
                    }
                }
            }
        }
    }

    #[test]
    fn balance_and_mono_level() {
        let mut eq = Equalizer::new(48000, 2);
        eq.configure(&[], 0.0, 0.0);
        eq.configure_output(0.5, false, 0.0, 100.0, 0.0);
        let (l, r) = stereo_gain_at(&mut eq, 1000.0);
        assert!((l + 12.0).abs() < 0.01 && r.abs() < 0.01, "half right is -12 dB on the left: {l} / {r}");

        eq.configure_output(-1.0, false, 0.0, 100.0, 0.0);
        let (l, r) = stereo_gain_at(&mut eq, 1000.0);
        assert!(l.abs() < 0.01 && r < -100.0, "hard left mutes the right: {l} / {r}");

        eq.configure_output(0.0, false, 0.0, 100.0, 0.0);
        assert!(!eq.is_identity(), "the change fades in first");
        let (x, mut y) = (vec![0f32; 960], vec![0f32; 960]);
        eq.process_f32(&x, &mut y);
        assert!(eq.is_identity(), "and then centred balance costs nothing");

        // Uncorrelated channels keep their level through the mono sum.
        eq.configure_output(0.0, true, 0.0, 100.0, 0.0);
        let (a, c) = (tone(440.0), tone(3700.0));
        let x: Vec<f32> = a.iter().zip(&c).flat_map(|(l, r)| [*l, *r]).collect();
        let mut y = vec![0f32; x.len()];
        eq.process_f32(&x, &mut y);
        let db = 20.0 * (rms(&y[19200..]) / rms(&x[19200..])).log10();
        assert!(db.abs() < 0.3, "mono sum moved the level by {db} dB");
        // After the 10 ms fade-in.
        assert!(y[960..].as_chunks::<2>().0.iter().all(|f| f[0] == f[1]), "both channels carry the same mono signal");
    }

    /// Right relative to left, dB, for a left-only tone.
    fn leak_at(eq: &mut Equalizer, freq: f64) -> f64 {
        let left_only: Vec<f32> = tone(freq).iter().flat_map(|s| [*s, 0.0]).collect();
        let mut y = vec![0f32; left_only.len()];
        eq.reset();
        eq.process_f32(&left_only, &mut y);
        let l: Vec<f32> = y.iter().step_by(2).skip(9600).copied().collect();
        let r: Vec<f32> = y.iter().skip(1).step_by(2).skip(9600).copied().collect();
        20.0 * (rms(&r) / rms(&l)).log10()
    }

    #[test]
    fn natural_crossfeed_behaves_like_bs2b() {
        // Deep bass leaks exactly its level down; centred sound loses under 2 dB anywhere.
        let level = CROSSFEED_NATURAL_DB;
        let mut eq = Equalizer::new(48000, 2);
        eq.configure(&[], 0.0, level);
        let leak = leak_at(&mut eq, 40.0);
        assert!((leak + level).abs() < 0.3, "{leak} dB at 40 Hz, bs2b says -{level}");
        assert!(leak_at(&mut eq, 2500.0) < leak - 6.0, "the highs stay in their own ear");
        for f in [50.0, 300.0, 700.0, 2000.0, 8000.0] {
            let (l, r) = stereo_gain_at(&mut eq, f);
            assert!(l <= 0.05 && l > -2.0 && (l - r).abs() < 1e-9, "a centred tone at {f} Hz moved {l} dB");
        }
    }

    /// Below its knee the limiter only delays, by its look-ahead: kept across a retune, given back by
    /// silence, gone with it.
    #[test]
    fn limiter_only_delays_below_knee() {
        let mut eq = Equalizer::new(48000, 1);
        eq.configure(&[], 0.0, 0.0);
        eq.configure_output(0.0, false, -6.0, 120.0, 5.0);
        assert!(!eq.is_identity(), "the look-ahead delay alone means the processor must run");
        // -12 dBFS, well under the knee.
        let x = tone_at(1000.0, 0.25);
        let (head, tail) = x.split_at(24000);
        let (mut a, mut b) = (vec![0f32; head.len()], vec![0f32; tail.len()]);
        eq.process_f32(head, &mut a);
        // A slider moved mid-track.
        eq.configure_output(0.0, false, -3.0, 300.0, 5.0);
        eq.process_f32(tail, &mut b);
        let d = eq.delay_frames();
        assert_eq!(d, 240, "5 ms at 48 kHz");
        let mut rest = vec![0f32; d];
        eq.process_f32(&vec![0f32; d], &mut rest);
        let joined: Vec<f32> = a.into_iter().chain(b).chain(rest).collect();
        assert_eq!(&joined[d..], &x[..], "untouched, the delay line kept through the new settings");
        assert_eq!(eq.gain_reduction_db(), 0.0);
        eq.configure_output(0.0, false, 0.0, 120.0, 0.0);
        assert_eq!(eq.delay_frames(), 0, "no limiter, nothing held");
    }

    #[test]
    fn limiter_ceiling_and_meter() {
        let mut eq = Equalizer::new(48000, 2);
        eq.configure(&[], 0.0, 0.0);
        eq.configure_output(0.0, false, -6.0, 80.0, 5.0);
        let m = tone_at(220.0, 1.0); // 0 dBFS into a -6 dBFS ceiling: 6 dB of reduction
        let x: Vec<f32> = m.iter().flat_map(|s| [*s, *s]).collect();
        let mut y = vec![0f32; x.len()];
        eq.process_f32(&x, &mut y);

        let ceiling = 10f64.powf(-6.0 / 20.0);
        assert!(peak(&y[9600..]) <= ceiling * 1.04, "peak {} over the {ceiling} ceiling", peak(&y[9600..]));
        assert!(peak(&y[9600..]) > ceiling * 0.9, "and it is not simply squashed flat");
        let gr = eq.gain_reduction_db() as f64;
        assert!((gr - 6.0).abs() < 0.5, "meter says {gr} dB, expected about 6");

        eq.reset();
        let quiet = tone_at(220.0, 0.1);
        let x: Vec<f32> = quiet.iter().flat_map(|s| [*s, *s]).collect();
        eq.process_f32(&x, &mut y);
        assert_eq!(eq.gain_reduction_db(), 0.0);
    }

    /// A lower ceiling takes hold while the envelope is still held at an earlier peak.
    #[test]
    fn limiter_retune_while_holding() {
        let mut l = Limiter::new(48000.0, 1, 240);
        l.frame(&mut [0.5]);
        for _ in 0..50 {
            l.frame(&mut [0.4]);
        }
        assert_eq!(l.gain, 1.0, "under the 0 dB knee");
        l.tune(48000.0, -20.0, 100.0);
        for _ in 0..100 {
            l.frame(&mut [0.4]);
        }
        assert!(l.hold > 0 && l.gain < 0.3, "the held 0.5 peak heads for the -20 dB ceiling (0.2): {}", l.gain);
    }

    /// A peak under the old knee still counts once the threshold drops below it: the follower kept it, so
    /// the delayed samples that come out next are already pulled down. Stereo with the peak last in a
    /// buffer that ends at the delay line's wrap, and split one frame before it; mono with the threshold
    /// lowered after the hold, while the envelope is still releasing.
    #[test]
    fn limiter_keeps_a_quiet_peak_across_a_lower_threshold() {
        let (quiet, peak) = (0.005f32, 0.5f32);
        for (channels, before, splits) in [(2, 0, &[240][..]), (2, 0, &[239, 1]), (1, 300, &[1, 300])] {
            let mut eq = Equalizer::new(48000, channels);
            eq.configure(&[], 0.0, 0.0);
            eq.configure_output(0.0, false, 0.0, 100.0, 5.0);
            // Stereo: quiet, the peak last. Mono: the peak, then quiet past the hold.
            let frames: Vec<f32> = if before == 0 { (0..240).map(|i| if i == 239 { peak } else { quiet }).collect() } else { (0..=before).map(|i| if i == 0 { peak } else { quiet }).collect() };
            let x: Vec<f32> = frames.iter().flat_map(|&v| vec![v; channels]).collect();
            let mut at = 0;
            for &n in splits {
                let mut y = vec![0f32; n * channels];
                eq.process_f32(&x[at..at + n * channels], &mut y);
                at += n * channels;
            }
            assert_eq!(eq.gain_reduction_db(), 0.0, "{channels} channels: under the knee");
            eq.configure_output(0.0, false, -40.0, 100.0, 5.0);
            let next = vec![if before == 0 { 0.0 } else { quiet }; 240 * channels];
            let mut y = vec![0f32; next.len()];
            eq.process_f32(&next, &mut y);
            // The first delayed sample is a quiet one, its gain already heading for the 0.01 ceiling's 0.02.
            assert!(y[0] < quiet * 0.99 && y[0] > quiet * 0.9, "{channels} channels, splits {splits:?}: {}", y[0]);
            assert!(eq.gain_reduction_db() > 20.0, "{channels} channels, splits {splits:?}: meter {}", eq.gain_reduction_db());
        }
    }

    /// Regression: unscaled 16-bit input made the limiter cut 91 dB.
    #[test]
    fn limiter_on_16_bit() {
        let mut eq = Equalizer::new(48000, 2);
        eq.configure(&[], 0.0, 0.0);
        eq.configure_output(0.0, false, -1.0, 120.0, 5.0);
        let d = 240 * 2; // 5 ms at 48 kHz, two channels

        let quiet: Vec<i16> = tone_at(1000.0, 0.25).iter().flat_map(|s| { let v = (*s * 32767.0) as i16; [v, v] }).collect();
        let mut y = vec![0i16; quiet.len()];
        eq.process_i16(&quiet, &mut y);
        assert_eq!(&y[d..], &quiet[..quiet.len() - d], "16-bit audio below the ceiling must pass through untouched");
        assert_eq!(eq.gain_reduction_db(), 0.0, "and the meter must not claim a reduction");

        eq.reset();
        let loud: Vec<i16> = tone_at(220.0, 1.0).iter().flat_map(|s| { let v = (*s * 32767.0) as i16; [v, v] }).collect();
        let mut y = vec![0i16; loud.len()];
        eq.process_i16(&loud, &mut y);
        let gr = eq.gain_reduction_db() as f64;
        assert!(gr > 0.3 && gr < 2.0, "meter says {gr} dB on a full-scale tone into a -1 dB ceiling");
        let peak = y[9600..].iter().map(|v| (*v as f64).abs()).fold(0.0, f64::max) / 32768.0;
        assert!(peak > 0.8 && peak <= 10f64.powf(-1.0 / 20.0) * 1.04, "16-bit peak {peak}, should sit just under the ceiling");
    }

    /// Power of `x` in DFT bin `k` (Hann window), relative to full scale.
    fn bin_power(x: &[f64], k: usize) -> f64 {
        let n = x.len() as f64;
        let (mut re, mut im) = (0.0, 0.0);
        for (i, v) in x.iter().enumerate() {
            let w = 0.5 - 0.5 * (core::f64::consts::TAU * i as f64 / n).cos();
            let ph = core::f64::consts::TAU * k as f64 * i as f64 / n;
            re += v * w * ph.cos();
            im += v * w * ph.sin();
        }
        (re * re + im * im) / (n * n)
    }

    /// A -100 dBFS tone (a third of a 16-bit step) survives dithering at its level with no step harmonics;
    /// plain rounding loses it or adds harmonics.
    #[test]
    fn sub_lsb_tone_survives_dither() {
        const N: usize = 1 << 16;
        const K: usize = 1000; // 732 Hz at 48 kHz, whole cycles in the window
        // -46 dBFS in, 54 dB off (30 pre-amp, 24 cut).
        let x: Vec<i16> = (0..N).map(|i| ((core::f64::consts::TAU * K as f64 * i as f64 / N as f64).sin() * 10f64.powf(-46.0 / 20.0) * 32768.0).round() as i16).collect();
        let chain = || {
            let mut eq = Equalizer::new(48000, 1);
            eq.configure(&[b(EqKind::Peaking, 48000.0 * K as f64 / N as f64, -24.0, 0.3)], -30.0, 0.0);
            eq
        };
        let xf: Vec<f32> = x.iter().map(|v| *v as f32 / 32768.0).collect();
        let mut want = vec![0f32; N];
        chain().process_f32(&xf, &mut want);
        let mut dithered = vec![0i16; N];
        chain().process_i16(&x, &mut dithered);
        let mut rounded = vec![0i16; N];
        chain().run(&x, &mut rounded, |v| v as f64 / I16_SCALE, |y, _| (y * I16_SCALE).round() as i16, 1.0);
        // Skip the filter's settling.
        let tail = |s: &[f64]| s[N / 4..].to_vec();
        let want = tail(&want.iter().map(|v| *v as f64).collect::<Vec<_>>());
        let level = 10.0 * bin_power(&want, 3 * K / 4).log10();
        // Peak A has A²/16 in its Hann-windowed bin: -100 dBFS is -112 dB.
        assert!((level + 112.0).abs() < 1.5, "the tone the chain makes is -100 dBFS peak: {level:.1} dB in its bin");
        let got = |y: &[i16]| tail(&y.iter().map(|v| *v as f64 / 32768.0).collect::<Vec<_>>());
        let (d, r) = (got(&dithered), got(&rounded));
        let db = |x: &[f64], k: usize| 10.0 * bin_power(x, k).log10();
        // Noise floor: median bin between harmonics.
        let mut floor: Vec<f64> = (3 * K / 4 + 40..4 * 3 * K / 4).step_by(7).map(|k| db(&d, k)).collect();
        floor.sort_by(f64::total_cmp);
        let floor = floor[floor.len() / 2];
        let tone = db(&d, 3 * K / 4);
        assert!((tone - level).abs() < 1.5, "dithered, the tone keeps its level: {tone:.1} against {level:.1}");
        assert!(tone > floor + 25.0, "and stands clear of the noise: {tone:.1} over {floor:.1}");
        for h in [3, 5, 7] {
            assert!(db(&d, h * 3 * K / 4) < floor + 10.0, "no harmonic {h} of the steps: {:.1} over a floor of {floor:.1}", db(&d, h * 3 * K / 4));
        }
        assert!(r.iter().all(|v| *v == 0.0) || db(&r, 3 * K / 4) < level - 6.0, "plain rounding lost it");
        // At -90 dBFS rounding makes step harmonics; dither does not.
        let loud: Vec<i16> = x.iter().map(|v| v.saturating_mul(3)).collect();
        let mut stepped = vec![0i16; N];
        chain().run(&loud, &mut stepped, |v| v as f64 / I16_SCALE, |y, _| (y * I16_SCALE).round() as i16, 1.0);
        let mut clean = vec![0i16; N];
        chain().process_i16(&loud, &mut clean);
        let (s, c) = (got(&stepped), got(&clean));
        let worst = |x: &[f64]| [3, 5, 7].iter().map(|h| db(x, h * 3 * K / 4)).fold(f64::MIN, f64::max);
        assert!(worst(&s) > floor + 20.0, "rounded: a harmonic of the steps");
        assert!(worst(&c) < floor + 10.0, "dithered: none");
    }

    fn pcm(v: &[i16]) -> Vec<u8> {
        v.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    /// Stereo 16-bit output is the dither's sample by sample: NaN is silence, infinities and overloads
    /// clip, and the generators move on as they do one sample at a time.
    #[test]
    fn stereo_16_bit_dithers_sample_by_sample() {
        let calls: [(&[i16], f32); 6] = [(&[1, 1], f32::NAN), (&[1, 3], 0.5), (&[5, -5, 0, 7], f32::INFINITY), (&[5, -5], f32::NEG_INFINITY), (&[32767, -32768], 1.0001), (&[3, 1, 9], 0.5)];
        let mut eq = Equalizer::new(48000, 2);
        eq.configure(&[], 0.0, 0.0);
        let mut d = crate::dither::Dither::new();
        for (x, gain) in calls {
            let mut y = vec![0u8; x.len() * 2];
            eq.process_bytes(&pcm(x), &mut y, false, gain);
            let mut want: Vec<i16> = x.as_chunks::<2>().0.iter().flat_map(|f| [0, 1].map(|c| d.to_i16(c, f[c] as f64 / I16_SCALE * gain as f64))).collect();
            want.extend(&x[want.len()..]);
            assert_eq!(y, pcm(&want), "{x:?} at {gain}");
        }
        // Through a filter too.
        let mut eq = Equalizer::new(48000, 2);
        eq.configure(&[b(EqKind::Peaking, 1000.0, 3.0, 1.0)], 0.0, 0.0);
        let mut y = [7u8; 4];
        eq.process_bytes(&pcm(&[1, 1]), &mut y, false, f32::NAN);
        assert_eq!(y, [0; 4]);
    }

    /// Mono reuses the noise the last off-grid sample took, also when the samples before it were stereo:
    /// here a 0.5 step on the right, then a fade into mono whose first frame is on the grid on the left.
    #[test]
    fn mono_fade_reuses_the_stereo_noise() {
        let mut eq = Equalizer::new(48000, 2);
        for _ in 0..2 {
            eq.configure_output(0.0, false, 0.0, 120.0, 0.0);
            let mut y = [0u8; 6];
            eq.process_bytes(&pcm(&[0, 1, 5]), &mut y, false, 0.5);
            assert_eq!(y.to_vec(), pcm(&[0, 0, 5]), "-0.51 of noise on the right; the odd sample passes");
            eq.configure_output(1.0, true, 0.0, 120.0, 0.0);
            let mut y = [0u8; 4];
            eq.process_bytes(&pcm(&[0, 1]), &mut y, false, 1.0);
            // The fade's first frame keeps the right at 0.99999686 LSB, plus the right's last noise.
            assert_eq!(y.to_vec(), pcm(&[0, 0]));
            eq.reset();
        }
    }

    #[test]
    fn flat_16_bit_chain_is_bit_exact() {
        let mut eq = Equalizer::new(48000, 2);
        eq.configure(&[], 0.0, 0.0);
        let x: Vec<i16> = (0..9600).map(|i| ((i * 7919) % 65536) as i16).collect();
        let mut y = vec![0i16; x.len()];
        eq.process_i16(&x, &mut y);
        assert_eq!(x, y);
    }

    #[test]
    fn presets_are_sane() {
        let presets = eq_presets();
        assert!(presets.iter().any(|p| p.kind == PresetKind::Flat && p.bands.is_empty()));
        let kinds: std::collections::HashSet<PresetKind> = presets.iter().map(|p| p.kind).collect();
        assert_eq!(kinds.len(), presets.len(), "each kind once");

        for p in &presets {
            assert!((-12.0..=0.0).contains(&p.preamp_db), "{:?} pre-amp {}", p.kind, p.preamp_db);
            let boost = p.bands.iter().fold(0f32, |m, b| m.max(b.gain_db));
            assert!(p.preamp_db <= -boost, "{:?} boosts {boost} dB but only pays back {}", p.kind, p.preamp_db);
            let mut eq = Equalizer::new(48000, 2);
            let bands: Vec<Band> = p.bands.iter().map(Band::from).collect();
            for band in &bands {
                assert!((20.0..=20000.0).contains(&band.freq), "{:?} band at {} Hz", p.kind, band.freq);
                assert!(band.q > 0.0 && band.q <= 10.0, "{:?} band Q {}", p.kind, band.q);
                assert!(band.gain_db.abs() <= 12.0, "{:?} band gain {}", p.kind, band.gain_db);
            }
            eq.configure(&bands, p.preamp_db as f64, 0.0);
            assert_eq!(eq.is_identity(), p.bands.is_empty() && p.preamp_db == 0.0, "{:?}", p.kind);
            for f in [30.0, 60.0, 100.0, 220.0, 440.0, 1000.0, 2500.0, 4000.0, 8000.0, 12000.0] {
                let (left, right) = stereo_gain_at(&mut eq, f);
                assert!(left.is_finite() && left < 3.5 && (left - right).abs() < 1e-9, "{:?} is {left} / {right} dB at {f} Hz", p.kind);
            }
        }
    }

    #[test]
    fn retuning_a_cut_also_resets_the_boost_after_it() {
        let mut eq = Equalizer::new(48000, 1);
        let x = tone_at(90.0, 0.75);
        let mut y = vec![0f32; x.len()];
        for gain in [-11.5, -12.0] {
            eq.configure(&[b(EqKind::Peaking, 90.0, gain, 3.0), b(EqKind::Peaking, 90.0, 11.5, 3.0)], 0.0, 0.0);
            eq.process_f32(&x, &mut y);
        }
        assert!(peak(&y) < 0.8, "a deeper cut peaked at {}", peak(&y));
    }

    #[test]
    fn retuning_the_left_channel_keeps_the_right_channels_history() {
        let mut eq = Equalizer::new(48000, 2);
        let x: Vec<_> = tone_at(40.0, 0.75).into_iter().flat_map(|v| [v, v]).collect();
        let mut y = vec![0f32; x.len()];
        let right = Band { channel: CH_RIGHT, ..b(EqKind::Peaking, 40.0, -12.0, 10.0) };
        let left = |gain| Band { channel: CH_LEFT, ..b(EqKind::Peaking, 90.0, gain, 3.0) };
        eq.configure(&[left(-1.0), right], 0.0, 0.0);
        eq.process_f32(&x, &mut y);
        // A zero gain removes the left filter, moving the right filter to slot zero.
        for gain in [-2.0, 0.0, -1.0] {
            eq.configure(&[left(gain), right], 0.0, 0.0);
            eq.process_f32(&x, &mut y);
            let loudest = y.iter().skip(1).step_by(2).map(|v| v.abs()).fold(0.0f32, f32::max);
            assert!(loudest < 0.2, "left gain {gain}, right channel peaked at {loudest}");
        }
    }

    #[test]
    fn retuning_during_a_fade_keeps_the_wave_continuous() {
        let mut eq = Equalizer::new(48000, 1);
        let x = tone_at(90.0, 0.5);
        let mut y = vec![0f32; x.len()];
        let tune = |eq: &mut Equalizer, gain| eq.configure(&[b(EqKind::Peaking, 90.0, gain, 3.0)], 0.0, 0.0);
        tune(&mut eq, -12.0);
        eq.process_f32(&x, &mut y);
        tune(&mut eq, -11.5);
        eq.process_f32(&x[..400], &mut y[..400]);
        tune(&mut eq, -10.0);
        tune(&mut eq, -11.5);
        assert!(!eq.queued, "returning to the incoming setting cancels the retune");
        tune(&mut eq, -11.0);
        let mut reset = eq.clone();
        reset.reset();
        assert!((gain_at(&mut reset, 90.0) + 11.0).abs() < 0.01, "seek keeps the latest setting");
        eq.process_f32(&x[400..], &mut y[400..]);
        let step = y.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(step < 0.01, "jump of {step} between samples");
        assert!((20.0 * (rms(&y[9600..]) / rms(&x[9600..])).log10() + 11.0).abs() < 0.01);
    }

    #[test]
    fn switching_presets_does_not_spike() {
        let presets = eq_presets();
        let mut eq = Equalizer::new(48000, 1);
        let x = tone_at(6000.0, 0.5);
        let mut y = vec![0f32; x.len()];
        for kind in [PresetKind::TrebleCut, PresetKind::BassBoost] {
            let p = presets.iter().find(|p| p.kind == kind).unwrap();
            let bands: Vec<_> = p.bands.iter().map(Band::from).collect();
            eq.configure(&bands, p.preamp_db as f64, 0.0);
            eq.process_f32(&x, &mut y);
        }
        assert!(peak(&y) <= peak(&x), "both presets cut 6 kHz, but the switch peaked at {}", peak(&y));
    }

    #[test]
    fn graphic_equalizer_hits_sliders() {
        let sliders = [6.0, 6.0, 3.0, 0.0, -4.0, -4.0, 0.0, 3.0, 6.0, 9.0];
        let mut eq = Equalizer::new(48000, 1);
        eq.configure_graphic(&sliders, 0.0, 0.0);
        for (f, want) in crate::graphic::centres(10).into_iter().zip(sliders) {
            if f < 60.0 {
                continue; // 1 s is too short to measure 31 Hz precisely
            }
            let got = gain_at(&mut eq, f);
            assert!((got - want).abs() < 0.35, "{f} Hz: {got} dB, the slider says {want}");
        }
        let five = [4.0, -3.0, 2.0, 5.0, -2.0];
        eq.configure_graphic(&five, 0.0, 0.0);
        for (f, want) in crate::graphic::centres(5).into_iter().zip(five) {
            let got = gain_at(&mut eq, f);
            assert!((got - want).abs() < 0.35, "five bands, {f} Hz: {got} dB, the slider says {want}");
        }
        eq.configure_graphic(&[0.0; 10], 0.0, 0.0);
        let (x, mut y) = (vec![0f32; 960], vec![0f32; 960]);
        eq.process_f32(&x, &mut y);
        assert!(eq.is_identity(), "flat sliders cost nothing");
        eq.configure_graphic(&[4.0; 7], 0.0, 0.0);
        eq.process_f32(&x, &mut y);
        assert!(eq.is_identity(), "a slider count that is no layout plays nothing");
    }

    #[test]
    fn effects_off_cost_nothing() {
        let mut eq = Equalizer::new(48000, 2);
        eq.configure(&[], 0.0, 0.0);
        eq.configure_effects(&Effects::default());
        assert!(eq.is_identity());
        assert!(!Effects::default().on() && !Effects::default().guard());
        // A mono stream has no width to work on.
        let mut mono = Equalizer::new(48000, 1);
        mono.configure_effects(&Effects { virtualizer: 1.0, ..Effects::default() });
        assert!(mono.is_identity());
    }

    #[test]
    fn bass_boost_preset() {
        let presets = eq_presets();
        let boost = presets.iter().find(|p| p.kind == PresetKind::BassBoost).unwrap();
        let bands: Vec<Band> = boost.bands.iter().map(Band::from).collect();
        let mut eq = Equalizer::new(48000, 1);
        eq.configure(&bands, 0.0, 0.0);
        let low = gain_at(&mut eq, 40.0);
        assert!((low - 6.0).abs() < 1.0, "40 Hz: {low}");
        assert!((gain_at(&mut eq, 100.0) - 3.0).abs() < 1.0, "half at the corner");
        assert!(gain_at(&mut eq, 1000.0).abs() < 0.3 && gain_at(&mut eq, 5000.0).abs() < 0.1);
        assert_eq!(boost.preamp_db, -6.0, "its own boost taken back off");
    }

    #[test]
    fn volume_boost_with_limiter() {
        let fx = Effects { boost_db: 6.0, ..Effects::default() };
        assert!(fx.guard());
        let mut eq = Equalizer::new(48000, 2);
        eq.configure_effects(&fx);
        let (l, r) = stereo_gain_at(&mut eq, 1000.0);
        assert!((l - 6.0).abs() < 0.01 && (r - 6.0).abs() < 0.01, "{l} / {r}");
        eq.configure_output(0.0, false, -1.0, 120.0, 5.0);
        let x: Vec<f32> = tone_at(220.0, 0.9).iter().flat_map(|s| [*s, *s]).collect();
        let mut y = vec![0f32; x.len()];
        eq.reset();
        eq.process_f32(&x, &mut y);
        assert!(peak(&y) <= 10f64.powf(-1.0 / 20.0) * 1.001, "peak {}", peak(&y));
        assert!(eq.gain_reduction_db() > 4.0);
    }

    #[test]
    fn compressor_in_chain() {
        let c = crate::compressor::CompressorPreset::Car.settings();
        let mut eq = Equalizer::new(48000, 2);
        eq.configure_effects(&Effects { compressor: Some(crate::compressor::CompressorSettings { makeup_db: 0.0, ..c }), ..Effects::default() });
        let quiet = stereo_gain_at(&mut eq, 440.0).0; // the tone is -12 dBFS: 8 dB over, in the knee's reach
        assert!(eq.compression_db() > 2.0, "it works: {}", eq.compression_db());
        assert!(quiet < -2.0, "{quiet}");
        eq.configure_effects(&Effects { compressor: Some(crate::compressor::CompressorSettings { threshold_db: -6.0, ..c }), ..Effects::default() });
        assert!(!eq.is_identity());
        eq.configure_effects(&Effects::default());
        let (x, mut y) = (vec![0f32; 960], vec![0f32; 960]);
        eq.process_f32(&x, &mut y);
        assert!(eq.is_identity() && eq.compression_db() == 0.0, "off again is gone");
    }

    #[test]
    fn virtualizer_passes_centred_sound() {
        let mut eq = Equalizer::new(48000, 2);
        eq.configure_effects(&Effects { virtualizer: 1.0, ..Effects::default() });
        assert!(!eq.is_identity());
        let m = tone(1000.0);
        let x: Vec<f32> = m.iter().flat_map(|s| [*s, *s]).collect();
        let mut y = vec![0f32; x.len()];
        eq.process_f32(&x, &mut y);
        assert_eq!(x, y, "a centred tone passes as it came");
    }
}
