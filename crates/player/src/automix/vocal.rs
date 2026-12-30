//! The vocal activity curve synced lyrics are checked against (nori-lyrics sync.rs), measured from the analysis's
//! own FFT. A voice is one pitched sound in 300 Hz-3 kHz that never holds still. Each frame finds the band's clear
//! spectral peaks and keeps those that belong to its strongest harmonic series (F0 80-1000 Hz, found among peaks
//! that last over three frames): a lead voice is one series, while noise (drums, a cymbal swelling into a line)
//! has peaks that come and go and fit no series. Over those it sums how far the log level moved (syllables) and
//! how far each lasting peak's frequency moved (vibrato, glides; a held note does not move). On real songs it
//! is weak on level (AUC about 0.75) but good on timing; the band, peak test and series were tuned there.
//! A stereo song is measured on the middle of its image only, gating out panned guitars
//! ([`centre`]). Beside it, the loudness of the band's loudest sixth of an octave: a rapped voice over a
//! melodic beat, whose series the tracker loses to the beat's, is still the band's loudest sound (nori-lyrics
//! reads it where the movement places no line). Two bytes per [`CURVE_EVERY`] frames, about two kilobytes a
//! minute.

use rustfft::num_complex::Complex32;
use wide::f32x8;

/// The voice band, Hz.
pub(crate) const LO_HZ: f64 = 300.0;
pub(crate) const HI_HZ: f64 = 3000.0;
/// Log compression of the band's amplitudes, as for the onset curves.
const GAMMA: f32 = 1000.0;
/// A peak is this many times the power of the bins three away from it.
const PEAK_OVER: f32 = 5.0;
/// A peak lasts when the frame before had one within this many bins of it, and the one before that twice as far.
const LASTS_BINS: f32 = 1.5;
/// A lasting peak's frequency moving this far in two frames (23 ms) counts in full: about the steepest slope of
/// a sung vibrato.
const MOVE_FULL_CENTS: f32 = 30.0;
/// How much a peak's frequency movement counts beside its level movement, per unit of its compressed amplitude.
const MOVE_WEIGHT: f32 = 0.5;
/// The fundamental of the harmonic series looked for, Hz.
const F0_LO_HZ: f64 = 80.0;
const F0_HI_HZ: f64 = 1000.0;
/// Candidates for the series' fundamental: the strongest lasting peaks, each as harmonic 1 to [`HARMONICS`].
const CANDIDATES: usize = 8;
const HARMONICS: usize = 8;
/// A peak is harmonic `r` of a fundamental when within this many bins plus [`HARMONIC_SHARE`] of `r` × F0...
const HARMONIC_BINS: f32 = 0.3;
const HARMONIC_SHARE: f32 = 0.015;
/// ...and counts toward the series this much less for each harmonic up, so a series an octave low loses.
const HARMONIC_DECAY: f32 = 0.92;
/// Precomputed `HARMONIC_DECAY.powi(k)` for `k = 0..64` (highest harmonic in 300-3000 Hz at 80 Hz F0 is 38).
const HARMONIC_POW: [f32; 64] = {
    let mut t = [0.0f32; 64];
    let mut v = 1.0f64;
    let mut k = 0;
    while k < 64 {
        t[k] = v as f32;
        v *= HARMONIC_DECAY as f64;
        k += 1;
    }
    t
};
/// Averaging time of each bin's mid and side power, seconds: long enough that double-tracked panned guitars read
/// steadily off centre, short enough to follow a voice coming in.
const CENTRE_SMOOTH_S: f64 = 0.1;
/// A bin whose channels are less alike than this is not in the middle ([`centre`]); tuned on `metal_band`.
const CENTRE_FLOOR: f32 = 0.6;
/// Analysis frames per curve frame: about 17 a second, 58 ms each.
pub(crate) const CURVE_EVERY: usize = 5;
/// The stored form's version: a curve in another is measured again.
pub(crate) const CURVE_VERSION: u8 = 4;
/// Bytes of the stored form before the levels: the version, the frame rate and the time of frame 0.
const HEADER: usize = 9;
/// A curve frame's movement `m` is stored as `ln(1 + m) * LEVEL_SCALE`, clamped to a byte.
const LEVEL_SCALE: f32 = 40.0;
/// The loudness is the loudest of the band's bands this many octaves wide...
const LOUD_BAND_OCTAVES: f64 = 1.0 / 6.0;
/// ...stored as `(dBFS + LOUD_FLOOR_DB) * LOUD_STEPS_PER_DB`, clamped to a byte.
const LOUD_FLOOR_DB: f32 = 120.0;
const LOUD_STEPS_PER_DB: f32 = 2.0;

/// Builds the curve from each analysis frame's spectrum.
pub struct Tracker {
    lo: usize,
    hi: usize,
    amp_norm: f32,
    /// The band's power, with three bins of margin each side for the peak test.
    pow: Vec<f32>,
    /// The band's power the frame before.
    prev: Vec<f32>,
    /// Which bins of the band are clear peaks this frame.
    clear: Vec<bool>,
    /// The mid's and the side's power per bin of `pow`, averaged over about [`CENTRE_SMOOTH_S`].
    mid_pow: Vec<f32>,
    side_pow: Vec<f32>,
    /// The average's weight on what it was the frame before.
    keep: f32,
    /// Boundary between lower and upper harmonics in fractional bins.
    upper_bin: f32,
    articulation: Articulation,
    acc: f32,
    n: usize,
    curve: Vec<f32>,
    /// Peak positions in fractional bins, ascending, of the frame before and the one before that.
    before: [Vec<f32>; 2],
    /// This frame's peaks.
    peaks: Vec<Peak>,
    /// Scratch: lasting peaks `(at, amp)` for [`Tracker::strongest_series`].
    lasting: Vec<(f32, f32)>,
    /// The series' fundamental range, bins.
    f0_bins: (f32, f32),
    /// Where each [`LOUD_BAND_OCTAVES`] band starts in the band (bins from `lo`), then where the last ends.
    loud_bands: Vec<usize>,
    /// The loudest band's power summed over the curve frame so far, and the loudness of each curve frame, dBFS.
    loud_acc: f32,
    loudness: Vec<f32>,
}

