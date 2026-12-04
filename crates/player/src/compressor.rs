//! Stereo-linked feed-forward compressor (Giannoulis, Massberg, Reiss, JAES 2012):
//! frame peak level, a soft-knee static curve in dB, a smooth decoupled peak detector on the gain
//! reduction, then make-up gain. `α = exp(-1 / (τ fs))`. At rest a frame costs a compare; logs and powers
//! only run while reducing.

#[cfg(not(feature = "std"))]
use crate::math::Float;

/// 64-entry LUT for `1 / c` and `20 * log10(c)` where `c = 1 + (i + 0.5) / 64`.
/// Reduces `m in [1, 2)` to `|z| = |m / c - 1| <= 0.0078`, where a 5-term Taylor series for `ln(1 + z)`
/// reaches < 4e-13 dB accuracy with zero divisions.
const LOG_LUT_INV: [f64; 64] = {
    let mut t = [0.0; 64];
    let mut i = 0;
    while i < 64 {
        t[i] = 1.0 / (1.0 + (i as f64 + 0.5) / 64.0);
        i += 1;
    }
    t
};

/// `20 * log10(1 + (i + 0.5) / 64)`, computed in const via `atanh` series.
const LOG_LUT_DB: [f64; 64] = {
    const TWENTY_OVER_LN10: f64 = 8.685_889_638_065_037;
    let mut t = [0.0; 64];
    let mut i = 0;
    while i < 64 {
        let c = 1.0 + (i as f64 + 0.5) / 64.0;
        let u = (c - 1.0) / (c + 1.0);
        let u2 = u * u;
        let mut p = 1.0;
        let mut term = u2;
        let mut k = 3u32;
        while k <= 29 {
            p += term / k as f64;
            term *= u2;
            k += 2;
        }
        t[i] = (2.0 * TWENTY_OVER_LN10) * u * p;
        i += 1;
    }
    t
};

/// Fast `20 * log10(x)` for positive normal `x`, accurate to < 4e-13 dB with no division; infinity is
/// infinitely loud, as `log10` has it.
#[inline(always)]
fn linear_to_db(x: f64) -> f64 {
    if x == f64::INFINITY {
        return x;
    }
    const TWENTY_LOG10_2: f64 = 6.020_599_913_279_624;
    const TWENTY_OVER_LN10: f64 = 8.685_889_638_065_037;
    let bits = x.to_bits();
    let e = (((bits >> 52) as i64) - 1023) as f64;
    let m = f64::from_bits((bits & 0x000F_FFFF_FFFF_FFFF) | 0x3FF0_0000_0000_0000);
    let idx = ((bits >> 46) & 63) as usize;
    let z = m * LOG_LUT_INV[idx] - 1.0;
    let ln1p = z * (1.0 + z * (-0.5 + z * (1.0 / 3.0 + z * (-0.25 + z * 0.2))));
    e * TWENTY_LOG10_2 + LOG_LUT_DB[idx] + TWENTY_OVER_LN10 * ln1p
}

/// Soft-knee gain reduction (dB, >= 0) for a level `over` dB past the threshold with knee width `w`.
/// The slope is `1 - 1/ratio`.
/// Both sides are computed and one picked: music crosses the knee too often for a branch to guess.
#[inline(always)]
fn curve_db(over: f64, slope: f64, w: f64) -> f64 {
    use core::hint::select_unpredictable as pick;
    let knee = slope * (over + w / 2.0).powi(2) / (2.0 * w);
    let above = pick(2.0 * over.abs() <= w && w > 0.0, knee, slope * over);
    pick(2.0 * over <= -w, 0.0, above)
}

/// [`curve_db`] with precomputed `half_knee = w / 2` and `knee_scale = slope / (2 * w)`.
#[inline(always)]
fn curve_db_fast(over: f64, slope: f64, half_knee: f64, knee_scale: f64) -> f64 {
    use core::hint::select_unpredictable as pick;
    let t = over + half_knee;
    let knee = knee_scale * (t * t);
    let above = pick(over.abs() <= half_knee && half_knee > 0.0, knee, slope * over);
    pick(over <= -half_knee, 0.0, above)
}

/// The compressor's controls.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompressorSettings {
    /// Peak level where compression starts, dBFS.
    pub threshold_db: f64,
    /// dB in per dB out above the threshold, at least 1.
    pub ratio: f64,
    pub attack_ms: f64,
    pub release_ms: f64,
    /// Gain after the compression, dB.
    pub makeup_db: f64,
    /// Width of the soft knee around the threshold, dB; 0 is a hard knee.
    pub knee_db: f64,
}