/// A clear spectral peak of one frame.
#[derive(Clone, Copy)]
struct Peak {
    /// Fractional bin.
    at: f32,
    /// Log-compressed amplitude.
    amp: f32,
    /// How far the log level moved around it since the frame before.
    level_move: f32,
    /// Linear amplitude at the curve's gain, for weighting harmonics.
    linear: f32,
    /// Signed frequency change over two frames, in cents. None for a new peak.
    cents: Option<f32>,
}

/// Power in this frame's peaks and in the strongest harmonic series.
#[derive(Default)]
struct Lead {
    peaks: f32,
    series: f32,
    upper: f32,
    side: f32,
    steady: f32,
    strongest: f32,
    dominant_bin: f32,
}

/// A lead can pulse as strongly as syllables. Look for independent evidence
/// of singing before using those pulses to veto a transition.
#[derive(Default)]
struct Articulation {
    recent_bends: u8,
    recent_vowels: u8,
    frames: usize,
    moving: usize,
    upper_bends: usize,
    slides: usize,
    pitches: [f32; 8],
    in_phrase: usize,
    peak: usize,
    active: usize,
    stationary: usize,
    changes: usize,
    // Fundamental and dominant peak about a syllable ago (20 × 11.6 ms).
    history: [Option<(f32, f32)>; 20],
}

fn sustained(recent: &mut u8, present: bool) -> bool {
    // Four of six frames reject a single noisy attack.
    *recent = ((*recent << 1) | u8::from(present)) & 0x3f;
    recent.count_ones() >= 4
}

impl Articulation {
    const PHRASE: usize = 344; // Four seconds at the analyzer's 11.6 ms hop.

    // A portamento travels through the intervening pitches. A chord
    // change jumps between them, and vibrato usually turns back before
    // it has covered a semitone. Reject both over roughly 90 ms.
    fn slides_to(&self, pitch: f32) -> bool {
        let start = self.frames % self.pitches.len();
        let from = self.pitches[start];
        let delta = pitch - from;
        (0.05 * pitch..0.24 * pitch).contains(&delta.abs()) && (1..self.pitches.len()).all(|i| {
            let at = self.pitches[(start + i) % self.pitches.len()];
            let line = from + delta * i as f32 / self.pitches.len() as f32;
            (at - line).abs() < 0.04 * pitch
        })
    }

    fn push(&mut self, bent: bool, f0: Option<f32>, lead: Lead) {
        let moving = sustained(&mut self.recent_bends, bent);
        self.moving += usize::from(moving);
        let bright = usize::from(moving && lead.upper > 0.1 * lead.series);
        let pitch = f0.unwrap_or_default();
        if bright != 0 && lead.side < 0.05 * lead.series && self.slides_to(pitch) {
            self.slides += 1;
        }
        self.pitches[self.frames % self.pitches.len()] = pitch;
        self.upper_bends += bright;
        self.in_phrase += bright;
        self.peak = self.peak.max(self.in_phrase);

        // Look for energy on both sides of 1 kHz. Requiring one dominant
        // series makes chord changes less likely to mimic a vowel change.
        let active = lead.series > 64.0; // About -42 dBFS at GAMMA.
        let clear = active && lead.series > 0.95 * lead.peaks;
        let vowel = sustained(
            &mut self.recent_vowels,
            clear && lead.upper > 0.08 * lead.series && lead.upper < 0.92 * lead.series,
        );
        self.active += usize::from(active);
        self.stationary += usize::from(active && !vowel && lead.steady > 0.7 * lead.series);
        let slot = self.frames % self.history.len();
        let now = f0.filter(|_| clear).map(|f| (f, lead.dominant_bin));
        if let (Some((f, peak)), Some((prev_f, prev_peak))) = (now, self.history[slot]) {
            // The strongest partial changed, but the note moved less than
            // about half a semitone. A volume pulse alone cannot do this.
            let same_note = (f - prev_f).abs() < 0.035 * f;
            self.changes += usize::from(vowel && same_note && (peak - prev_peak).abs() > 0.25 * peak);
        }
        self.history[slot] = now;
        self.frames += 1;
        if self.frames.is_multiple_of(Self::PHRASE) {
            self.in_phrase = 0;
        }
    }

    fn instrumental(&self) -> bool {
        if self.frames < 2 * Self::PHRASE {
            return false;
        }
        // Unbroken vibrato provides no evidence of separate syllables.
        if self.moving * 8 > self.frames * 7 {
            return true;
        }
        // Pitch correction can leave changing vowel resonances intact.
        if self.changes >= Self::PHRASE / 8 && self.changes * 16 >= self.active {
            return false;
        }
        // A section of strings or horns can bend in unison for most
        // of a song. Only discount repeated bends after a long listen,
        // with little evidence of centered slides or changing vowels.
        let bright = self.upper_bends;
        if self.active >= 8 * Self::PHRASE && bright * 20 > self.active && bright * 3 > self.moving * 2
            && self.slides * 64 < bright && self.changes * 4 < bright
        {
            return true;
        }
        // Allow weaker bends in mixes without a persistent fixed-pitch
        // backing. Low harmonics alone often trace a bass solo.
        // Long pauses between lines should not dilute the evidence.
        // Keep a minimum of two phrases for a very sparse recording.
        let active = self.active.max(2 * Self::PHRASE);
        let required = if self.stationary * 4 < self.active { active / 64 } else { active / 32 };
        // A third of a second of bright bends in one phrase can stand
        // on its own. Otherwise look for upper harmonics or vowel changes
        // across the song. Scattered attacks often come from a bass solo.
        let supported = self.upper_bends + self.changes;
        self.peak < Self::PHRASE / 12 && (self.moving < required || supported * 5 < self.moving * 2)
    }
}

/// Whether the peak at bin `at` is a harmonic of the fundamental `f0` (bins).
fn harmonic(f0: f32, at: f32) -> bool {
    let r = (at / f0).round();
    r >= 1.0 && (at - r * f0).abs() <= HARMONIC_BINS + HARMONIC_SHARE * at
}

/// All three frames' peaks arrive in frequency order. Advance to the pair
/// around `at` and keep the lower neighbor for the next search.
fn nearest(sorted: &mut &[f32], at: f32, reach: f32) -> Option<f32> {
    while sorted.len() >= 2 && sorted[1] <= at {
        *sorted = &sorted[1..];
    }
    let mut delta = at - sorted.first()?;
    if let Some(&next) = sorted.get(1) {
        let other = at - next;
        if other.abs() < delta.abs() {
            delta = other;
        }
    }
    (delta.abs() <= reach).then_some(delta)
}

impl Tracker {
    /// For an `n`-point FFT at `sr` Hz where |X| × `amp_norm` is a sine's amplitude; `frames` sizes the curve.
    pub fn new(n: usize, hop: usize, sr: f64, amp_norm: f32, frames: usize) -> Self {
        let bin_hz = sr / n as f64;
        let lo = ((LO_HZ / bin_hz).ceil() as usize).max(4);
        let hi = ((HI_HZ.min(sr / 2.0 * 0.9) / bin_hz) as usize).min(n / 2 - 4).max(lo + 8);
        let w = hi - lo + 1;
        Tracker {
            lo,
            hi,
            amp_norm,
            pow: vec![0.0; w + 6],
            prev: vec![0.0; w],
            clear: vec![false; w],
            mid_pow: vec![0.0; w + 6],
            side_pow: vec![0.0; w + 6],
            keep: (-(hop as f64) / sr / CENTRE_SMOOTH_S).exp() as f32,
            upper_bin: (1000.0 / bin_hz) as f32,
            articulation: Articulation::default(),
            acc: 0.0,
            n: 0,
            curve: Vec::with_capacity(frames / CURVE_EVERY + 2),
            before: [Vec::with_capacity(w), Vec::with_capacity(w)],
            peaks: Vec::with_capacity(w),
            lasting: Vec::with_capacity(w),
            f0_bins: ((F0_LO_HZ / bin_hz) as f32, (F0_HI_HZ / bin_hz) as f32),
            loud_bands: loud_bands(lo, w, bin_hz),
            loud_acc: 0.0,
            loudness: Vec::with_capacity(frames / CURVE_EVERY + 2),
        }
    }

    /// One frame's spectrum of a mono source.
    pub fn frame(&mut self, spec: &[Complex32]) {
        let (lo, hi, keep) = (self.lo, self.hi, self.keep);
        for (((p, c), mp), sp) in self.pow.iter_mut().zip(&spec[lo - 3..=hi + 3]).zip(&mut self.mid_pow).zip(&mut self.side_pow) {
            *p = c.norm_sqr();
            // Kept up so a stereo stretch after a mono one starts from what was heard.
            *mp = keep * *mp + (1.0 - keep) * *p;
            *sp *= keep;
        }
        self.step();
    }

    /// One frame of a stereo source: its mid and side spectra. Each bin's mid is weighted by how centred it has
    /// sounded lately ([`centre`]).
    pub fn frame_stereo(&mut self, mid: &[Complex32], side: &[Complex32]) {
        let (lo, hi, keep) = (self.lo, self.hi, self.keep);
        let bins = mid[lo - 3..=hi + 3].iter().zip(&side[lo - 3..=hi + 3]);
        for (((p, (m, s)), mp), sp) in self.pow.iter_mut().zip(bins).zip(&mut self.mid_pow).zip(&mut self.side_pow) {
            let m = m.norm_sqr();
            *mp = keep * *mp + (1.0 - keep) * m;
            *sp = keep * *sp + (1.0 - keep) * s.norm_sqr();
            *p = m * centre(*mp, *sp);
        }
        self.step();
    }