/// The compressor's settings, one per use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CompressorPreset {
    /// Gentle leveling that leaves transients alone.
    Light,
    /// Strong upward leveling: quiet passages stay above road noise.
    Car,
    /// Peaks tamed fast, for listening at low volume.
    Night,
}

impl CompressorPreset {
    pub const ALL: [CompressorPreset; 3] = [CompressorPreset::Light, CompressorPreset::Car, CompressorPreset::Night];

    /// Make-up is about half the reduction at -6 dBFS; the limiter catches the rest.
    pub fn settings(self) -> CompressorSettings {
        match self {
            CompressorPreset::Light => CompressorSettings { threshold_db: -16.0, ratio: 2.0, attack_ms: 20.0, release_ms: 250.0, makeup_db: 2.5, knee_db: 6.0 },
            CompressorPreset::Car => CompressorSettings { threshold_db: -30.0, ratio: 4.0, attack_ms: 10.0, release_ms: 250.0, makeup_db: 10.0, knee_db: 10.0 },
            CompressorPreset::Night => CompressorSettings { threshold_db: -20.0, ratio: 6.0, attack_ms: 2.0, release_ms: 150.0, makeup_db: 5.0, knee_db: 6.0 },
        }
    }

    /// The preset nearest to `s`, each control measured against its range.
    pub fn nearest(s: CompressorSettings) -> CompressorPreset {
        let s = s.held();
        let span = |(lo, hi): (f64, f64)| hi - lo;
        let distance = |p: &CompressorPreset| {
            let q = p.settings();
            [
                (s.threshold_db - q.threshold_db) / span(THRESHOLD_DB),
                (s.ratio - q.ratio) / span(RATIO),
                (s.attack_ms - q.attack_ms) / span(ATTACK_MS),
                (s.release_ms - q.release_ms) / span(RELEASE_MS),
                (s.makeup_db - q.makeup_db) / span(MAKEUP_DB),
                (s.knee_db - q.knee_db) / span(KNEE_DB),
            ]
            .iter()
            .map(|d| d * d)
            .sum::<f64>()
        };
        CompressorPreset::ALL.into_iter().min_by(|a, b| distance(a).total_cmp(&distance(b))).expect("presets")
    }
}

impl Default for CompressorSettings {
    fn default() -> Self {
        CompressorPreset::Light.settings()
    }
}

/// Control ranges.
pub(crate) const THRESHOLD_DB: (f64, f64) = (-60.0, 0.0);
pub(crate) const RATIO: (f64, f64) = (1.0, 20.0);
pub(crate) const ATTACK_MS: (f64, f64) = (0.1, 200.0);
pub(crate) const RELEASE_MS: (f64, f64) = (10.0, 2000.0);
pub(crate) const MAKEUP_DB: (f64, f64) = (0.0, 24.0);
pub(crate) const KNEE_DB: (f64, f64) = (0.0, 24.0);

fn held(v: f64, (lo, hi): (f64, f64), fallback: f64) -> f64 {
    if v.is_finite() { v.clamp(lo, hi) } else { fallback }
}

impl CompressorSettings {
    /// Clamped to the ranges; NaN takes the default.
    pub fn held(self) -> CompressorSettings {
        let d = CompressorSettings::default();
        CompressorSettings {
            threshold_db: held(self.threshold_db, THRESHOLD_DB, d.threshold_db),
            ratio: held(self.ratio, RATIO, d.ratio),
            attack_ms: held(self.attack_ms, ATTACK_MS, d.attack_ms),
            release_ms: held(self.release_ms, RELEASE_MS, d.release_ms),
            makeup_db: held(self.makeup_db, MAKEUP_DB, d.makeup_db),
            knee_db: held(self.knee_db, KNEE_DB, d.knee_db),
        }
    }

    /// Static gain reduction (dB) for a steady peak level `x_db`.
    pub fn reduction_db(&self, x_db: f64) -> f64 {
        curve_db(x_db - self.threshold_db, 1.0 - 1.0 / self.ratio, self.knee_db)
    }
}

/// Frames the compressor's gain is interpolated over.
const GAIN_RUN: usize = 32;