    /// The movement of this frame's voice, read from the peaks in `pow`, added to the curve.
    fn step(&mut self) {
        let w = self.prev.len();
        let g = GAMMA * self.amp_norm;
        let mut done = 0usize;
        self.peaks.clear();
        let (mut last, mut prior) = (&self.before[0][..], &self.before[1][..]);
        // Every bin is tested without a branch: which are peaks cannot be predicted.
        for (clear, p) in self.clear.iter_mut().zip(self.pow.array_windows::<7>()) {
            *clear = (p[3] >= p[2]) & (p[3] >= p[4]) & (p[3] > PEAK_OVER * 0.5 * (p[0] + p[6]));
        }
        for j in 0..w {
            if self.clear[j] {
                let k = j + 3;
                let p = self.pow[k];
                let mut level_move = 0f32;
                for i in j.saturating_sub(1).max(done)..(j + 2).min(w) {
                    let now = 1.0 + g * self.pow[i + 3].sqrt();
                    let before = 1.0 + g * self.prev[i].sqrt();
                    level_move += (now / before).ln().abs();
                }
                done = (j + 2).min(w);
                // A parabola through the log powers puts the peak between bins.
                let (a, b, c) = (self.pow[k - 1].max(1e-20).ln(), p.max(1e-20).ln(), self.pow[k + 1].max(1e-20).ln());
                let d = a - 2.0 * b + c;
                let at = (self.lo + j) as f32 + if d < -1e-9 { (0.5 * (a - c) / d).clamp(-0.5, 0.5) } else { 0.0 };
                let cents = nearest(&mut last, at, LASTS_BINS)
                    .and_then(|_| nearest(&mut prior, at, 2.0 * LASTS_BINS))
                    .map(|d| 1200.0 / std::f32::consts::LN_2 * d / at);
                let linear = g * p.sqrt();
                self.peaks.push(Peak { at, amp: (1.0 + linear).ln(), linear, level_move, cents });
            }
        }
        let f0 = self.strongest_series();
        let mut moved = 0.0;
        let mut total = 0.0;
        let mut weight = [0.0; 2];
        let mut count = [0; 2];
        let mut lead = Lead::default();
        for p in &self.peaks {
            let power = p.linear * p.linear;
            lead.peaks += power;
            if !f0.is_some_and(|f| harmonic(f, p.at)) {
                continue;
            }
            lead.series += power;
            let k = p.at.round() as usize + 3 - self.lo;
            let (mid, side) = (self.mid_pow[k], self.side_pow[k]);
            lead.side += power * side / (mid + side).max(1e-20);
            if p.at >= self.upper_bin {
                lead.upper += power;
            }
            if p.cents.is_some_and(|d| d.abs() < 4.0) {
                lead.steady += power;
            }
            if power > lead.strongest {
                lead.strongest = power;
                lead.dominant_bin = p.at;
            }
            let cents = p.cents.unwrap_or(0.0);
            moved += p.level_move + MOVE_WEIGHT * p.amp * (cents.abs() / MOVE_FULL_CENTS).min(1.0);
            if p.cents.is_some() {
                total += p.linear;
                // Ignore jitter, jumps between notes and peaks below about -50 dBFS.
                if (6.0..60.0).contains(&cents.abs()) && p.linear > 3.0 {
                    let dir = usize::from(cents > 0.0);
                    weight[dir] += p.linear;
                    count[dir] += 1;
                }
            }
        }
        let together = (0..2).any(|i| count[i] >= 2 && weight[i] >= 0.55 * total);
        self.articulation.push(moved >= super::SUNG_FLOOR && together, f0, lead);
        self.before.swap(0, 1);
        self.before[0].clear();
        self.before[0].extend(self.peaks.iter().map(|p| p.at));
        self.prev.copy_from_slice(&self.pow[3..3 + w]);
        self.acc += moved;
        self.loud_acc += self.loud_bands.windows(2).map(|b| self.pow[3 + b[0]..3 + b[1]].iter().sum::<f32>()).fold(0.0, f32::max);
        self.n += 1;
        if self.n == CURVE_EVERY {
            self.curve.push(self.acc / CURVE_EVERY as f32);
            let power = self.loud_acc / CURVE_EVERY as f32 * self.amp_norm * self.amp_norm;
            self.loudness.push(10.0 * (power + 1e-12).log10());
            (self.acc, self.loud_acc, self.n) = (0.0, 0.0, 0);
        }
    }

    /// The fundamental (bins) of the harmonic series holding the most of this frame's lasting peaks.
    fn strongest_series(&mut self) -> Option<f32> {
        self.lasting.clear();
        let mut top = [(0.0f32, -1.0f32); CANDIDATES];
        let mut top_len = 0usize;
        for p in &self.peaks {
            if p.cents.is_none() {
                continue;
            }
            self.lasting.push((p.at, p.amp));
            if let Some(slot) = top[..top_len].iter().position(|t| t.1 < p.amp) {
                let end = top_len.min(CANDIDATES - 1);
                top.copy_within(slot..end, slot + 1);
                top[slot] = (p.at, p.amp);
                top_len = (top_len + 1).min(CANDIDATES);
            } else if top_len < CANDIDATES {
                top[top_len] = (p.at, p.amp);
                top_len += 1;
            }
        }
        if top_len == 0 {
            return None;
        }
        let (lo, hi) = self.f0_bins;
        let lasting = &self.lasting;
        let mut best: Option<(f32, f32)> = None;
        const { assert!(HARMONICS == 8) };
        let step = f32x8::from(std::array::from_fn(|h| (h + 1) as f32));
        for &(at, _) in &top[..top_len] {
            let f0 = f32x8::splat(at) / step;
            let inv_f0 = f32x8::ONE / f0;
            let mut sums = [0.0f32; HARMONICS];
            for &(pat, pamp) in lasting {
                // `f32::round`, which moves halves away from zero.
                let turns = f32x8::splat(pat) * inv_f0;
                let whole = turns.trunc();
                let r = whole + ((turns - whole).simd_ge(f32x8::HALF) & f32x8::ONE);
                let near = (f32x8::splat(pat) - r * f0).abs().simd_le(f32x8::splat(HARMONIC_BINS + HARMONIC_SHARE * pat));
                let mut fits = (near & r.simd_ge(f32x8::ONE)).to_bitmask();
                if fits == 0 {
                    continue;
                }
                let r = r.to_array();
                while fits != 0 {
                    let h = fits.trailing_zeros() as usize;
                    fits &= fits - 1;
                    sums[h] += pamp * HARMONIC_POW.get(r[h] as usize - 1).copied().unwrap_or_else(|| HARMONIC_DECAY.powf(r[h] - 1.0));
                }
            }
            for (f0, s) in f0.to_array().into_iter().zip(sums) {
                if (lo..=hi).contains(&f0) && s > best.map_or(0.0, |b| b.1) {
                    best = Some((f0, s));
                }
            }
        }
        best.map(|b| b.0)
    }

    pub(super) fn instrumental(&self) -> bool {
        self.articulation.instrumental()
    }

    /// The curve so far and the loudness at its frames, one value each per [`CURVE_EVERY`] analysis frames;
    /// the tracker starts again.
    pub fn take(&mut self) -> (Vec<f32>, Vec<f32>) {
        let out = (std::mem::take(&mut self.curve), std::mem::take(&mut self.loudness));
        self.reset();
        out
    }

    pub(super) fn reset(&mut self) {
        self.articulation = Articulation::default();
        self.prev.fill(0.0);
        self.before.iter_mut().for_each(Vec::clear);
        self.mid_pow.fill(0.0);
        self.side_pow.fill(0.0);
        self.curve.clear();
        self.loudness.clear();
        (self.acc, self.loud_acc, self.n) = (0.0, 0.0, 0);
    }
}

/// The [`LOUD_BAND_OCTAVES`] bands of a band `w` bins wide from bin `lo`: where each starts, then where the
/// last ends.
fn loud_bands(lo: usize, w: usize, bin_hz: f64) -> Vec<usize> {
    let mut edges = vec![0];
    let mut hz = LO_HZ;
    while hz < HI_HZ {
        hz *= 2f64.powf(LOUD_BAND_OCTAVES);
        let edge = ((hz / bin_hz).round() as usize).saturating_sub(lo).min(w);
        if edge > edges[edges.len() - 1] {
            edges.push(edge);
        }
    }
    let last = edges.len() - 1;
    edges[last] = w;
    edges
}

/// The share of a bin's power counted, from its time-averaged mid and side power. `(mid - side) / (mid + side)` is
/// the channels' similarity (Avendano-Jot): 1 centred, 0.8 panned 6 dB, 0 one-sided or unrelated. Below
/// [`CENTRE_FLOOR`] it counts nothing (a gate: the curve reads level movement, which turning a guitar down keeps).
#[inline]
fn centre(mid: f32, side: f32) -> f32 {
    let sum = mid + side;
    if sum <= 0.0 {
        return 0.0;
    }
    let w = ((mid - side) / sum - CENTRE_FLOOR) / (1.0 - CENTRE_FLOOR);
    w.max(0.0) * w.max(0.0)
}

/// A song's vocal activity, one byte per frame; frame `k` is at `t0 + k / fps` seconds.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct VocalCurve {
    pub fps: f32,
    pub t0: f32,
    /// How far the voice moved.
    pub level: Vec<u8>,
    /// The voice band's loudness at the same frames, [`LOUD_STEPS_PER_DB`] a dB.
    pub loudness: Vec<u8>,
}

impl VocalCurve {
    /// From the raw curve and loudness (dBFS) of an analysis at `fps` frames a second, frame 0 at `t0`.
    pub fn from_raw(raw: &[f32], loudness: &[f32], fps: f64, t0: f64) -> Self {
        let e = CURVE_EVERY as f64;
        VocalCurve {
            fps: (fps / e) as f32,
            t0: (t0 + (e - 1.0) / 2.0 / fps) as f32,
            level: raw.iter().map(|m| ((1.0 + m.max(0.0)).ln() * LEVEL_SCALE).round().clamp(0.0, 255.0) as u8).collect(),
            loudness: loudness.iter().map(|db| ((db + LOUD_FLOOR_DB) * LOUD_STEPS_PER_DB).round().clamp(0.0, 255.0) as u8).collect(),
        }
    }

    /// Seconds covered.
    pub fn seconds(&self) -> f64 {
        if self.fps > 0.0 {
            self.level.len() as f64 / self.fps as f64
        } else {
            0.0
        }
    }

    /// Stored form: [`CURVE_VERSION`], fps and t0 (f32 LE), the levels, the loudness.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER + self.level.len());
        out.push(CURVE_VERSION);
        out.extend_from_slice(&self.fps.to_le_bytes());
        out.extend_from_slice(&self.t0.to_le_bytes());
        out.extend_from_slice(&self.level);
        out.extend_from_slice(&self.loudness);
        out
    }

    /// None for another version or a malformed blob.
    pub fn decode(b: &[u8]) -> Option<Self> {
        let (fps, t0) = Self::header(b)?;
        let (level, loudness) = b[HEADER..].split_at((b.len() - HEADER) / 2);
        Some(VocalCurve { fps, t0, level: level.to_vec(), loudness: loudness.to_vec() })
    }

    /// Whether [`VocalCurve::decode`] reads `b`, without copying it.
    pub fn reads(b: &[u8]) -> bool {
        Self::header(b).is_some()
    }

    /// The frame rate and start of a curve this version reads.
    fn header(b: &[u8]) -> Option<(f32, f32)> {
        if b.len() < HEADER || b[0] != CURVE_VERSION || !(b.len() - HEADER).is_multiple_of(2) {
            return None;
        }
        let fps = f32::from_le_bytes(b[1..5].try_into().ok()?);
        let t0 = f32::from_le_bytes(b[5..9].try_into().ok()?);
        (fps.is_finite() && fps > 0.0 && t0.is_finite()).then_some((fps, t0))
    }
}

#[cfg(test)]
mod tests {
    use super::super::analysis::Analyzer;
    use super::super::eval::{corpus_all, Song, Style, FULL, SUNG};
    use super::*;

    #[test]
    fn peak_search_advances_without_losing_the_lower_neighbor() {
        let mut peaks: &[f32] = &[2.0, 3.5, 6.0];
        for (at, expected) in [(0.0, None), (1.5, Some(-0.5)), (2.75, Some(0.75)), (3.0, Some(-0.5)),
                               (3.75, Some(0.25)), (4.75, None), (5.0, Some(-1.0)), (7.5, None)] {
            assert_eq!(nearest(&mut peaks, at, 1.0), expected);
        }
        assert!(nearest(&mut &[][..], 1.0, 2.0).is_none());
    }

    fn curve_of(song: &Song) -> (VocalCurve, super::super::eval::Truth, f64) {
        let (x, truth) = song.render();
        let mut a = Analyzer::new(song.rate, 0);
        a.feed(&x);
        let secs = x.len() as f64 / song.rate as f64;
        (a.take_features().voice_curve(), truth, secs)
    }

    fn auc(pos: &[f32], neg: &[f32]) -> f64 {
        let mut all: Vec<(f32, bool)> = pos.iter().map(|v| (*v, true)).chain(neg.iter().map(|v| (*v, false))).collect();
        all.sort_by(|a, b| a.0.total_cmp(&b.0));
        let rank_sum: f64 = all.iter().enumerate().filter(|(_, (_, p))| *p).map(|(r, _)| (r + 1) as f64).sum();
        let (np, nn) = (pos.len() as f64, neg.len() as f64);
        (rank_sum - np * (np + 1.0) / 2.0) / (np * nn)
    }

    /// AUC of sung against unsung frames of a corpus song.
    fn separation(song: &Song) -> f64 {
        let (c, truth, _) = curve_of(song);
        separation_of(&c, &|t| (t >= truth.music.0 + 1.0 && t <= truth.music.1 - 1.0).then(|| truth.sung_at(t)))
    }