/// Compressor state. Retuning while playing is smooth except for make-up gain.
#[derive(Clone, Copy, Debug)]
pub struct Compressor {
    s: CompressorSettings,
    /// Linear level at the bottom of the knee (below it the reduction is 0).
    quiet: f64,
    slope: f64,
    half_knee: f64,
    knee_scale: f64,
    attack: f64,
    one_minus_attack: f64,
    release: f64,
    one_minus_release: f64,
    makeup: f64,
    /// Detector stages, dB of reduction.
    y1: f64,
    y: f64,
    /// Largest reduction since last reset by the chain, dB.
    pub meter_db: f64,
}

impl Compressor {
    pub fn new(rate: f64, s: CompressorSettings) -> Self {
        let mut c = Compressor {
            s,
            quiet: 0.0,
            slope: 0.0,
            half_knee: 0.0,
            knee_scale: 0.0,
            attack: 0.0,
            one_minus_attack: 1.0,
            release: 0.0,
            one_minus_release: 1.0,
            makeup: 1.0,
            y1: 0.0,
            y: 0.0,
            meter_db: 0.0,
        };
        c.tune(rate, s);
        c
    }

    /// New settings, detector state kept.
    pub fn tune(&mut self, rate: f64, s: CompressorSettings) {
        let s = s.held();
        let coeff = |ms: f64| (-1.0 / (ms / 1000.0 * rate.max(1.0))).exp();
        self.s = s;
        self.quiet = 10f64.powf((s.threshold_db - s.knee_db / 2.0) / 20.0);
        self.slope = 1.0 - 1.0 / s.ratio;
        self.half_knee = s.knee_db * 0.5;
        self.knee_scale = if s.knee_db > 0.0 { self.slope / (2.0 * s.knee_db) } else { 0.0 };
        self.attack = coeff(s.attack_ms);
        self.one_minus_attack = 1.0 - self.attack;
        self.release = coeff(s.release_ms);
        self.one_minus_release = 1.0 - self.release;
        self.makeup = 10f64.powf(s.makeup_db / 20.0);
    }

    pub fn settings(&self) -> CompressorSettings {
        self.s
    }

    /// The gain for the detector's current reduction.
    #[inline]
    fn gain(&self) -> f64 {
        if self.y == 0.0 { self.makeup } else { self.makeup * 10f64.powf(-self.y / 20.0) }
    }

    /// Runs the detector over `peaks[..n]` and returns the gain at the end of the run.
    #[inline(always)]
    fn detect_run(&mut self, peaks: &[f64; GAIN_RUN], n: usize, max_peak: f64) -> f64 {
        let (mut y1, mut y, mut meter_db) = (self.y1, self.y, self.meter_db);
        let (attack, one_minus_attack, release, one_minus_release) = (self.attack, self.one_minus_attack, self.release, self.one_minus_release);
        if max_peak <= self.quiet {
            if y != 0.0 || y1 != 0.0 {
                for _ in 0..n {
                    y1 *= release;
                    y = attack * y + one_minus_attack * y1;
                    if y < 1e-9 {
                        y = 0.0;
                    }
                    meter_db = meter_db.max(y);
                }
                (self.y1, self.y, self.meter_db) = (y1, y, meter_db);
            }
            return self.gain();
        }
        let (quiet, threshold_db, slope, half_knee, knee_scale) = (self.quiet, self.s.threshold_db, self.slope, self.half_knee, self.knee_scale);
        for &peak in &peaks[..n] {
            let c = if peak > quiet {
                curve_db_fast(linear_to_db(peak) - threshold_db, slope, half_knee, knee_scale)
            } else {
                0.0
            };
            y1 = c.max(release * y1 + one_minus_release * c);
            y = attack * y + one_minus_attack * y1;
            if y < 1e-9 {
                y = 0.0;
            }
            meter_db = meter_db.max(y);
        }
        (self.y1, self.y, self.meter_db) = (y1, y, meter_db);
        self.gain()
    }