    #[test]
    fn vibrato_and_note_changes_need_evidence_of_a_sung_line() {
        let instrumental = |glide: bool, side: f32| {
            let mut line = Articulation::default();
            for frame in 0..10 * Articulation::PHRASE {
                // A tone alternating between two notes, either jumping
                // straight to the next one or slurring across the interval.
                let t = frame % 64;
                let pitch = if glide { 10.0 + (t.min(8) as f32 / 8.0) } else { 11.0 };
                let lead = Lead { series: 100.0, peaks: 100.0, upper: 30.0, side, ..Lead::default() };
                line.push(t < 12, Some(if t < 32 { pitch } else { 10.0 }), lead);
            }
            line.instrumental()
        };
        assert!(instrumental(false, 0.0));
        assert!(instrumental(true, 20.0));
        assert!(!instrumental(true, 0.0));
    }

    #[test]
    fn a_sung_phrase_stands_out_over_scattered_bass_harmonics() {
        // The same number of bright bends, either in one phrase or
        // spread across the solo. Each block has eight moving frames.
        let solo = |grouped: bool| {
            let mut lead = Articulation::default();
            for frame in 0..(8 * Articulation::PHRASE) {
                let bright = if grouped { frame < Articulation::PHRASE } else { frame % 8 == 0 };
                let upper = if bright { 30.0 } else { 0.0 };
                lead.push(frame % 16 < 8, Some(8.0), Lead { series: 100.0, peaks: 100.0, upper, ..Lead::default() });
            }
            lead.instrumental()
        };
        assert!(solo(false));
        assert!(!solo(true));
    }

    #[test]
    fn curve_rises_where_voice_sings() {
        let song = Song { sections: vec![(4, FULL), (8, SUNG), (4, FULL), (8, SUNG)], ..Song::new("sung", Style::Backbeat, 110.0, 2, false) };
        let (c, truth, _) = curve_of(&song);
        let sung = |t: f64| (t >= truth.music.0 + 1.0 && t <= truth.music.1 - 1.0).then(|| truth.sung_at(t));
        let a = separation_of(&c, &sung);
        assert!(a > 0.95, "sung told from unsung frames with an AUC of {a:.3}");
        let loud = VocalCurve { level: c.loudness.clone(), ..c };
        let a = separation_of(&loud, &sung);
        assert!(a > 0.9, "by its loudness, with an AUC of {a:.3}");
    }

    #[test]
    fn curve_is_small_and_round_trips() {
        let song = Song { sections: vec![(24, SUNG)], ..Song::new("sung", Style::House, 120.0, 2, false) };
        let (c, _, secs) = curve_of(&song);
        let per_min = c.encode().len() as f64 / secs * 60.0;
        assert!((2000.0..2200.0).contains(&per_min), "{per_min} bytes a minute");
        assert_eq!(c.loudness.len(), c.level.len());
        assert!((c.fps - 17.2).abs() < 0.1, "{}", c.fps);
        assert_eq!(VocalCurve::decode(&c.encode()), Some(c.clone()));
        assert_eq!(VocalCurve::decode(&[2, 0, 0]), None);
        let mut other = c.encode();
        other[0] = CURVE_VERSION + 1;
        assert_eq!(VocalCurve::decode(&other), None, "another version is measured again");
    }

    /// A dry voice at `rate` Hz: syllables of 180-350 ms on a minor scale from G3, gliding between notes, with
    /// vibrato and two formants; `next(t)` is when singing resumes at or after `t` (`t` while it sings).
    fn voice(secs: f64, rate: f64, next: &dyn Fn(f64) -> f64, rnd: &mut dyn FnMut() -> f64) -> Vec<f64> {
        use std::f64::consts::TAU;
        let len = (secs * rate) as usize;
        let scale = [0.0, 2.0, 3.0, 5.0, 7.0, 8.0, 10.0, 12.0];
        let (mut t, mut f_was, mut phase) = (0.0, 220.0, 0f64);
        let mut dry = vec![0f64; len];
        while t < secs {
            if next(t) > t {
                t = next(t);
                continue;
            }
            let dur = 0.18 + 0.17 * rnd();
            let f = 196.0 * 2f64.powf(scale[(rnd() * 8.0) as usize] / 12.0);
            let (f1, f2) = ([500.0, 700.0, 350.0, 400.0][(rnd() * 4.0) as usize], [1000.0, 1200.0, 2200.0, 1800.0][(rnd() * 4.0) as usize]);
            let (a, n) = ((t * rate) as usize, (dur * rate) as usize);
            for i in 0..n.min(len.saturating_sub(a)) {
                let tau = i as f64 / rate;
                let glide = f_was + (f - f_was) * (tau / 0.04).min(1.0);
                let fv = glide * 2f64.powf(0.25 / 12.0 * (TAU * 5.5 * tau).sin() * ((tau - 0.1) / 0.1).clamp(0.0, 1.0));
                phase = (phase + fv / rate).fract();
                let mut v = 0.0;
                for h in 1..=14 {
                    let hf = fv * h as f64;
                    let formant = (-((hf - f1) / 200.0).powi(2)).exp() + 0.6 * (-((hf - f2) / 300.0).powi(2)).exp() + 0.1;
                    v += formant / h as f64 * (TAU * phase * h as f64).sin();
                }
                let env = (tau / 0.015).min(1.0) * ((dur - tau) / 0.03).min(1.0);
                dry[a + i] = 0.22 * v * env;
            }
            f_was = f;
            t += dur + 0.04;
        }
        dry
    }