    /// Processes `frames` frames held channel after channel, all channels linked. The detector runs
    /// every frame; the gain is exact at the end of each run of [`GAIN_RUN`] frames and linear in
    /// between (within 0.25 dB on sudden hits). One frame is exact.
    pub fn block(&mut self, planar: &mut [f64], frames: usize) {
        if frames == 0 {
            return;
        }
        let mut from = self.gain();
        let mut start = 0;
        while start < frames {
            let n = GAIN_RUN.min(frames - start);
            let mut peaks = [0f64; GAIN_RUN];
            let mut max_peak = 0f64;
            for lane in planar.chunks_exact(frames) {
                for (p, &v) in peaks[..n].iter_mut().zip(&lane[start..start + n]) {
                    let a = v.abs();
                    *p = p.max(a);
                    max_peak = max_peak.max(a);
                }
            }
            let to = self.detect_run(&peaks, n, max_peak);
            for lane in planar.chunks_exact_mut(frames) {
                let run = &mut lane[start..start + n];
                if from == to {
                    if to != 1.0 {
                        run.iter_mut().for_each(|v| *v *= to);
                    }
                } else {
                    // Counted back from `to`, so the run's last frame gets it exactly.
                    let step = (to - from) / n as f64;
                    run.iter_mut().enumerate().for_each(|(k, v)| *v *= to - step * (n - 1 - k) as f64);
                }
            }
            from = to;
            start += n;
        }
    }

    /// [`Compressor::block`] over interleaved stereo pairs.
    pub(crate) fn block_stereo(&mut self, pairs: &mut [[f64; 2]]) {
        if pairs.is_empty() {
            return;
        }
        let mut from = self.gain();
        let (quiet, threshold_db, slope, half_knee, knee_scale) = (self.quiet, self.s.threshold_db, self.slope, self.half_knee, self.knee_scale);
        let (attack, one_minus_attack, release, one_minus_release) = (self.attack, self.one_minus_attack, self.release, self.one_minus_release);
        let (mut y1, mut y, mut meter_db) = (self.y1, self.y, self.meter_db);
        for chunk in pairs.chunks_mut(GAIN_RUN) {
            let n = chunk.len();
            for &[l, r] in chunk.iter() {
                let peak = l.abs().max(r.abs());
                let c = if peak > quiet {
                    curve_db_fast(linear_to_db(peak) - threshold_db, slope, half_knee, knee_scale)
                } else {
                    0.0
                };
                y1 = c.max(release * y1 + one_minus_release * c);
                y = attack * y + one_minus_attack * y1;
                if y < 1e-9 {
                    y = 0.0;
                }
                meter_db = meter_db.max(y);
            }
            let to = if y == 0.0 { self.makeup } else { self.makeup * 10f64.powf(-y / 20.0) };
            if from == to {
                if to != 1.0 {
                    for p in chunk.iter_mut() {
                        p[0] *= to;
                        p[1] *= to;
                    }
                }
            } else {
                let step = (to - from) / n as f64;
                for (k, p) in chunk.iter_mut().enumerate() {
                    let g = to - step * (n - 1 - k) as f64;
                    p[0] *= g;
                    p[1] *= g;
                }
            }
            from = to;
        }
        (self.y1, self.y, self.meter_db) = (y1, y, meter_db);
    }