    /// A stereo metal band at 44.1 kHz: two distorted, bending takes of a riff hard left and right, drums and a
    /// voice in a room in the middle every other four seconds. Returns the samples and whether the voice sings at
    /// a time (None near a change).
    fn metal_band(secs: f64) -> (Vec<f32>, impl Fn(f64) -> Option<bool>) {
        use std::f64::consts::TAU;
        let rate = 44_100.0;
        let len = (secs * rate) as usize;
        let (mut l, mut r) = (vec![0f64; len], vec![0f64; len]);
        let mut rng = crate::automix::eval::Rng(0x2545_f491_4f6c_dd1d);
        let mut rnd = move || rng.unit();
        let semis = |f: f64, s: f64| f * 2f64.powf(s / 12.0);
        // Eighths at 150 BPM, E2 power chords, every other note bent up, the last quarter held with vibrato.
        let eighth = 0.2;
        let riff = [0.0, 0.0, 3.0, 0.0, 5.0, 3.0, 7.0];
        // Each take's notes land up to 8 ms and 5 cents apart from the other's.
        let hash = |k: u64| {
            let mut z = k.wrapping_add(0x9e37_79b9_7f4a_7c15);
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
        };
        for (take, (out, late, cents)) in [(&mut l, 0.0, 0.0), (&mut r, 0.012, 7.0)].into_iter().enumerate() {
            let mut phase = [0f64; 3];
            for (i, o) in out.iter_mut().enumerate() {
                let note_at = (i as f64 / rate / eighth) as u64 * 2 + take as u64;
                let t = i as f64 / rate - late - 0.008 * hash(note_at);
                let cents = cents + 10.0 * hash(note_at + 1_000_000) - 5.0;
                if t < 0.0 {
                    continue;
                }
                let bar_t = t % (8.0 * eighth);
                let step = ((bar_t / eighth) as usize).min(7);
                let (note, since) = if step < 6 { (riff[step], bar_t - step as f64 * eighth) } else { (riff[6], bar_t - 6.0 * eighth) };
                let bend = if step % 2 == 1 && step < 6 { -(1.0 - since / 0.08).max(0.0) } else { 0.0 };
                let vib = if step >= 6 { 0.4 * (TAU * 6.0 * since + take as f64).sin() * (since / 0.1).min(1.0) } else { 0.0 };
                let root = semis(82.41, note + bend + vib + cents / 100.0);
                let mut v = 0.0;
                for (h, ratio) in [1.0, 1.5, 2.0].iter().enumerate() {
                    phase[h] = (phase[h] + root * ratio / rate).fract();
                    v += 2.0 * phase[h] - 1.0;
                }
                let pick = (since / 0.005).min(1.0) * (0.75 + 0.25 * (-since / 0.3).exp());
                *o += 0.3 * (3.0 * v * pick).tanh();
            }
        }
        // Kick on every beat, snare on two and four.
        for beat in 0..(secs / 0.4) as usize {
            let at = (beat as f64 * 0.4 * rate) as usize;
            for i in 0..(0.3 * rate) as usize {
                let tau = i as f64 / rate;
                let kick = (TAU * (50.0 * tau + 100.0 * 0.03 * (1.0 - (-tau / 0.03).exp()))).sin() * (-tau / 0.12).exp() * 0.5;
                let snare = if beat % 2 == 1 { (rnd() * 2.0 - 1.0) * (-tau / 0.08).exp() * 0.35 } else { 0.0 };
                if at + i < len {
                    l[at + i] += kick + snare;
                    r[at + i] += kick + snare;
                }
            }
        }
        // Syllables every other four seconds.
        let sings = |t: f64| (t / 4.0) as usize % 2 == 1;
        let dry = voice(secs, rate, &|t| if sings(t) { t } else { (t / 4.0).floor() * 4.0 + 4.0 }, &mut rnd);
        // A room: a dozen echoes 15-150 ms late, different per channel, 6 dB under the voice.
        let wet = 0.5;
        for out in [&mut l, &mut r] {
            let taps: Vec<(usize, f64)> = (0..12).map(|_| { let d = 0.015 + 0.135 * rnd(); ((d * rate) as usize, (-d / 0.08).exp() * if rnd() < 0.5 { -1.0 } else { 1.0 }) }).collect();
            let norm = wet / taps.iter().map(|t| t.1 * t.1).sum::<f64>().sqrt();
            for i in 0..len {
                let mut v = dry[i];
                for &(d, g) in &taps {
                    if i >= d {
                        v += norm * g * dry[i - d];
                    }
                }
                out[i] += v;
            }
        }
        let x = l.iter().zip(&r).flat_map(|(a, b)| [*a as f32 * 0.5, *b as f32 * 0.5]).collect();
        let truth = move |t: f64| {
            let edge = (t - (t / 4.0).round() * 4.0).abs() < 0.5;
            (!edge && t > 4.0).then(|| sings(t))
        };
        (x, truth)
    }

    /// AUC of sung against unsung frames, the curve smoothed over half a second as the sync check reads it.
    fn separation_of(c: &VocalCurve, truth: &dyn Fn(f64) -> Option<bool>) -> f64 {
        let r = (0.25 * c.fps) as usize;
        let (mut pos, mut neg) = (Vec::new(), Vec::new());
        for k in 0..c.level.len() {
            let t = c.t0 as f64 + k as f64 / c.fps as f64;
            let (a, b) = (k.saturating_sub(r), (k + r + 1).min(c.level.len()));
            let v = c.level[a..b].iter().map(|v| *v as f32).sum::<f32>() / (b - a) as f32;
            match truth(t) {
                Some(true) => pos.push(v),
                Some(false) => neg.push(v),
                None => {}
            }
        }
        auc(&pos, &neg)
    }

    #[test]
    fn stereo_middle() {
        // Distorted guitars read as voice in the downmix; panned, they drop out of the middle.
        let (x, truth) = metal_band(40.0);
        let mid: Vec<f32> = x.as_chunks::<2>().0.iter().map(|p| (p[0] + p[1]) * 0.5).collect();
        let mut a = Analyzer::new(44_100, 40_000);
        a.feed(&mid);
        let mono = separation_of(&a.take_features().voice_curve(), &truth);
        a.feed_interleaved(&x, 2, |v| v);
        let stereo = separation_of(&a.take_features().voice_curve(), &truth);
        println!("sung told from unsung: downmix AUC {mono:.3}, the middle {stereo:.3}");
        assert!(mono < 0.7, "the downmix already told them apart ({mono:.3}): the band is no test");
        assert!(stereo > 0.9 && stereo - mono > 0.25, "downmix {mono:.3}, middle {stereo:.3}");

        // Identical channels measure exactly as mono; real stereo changes only the vocal curve.
        let song = Song { sections: vec![(4, FULL), (8, SUNG), (4, FULL)], ..Song::new("sung", Style::Backbeat, 110.0, 2, false) };
        let (x, _) = song.render();
        let mut a = Analyzer::new(song.rate, 0);
        a.feed(&x);
        let mono = a.take_features();
        let twice: Vec<f32> = x.iter().flat_map(|v| [*v, *v]).collect();
        a.feed_interleaved(&twice, 2, |v| v);
        let same = a.take_features();
        assert_eq!((&same.voice, &same.voice_loudness), (&mono.voice, &mono.voice_loudness));
        assert_eq!((&same.onset, &same.power, &same.vocal, &same.chroma, &same.blocks_k), (&mono.onset, &mono.power, &mono.vocal, &mono.chroma, &mono.blocks_k));
        a.feed_interleaved(&x, 1, |v| v);
        let one = a.take_features();
        assert_eq!((one.voice, one.voice_loudness), (mono.voice.clone(), mono.voice_loudness.clone()), "one channel");

        // The same mid with a side: right 6 dB down, left made up.
        let panned: Vec<f32> = x.iter().flat_map(|v| [*v * 4.0 / 3.0, *v * 2.0 / 3.0]).collect();
        a.feed_interleaved(&panned, 2, |v| v);
        let st = a.take_features();
        let close = |p: &[f32], q: &[f32]| p.len() == q.len() && p.iter().zip(q).all(|(p, q)| (p - q).abs() <= 1e-4 * (1.0 + p.abs().max(q.abs())));
        assert!(close(&st.onset, &mono.onset) && close(&st.power, &mono.power) && close(&st.vocal, &mono.vocal) && close(&st.low_onset, &mono.low_onset));
        assert!(close(&st.blocks_k, &mono.blocks_k), "loudness is measured on the same downmix");
        let (fa, fb) = (super::super::finish("a", &mono).track, super::super::finish("a", &st).track);
        assert!((fa.bpm - fb.bpm).abs() < 1e-6 && (fa.beat_offset_ms - fb.beat_offset_ms).abs() < 1e-3, "{fa:?} {fb:?}");
        assert_eq!((fa.key, fa.intro_end_ms, fa.outro_start_ms, fa.drop_ms), (fb.key, fb.intro_end_ms, fb.outro_start_ms, fb.drop_ms));
        assert_ne!(st.voice, mono.voice, "a sound 6 dB to one side counts less");
    }

    /// A noise that swells into every line (a reversed cymbal, a riser), as on Radiohead's Climbing Up the
    /// Walls: rising for 1.2 s before the voice comes in, dying away under it. The curve must rise with the
    /// voice, not with the swell.
    #[test]
    fn a_swell_is_not_a_voice() {
        let (rate, secs, every) = (44_100.0, 48.0, 6.0);
        let starts: Vec<f64> = (1..7).map(|k| k as f64 * every).collect();
        let line = |t: f64| starts.iter().copied().find(|s| t < s + 3.5).unwrap_or(f64::INFINITY);
        let mut rng = crate::automix::eval::Rng(0x9e37_79b9_7f4a_7c15);
        let mut x = voice(secs, rate, &|t| line(t).max(t), &mut || rng.unit());
        for &s in &starts {
            let from = ((s - 1.2) * rate) as usize;
            for (i, v) in x[from..((s + 1.0) * rate) as usize].iter_mut().enumerate() {
                let t = (from + i) as f64 / rate - s;
                let env = if t < 0.0 { (1.0 + t / 1.2).powi(2) } else { 1.0 - t };
                *v += 0.25 * env * rng.signed();
            }
        }
        let x: Vec<f32> = x.iter().map(|v| *v as f32).collect();
        let mut a = Analyzer::new(rate as u32, 0);
        a.feed(&x);
        let c = a.take_features().voice_curve();
        let mean = |from: f64, to: f64| {
            let k = |t: f64| (((t - c.t0 as f64) * c.fps as f64).max(0.0) as usize).min(c.level.len());
            let v = &c.level[k(from)..k(to)];
            v.iter().map(|v| *v as f64).sum::<f64>() / v.len() as f64
        };
        let at = |from: f64, to: f64| starts.iter().map(|s| mean(s + from, s + to)).sum::<f64>() / starts.len() as f64;
        let (quiet, swell, sung) = (at(-2.0, -1.4), at(-0.8, -0.1), at(0.3, 3.2));
        assert!(sung > quiet, "voice {sung:.1} must stand out above quiet {quiet:.1}");
        let share = (swell - quiet) / (sung - quiet);
        println!("quiet {quiet:.1}, swell {swell:.1}, sung {sung:.1}: the swell reads as {share:.2} of the voice");
        assert!(share < 0.5, "the swell reads as {share:.2} of the voice");
    }

    /// The curve tells sung from unsung over every corpus song with a voice (real songs tuned it: nori-lyrics'
    /// `real_songs_are_moved_only_when_right`).
    #[test]
    fn vocal_curve_separates_voices() {
        let songs: Vec<Song> = corpus_all().into_iter().filter(|s| s.sections.iter().any(|x| x.1.voice)).collect();
        let got: Vec<f64> = std::thread::scope(|sc| songs.iter().map(|s| sc.spawn(move || separation(s))).collect::<Vec<_>>().into_iter().map(|h| h.join().unwrap()).collect());
        let mean = got.iter().sum::<f64>() / got.len() as f64;
        assert!(mean >= 0.95 && got.iter().all(|&a| a >= 0.85), "AUC {got:?}");
    }
}