    pub fn reset(&mut self) {
        (self.y1, self.y, self.meter_db) = (0.0, 0.0, 0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48_000.0;

    fn hard(threshold_db: f64, ratio: f64) -> CompressorSettings {
        CompressorSettings { threshold_db, ratio, attack_ms: 5.0, release_ms: 100.0, makeup_db: 0.0, knee_db: 0.0 }
    }

    /// Frames per buffer in the tests, as the sink hands them over.
    const BUFFER: usize = 1000;

    /// `left` and `right` through `c` a buffer at a time.
    fn compress(c: &mut Compressor, left: &mut [f64], right: &mut [f64]) {
        for (l, r) in left.chunks_mut(BUFFER).zip(right.chunks_mut(BUFFER)) {
            let mut planar: Vec<f64> = l.iter().chain(r.iter()).copied().collect();
            c.block(&mut planar, l.len());
            let (pl, pr) = planar.split_at(l.len());
            l.copy_from_slice(pl);
            r.copy_from_slice(pr);
        }
    }

    /// A stereo sine at `db` dBFS through `c`: (gain in dB over the last tenth, per-frame gain).
    fn run(c: &mut Compressor, db: f64, secs: f64, freq: f64) -> (f64, Vec<f64>) {
        let a = 10f64.powf(db / 20.0);
        let n = (secs * RATE) as usize;
        let x: Vec<f64> = (0..n).map(|i| a * (core::f64::consts::TAU * freq * i as f64 / RATE).sin()).collect();
        let (mut l, mut r) = (x.clone(), x.clone());
        compress(c, &mut l, &mut r);
        let gains = x.iter().zip(&l).map(|(x, y)| if x.abs() > 1e-12 { y / x } else { f64::NAN }).collect();
        let out_peak = l[n - n / 10..].iter().fold(0f64, |m, v| m.max(v.abs()));
        (20.0 * (out_peak / a).log10(), gains)
    }

    #[test]
    fn follows_curve() {
        let s = hard(-20.0, 4.0);
        assert_eq!(s.reduction_db(-30.0), 0.0);
        assert_eq!(s.reduction_db(-20.0), 0.0);
        assert!((s.reduction_db(-8.0) - 9.0).abs() < 1e-12, "12 dB over at 4:1 is 3 dB over: 9 dB off");
        let soft = CompressorSettings { knee_db: 8.0, ..s };
        assert_eq!(soft.reduction_db(-24.0), 0.0, "the bottom of the knee");
        assert!((soft.reduction_db(-16.0) - 3.0).abs() < 1e-12, "the top of the knee joins the line");
        let mid = soft.reduction_db(-20.0);
        assert!(mid > 0.0 && mid < 3.0, "inside the knee it bends: {mid}");
        // Continuous, and never more reduction than the hard knee's line would give past the knee.
        for x in -30..0 {
            let (a, b) = (soft.reduction_db(x as f64), soft.reduction_db(x as f64 + 0.01));
            assert!(b >= a && b - a < 0.01, "at {x} dB");
        }
        assert_eq!(CompressorSettings { ratio: 1.0, ..s }.reduction_db(0.0), 0.0, "1:1 does nothing");

        // Steady tones follow curve.
        let s = CompressorSettings { knee_db: 6.0, ..hard(-20.0, 3.0) };
        for db in [-40.0, -22.0, -20.0, -12.0, -6.0, 0.0] {
            let mut c = Compressor::new(RATE, s);
            let (gain, _) = run(&mut c, db, 2.0, 220.0);
            let want = -s.reduction_db(db);
            assert!((gain - want).abs() < 0.2, "{db} dBFS: {gain} dB, the curve says {want}");
        }
    }

    #[test]
    fn attack_and_release_times() {
        let s = CompressorSettings { attack_ms: 10.0, release_ms: 200.0, ..hard(-30.0, 4.0) };
        let mut c = Compressor::new(RATE, s);
        // Quiet, then a step up to -6 dBFS: 18 dB of reduction once it has settled.
        run(&mut c, -40.0, 0.5, 1000.0);
        assert_eq!(c.y, 0.0, "nothing below the threshold");
        let (_, g) = run(&mut c, -6.0, 0.5, 1000.0);
        let reduction = |g: &[f64], ms: f64| {
            let at = (ms / 1000.0 * RATE) as usize;
            // The largest gain around there (a sample near a zero crossing reads nothing).
            -20.0 * g[at..at + 48].iter().filter(|v| v.is_finite()).fold(0f64, |m, v| m.max(*v)).log10()
        };
        let full = 18.0;
        let at_attack = reduction(&g, 10.0);
        assert!((at_attack / full - 0.63).abs() < 0.08, "after one attack time {at_attack} dB of {full}");
        assert!(reduction(&g, 1.0) < full * 0.2, "not at once");
        assert!((reduction(&g, 100.0) - full).abs() < 0.2, "settled");
        // Back to quiet: the release lets go over its own time, far slower than the attack.
        let (_, g) = run(&mut c, -40.0, 1.0, 1000.0);
        let r = |ms: f64| reduction(&g, ms);
        assert!(r(20.0) > full * 0.8, "20 ms into the release it still holds {}", r(20.0));
        let at_release = r(200.0);
        assert!(at_release > full * 0.25 && at_release < full * 0.5, "after one release time {at_release} dB of {full}");
        assert!(r(900.0) < 0.3, "and it lets go: {}", r(900.0));
    }

    #[test]
    fn channels_are_linked() {
        let mut c = Compressor::new(RATE, hard(-20.0, 4.0));
        let mut l: Vec<f64> = (0..48_000).map(|i| (core::f64::consts::TAU * 440.0 * i as f64 / RATE).sin()).collect();
        let mut r: Vec<f64> = l.iter().map(|x| 0.01 * x).collect();
        compress(&mut c, &mut l, &mut r);
        assert!(c.meter_db > 6.0, "it compressed: {}", c.meter_db);
        for (a, b) in l.iter().zip(&r).skip(24_000).filter(|(a, _)| a.abs() > 0.1) {
            assert!((b / a - 0.01).abs() < 1e-9, "the quiet side follows the loud one");
        }
    }

    #[test]
    fn below_knee_only_makeup() {
        let (mut l, mut r) = (vec![0.1; 5000], vec![-0.05; 5000]);
        compress(&mut Compressor::new(RATE, CompressorSettings { makeup_db: 0.0, ..hard(-10.0, 4.0) }), &mut l, &mut r);
        assert!(l.iter().all(|v| *v == 0.1) && r.iter().all(|v| *v == -0.05), "bit for bit");
        let (mut l, mut r) = ([0.1], [-0.05]);
        compress(&mut Compressor::new(RATE, CompressorSettings { makeup_db: 6.0206, ..hard(-10.0, 4.0) }), &mut l, &mut r);
        assert!((l[0] - 0.2).abs() < 1e-4 && (r[0] + 0.1).abs() < 1e-4);
    }

    /// Bursts over quiet, with hits that start between gain points: the interpolated gain stays near the
    /// exact gain of a frame at a time, and lands on it at the end of every run.
    #[test]
    fn interpolated_gain_follows_exact() {
        let s = CompressorPreset::Car.settings();
        let n = 96_000;
        let x: Vec<f64> = (0..n)
            .map(|i| {
                let level = if (i + 7) % 9_001 < 2_500 { 0.95 } else { 0.02 };
                level * (core::f64::consts::TAU * 330.0 * i as f64 / RATE).sin()
            })
            .collect();
        let mut exact = Compressor::new(RATE, s);
        let want: Vec<f64> = x.iter().map(|&v| {
            let mut f = [v, v];
            exact.block(&mut f, 1);
            f[0]
        }).collect();
        let mut c = Compressor::new(RATE, s);
        let (mut l, mut r) = (x.clone(), x.clone());
        compress(&mut c, &mut l, &mut r);
        assert_eq!(l, r);
        assert!(c.meter_db > 10.0 && c.meter_db == exact.meter_db, "the meter reads every frame: {} / {}", c.meter_db, exact.meter_db);
        let errors: Vec<f64> = x.iter().zip(&l).zip(&want).filter(|((x, _), _)| x.abs() > 1e-3).map(|((x, y), w)| (20.0 * (y / x).log10() - 20.0 * (w / x).log10()).abs()).collect();
        let max = errors.iter().fold(0f64, |m, e| m.max(*e));
        let mean = errors.iter().sum::<f64>() / errors.len() as f64;
        assert!(max > 0.0 && max < 0.25 && mean < 0.01, "max {max} dB, mean {mean} dB");
        for k in (GAIN_RUN - 1..BUFFER).step_by(GAIN_RUN).chain([BUFFER - 1]) {
            assert_eq!(l[k], want[k], "frame {k} ends a run");
        }
    }

    #[test]
    fn presets_narrow_dynamics() {
        for p in CompressorPreset::ALL {
            let s = p.settings();
            assert_eq!(s.held(), s, "{p:?} is inside the ranges");
            // A quiet passage and a loud one end up closer together than they went in.
            let (mut a, mut b) = (Compressor::new(RATE, s), Compressor::new(RATE, s));
            let (quiet, _) = run(&mut a, -30.0, 2.0, 220.0);
            let (loud, _) = run(&mut b, -3.0, 2.0, 220.0);
            let spread = (-3.0 + loud) - (-30.0 + quiet);
            assert!(spread < 27.0 - 4.0, "{p:?}: 27 dB apart went in, {spread} came out");
        }
    }

    #[test]
    fn nearest_preset() {
        for p in CompressorPreset::ALL {
            assert_eq!(CompressorPreset::nearest(p.settings()), p);
        }
        let deep = CompressorSettings { threshold_db: -28.0, ratio: 5.0, attack_ms: 5.0, release_ms: 120.0, makeup_db: 8.0, knee_db: 8.0 };
        assert_eq!(CompressorPreset::nearest(deep), CompressorPreset::Car, "deep and loud");
        let fast = CompressorSettings { attack_ms: 1.0, ratio: 10.0, ..CompressorPreset::Light.settings() };
        assert_eq!(CompressorPreset::nearest(fast), CompressorPreset::Night, "quick and hard on peaks");
    }

    /// An infinite sample is infinitely loud: the other channel gets no gain, then and after, and the meter
    /// says so. NaN in one lane leaves the other lane's level to decide.
    #[test]
    fn malformed_samples() {
        let s = CompressorPreset::Light.settings();
        let block = |c: &mut Compressor, mut frame: [f64; 2]| {
            c.block(&mut frame, 1);
            frame
        };
        let mut c = Compressor::new(RATE, s);
        assert_eq!(block(&mut c, [f64::INFINITY, 1.0])[1], 0.0);
        assert_eq!(c.meter_db, f64::INFINITY);
        assert_eq!(block(&mut c, [0.5, 0.5]), [0.0, 0.0], "no gain back from infinity");
        let (mut a, mut b) = (Compressor::new(RATE, s), Compressor::new(RATE, s));
        assert_eq!(block(&mut a, [f64::NAN, 0.9])[1], block(&mut b, [0.0, 0.9])[1]);
        assert_eq!(a.meter_db, b.meter_db);
        assert_eq!(block(&mut a, [0.3, 0.3]), block(&mut b, [0.3, 0.3]));
    }

    /// The detector's logarithm is `20 log10` to well under a millionth of a dB, at each table bin's edges
    /// across the exponents a sample takes, and the knee is the curve's.
    #[test]
    fn detector_follows_the_curve() {
        for e in -60..=4 {
            for i in 0..=64 {
                let x = 2f64.powi(e) * (1.0 + i as f64 / 64.0);
                for x in [x, f64::from_bits(x.to_bits() - 1), f64::from_bits(x.to_bits() + 1)] {
                    let (got, want) = (linear_to_db(x), 20.0 * x.log10());
                    assert!((got - want).abs() < 1e-9, "{x}: {got} against {want}");
                }
            }
        }
        assert_eq!(linear_to_db(f64::INFINITY), f64::INFINITY);
        for knee in [0.0, 6.0, 12.0] {
            let s = CompressorSettings { knee_db: knee, ..hard(-20.0, 3.0) };
            let c = Compressor::new(RATE, s);
            for over in [-knee, -knee / 2.0, -1e-9, 0.0, 1e-9, knee / 4.0, knee / 2.0, knee / 2.0 + 1e-9, knee, 30.0] {
                let (got, want) = (curve_db_fast(over, c.slope, c.half_knee, c.knee_scale), s.reduction_db(over + s.threshold_db));
                assert!((got - want).abs() < 1e-12, "knee {knee}, {over} dB over: {got} against {want}");
            }
        }
    }

    /// Stereo pairs and channel lanes compress alike, for blocks around a gain run's length.
    #[test]
    fn stereo_block_is_planar_block() {
        let s = CompressorPreset::Night.settings();
        let x: Vec<[f64; 2]> = (0..4000)
            .map(|i| {
                let level = if (i / 700) % 2 == 0 { 0.9 } else { 0.03 };
                let t = core::f64::consts::TAU * i as f64 / RATE;
                [level * (440.0 * t).sin(), level * 0.6 * (95.0 * t).sin()]
            })
            .collect();
        for block in [1, 31, 32, 33, 1000] {
            let (mut a, mut b) = (Compressor::new(RATE, s), Compressor::new(RATE, s));
            for frames in x.chunks(block) {
                let mut pairs = frames.to_vec();
                a.block_stereo(&mut pairs);
                let mut planar: Vec<f64> = frames.iter().map(|f| f[0]).chain(frames.iter().map(|f| f[1])).collect();
                b.block(&mut planar, frames.len());
                let lanes: Vec<[f64; 2]> = (0..frames.len()).map(|k| [planar[k], planar[frames.len() + k]]).collect();
                assert_eq!(pairs, lanes, "blocks of {block}");
            }
            assert_eq!((a.y, a.y1, a.meter_db), (b.y, b.y1, b.meter_db));
        }
    }

    #[test]
    fn invalid_settings_are_clamped() {
        let s = CompressorSettings { threshold_db: f64::NAN, ratio: 0.2, attack_ms: -1.0, release_ms: f64::INFINITY, makeup_db: 99.0, knee_db: -3.0 }.held();
        assert_eq!(s.threshold_db, CompressorSettings::default().threshold_db);
        assert_eq!((s.ratio, s.attack_ms, s.release_ms, s.makeup_db, s.knee_db), (1.0, 0.1, CompressorSettings::default().release_ms, 24.0, 0.0));
    }
}
