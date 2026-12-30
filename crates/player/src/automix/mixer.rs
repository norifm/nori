//! The transition mixer: the outgoing track's tail and the incoming track's start (already time-stretched) in,
//! one stream out, mixed as a `TransitionPlan` says: gain curves and loudness trim, bass swap with cascaded
//! low shelves, a three-band equalizer and low- and high-pass sweeps on either deck, a mid dip, vocal
//! duck on the incoming deck, a noise sweep, and post-fader echo and reverb.
//!
//! The mixer passes through samples past the overlap. The engine takes
//! the remaining gain and room decay onto the solo deck. [`Mixer::prepare`]
//! sizes the buffers so mixing allocates nothing.

use super::drums::DrumHold;
use super::plan::{SECOND_VOICE_DB, VOCAL_DUCK_HZ, VOCAL_RELEASE_MS};
use crate::pcm::{Encoding, Format};
use crate::stage::CEILING_KNEE;
use crate::types::{BandMove, DeckEq, FadeCurve, Opening, Part, TransitionPlan, VocalDuck, Window, BRAKE_POWER, EQ_HIGH_HZ, EQ_LOW_HZ};
use std::f64::consts::PI;

pub(super) const MAX_CHANNELS: usize = 8;
/// The loudness trim lets go no faster than this, ms per dB (0.67 dB per 100 ms).
pub(crate) const TRIM_GLIDE_MS_PER_DB: f64 = 150.0;
/// Frames between sweep coefficient updates.
const SWEEP_STEP: u64 = 16;
/// A sweep's filter is faded in over this long so switching it on over a playing deck does not click, and out as long once
/// it ends open or its incoming deck's mix ends.
const SWEEP_ENTRY_MS: f64 = 50.0;
/// A sweep ending at or past these is open: its filter is switched off after it.
const OPEN_LOW_PASS_HZ: f64 = 18_000.0;
const OPEN_HIGH_PASS_HZ: f64 = 25.0;
/// Q of the band-pass the vocal duck and the mid dip subtract: 3 dB down at about 300 Hz and 3.3 kHz around 1 kHz.
const VOX_Q: f64 = 0.35;
/// The incoming song crosses from its drums held to itself over this long, done where they come in.
const DRUMS_IN_MS: f64 = 30.0;
/// Frames of the held song made at a time.
const HELD_RUN: usize = 64;
/// An echo's or reverb's send window opens and closes over this long, so the repeats do not click.
const SEND_RAMP_MS: f64 = 10.0;
/// Freeverb's comb and all-pass lengths at 44.1 kHz, scaled to the rate, with two shorter all-passes for a denser onset.
const COMB_FRAMES: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALLPASS_FRAMES: [usize; 6] = [556, 441, 341, 225, 179, 131];
const ALLPASS_GAIN: f64 = 0.7;
/// Each comb's delay swings this far either way, at its own slow rate, so its resonances wander and the tail does not
/// ring with fixed pitches.
const COMB_SWING_MS: f64 = 0.3;
const COMB_SWING_HZ: [f64; 8] = [0.21, 0.27, 0.33, 0.37, 0.43, 0.47, 0.53, 0.59];
/// Frames between comb delay updates; the delays glide between them.
const COMB_SWING_STEP: usize = 32;
/// The highs fall 60 dB in this share of the decay time (each comb's damping set by Jot's method).
const HIGHS_HZ: f64 = 8000.0;
const HIGHS_DECAY_SHARE: f64 = 0.36;

/// The planned handoff or, without level measurements, the first point
/// where the incoming fader is at least as high as the outgoing one.
pub fn crossover_ms(p: &TransitionPlan) -> i64 {
    if let Some(at) = p.takeover_ms.filter(|at| (p.in_heard_ms()..=p.duration_ms).contains(at)) {
        return at;
    }
    let gains = deck_gains(p);
    for ms in (0..p.duration_ms).step_by(10) {
        let (out, inc) = gains(ms as f64);
        if inc >= out {
            return ms;
        }
    }
    p.duration_ms.max(0)
}

/// Faders and loudness glide before filters and shared headroom.
pub fn deck_gains(p: &TransitionPlan) -> impl Fn(f64) -> (f64, f64) + '_ {
    fader_gains(p, p.out_gain_db, p.in_gain_db)
}

/// Planned bass ownership before the mixer's sample-dependent phase correction.
/// As in the renderer, an inaudible deck cannot take the other one's lows.
pub fn deck_bass(p: &TransitionPlan) -> impl Fn(f64) -> Option<(f64, f64)> + '_ {
    let out = outgoing_fader(p);
    let (from, to) = span_ms(p.in_fade_start_ms, p.in_fade_end_ms, p.duration_ms as f64);
    move |t| {
        let s = p.bass_swap?;
        let progress = if t <= from { 0. } else if t >= to { 1. } else { (t - from) / (to - from) };
        let inc = opening(p.fade_curve, progress, p.opening);
        let x = ((t - s.at_ms as f64) / s.len_ms.max(1) as f64).clamp(0., 1.);
        Some(bass_shares(out(t), inc, raised_cos(x)))
    }
}

/// Pass zero trims when comparing bar levels already relative to each recording.
pub(super) fn fader_gains(p: &TransitionPlan, out_gain_db: f32, in_gain_db: f32) -> impl Fn(f64) -> (f64, f64) + '_ {
    let len = p.duration_ms.max(0) as f64;
    let out = outgoing_fader(p);
    let in_fade = span_ms(p.in_fade_start_ms, p.in_fade_end_ms, len);
    let out_gain = db_to_gain((out_gain_db as f64).clamp(-24.0, 12.0));
    let ride = fader_ride(p);
    let solo = p.roll.filter(|r| r.solo_finish).and_then(|_| Chop::new(p, |ms| ms as u64));
    let glide = trim_span(p);
    let gap = trim(glide.1 - glide.0, in_gain_db as f64);
    let progress = |(start, end): (f64, f64), t: f64| if t <= start { 0.0 } else if t >= end { 1.0 } else { (t - start) / (end - start) };
    move |t| {
        let base = trims(gap, progress(glide, t));
        let (trim_out, trim_in) = ride.map_or(base, |r| r.trims(base, |span| progress(span, t)));
        let g_out = out(t) * out_gain * db_to_gain(trim_out);
        let inc = opening(p.fade_curve, progress(in_fade, t), p.opening);
        let g_in = incoming(p.opening, t, in_fade.0, inc, trim_in);
        (g_out, g_in * solo.map_or(1.0, |r| r.incoming_gain(t, 1_000.0)))
    }
}

/// Outgoing envelope before gain trims, including the quieter tail.
pub(super) fn outgoing_fader(p: &TransitionPlan) -> impl Fn(f64) -> f64 + '_ {
    let len = p.duration_ms.max(0) as f64;
    let out_fade = span_ms(p.out_fade_start_ms, p.out_fade_end_ms, len);
    let tail = p.out_tail.map(|t| (db_to_gain(t.db as f64), (out_fade.1, (t.end_ms as f64).min(len)))).filter(|(_, s)| s.0 < s.1);
    move |t| {
        let progress = |(start, end): (f64, f64)| if t <= start { 0.0 } else if t >= end { 1.0 } else { (t - start) / (end - start) };
        out_level(p.fade_curve, progress(out_fade), tail.map(|(floor, s)| (floor, progress(s))))
    }
}

/// A fade window in ms clipped to `len`; the whole transition when it is not a window.
fn span_ms(a: i64, b: i64, len: f64) -> (f64, f64) {
    if a < 0 || b < a { (0.0, len) } else { window_ms(a, b, len) }
}

/// A window in ms clipped to the transition's `len`: one that starts before it starts at its first frame.
fn window_ms(a: i64, b: i64, len: f64) -> (f64, f64) {
    ((a.max(0) as f64).min(len), (b.max(0) as f64).min(len))
}

#[derive(Clone, Copy)]
struct Ride<S> {
    window: S,
    approach: Option<S>,
    db: f64,
    outgoing: bool,
}

impl<S: Copy> Ride<S> {
    fn trims(self, (out, inc): (f64, f64), progress: impl Fn(S) -> f64) -> (f64, f64) {
        let t = progress(self.window);
        if self.outgoing {
            (out + self.db * t, inc)
        } else {
            (out, inc + self.db * (self.approach.map_or(1.0, progress) - t))
        }
    }
}

/// Maximum time for the incoming trim to reach unity after the overlap.
pub(super) const SOLO_RELEASE_MS: i64 = 2800;

/// The most the incoming song is turned up, dB, and how long after the overlap it may take to let that go: slowly enough
/// that nobody hears a fader move.
pub(super) const RIDE_MOST_DB: f32 = 8.0;
pub(super) const LIFT_RELEASE_MS: i64 = 20_000;

/// Only the gain continues. The next song can change sample rate at
/// the boundary, so keep the slope in dB per second, not per frame.
struct FaderRelease {
    db: f64,
    db_per_second: f64,
    start_db: f64,
}

impl FaderRelease {
    // Start at the mixer's knee even for a fractional dB. Let it
    // rise to full scale as the last dB releases.
    fn knee(&self) -> f64 {
        let remaining = (self.db / self.start_db.min(1.0)).min(1.0);
        1.0 - (1.0 - f64::from(CEILING_KNEE)) * remaining
    }

    /// Apply once when queuing a chunk, before any partial writes.
    /// Returns true while there is still gain to release.
    pub(crate) fn apply(&mut self, data: &mut [u8], format: Format) -> bool {
        let step = self.db_per_second / f64::from(format.rate);
        let mut gain = db_to_gain(self.db);
        let ratio = db_to_gain(step);
        let lifted = step < 0.0;
        for frame in data.chunks_exact_mut(format.frame_bytes()) {
            if lifted && format.encoding == Encoding::Pcm16 {
                let knee = self.knee();
                for sample in frame.as_chunks_mut::<2>().0 {
                    let dry = i16::from_le_bytes(*sample).to_f64();
                    let peak = limit_at(dry * gain, i16::FULL, 1.0 / i16::FULL, knee);
                    *sample = i16::from_f64(peak).to_le_bytes();
                }
            } else {
                crate::pcm::scale(frame, format.encoding, gain as f32);
            }
            self.db += step;
            if (self.db <= 0.0) == lifted {
                return false;
            }
            gain *= ratio;
        }
        true
    }
}

/// Maximum time to let a reflection decay over a short rest. The
/// room belongs to the mixer and is reused until the next blend.
pub(super) const ROOM_TAIL_MS: i64 = 2400;
/// Decay for a sustained break on both decks.
pub(super) const LONG_BREAK_DECAY_S: f32 = 16.0;

pub(crate) struct MixRelease {
    gain: Option<FaderRelease>,
    room_format: Option<Format>,
}

impl MixRelease {
    /// Room reflections already include ReplayGain. A lift on 16-bit
    /// samples needs the headroom from that gain before it can scale up.
    pub(crate) fn needs_song_gain(&self, format: Format) -> bool {
        self.ringing() || format.encoding == Encoding::Pcm16 && self.gain.as_ref().is_some_and(|g| g.db > 0.0)
    }

    pub(crate) fn ringing(&self) -> bool {
        self.room_format.is_some()
    }

    pub(crate) fn apply(&mut self, data: &mut [u8], format: Format, mixer: Option<&mut Mixer>) -> bool {
        // A boosted PCM16 deck needs the headroom of the sum. A
        // reflection of opposite polarity can bring it below the knee.
        let combined = format.encoding == Encoding::Pcm16 && self.room_format == Some(format)
            && mixer.is_some() && self.gain.as_ref().is_some_and(|g| g.db > 0.0);
        if !combined && self.gain.as_mut().is_some_and(|g| !g.apply(data, format)) {
            self.gain = None;
        }
        // The delay lines depend on sample rate and channel layout.
        // Their amplitudes are in the original sample format's units.
        if self.room_format != Some(format) || !mixer.is_some_and(|m| {
            let start = m.pos;
            let ringing = m.ring_out(data, format, if combined { self.gain.as_mut() } else { None });
            if combined {
                let rest = &mut data[(m.pos - start) as usize * format.frame_bytes()..];
                if self.gain.as_mut().is_some_and(|g| g.db <= 0.0 || !g.apply(rest, format)) {
                    self.gain = None;
                }
            }
            ringing
        }) {
            self.room_format = None;
        }
        self.ringing() || self.gain.is_some()
    }
}

/// Validate in milliseconds so the planner and the live mixer agree
/// even after a late start squeezes the plan.
fn fader_ride(p: &TransitionPlan) -> Option<Ride<(f64, f64)>> {
    let g = p.fader_ride?;
    let len = p.duration_ms.max(0);
    // A lift is there from the incoming song's first note and is only let go.
    let lifts = !g.outgoing && g.approach.is_none() && g.db > 0.0 && g.db <= RIDE_MOST_DB;
    // Only the release of a late incoming cut or of a lift can continue on the
    // solo deck. Its attack must be complete before the handoff.
    let mut limit = len;
    if !g.outgoing && g.window.start_ms <= len && g.window.end_ms <= len.saturating_add(if lifts { LIFT_RELEASE_MS } else { SOLO_RELEASE_MS }) {
        limit = limit.max(g.window.end_ms);
    }
    let window = window_ms(g.window.start_ms, g.window.end_ms, limit as f64);
    if window.1 <= window.0 || !(lifts || (-16.0..0.0).contains(&g.db)) {
        return None;
    }
    let approach = if let Some(w) = g.approach {
        let span = window_ms(w.start_ms, w.end_ms, window.0);
        if span.1 <= span.0 || g.outgoing {
            return None;
        }
        Some(span)
    } else {
        None
    };
    Some(Ride { window, approach, db: g.db as f64, outgoing: g.outgoing })
}

/// Where the loudness match glides, ms: from where the incoming song is first heard to the transition's end. Before
/// it the outgoing song plays alone, at its own level.
fn trim_span(p: &TransitionPlan) -> (f64, f64) {
    (p.in_heard_ms() as f64, p.duration_ms.max(0) as f64)
}

/// The loudness gap a glide of `len_ms` ([`trim_span`]) can carry, dB: the incoming song starts turned by it to the
/// outgoing one's level, and the two meet as the level glides to the incoming song's own, no faster than
/// [`TRIM_GLIDE_MS_PER_DB`]. At the transition's end the incoming song is at its own level.
fn trim(len_ms: f64, db: f64) -> f64 {
    let most = len_ms.max(0.0) / TRIM_GLIDE_MS_PER_DB;
    db.clamp(-12.0, 12.0).clamp(-most, most)
}

/// The outgoing and incoming songs' turns, dB, `progress` (0..1) through a transition carrying `gap` dB.
fn trims(gap: f64, progress: f64) -> (f64, f64) {
    (-gap * progress, gap * (1.0 - progress))
}

pub(super) fn db_to_gain(db: f64) -> f64 {
    if db == 0.0 {
        return 1.0;
    }
    10f64.powf(db / 20.0)
}

fn ramp_db(opening: Option<Opening>) -> Option<f32> {
    match opening {
        Some(Opening::Ramp { from_db }) if (-40.0..0.0).contains(&from_db) => Some(from_db),
        _ => None,
    }
}

/// A linear-in-dB fade needs a short attack to start from silence.
/// The outgoing curve, filter clocks and bass swap are independent.
#[inline]
fn opening(curve: FadeCurve, x: f64, start: Option<Opening>) -> f64 {
    match ramp_db(start) {
        Some(db) if x < 1.0 => {
            let attack = (x * 12.0).min(1.0);
            attack * db_to_gain(db as f64 * (1.0 - x))
        }
        _ => fade(curve, x, false),
    }
}

/// A count-in must come through even under a closed fader. A longer
/// phrase still fades in with the deck. Never stack two boosts.
#[inline]
fn incoming(opening: Option<Opening>, at: f64, start: f64, fader: f64, trim_db: f64) -> f64 {
    let lift = pickup(opening, at, start);
    let trim = db_to_gain(trim_db);
    if matches!(opening, Some(Opening::Lead { .. })) {
        fader * lift.max(trim)
    } else {
        lift.max(fader * trim)
    }
}

#[inline]
fn pickup(opening: Option<Opening>, at: f64, start: f64) -> f64 {
    let (begin, end, from, to) = match opening {
        Some(Opening::Pickup { lift_db, end_ms }) if end_ms as f64 - start <= 3400.0 => {
            (start, end_ms as f64, lift_db, lift_db)
        }
        Some(Opening::Lead { window, from_db, to_db }) if window.end_ms as f64 - start <= 9000.0 => {
            ((window.start_ms as f64).max(start), window.end_ms as f64, from_db, to_db)
        }
        _ => return 0.0,
    };
    if at <= begin || at >= end || !(0.0..=20.0).contains(&from) || !(0.0..=20.0).contains(&to) {
        return 0.0;
    }
    // A deck already playing under the last word needs a slower rise.
    let attack = (at - begin) / if begin > start + 1.0 { 600.0 } else { 100.0 };
    let db = f64::from(from) + f64::from(to - from) * (at - begin) / (end - begin);
    raised_cos(attack.min(1.0).min((end - at) / 240.0)) * db_to_gain(db)
}

#[inline]
pub(super) fn fade(curve: FadeCurve, x: f64, down: bool) -> f64 {
    let x = if down { 1.0 - x } else { x };
    // Every curve starts at 0 and ends at 1 exactly.
    if x == 0.0 || x == 1.0 {
        return x;
    }
    match curve {
        FadeCurve::EqualPower => (x * PI / 2.0).sin(),
        FadeCurve::Linear => x,
        FadeCurve::SineSquared => (x * PI / 2.0).sin().powi(2),
    }
}

/// The outgoing gain `x` (0..1) through its fade, and with a tail, at `floor` and `y` through it: the fade then ends
/// at the floor, and the tail falls from it as (1 - y)², a fader drawn down at an even pace.
#[inline]
fn out_level(curve: FadeCurve, x: f64, tail: Option<(f64, f64)>) -> f64 {
    match tail {
        Some((floor, y)) if y > 0.0 => floor * (1.0 - y).powi(2),
        Some((floor, _)) => floor + (1.0 - floor) * fade(curve, x, true),
        None => fade(curve, x, true),
    }
}

/// 0 -> 1 raised cosine.
#[inline]
pub(super) fn raised_cos(x: f64) -> f64 {
    0.5 - 0.5 * (x * PI).cos()
}

/// A shelf at one frequency (RBJ, slope 1), high or low, its gain set per frame.
#[derive(Clone, Copy, Default)]
struct Shelf {
    sin: f64,
    cos: f64,
}

impl Shelf {
    fn at(rate: f64, hz: f64) -> Self {
        let (sin, cos) = (2.0 * PI * hz.clamp(10.0, rate * 0.49) / rate).sin_cos();
        Shelf { sin, cos }
    }

    /// Lows untouched, highs times `gain`; at a gain of 1 it passes its input exactly.
    fn high(&self, gain: f64) -> Coef {
        let a = gain.sqrt();
        let (c, beta) = (self.cos, 2.0 * a.sqrt() * self.sin / std::f64::consts::SQRT_2);
        let a0 = (a + 1.0) - (a - 1.0) * c + beta;
        Coef {
            b0: a * ((a + 1.0) + (a - 1.0) * c + beta) / a0,
            b1: -2.0 * a * ((a - 1.0) + (a + 1.0) * c) / a0,
            b2: a * ((a + 1.0) + (a - 1.0) * c - beta) / a0,
            a1: 2.0 * ((a - 1.0) - (a + 1.0) * c) / a0,
            a2: ((a + 1.0) - (a - 1.0) * c - beta) / a0,
        }
    }

    /// Lows times `gain`, highs untouched; at a gain of 1 it passes its input exactly.
    fn low(&self, gain: f64) -> Coef {
        let a = gain.sqrt();
        let (c, beta) = (self.cos, 2.0 * a.sqrt() * self.sin / std::f64::consts::SQRT_2);
        let a0 = (a + 1.0) + (a - 1.0) * c + beta;
        Coef {
            b0: a * ((a + 1.0) - (a - 1.0) * c + beta) / a0,
            b1: 2.0 * a * ((a - 1.0) - (a + 1.0) * c) / a0,
            b2: a * ((a + 1.0) - (a - 1.0) * c - beta) / a0,
            a1: -2.0 * ((a - 1.0) + (a + 1.0) * c) / a0,
            a2: ((a + 1.0) + (a - 1.0) * c - beta) / a0,
        }
    }
}

/// Combined attenuation of the two low shelves when the other deck owns the bass, dB.
const SWAP_KILL_DB: f64 = -48.0;
/// A deck's fader under this (-20 dB) is too quiet to take or keep all of a bass swap's lows: the other deck keeps a
/// share of them, all of them once the fader is down.
pub(super) const SWAP_HEARD: f64 = 0.1;

/// When one deck isn't audible, the other keeps the bass.
pub(super) fn bass_shares(out: f64, inc: f64, swapped: f64) -> (f64, f64) {
    let heard = |fader: f64| (fader / SWAP_HEARD).min(1.0);
    (1.0 - swapped * heard(inc), 1.0 - (1.0 - swapped) * heard(out))
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Coef {
    pub(super) b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl Coef {
    /// RBJ band-pass with 0 dB at the centre: `x - d * band_pass(x)` is a peaking cut of `1 - d` there.
    pub(super) fn band_pass(rate: f64, hz: f64, q: f64) -> Self {
        let w = 2.0 * PI * hz.clamp(10.0, rate * 0.45) / rate;
        let (s, c) = w.sin_cos();
        let alpha = s / (2.0 * q.max(0.1));
        let a0 = 1.0 + alpha;
        Coef { b0: alpha / a0, b1: 0.0, b2: -alpha / a0, a1: -2.0 * c / a0, a2: (1.0 - alpha) / a0 }
    }

    /// Butterworth RBJ low- or high-pass.
    fn pass(rate: f64, hz: f64, low: bool) -> Self {
        let w = 2.0 * PI * hz.clamp(10.0, rate * 0.49) / rate;
        let (s, c) = w.sin_cos();
        let alpha = s / std::f64::consts::SQRT_2;
        let a0 = 1.0 + alpha;
        let (b0, b1) = if low { ((1.0 - c) / 2.0, 1.0 - c) } else { ((1.0 + c) / 2.0, -(1.0 + c)) };
        Coef { b0: b0 / a0, b1: b1 / a0, b2: b0 / a0, a1: -2.0 * c / a0, a2: (1.0 - alpha) / a0 }
    }

    /// `self` moved toward `to` by `t` (0..1), coefficient by coefficient.
    #[inline]
    fn lerp(&self, to: &Coef, t: f64) -> Coef {
        let l = |a: f64, b: f64| a + (b - a) * t;
        Coef { b0: l(self.b0, to.b0), b1: l(self.b1, to.b1), b2: l(self.b2, to.b2), a1: l(self.a1, to.a1), a2: l(self.a2, to.a2) }
    }

    #[inline(always)]
    pub(super) fn run(&self, s: &mut [f64; 2], x: f64) -> f64 {
        let y = self.b0 * x + s[0];
        s[0] = self.b1 * x - self.a1 * y + s[1];
        s[1] = self.b2 * x - self.a2 * y;
        y
    }

    /// [`Coef::run`] over a stereo pair in registers (both channels independent).
    #[inline(always)]
    fn run_stereo(&self, s0: &mut [f64; 2], s1: &mut [f64; 2], x: [f64; 2]) -> [f64; 2] {
        let y0 = self.b0 * x[0] + s0[0];
        let y1 = self.b0 * x[1] + s0[1];
        s0[0] = self.b1 * x[0] - self.a1 * y0 + s1[0];
        s0[1] = self.b1 * x[1] - self.a1 * y1 + s1[1];
        s1[0] = self.b2 * x[0] - self.a2 * y0;
        s1[1] = self.b2 * x[1] - self.a2 * y1;
        [y0, y1]
    }

    /// Whether it passes its input as it is from a clean state, which it then also leaves clean.
    fn flat(&self) -> bool {
        self.b0 == 1.0 && self.b1 == self.a1 && self.b2 == self.a2
    }

    /// Two cascaded sections on channel `c`.
    #[inline]
    fn run2(&self, s: &mut [[[f64; 2]; MAX_CHANNELS]; 2], c: usize, x: f64) -> f64 {
        let y = self.run(&mut s[0][c], x);
        self.run(&mut s[1][c], y)
    }
}

/// The states of one section over a stereo pair, held in registers for a run ([`Coef::run_stereo`]).
struct Pair([f64; 2], [f64; 2]);

impl Pair {
    fn of(s: &[[f64; 2]; MAX_CHANNELS]) -> Self {
        Pair([s[0][0], s[1][0]], [s[0][1], s[1][1]])
    }

    fn keep(self, s: &mut [[f64; 2]; MAX_CHANNELS]) {
        (s[0], s[1]) = ([self.0[0], self.1[0]], [self.0[1], self.1[1]]);
    }

    #[inline(always)]
    fn run(&mut self, c: &Coef, x: [f64; 2]) -> [f64; 2] {
        c.run_stereo(&mut self.0, &mut self.1, x)
    }
}

/// Gives `take` the energy of each stereo frame of `x`, through `band` where there is one.
#[inline(always)]
fn energies(band: Option<Coef>, state: &mut [[f64; 2]; MAX_CHANNELS], x: &[[f64; 2]], mut take: impl FnMut(f64)) {
    let Some(band) = band else { return x.iter().for_each(|x| take(x[0] * x[0] + x[1] * x[1])) };
    let mut pair = Pair::of(state);
    for &x in x {
        let y = pair.run(&band, x);
        take(y[0] * y[0] + y[1] * y[1]);
    }
    pair.keep(state);
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Span {
    pub(super) start: u64,
    pub(super) end: u64,
}

impl Span {
    /// 0 before, 1 after, linear in between.
    #[inline]
    pub(super) fn progress(&self, p: u64) -> f64 {
        if p <= self.start {
            0.0
        } else if p >= self.end {
            1.0
        } else {
            (p - self.start) as f64 / (self.end - self.start) as f64
        }
    }
}

/// What each deck's own processing (its sweeps, the duck, the mid dip, the held-back highs) leaves of it: its power
/// before and after, smoothed, over the band the hold acts on. Two decks add up to more than one song only as far as
/// each is heard.
#[derive(Clone, Copy, Default)]
struct Meter {
    /// Whether anything processes the outgoing and the incoming deck. An untouched one is heard whole, unmeasured.
    decks: [bool; 2],
    /// A high-pass at the bass swap's cut, when there is one: only the highs are held then.
    band: Option<Coef>,
    /// Outgoing before and after, incoming before and after.
    state: [[[f64; 2]; MAX_CHANNELS]; 4],
    power: [f64; 4],
    /// In a long beat mix, reserve room across the gaps between hits.
    held: [f64; 4],
    release: f64,
    /// The smoothing's step per frame.
    k: f64,
}

impl Meter {
    fn new(rate: f64, cut: Option<f64>, hold: bool, decks: [bool; 2]) -> Self {
        let step = |seconds: f64| 1.0 - (-1.0 / (seconds * rate)).exp();
        Meter {
            decks,
            band: cut.map(|hz| Coef::pass(rate, hz, false)),
            k: step(METER_S),
            release: if hold { step(BALANCE_FALLS_S) } else { 0.0 },
            ..Meter::default()
        }
    }

    /// Feeds one frame of one deck, before (`at` 0 outgoing, 2 incoming) or after (1, 3) its processing, in samples
    /// `per_full` of full scale each.
    #[inline]
    fn feed(&mut self, at: usize, x: &[f64], per_full: f64) {
        // A wide stereo pad can disappear in a mono sum. Measure channel power
        // independently and apply one linked gain to preserve the stereo image.
        if !self.decks[at / 2] {
            return;
        }
        let mut energy = 0.0;
        for (&sample, state) in x.iter().zip(&mut self.state[at]) {
            let y = self.band.as_ref().map_or(sample, |c| c.run(state, sample));
            energy += y * y;
        }
        self.take(at, energy, x.len() as f64, per_full);
    }

    /// [`Meter::feed`] over a run of stereo frames.
    fn feed_run(&mut self, at: usize, x: &[[f64; 2]], per_full: f64) {
        let mut state = self.state[at];
        energies(self.band, &mut state, x, |energy| self.take(at, energy, 2.0, per_full));
        self.state[at] = state;
    }

    /// Takes the energy of one frame of `ch` channels.
    #[inline(always)]
    fn take(&mut self, at: usize, energy: f64, ch: f64, per_full: f64) {
        let power = energy * per_full * per_full / ch;
        self.power[at] += self.k * (power - self.power[at]);
        if self.release > 0.0 {
            let peak = &mut self.held[at];
            *peak = if self.power[at] > *peak { self.power[at] } else { *peak + self.release * (self.power[at] - *peak) };
        }
    }

    /// The share of each deck's power heard, (outgoing, incoming); all of it while too quiet to tell.
    fn shares(&self) -> (f64, f64) {
        let share = |before: f64, after: f64| if before > METER_FLOOR { (after / before).min(1.0) } else { 1.0 };
        let power = if self.release > 0.0 { self.held } else { self.power };
        (share(power[0], power[1]), share(power[2], power[3]))
    }
}

/// How loud each song is by itself, above the bass where that changes hands, on its way into the faders: two of them at full level are held to one
/// song's power, but one under a song hardly heard yet has nothing to give way to. Up with a hit at once, down slowly,
/// so that nothing pumps in time with the music.
#[derive(Clone, Copy)]
struct Balance {
    /// A high-pass at the bass swap's cut. A pad has none: the lows of both decks are held with the rest.
    high: Option<Coef>,
    pickup: bool,
    state: [[[f64; 2]; MAX_CHANNELS]; 2],
    /// Over a twentieth of a second, and held.
    power: [f64; 2],
    held: [f64; 2],
    k: f64,
    falls: f64,
}

impl Balance {
    fn new(rate: f64, cut: Option<f64>, pickup: bool) -> Self {
        let step = |s: f64| 1.0 - (-1.0 / (s * rate)).exp();
        Balance { high: cut.map(|hz| Coef::pass(rate, hz, false)), pickup, state: [[[0.0; 2]; MAX_CHANNELS]; 2], power: [0.0; 2], held: [0.0; 2], k: step(BALANCE_S), falls: step(BALANCE_FALLS_S) }
    }

    /// Feeds one frame of deck `d`.
    #[inline]
    fn feed(&mut self, d: usize, x: &[f64]) {
        let mut energy = 0.0;
        for (&x, state) in x.iter().zip(&mut self.state[d]) {
            energy += self.high.as_ref().map_or(x, |c| c.run(state, x)).powi(2);
        }
        self.take(d, energy);
    }

    /// [`Balance::feed`] over a run of stereo frames, whose energies `also` hears of.
    fn feed_run(&mut self, d: usize, x: &[[f64; 2]], mut also: impl FnMut(f64)) {
        let mut state = self.state[d];
        energies(Some(self.high), &mut state, x, |energy| {
            self.take(d, energy);
            also(energy);
        });
        self.state[d] = state;
    }

    #[inline(always)]
    fn take(&mut self, d: usize, energy: f64) {
        self.power[d] += self.k * (energy - self.power[d]);
        self.held[d] = if self.power[d] > self.held[d] { self.power[d] } else { self.held[d] + self.falls * (self.power[d] - self.held[d]) };
    }

    /// Each song's power against the louder one's, (outgoing, incoming), both turned by `trims` dB as they are heard;
    /// alike while there is nothing to tell by.
    fn shares(&self, trims: (f64, f64)) -> (f64, f64) {
        loud_shares(self.held[0] * db_to_gain(trims.0).powi(2), self.held[1] * db_to_gain(trims.1).powi(2), self.pickup)
    }
}

/// What [`Balance`] makes of the two powers. The planner asks the same of its own estimates.
pub(super) fn loud_shares(out: f64, inc: f64, pickup: bool) -> (f64, f64) {
    let most = out.max(inc);
    if most <= 0.0 || !most.is_finite() { return (1.0, 1.0); }
    if pickup { (1.0, pickup_share(out, inc)) } else { (out / most, inc / most) }
}

/// The power both decks ask for, in songs: each one's fader squared, counted by its share. They are held down by it. At
/// least one, so nothing is turned up, and never more than the faders alone say.
#[inline]
pub(super) fn songs_up((out, share_out): (f64, f64), (inc, share_in): (f64, f64)) -> f64 {
    (out * share_out + inc * share_in).max(1.0)
}

const BALANCE_S: f64 = 0.05;
const BALANCE_FALLS_S: f64 = 2.0;

pub(super) fn balance_pickup(p: &TransitionPlan) -> bool {
    p.kind == crate::types::TransitionKind::ReverbWash && p.fade_curve == FadeCurve::SineSquared && p.bass_swap.is_some()
        && p.in_fade_end_ms <= p.out_fade_end_ms && p.out_fade_start_ms.saturating_sub(p.in_delay_ms) >= 300
}

/// The next song's drumless opening comes up under an ending still at its own level. With no beat and no change of bass
/// between them, both faders stay open for a phrase, so the louder song alone says how loud that is.
pub(super) fn balance_pad(p: &TransitionPlan) -> bool {
    p.kind == crate::types::TransitionKind::BeatlessBlend && p.bass_swap.is_none() && p.in_fade_end_ms <= p.out_fade_start_ms
}

/// A quiet pickup needn't cost the band 3 dB. Allow the pickup 6 dB
/// to grow into its first hit, easing back to full headroom as the
/// decks come level. Never relax the reserve for the outgoing deck.
pub(super) fn pickup_share(out: f64, inc: f64) -> f64 {
    if inc < out { 4.0 * inc / (out + 3.0 * inc) } else { 1.0 }
}

/// How long the meter's power is smoothed over, s.
const METER_S: f64 = 0.03;
/// Below this power, in full scale, a deck is too quiet to measure.
const METER_FLOOR: f64 = 1e-8;

/// Beat alignment says when a kick hits, not whether the bass notes add in phase.
/// Measure the low band before the swap shelves, including a short lead-in.
struct BassCorrelation {
    active: Span,
    cut: f64,
    low: Coef,
    state: [[[f64; 2]; MAX_CHANNELS]; 2],
    decay: f64,
    energy: [f64; 3],
}

impl BassCorrelation {
    fn new(rate: f64, cut: f64, swap: Span) -> Self {
        // Several cycles of even a low bass note. Start two time constants early.
        let frames = 0.080 * rate;
        Self {
            active: Span { start: swap.start.saturating_sub((2.0 * frames) as u64), end: swap.end },
            cut,
            low: Coef::pass(rate, cut, true),
            state: [[[0.0; 2]; MAX_CHANNELS]; 2],
            decay: (-1.0 / frames).exp(),
            energy: [0.0; 3],
        }
    }

    fn feed(&mut self, out: &[f64], inc: &[f64]) {
        let [mut aa, mut bb, mut ab] = self.energy.map(|e| e * self.decay);
        for (c, (&x, &y)) in out.iter().zip(inc).enumerate() {
            let a = self.low.run(&mut self.state[0][c], x);
            let b = self.low.run(&mut self.state[1][c], y);
            aa += a * a;
            bb += b * b;
            ab += a * b;
        }
        self.energy = [aa, bb, ab];
    }

    fn correlation(&self) -> f64 {
        let [aa, bb, ab] = self.energy;
        let scale = (aa * bb).sqrt();
        if scale > 0.0 { (ab / scale).clamp(-1.0, 1.0) } else { 1.0 }
    }
}

/// A low- or high-pass sweep on one deck, one Butterworth section per channel: a steeper edge moving through a song is
/// heard as an edge going by. The bass swap takes the bass itself out.
#[derive(Clone, Copy)]
struct SweepFilter {
    span: Span,
    from: f64,
    to: f64,
    low: bool,
    coef: Coef,
    state: [[f64; 2]; MAX_CHANNELS],
    /// Where the filter comes on, at its first cutoff until the sweep starts: the sweep's start, or where an incoming
    /// deck comes in before it.
    on_from: u64,
    /// Where the filter's fade-in is measured from: where it comes on, or a seek that landed past that.
    entry_from: u64,
    /// Its deck is silent until the filter comes on (the incoming deck), so it is whole from there, with nothing to fade
    /// in over.
    whole_on: bool,
    /// Where the filter fades out from, and is off after: the end of a sweep that ends open, or on the incoming deck
    /// no later than the mix's last frame takes, so the song plays on untouched past the mix.
    open_from: Option<u64>,
}

impl SweepFilter {
    /// A sweep on the outgoing deck, playing before the filter comes on at the sweep's start.
    fn new(rate: f64, span: Span, from: f64, to: f64, low: bool) -> Self {
        let opens = if low { to >= OPEN_LOW_PASS_HZ } else { to <= OPEN_HIGH_PASS_HZ };
        let (from, to) = (from.min(rate * 0.45), to.min(rate * 0.45));
        SweepFilter {
            span,
            from,
            to,
            low,
            coef: Coef::pass(rate, from, low),
            state: [[0.0; 2]; MAX_CHANNELS],
            on_from: span.start,
            entry_from: span.start,
            whole_on: false,
            open_from: opens.then_some(span.end),
        }
    }

    /// The sweep on the incoming deck instead, which comes in at `comes_in`: on from there if not before, and faded out
    /// over `entry` frames by the last of the mix's `len`.
    fn incoming(self, comes_in: u64, len: u64, entry: u64) -> Self {
        let on_from = self.span.start.min(comes_in);
        let out_by = len.saturating_sub(1 + entry);
        SweepFilter { on_from, entry_from: on_from, whole_on: true, open_from: Some(self.open_from.map_or(out_by, |o| o.min(out_by))), ..self }
    }

    fn retune(&mut self, rate: f64, p: u64) {
        // Off slowly and home slowly: a cutoff that starts or stops at full speed is heard as an edge.
        let x = self.span.progress(p);
        let eased = x * x * (3.0 - 2.0 * x);
        self.coef = Coef::pass(rate, self.from * (self.to / self.from).powf(eased), self.low);
    }

    /// How much of the filtered signal is heard at frame `p`; retunes every [`SWEEP_STEP`] frames until the sweep
    /// ends.
    #[inline]
    fn wet(&mut self, rate: f64, entry: u64, p: u64) -> f64 {
        if p < self.on_from || self.open_from.is_some_and(|o| p >= o + entry) {
            return 0.0;
        }
        if p >= self.span.start && (p - self.span.start).is_multiple_of(SWEEP_STEP) && p < self.span.end + SWEEP_STEP {
            self.retune(rate, p);
        }
        let fade_in = if self.whole_on && self.entry_from == self.on_from { 1.0 } else { (p - self.entry_from.min(p)) as f64 / entry as f64 };
        let fade_out = self.open_from.map_or(1.0, |o| 1.0 - p.saturating_sub(o) as f64 / entry as f64);
        fade_in.min(fade_out).min(1.0)
    }

    /// Filters one deck's frame.
    #[inline]
    fn apply(&mut self, rate: f64, entry: u64, p: u64, x: &mut [f64]) {
        let wet = self.wet(rate, entry, p);
        if wet > 0.0 {
            for (c, x) in x.iter_mut().enumerate() {
                let y = self.coef.run(&mut self.state[c], *x);
                *x = *x * (1.0 - wet) + y * wet;
            }
        }
    }

    /// Runs a stereo chunk `[p0..p0 + buf.len()]` in registers; retunes every [`SWEEP_STEP`] frames.
    fn run_stereo_run(&mut self, rate: f64, entry: u64, p0: u64, buf: &mut [[f64; 2]]) {
        let mut s0 = [self.state[0][0], self.state[1][0]];
        let mut s1 = [self.state[0][1], self.state[1][1]];
        for (k, x) in buf.iter_mut().enumerate() {
            let wet = self.wet(rate, entry, p0 + k as u64);
            if wet > 0.0 {
                let y = self.coef.run_stereo(&mut s0, &mut s1, *x);
                let dry = 1.0 - wet;
                *x = [x[0] * dry + y[0] * wet, x[1] * dry + y[1] * wet];
            }
        }
        (self.state[0], self.state[1]) = ([s0[0], s1[0]], [s0[1], s1[1]]);
    }
}

/// A deck's three-band equalizer: the mids set the level of the whole deck, and a shelf at either end, of two sections
/// each, takes the lows and the highs from there to their own.
struct Equalizer {
    /// When each band moves, and how much of it is left at its lowest: low, mid and high.
    bands: [Option<(Span, f64)>; 3],
    /// Which bands the other deck moves as well.
    handed: [bool; 3],
    incoming: bool,
    /// [low or high][section][channel].
    state: [[[[f64; 2]; MAX_CHANNELS]; 2]; 2],
}

/// The most a band is cut, dB. A cut of the mids alone is bounded by its neighbors' skirts.
const EQ_KILL_DB: [f64; 3] = [SWAP_KILL_DB, -30.0, SWAP_KILL_DB];

/// An equalizer's setting at one frame, each shelf one of its two sections.
#[derive(Clone, Copy, Debug)]
struct Knobs {
    mid: f64,
    low: Coef,
    high: Coef,
}

impl Default for Knobs {
    fn default() -> Self {
        let flat = Coef { b0: 1.0, ..Coef::default() };
        Knobs { mid: 1.0, low: flat, high: flat }
    }
}

impl Equalizer {
    fn new(eq: DeckEq, other: Option<DeckEq>, incoming: bool, span: impl Fn(crate::types::Window) -> Span) -> Option<Self> {
        let [low, mid, high] = eq.bands();
        let band = |b: Option<crate::types::BandMove>, kill: f64| b.filter(|b| b.db < 0.0).map(|b| (span(b.window), db_to_gain((b.db as f64).max(kill))));
        let bands = [band(low, EQ_KILL_DB[0]), band(mid, EQ_KILL_DB[1]), band(high, EQ_KILL_DB[2])];
        bands.iter().any(Option::is_some).then_some(Equalizer { bands, handed: other.map_or([false; 3], |o| o.bands().map(|b| b.is_some())), incoming, state: [[[[0.0; 2]; MAX_CHANNELS]; 2]; 2] })
    }

    fn knobs(&self, rate: f64, p: u64) -> Knobs {
        // Quarter sines: a band handed from one deck to the other over one window keeps its power. One that only leaves
        // or comes back moves evenly in dB, off slowly and home slowly.
        let gain = |k: usize| self.bands[k].map_or(1.0, |(span, floor)| {
            let x = if self.incoming { span.progress(p) } else { 1.0 - span.progress(p) };
            if self.handed[k] { 1.0 - (1.0 - floor) * (1.0 - (x * PI / 2.0).sin()) } else { floor.powf(1.0 - x * x * (3.0 - 2.0 * x)) }
        });
        let [low, mid, high] = [gain(0), gain(1), gain(2)];
        // A shelf's middle moves away from the band it leaves alone as it cuts deeper, as in `swap_section`.
        let section = |gain: f64| (gain.sqrt(), gain.sqrt().cbrt());
        let ((low, down), (high, up)) = (section(low / mid), section(high / mid));
        Knobs {
            mid,
            low: Shelf::at(rate, EQ_LOW_HZ as f64 * down).low(low),
            high: Shelf::at(rate, EQ_HIGH_HZ as f64 / up).high(high),
        }
    }

    #[inline]
    fn apply(&mut self, k: &Knobs, x: &mut [f64]) {
        let [low, high] = &mut self.state;
        for (c, x) in x.iter_mut().enumerate() {
            *x = k.high.run2(high, c, k.low.run2(low, c, *x * k.mid));
        }
    }

    /// [`Equalizer::apply`] over a run of stereo frames, frame `i` at `t(i)` from one setting to the other.
    fn run_stereo_run(&mut self, from: &Knobs, to: &Knobs, x: &mut [[f64; 2]], t: impl Fn(usize) -> f64) {
        // Before its first band moves it does nothing at all.
        if from.flat() && to.flat() && self.state.iter().flatten().flatten().flatten().all(|&s| s == 0.0) {
            return;
        }
        let [low, high] = &mut self.state;
        let (mut l0, mut l1, mut h0, mut h1) = (Pair::of(&low[0]), Pair::of(&low[1]), Pair::of(&high[0]), Pair::of(&high[1]));
        for (i, x) in x.iter_mut().enumerate() {
            let k = from.lerp(to, t(i));
            let y = l1.run(&k.low, l0.run(&k.low, x.map(|x| x * k.mid)));
            *x = h1.run(&k.high, h0.run(&k.high, y));
        }
        for (pair, state) in [l0, l1, h0, h1].into_iter().zip(low.iter_mut().chain(high)) {
            pair.keep(state);
        }
    }
}

impl Knobs {
    fn flat(&self) -> bool {
        self.mid == 1.0 && self.low.flat() && self.high.flat()
    }

    #[inline]
    fn lerp(&self, to: &Knobs, t: f64) -> Knobs {
        Knobs { mid: self.mid + (to.mid - self.mid) * t, low: self.low.lerp(&to.low, t), high: self.high.lerp(&to.high, t) }
    }
}

/// A peaking cut on either deck: a band-pass subtracted, `depth` of it in the window's middle, none at its ends.
struct MidDip {
    span: Span,
    depth: f64,
    coef: Coef,
    /// Outgoing, incoming.
    decks: [bool; 2],
}

/// Leave room for the incoming attacks, then let the room bloom between
/// them. Follow the actual dry mix, so a quiet pickup keeps the full tail.
/// Only the return changes: the delay and the room still decay naturally.
#[derive(Default)]
struct ReturnDuck {
    attack: f64,
    release: f64,
    outgoing: f64,
    reference: f64,
    incoming: f64,
    reduction: f64,
}

impl ReturnDuck {
    fn new(rate: f64) -> Self {
        Self { attack: 1.0 - (-1.0 / (0.008 * rate)).exp(), release: 1.0 - (-1.0 / (0.14 * rate)).exp(), ..Self::default() }
    }

    fn gain(&mut self, sent: &[f64], mix: &[f64]) -> f64 {
        let (mut out, mut inc) = (0.0, 0.0);
        for (&x, &sum) in sent.iter().zip(mix) {
            out += x * x;
            inc += (sum - x) * (sum - x);
        }
        self.outgoing += self.attack * (out - self.outgoing);
        self.reference = self.reference.max(self.outgoing);
        self.incoming += self.attack * (inc - self.incoming);
        // Up to 6 dB down. Key on relative power so a change of playback
        // level or sample format leaves the movement alone.
        let total = self.reference + self.incoming;
        let target = if total > 0.0 { 0.5 * self.incoming / total } else { 0.0 };
        let speed = if target > self.reduction { self.attack } else { self.release };
        self.reduction += speed * (target - self.reduction);
        1.0 - self.reduction
    }
}

/// The echo on the outgoing deck's post-fader send.
struct EchoFx {
    bounce: bool,
    delay: usize,
    feedback: f64,
    wet: f64,
    /// What is sent into the delay; all of it without a window.
    send: Option<Span>,
    /// The repeats are held down over the span, to `floor` at its end and after.
    duck: Option<(Span, f64)>,
    /// High- and low-pass in the feedback loop.
    band: Option<(Coef, Coef)>,
    /// Repeats still ringing fade out over the transition's last delay.
    tail: Span,
}

/// Bridge a pause without riding the dry faders. Follow the two dry
/// decks separately so a phase cancellation cannot open the room.
#[derive(Default)]
struct BreakFill {
    /// Reference from the recordings, in full-scale units across all channels.
    phrase: f64,
    max_return: f64,
    landing: f64,
    landing_frame: u64,
    replay_power: f64,
    observed: f64,
    fast: f64,
    slow: f64,
    wet_follow: f64,
    decay: f64,
    power: f64,
    body: f64,
    reference: f64,
    room: f64,
    level: f64,
}

impl BreakFill {
    fn new(rate: f64) -> Self {
        let follow = |seconds: f64| 1.0 - (-1.0 / (rate * seconds)).exp();
        Self { replay_power: 1.0, fast: follow(0.10), slow: follow(0.25), wet_follow: follow(0.03), decay: 1.0 - follow(14.0), ..Self::default() }
    }

    fn gain(&mut self, power: f64, wet: f64, full: f64, ceiling: f64, arrival: f64) -> f64 {
        self.power += self.fast * (power - self.power);
        self.body += self.slow * (power - self.body);
        // The high-passed return loses power sooner than the full mix.
        // Track it over about 30 ms to avoid a dip as the send ends.
        self.room += self.wet_follow * (wet - self.room);
        // Remember the body of the last phrase through a slow fade.
        self.reference = (self.reference * self.decay).max(self.body);
        let (missing, cap) = if self.phrase > 0.0 {
            self.observed += self.fast * (1.0 - self.observed);
            // Normalize the follower during startup. Ignore the first
            // ~10 ms so a single zero crossing cannot open the room.
            if self.observed < 0.1 {
                return 0.0;
            }
            let scale = self.replay_power * full * full;
            // Only a sustained drop should open the room between hits.
            let carry = (0.49 * self.reference - 2.0 * self.body).max(0.20 * self.reference);
            // Give the last reflection time to meet a much quieter intro.
            // At a second to go allow twice its amplitude, at the end once.
            let goal = (0.55 * self.phrase * scale).max(carry).min(ceiling * scale);
            // As a much louder phrase approaches, hold more of the
            // last chord. Never swell beyond what actually played.
            let rising = self.landing > 4.0 * self.phrase;
            let body = if rising { (self.phrase * scale * 2.5).min(self.reference * 0.8) } else { 0.0 };
            let goal = goal.max(body).max((arrival * scale).min(self.reference));
            // A softer line is still music. Wait until the dry signal
            // is at least 6 dB below the target, then ease the return
            // in toward silence. Keep a little memory between beats.
            let dry = self.power / self.observed;
            let quiet = (1.0 - 4.0 * dry.max(self.body / 16.0) / goal.max(1e-20)).max(0.0);
            ((goal - dry) * quiet * quiet, self.max_return)
        } else {
            (0.49 * self.reference - self.power, 5.0)
        };
        let missing = missing.max(0.0);
        let target = (missing / self.room.max(1e-20)).min(cap * cap).sqrt();
        // Open in about 33 ms on a predicted rest so the last short
        // note still feeds the return. Duck faster on the next attack.
        let open = if self.phrase > 0.0 { 3.0 } else { 1.5 };
        let k = (self.fast * if target > self.level { open } else { 8.0 }).min(1.0);
        self.level += k * (target - self.level);
        self.level
    }
}

/// An ordinary send uses the outgoing deck. A fill can also catch a
/// pause in the incoming recording once the outgoing fader is down.
struct ReverbFx {
    fill: Option<BreakFill>,
    /// After closing the send, hold the diffused sound up to this frame.
    freeze_end: Option<u64>,
    /// An existing wash keeps its audible accent during the planned send.
    wash: bool,
    send: Span,
    /// The wet level fades out over this.
    tail: Span,
    wet: f64,
    /// Each comb's feedback (to 60 dB down in the decay time) and input gain (an even share of the send's power).
    feedback: [f64; 8],
    input: [f64; 8],
    /// Each comb's loop low-pass, `y (1 - b) + b y[-1]`, for its highs' shorter decay.
    damp: [f64; 8],
    /// Each comb's delay at rest and its swing either way, frames.
    delay: [f64; 8],
    swing: f64,
    /// The cosine and sine of each comb's swing turn per delay update.
    turn: [[f64; 8]; 2],
    low_cut: Coef,
}

/// A delay line of one channel.
#[derive(Default)]
struct Line {
    buf: Vec<f32>,
    pos: usize,
}

impl Line {
    #[inline]
    fn read(&self) -> f64 {
        self.buf[self.pos] as f64
    }

    #[inline]
    fn write(&mut self, v: f64) {
        self.buf[self.pos] = v as f32;
        self.pos += 1;
        if self.pos == self.buf.len() {
            self.pos = 0;
        }
    }


}

/// A delay line of one channel read at a delay gliding between fractional frames, through a Catmull-Rom cubic.
#[derive(Default)]
struct SwingLine {
    /// The line, then its first 3 frames again, so the 4 frames an interpolation reads are always in a row.
    buf: Vec<f32>,
    len: usize,
    pos: usize,
    /// How far back the oldest of the 4 frames read is, and their weights and the weights' step per frame.
    back: usize,
    weights: [f32; 4],
    step: [f32; 4],
}

impl SwingLine {
    fn size(&mut self, len: usize) {
        if self.buf.is_empty() {
            (self.buf, self.len) = (vec![0.0; len + 3], len);
        }
    }

    /// Glides the delay read from `from` to `to` frames (under a frame apart, over 2 and under the length) over the
    /// next `frames` reads. The 4 frames read stay put, the cubic reaching a little past them when the glide crosses a
    /// frame, and their weights move in a straight line, close to the cubic's own over so short a glide.
    fn glide(&mut self, from: f64, to: f64, frames: usize) {
        const CUBIC: [[f32; 4]; 4] = [[-0.5, 1.5, -1.5, 0.5], [1.0, -2.5, 2.0, -0.5], [-0.5, 0.0, 0.5, 0.0], [0.0, 1.0, 0.0, 0.0]];
        let mid = ((from + to) / 2.0).ceil();
        let weights = |delay: f64| -> [f32; 4] {
            let f = (mid - delay) as f32;
            std::array::from_fn(|j| ((CUBIC[0][j] * f + CUBIC[1][j]) * f + CUBIC[2][j]) * f + CUBIC[3][j])
        };
        let (start, end) = (weights(from), weights(to));
        self.back = mid as usize + 1;
        self.weights = start;
        self.step = std::array::from_fn(|j| (end[j] - start[j]) / frames as f32);
    }

    #[inline]
    fn read(&mut self) -> f64 {
        let mut start = self.pos + self.len - self.back;
        if start >= self.len {
            start -= self.len;
        }
        let p: [f32; 4] = self.buf[start..start + 4].try_into().unwrap();
        let wp: [f32; 4] = std::array::from_fn(|j| self.weights[j] * p[j]);
        self.weights = std::array::from_fn(|j| self.weights[j] + self.step[j]);
        ((wp[0] + wp[1]) + (wp[2] + wp[3])) as f64
    }

    #[inline]
    fn write(&mut self, v: f64) {
        let v = v as f32;
        self.buf[self.pos] = v;
        if self.pos < 3 {
            self.buf[self.len + self.pos] = v;
        }
        self.pos += 1;
        if self.pos == self.len {
            self.pos = 0;
        }
    }
}

/// A small Schroeder reverb (Chowning's JCRev layout with Freeverb's lengths): six all-passes in series diffuse a mono
/// send, eight damped combs in parallel ring it, each delay swinging slowly, and two sign patterns over the combs make
/// two decorrelated outputs.
#[derive(Default)]
struct Room {
    allpasses: [Line; 6],
    combs: [SwingLine; 8],
    /// Each comb's delay at rest, frames.
    comb_frames: [usize; 8],
    damp: [f64; 8],
    /// The cosine and sine of each comb's swing phase, and the frames until the delays are next updated.
    swing: [[f64; 8]; 2],
    glide_left: usize,
    low_state: [f64; 2],
}

impl Room {
    /// Sizes the lines for `rate`, once.
    fn size(&mut self, rate: f64) {
        let frames = |n: usize| ((n as f64 * rate / 44_100.0).round() as usize).max(1);
        self.comb_frames = COMB_FRAMES.map(frames);
        for (l, n) in self.allpasses.iter_mut().zip(ALLPASS_FRAMES) {
            if l.buf.is_empty() {
                l.buf = vec![0.0; frames(n)];
            }
        }
        let swing = (COMB_SWING_MS * rate / 1000.0).ceil() as usize;
        for (l, n) in self.combs.iter_mut().zip(self.comb_frames) {
            l.size(n + swing + 3);
        }
    }

    fn clear(&mut self) {
        for l in &mut self.allpasses {
            l.buf.fill(0.0);
            l.pos = 0;
        }
        for l in &mut self.combs {
            l.buf.fill(0.0);
            l.pos = 0;
        }
        (self.damp, self.low_state) = ([0.0; 8], [0.0; 2]);
        // Apart in phase, so the combs never swing together.
        self.swing = [std::array::from_fn(|k| (k as f64).cos()), std::array::from_fn(|k| (k as f64).sin())];
        self.glide_left = 0;
    }

    /// One frame of the mono send in, the two outputs.
    #[inline]
    fn run(&mut self, fx: &ReverbFx, x: f64, held: f64) -> (f64, f64) {
        let mut x = fx.low_cut.run(&mut self.low_state, x);
        for a in &mut self.allpasses {
            let w = a.read();
            let v = x + ALLPASS_GAIN * w;
            a.write(v);
            x = w - ALLPASS_GAIN * v;
        }
        if self.glide_left == 0 {
            self.glide_left = COMB_SWING_STEP;
            let ([cos, sin], [tc, ts]) = (&mut self.swing, &fx.turn);
            for (k, c) in self.combs.iter_mut().enumerate() {
                let from = fx.delay[k] + fx.swing * sin[k];
                (cos[k], sin[k]) = (cos[k] * tc[k] - sin[k] * ts[k], sin[k] * tc[k] + cos[k] * ts[k]);
                c.glide(from, fx.delay[k] + fx.swing * sin[k], COMB_SWING_STEP);
            }
        }
        self.glide_left -= 1;
        let (mut l, mut r) = (0.0, 0.0);
        // A step in either coefficient would click one comb delay later.
        // Leave a little loss on each pass even at full hold.
        for (k, c) in self.combs.iter_mut().enumerate() {
            let y = c.read();
            let (mut b, mut feedback) = (fx.damp[k], fx.feedback[k]);
            if held > 0.0 {
                b += held * (0.008 - b);
                feedback += held * (0.998 - feedback);
            }
            self.damp[k] = y * (1.0 - b) + self.damp[k] * b;
            c.write(x * fx.input[k] + self.damp[k] * feedback);
            l += y;
            r += if k % 2 == 0 { y } else { -y };
        }
        (l, r)
    }
}

/// A roll as the mixer plays it, frames: from `start` the beat of `beat` frames taken there goes round, down to `end`.
#[derive(Clone, Copy)]
struct Chop {
    start: u64,
    end: u64,
    beat: u64,
    period: f64,
    incoming: bool,
    solo_finish: bool,
}

/// How long a slice of a roll goes, a third of it to come up again, ms.
const CHOP_EDGE_MS: f64 = 6.0;
/// The longest beat a roll takes, ms.
const ROLL_BEAT_MAX_MS: f64 = 2_000.0;

/// The measured part of a deck heard at a given moment of the mix, before
/// effect tails. A delayed entry and a stopped brake have no source audio.
pub fn deck_source_ms(p: &TransitionPlan, incoming: bool, t: f64) -> Option<f64> {
    let at = if p.roll.is_some_and(|r| r.incoming == incoming && t >= r.start_ms as f64 && t < r.end_ms as f64) {
        // Keep fractional milliseconds through the last eighth of a beat.
        let chop = Chop::new(p, |ms| (ms as u64).saturating_mul(1000))?;
        (chop.start + chop.read((t * 1000.0) as u64, CHOP_EDGE_MS * 1000.0).0 as u64) as f64 / 1000.0
    } else { t };
    if incoming {
        return (at >= p.in_delay_ms as f64).then(|| p.in_start_ms as f64 + p.in_sample_ms(at));
    }
    let pos = if let Some(b) = p.brake.filter(|b| b.len_ms > 0 && at >= b.start_ms as f64) {
        let k = at - b.start_ms as f64;
        if k >= b.len_ms as f64 { return None; }
        b.start_ms as f64 + brake_read(k, b.len_ms as f64)
    } else { at };
    Some(p.out_start_ms as f64 + p.out_heard_ms(pos))
}

#[inline]
fn brake_read(k: f64, len: f64) -> f64 {
    len / BRAKE_POWER * (1.0 - (1.0 - k / len).powf(BRAKE_POWER))
}

impl Chop {
    fn new(p: &TransitionPlan, frames: impl Fn(i64) -> u64) -> Option<Self> {
        let r = p.roll?;
        if !(1.0..=ROLL_BEAT_MAX_MS).contains(&r.beat_ms) || r.start_ms < 0
            || r.end_ms <= r.start_ms || r.end_ms > p.duration_ms || ((r.end_ms - r.start_ms) as f64) < 2.0 * r.beat_ms {
            return None;
        }
        let start = frames(r.start_ms);
        let end = frames(r.end_ms);
        // The captured attack can be a few ms ahead of the grid.
        // Fit whole slices to the actual span so the switch to halves,
        // quarters and eighths never chops off a fresh retrigger.
        let beats = ((r.end_ms - r.start_ms) as f64 / r.beat_ms).round();
        let period = ((end - start) as f64 / beats).max(1.0);
        let solo_finish = r.solo_finish && !r.incoming && beats >= 4.0 && r.end_ms == p.out_fade_start_ms;
        Some(Chop { start, end, beat: period.ceil() as u64, period, incoming: r.incoming, solo_finish })
    }

    /// Fade out over a beat before the competing fill. Keep the deck
    /// running and reopen over 10 ms so the first attack comes through.
    fn incoming_gain(self, p: f64, rate: f64) -> f64 {
        let left = self.end as f64 - p;
        if !self.solo_finish || left <= 0.0 || left >= 3.0 * self.period { return 1.0; }
        let pickup = crate::types::Roll::PICKUP_MS * rate / 1_000.0;
        if left <= pickup { return 1.0; }
        let release = (0.010 * rate).min(self.period);
        if left < pickup + release { return raised_cos(1.0 - (left - pickup) / release); }
        raised_cos((left / self.period - 2.0).max(0.0))
    }

    /// Where in the kept beat frame `p` reads, and how loud: a whole beat for the first half of the roll, half a beat for
    /// the next quarter, then a quarter and an eighth, each slice from the beat's start.
    fn read(&self, p: u64, edge: f64) -> (usize, f64) {
        let (at, whole) = ((p - self.start) as f64, (self.end - self.start) as f64);
        let (from, slice) = match 1.0 - at / whole {
            left if left > 0.5 => (0.0, 1.0),
            left if left > 0.25 => (0.5, 0.5),
            left if left > 0.125 => (0.75, 0.25),
            _ => (0.875, 0.125),
        };
        let len = (self.period * slice).max(1.0);
        let k = (at - from * whole).max(0.0) % len;
        // The first beat plays as it is taken.
        let gain = if at < self.period - edge { 1.0 } else { raised_cos((3.0 * k / edge).min((len - k) / edge).clamp(0.0, 1.0)) };
        // Accents stay on the grid. Give the intervening taps a shorter,
        // lighter tail as the roll speeds up. Never move a retrigger.
        let gain = if self.solo_finish && slice < 1.0 {
            let tap = ((at - from * whole) / len).floor() as u32;
            let accent = if tap % 2 == 1 { 1.0 - 0.065 / slice } else if tap % 4 == 2 { 0.88 } else { 1.0 };
            let decay = 1.0 - (0.25 - 0.5 * slice).max(0.0) * 2.0 * (k / len).powi(2);
            gain * accent * decay
        } else { gain };
        ((k as usize).min(self.beat as usize - 1), gain)
    }
}

/// The frames a brake of `len` reads: its slowing read ends `len / BRAKE_POWER` in.
fn brake_kept(len: u64) -> usize {
    (len as f64 / BRAKE_POWER) as usize + 2
}

/// 0 outside `span`, 1 inside, ramped over `ramp` frames at both ends.
#[inline]
fn window_gain(span: Span, ramp: u64, p: u64) -> f64 {
    if p <= span.start || p >= span.end {
        return 0.0;
    }
    let r = ramp.max(1) as f64;
    ((p - span.start) as f64 / r).min((span.end - p) as f64 / r).min(1.0)
}

/// Preserve the full precision of a quiet mix until conversion to the output format.
#[inline]
fn limit(x: f64, full: f64, per_full: f64) -> f64 {
    limit_at(x, full, per_full, f64::from(CEILING_KNEE))
}

#[inline]
fn limit_at(x: f64, full: f64, per_full: f64, knee: f64) -> f64 {
    if x.abs() <= full * knee {
        return x;
    }
    // The usual tanh ceiling rounds coincident peaks to the same PCM16
    // value from 1.4 times full scale. This curve joins at unit slope
    // and approaches the ceiling slowly enough to preserve the crest.
    let over = x.abs() * per_full - knee;
    let scaled = over / (1.0 - knee);
    full * (knee + over / (1.0 + scaled * scaled).sqrt()).copysign(x)
}

/// A sample type the mixer reads and writes.
pub trait Sample: Copy {
    /// Full scale in [`Sample::to_f64`]'s units.
    const FULL: f64;
    fn to_f64(self) -> f64;
    fn from_f64(v: f64) -> Self;
}

impl Sample for f32 {
    const FULL: f64 = 1.0;
    #[inline]
    fn to_f64(self) -> f64 {
        // A single invalid frame can otherwise stay in a filter's feedback loop.
        if self.is_finite() { self as f64 } else { 0.0 }
    }
    #[inline]
    fn from_f64(v: f64) -> Self {
        v as f32
    }
}

impl Sample for i16 {
    const FULL: f64 = 32768.0;
    #[inline]
    fn to_f64(self) -> f64 {
        self as f64
    }
    #[inline]
    fn from_f64(v: f64) -> Self {
        v.round().clamp(-32768.0, 32767.0) as i16
    }
}

/// Frames the fade curves are interpolated over.
const FADE_RUN: u64 = 32;

/// The gains at the two ends of a run of frames, linear in between. A run never crosses the start or end
/// of a fade, the bass swap, the duck's release, a send's ramps or an effect's tail, where a curve bends or steps.
#[derive(Clone, Copy, Debug, Default)]
struct FadeRun {
    start: u64,
    end: u64,
    from: Fades,
    to: Fades,
}

/// What changes over a transition, at one frame: the decks' gains (fade, level and gap trim), what both
/// decks together are scaled by to one song's power, and the effects' amounts.
#[derive(Clone, Copy, Debug, Default)]
struct Fades {
    out: f64,
    inc: f64,
    held: f64,
    /// The bass swap: each deck's low shelf, one of its two sections.
    low_out: Coef,
    low_in: Coef,
    /// The shelf holding the swapped highs to one song's power.
    shelf: Coef,
    /// The incoming highs' shelf.
    highs_in: Coef,
    /// How much of the incoming voice band is held down.
    duck: f64,
    /// How much of the mid band is dipped.
    dip: f64,
    /// The outgoing and the incoming deck's equalizers.
    knobs: [Knobs; 2],
    /// How much of the outgoing deck goes into the echo, and how much of its repeats is heard.
    echo_send: f64,
    echo: f64,
    /// The reverb send window and the fade at the end of its tail.
    verb_send: f64,
    verb: f64,
    /// Maximum power to carry from the previous phrase, before playback gain.
    carry_ceiling: f64,
    arrival: f64,
}

impl FadeRun {
    /// How far frame `p` is through the run, 0..1.
    #[inline]
    fn t(&self, p: u64) -> f64 {
        (p - self.start) as f64 / (self.end - self.start) as f64
    }

    /// One of the gains, `t` through the run; only the ones a frame uses are worked out.
    #[inline]
    fn get(&self, t: f64, gain: impl Fn(&Fades) -> f64) -> f64 {
        let a = gain(&self.from);
        a + (gain(&self.to) - a) * t
    }
}

/// The incoming song's drums held back.
#[derive(Clone, Copy)]
struct Holding {
    /// The first frame since configure or seek.
    from: u64,
    /// How far its hold has read the song, up to its delay ahead of what is mixed.
    read: u64,
    /// The release onto the song itself.
    release: Span,
}

/// How far the incoming singer is turned down. One who should wait and was not taken out of the song before it came here
/// ([`crate::apart`]) is turned down like any second voice.
pub(super) fn duck(p: &TransitionPlan) -> Option<(i64, VocalDuck)> {
    if let Some(d) = p.vocal_duck {
        return Some((0, d));
    }
    let h = p.held_back.filter(|h| h.part == Part::Voice && h.db < 0.0 && h.at_ms > h.from_ms.max(0))?;
    let from = h.from_ms.max(0);
    let release_ms = VOCAL_RELEASE_MS.min(h.at_ms - from);
    Some((from, VocalDuck { until_ms: h.at_ms, release_ms, db: SECOND_VOICE_DB, hz: VOCAL_DUCK_HZ }))
}

/// The outgoing singer who should be gone (`out_unsung_from_ms`) and is still in what is held is turned down from there on
/// with all that plays in the middle.
pub(crate) fn sink_singer(p: &mut TransitionPlan) {
    let Some(from) = p.out_unsung_from_ms.take() else { return };
    let start_ms = p.wall_of_out_heard((from - p.out_start_ms) as f64).round().max(0.0) as i64;
    let eq = p.out_eq.get_or_insert_default();
    eq.mid.get_or_insert(BandMove { window: Window { start_ms, end_ms: start_ms + VOCAL_RELEASE_MS }, db: SECOND_VOICE_DB });
}

/// One preallocated window of the offline mono render. The evaluator
/// subtracts this deck from the output to hear everything else.
#[cfg(any(test, feature = "synth"))]
#[derive(Default)]
pub(super) struct IncomingTap {
    pub start: usize,
    pub samples: Vec<f32>,
}

#[cfg(any(test, feature = "synth"))]
impl IncomingTap {
    fn at(&mut self, pos: u64) -> Option<&mut f32> {
        self.samples.get_mut((pos as usize).checked_sub(self.start)?)
    }
}

pub struct Mixer {
    #[cfg(any(test, feature = "synth"))]
    pub(super) incoming_tap: IncomingTap,
    rate: f64,
    pub ch: usize,
    pos: u64,
    len: u64,
    curve: FadeCurve,
    out_fade: Span,
    in_fade: Span,
    opening: Option<Opening>,
    /// The tail's floor, and where it falls from it ([`out_level`]).
    out_tail: Option<(f64, Span)>,
    out_gain: f64,
    /// The loudness gap the two songs meet across ([`trim`]), and where.
    gap_db: f64,
    trim_span: Span,
    ride: Option<Ride<Span>>,
    swap: Option<Span>,
    bass: Option<BassCorrelation>,
    balance: Option<Balance>,
    low_shelf: Shelf,
    /// Two cascaded sections per deck per channel: [deck][section][channel].
    swap_state: [[[[f64; 2]; MAX_CHANNELS]; 2]; 2],
    /// Holds the highs both decks play at the swap's cut, per deck per channel.
    hold_shelf: Shelf,
    hold_state: [[[f64; 2]; MAX_CHANNELS]; 2],
    /// The incoming highs' return, and how far down they are held before it.
    highs_in: Option<(Span, f64)>,
    highs_shelf: Shelf,
    highs_state: [[f64; 2]; MAX_CHANNELS],
    /// The incoming song without its drums, played until the span and crossed to the song itself over it.
    hold: Option<Box<DrumHold>>,
    held_back: Option<Holding>,
    high_pass: Option<SweepFilter>,
    low_pass: Option<SweepFilter>,
    in_high_pass: Option<SweepFilter>,
    in_low_pass: Option<SweepFilter>,
    sweep_entry: u64,
    /// Entered while the outgoing song played alone: over this span the output crosses from it, as it played, into the
    /// mix ([`Mixer::enter`]).
    from_dry: Option<Span>,
    /// The duck's release span and how much of the band-pass is subtracted before it.
    duck: Option<(Span, f64)>,
    /// Where the duck comes in; from the start without it.
    duck_in: Option<Span>,
    duck_coef: Coef,
    duck_state: [[f64; 2]; MAX_CHANNELS],
    mid_dip: Option<MidDip>,
    /// [deck][channel].
    dip_state: [[[f64; 2]; MAX_CHANNELS]; 2],
    /// Outgoing and incoming.
    eq: [Option<Equalizer>; 2],
    send_ramp: u64,
    return_duck: Option<ReturnDuck>,
    echo: Option<EchoFx>,
    echo_buf: Vec<f64>,
    echo_pos: usize,
    /// The band's high- and low-pass: [filter][channel].
    echo_band_state: [[[f64; 2]; MAX_CHANNELS]; 2],
    reverb: Option<ReverbFx>,
    room: Room,
    noise: Option<super::noise::Noise>,
    /// First source frame available to the brake and roll since the last seek.
    capture_from: u64,
    /// The brake's frames (start, length), and the outgoing audio it has taken, read back ever slower.
    brake: Option<(u64, u64)>,
    brake_buf: Vec<f64>,
    /// A beat chopped up into a drop, and the beat as it was taken.
    roll: Option<Chop>,
    roll_buf: Vec<f64>,
    /// The run of frames the fades are interpolated over; empty after a (re)start.
    fades: FadeRun,
    /// Present while a deck is processed before the decks are summed.
    meter: Option<Meter>,
}

impl Mixer {
    pub fn new(rate: u32, channels: usize) -> Self {
        Mixer {
            #[cfg(any(test, feature = "synth"))]
            incoming_tap: IncomingTap::default(),
            rate: rate.max(1) as f64,
            ch: channels.clamp(1, MAX_CHANNELS),
            pos: 0,
            len: 0,
            curve: FadeCurve::EqualPower,
            out_fade: Span::default(),
            in_fade: Span::default(),
            opening: None,
            out_tail: None,
            out_gain: 1.0,
            gap_db: 0.0,
            trim_span: Span::default(),
            ride: None,
            swap: None,
            bass: None,
            balance: None,
            low_shelf: Shelf::default(),
            swap_state: [[[[0.0; 2]; MAX_CHANNELS]; 2]; 2],
            hold_shelf: Shelf::default(),
            hold_state: [[[0.0; 2]; MAX_CHANNELS]; 2],
            highs_in: None,
            hold: None,
            held_back: None,
            highs_shelf: Shelf::default(),
            highs_state: [[0.0; 2]; MAX_CHANNELS],
            high_pass: None,
            low_pass: None,
            in_high_pass: None,
            in_low_pass: None,
            sweep_entry: 1,
            from_dry: None,
            duck: None,
            duck_in: None,
            duck_coef: Coef::default(),
            duck_state: [[0.0; 2]; MAX_CHANNELS],
            mid_dip: None,
            dip_state: [[[0.0; 2]; MAX_CHANNELS]; 2],
            eq: [None, None],
            send_ramp: 1,
            return_duck: None,
            echo: None,
            echo_buf: Vec::new(),
            echo_pos: 0,
            echo_band_state: [[[0.0; 2]; MAX_CHANNELS]; 2],
            reverb: None,
            room: Room::default(),
            noise: None,
            brake: None,
            capture_from: 0,
            brake_buf: Vec::new(),
            roll: None,
            roll_buf: Vec::new(),
            fades: FadeRun::default(),
            meter: None,
        }
    }

    fn frames(&self, ms: f64) -> u64 {
        (ms.max(0.0) * self.rate / 1000.0).round() as u64
    }

    fn chop(&self, p: &TransitionPlan) -> Option<Chop> {
        Chop::new(p, |ms| self.frames(ms as f64))
    }

    /// An echo's delay in frames, capped at a second.
    fn echo_delay(&self, ms: i64) -> Option<usize> {
        (ms >= 1).then(|| self.frames(ms as f64).clamp(1, self.rate as u64) as usize)
    }

    /// Lets go of what held the drums back, unless the mix that plays still needs it.
    pub(crate) fn forget_hold(&mut self) {
        if self.held_back.is_none_or(|h| self.pos >= h.release.end) {
            self.hold = None;
        }
    }

    /// Sizes the buffers `p` needs, kept for later transitions: configuring and mixing it then allocate nothing.
    pub fn prepare(&mut self, p: &TransitionPlan) {
        if let Some(d) = p.echo.and_then(|e| self.echo_delay(e.delay_ms)) {
            let need = d * self.ch;
            if self.echo_buf.len() < need {
                self.echo_buf.resize(need, 0.0);
            }
        }
        if p.reverb.is_some() {
            self.room.size(self.rate);
        }
        if p.held_back.is_none_or(|h| h.part != Part::Drums) {
            self.forget_hold();
        } else if self.hold.is_none() {
            self.hold = Some(Box::new(DrumHold::new(self.rate, self.ch)));
        }
        if let Some(b) = p.brake {
            let need = brake_kept(self.frames(b.len_ms as f64).max(1)) * self.ch;
            if self.brake_buf.len() < need {
                self.brake_buf.resize(need, 0.0);
            }
        }
        if let Some(r) = self.chop(p) {
            let need = r.beat as usize * self.ch;
            if self.roll_buf.len() < need {
                self.roll_buf.resize(need, 0.0);
            }
        }
    }

    /// The gain still to release when the last mixed frame leaves.
    fn fader_release(&self) -> Option<FaderRelease> {
        let r = self.ride?;
        if r.window.end <= self.len || r.window.start > self.len {
            return None;
        }
        let db = r.db * (1.0 - r.window.progress(self.len));
        Some(FaderRelease {
            db, start_db: db,
            db_per_second: -r.db * self.rate / (r.window.end - r.window.start) as f64,
        })
    }

    pub(crate) fn release(&self, format: Format) -> Option<MixRelease> {
        let gain = self.fader_release();
        let ringing = self.reverb.as_ref().is_some_and(|r| r.tail.end > self.len && r.tail.end > self.pos);
        (gain.is_some() || ringing).then_some(MixRelease { gain, room_format: ringing.then_some(format) })
    }

    fn ring_out(&mut self, data: &mut [u8], format: Format, lift: Option<&mut FaderRelease>) -> bool {
        match format.encoding {
            Encoding::Pcm16 => self.ring_le(data, lift, i16::FULL, |b| i16::from_le_bytes(b).to_f64(), |v| i16::from_f64(v).to_le_bytes()),
            Encoding::Float => self.ring_le(data, None, f32::FULL, |b| f32::from_le_bytes(b).to_f64(), |v| f32::from_f64(v).to_le_bytes()),
        }
    }

    /// The send is closed. Let only the stored reflections through,
    /// ducking under the actual stereo signal when the band returns.
    fn ring_le<const W: usize>(&mut self, data: &mut [u8], mut lift: Option<&mut FaderRelease>, full: f64, load: impl Fn([u8; W]) -> f64, store: impl Fn(f64) -> [u8; W]) -> bool {
        let (Some(r), Some(d)) = (&mut self.reverb, &mut self.return_duck) else { return false };
        let ch = self.ch;
        let mut dry = [0.0; MAX_CHANNELS];
        let samples = data.as_chunks_mut::<W>().0;
        let (mut gain, step) = lift.as_ref().map_or((1.0, 0.0), |g| (db_to_gain(g.db), g.db_per_second / self.rate));
        let ratio = db_to_gain(step);
        for frame in samples.chunks_exact_mut(ch).take(r.tail.end.saturating_sub(self.pos) as usize) {
            for (y, &x) in dry.iter_mut().zip(frame.iter()) {
                *y = load(x) * gain;
            }
            let ceiling = lift.as_deref_mut().map(|g| {
                let knee = g.knee();
                g.db += step;
                gain *= ratio;
                knee
            });
            if lift.as_ref().is_some_and(|g| g.db <= 0.0) {
                lift = None;
                gain = 1.0;
            }
            #[cfg(any(test, feature = "synth"))]
            if let Some(sample) = self.incoming_tap.at(self.pos).filter(|_| ch == 1) {
                *sample = dry[0] as f32;
            }
            let duck = d.gain(&[0.0; MAX_CHANNELS][..ch], &dry[..ch]);
            let (l, right) = self.room.run(r, 0.0, 0.0);
            let gain = if let Some(fill) = r.fill.as_mut() {
                let wet = l * l * ch.div_ceil(2) as f64 + right * right * (ch / 2) as f64;
                fill.gain(d.outgoing + d.incoming, wet, full, fill.landing, 0.50 * fill.landing)
            } else {
                duck
            };
            let level = (1.0 - raised_cos(r.tail.progress(self.pos))) * gain * if r.wash { 1.0 } else { r.wet };
            for (c, x) in frame.iter_mut().enumerate() {
                let added = level * if c % 2 == 0 { l } else { right };
                // Keep the overlap's limiter curve. If the dry signal
                // already exceeds the knee, bend only the return into
                // the remaining headroom so even float overs pass intact.
                if let Some(knee) = ceiling {
                    *x = store(limit_at(dry[c] + added, full, 1.0 / full, knee));
                } else if added.abs() > 1e-14 {
                    let peak = dry[c] * added.signum();
                    let sum = dry[c] + added;
                    let knee = full * CEILING_KNEE as f64;
                    *x = store(if peak > knee {
                        let room = (full - peak).max(0.0);
                        dry[c] + added * room / (room * room + added * added).sqrt()
                    } else if peak + added.abs() > knee {
                        limit(sum, full, 1.0 / full)
                    } else {
                        sum
                    });
                }
            }
            self.pos += 1;
        }
        self.pos < r.tail.end
    }

    /// Takes a plan and restarts the clock.
    pub fn configure(&mut self, p: &TransitionPlan) {
        self.prepare(p);
        let rate = self.rate;
        let frames = |ms: f64| (ms.max(0.0) * rate / 1000.0).round() as u64;
        let len = frames(p.duration_ms as f64);
        let ms_to_span = |(a, b): (f64, f64)| Span { start: frames(a), end: frames(b) };
        let fade = |a: i64, b: i64| ms_to_span(span_ms(a, b, p.duration_ms.max(0) as f64));
        let window = |a: i64, b: i64| ms_to_span(window_ms(a, b, p.duration_ms.max(0) as f64));
        // A change that starts at `at_ms` and takes `len_ms`, inside the transition.
        let from = |at_ms: i64, len_ms: i64| {
            let start = frames(at_ms as f64).min(len);
            Span { start, end: (start + frames((len_ms as f64).max(1.0))).min(len.max(1)) }
        };
        self.pos = 0;
        self.fades = FadeRun::default();
        self.from_dry = None;
        self.len = len;
        self.capture_from = 0;
        self.brake = p.brake.filter(|b| b.len_ms > 0).map(|b| (frames(b.start_ms as f64), frames(b.len_ms as f64).max(1)));
        self.roll = self.chop(p);
        // It stops as the next song lands, and at the latest with the mix.
        self.noise = p.noise.filter(|n| n.window.end_ms > n.window.start_ms).map(|n| super::noise::Noise::new(rate, n, window(n.window.start_ms, n.window.end_ms)));
        self.curve = p.fade_curve;
        self.out_fade = fade(p.out_fade_start_ms, p.out_fade_end_ms);
        self.out_tail = p.out_tail.map(|t| (db_to_gain(t.db as f64), Span { start: self.out_fade.end, end: frames(t.end_ms as f64).min(len) })).filter(|(_, s)| s.start < s.end);
        self.in_fade = fade(p.in_fade_start_ms, p.in_fade_end_ms);
        self.opening = p.opening;
        self.out_gain = db_to_gain((p.out_gain_db as f64).clamp(-24.0, 12.0));
        let glide = trim_span(p);
        self.gap_db = trim(glide.1 - glide.0, p.in_gain_db as f64);
        self.ride = fader_ride(p).map(|r| Ride {
            window: ms_to_span(r.window), approach: r.approach.map(ms_to_span), db: r.db, outgoing: r.outgoing,
        });
        self.trim_span = Span { start: frames(glide.0), end: frames(glide.1) };
        self.swap = p.bass_swap.map(|s| from(s.at_ms, s.len_ms));
        let cut = p.bass_swap.map_or(180.0, |s| s.cut_hz as f64);
        self.bass = self.swap.filter(|_| p.kind.beat_matched()).map(|swap| BassCorrelation::new(rate, cut, swap));
        let pickup = balance_pickup(p);
        let pad = balance_pad(p);
        self.balance = (p.kind.beat_matched() || pickup || pad).then(|| Balance::new(rate, (!pad).then_some(cut), pickup));
        let closed = if self.bass.is_some() { db_to_gain(SWAP_KILL_DB).sqrt().cbrt() } else { 0.5 };
        (self.low_shelf, self.hold_shelf) = (Shelf::at(rate, cut * closed), Shelf::at(rate, cut));
        self.highs_in = p.highs_in.filter(|h| h.db < 0.0).map(|h| {
            self.highs_shelf = Shelf::at(rate, h.hz as f64);
            (from(h.at_ms, h.len_ms), db_to_gain((h.db as f64).clamp(-30.0, 0.0)))
        });
        self.held_back = p.held_back.filter(|d| d.part == Part::Drums && d.db < 0.0 && d.at_ms > 0).zip(self.hold.as_mut()).map(|(d, hold)| {
            hold.restart(d.db.max(-60.0));
            let end = frames(d.at_ms as f64).min(len);
            let release = Span { start: end.saturating_sub(frames(DRUMS_IN_MS)), end };
            Holding { from: 0, read: 0, release }
        });
        // An incoming deck is filtered from where it comes in: heard whole before its sweep, it would thin as that starts.
        let (comes_in, entry) = (self.in_fade.start, frames(SWEEP_ENTRY_MS).max(1));
        let sweep = |s: crate::types::Sweep, low| SweepFilter::new(rate, window(s.start_ms, s.end_ms), s.from_hz as f64, s.to_hz as f64, low);
        self.high_pass = p.high_pass.map(|s| sweep(s, false));
        self.low_pass = p.low_pass.map(|s| sweep(s, true));
        self.in_high_pass = p.in_high_pass.map(|s| sweep(s, false).incoming(comes_in, len, entry));
        self.in_low_pass = p.in_low_pass.map(|s| sweep(s, true).incoming(comes_in, len, entry));
        self.sweep_entry = entry;
        self.duck_in = None;
        self.duck = duck(p).filter(|(_, d)| d.db < 0.0).map(|(from, d)| {
            // Match the separated passage's fade just before the first held word.
            if from > 0 {
                self.duck_in = Some(window(from - crate::apart::OUT_MS as i64, from));
            }
            let end = frames(d.until_ms as f64).min(len);
            let start = end.saturating_sub(frames(d.release_ms as f64));
            self.duck_coef = Coef::band_pass(rate, d.hz as f64, VOX_Q);
            (Span { start, end }, 1.0 - db_to_gain((d.db as f64).clamp(-30.0, 0.0)))
        });
        self.mid_dip = p.mid_dip.filter(|d| d.db < 0.0 && (d.outgoing || d.incoming)).map(|d| MidDip {
            span: window(d.window.start_ms, d.window.end_ms),
            depth: 1.0 - db_to_gain((d.db as f64).clamp(-30.0, 0.0)),
            coef: Coef::band_pass(rate, d.hz as f64, VOX_Q),
            decks: [d.outgoing, d.incoming],
        });
        // The incoming song plays on dry, so its bands are back in time for the shelves to settle.
        let back = |w: crate::types::Window| {
            let (s, by) = (window(w.start_ms, w.end_ms), len.saturating_sub(entry));
            Span { start: s.start.min(by), end: s.end.min(by) }
        };
        self.eq = [p.out_eq.and_then(|e| Equalizer::new(e, p.in_eq, false, |w| window(w.start_ms, w.end_ms))), p.in_eq.and_then(|e| Equalizer::new(e, p.out_eq, true, back))];
        let dips = |deck: usize| self.mid_dip.as_ref().is_some_and(|d| d.decks[deck]);
        let processed = [
            self.high_pass.is_some() || self.low_pass.is_some() || dips(0) || self.eq[0].is_some(),
            self.in_high_pass.is_some() || self.in_low_pass.is_some() || self.highs_in.is_some() || self.duck.is_some() || dips(1) || self.eq[1].is_some(),
        ];
        // Long, locked overlaps need a stable reference across drum hits.
        // On a short handoff the meter must still follow a fast filter move.
        let hold = p.kind.beat_matched() && p.duration_ms.saturating_sub(p.in_delay_ms) >= 4_000;
        self.meter = processed.contains(&true).then(|| Meter::new(rate, p.bass_swap.map(|_| cut), hold, processed));
        self.send_ramp = frames(SEND_RAMP_MS).max(1);
        self.echo = p.echo.and_then(|e| {
            let delay = self.echo_delay(e.delay_ms)?;
            // One isolated accent can travel across the stereo field.
            // Longer sends overlap their repeats and keep the original image.
            let send = e.send.map(|w| window(w.start_ms, w.end_ms));
            Some(EchoFx {
                bounce: self.ch == 2 && send.is_some_and(|s| s.end.saturating_sub(s.start) <= delay as u64),
                delay,
                feedback: (e.feedback as f64).clamp(0.0, 0.9),
                wet: db_to_gain((e.wet_db as f64).clamp(-24.0, 0.0)),
                send,
                duck: e.duck.filter(|d| d.db < 0.0).map(|d| (from(d.at_ms, d.len_ms), db_to_gain((d.db as f64).clamp(-48.0, 0.0)))),
                band: e.band.map(|b| (Coef::pass(rate, b.low_hz as f64, false), Coef::pass(rate, b.high_hz as f64, true))),
                tail: Span { start: len.saturating_sub(delay as u64), end: len },
            })
        });
        let combs = self.room.comb_frames;
        self.reverb = p.reverb.map(|r| {
            let decay = (r.decay_s as f64).clamp(0.1, 20.0);
            let feedback = combs.map(|n| 10f64.powf(-3.0 * n as f64 / (rate * decay)));
            // Jot: the one-pole whose loop gain at the highs falls 60 dB in their share of the decay.
            let cos_w = (2.0 * PI * HIGHS_HZ.min(rate * 0.45) / rate).cos();
            let damp = std::array::from_fn(|k| {
                let highs = 10f64.powf(-3.0 * combs[k] as f64 / (rate * decay * HIGHS_DECAY_SHARE));
                let r2 = (feedback[k] / highs).powi(2);
                let (a, b) = (r2 - 1.0, 2.0 * (r2 - cos_w));
                (b - (b * b - 4.0 * a * a).sqrt()) / (2.0 * a)
            });
            let turn = COMB_SWING_HZ.map(|hz| (2.0 * PI * hz * COMB_SWING_STEP as f64 / rate).sin_cos());
            let send = window(r.send.start_ms, r.send.end_ms);
            // A wash still follows its send. A fill can cover a later
            // pause on either deck and takes longer to release on a long ride.
            let wash = r.fill_break && p.kind == crate::types::TransitionKind::ReverbWash;
            let phrase = r.phrase_db.filter(|db| r.fill_break && (-55.0..=0.0).contains(db));
            let power = |db: f32| db_to_gain(db as f64).powi(2) * self.ch as f64;
            let landing = r.landing_db.filter(|db| (-55.0..=0.0).contains(db)).or(phrase);
            let hold = frames(r.freeze_ms.clamp(0, 3_000) as f64);
            let freeze_end = (!r.fill_break && hold > 0 && send.start < send.end && send.end + hold < len)
                .then_some(send.end + hold);
            let tail = if let Some(until) = freeze_end {
                Span { start: send.end + hold / 2, end: (until + frames(decay * 500.0)).min(len) }
            } else if phrase.is_some() || (!r.fill_break && p.room_tail_ms > 0) {
                // Give a reflection that crosses the handoff a longer
                // fade. The send still closes inside the overlap.
                let extra = frames(p.room_tail_ms.clamp(0, ROOM_TAIL_MS) as f64);
                let end = len.saturating_add(extra);
                let release = if extra > 0 { frames(450.0).min(extra) } else { frames(250.0).min(len / 5) };
                Span { start: end - release, end }
            } else if r.fill_break && !wash {
                let end = len.min(send.end.saturating_add(frames(4000.0)));
                // Give a quieter recording more room to settle at its
                // own level. Otherwise the wash can mask the start of
                // a rest and expose the rest of it all at once.
                let release = (end / 16).max(frames(self.gap_db * TRIM_GLIDE_MS_PER_DB));
                let release = release.clamp(frames(500.0), frames(2000.0));
                Span { start: end.saturating_sub(release.min(end / 4)), end }
            } else {
                Span { start: len.saturating_sub(frames(decay * 250.0)), end: len }
            };
            // If a wash can ring out completely before the handoff,
            // meet the quieter opening at the end of the accent.
            // A shorter blend needs the chord through the last beat.
            let rings_out = len.saturating_sub(send.end) > frames(decay * 1000.0);
            // Overlapping fades can leave both decks quiet. When the
            // incoming fader opens before the other starts to close,
            // a strong return can bring the outgoing voice back over it.
            let carry = !wash && (p.out_fade_start_ms < p.in_fade_end_ms || r.decay_s >= LONG_BREAK_DECAY_S);
            let settle_early = wash && rings_out && landing.zip(phrase).is_some_and(|(to, from)| to < from);
            ReverbFx {
                freeze_end,
                fill: r.fill_break.then(|| BreakFill {
                    phrase: phrase.map_or(0.0, power),
                    max_return: if carry { 12.0 } else { 8.0 },
                    landing: landing.map_or(0.0, power),
                    landing_frame: if settle_early { send.end } else { len },
                    ..BreakFill::new(rate)
                }),
                wash,
                send,
                tail,
                wet: db_to_gain((r.wet_db as f64).clamp(-30.0, 0.0)),
                input: feedback.map(|g| ((1.0 - g * g) / 8.0).sqrt()),
                feedback,
                damp,
                delay: combs.map(|n| n as f64),
                swing: COMB_SWING_MS * rate / 1000.0,
                turn: [turn.map(|(_, c)| c), turn.map(|(s, _)| s)],
                low_cut: Coef::pass(rate, r.low_cut_hz as f64, false),
            }
        });
        self.clear_audio();
    }

    /// Discard delayed audio and filter memory without resizing the prepared buffers.
    fn clear_audio(&mut self) {
        self.return_duck = (self.echo.is_some() || self.reverb.is_some()).then(|| ReturnDuck::new(self.rate));
        if let Some(e) = &self.echo {
            self.echo_buf[..e.delay * self.ch].fill(0.0);
            self.echo_pos = 0;
        }
        if self.reverb.is_some() {
            self.room.clear();
        }
        self.swap_state = [[[[0.0; 2]; MAX_CHANNELS]; 2]; 2];
        self.hold_state = [[[0.0; 2]; MAX_CHANNELS]; 2];
        self.highs_state = [[0.0; 2]; MAX_CHANNELS];
        self.duck_state = [[0.0; 2]; MAX_CHANNELS];
        self.dip_state = [[[0.0; 2]; MAX_CHANNELS]; 2];
        self.echo_band_state = [[[0.0; 2]; MAX_CHANNELS]; 2];
    }

    pub fn position(&self) -> u64 {
        self.pos
    }

    /// Starts the clock `frames` into the transition, as if it had played up to there. Filters start clean;
    /// a sweep already running fades in from here, a brake under way takes what is left of its time.
    pub fn seek(&mut self, frames: u64) {
        // The engine also seeks immediately after configure, when the
        // delay lines have just been cleared and no frame has played.
        if self.pos > 0 {
            self.clear_audio();
            if let Some(noise) = &mut self.noise { noise.clear(); }
            if let Some(fill) = self.reverb.as_mut().and_then(|r| r.fill.as_mut()) {
                *fill = BreakFill {
                    phrase: fill.phrase, max_return: fill.max_return, landing: fill.landing,
                    landing_frame: fill.landing_frame, replay_power: fill.replay_power, ..BreakFill::new(self.rate)
                };
            }
            if let Some(m) = &mut self.meter {
                *m = Meter { decks: m.decks, band: m.band, k: m.k, release: m.release, ..Meter::default() };
            }
            for eq in self.eq.iter_mut().flatten() {
                eq.state = [[[[0.0; 2]; MAX_CHANNELS]; 2]; 2];
            }
        }
        self.pos = frames.min(self.len);
        self.from_dry = None;
        self.fades = FadeRun::default();
        if let Some((h, hold)) = self.held_back.as_mut().zip(self.hold.as_mut()) {
            (h.from, h.read) = (self.pos, self.pos);
            hold.clear();
        }
        if let Some(b) = &mut self.balance {
            (b.state, b.power, b.held) = ([[[0.0; 2]; MAX_CHANNELS]; 2], [0.0; 2], [0.0; 2]);
        }
        if let Some(bass) = &mut self.bass {
            bass.energy.fill(0.0);
            bass.state = [[[0.0; 2]; MAX_CHANNELS]; 2];
        }
        let (rate, pos) = (self.rate, self.pos);
        for f in [&mut self.low_pass, &mut self.high_pass, &mut self.in_low_pass, &mut self.in_high_pass].into_iter().flatten() {
            f.state = [[0.0; 2]; MAX_CHANNELS];
            f.entry_from = pos.max(f.on_from);
            f.retune(rate, pos);
        }
        // Keep the original schedule for a rewind before either effect.
        self.capture_from = pos;
    }

    /// [`Mixer::seek`] where the outgoing song played alone until now: the output crosses from it into the mix as a
    /// sweep fades in, so neither deck steps to its level there.
    pub fn enter(&mut self, frames: u64) {
        self.seek(frames);
        // The first unmixed frame is entirely the incoming song.
        // Complete the crossfade even if only part of its ramp fits.
        let end = self.pos + self.sweep_entry.min(self.len - self.pos);
        self.from_dry = Some(Span { start: self.pos, end });
    }

    /// Both decks reach the mixer after ReplayGain. The quieter
    /// phrase may be on either one, so only attenuate the estimate.
    pub(crate) fn set_phrase_gain(&mut self, gain: f32) {
        if let Some(fill) = self.reverb.as_mut().and_then(|r| r.fill.as_mut()) {
            fill.replay_power = f64::from(gain.min(1.0)).powi(2);
        }
    }

    pub fn done(&self) -> bool {
        self.pos >= self.len
    }

    pub(crate) fn hold_delay(&self) -> usize {
        self.hold.as_deref().map_or(0, DrumHold::delay)
    }

    pub(crate) fn rescale_lookahead(&mut self, gain: f32) {
        if let Some(hold) = &mut self.hold {
            hold.rescale(gain);
        }
    }

    /// Extra incoming frames to supply after this block. Only drums held back need them.
    pub fn lookahead_frames(&self) -> usize {
        if self.held_back.is_some_and(|h| self.pos < h.release.end) { self.hold_delay() } else { 0 }
    }

    /// Mixes `inc` into `out` in place. Include [`Mixer::lookahead_frames`] beyond the output block
    /// without consuming them. At the end of the song the missing lookahead is silence.
    pub fn process<T: Sample>(&mut self, out: &mut [T], inc: &[T]) {
        self.mix_held(out, inc, T::FULL, T::to_f64, T::from_f64);
    }

    /// [`Mixer::process`] over little-endian PCM bytes.
    pub fn process_bytes(&mut self, out: &mut [u8], inc: &[u8], enc: Encoding) {
        match enc {
            Encoding::Pcm16 => self.process_le::<2>(out, inc, i16::FULL, |b| i16::from_le_bytes(b).to_f64(), |v| i16::from_f64(v).to_le_bytes()),
            Encoding::Float => self.process_le::<4>(out, inc, f32::FULL, |b| f32::from_le_bytes(b).to_f64(), |v| f32::from_f64(v).to_le_bytes()),
        }
    }

    fn process_le<const W: usize>(&mut self, out: &mut [u8], inc: &[u8], full: f64, load: impl Fn([u8; W]) -> f64, store: impl Fn(f64) -> [u8; W]) {
        self.mix_held(out.as_chunks_mut::<W>().0, inc.as_chunks::<W>().0, full, load, store);
    }

    /// [`Mixer::mix`] with the incoming song's drums held ([`HeldBack`](crate::types::HeldBack)): until they come in,
    /// the song goes through the hold a few frames at a time; from there it is mixed as it is.
    #[inline(always)]
    fn mix_held<S: Copy>(&mut self, out: &mut [S], inc: &[S], full: f64, load: impl Fn(S) -> f64, store: impl Fn(f64) -> S) {
        let (ch, mut at) = (self.ch, 0);
        let frames = (out.len() / ch).min(inc.len() / ch);
        if let Some((mut h, mut hold)) = self.held_back.filter(|h| self.pos < h.release.end && frames > 0).and_then(|h| Some((h, self.hold.take()?))) {
            let mut held = [0f64; HELD_RUN * MAX_CHANNELS];
            let delay = hold.delay() as u64;
            let mut input = inc.chunks_exact(ch).skip((h.read - self.pos) as usize);
            while h.read < self.pos + delay {
                let mut frame = [0f64; MAX_CHANNELS];
                if let Some(src) = input.next() {
                    frame.iter_mut().zip(src).for_each(|(y, &x)| *y = load(x));
                }
                hold.run(&mut frame[..ch]);
                h.read += 1;
            }
            while at < frames && self.pos < h.release.end {
                let n = (frames - at).min(HELD_RUN).min((h.release.end - self.pos) as usize);
                for (k, (frame, live)) in held.chunks_exact_mut(ch).zip(inc[at * ch..].chunks_exact(ch)).take(n).enumerate() {
                    match input.next() {
                        Some(src) => frame.iter_mut().zip(src).for_each(|(y, &x)| *y = load(x)),
                        None => frame.fill(0.0),
                    }
                    hold.run(frame);
                    let pos = self.pos + k as u64;
                    // The first hops have no history to go by, so the song itself covers them. The two signals share
                    // phase, so the weights must sum to one throughout.
                    let warm = (pos - h.from) as f64 / delay as f64;
                    if warm < 1.0 || pos >= h.release.start {
                        let dry = (1.0 - warm).max(h.release.progress(pos));
                        for (y, &x) in frame.iter_mut().zip(live) {
                            *y += dry * (load(x) - *y);
                        }
                    }
                }
                h.read += n as u64;
                self.mix(&mut out[at * ch..(at + n) * ch], &held[..n * ch], full, &load, |x| x, &store, &store);
                at += n;
            }
            (self.hold, self.held_back) = (Some(hold), Some(h));
        }
        self.mix(&mut out[at * ch..], &inc[at * ch..], full, &load, &load, |x| x, &store);
    }

    /// Mixes samples `inc` into `out` in place, each read with `load` or `load_inc` and written with `store`; past the
    /// transition `inc` is `pass`ed as it is.
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn mix<S: Copy, I: Copy>(&mut self, out: &mut [S], inc: &[I], full: f64, load: impl Fn(S) -> f64, load_inc: impl Fn(I) -> f64, pass: impl Fn(I) -> S, store: impl Fn(f64) -> S) {
        let ch = self.ch;
        let frames = (out.len() / ch).min(inc.len() / ch);
        if frames == 0 {
            return;
        }
        if self.pos >= self.len {
            for (o, &i) in out.iter_mut().zip(&inc[..frames * ch]) {
                *o = pass(i);
            }
            self.pos += frames as u64;
            return;
        }
        let per_full = 1.0 / full;
        // Sends, a brake, a roll and a dry entry go frame by frame.
        if ch == 2 && self.echo.is_none() && self.reverb.is_none() && self.brake.is_none() && self.roll.is_none() && self.from_dry.is_none() {
            let mut o = [[0.0f64; 2]; FADE_RUN as usize];
            let mut i = [[0.0f64; 2]; FADE_RUN as usize];
            let out_s = &mut out.as_chunks_mut::<2>().0[..frames];
            let inc_s = &inc.as_chunks::<2>().0[..frames];
            let mut at = 0;
            while at < frames {
                if self.pos >= self.len {
                    for (o, &i) in out_s[at..].iter_mut().zip(&inc_s[at..]) {
                        *o = i.map(&pass);
                    }
                    self.pos += (frames - at) as u64;
                    return;
                }
                if !(self.fades.start..self.fades.end).contains(&self.pos) {
                    self.fades = self.fade_run(self.pos);
                }
                let n = ((self.fades.end - self.pos) as usize).min(frames - at);
                for (k, (&fo, &fi)) in out_s[at..at + n].iter().zip(&inc_s[at..at + n]).enumerate() {
                    o[k] = [load(fo[0]), load(fo[1])];
                    i[k] = [load_inc(fi[0]), load_inc(fi[1])];
                }
                let p0 = self.pos;
                self.mix_stereo_run(&mut o[..n], &mut i[..n], per_full);
                if let Some(noise) = self.noise.as_mut() {
                    for (p, x) in (p0..noise.end()).zip(&mut o[..n]) {
                        noise.add(p, x);
                    }
                }
                for (fo, &v) in out_s[at..at + n].iter_mut().zip(&o[..n]) {
                    *fo = v.map(|x| store(limit(x, full, per_full)));
                }
                at += n;
            }
            return;
        }
        let (mut o, mut i) = ([0f64; MAX_CHANNELS], [0f64; MAX_CHANNELS]);
        for (fo, fi) in out.chunks_exact_mut(ch).zip(inc.chunks_exact(ch)) {
            for c in 0..ch {
                (o[c], i[c]) = (load(fo[c]), load_inc(fi[c]));
            }
            self.mix_frame(&mut o, &mut i, full, per_full);
            for c in 0..ch {
                fo[c] = store(o[c]);
            }
        }
    }

    /// Mixes a stereo run `o` (outgoing) and `i` (incoming) wholly inside the current `self.fades` run,
    /// leaving the mixed stereo frames in `o` and advancing `self.pos`. Sample for sample what [`Mixer::mix_frame`]
    /// makes of them, a stage at a time over the run: keep the two in one order.
    fn mix_stereo_run(&mut self, o: &mut [[f64; 2]], i: &mut [[f64; 2]], per_full: f64) {
        let p0 = self.pos;
        let n = o.len();
        self.pos += n as u64;
        let (rate, entry) = (self.rate, self.sweep_entry);
        for (deck, x) in [&*o, &*i].into_iter().enumerate() {
            let mut meter = self.meter.as_mut().filter(|m| m.decks[deck]);
            if let Some(b) = &mut self.balance {
                // Fed the same from the same start, one filter does for both.
                match meter.as_mut().filter(|m| m.band.is_some() && m.band == Some(b.high)) {
                    Some(m) => {
                        b.feed_run(deck, x, |energy| m.take(2 * deck, energy, 2.0, per_full));
                        continue;
                    }
                    None => b.feed_run(deck, x, |_| {}),
                }
            }
            if let Some(m) = meter {
                m.feed_run(2 * deck, x, per_full);
            }
        }
        for f in [&mut self.high_pass, &mut self.low_pass].into_iter().flatten() {
            f.run_stereo_run(rate, entry, p0, o);
        }
        for f in [&mut self.in_high_pass, &mut self.in_low_pass].into_iter().flatten() {
            f.run_stereo_run(rate, entry, p0, i);
        }
        let run = self.fades;
        let (from, to) = (run.from, run.to);
        if self.highs_in.is_some() {
            let mut s0 = [self.highs_state[0][0], self.highs_state[1][0]];
            let mut s1 = [self.highs_state[0][1], self.highs_state[1][1]];
            if from.highs_in == to.highs_in {
                let shelf = from.highs_in;
                for x in i.iter_mut() {
                    *x = shelf.run_stereo(&mut s0, &mut s1, *x);
                }
            } else {
                for (k, x) in i.iter_mut().enumerate() {
                    let t = run.t(p0 + k as u64);
                    let shelf = from.highs_in.lerp(&to.highs_in, t);
                    *x = shelf.run_stereo(&mut s0, &mut s1, *x);
                }
            }
            (self.highs_state[0], self.highs_state[1]) = ([s0[0], s1[0]], [s0[1], s1[1]]);
        }
        if self.duck.is_some() && (from.duck > 0.0 || to.duck > 0.0) {
            let coef = self.duck_coef;
            let mut s0 = [self.duck_state[0][0], self.duck_state[1][0]];
            let mut s1 = [self.duck_state[0][1], self.duck_state[1][1]];
            let duck0 = from.duck;
            let duck_d = to.duck - from.duck;
            for (k, x) in i.iter_mut().enumerate() {
                let t = run.t(p0 + k as u64);
                let duck = duck0 + duck_d * t;
                if duck > 0.0 {
                    let bp = coef.run_stereo(&mut s0, &mut s1, *x);
                    x[0] -= duck * bp[0];
                    x[1] -= duck * bp[1];
                }
            }
            (self.duck_state[0], self.duck_state[1]) = ([s0[0], s1[0]], [s0[1], s1[1]]);
        }
        if let Some(m) = self.mid_dip.as_ref().filter(|_| from.dip > 0.0 || to.dip > 0.0) {
            for ((x, state), _) in [&mut *o, &mut *i].into_iter().zip(&mut self.dip_state).zip(m.decks).filter(|(_, on)| *on) {
                let mut pair = Pair::of(state);
                for (k, x) in x.iter_mut().enumerate() {
                    let dip = from.dip + (to.dip - from.dip) * run.t(p0 + k as u64);
                    if dip > 0.0 {
                        let bp = pair.run(&m.coef, *x);
                        *x = [x[0] - dip * bp[0], x[1] - dip * bp[1]];
                    }
                }
                pair.keep(state);
            }
        }
        for (deck, x) in [&mut *o, &mut *i].into_iter().enumerate() {
            if let Some(eq) = &mut self.eq[deck] {
                eq.run_stereo_run(&from.knobs[deck], &to.knobs[deck], x, |k| run.t(p0 + k as u64));
            }
            if let Some(m) = self.meter.as_mut().filter(|m| m.decks[deck]) {
                m.feed_run(2 * deck + 1, x, per_full);
            }
        }
        if let Some(bass) = &mut self.bass {
            let start = bass.active.start.saturating_sub(p0) as usize;
            let end = bass.active.end.saturating_sub(p0) as usize;
            for (a, b) in o.iter().zip(i.iter()).take(end).skip(start) {
                bass.feed(a, b);
            }
        }
        let (out0, out_d) = (from.out, to.out - from.out);
        let (inc0, inc_d) = (from.inc, to.inc - from.inc);
        let (held0, held_d) = (from.held, to.held - from.held);
        if self.swap.is_some() {
            let mut so00 = [self.swap_state[0][0][0][0], self.swap_state[0][0][1][0]];
            let mut so01 = [self.swap_state[0][0][0][1], self.swap_state[0][0][1][1]];
            let mut so10 = [self.swap_state[0][1][0][0], self.swap_state[0][1][1][0]];
            let mut so11 = [self.swap_state[0][1][0][1], self.swap_state[0][1][1][1]];
            let mut ho0 = [self.hold_state[0][0][0], self.hold_state[0][1][0]];
            let mut ho1 = [self.hold_state[0][0][1], self.hold_state[0][1][1]];

            let mut si00 = [self.swap_state[1][0][0][0], self.swap_state[1][0][1][0]];
            let mut si01 = [self.swap_state[1][0][0][1], self.swap_state[1][0][1][1]];
            let mut si10 = [self.swap_state[1][1][0][0], self.swap_state[1][1][1][0]];
            let mut si11 = [self.swap_state[1][1][0][1], self.swap_state[1][1][1][1]];
            let mut hi0 = [self.hold_state[1][0][0], self.hold_state[1][1][0]];
            let mut hi1 = [self.hold_state[1][0][1], self.hold_state[1][1][1]];

            let steady_lo = from.low_out == to.low_out && from.low_in == to.low_in && from.shelf == to.shelf;
            if steady_lo {
                let (low_out, low_in, shelf) = (from.low_out, from.low_in, from.shelf);
                for (k, (fo, &fi)) in o.iter_mut().zip(i.iter()).enumerate() {
                    let t = run.t(p0 + k as u64);
                    let g_out = out0 + out_d * t;
                    let g_in = inc0 + inc_d * t;
                    let x = low_out.run_stereo(&mut so00, &mut so01, *fo);
                    let x = low_out.run_stereo(&mut so10, &mut so11, x);
                    let x = shelf.run_stereo(&mut ho0, &mut ho1, x);
                    let y = low_in.run_stereo(&mut si00, &mut si01, fi);
                    let y = low_in.run_stereo(&mut si10, &mut si11, y);
                    let y = shelf.run_stereo(&mut hi0, &mut hi1, y);
                    *fo = [x[0] * g_out + y[0] * g_in, x[1] * g_out + y[1] * g_in];
                }
            } else {
                for (k, (fo, &fi)) in o.iter_mut().zip(i.iter()).enumerate() {
                    let t = run.t(p0 + k as u64);
                    let g_out = out0 + out_d * t;
                    let g_in = inc0 + inc_d * t;
                    let low_out = from.low_out.lerp(&to.low_out, t);
                    let low_in = from.low_in.lerp(&to.low_in, t);
                    let shelf = from.shelf.lerp(&to.shelf, t);
                    let x = low_out.run_stereo(&mut so00, &mut so01, *fo);
                    let x = low_out.run_stereo(&mut so10, &mut so11, x);
                    let x = shelf.run_stereo(&mut ho0, &mut ho1, x);
                    let y = low_in.run_stereo(&mut si00, &mut si01, fi);
                    let y = low_in.run_stereo(&mut si10, &mut si11, y);
                    let y = shelf.run_stereo(&mut hi0, &mut hi1, y);
                    *fo = [x[0] * g_out + y[0] * g_in, x[1] * g_out + y[1] * g_in];
                }
            }
            (self.swap_state[0][0][0], self.swap_state[0][0][1]) = ([so00[0], so01[0]], [so00[1], so01[1]]);
            (self.swap_state[0][1][0], self.swap_state[0][1][1]) = ([so10[0], so11[0]], [so10[1], so11[1]]);
            (self.hold_state[0][0], self.hold_state[0][1]) = ([ho0[0], ho1[0]], [ho0[1], ho1[1]]);
            (self.swap_state[1][0][0], self.swap_state[1][0][1]) = ([si00[0], si01[0]], [si00[1], si01[1]]);
            (self.swap_state[1][1][0], self.swap_state[1][1][1]) = ([si10[0], si11[0]], [si10[1], si11[1]]);
            (self.hold_state[1][0], self.hold_state[1][1]) = ([hi0[0], hi1[0]], [hi0[1], hi1[1]]);
            return;
        }
        for (k, (fo, &fi)) in o.iter_mut().zip(i.iter()).enumerate() {
            let t = run.t(p0 + k as u64);
            let g_out = out0 + out_d * t;
            let g_in = inc0 + inc_d * t;
            let held = held0 + held_d * t;
            *fo = [(fo[0] * g_out + fi[0] * g_in) * held, (fo[1] * g_out + fi[1] * g_in) * held];
        }
    }

    /// One section of a deck's low shelf with `lows` of its lows heard, 0..1.
    fn swap_section(&self, lows: f64) -> Coef {
        let floor = db_to_gain(SWAP_KILL_DB);
        let gain = lows.max(floor).sqrt();
        // Where both decks share the bass, bring the low shelves up to meet
        // the high shelf. A fixed center leaves a hump just below the crossover.
        // A cube root moves the center one octave per 18 dB of cut per section,
        // from the crossover down to about 0.4 times it at full attenuation.
        let shelf = match &self.bass {
            Some(bass) if lows > floor && lows < 1.0 => Shelf::at(self.rate, bass.cut * gain.cbrt()),
            _ => self.low_shelf,
        };
        shelf.low(gain)
    }

    /// The fade gains at frame `p`, and how much what both decks play together is held down to one song's
    /// power: where both are up at once, two songs would otherwise play louder than either, each as far as its own
    /// processing leaves it heard. Lows a bass swap gives to one deck at a time are not held down.
    fn fades_at(&self, p: u64) -> Fades {
        let tail = self.out_tail.map(|(floor, s)| (floor, s.progress(p)));
        let (out, inc) = (out_level(self.curve, self.out_fade.progress(p), tail), opening(self.curve, self.in_fade.progress(p), self.opening));
        let (heard_out, heard_in) = self.meter.as_ref().map_or((1.0, 1.0), Meter::shares);
        let base = trims(self.gap_db, self.trim_span.progress(p));
        let (trim_out, trim_in) = self.ride.map_or(base, |r| r.trims(base, |span| span.progress(p)));
        let (loud_out, loud_in) = self.balance.as_ref().map_or((1.0, 1.0), |b| b.shares((trim_out, trim_in)));
        let held = 1.0 / songs_up((out * out * heard_out, loud_out), (inc * inc * heard_in, loud_in)).sqrt();
        // If a fader is down, the other deck keeps the bass.
        let swap = self.swap.map(|s| {
            let correlation = self.bass.as_ref().map_or(0.0, BassCorrelation::correlation);
            // Opposite polarities can cancel for most of a long swap. Move
            // through the null faster, keeping the center and both endpoints.
            // Never boost the null or flip either song's polarity.
            let mut swapped = raised_cos(s.progress(p));
            if correlation < -0.25 && swapped > 0.0 && swapped < 1.0 {
                let min_width = (0.045 * self.rate / (s.end - s.start) as f64).min(1.0);
                let width = 1.0 - (1.0 - min_width) * raised_cos(((-correlation - 0.25) / 0.55).min(1.0));
                let x = 2.0 * swapped - 1.0;
                swapped = 0.5 + 0.5 * x / (x * x + width * width * (1.0 - x * x)).sqrt();
            }
            let (own_out, own_in) = bass_shares(out, inc, swapped);
            let (lows_out, lows_in) = if self.bass.is_some() {
                // Power of the sum (Fink, Holters & Zölzer, DAFx 2016). Identical
                // kicks add at equal gain, independent bass lines at equal power.
                let (a, b) = (out * own_out, inc * own_in);
                let lows = (a * a + b * b + 2.0 * correlation.max(0.0) * a * b).sqrt();
                let k = if lows > 0.0 { (out + inc).min(1.0) / lows } else { 1.0 };
                (k * own_out, k * own_in)
            } else {
                let lows = out * out * own_out + inc * inc * own_in;
                // A dB ramp deliberately starts below the outgoing level.
                // Once the bass changes hands, restoring the old power
                // here would undo that cut on the incoming bass alone.
                let k = if lows > 0.0 && ramp_db(self.opening).is_none() {
                    ((out * out + inc * inc).min(1.0) / lows).sqrt()
                } else {
                    1.0
                };
                (k * own_out.sqrt(), k * own_in.sqrt())
            };
            (self.swap_section(lows_out), self.swap_section(lows_in), self.hold_shelf.high(held))
        });
        let (low_out, low_in, shelf) = swap.unwrap_or_default();
        let duck = match self.duck {
            Some((span, depth)) if p < span.end => {
                let attack = self.duck_in.map_or(1.0, |s| raised_cos(s.progress(p)));
                depth * attack * (1.0 - raised_cos(span.progress(p)))
            }
            _ => 0.0,
        };
        let dip = match &self.mid_dip {
            Some(d) if p > d.span.start && p < d.span.end => d.depth * (PI * d.span.progress(p)).sin(),
            _ => 0.0,
        };
        let tail = |s: Span| 1.0 - raised_cos(s.progress(p));
        let (echo_send, echo) = self.echo.as_ref().map_or((0.0, 0.0), |e| {
            let ducked = e.duck.map_or(1.0, |(s, floor)| 1.0 - (1.0 - floor) * raised_cos(s.progress(p)));
            (e.send.map_or(1.0, |s| window_gain(s, self.send_ramp, p)), tail(e.tail) * ducked)
        });
        let (verb_send, verb) = self.reverb.as_ref().map_or((0.0, 0.0), |r| {
            // Bring the held sound up behind the attack of the new kick.
            let bloom = if r.freeze_end.is_some() { (p.saturating_sub(r.send.end) as f64 / (self.rate * 0.3)).min(1.0) } else { 0.0 };
            (window_gain(r.send, self.send_ramp, p), tail(r.tail) * (1.0 + 0.55 * bloom))
        });
        let mut carry_ceiling = 0.0;
        let mut arrival = 0.0;
        if let Some(f) = self.reverb.as_ref().and_then(|r| r.fill.as_ref()).filter(|f| f.phrase > 0.0) {
            // Approach the landing at 6 dB per second in either direction.
            let left_s = f.landing_frame.saturating_sub(p) as f64 / self.rate;
            let ratio = (2.0 * left_s.min(12.0)).exp2();
            carry_ceiling = f.landing * ratio;
            if self.reverb.as_ref().is_some_and(|r| r.tail.end > self.len) {
                arrival = 0.50 * f.landing / ratio;
            } else if f.landing > 8.0 * f.phrase {
                arrival = (0.4 * f.landing / ratio).min(5.0 * f.phrase);
            }
        }
        // A seek past the captured beat bypasses the roll and its cut.
        let pickup = self.roll.filter(|r| r.solo_finish && self.capture_from <= r.start)
            .map_or(1.0, |r| r.incoming_gain(p as f64, self.rate));
        Fades {
            out: out * self.out_gain * db_to_gain(trim_out),
            inc: incoming(self.opening, p as f64 * 1000.0 / self.rate, self.in_fade.start as f64 * 1000.0 / self.rate, inc, trim_in) * pickup,
            held,
            low_out,
            low_in,
            shelf,
            highs_in: self.highs_in.map_or_else(Coef::default, |(span, floor)| self.highs_shelf.high(floor + (1.0 - floor) * raised_cos(span.progress(p)))),
            duck,
            dip,
            knobs: [0, 1].map(|deck| self.eq[deck].as_ref().map_or_else(Knobs::default, |e| e.knobs(self.rate, p))),
            echo_send,
            echo,
            verb_send,
            verb,
            carry_ceiling,
            arrival,
        }
    }

    /// The run from frame `p` (inside the transition): up to [`FADE_RUN`] frames, ending at the next fade
    /// start or end. A fade with no length steps from its start to the frame after, so that is an end too.
    fn fade_run(&self, p: u64) -> FadeRun {
        let (o, i) = (self.out_fade, self.in_fade);
        let (s, d) = (self.swap.unwrap_or_default(), self.duck.map_or_else(Span::default, |d| d.0));
        let di = self.duck_in.unwrap_or_default();
        let h = self.highs_in.map_or_else(Span::default, |h| h.0);
        let m = self.mid_dip.as_ref().map_or_else(Span::default, |d| d.span);
        let none = Span::default();
        let (es, et, ed) = self.echo.as_ref().map_or((None, none, none), |e| (e.send, e.tail, e.duck.map_or(none, |d| d.0)));
        let (rs, rt) = self.reverb.as_ref().map_or((None, none), |r| (Some(r.send), r.tail));
        let ramp = self.send_ramp;
        let ramps = |w: Option<Span>| w.map_or([0; 4], |w| [w.start, w.start + ramp, w.end.saturating_sub(ramp), w.end]);
        let ride = self.ride.map_or(none, |r| r.window);
        let approach = self.ride.and_then(|r| r.approach).unwrap_or_default();
        let bends = [
            o.start, o.start + 1, o.end, i.start, i.start + 1, i.end, self.trim_span.start, ride.start, ride.end, approach.start, approach.end,
            s.start, s.end, di.start, di.end, d.start, d.end, h.start, h.end, m.start, m.end, et.start, et.end, ed.start, ed.end, rt.start, rt.end,
        ];
        let bands = self.eq.iter().flatten().flat_map(|e| e.bands.iter().flatten()).flat_map(|(s, _)| [s.start, s.end]);
        let end = bends.into_iter().chain(ramps(es)).chain(ramps(rs)).chain(bands).filter(|&b| b > p).fold((p + FADE_RUN).min(self.len), u64::min);
        // Interpolate to the latest measurement over one run. Stepping straight
        // to it at a run boundary can click on a sharp attack.
        let last = self.fades;
        let from = if last.end == p && last.start < p { last.to } else { self.fades_at(p) };
        FadeRun { start: p, end, from, to: self.fades_at(end) }
    }

    /// Frame `k` of a `len`-frame brake on the outgoing deck: the frame is kept while the read can reach it, and what
    /// plays is the outgoing audio where a read slowing as `(1 - t)^1.8` has reached (its integral), between frames;
    /// nothing after it.
    #[inline]
    fn brake_frame(&mut self, k: u64, len: u64, o: &mut [f64; MAX_CHANNELS]) {
        let ch = self.ch;
        if k >= len {
            o[..ch].fill(0.0);
            return;
        }
        if (k as usize) < brake_kept(len) {
            let kept = k as usize * ch;
            self.brake_buf[kept..kept + ch].copy_from_slice(&o[..ch]);
        }
        let x = brake_read(k as f64, len as f64);
        let (j, f) = (x.floor() as usize, x - x.floor());
        let next = (j + 1).min(k as usize);
        for (c, v) in o[..ch].iter_mut().enumerate() {
            *v = self.brake_buf[j * ch + c] * (1.0 - f) + self.brake_buf[next * ch + c] * f;
        }
    }

    /// Frame `p` of a roll: its deck's beat is kept as it plays and then goes round ([`Chop::read`]).
    #[inline]
    fn roll_frame(&mut self, r: Chop, p: u64, o: &mut [f64; MAX_CHANNELS]) {
        let ch = self.ch;
        let at = p - r.start;
        if at < r.beat {
            let kept = at as usize * ch;
            self.roll_buf[kept..kept + ch].copy_from_slice(&o[..ch]);
        }
        let edge = CHOP_EDGE_MS * self.rate / 1000.0;
        let (k, gain) = r.read(p, edge);
        // Where this deck plays on, cross back to its live samples
        // during the last slice's release. Keep the whole downbeat.
        let resume = (r.incoming || r.end != self.out_fade.start) && ((r.end - p) as f64) < edge;
        let live = if resume { 1.0 - gain } else { 0.0 };
        for (c, v) in o[..ch].iter_mut().enumerate() {
            *v = self.roll_buf[k * ch + c] * gain + *v * live;
        }
    }

    /// Mixes one frame: outgoing `o` and incoming `i` in, the mix out in `o`, rounded off under `full` scale
    /// ([`limit`]; `per_full` is one over it): two loud songs at once sum past it.
    #[inline]
    fn mix_frame(&mut self, o: &mut [f64; MAX_CHANNELS], i: &mut [f64; MAX_CHANNELS], full: f64, per_full: f64) {
        let (ch, p) = (self.ch, self.pos);
        self.pos += 1;
        if p >= self.len {
            o[..ch].copy_from_slice(&i[..ch]);
            return;
        }
        if !(self.fades.start..self.fades.end).contains(&p) {
            self.fades = self.fade_run(p);
        }
        let dry = self.from_dry.filter(|s| p < s.end).map(|s| (raised_cos(s.progress(p)), *o));
        if let Some((start, len)) = self.brake.filter(|(start, _)| p >= *start) {
            let from = start.max(self.capture_from);
            self.brake_frame(p - from, len.saturating_sub(from - start), o);
        }
        // A seek into a roll skipped the beat we would have captured.
        if let Some(r) = self.roll.filter(|r| p >= r.start && self.capture_from <= r.start) {
            if p < r.end {
                self.roll_frame(r, p, if r.incoming { &mut *i } else { &mut *o });
            } else if !r.incoming && r.end == self.out_fade.start && p < self.out_fade.end {
                // The last eighth already faded to silence. Don't bring
                // the untouched beat back under the landing's short fade.
                o[..ch].fill(0.0);
            }
        }
        let t = self.fades.t(p);
        let (g_out, g_in, held) = (self.fades.get(t, |f| f.out), self.fades.get(t, |f| f.inc), self.fades.get(t, |f| f.held));
        if let Some(m) = self.meter.as_mut() {
            m.feed(0, &o[..ch], per_full);
            m.feed(2, &i[..ch], per_full);
        }
        // As they come: what the filters leave of each is the meter's to say.
        if let Some(b) = &mut self.balance {
            b.feed(0, &o[..ch]);
            b.feed(1, &i[..ch]);
        }
        let (rate, entry) = (self.rate, self.sweep_entry);
        for f in [&mut self.high_pass, &mut self.low_pass].into_iter().flatten() {
            f.apply(rate, entry, p, &mut o[..ch]);
        }
        for f in [&mut self.in_high_pass, &mut self.in_low_pass].into_iter().flatten() {
            f.apply(rate, entry, p, &mut i[..ch]);
        }
        // Run on to the end once the highs are back: the shelf then passes its input, and its state settles.
        if self.highs_in.is_some() {
            let shelf = self.fades.from.highs_in.lerp(&self.fades.to.highs_in, t);
            for (x, s) in i[..ch].iter_mut().zip(&mut self.highs_state) {
                *x = shelf.run(s, *x);
            }
        }
        let duck = if self.duck.is_some() { self.fades.get(t, |f| f.duck) } else { 0.0 };
        if duck > 0.0 {
            for (x, s) in i[..ch].iter_mut().zip(&mut self.duck_state) {
                *x -= duck * self.duck_coef.run(s, *x);
            }
        }
        if let Some(m) = &self.mid_dip {
            let dip = self.fades.get(t, |f| f.dip);
            if dip > 0.0 {
                for ((deck, x), state) in [&mut *o, &mut *i].into_iter().enumerate().zip(&mut self.dip_state) {
                    if m.decks[deck] {
                        for (x, s) in x[..ch].iter_mut().zip(state) {
                            *x -= dip * m.coef.run(s, *x);
                        }
                    }
                }
            }
        }
        for (deck, x) in [&mut *o, &mut *i].into_iter().enumerate() {
            if let Some(eq) = &mut self.eq[deck] {
                eq.apply(&self.fades.from.knobs[deck].lerp(&self.fades.to.knobs[deck], t), &mut x[..ch]);
            }
        }
        if let Some(m) = self.meter.as_mut() {
            m.feed(1, &o[..ch], per_full);
            m.feed(3, &i[..ch], per_full);
        }
        if let Some(bass) = self.bass.as_mut().filter(|b| (b.active.start..b.active.end).contains(&p)) {
            bass.feed(&o[..ch], &i[..ch]);
        }
        // The lows go to one deck at a time, so only the highs are held to one song's power, by a shelf
        // that is no filter at all once nothing is held.
        let swap = self.swap.map(|_| (self.fades.from.low_out.lerp(&self.fades.to.low_out, t), self.fades.from.low_in.lerp(&self.fades.to.low_in, t), self.fades.from.shelf.lerp(&self.fades.to.shelf, t)));
        // The outgoing deck after its fader, before summing the dry mix.
        let mut sent = [0f64; MAX_CHANNELS];
        for c in 0..ch {
            let (x, y) = (o[c], i[c]);
            o[c] = match swap {
                Some((low_out, low_in, shelf)) => {
                    let (s, h) = (&mut self.swap_state, &mut self.hold_state);
                    sent[c] = shelf.run(&mut h[0][c], low_out.run2(&mut s[0], c, x)) * g_out;
                    sent[c] + shelf.run(&mut h[1][c], low_in.run2(&mut s[1], c, y)) * g_in
                }
                None => {
                    sent[c] = x * g_out * held;
                    (x * g_out + y * g_in) * held
                }
            };
        }
        #[cfg(any(test, feature = "synth"))]
        let incoming = o[0] - sent[0];
        let return_gain = self.return_duck.as_mut().map_or(1.0, |d| d.gain(&sent[..ch], &o[..ch]));
        // Until the send opens the delay line holds silence, so it need not run.
        if let Some(e) = self.echo.as_ref().filter(|e| p >= e.send.map_or(0, |s| s.start)) {
            let (send, level) = (self.fades.get(t, |f| f.echo_send), self.fades.get(t, |f| f.echo) * e.wet * return_gain);
            let line = &mut self.echo_buf[self.echo_pos * ch..(self.echo_pos + 1) * ch];
            if e.bounce {
                // Bias the first tap left, then swap only the feedback.
                // Both operations keep L + R, including on a mono speaker.
                let mid = 0.5 * (sent[0] + sent[1]);
                sent[0] = 0.5 * sent[0] + mid;
                sent[1] *= 0.5;
                o[0] += line[0] * level;
                o[1] += line[1] * level;
                line.swap(0, 1);
            }
            for (c, (fed, x)) in line.iter_mut().zip(&mut o[..ch]).enumerate() {
                let rep = *fed;
                *fed = sent[c] * send + rep * e.feedback;
                if let Some((hp, lp)) = &e.band {
                    let [high, low] = &mut self.echo_band_state;
                    *fed = lp.run(&mut low[c], hp.run(&mut high[c], *fed));
                }
                if !e.bounce {
                    *x += rep * level;
                }
            }
            self.echo_pos = (self.echo_pos + 1) % e.delay;
        }
        if let Some(r) = self.reverb.as_mut().filter(|r| (r.wash || p >= r.send.start) && p < r.tail.end) {
            let send = self.fades.get(t, |f| f.verb_send);
            // Prime a wash from the start so the room has something
            // to return if the music stops before its planned accent.
            let source = if r.fill.is_some() { &o[..ch] } else { &sent[..ch] };
            let input = source.iter().sum::<f64>() / ch as f64;
            let held = r.freeze_end.map_or(0.0, |end| window_gain(Span { start: r.send.end, end }, self.send_ramp, p));
            let (l, rr) = self.room.run(r, if r.wash { input } else { input * send }, held);
            let gain = match (&mut r.fill, &self.return_duck) {
                (Some(fill), Some(d)) => {
                    let wet = l * l * ch.div_ceil(2) as f64 + rr * rr * (ch / 2) as f64;
                    let ceiling = self.fades.get(t, |f| f.carry_ceiling);
                    let arrival = self.fades.get(t, |f| f.arrival);
                    let support = fill.gain(d.outgoing + d.incoming, wet, full, ceiling, arrival);
                    if r.wash { support.max(r.wet * return_gain * send) } else { support * r.wet }
                }
                _ => return_gain * r.wet,
            };
            let level = self.fades.get(t, |f| f.verb) * gain;
            for (c, x) in o[..ch].iter_mut().enumerate() {
                *x += level * if c % 2 == 0 { l } else { rr };
            }
        }
        if let Some(noise) = self.noise.as_mut().filter(|n| p < n.end()) {
            noise.add(p, &mut o[..ch]);
        }
        if let Some((w, dry)) = dry {
            for (x, d) in o[..ch].iter_mut().zip(dry) {
                *x = d + (*x - d) * w;
            }
        }
        #[cfg(any(test, feature = "synth"))]
        let sum = o[0];
        for x in &mut o[..ch] {
            *x = limit(*x, full, per_full);
        }
        #[cfg(any(test, feature = "synth"))]
        if let Some(sample) = self.incoming_tap.at(p).filter(|_| ch == 1) {
            // A dry start blends from A alone. Share the limiter gain between both contributions.
            let gain = if sum == 0.0 { 1.0 } else { o[0] / sum };
            *sample = (incoming * dry.map_or(1.0, |(w, _)| w) * gain) as f32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Band, BassSwap, Duck, Echo, HeldBack, MidDip, Reverb, Sweep, Tail, TransitionKind, Window};
    use rustfft::FftPlanner;
    use rustfft::num_complex::Complex32;
    use std::f64::consts::SQRT_2;

    const RATE: f64 = 48000.0;

    fn plan() -> TransitionPlan {
        TransitionPlan {
            kind: TransitionKind::EqualPowerFade,
            out_start_ms: 0,
            in_start_ms: 0,
            duration_ms: 1000,
            tempo_ratio: 1.0,
            tempo_ramp_beats: 0,
            tempo_ramp_ms: 0,
            keep_pitch: true,
            fade_curve: FadeCurve::EqualPower,
            out_fade_start_ms: 0,
            out_fade_end_ms: 1000,
            in_fade_start_ms: 0,
            in_fade_end_ms: 1000,
            out_tail: None,
            out_gain_db: 0.0,
            in_gain_db: 0.0,
            opening: None,
            room_tail_ms: 0,
            fader_ride: None,
            bass_swap: None,
            highs_in: None,
            held_back: None,
            low_pass: None,
            high_pass: None,
            echo: None,
            out_loop: None,
            vocal_duck: None,
            in_loop: None,
            loop_pickup: None,
            bend: None,
            in_low_pass: None,
            in_high_pass: None,
            mid_dip: None,
            out_eq: None,
            in_eq: None,
            noise: None,
            reverb: None,
            in_delay_ms: 0,
            out_glide: None,
            brake: None,
            roll: None,
            in_key: None,
            in_rates: Vec::new(),
            out_rates: Vec::new(),
            takeover_ms: None,
            out_unsung_from_ms: None,
            reason: String::new(),
        }
    }

    fn sine(freq: f64, frames: usize) -> Vec<f32> {
        (0..frames).map(|i| (0.5 * (2.0 * PI * freq * i as f64 / RATE).sin()) as f32).collect()
    }

    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt()
    }

    /// `out` and `inc` mixed by a fresh mono mixer configured with `p`.
    fn mix(p: &TransitionPlan, out: &[f32], inc: &[f32]) -> Vec<f32> {
        let mut m = Mixer::new(RATE as u32, 1);
        m.configure(p);
        let mut y = out.to_vec();
        m.process(&mut y, inc);
        y
    }

    #[test]
    fn coincident_attacks_keep_their_shape_in_pcm16() {
        // The two records can sum to twice full scale. A limiter that
        // rounds the entire crest to one sample value clips the attack.
        let pcm = |x: f64| i16::from_f64(limit(x * i16::FULL, i16::FULL, 1.0 / i16::FULL));
        for sign in [1.0, -1.0] {
            let peaks = [1.4, 1.6, 1.8, 2.0].map(|x| pcm(sign * x).unsigned_abs());
            assert!(peaks.windows(2).all(|p| p[0] < p[1]) && peaks[3] < 32_767, "{peaks:?}");
        }
    }

    /// Two loud songs in phase, both up at the middle of a fade: their sum is rounded off under full scale, in either
    /// sample format, not past it (where a float output clips hard and 16-bit samples flatten).
    #[test]
    fn a_loud_mix_stays_under_full_scale() {
        let tone = sine(220.0, 72000);
        let top = tone.iter().fold(0f32, |m, x| m.max(x.abs()));
        let loud: Vec<f32> = tone.iter().map(|v| v / top * 0.9).collect();
        let y = mix(&plan(), &loud, &loud);
        let peak = y.iter().fold(0f32, |m, v| m.max(v.abs()));
        assert!(peak <= 1.0 && peak > 0.95, "peaks at {peak:.3}");
        let mut m = Mixer::new(RATE as u32, 1);
        m.configure(&plan());
        let (mut out, inc): (Vec<i16>, Vec<i16>) = (loud.iter().map(|v| (v * 32767.0) as i16).collect(), loud.iter().map(|v| (v * 32767.0) as i16).collect());
        m.process(&mut out, &inc);
        assert!(!out.iter().any(|v| *v == i16::MAX || *v == i16::MIN), "16-bit samples flattened at full scale");
    }

    #[test]
    fn fade_curves() {
        let (a, b) = (sine(440.0, 72000), sine(1234.5, 72000));
        let y = mix(&plan(), &a, &b);
        let r = rms(&a);
        for (n, e) in y[..48000].chunks(480).map(rms).enumerate() {
            assert!((e / r - 1.0).abs() < 0.08, "slice {n}: {e} vs {r}");
        }
        assert_eq!(&y[48000..], &b[48000..], "after the fade it is the incoming track, bit for bit");
        assert!(y[..10].iter().zip(&a).all(|(y, a)| (y - a).abs() < 1e-3), "starts on the outgoing track");

        // Sine squared sums one signal to itself.
        let mut p = plan();
        p.fade_curve = FadeCurve::SineSquared;
        let mut m = Mixer::new(RATE as u32, 2);
        m.configure(&p);
        let a: Vec<f32> = sine(440.0, 48000).iter().flat_map(|v| [*v, *v]).collect();
        let mut y = a.clone();
        m.process(&mut y, &a);
        assert!(y.iter().zip(&a).all(|(u, v)| (u - v).abs() < 1e-5));

        // Crossover is where incoming gets louder.
        let mut p = plan();
        assert_eq!(crossover_ms(&p), 500);
        p.in_gain_db = -6.0;
        let trimmed = crossover_ms(&p);
        assert!(trimmed > 550 && trimmed < 1000, "{trimmed}");
        p.in_gain_db = 0.0;
        (p.in_fade_start_ms, p.in_fade_end_ms) = (500, 1000);
        let late = crossover_ms(&p);
        assert!(late > 600 && late < 1000, "{late}");
        p.duration_ms = 0;
        assert_eq!(crossover_ms(&p), 0);
    }

    /// A tail: the fade ends at its floor, the outgoing song held there and drawn down from it to nothing by the
    /// tail's end, silent after it; without room after the fade, the fade goes to nothing.
    #[test]
    fn an_outgoing_tail_falls_from_its_floor() {
        let mut p = plan();
        (p.duration_ms, p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (2000, 0, 500, 0, 500);
        p.out_tail = Some(Tail { db: -12.0, end_ms: 1_500 });
        let (halves, zeros) = (vec![0.5f32; 96_000], vec![0f32; 96_000]);
        let y = mix(&p, &halves, &zeros);
        let gain_at = |ms: usize| rms(&y[ms * 48 - 240..ms * 48 + 240]) / 0.5;
        let floor = 10f64.powf(-12.0 / 20.0);
        for (ms, want) in [(500, floor), (1000, floor / 4.0), (1490, 0.0), (1750, 0.0)] {
            assert!((gain_at(ms) - want).abs() < 0.02, "{ms} ms: {:.3} against {want:.3}", gain_at(ms));
        }
        let mut short = p.clone();
        short.squeeze(1000);
        let cut = mix(&short, &halves, &zeros);
        assert!(rms(&cut[750 * 48..1000 * 48]) < 0.001, "a squeezed tail kept playing past its end");
        p.out_fade_end_ms = 2000;
        let y = mix(&p, &halves, &zeros);
        assert!(rms(&y[95_000..95_900]) < 0.01, "a fade to the end goes to nothing");
    }

    /// Both decks follow an equal-power fade even when it starts between runs.
    /// A zero-length fade switches decks on the frame after its start.
    #[test]
    fn fade_runs_follow_curves() {
        for (start_ms, end_ms) in [(7, 17), (10, 10)] {
            let mut p = plan();
            p.duration_ms = 30;
            (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (start_ms, end_ms, start_ms, end_ms);
            // Isolate each deck below the limiter and compare to a quarter circle.
            let (halves, zeros) = (vec![0.5f32; 1440], vec![0f32; 1440]);
            let out = mix(&p, &halves, &zeros);
            let inc = mix(&p, &zeros, &halves);
            assert_eq!((out.len(), inc.len()), (1440, 1440));
            let (start, end) = (start_ms as usize * 48, end_ms as usize * 48);
            for (k, (&a, &b)) in out.iter().zip(&inc).enumerate() {
                if k <= start {
                    assert_eq!((a, b), (0.5, 0.0), "before {start_ms}-{end_ms} ms at frame {k}");
                } else if k >= end {
                    assert_eq!((a, b), (0.0, 0.5), "after {start_ms}-{end_ms} ms at frame {k}");
                } else {
                    let angle = std::f64::consts::FRAC_PI_2 * (k - start) as f64 / (end - start) as f64;
                    assert!((2.0 * f64::from(a) - angle.cos()).abs() < 1.5e-3, "outgoing at frame {k}: {a}");
                    assert!((2.0 * f64::from(b) - angle.sin()).abs() < 1.5e-3, "incoming at frame {k}: {b}");
                }
            }
        }
    }

    #[test]
    fn bytes_mix_like_samples() {
        let (a, b): (Vec<i16>, Vec<i16>) = ((0..9600).map(|i| (i * 7) as i16).collect(), (0..9600).map(|i| -(i * 3) as i16).collect());
        let mut m = Mixer::new(RATE as u32, 2);
        m.configure(&plan());
        let mut y = a.clone();
        m.process(&mut y, &b);
        let mut bytes: Vec<u8> = a.iter().flat_map(|v| v.to_le_bytes()).collect();
        let inc: Vec<u8> = b.iter().flat_map(|v| v.to_le_bytes()).collect();
        m.configure(&plan());
        m.process_bytes(&mut bytes, &inc, Encoding::Pcm16);
        assert_eq!(bytes, y.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
    }

    /// A section is the transposed direct form II step as written: the 1e-20 its first step leaves in the
    /// state survives the cancelling one after.
    #[test]
    fn sections_round_as_written() {
        let f = Coef { b0: 1.0, b1: 0.5, b2: 1.0, a1: 0.5, a2: 0.0 };
        let (mut s, mut left, mut right) = ([0.0; 2], [0.0; 2], [0.0; 2]);
        let mut y = [0.0; 3];
        for (y, x) in y.iter_mut().zip([1e-20, 1.0, 0.0]) {
            *y = f.run(&mut s, x);
            assert_eq!(f.run_stereo(&mut left, &mut right, [x, -x]), [*y, -*y]);
        }
        assert_eq!(y, [1e-20, 1.0, 1e-20]);
    }

    /// A run's gains are its ends' interpolated at `(p - start) / (end - start)`, as divided: 16-bit
    /// samples land on the same side of a half. 2 ms at 44.1 kHz from silence into 132, with buffers split
    /// around the last run's start and end and an odd sample left over.
    #[test]
    fn fade_runs_round_as_divided() {
        let mut p = plan();
        p.fade_curve = FadeCurve::Linear;
        p.duration_ms = 2;
        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (0, 2, 0, 2);
        let mut m = Mixer::new(44100, 2);
        let mut reference = None;
        for splits in [&[88][..], &[64, 1, 22, 1], &[65, 23], &[87, 1]] {
            m.configure(&p);
            let mut got: Vec<i16> = Vec::new();
            for &n in splits {
                let mut out = vec![0i16; n * 2 + 1];
                let mut inc = vec![132i16; n * 2 + 1];
                inc[n * 2] = 7;
                m.process(&mut out, &inc);
                assert_eq!(out[n * 2], 0, "the odd sample is left alone");
                got.extend(&out[..n * 2]);
            }
            // The ideal ramp rises 1.5 units per frame. Either neighbor is within
            // half a unit at a tie, but frame 83 catches division replaced by a reciprocal.
            assert_eq!(got.len(), 88 * 2);
            for (k, &[left, right]) in got.as_chunks::<2>().0.iter().enumerate() {
                assert_eq!(left, right);
                assert!((2 * i32::from(left) - 3 * k as i32).abs() <= 1, "frame {k}: {left}");
            }
            assert_eq!(got[83 * 2], 125, "124.5 rounds up");
            assert_eq!(&got, reference.get_or_insert_with(|| got.clone()), "splits {splits:?}");
            m.configure(&p);
            let mut bytes = Vec::new();
            for &n in splits {
                let mut out = vec![0u8; n * 4];
                m.process_bytes(&mut out, &132i16.to_le_bytes().repeat(n * 2), Encoding::Pcm16);
                bytes.extend(out);
            }
            assert_eq!(bytes, got.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>(), "PCM bytes, splits {splits:?}");
        }
    }

    /// Mixing at full precision, to compare paths to the bit.
    impl Sample for f64 {
        const FULL: f64 = 1.0;
        fn to_f64(self) -> f64 {
            self
        }
        fn from_f64(v: f64) -> Self {
            v
        }
    }

    /// The stereo mixer is the frame-by-frame one, sample for sample, with every effect: fades, echo,
    /// sweeps, vocal duck, highs coming in and bass swaps; in full precision and 16-bit, over buffers split
    /// around runs, and after a seek into a sweep.
    #[test]
    fn stereo_mix_is_frame_by_frame() {
        let mut plans = Vec::new();
        let mut p = plan();
        p.duration_ms = 600;
        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (50, 450, 100, 550);
        p.out_gain_db = -2.0;
        p.in_gain_db = 3.0;
        plans.push(p.clone());
        let mut echo = p.clone();
        echo.echo = Some(Echo { delay_ms: 37, feedback: 0.45, wet_db: -7.0, send: None, band: None, duck: None });
        echo.vocal_duck = Some(VocalDuck { until_ms: 400, release_ms: 150, db: -12.0, hz: 1000.0 });
        plans.push(echo);
        let mut sweeps = p.clone();
        sweeps.low_pass = Some(Sweep { start_ms: 120, end_ms: 480, from_hz: 18000.0, to_hz: 300.0 });
        sweeps.high_pass = Some(Sweep { start_ms: 60, end_ms: 300, from_hz: 30.0, to_hz: 900.0 });
        sweeps.highs_in = Some(crate::types::HighsIn { at_ms: 200, len_ms: 150, db: -15.0, hz: 3000.0 });
        let hand = |start_ms, end_ms| Some(crate::types::BandMove { window: Window { start_ms, end_ms }, db: -40.0 });
        sweeps.noise = Some(crate::types::NoiseSweep { window: Window { start_ms: 90, end_ms: 500 }, from_hz: 400.0, to_hz: 9000.0, db: -14.0 });
        sweeps.out_eq = Some(crate::types::DeckEq { low: hand(100, 130), mid: hand(200, 450), high: None });
        sweeps.in_eq = Some(crate::types::DeckEq { low: hand(100, 300), mid: None, high: hand(200, 600) });
        plans.push(sweeps);
        for matched in [false, true] {
            let mut swap = p.clone();
            swap.kind = if matched { TransitionKind::BeatMatched } else { TransitionKind::EqualPowerFade };
            swap.bass_swap = Some(crate::types::BassSwap { at_ms: 250, len_ms: 90, cut_hz: 200.0 });
            swap.vocal_duck = Some(VocalDuck { until_ms: 300, release_ms: 100, db: -9.0, hz: 1200.0 });
            plans.push(swap.clone());
            swap.vocal_duck = None;
            swap.high_pass = Some(Sweep { start_ms: 60, end_ms: 300, from_hz: 30.0, to_hz: 900.0 });
            swap.mid_dip = Some(MidDip { window: Window { start_ms: 80, end_ms: 400 }, db: -6.0, hz: 900.0, outgoing: true, incoming: false });
            plans.push(swap);
        }
        let frames = 30000;
        let wave = |f: f64, k: usize| 0.6 * (2.0 * PI * f * k as f64 / 44100.0).sin();
        let out: Vec<f64> = (0..frames).flat_map(|k| [wave(220.0, k), wave(3300.0, k)]).collect();
        let inc: Vec<f64> = (0..frames).flat_map(|k| [wave(55.0, k) + wave(1000.0, k) * 0.3, wave(8000.0, k)]).collect();
        let out16: Vec<i16> = out.iter().map(|v| (v * 32767.0) as i16).collect();
        let inc16: Vec<i16> = inc.iter().map(|v| (v * 32767.0) as i16).collect();
        for (n, p) in plans.iter().enumerate() {
            for seek in [0, 9000] {
                let frame_by_frame = |out: &[f64], inc: &[f64], full: f64| {
                    let mut m = Mixer::new(44100, 2);
                    m.configure(p);
                    m.seek(seek);
                    let mut y = Vec::new();
                    for (o, i) in out.chunks(2).zip(inc.chunks(2)) {
                        let (mut fo, mut fi) = ([0.0; MAX_CHANNELS], [0.0; MAX_CHANNELS]);
                        fo[..2].copy_from_slice(o);
                        fi[..2].copy_from_slice(i);
                        m.mix_frame(&mut fo, &mut fi, full, 1.0 / full);
                        y.extend(&fo[..2]);
                    }
                    y
                };
                let want = frame_by_frame(&out, &inc, f64::FULL);
                let want16: Vec<i16> = frame_by_frame(&out16.iter().map(|v| *v as f64).collect::<Vec<_>>(), &inc16.iter().map(|v| *v as f64).collect::<Vec<_>>(), i16::FULL).into_iter().map(i16::from_f64).collect();
                for block in [1, 31, 32, 33, 1000, frames] {
                    let mut m = Mixer::new(44100, 2);
                    m.configure(p);
                    m.seek(seek);
                    let mut y = out.clone();
                    for (o, i) in y.chunks_mut(block * 2).zip(inc.chunks(block * 2)) {
                        m.process(o, i);
                    }
                    assert!(y == want, "plan {n}, seek {seek}, blocks of {block}: first difference at {:?}", y.iter().zip(&want).position(|(a, b)| a != b));
                    m.configure(p);
                    m.seek(seek);
                    let mut y: Vec<u8> = out16.iter().flat_map(|v| v.to_le_bytes()).collect();
                    let i: Vec<u8> = inc16.iter().flat_map(|v| v.to_le_bytes()).collect();
                    for (o, i) in y.chunks_mut(block * 4).zip(i.chunks(block * 4)) {
                        m.process_bytes(o, i, Encoding::Pcm16);
                    }
                    assert!(y == want16.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>(), "plan {n}, seek {seek}, 16-bit blocks of {block}");
                }
            }
        }
    }

    #[test]
    fn seek_resumes_curves_mid_transition() {
        let mut p = plan();
        p.fade_curve = FadeCurve::Linear;
        let (ones, zeros) = (vec![1f32; 48000], vec![0f32; 48000]);
        let whole = mix(&p, &ones, &zeros);
        let mut m = Mixer::new(RATE as u32, 1);
        m.configure(&p);
        m.seek(14400);
        assert_eq!(m.position(), 14400);
        let mut late = ones[14400..].to_vec();
        m.process(&mut late, &zeros[14400..]);
        for (n, (l, w)) in late.iter().zip(&whole[14400..]).enumerate() {
            assert!((l - w).abs() < 1e-5, "frame {n}: {l} vs {w}");
        }
        assert!(m.done());
    }

    #[test]
    fn a_late_entry_reaches_the_live_deck_by_the_last_mixed_frame() {
        for rate in [44_100, 48_000, 96_000] {
            let mut mixer = Mixer::new(rate, 2);
            mixer.configure(&plan());
            mixer.enter(mixer.frames(983.0));
            let left = (mixer.len - mixer.position()) as usize;
            let mut audio = [0.4f32, -0.2].repeat(left + 32);
            let live = [-0.4f32, 0.3].repeat(left + 32);
            for (block, next) in audio.chunks_mut(2 * 257).zip(live.chunks(2 * 257)) {
                mixer.process(block, next);
            }
            assert_eq!(audio[..2], [0.4, -0.2]);
            assert_eq!(audio[2 * left..], live[2 * left..]);
            let jump = audio.windows(3).map(|w| (w[2] - w[0]).abs()).fold(0f32, f32::max);
            assert!(jump < 0.005, "step of {jump} at {rate} Hz");
        }
    }

    #[test]
    fn a_seek_leaves_no_sound_from_the_previous_position() {
        for effect in ["echo", "room", "noise", "filter"] {
            let mut p = outgoing_only(2000);
            match effect {
                "echo" => p.echo = echo(None, None, None),
                "noise" => p.noise = Some(crate::types::NoiseSweep {
                    window: Window { start_ms: 100, end_ms: 1500 }, from_hz: 600.0, to_hz: 6000.0, db: -12.0,
                }),
                "room" => p.reverb = reverb(Window { start_ms: 0, end_ms: 600 }, 2.0),
                _ => p.high_pass = Some(Sweep { start_ms: 0, end_ms: 1500, from_hz: 20.0, to_hz: 400.0 }),
            }
            let mut mixer = Mixer::new(44_100, 2);
            mixer.configure(&p);
            let silence = vec![0f32; 2 * 22050];
            let mut old = silence.clone();
            old[silence.len() - 2] = 0.4;
            mixer.process(&mut old, &silence);
            mixer.seek(mixer.frames(900.0));
            let mut heard = silence.clone();
            mixer.process(&mut heard, &silence);
            let peak = heard.iter().map(|x| x.abs()).fold(0f32, f32::max);
            assert_eq!(peak, 0.0, "{effect} carried sound across a seek");
        }
    }

    #[test]
    fn fades_follow_windows() {
        let mut p = plan();
        p.duration_ms = 4000;
        p.fade_curve = FadeCurve::Linear;
        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (2000, 4000, 2000, 4000);
        let (halves, zeros) = (vec![0.5f32; 192000], vec![0f32; 192000]);
        let y = mix(&p, &halves, &zeros);
        assert!((y[48000] - 0.5).abs() < 1e-6 && (y[144000] - 0.25).abs() < 1e-3, "outgoing holds, then falls linearly");
        let y = mix(&p, &zeros, &halves);
        assert!(y[48000].abs() < 1e-6 && (y[144000] - 0.25).abs() < 1e-3, "incoming waits, then rises linearly");
    }

    /// A singer that waits and was not taken out of the song in time is turned down.
    #[test]
    fn a_singer_who_cannot_wait_is_turned_down() {
        let mut p = TransitionPlan { vocal_duck: None, ..plan() };
        assert!(duck(&p).is_none());
        p.held_back = Some(HeldBack { part: Part::Voice, from_ms: 0, at_ms: 5_000, db: -60.0 });
        assert_eq!(duck(&p).map(|(_, d)| (d.until_ms, d.db)), Some((5_000, SECOND_VOICE_DB)));
        p.held_back = Some(HeldBack { part: Part::Drums, from_ms: 0, at_ms: 5_000, db: -24.0 });
        assert!(duck(&p).is_none());
    }

    #[test]
    fn short_voice_holds_release_inside_the_hold_and_respect_an_explicit_duck() {
        let voice = HeldBack { part: Part::Voice, from_ms: 500, at_ms: 650, db: -60.0 };
        let mut p = TransitionPlan { held_back: Some(voice), vocal_duck: None, ..plan() };
        assert_eq!(duck(&p).map(|(start, d)| (start, d.release_ms)), Some((500, 150)));
        p.held_back = Some(HeldBack { at_ms: 400, ..voice });
        assert!(duck(&p).is_none());
        p.held_back = Some(voice);
        p.vocal_duck = Some(VocalDuck { until_ms: 1_000, release_ms: 300, db: -3.0, hz: VOCAL_DUCK_HZ });
        assert_eq!(duck(&p).map(|(start, d)| (start, d.until_ms, d.db)), Some((0, 1_000, -3.0)));
    }

    /// A line sung before the hold begins is left alone, as it is when the singer is taken out of the song.
    #[test]
    fn a_singer_turned_down_keeps_the_line_before_the_hold() {
        // The incoming deck at full level throughout, so only the duck acts.
        let p = TransitionPlan {
            duration_ms: 4_000, out_fade_end_ms: 0, in_fade_end_ms: 0,
            held_back: Some(HeldBack { part: Part::Voice, from_ms: 1_000, at_ms: 3_500, db: -60.0 }), ..plan()
        };
        let tone = sine(1000.0, 4 * 48_000);
        let y = mix(&p, &vec![0f32; tone.len()], &tone);
        let db = |y: &[f32], from: usize, to: usize| 20.0 * (rms(&y[from * 48..to * 48]) / rms(&tone)).log10();
        assert!(db(&y, 100, 750).abs() < 0.2, "the line before: {:.1} dB", db(&y, 100, 750));
        assert!((db(&y, 1_050, 2_250) - SECOND_VOICE_DB as f64).abs() < 0.3, "held: {:.1} dB", db(&y, 1_050, 2_250));
        assert!(db(&y, 3_550, 3_950).abs() < 0.2, "back: {:.1} dB", db(&y, 3_550, 3_950));
        let jump = y.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0f32, f32::max);
        assert!(jump < 0.5 * 2.0 * std::f32::consts::PI * 1000.0 / 48000.0 * 1.1, "no clicks: {jump}");
        // Entered inside the hold, the singer is down at once.
        let mut m = Mixer::new(RATE as u32, 1);
        m.configure(&p);
        m.seek(1_500 * 48);
        let mut late = vec![0f32; 48_000];
        m.process(&mut late, &tone[..48_000]);
        assert!((db(&late, 50, 700) - SECOND_VOICE_DB as f64).abs() < 0.3, "entered late: {:.1} dB", db(&late, 50, 700));
    }

    /// What holds a part back goes with the plan that needed it, but not while its mix still plays.
    #[test]
    fn a_hold_is_let_go_when_no_mix_needs_it() {
        let held = TransitionPlan { held_back: Some(HeldBack { part: Part::Drums, from_ms: 0, at_ms: 1_000, db: -24.0 }), duration_ms: 2_000, ..plan() };
        let mut m = Mixer::new(44_100, 2);
        m.configure(&held);
        m.prepare(&plan());
        assert!(m.hold.is_some(), "it is playing");
        m.seek(44_100);
        m.prepare(&plan());
        assert!(m.hold.is_none());
    }

    /// Both decks up at once (the incoming one in before the outgoing one goes) hold one song's power, the
    /// two still in the windows' proportion: two songs never play louder than one.
    #[test]
    fn decks_up_together_hold_one_songs_power() {
        let mut p = plan();
        p.duration_ms = 4000;
        p.fade_curve = FadeCurve::Linear;
        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (2000, 4000, 0, 2000);
        let (ones, zeros) = (vec![1f32; 192000], vec![0f32; 192000]);
        let (out, inc) = (mix(&p, &ones, &zeros), mix(&p, &zeros, &ones));
        for (at, ratio) in [(48000, 0.5), (96000, 1.0), (144000, 2.0)] {
            let (o, i) = (out[at] as f64, inc[at] as f64);
            assert!((o * o + i * i - 1.0).abs() < 2e-3, "at frame {at}: {o:.3} and {i:.3}");
            assert!((i / o - ratio).abs() < 2e-3, "at frame {at}: {o:.3} and {i:.3}");
        }
    }

    /// One deck's level, dB every 100 ms and after, through a transition of `ms` across a loudness gap of
    /// `db`, the other deck gone: the outgoing one up to the end, or the incoming one up from the start.
    fn trim_levels(ms: i64, db: f32, incoming: bool) -> Vec<f64> {
        let mut p = plan();
        p.duration_ms = ms;
        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = if incoming { (0, 0, 0, 0) } else { (ms, ms, ms, ms) };
        p.in_gain_db = db;
        let n = (ms as f64 / 1000.0 * RATE) as usize + 4800;
        // A tenth of full scale: turned up 9 dB it stays under the mix's ceiling.
        let (deck, quiet) = (vec![0.1f32; n], vec![0f32; n]);
        let y = if incoming { mix(&p, &quiet, &deck) } else { mix(&p, &deck, &quiet) };
        y.iter().skip(1).step_by(4800).map(|v| 20.0 * (10.0 * *v as f64).log10()).collect()
    }

    #[test]
    fn a_loud_entrance_returns_to_unity_even_when_the_plan_is_shortened() {
        let mut p = plan();
        p.out_fade_end_ms = 100;
        p.in_fade_end_ms = 100;
        let plain = p.clone();
        p.fader_ride = Some(crate::types::FaderRide {
            approach: None, outgoing: false, window: Window { start_ms: 400, end_ms: 800 }, db: -6.0,
        });
        assert!(!p.sounds_same(&plain));
        p.squeeze(500);
        let y = mix(&p, &vec![0.0; 24_000], &vec![0.25; 24_000]);
        for (ms, db) in [(100, -6.0), (300, -3.0), (450, 0.0)] {
            let gain = y[48 * ms] as f64 / 0.25;
            assert!((gain - db_to_gain(db)).abs() < 1e-4);
            assert!((gain - deck_gains(&p)(ms as f64).1).abs() < 1e-4);
        }
        p.fader_ride.as_mut().unwrap().db = f32::NAN;
        assert!(fader_ride(&p).is_none());
    }

    #[test]
    fn a_late_entrance_leaves_the_pickup_alone_and_recovers_before_handoff() {
        let mut p = plan();
        p.out_fade_end_ms = 100;
        p.in_fade_end_ms = 100;
        p.fader_ride = Some(crate::types::FaderRide {
            approach: Some(Window { start_ms: 200, end_ms: 400 }),
            outgoing: false, window: Window { start_ms: 600, end_ms: 800 }, db: -6.0,
        });
        p.squeeze(500);
        let y = mix(&p, &vec![0.0; 24_000], &vec![0.25; 24_000]);
        for (ms, db) in [(75, 0.0), (150, -3.0), (250, -6.0), (350, -3.0), (450, 0.0)] {
            let gain = y[48 * ms] as f64 / 0.25;
            assert!((gain - db_to_gain(db)).abs() < 1e-4);
            assert!((gain - deck_gains(&p)(ms as f64).1).abs() < 1e-4);
        }
        // A reversed approach must never turn a cut into a boost.
        p.fader_ride.as_mut().unwrap().approach = Some(Window { start_ms: 400, end_ms: 200 });
        assert!(fader_ride(&p).is_none());
    }

    #[test]
    fn lift_release_rounds_off_pcm16_peaks() {
        let format = Format { rate: 48_000, channels: 1, encoding: Encoding::Pcm16 };
        let mut lift = FaderRelease { db: 5.0, start_db: 5.0, db_per_second: -5.0 / 6.0 };
        // A 500 Hz transient 10 ms into the solo deck. Its crest exceeds
        // full scale after the lift, before the output guard can see it.
        let mut data = vec![0; 480 * 2];
        for i in 0..480 {
            let phase = 2.0 * PI * i as f64 / 480.0;
            let sample = 0.75 * (5.0 * phase).sin() * (0.5 - 0.5 * phase.cos());
            data.extend(i16::from_f64(sample * i16::FULL).to_le_bytes());
        }
        assert!(lift.apply(&mut data, format));
        let samples = data.as_chunks::<2>().0;
        let peak = samples.iter().map(|&s| i16::from_le_bytes(s).unsigned_abs()).max().unwrap();
        assert!((32_000..32_767).contains(&peak), "{peak}");
        assert_eq!(i16::from_le_bytes(samples[480 + 24]), 1068);

        // A fixed ceiling all the way to unity would jump on the last frame.
        lift.db = -0.5 * lift.db_per_second / f64::from(format.rate);
        let mut loud = i16::MAX.to_le_bytes().repeat(2);
        assert!(!lift.apply(&mut loud, format));
        assert_eq!(loud, i16::MAX.to_le_bytes().repeat(2));
    }

    #[test]
    fn a_fractional_lift_keeps_the_same_pcm16_level_across_the_handoff() {
        let format = Format { rate: 48_000, channels: 1, encoding: Encoding::Pcm16 };
        let mut p = plan();
        p.fader_ride = Some(crate::types::FaderRide {
            approach: None, outgoing: false, window: Window { start_ms: 100, end_ms: 1500 }, db: 1.0,
        });
        for sample in [28_300i16, -28_300, 32_000, -32_000] {
            let mut mixer = Mixer::new(format.rate, format.channels);
            mixer.configure(&p);
            let mut mixed = vec![0i16; 48_000];
            mixer.process(&mut mixed, &vec![sample; 48_000]);
            let mut solo = sample.to_le_bytes();
            assert!(mixer.fader_release().unwrap().apply(&mut solo, format));
            let first = i16::from_le_bytes(solo);
            assert!(mixed[47_999].abs_diff(first) <= 1, "{} to {first}", mixed[47_999]);
        }
    }

    #[test]
    fn release_in_wall_time_across_a_change_of_output_format() {
        let mut p = plan();
        p.fader_ride = Some(crate::types::FaderRide {
            approach: Some(Window { start_ms: 100, end_ms: 400 }),
            outgoing: false, window: Window { start_ms: 500, end_ms: 2000 }, db: -9.0,
        });
        let mut mixer = Mixer::new(48000, 2);
        mixer.configure(&p);
        let mut release = mixer.fader_release().unwrap();
        let mut stereo = 10000i16.to_le_bytes().repeat(48000);
        assert!(release.apply(&mut stereo, Format { rate: 48000, channels: 2, encoding: Encoding::Pcm16 }));
        assert_eq!(i16::from_le_bytes([stereo[0], stereo[1]]), 5012);
        assert_eq!(stereo[0..2], stereo[2..4]);
        let mut mono = 1f32.to_le_bytes().repeat(44101);
        assert!(!release.apply(&mut mono, Format { rate: 44100, channels: 1, encoding: Encoding::Float }));
        for (frame, db) in [(0, -3.0), (11025, -1.5), (22050, 0.0), (44100, 0.0)] {
            let gain = f32::from_le_bytes(mono.as_chunks::<4>().0[frame]);
            assert!((gain as f64 - db_to_gain(db)).abs() < 1e-5);
        }

        // A lift comes down as slowly as it is asked to.
        p.fader_ride = Some(crate::types::FaderRide { approach: None, outgoing: false, window: Window { start_ms: 500, end_ms: 9_000 }, db: 4.0 });
        mixer.configure(&p);
        let mut lift = mixer.fader_release().unwrap();
        let mut mono = 0.1f32.to_le_bytes().repeat(48_000);
        let format = Format { rate: 48_000, channels: 1, encoding: Encoding::Float };
        assert!(lift.apply(&mut mono, format));
        let at = |mono: &[u8], i: usize| f32::from_le_bytes(mono.as_chunks::<4>().0[i]) / 0.1;
        assert!(at(&mono, 0) > at(&mono, 47_999) && at(&mono, 47_999) > 1.0);
        assert!((0..8).any(|_| !lift.apply(&mut mono, format)), "never let go");
        // Not more than a listener would take for the song's own level.
        p.fader_ride.as_mut().unwrap().db = RIDE_MOST_DB + 1.0;
        mixer.configure(&p);
        assert!(mixer.fader_release().is_none());
        p.fader_ride = Some(crate::types::FaderRide { approach: None, outgoing: false, window: Window { start_ms: 500, end_ms: 2000 }, db: -9.0 });

        // A corrupt plan cannot attenuate an entire song.
        p.fader_ride.as_mut().unwrap().window.end_ms = i64::MAX;
        mixer.configure(&p);
        assert!(mixer.fader_release().is_none());
    }

    #[test]
    fn the_outgoing_ride_starts_at_unity_and_finishes_before_the_fader_closes() {
        let mut p = plan();
        p.out_fade_start_ms = 900;
        p.in_fade_start_ms = 900;
        p.fader_ride = Some(crate::types::FaderRide {
            approach: None, outgoing: true, window: Window { start_ms: 200, end_ms: 800 }, db: -6.0,
        });
        let y = mix(&p, &vec![0.25; 48_000], &vec![0.0; 48_000]);
        for (ms, db) in [(100, 0.0), (500, -3.0), (850, -6.0)] {
            let gain = y[48 * ms] as f64 / 0.25;
            assert!((gain - db_to_gain(db)).abs() < 1e-4);
            assert!((gain - deck_gains(&p)(ms as f64).0).abs() < 1e-4);
        }
    }

    /// The two songs meet across a loudness gap: the incoming one starts turned to the outgoing one's level,
    /// the outgoing one ends turned to the incoming one's, and the level glides evenly between, no faster
    /// than the limit, so the incoming song is at its own level as the transition ends and stays so.
    #[test]
    fn songs_meet_across_a_loudness_gap() {
        for (ms, db) in [(8000, 6.0f32), (8000, 9.0), (2000, 9.0), (2000, -9.0), (1000, 6.0), (300, -9.0)] {
            let gap = (ms as f64 / TRIM_GLIDE_MS_PER_DB).min(db.abs() as f64).copysign(db as f64);
            let inc = trim_levels(ms, db, true);
            let step = inc.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f64::max);
            assert!(step <= 0.67 + 1e-3, "{ms} ms, {db} dB: {step:.2} dB in 100 ms: {inc:.2?}");
            assert!((inc[0] - gap).abs() < 0.01, "{ms} ms, {db} dB: the incoming song starts turned by {:.2}", inc[0]);
            assert!(inc.last().unwrap().abs() < 1e-3, "{ms} ms, {db} dB: at its own level after: {inc:.2?}");
            let mid = inc.len() / 2;
            assert!((inc[mid] - gap * (1.0 - (mid as f64 * 100.0) / ms as f64)).abs() < 0.05, "{ms} ms, {db} dB: evenly: {inc:.2?}");
            // Alone, the outgoing song keeps its own level; once the incoming one is heard, it turns towards it.
            let alone = trim_levels(ms, db, false);
            assert!(alone.iter().all(|l| l.abs() < 0.01 || l.is_infinite()), "{ms} ms, {db} dB: the outgoing song alone turned: {alone:.2?}");
            let p = TransitionPlan { duration_ms: ms, in_gain_db: db, out_fade_start_ms: ms, out_fade_end_ms: ms, in_fade_start_ms: ms / 2, in_fade_end_ms: ms / 2, ..plan() };
            let n = (ms as f64 / 1000.0 * RATE) as usize;
            let out: Vec<f64> = mix(&p, &vec![0.5f32; n], &vec![0f32; n]).iter().skip(1).step_by(4800).map(|v| 20.0 * (2.0 * *v as f64).log10()).collect();
            let half = gap.abs().min(ms as f64 / 2.0 / TRIM_GLIDE_MS_PER_DB).copysign(gap);
            let k = (ms / 100 - 1) as usize;
            let held = 20.0 * std::f64::consts::FRAC_1_SQRT_2.log10();
            assert!(out[0].abs() < 0.01 && (out[k] - held + half * (k as f64 * 100.0 - ms as f64 / 2.0) / (ms as f64 / 2.0)).abs() < 0.05, "{ms} ms, {db} dB: the outgoing song turned towards the incoming one once it is heard: {out:.2?}");
        }
    }

    /// A brake slows the outgoing song to a stop: its pitch falls each quarter, the first by the curve's integral, with
    /// no jump where it starts, and nothing of it plays after.
    #[test]
    fn brake_slows_to_a_stop() {
        let mut p = plan();
        p.duration_ms = 2000;
        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (0, 2000, 2000, 2000);
        p.brake = Some(crate::types::Brake { start_ms: 500, len_ms: 1000 });
        let tone = sine(440.0, 96000);
        let y = mix(&p, &tone, &vec![0f32; 96000]);
        let crossings = |a: usize, b: usize| y[a * 48..b * 48].windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count() as i64;
        assert!((crossings(0, 500) - 440).abs() <= 3, "at its own speed before: {}", crossings(0, 500));
        let q: Vec<i64> = (0..4).map(|k| crossings(500 + 250 * k, 750 + 250 * k)).collect();
        // A quarter of the way the read has gone (1 - 0.75^2.8) / 2.8 of the brake's length: 0.198 of a second.
        assert!((q[0] - 174).abs() <= 4 && q.windows(2).all(|w| w[1] < w[0]), "slower each quarter: {q:?}");
        let step = y[499 * 48..501 * 48].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0f32, f32::max);
        assert!(step < 0.1, "no jump where it starts: {step}");
        assert!(y[1500 * 48..2000 * 48].iter().all(|v| *v == 0.0), "nothing after it");
    }

    #[test]
    fn alternating_hats_do_not_pump_a_steady_second_deck() {
        let mut p = plan();
        p.kind = TransitionKind::BeatMatched;
        p.duration_ms = 5_000;
        p.out_fade_start_ms = p.duration_ms;
        p.out_fade_end_ms = p.duration_ms;
        p.in_fade_end_ms = 0;
        p.low_pass = Some(Sweep { start_ms: 0, end_ms: 5_000, from_hz: 2_500.0, to_hz: 2_500.0 });
        // Hard pan to measure only the steady deck. The other alternates
        // equal-power notes above and below the filter every half beat.
        let mut mixer = Mixer::new(48_000, 2);
        mixer.configure(&p);
        let mut left = vec![0f32; 2 * 240_000];
        let mut right = left.clone();
        for i in 0..240_000 {
            let t = 2.0 * PI * i as f64 / RATE;
            let hz = if i / 12_000 % 2 == 0 { 900.0 } else { 10_000.0 };
            left[2 * i] = (0.25 * (t * hz).sin()) as f32;
            right[2 * i + 1] = (0.25 * (t * 800.0).sin()) as f32;
        }
        mixer.process(&mut left, &right);
        let steady: Vec<_> = left[2 * 96_000 + 1..].iter().step_by(2).copied().collect();
        let levels = steady.as_chunks::<2_400>().0.iter().map(|block| rms(block));
        let span = 20.0 * (levels.clone().fold(0.0, f64::max) / levels.fold(f64::INFINITY, f64::min)).log10();
        assert!(span < 0.6, "steady deck moved {span:.2} dB");
    }

    #[test]
    fn a_solo_roll_removes_the_fill_but_keeps_the_downbeat() {
        let mut p = plan();
        p.duration_ms = 2_300;
        p.out_fade_start_ms = 2_100;
        p.out_fade_end_ms = 2_120;
        p.in_fade_end_ms = 0;
        p.roll = Some(crate::types::Roll {
            start_ms: 100, end_ms: 2_100, beat_ms: 500.0, incoming: false, solo_finish: true,
        });
        let gains = deck_gains(&p);
        assert_eq!(gains(500.0).1, 1.0);
        assert_eq!(gains(1_200.0).1, 0.0);
        assert_eq!(gains(2_096.0).1, 1.0, "the attack can precede the grid by a few ms");
        assert_eq!(gains(2_100.0).1, 1.0);
        for rate in [44_100, 48_000] {
            let mut mixer = Mixer::new(rate, 2);
            mixer.configure(&p);
            let at = |ms: u32| (rate * ms / 1_000) as usize * 2;
            let mut out = vec![0f32; at(2_300)];
            let inc = vec![0.4f32; 2 * 257];
            for block in out.chunks_mut(inc.len()) {
                mixer.process(block, &inc[..block.len()]);
            }
            assert!(out[at(500)] > 0.25);
            assert!(out[at(1_101)..at(2_084)].iter().all(|v| *v == 0.0));
            assert_eq!(out[at(2_096)], out[at(2_100)]);
            assert!(out[at(2_100)] > 0.25);
            assert!(out[at(2_080)..at(2_100)].windows(3).all(|w| (w[2] - w[0]).abs() < 0.005));
            mixer.seek(at(1_200) as u64 / 2);
            out[..inc.len()].fill(0.0);
            mixer.process(&mut out[..inc.len()], &inc);
            assert!(out[0] > 0.25, "no cut without a captured kick");
        }
    }

    #[test]
    fn the_dry_beat_does_not_reappear_at_the_end_of_a_roll() {
        let mut p = outgoing_only(2_200);
        p.roll = Some(crate::types::Roll { start_ms: 88, end_ms: 2_014, beat_ms: 480.0, incoming: false, solo_finish: false });
        p.out_fade_start_ms = 2_014;
        p.out_fade_end_ms = 2_034;
        for rate in [44_100, 48_000] {
            let mut mixer = Mixer::new(rate, 2);
            mixer.prepare(&p);
            mixer.configure(&p);
            let frames = mixer.frames(2_200.0) as usize;
            let drop = mixer.frames(2_014.0) as usize;
            let mut audio = vec![0.4f32; frames * 2];
            let silence = vec![0f32; 2 * 257];
            for block in audio.chunks_mut(silence.len()) {
                mixer.process(block, &silence[..block.len()]);
            }
            assert!(audio[..2 * drop].iter().any(|x| *x > 0.39));
            let jump = audio.windows(3).map(|w| (w[2] - w[0]).abs()).fold(0f32, f32::max);
            assert!(jump < 0.015, "a discontinuity of {jump} at {rate} Hz");
            assert!(audio[2 * drop..].iter().all(|v| v.abs() < 1e-6));
        }
    }

    #[test]
    fn an_incoming_roll_rejoins_the_live_deck_before_the_downbeat() {
        let mut p = outgoing_only(2_200);
        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (0, 20, 0, 20);
        p.roll = Some(crate::types::Roll { start_ms: 88, end_ms: 2_014, beat_ms: 480.0, incoming: true, solo_finish: false });
        for rate in [44_100, 48_000] {
            let mut mixer = Mixer::new(rate, 1);
            mixer.prepare(&p);
            let kept = mixer.roll_buf.capacity();
            mixer.configure(&p);
            let drop = mixer.frames(2_014.0) as usize;
            let mut live = vec![0.4f32; drop + 32];
            live[drop / 2..].fill(-0.4);
            let mut audio = vec![0.0; live.len()];
            mixer.process(&mut audio, &live);
            assert!(audio[drop - 500] > 0.39);
            assert!(audio[drop - 1..].iter().all(|v| *v < -0.39));
            let (at, jump) = audio.windows(2).map(|w| (w[1] - w[0]).abs()).enumerate().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
            assert!(jump < 0.015, "a discontinuity of {jump} at {at} of {drop}, {rate} Hz");
            assert_eq!(mixer.roll_buf.capacity(), kept);
        }
    }

    #[test]
    fn rewinding_before_a_roll_captures_a_fresh_stereo_beat() {
        let mut p = outgoing_only(2_200);
        p.roll = Some(crate::types::Roll { start_ms: 87, end_ms: 1_960, beat_ms: 467.41, incoming: false, solo_finish: false });
        for rate in [44_100, 48_000, 96_000] {
            let mut m = Mixer::new(rate, 2);
            m.configure(&p);
            let frames = m.frames(2_000.0) as usize;
            let mut live = [0.3f32, -0.1].repeat(frames);
            live[2 * m.frames(600.0) as usize..].fill(0.0);
            let silence = vec![0f32; live.len()];
            let mut first = live.clone();
            m.process(&mut first, &silence);
            let probe = 2 * m.frames(700.0) as usize;
            assert_eq!(first[probe..probe + 2], [0.3, -0.1]);
            m.seek(m.frames(700.0));
            let mut middle = [0.0; 128];
            m.process(&mut middle, &silence);
            assert_eq!(middle, [0.0; 128], "stale beat after a seek");
            m.seek(0);
            for x in &mut live { *x = -*x; }
            for block in live.chunks_mut(2 * 257) {
                m.process(block, &silence[..block.len()]);
            }
            let error = live.iter().zip(first).map(|(x, y)| (x + y).abs()).fold(0f32, f32::max);
            assert!(error < 1e-6, "roll changed by {error} after rewinding at {rate} Hz");
        }
    }

    #[test]
    fn roll_subdivisions_reach_the_drop_without_partial_retriggers() {
        for rate in [44_100, 48_000] {
            for beats in [4, 8] {
                for (beat_ms, offset) in [(480.0, 6), (467.41, -17), (480.0, 29), (333.33, 41)] {
                    let mut p = plan();
                    let end = 1_000 + (beats as f64 * beat_ms).round() as i64 + offset;
                    p.duration_ms = end + 100;
                    p.roll = Some(crate::types::Roll { start_ms: 1_000, end_ms: end, beat_ms, incoming: false, solo_finish: false });
                    let mut m = Mixer::new(rate, 2);
                    m.configure(&p);
                    let roll = m.roll.unwrap();
                    let edge = CHOP_EDGE_MS * f64::from(rate) / 1000.0;
                    let mut attacks = 1;
                    let mut previous = (0, 1.0);
                    for t in roll.start..roll.end {
                        let (sample, gain) = roll.read(t, edge);
                        assert!(sample * 2 + 1 < m.roll_buf.len());
                        if sample < previous.0 {
                            attacks += 1;
                            assert!(previous.1 < 0.01 && gain < 0.01, "open retrigger at {t} for {offset} ms");
                        }
                        previous = (sample, gain);
                    }
                    // The waveform and the planner must follow the captured sample too.
                    let t = end - 20;
                    let sample = roll.read(m.frames(t as f64), edge).0;
                    let pos = 1_000.0 + sample as f64 * 1000.0 / f64::from(rate);
                    let source = p.out_start_ms as f64 + p.out_heard_ms(pos);
                    assert!((deck_source_ms(&p, false, t as f64).unwrap() - source).abs() < 0.1);
                    assert_eq!(attacks, 5 * beats / 2);
                    assert!(previous.1 < 0.01);
                }
            }
        }
    }

    #[test]
    fn short_roll_taps_follow_the_accent_without_moving_it() {
        let r = Chop { start: 0, end: 4_000, beat: 500, period: 500.0, incoming: false, solo_finish: true };
        let (first, accent) = r.read(3_510, 6.0);
        let (second, light) = r.read(3_573, 6.0);
        assert!(second.abs_diff(first) <= 1);
        assert!(accent > 0.95 && (0.4..0.55).contains(&light));
        assert!(r.read(3_550, 6.0).1 < accent);
    }

    /// A roll takes a beat and halves it, right up to the drop.
    #[test]
    fn a_roll_halves_its_beat_into_the_drop() {
        let chop = Chop { start: 1_000, end: 9_000, beat: 1_000, period: 1_000.0, incoming: false, solo_finish: false };
        let at = |p: u64| chop.read(p, 10.0);
        // The first beat as it plays, whole beats for four of them, then halves, quarters and eighths from its start.
        assert_eq!((at(1_300), at(2_300).0, at(4_999).0), ((300, 1.0), 300, 999));
        assert_eq!((at(5_100).0, at(5_600).0, at(7_100).0, at(7_350).0, at(8_100).0, at(8_225).0), (100, 100, 100, 100, 100, 100));
        assert!(at(5_500).1 < 0.01 && at(5_250).1 == 1.0, "no click where a slice starts again");
        let mut p = plan();
        (p.duration_ms, p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (10_000, 9_500, 10_000, 9_500, 10_000);
        p.roll = Some(crate::types::Roll { start_ms: 1_000, end_ms: 9_000, beat_ms: 1_000.0, incoming: false, solo_finish: false });
        let mut m = Mixer::new(1_000, 1);
        m.prepare(&p);
        m.configure(&p);
        // The outgoing deck counts, the incoming one is silent.
        let heard: Vec<f64> = (0..10_000).map(|t| {
            let (mut o, mut i) = ([0.0; MAX_CHANNELS], [0.0; MAX_CHANNELS]);
            o[0] = f64::from(t) / 20_000.0;
            m.mix_frame(&mut o, &mut i, 1.0, 1.0);
            o[0] * 20_000.0
        }).collect();
        assert!((heard[900] - 900.0).abs() < 1.0 && (heard[3_300] - 1_300.0).abs() < 1.0 && (heard[5_600] - 1_100.0).abs() < 1.0, "{} {} {}", heard[900], heard[3_300], heard[5_600]);
        // No pause before the drop: the last eighths are heard, and then it.
        assert!(heard[8_900..8_990].iter().any(|x| *x > 1_000.0) && (heard[9_001] - 9_001.0).abs() < 60.0, "{}", heard[9_001]);
    }

    /// A transition started inside its brake slows the audio it plays, not what an earlier brake kept.
    #[test]
    fn a_brake_landed_in_slows_what_plays_now() {
        let mut p = outgoing_only(2000);
        p.brake = Some(crate::types::Brake { start_ms: 0, len_ms: 2000 });
        let zeros = vec![0f32; 96000];
        let mut m = Mixer::new(RATE as u32, 1);
        m.configure(&p);
        let mut earlier = vec![0.8f32; 96000];
        m.process(&mut earlier, &zeros);
        m.configure(&p);
        m.seek(24000);
        let mut now = vec![0.2f32; 72000];
        m.process(&mut now, &zeros[..72000]);
        let loudest = now.iter().fold(0f32, |m, v| m.max(v.abs()));
        assert!((now[0] - 0.2).abs() < 1e-6 && loudest <= 0.2 + 1e-6, "from {} up to {loudest}", now[0]);

        // Rewinding restores the full brake, including the first 500 ms.
        m.seek(0);
        let mut rewound = sine(440.0, 96000);
        let expected = mix(&p, &rewound, &zeros);
        m.process(&mut rewound, &zeros);
        assert!(rewound == expected);
    }

    #[test]
    fn echo_out() {
        // The delay is fed after the fader: its repeats decay with the song.
        let mut p = plan();
        p.duration_ms = 2000;
        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (0, 500, 2000, 2000);
        p.echo = Some(Echo { delay_ms: 250, feedback: 0.45, wet_db: -7.0, send: None, band: None, duck: None });
        let tone = sine(440.0, 96000);
        let y = mix(&p, &tone, &vec![0f32; 96000]);
        let ring = |ms: usize| rms(&y[ms * 48..(ms + 250) * 48]) / rms(&tone);
        let (first, third) = (ring(500), ring(1000));
        assert!(first > 0.05, "repeats ring after the dry deck is gone: {first:.3}");
        assert!(third < 0.3 * first, "and die away two delays on: {third:.3} against {first:.3}");

        // Echo fades out by end.
        let mut p = plan();
        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (0, 500, 1000, 1000);
        p.echo = Some(Echo { delay_ms: 250, feedback: 0.45, wet_db: -7.0, send: None, band: None, duck: None });
        let tone = sine(440.0, 48000);
        let y = mix(&p, &tone, &vec![0f32; 48000]);
        let ring = |a: usize, b: usize| rms(&y[a..b]) / rms(&tone);
        let (after, end) = (ring(26400, 33600), ring(47000, 48000));
        assert!(after > 0.05, "repeats ring after the dry deck is gone: {after:.3}");
        assert!(end < 0.05 * after, "and are faded out by the end, not cut off: {end:.4} against {after:.3}");

        // Echo repeats on the beat.
        let mut p = plan();
        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (0, 480, 480, 960);
        p.echo = Some(Echo { delay_ms: 240, feedback: 0.5, wet_db: 0.0, send: None, band: None, duck: None });
        let mut click = vec![0f32; 48000];
        click[0] = 1.0;
        let y = mix(&p, &click, &vec![0f32; 48000]);
        let d = (0.24 * RATE) as usize;
        let at = |n: usize| y[n * d..n * d + 24].iter().map(|v| v.abs()).fold(0.0f32, f32::max);
        for (n, want) in [(0, 1.0), (1, 1.0), (2, 0.5), (3, 0.25)] {
            assert!((at(n) - want).abs() < 0.1, "repeat {n}: {}", at(n));
        }
    }

    #[test]
    fn bass_swap_moves_lows_between_decks() {
        let mut p = plan();
        p.fade_curve = FadeCurve::Linear;
        // Both decks up the whole time, so only the filters act: the lows, on one deck at a time, at full
        // level, and the highs both play held to one song's power between them.
        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (1000, 1000, 0, 0);
        p.bass_swap = Some(crate::types::BassSwap { at_ms: 500, len_ms: 100, cut_hz: 200.0 });
        let (bass, zeros) = (sine(50.0, 48000), vec![0f32; 48000]);
        let r = rms(&bass[..4800]);
        let y = mix(&p, &bass, &zeros);
        assert!((rms(&y[12000..24000]) / r - 1.0).abs() < 0.02, "outgoing bass untouched before the swap");
        assert!(rms(&y[30000..42000]) / r < 0.03, "outgoing bass gone after it");
        let y = mix(&p, &zeros, &bass);
        assert!(rms(&y[12000..24000]) / r < 0.03, "incoming bass cut before the swap");
        assert!((rms(&y[30000..42000]) / r - 1.0).abs() < 0.02, "and whole after it");
        let hi = sine(3000.0, 48000);
        let y = mix(&p, &zeros, &hi);
        assert!((rms(&y[2400..24000]) / rms(&hi) / std::f64::consts::FRAC_1_SQRT_2 - 1.0).abs() < 0.03, "highs pass throughout");
    }

    /// A fade between kicks that are not beat-matched hands the bass over and holds its level: one song's lows
    /// at a time, as loud as either song's own, where the fades cross too.
    #[test]
    fn a_fade_hands_the_bass_over_at_one_level() {
        let mut p = plan();
        p.bass_swap = Some(crate::types::BassSwap { at_ms: 400, len_ms: 200, cut_hz: 400.0 });
        let (a, b) = (sine(50.0, 48000), sine(80.0, 48000));
        let y = mix(&p, &a, &b);
        let db = |at: usize| 20.0 * (rms(&y[at..at + 4800]) / rms(&a)).log10();
        for at in (2400..43200).step_by(2400) {
            assert!(db(at).abs() < 1.0, "{:.2} s into the fade: {:+.1} dB", at as f64 / RATE, db(at));
        }
    }

    #[test]
    fn a_bass_swap_respects_a_deliberately_quiet_entrance() {
        let mut p = plan();
        p.kind = TransitionKind::MixRampFade;
        p.opening = Some(Opening::Ramp { from_db: -30.0 });
        let quiet = vec![0.0; 48_000];
        let bass = sine(50.0, quiet.len());
        let ramp = mix(&p, &quiet, &bass);
        p.bass_swap = Some(BassSwap { at_ms: 0, len_ms: 200, cut_hz: 400.0 });
        let handed = mix(&p, &quiet, &bass);
        // The end of the swap must not open the incoming fader.
        for at in (14_400..43_200).step_by(4800) {
            let db = 20.0 * (rms(&handed[at..at + 4800]) / rms(&ramp[at..at + 4800])).log10();
            assert!(db.abs() < 1.0, "{:.2} s into the ramp: {db:+.1} dB", at as f64 / RATE);
        }
    }

    /// Beat-matched kicks land together: the same low tone on both decks, in phase, sums to one song's level through a
    /// swap inside a longer in fade, as long as it, and after it.
    #[test]
    fn beat_matched_lows_hold_one_songs_level_through_a_swap() {
        for (in_end_ms, at_ms, len_ms) in [(1500, 0, 375), (1500, 0, 1500), (500, 750, 375)] {
            let mut p = plan();
            p.kind = TransitionKind::BeatMatched;
            p.fade_curve = FadeCurve::SineSquared;
            (p.duration_ms, p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (3000, 0, 1500, 0, in_end_ms);
            p.bass_swap = Some(BassSwap { at_ms, len_ms, cut_hz: 400.0 });
            let bass = sine(50.0, 144_000);
            let y = mix(&p, &bass, &bass);
            let db = |at: usize| 20.0 * (rms(&y[at..at + 1920]) / rms(&bass[at..at + 1920])).log10();
            let (worst, at) = (0..72_000).step_by(1920).map(|at| (db(at), at)).fold((0f64, 0), |w, d| if d.0.abs() > w.0.abs() { d } else { w });
            assert!(worst.abs() < 0.5, "in fade to {in_end_ms} ms, swap {at_ms}+{len_ms} ms: {worst:+.1} dB at {:.2} s", at as f64 / RATE);
        }
    }

    #[test]
    fn opposing_bass_notes_do_not_cancel_for_a_bar() {
        let mut p = plan();
        p.kind = TransitionKind::BeatMatched;
        (p.duration_ms, p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_end_ms) = (3000, 3000, 3000, 0);
        let x = sine(50.0, 144_000);
        let inverted: Vec<_> = x.iter().map(|x| -*x).collect();
        for len_ms in [125, 500, 2000] {
            p.bass_swap = Some(BassSwap { at_ms: 1500 - len_ms / 2, len_ms, cut_hz: 180.0 });
            let y = mix(&p, &x, &inverted);
            for part in y.windows(4800).step_by(480) {
                let db = 20.0 * (rms(part) / rms(&x[..4800])).log10();
                assert!((-1.5..0.5).contains(&db), "{len_ms} ms swap: {db:+.2} dB");
            }
            assert!(y.windows(2).all(|pair| (pair[0] - pair[1]).abs() < 0.01));
        }
    }

    /// A swap while one deck is silent hands nothing over: the deck heard keeps its lows, whole and finite, with the
    /// swap after the outgoing fade's end or over before the incoming fade starts.
    #[test]
    fn a_deck_not_heard_has_no_lows_to_give_or_take() {
        let (a, b) = (sine(50.0, 96000), sine(80.0, 96000));
        for kind in [TransitionKind::EqualPowerFade, TransitionKind::BeatMatched] {
            // (out fade, in fade, swap start, swap length, where only one deck is heard, which).
            for (out_fade, in_fade, at_ms, len_ms, (from, to), incoming) in [((0, 500), (0, 0), 600, 200, (500, 2000), true), ((500, 1000), (500, 1000), 0, 200, (0, 450), false)] {
                let mut p = plan();
                p.kind = kind;
                (p.duration_ms, p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (2000, out_fade.0, out_fade.1, in_fade.0, in_fade.1);
                p.bass_swap = Some(BassSwap { at_ms, len_ms, cut_hz: 200.0 });
                let y = mix(&p, &a, &b);
                let peak = y.iter().fold(0f32, |m, v| if v.is_finite() { m.max(v.abs()) } else { f32::INFINITY });
                assert!(peak < 0.75, "{kind:?}, swap at {at_ms} ms: peaks at {peak}");
                let deck = if incoming { &b } else { &a };
                let (from, to) = (from * 48, to * 48);
                let kept = rms(&y[from..to]) / rms(&deck[from..to]);
                assert!((kept - 1.0).abs() < 0.02, "{kind:?}, swap at {at_ms} ms: the deck heard keeps {kept:.3} of its lows");
            }
        }
    }

    /// The lows change hands and nothing else: through a bass swap and after it, the mids above the cut keep
    /// the level they had before it.
    #[test]
    fn incoming_highs_come_in_at_their_own_time() {
        let mut p = plan();
        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (0, 0, 0, 0);
        p.highs_in = Some(crate::types::HighsIn { at_ms: 400, len_ms: 200, db: -15.0, hz: 3000.0 });
        let zeros = vec![0f32; 48000];
        let (hats, mids) = (sine(10_000.0, 48000), sine(400.0, 48000));
        let level = |x: &[f32], a: usize, b: usize| rms(&mix(&p, &zeros, x)[a..b]) / rms(&x[a..b]);
        assert!(level(&hats, 4800, 19200) < 0.2, "hats held down before: {}", level(&hats, 4800, 19200));
        assert!((level(&hats, 30000, 48000) - 1.0).abs() < 0.02, "whole after");
        assert!((level(&mids, 4800, 19200) - 1.0).abs() < 0.05, "the mids untouched: {}", level(&mids, 4800, 19200));
    }

    /// A note with a click every quarter second, 5 ms of noise, and the clicks alone.
    fn note_and_clicks(frames: usize) -> (Vec<f32>, Vec<f32>) {
        let mut seed = 0x2545_f491u32;
        let clicks: Vec<f32> = (0..frames).map(|i| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            if i % 12_000 < 240 { 0.5 * (seed as f32 / u32::MAX as f32 - 0.5) } else { 0.0 }
        }).collect();
        (sine(220.0, frames).iter().zip(&clicks).map(|(a, b)| 0.5 * a + b).collect(), clicks)
    }

    #[test]
    fn incoming_drums_are_held_until_they_come_in() {
        let mut plain = plan();
        plain.duration_ms = 4000;
        (plain.out_fade_start_ms, plain.out_fade_end_ms, plain.in_fade_start_ms, plain.in_fade_end_ms) = (0, 0, 0, 0);
        let held = TransitionPlan { held_back: Some(crate::types::HeldBack { part: crate::types::Part::Drums, from_ms: 0, at_ms: 3000, db: -24.0 }), ..plain.clone() };
        let n = 5 * 48000;
        let zeros = vec![0f32; n];
        let (song, clicks) = note_and_clicks(n);
        let note: Vec<f32> = song.iter().zip(&clicks).map(|(a, b)| a - b).collect();
        let (y, y_note, whole) = (mix(&held, &zeros, &song), mix(&held, &zeros, &note), mix(&plain, &zeros, &song));
        // What is left of the hits is the output less the note's own.
        let left: Vec<f32> = y.iter().zip(&y_note).map(|(a, b)| a - b).collect();
        let fall = 20.0 * (rms(&left[48000..2 * 48000 + 24000]) / rms(&clicks[48000..2 * 48000 + 24000])).log10();
        assert!(fall < -15.0, "the hits fell {fall:.1} dB");
        let kept = rms(&y_note[48000..2 * 48000]) / rms(&note[48000..2 * 48000]);
        assert!((kept - 1.0).abs() < 0.05, "the note keeps {kept:.3} of its level");
        // The last note of the pickup stays on the song's clock, including through the release.
        let pickup = 3 * 48000 - 4800..3 * 48000;
        let error: Vec<_> = pickup.map(|i| y_note[i] - note[i]).collect();
        assert!(rms(&error) < 0.001, "the held and dry note are out of phase: {}", rms(&error));
        // A short pickup entirely inside the last window used to
        // emerge after the crossfade, where it could never be heard.
        let mut pickup = zeros.clone();
        let last = 3 * 48000 - 3600..3 * 48000 - 480;
        pickup[last.clone()].copy_from_slice(&note[last.clone()]);
        let heard = mix(&held, &zeros, &pickup);
        assert!(rms(&heard[last]) > 0.05);
        // From where the drums come in the song is itself, to the sample.
        assert!(y[3 * 48000..] == whole[3 * 48000..]);
        // However the audio arrives.
        let mut m = Mixer::new(RATE as u32, 1);
        m.configure(&held);
        let mut pieces = zeros.clone();
        let mut at = 0;
        for len in [1usize, 63, 64, 65, 1000, 4096, 7].iter().cycle() {
            let to = (at + len).min(n);
            m.process(&mut pieces[at..to], &song[at..(to + m.lookahead_frames()).min(n)]);
            at = to;
            if at == n {
                break;
            }
        }
        assert!(pieces == y);
        // A mix landed in starts the hold over rather than play what another had left in it.
        m.configure(&held);
        m.seek(48000);
        let mut late = vec![0f32; n - 48000];
        m.process(&mut late, &song[48000..]);
        assert!(rms(&late[..2048]) > 0.10 && late[2 * 48000..] == whole[3 * 48000..]);
    }

    #[test]
    fn a_bad_sample_cannot_poison_a_ride_as_the_drum_filter_opens() {
        let mut p = plan();
        p.held_back = Some(crate::types::HeldBack { part: crate::types::Part::Drums, from_ms: 0, at_ms: 750, db: -24.0 });
        p.in_high_pass = Some(crate::types::Sweep { start_ms: 0, end_ms: 950, from_hz: 600.0, to_hz: 20.0 });
        let mut song = sine(440.0, 48_000);
        song[1000] = f32::NAN;
        song[35_900] = f32::INFINITY;
        let out = vec![0.0; song.len()];
        let actual = mix(&p, &out, &song);
        song[1000] = 0.0;
        song[35_900] = 0.0;
        let clean = mix(&p, &out, &song);
        assert_eq!(actual.iter().zip(clean).position(|(a, b)| *a != b), None);
    }

    #[test]
    fn bass_swap_leaves_the_mids() {
        let mut p = plan();
        p.fade_curve = FadeCurve::Linear;
        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (1000, 1000, 0, 0);
        p.bass_swap = Some(crate::types::BassSwap { at_ms: 300, len_ms: 400, cut_hz: 200.0 });
        let zeros = vec![0f32; 48000];
        for (hz, most_db) in [(300.0, 2.0), (400.0, 1.0), (600.0, 0.5)] {
            let tone = sine(hz, 48000);
            let y = mix(&p, &tone, &zeros);
            let db = |a: usize| 20.0 * (rms(&y[a..a + 2400]) / rms(&y[4800..12000])).log10();
            let low = (14400..45600).step_by(1200).map(db).fold(f64::MAX, f64::min);
            assert!(low > -most_db, "{hz} Hz falls {low:.1} dB through the swap");
        }
    }

    #[test]
    fn low_pass_sweep_without_clicks() {
        let mut p = plan();
        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (1000, 1000, 1000, 1000);
        p.low_pass = Some(Sweep { start_ms: 200, end_ms: 600, from_hz: 20000.0, to_hz: 300.0 });
        let hi = sine(4000.0, 48000);
        let y = mix(&p, &hi, &vec![0f32; 48000]);
        let r = rms(&hi);
        assert!((rms(&y[..9000]) / r - 1.0).abs() < 0.01, "untouched before the sweep");
        assert!(rms(&y[31000..47000]) / r < 0.02, "4 kHz is 24 dB+ under a 300 Hz 4th-order low-pass");
        let jump = y.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0f32, f32::max);
        assert!(jump < 0.5 * 2.0 * std::f32::consts::PI * 4000.0 / 48000.0 * 1.1, "no clicks: {jump}");
    }

    #[test]
    fn vocal_duck_until_release() {
        let mut p = plan();
        // The incoming deck at full level throughout, so only the duck acts.
        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (0, 0, 0, 0);
        p.vocal_duck = Some(VocalDuck { until_ms: 600, release_ms: 100, db: -12.0, hz: 1000.0 });
        let zeros = vec![0f32; 48000];
        for (hz, held) in [(1000.0, -12.0), (100.0, -0.6), (8000.0, -0.3)] {
            let tone = sine(hz, 48000);
            let y = mix(&p, &zeros, &tone);
            let r = rms(&tone);
            let db = |x: &[f32]| 20.0 * (rms(x) / r).log10();
            assert!((db(&y[4800..24000]) - held).abs() < 1.0, "{hz} Hz held: {:.1} dB", db(&y[4800..24000]));
            assert!(db(&y[30000..47000]).abs() < 0.2, "{hz} Hz released: {:.1} dB", db(&y[30000..47000]));
            let jump = y.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0f32, f32::max);
            assert!(jump <= 0.5 * 2.0 * std::f32::consts::PI * hz as f32 / 48000.0 * 1.2 + 1e-3, "{hz} Hz: no clicks ({jump})");
        }
    }

    /// The amplitude of `hz` in `x`.
    fn tone_level(x: &[f32], hz: f64) -> f64 {
        let (s, c) = x.iter().enumerate().fold((0.0, 0.0), |(s, c), (k, v)| {
            let (sin, cos) = (2.0 * PI * hz * k as f64 / RATE).sin_cos();
            (s + *v as f64 * sin, c + *v as f64 * cos)
        });
        2.0 * (s * s + c * c).sqrt() / x.len() as f64
    }

    /// Deterministic white noise, ±0.5.
    fn noise(frames: usize) -> Vec<f32> {
        let mut x = 0x2545_f491_u32;
        (0..frames)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x as f64 / u32::MAX as f64 - 0.5) as f32
            })
            .collect()
    }

    /// `x` for its first `ms`, silent after.
    fn burst(mut x: Vec<f32>, ms: usize) -> Vec<f32> {
        x[ms * 48..].fill(0.0);
        x
    }

    /// The outgoing deck at full level to the end, the incoming one silent, so only the effects act.
    fn outgoing_only(ms: i64) -> TransitionPlan {
        let mut p = plan();
        p.duration_ms = ms;
        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (ms, ms, ms, ms);
        p
    }

    #[test]
    fn incoming_high_pass_lets_the_lows_in_and_switches_off() {
        let mut p = plan();
        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (0, 0, 0, 0);
        p.in_high_pass = Some(Sweep { start_ms: 0, end_ms: 600, from_hz: 1_200.0, to_hz: 20.0 });
        let (zeros, bass) = (vec![0f32; 48000], sine(60.0, 48000));
        let y = mix(&p, &zeros, &bass);
        assert!(rms(&y[4800..9600]) / rms(&bass) < 0.02, "60 Hz held out early: {}", rms(&y[4800..9600]) / rms(&bass));
        // Open at 600 ms, faded out by 650 ms: the deck is then untouched.
        assert_eq!(&y[31200..], &bass[31200..]);
        let jump = y.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0f32, f32::max);
        assert!(jump < 0.5 * 2.0 * std::f32::consts::PI * 60.0 / 48000.0 * 1.2, "no clicks: {jump}");
    }

    /// BitChord's ride: the outgoing deck low-passed from 7 kHz to 300 Hz while the incoming one is high-passed from
    /// 1.2 kHz open, both at once. Each deck's band leaves or arrives, and no tone near a moving corner is lifted.
    #[test]
    fn filter_ride_runs_both_decks_without_a_lift() {
        let mut p = plan();
        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (1000, 1000, 0, 0);
        p.low_pass = Some(Sweep { start_ms: 0, end_ms: 800, from_hz: 7_000.0, to_hz: 300.0 });
        p.in_high_pass = Some(Sweep { start_ms: 0, end_ms: 600, from_hz: 1_200.0, to_hz: 20.0 });
        let (hats, bass) = (sine(4_000.0, 48000), sine(60.0, 48000));
        let y = mix(&p, &hats, &bass);
        // Both decks up hold one song's power, each as far as it is heard: once the outgoing highs are filtered
        // away, the incoming bass plays at its own level.
        let full = 0.5 * std::f64::consts::FRAC_1_SQRT_2;
        let (early, late) = (&y[4800..7200], &y[43200..48000]);
        assert!(tone_level(early, 4_000.0) > 0.3 * full && tone_level(early, 60.0) < 0.01 * full, "the outgoing highs, no incoming bass");
        let bass = tone_level(late, 60.0) / (full * std::f64::consts::SQRT_2);
        assert!(tone_level(late, 4_000.0) < 0.01 * full && (bass - 1.0).abs() < 0.02, "the incoming bass at its own level ({bass:.3}), no outgoing highs");
        let zeros = vec![0f32; 48000];
        for (hz, incoming) in [(300.0, true), (700.0, true), (1_200.0, true), (2_500.0, true), (300.0, false), (1_000.0, false), (3_000.0, false), (6_000.0, false)] {
            let tone = sine(hz, 48000);
            let y = if incoming { mix(&p, &zeros, &tone) } else { mix(&p, &tone, &zeros) };
            let most = y.chunks(480).map(rms).fold(0.0, f64::max) / (rms(&tone) * std::f64::consts::FRAC_1_SQRT_2);
            // The meter follows a filter's change some milliseconds late: at most 0.35 dB over, for as long.
            assert!(most < 1.04, "{hz} Hz on the {} deck rises to {most:.3}", if incoming { "incoming" } else { "outgoing" });
        }
    }

    /// Both decks up are held to one song's power as far as each is heard: an incoming deck low-passed to its bass
    /// barely adds to the outgoing song, so the outgoing song is barely held down.
    #[test]
    fn a_filtered_deck_counts_as_far_as_it_is_heard() {
        let mut p = plan();
        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (1000, 1000, 0, 0);
        p.in_low_pass = Some(Sweep { start_ms: 0, end_ms: 1000, from_hz: 200.0, to_hz: 200.0 });
        let x = noise(48000);
        let rev: Vec<f32> = x.iter().rev().copied().collect();
        let y = mix(&p, &x, &rev);
        let level = rms(&y[9600..43200]) / rms(&x[9600..43200]);
        assert!((20.0 * level.log10()).abs() < 0.3, "{:.2} dB against the outgoing song alone", 20.0 * level.log10());
    }

    #[test]
    fn a_wide_filtered_intro_does_not_pull_down_the_outgoing_song() {
        let mut p = plan();
        (p.out_fade_start_ms, p.in_fade_end_ms) = (1000, 0);
        p.in_low_pass = Some(Sweep { start_ms: 0, end_ms: 1000, from_hz: 200.0, to_hz: 200.0 });
        let mut out: Vec<_> = sine(440.0, 48000).into_iter().flat_map(|x| [x, x]).collect();
        let wide: Vec<_> = sine(4000.0, 48000).into_iter().flat_map(|x| [x, -x]).collect();
        let level = rms(&out);
        let mut mixer = Mixer::new(48000, 2);
        mixer.configure(&p);
        mixer.process(&mut out, &wide);
        let db = 20.0 * (rms(&out[43200..52800]) / level).log10();
        assert!(db.abs() < 0.3, "{db:+.2} dB");
    }

    #[test]
    fn different_bass_notes_keep_their_level_on_a_matched_beat() {
        let mut p = plan();
        p.kind = TransitionKind::BeatMatched;
        (p.out_fade_start_ms, p.in_fade_end_ms) = (1000, 0);
        p.bass_swap = Some(BassSwap { at_ms: 250, len_ms: 500, cut_hz: 400.0 });
        // Check the sub-bass and the octave just below the crossover.
        for (out, inc) in [(50.0, 80.0), (320.0, 300.0)] {
            let a = sine(out, 48000);
            let y = mix(&p, &a, &sine(inc, 48000));
            for part in y.as_chunks::<4800>().0 {
                let db = 20.0 * (rms(part) / rms(&a)).log10();
                assert!(db.abs() < 0.6, "{out} to {inc} Hz: {db:+.2} dB");
            }
        }
    }

    #[test]
    fn a_quiet_pickup_does_not_turn_the_band_down_before_the_hit() {
        let mut p = plan();
        p.kind = TransitionKind::ReverbWash;
        p.fade_curve = FadeCurve::SineSquared;
        (p.out_fade_start_ms, p.in_fade_end_ms) = (800, 300);
        p.bass_swap = Some(BassSwap { at_ms: 750, len_ms: 100, cut_hz: 180.0 });
        let plain = TransitionPlan { kind: TransitionKind::MixRampFade, ..p.clone() };
        assert!(!plain.sounds_same(&p), "the wash engages pickup balancing");
        let old = sine(1000.0, 48000);
        let mut next = sine(1400.0, old.len());
        let check = |x: &[f32]| {
            let body = 19_200..33_600;
            let heard = mix(&p, &old, x);
            let db = 20.0 * (rms(&heard[body.clone()]) / rms(&old[body])).log10();
            assert!(db.abs() < 0.3, "the two open faders changed the level by {db:.2} dB");
        };
        check(&next);
        for sample in &mut next[..36_000] { *sample *= 0.08; }
        check(&next);
    }

    /// The next song's drumless opening comes up in the first second under an ending still at its own level, which is let
    /// go over 3 to 3.6 s.
    fn pad() -> TransitionPlan {
        let mut p = plan();
        p.kind = TransitionKind::BeatlessBlend;
        p.duration_ms = 4000;
        (p.in_fade_end_ms, p.out_fade_start_ms, p.out_fade_end_ms) = (1000, 3000, 3600);
        p
    }

    /// The same fades with nothing measured.
    fn by_faders(p: &TransitionPlan) -> TransitionPlan {
        TransitionPlan { kind: TransitionKind::EqualPowerFade, ..p.clone() }
    }

    fn scaled(x: &[f32], db: f64) -> Vec<f32> {
        x.iter().map(|v| (f64::from(*v) * db_to_gain(db)) as f32).collect()
    }

    /// `x` against `y` from `from` to `to` ms, dB.
    fn against(x: &[f32], y: &[f32], from: usize, to: usize) -> f64 {
        20.0 * (rms(&x[from * 48..to * 48]) / rms(&y[from * 48..to * 48])).log10()
    }

    /// Two open faders used to take 3 dB off an ending, however quiet the opening under it.
    #[test]
    fn a_quiet_pad_leaves_the_ending_at_its_own_level() {
        let old = scaled(&sine(1000.0, 192_000), -8.0);
        for under in [6.0, 10.0, 20.0, 40.0] {
            let pad = scaled(&sine(1400.0, old.len()), -8.0 - under);
            let db = against(&mix(&pad_plan_with_filter(), &old, &pad), &old, 1100, 2900);
            assert!(db.abs() < 0.3, "a pad {under} dB under the ending moved it by {db:.2} dB");
        }
        // Its bass counts too: nothing hands the lows over here.
        let drone = sine(60.0, old.len());
        let db = against(&mix(&pad(), &drone, &drone.iter().map(|x| -x).collect::<Vec<_>>()), &drone, 1100, 2900);
        assert!(db < -60.0, "two equal drones are weighed alike, {db:.1} dB");
        let db = against(&mix(&pad(), &drone, &sine(90.0, old.len())), &drone, 1100, 2900);
        assert!(db.abs() < 0.3, "two drones play as loud as one, not {db:.2} dB over it");
    }

    /// As the planner writes it, with the ending's lows rising away as it goes.
    fn pad_plan_with_filter() -> TransitionPlan {
        TransitionPlan { high_pass: Some(Sweep { start_ms: 3000, end_ms: 3600, from_hz: 24.0, to_hz: 500.0 }), ..pad() }
    }

    /// Whichever is louder, the two play as loud as it would alone. Alike, they are held as far as the faders say.
    #[test]
    fn an_equal_or_louder_pad_plays_as_loud_as_the_louder_song() {
        let old = scaled(&sine(1000.0, 192_000), -12.0);
        for over in [0.0, 3.0, 6.0, 12.0] {
            let pad_song = scaled(&sine(1400.0, old.len()), -12.0 + over);
            let db = against(&mix(&pad(), &old, &pad_song), &pad_song, 1100, 2900);
            assert!(db.abs() < 0.3, "a pad {over} dB over the ending is heard {db:.2} dB off its own level");
        }
        let alike = scaled(&sine(1400.0, old.len()), -12.0);
        let (now, faders) = (mix(&pad(), &old, &alike), mix(&by_faders(&pad()), &old, &alike));
        assert!(against(&now, &faders, 1100, 2900).abs() < 0.1, "two songs as loud as each other keep the headroom they had");
    }

    /// Silence on either deck costs the other nothing, and nothing divides by it.
    #[test]
    fn a_silent_deck_leaves_the_other_song_alone() {
        let (song, none) = (sine(1000.0, 192_000), vec![0f32; 192_000]);
        assert!(against(&mix(&pad(), &song, &none), &song, 100, 2900).abs() < 0.01);
        assert!(against(&mix(&pad(), &none, &song), &song, 1100, 3900).abs() < 0.01);
        assert!(mix(&pad(), &none, &none).iter().all(|&x| x == 0.0));
        // A few samples of either, down to the least a float holds.
        for (a, b) in [(1e-30f32, 1.0f32), (1.0, 1e-30), (1e-30, 1e-30), (f32::MIN_POSITIVE, f32::MIN_POSITIVE)] {
            let mix = mix(&pad(), &vec![a; 192_000], &vec![b; 192_000]);
            assert!(mix.iter().all(|x| x.is_finite() && x.abs() <= 1.0), "{a:e} and {b:e}");
        }
    }

    /// The headroom taken from a steady 1 kHz `old` song every millisecond, dB, under `pad`.
    fn headroom(p: &TransitionPlan, old: &[f32], pad: &[f32]) -> Vec<f64> {
        let mut m = Mixer::new(RATE as u32, 1);
        m.configure(p);
        let mut y = old.to_vec();
        y.chunks_mut(48).zip(pad.chunks(48)).map(|(o, i)| {
            m.process(o, i);
            20.0 * m.fades.to.held.log10()
        }).collect()
    }

    /// A rest in either song is not the end of it: the hold lets go slowly, comes back without a step, and is
    /// never more than the faders' own nor a boost.
    #[test]
    fn rests_and_edges_move_the_headroom_smoothly() {
        let song = scaled(&sine(1000.0, 192_000), -10.0);
        let quiet = scaled(&song, -10.0);
        let rest = |x: &[f32], from: usize, to: usize| {
            let mut x = x.to_vec();
            x[from * 48..to * 48].fill(0.0);
            x
        };
        for (old, inc) in [
            (song.clone(), quiet.clone()), (quiet.clone(), song.clone()), (song.clone(), song.clone()),
            (rest(&song, 1500, 1900), quiet.clone()), (song.clone(), rest(&quiet, 1500, 1900)), (rest(&song, 1500, 1900), song.clone()),
            (rest(&song, 0, 2000), song.clone()), (song.clone(), rest(&song, 0, 2000)),
        ] {
            let (now, faders) = (headroom(&pad(), &old, &inc), headroom(&by_faders(&pad()), &old, &inc));
            assert!(now.iter().zip(&faders).all(|(x, least)| *x <= 0.0 && *x >= least - 1e-9), "between the faders' hold and none");
            let step = now.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f64::max);
            assert!(step < 0.12, "{step:.3} dB in a millisecond");
            assert_eq!((now[0].abs() < 0.05, *now.last().unwrap()), (true, 0.0), "whole at both ends");
        }
        // 400 ms of rest in a steady ending gives back less than half a dB of what an equally loud pad takes.
        let held = headroom(&pad(), &rest(&song, 1500, 1900), &song);
        assert!((held[1890] - held[1490]).abs() < 0.6, "{:.2} dB", held[1890] - held[1490]);
        // While a steady pad comes up, the hold only grows.
        let held = headroom(&pad(), &song, &quiet);
        assert!(held[100..1000].windows(2).all(|w| w[1] <= w[0] + 1e-3), "it does not waver as the pad comes up");
    }

    /// Less headroom must not clip: full-scale hits in both songs at once stay under full scale, in shape.
    #[test]
    fn a_pad_under_full_scale_hits_does_not_clip() {
        let hits = |every: usize, tone: f64| -> Vec<f32> {
            (0..192_000).map(|i| (((i % every) as f64 / -2400.0).exp() * (2.0 * PI * tone * i as f64 / RATE).cos()) as f32).collect()
        };
        let old = hits(24_000, 100.0);
        for under in [0.0, 6.0, 10.0] {
            let pad_song = scaled(&hits(24_000, 100.0), -under);
            let heard = mix(&pad(), &old, &pad_song);
            assert!(heard.iter().all(|x| x.is_finite() && x.abs() <= 1.0), "under full scale with the pad {under} dB down");
            assert!(heard.windows(3).filter(|w| w[0] == w[1] && w[1] == w[2] && w[1].abs() > 0.9).count() == 0, "no flat top");
        }
    }

    /// Entered in the middle, a short overlap and one with a deck that opens at once end on the next song as it is.
    #[test]
    fn a_short_or_late_pad_is_finite_and_ends_on_the_next_song() {
        let old = sine(1000.0, 192_000);
        let pad_song = scaled(&sine(1400.0, old.len()), -10.0);
        for (duration, fade_in, from, to) in [(4000, 1000, 3000, 3600), (600, 0, 300, 500), (12, 2, 4, 8), (1, 0, 0, 0), (0, 0, 0, 0)] {
            let mut p = pad();
            p.duration_ms = duration;
            (p.in_fade_end_ms, p.out_fade_start_ms, p.out_fade_end_ms) = (fade_in, from, to);
            for enter in [0, duration as u64 * 24, duration as u64 * 47] {
                let mut m = Mixer::new(RATE as u32, 1);
                m.configure(&p);
                m.enter(enter);
                let mut y = old.clone();
                m.process(&mut y, &pad_song);
                let end = (duration as u64 * 48).saturating_sub(enter) as usize;
                assert!(y.iter().all(|x| x.is_finite() && x.abs() <= 1.0));
                assert_eq!(y[end..], pad_song[end..], "{duration} ms entered at {enter}");
            }
        }
    }

    /// Only a drumless opening under an ending still at full level is weighed. Every other mix keeps its headroom to the bit.
    #[test]
    fn other_fades_keep_their_headroom() {
        let old = sine(1000.0, 192_000);
        let quiet = scaled(&sine(1400.0, old.len()), -10.0);
        let swap = Some(BassSwap { at_ms: 2000, len_ms: 200, cut_hz: 180.0 });
        let crossing = |kind| TransitionPlan { kind, in_fade_end_ms: 2400, out_fade_start_ms: 1600, ..pad() };
        for (p, like) in [
            (TransitionPlan { kind: TransitionKind::MixRampFade, ..pad() }, by_faders(&pad())),
            (TransitionPlan { kind: TransitionKind::FilterRide, ..pad() }, by_faders(&pad())),
            (TransitionPlan { bass_swap: swap, ..pad() }, TransitionPlan { bass_swap: swap, ..by_faders(&pad()) }),
            (crossing(TransitionKind::BeatlessBlend), crossing(TransitionKind::EqualPowerFade)),
        ] {
            assert!(!balance_pad(&p));
            assert_eq!(mix(&p, &old, &quiet), mix(&like, &old, &quiet), "{:?}", p.kind);
        }
        assert!(balance_pad(&pad()));
    }

    /// A deck too quiet to measure counts in full in either sample format: an incoming deck of a couple of 16-bit steps,
    /// low-passed, holds the outgoing song down as far in 16-bit samples as in float ones.
    #[test]
    fn too_quiet_to_tell_is_one_level_in_either_format() {
        let mut p = plan();
        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (1000, 1000, 0, 0);
        p.in_low_pass = Some(Sweep { start_ms: 0, end_ms: 1000, from_hz: 200.0, to_hz: 200.0 });
        let tone: Vec<i16> = sine(440.0, 48000).iter().map(|v| (v * 32767.0).round() as i16).collect();
        let hiss: Vec<i16> = noise(48000).iter().map(|v| (v * 5.0).round() as i16).collect();
        let float = |x: &[i16]| -> Vec<f32> { x.iter().map(|v| *v as f32 / 32768.0).collect() };
        let in_float = mix(&p, &float(&tone), &float(&hiss));
        let mut m = Mixer::new(RATE as u32, 1);
        m.configure(&p);
        let mut in_16 = tone.clone();
        m.process(&mut in_16, &hiss);
        let off = in_float.iter().zip(&in_16).map(|(f, s)| (*f as f64 * 32768.0 - *s as f64).abs()).fold(0.0, f64::max);
        assert!(off < 2.0, "16-bit samples {off:.0} steps off float ones");
    }

    /// A ride's incoming high-pass opens late in the lead: the deck is thin from where it comes in, not whole until
    /// its sweep starts.
    #[test]
    fn an_incoming_sweep_filters_from_where_its_deck_comes_in() {
        let mut p = plan();
        p.duration_ms = 2000;
        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (2000, 2000, 0, 2000);
        let (zeros, tone) = (vec![0f32; 96000], sine(300.0, 96000));
        let whole = mix(&p, &zeros, &tone);
        p.in_high_pass = Some(Sweep { start_ms: 1000, end_ms: 2000, from_hz: 2_400.0, to_hz: 20.0 });
        let thin = mix(&p, &zeros, &tone);
        let held = rms(&thin[9600..43200]) / rms(&whole[9600..43200]);
        assert!(held < 0.02, "300 Hz held out before the sweep: {held}");
        let jump = thin.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0f32, f32::max);
        assert!(jump < 0.5 * 2.0 * std::f32::consts::PI * 300.0 / 48000.0 * 1.2, "no clicks: {jump}");
    }

    /// A brake's incoming low-pass, on from where its deck comes in: the deck was silent before, so none of its highs
    /// leak through while the filter would fade in.
    #[test]
    fn an_incoming_filter_is_whole_from_where_its_deck_comes_in() {
        let mut p = plan();
        p.duration_ms = 2500;
        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (0, 1767, 1767, 1988);
        p.in_low_pass = Some(Sweep { start_ms: 1767, end_ms: 2400, from_hz: 800.0, to_hz: 18_000.0 });
        let (zeros, hats) = (vec![0f32; 120_000], sine(10_000.0, 120_000));
        let y = mix(&p, &zeros, &hats);
        let leak = 20.0 * (tone_level(&y[84_816..87_216], 10_000.0) / 0.5).log10();
        assert!(leak < -60.0, "10 kHz in the deck's first 50 ms: {leak:.1} dB");
    }

    /// An incoming deck's filter is out on the mix's last frame, whatever its sweep: past the mix the incoming song
    /// plays untouched, and nothing changes there.
    #[test]
    fn an_incoming_filter_is_out_by_the_mixs_end() {
        let low = Sweep { start_ms: 0, end_ms: 1000, from_hz: 250.0, to_hz: 18_000.0 };
        let high = Sweep { start_ms: 0, end_ms: 1000, from_hz: 1_200.0, to_hz: 300.0 };
        let (zeros, x) = (vec![0f32; 48000], noise(48000));
        let plain = mix(&plan(), &zeros, &x);
        for (in_low_pass, in_high_pass) in [(Some(low), None), (None, Some(high))] {
            let y = mix(&TransitionPlan { in_low_pass, in_high_pass, ..plan() }, &zeros, &x);
            assert_eq!(y[47999], plain[47999], "{in_low_pass:?} {in_high_pass:?}");
        }
    }

    #[test]
    fn mid_dip_is_a_half_sine_on_the_named_decks() {
        let zeros = vec![0f32; 48000];
        let tone = sine(1_000.0, 48000);
        for (outgoing, incoming) in [(false, true), (true, false), (true, true)] {
            // Listen to each deck alone, including the one meant to stay untouched.
            for (ms, out, inc, affected) in [(1000, &tone, &zeros, outgoing), (0, &zeros, &tone, incoming)] {
                let mut p = plan();
                (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (ms, ms, ms, ms);
                p.mid_dip = Some(MidDip { window: Window { start_ms: 0, end_ms: 1000 }, db: -6.0, hz: 1_000.0, outgoing, incoming });
                let y = mix(&p, out, inc);
                let db = |a: usize, b: usize| 20.0 * (rms(&y[a..b]) / rms(&tone[a..b])).log10();
                let expected = if affected { -6.0 } else { 0.0 };
                assert!((db(22800, 25200) - expected).abs() < 0.3, "out={outgoing}, in={incoming}, switch at {ms} ms: {:.2} dB in the middle", db(22800, 25200));
                assert!(db(0, 240).abs() < 0.2 && db(47760, 48000).abs() < 0.2, "out={outgoing}, in={incoming}, switch at {ms} ms: none at the ends");
            }
        }
    }

    /// Each knob turns its own band of its own deck, and leaves the other bands and the other song alone.
    #[test]
    fn a_band_is_cut_on_one_deck_alone() {
        use crate::types::{BandMove, DeckEq};
        let cut = Some(BandMove { window: Window { start_ms: 200, end_ms: 400 }, db: -60.0 });
        let quiet = vec![0.0; 48000];
        for (band, eq) in [DeckEq { low: cut, ..Default::default() }, DeckEq { mid: cut, ..Default::default() }, DeckEq { high: cut, ..Default::default() }].into_iter().enumerate() {
            for (n, hz) in [50.0, 750.0, 11_000.0].into_iter().enumerate() {
                let tone = sine(hz, 48000);
                for (incoming, on_incoming) in [(false, false), (true, true), (false, true), (true, false)] {
                    // Only the deck that plays has its fader up.
                    let mut p = outgoing_only(1000);
                    if incoming {
                        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (0, 0, 0, 0);
                    }
                    if on_incoming { p.in_eq = Some(eq) } else { p.out_eq = Some(eq) }
                    let y = if incoming { mix(&p, &quiet, &tone) } else { mix(&p, &tone, &quiet) };
                    let db = |from: usize, to: usize| 20.0 * (rms(&y[from * 48..to * 48]) / rms(&tone)).log10();
                    let (turned, open) = if incoming { (db(100, 200), db(450, 990)) } else { (db(450, 990), db(0, 190)) };
                    let at = format!("knob {band}, {hz} Hz, plays incoming {incoming}, turned on incoming {on_incoming}: {turned:.1} dB, open {open:.2} dB");
                    assert!(open.abs() < 0.1, "{at}");
                    if incoming != on_incoming {
                        assert!(turned.abs() < 0.1, "{at}");
                    } else if n == band {
                        assert!(turned < -20.0, "{at}");
                    } else {
                        assert!(turned > -1.5, "{at}");
                    }
                }
            }
        }
    }

    /// The noise climbs in level and pitch against the music, and is silent once its window is over.
    #[test]
    fn noise_climbs_to_the_landing_and_stops() {
        let music = sine(200.0, 4 * 48000);
        let mut p = outgoing_only(4000);
        let dry = mix(&p, &music, &music);
        p.noise = Some(crate::types::NoiseSweep { window: Window { start_ms: 500, end_ms: 3000 }, from_hz: 400.0, to_hz: 8000.0, db: -12.0 });
        for loud in [1.0, 0.1] {
            let quieter = |x: &[f32]| x.iter().map(|v| v * loud).collect::<Vec<_>>();
            let y = mix(&p, &quieter(&music), &quieter(&music));
            let noise: Vec<f32> = y.iter().zip(quieter(&dry)).map(|(y, d)| y - d).collect();
            let db = |from: usize, to: usize| 20.0 * (rms(&noise[from * 48..to * 48]) / rms(&quieter(&music))).log10();
            assert!((db(2900, 3000) + 12.0).abs() < 2.0, "{:.1} dB as it lands", db(2900, 3000));
            assert!(db(1000, 1100) < db(2000, 2100) - 8.0 && db(2000, 2100) < db(2900, 3000) - 8.0, "it climbs");
            assert!(rms(&noise[..500 * 48]) == 0.0 && rms(&noise[3015 * 48..]) == 0.0, "nothing before or after");
            let bright = |x: &[f32]| x.windows(2).map(|w| ((w[1] - w[0]) as f64).powi(2)).sum::<f64>() / x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>();
            assert!(bright(&noise[2800 * 48..3000 * 48]) > 5.0 * bright(&noise[600 * 48..800 * 48]), "it rises in pitch");
        }
    }

    /// Over a song that rings out the noise is most of what is heard, so it does not go down with it.
    #[test]
    fn noise_climbs_over_a_song_that_rings_out() {
        let music = sine(200.0, 4 * 48000);
        let ringing: Vec<f32> = music.iter().enumerate().map(|(i, x)| if i < 48000 { *x } else { x * 10f32.powf(-((i - 48000) as f32) / 48000.0) }).collect();
        let mut p = outgoing_only(4000);
        let dry = mix(&p, &ringing, &music);
        p.noise = Some(crate::types::NoiseSweep { window: Window { start_ms: 1000, end_ms: 3000 }, from_hz: 400.0, to_hz: 8000.0, db: -12.0 });
        let noise: Vec<f32> = mix(&p, &ringing, &music).iter().zip(&dry).map(|(y, d)| y - d).collect();
        let db = 20.0 * (rms(&noise[2900 * 48..3000 * 48]) / rms(&music)).log10();
        assert!((db + 12.0).abs() < 2.0, "{db:.1} dB as it lands");
    }

    /// A band handed over in one window holds its level, and the incoming song leaves the mix as it is on its own.
    #[test]
    fn three_bands_change_hands_one_after_the_other() {
        use crate::types::{BandMove, DeckEq};
        let hand = |start_ms, end_ms| Some(BandMove { window: Window { start_ms, end_ms }, db: -60.0 });
        let eq = Some(DeckEq { high: hand(500, 1500), mid: hand(1500, 2500), low: hand(2500, 3000) });
        let mut p = plan();
        p.duration_ms = 4000;
        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (3000, 3999, 0, 1);
        (p.out_eq, p.in_eq) = (eq, eq);
        let a = noise(4 * 48000);
        let b: Vec<f32> = noise(5 * 48000)[48000..].to_vec();
        let y = mix(&p, &a, &b);
        let level = |ms: usize| 20.0 * (rms(&y[ms * 48..(ms + 250) * 48]) / rms(&a)).log10();
        for ms in (0..3750).step_by(250) {
            assert!(level(ms).abs() < 1.5, "{:.2} dB at {ms} ms", level(ms));
        }
        let end = 3995 * 48;
        assert!(y[end..].iter().zip(&b[end..]).all(|(y, b)| (y - b).abs() < 0.01), "a step where the mix ends");
    }

    /// A sweep's, the mid dip's or a send's window that starts before the mix starts at its first frame and keeps its
    /// own end.
    #[test]
    fn a_window_from_before_the_mix_keeps_its_end() {
        let with = |start_ms: i64| {
            let w = Window { start_ms, end_ms: 827 };
            [
                ("sweep", TransitionPlan { low_pass: Some(Sweep { start_ms, end_ms: 827, from_hz: 18_000.0, to_hz: 300.0 }), ..outgoing_only(1103) }),
                ("mid dip", TransitionPlan { mid_dip: Some(MidDip { window: w, db: -6.0, hz: 1_000.0, outgoing: true, incoming: false }), ..outgoing_only(1103) }),
                ("echo", TransitionPlan { echo: echo(Some(w), None, None), ..outgoing_only(1103) }),
                ("reverb", TransitionPlan { reverb: reverb(w, 2.0), ..outgoing_only(1103) }),
            ]
        };
        let (x, zeros) = (noise(52944), vec![0f32; 52944]);
        for ((name, early), (_, from_start)) in with(-276).iter().zip(with(0)) {
            let (a, b) = (mix(early, &x, &zeros), mix(&from_start, &x, &zeros));
            let off = a.iter().zip(&b).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
            assert!(off == 0.0, "the {name} from before the mix is {off} off the one from its start");
        }
    }

    /// One delay, a little feedback, the repeats at full level.
    fn echo(send: Option<Window>, band: Option<Band>, duck: Option<Duck>) -> Option<Echo> {
        Some(Echo { delay_ms: 250, feedback: 0.5, wet_db: 0.0, send, band, duck })
    }

    #[test]
    fn echo_repeats_only_what_its_window_sends() {
        let mut p = outgoing_only(2000);
        p.echo = echo(Some(Window { start_ms: 0, end_ms: 300 }), None, None);
        let click = |ms: usize| {
            let mut x = vec![0f32; 96000];
            x[ms * 48] = 0.5;
            x
        };
        let y = mix(&p, &click(100), &vec![0f32; 96000]);
        assert!((y[16800] - 0.5).abs() < 1e-6 && (y[28800] - 0.25).abs() < 1e-6, "sent inside: repeated at 350 and 600 ms");
        let y = mix(&p, &click(500), &vec![0f32; 96000]);
        assert!(y[24001..].iter().all(|v| *v == 0.0), "sent outside: never repeated");
    }

    /// The repeats of a 250 ms tone, against an echo with no band.
    fn kept_by_band(hz: f64, band: Band) -> f64 {
        let p = outgoing_only(2000);
        let tone = burst(sine(hz, 96000), 250);
        let repeats = |band| rms(&mix(&TransitionPlan { echo: echo(None, band, None), ..p.clone() }, &tone, &vec![0f32; 96000])[14400..62400]);
        repeats(Some(band)) / repeats(None)
    }

    #[test]
    fn band_keeps_the_repeats_in_the_mids() {
        let band = Band { low_hz: 250.0, high_hz: 3_500.0 };
        for (hz, kept) in [(60.0, false), (1_000.0, true), (10_000.0, false)] {
            let k = kept_by_band(hz, band);
            assert!(if kept { k > 0.9 } else { k < 0.1 }, "{hz} Hz: {k:.3} of the repeats kept");
        }
    }

    #[test]
    fn duck_holds_the_repeats_down() {
        let mut p = outgoing_only(3000);
        p.echo = Some(Echo { feedback: 0.8, ..echo(None, None, None).unwrap() });
        let tone = burst(sine(1_000.0, 144000), 250);
        let zeros = vec![0f32; 144000];
        let free = mix(&p, &tone, &zeros);
        p.echo = Some(Echo { duck: Some(Duck { at_ms: 1000, len_ms: 100, db: -12.0 }), ..p.echo.unwrap() });
        let ducked = mix(&p, &tone, &zeros);
        let ratio = |a: usize, b: usize| rms(&ducked[a * 48..b * 48]) / rms(&free[a * 48..b * 48]);
        assert!((ratio(500, 950) - 1.0).abs() < 1e-6, "untouched before: {}", ratio(500, 950));
        assert!((ratio(1100, 2500) - db_to_gain(-12.0)).abs() < 0.005, "12 dB down after: {}", ratio(1100, 2500));
    }

    /// An echo-out hands the bass over like any other mix: the incoming bass comes in at the swap, and the outgoing
    /// lows taken away before the echo are not repeated, while its mids are.
    #[test]
    fn echo_and_bass_swap_work_together() {
        let mut p = plan();
        p.duration_ms = 2000;
        (p.out_fade_start_ms, p.out_fade_end_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (0, 500, 0, 0);
        p.echo = echo(None, None, None);
        p.bass_swap = Some(BassSwap { at_ms: 1000, len_ms: 100, cut_hz: 200.0 });
        let zeros = vec![0f32; 96000];
        let bass = sine(50.0, 96000);
        let y = mix(&p, &zeros, &bass);
        assert!(rms(&y[9600..19200]) / rms(&bass) < 0.03, "the incoming bass waits while the outgoing deck is heard");
        assert!((rms(&y[28800..91200]) / rms(&bass) - 1.0).abs() < 0.02, "and is whole once that deck is gone, before the swap");
        // The swap at the start: the outgoing lows are gone before they reach the echo, its mids are not.
        let swapped = TransitionPlan { bass_swap: Some(BassSwap { at_ms: 0, len_ms: 1, cut_hz: 200.0 }), ..p.clone() };
        let unswapped = TransitionPlan { bass_swap: None, ..p };
        let kept = |x: &[f32]| rms(&mix(&swapped, x, &zeros)[28800..43200]) / rms(&mix(&unswapped, x, &zeros)[28800..43200]);
        assert!(kept(&bass) < 0.05, "{} of the outgoing bass repeated", kept(&bass));
        assert!(kept(&sine(1_000.0, 96000)) > 0.9, "{} of the outgoing mids repeated", kept(&sine(1_000.0, 96000)));
    }

    #[test]
    fn one_hit_bounces_in_stereo_and_folds_back_to_the_mono_echo() {
        let mut p = outgoing_only(1500);
        p.echo = echo(Some(Window { start_ms: 0, end_ms: 150 }), None, None);
        let delay = p.echo.unwrap().delay_ms as usize * 48;
        let x = burst(sine(1_000.0, 72_000), 100);
        let mono = mix(&p, &x, &vec![0.0; x.len()]);
        let mut stereo: Vec<_> = x.iter().flat_map(|&v| [v, v]).collect();
        let mut m = Mixer::new(RATE as u32, 2);
        m.configure(&p);
        for block in stereo.chunks_mut(254) {
            m.process(block, &[0.0; 254]);
        }
        let frames = stereo.as_chunks::<2>().0;
        for (frame, sample) in frames.iter().zip(mono) {
            assert!((0.5 * (frame[0] + frame[1]) - sample).abs() < 1e-6);
        }
        for (k, side) in [(1, 0), (2, 1)] {
            let tap = &frames[k * delay..k * delay + 4800];
            let peak = |c: usize| tap.iter().map(|f| f[c].abs()).fold(0.0, f32::max);
            assert!(peak(side) > 2.0 * peak(1 - side));
        }
    }

    #[test]
    fn a_reverb_makes_room_for_the_new_song_then_recovers_between_phrases() {
        let mut p = outgoing_only(3000);
        (p.in_fade_start_ms, p.in_fade_end_ms) = (0, 0);
        p.reverb = reverb(Window { start_ms: 0, end_ms: 300 }, 4.0);
        let x = burst(sine(900.0, 144_000), 300);
        let mut incoming = vec![0.0; x.len()];
        incoming[24_000..48_000].copy_from_slice(&sine(330.0, 24_000));
        let tail = mix(&p, &x, &vec![0.0; x.len()]);
        let dry = mix(&p, &vec![0.0; x.len()], &incoming);
        let wet: Vec<_> = mix(&p, &x, &incoming).iter().zip(dry).map(|(a, b)| a - b).collect();
        let ratio = |a: usize, b: usize| rms(&wet[a..b]) / rms(&tail[a..b]);
        assert!((ratio(16_000, 24_000) - 1.0).abs() < 0.001);
        assert!(ratio(30_000, 48_000) < 0.8);
        assert!(ratio(78_000, 90_000) > 0.98);
    }

    #[test]
    fn room_freeze_edges_do_not_click() {
        let mut p = outgoing_only(4_000);
        p.reverb = reverb(Window { start_ms: 0, end_ms: 500 }, 2.4);
        p.reverb.as_mut().unwrap().freeze_ms = 2_000;
        let source = burst(sine(630.0, 192_000), 500);
        let y = mix(&p, &source, &vec![0.0; source.len()]);
        // A step in a comb's feedback comes back one delay later.
        // Third differences suppress the smooth 630 Hz carrier.
        let spike = |ms: usize| {
            let reflections = &y[(ms + 24) * 48..(ms + 38) * 48];
            let peak = reflections.windows(4).map(|w| (w[3] - w[0] - 3.0 * (w[2] - w[1])).abs()).fold(0.0, f32::max);
            f64::from(peak) / rms(reflections)
        };
        let edges = [spike(500), spike(2500)];
        assert!(edges.iter().all(|&x| x < 0.01), "freeze and release spikes relative to RMS {edges:?}");
    }

    #[test]
    fn a_lift_and_an_opposing_reflection_share_one_pcm16_ceiling() {
        let format = Format { rate: 48_000, channels: 1, encoding: Encoding::Pcm16 };
        let mut p = outgoing_only(2000);
        (p.out_fade_start_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (1800, 0, 300);
        p.room_tail_ms = 600;
        p.reverb = reverb(Window { start_ms: 500, end_ms: 2000 }, 4.0);
        p.fader_ride = Some(crate::types::FaderRide {
            approach: None, outgoing: false, db: 1.0, window: Window { start_ms: 2000, end_ms: 3000 },
        });
        let prepare = || {
            let mut mixer = Mixer::new(48_000, 1);
            mixer.configure(&p);
            let mut old: Vec<_> = sine(520.0, 96_000).into_iter().map(|x| i16::from_f64(f64::from(x) * i16::FULL)).collect();
            mixer.process(&mut old, &vec![0i16; 96_000]);
            mixer
        };
        let mut reference = prepare();
        let r = reference.reverb.as_ref().unwrap();
        let (wet, _) = reference.room.run(r, 0.0, 0.0);
        let input = if wet > 0.0 { -29_204i16 } else { 29_204i16 };
        let dry = input.to_f64() * db_to_gain(1.0);
        let duck = reference.return_duck.as_mut().unwrap().gain(&[0.0], &[dry]);
        let added = wet * duck * if r.wash { 1.0 } else { r.wet };
        let expected = i16::from_f64(limit(dry + added, i16::FULL, 1.0 / i16::FULL));
        assert!(added.abs() > 2.0);
        let mut mixer = prepare();
        let mut release = mixer.release(format).unwrap();
        let mut block = input.to_le_bytes().repeat(32_000);
        assert!(release.apply(&mut block, format, Some(&mut mixer)));
        assert_eq!(i16::from_le_bytes(block.as_chunks::<2>().0[0]), expected);
        assert!(!release.ringing());
        assert!((release.gain.unwrap().db - 1.0 / 3.0).abs() < 1e-9);
    }

    #[test]
    fn room_return_continues_across_handoff() {
        let mut p = outgoing_only(2000);
        (p.out_fade_start_ms, p.in_fade_start_ms, p.in_fade_end_ms) = (1800, 0, 300);
        p.bass_swap = Some(BassSwap { at_ms: 500, len_ms: 500, cut_hz: 180.0 });
        p.room_tail_ms = 1500;
        p.reverb = Some(Reverb {
            send: Window { start_ms: 500, end_ms: 2000 }, decay_s: 4.0, wet_db: -4.0, low_cut_hz: 300.0,
            freeze_ms: 0, fill_break: false, phrase_db: None, landing_db: None,
        });
        let format = Format { rate: 48000, channels: 2, encoding: Encoding::Float };
        let mut mixer = Mixer::new(48000, 2);
        mixer.configure(&p);
        let mut tone: Vec<_> = sine(520.0, 96_000).into_iter().flat_map(|x| [x, x]).collect();
        mixer.process(&mut tone, &vec![0.0; 192_000]);
        let mut release = mixer.release(format).unwrap();
        let mut bytes = [0; 8];
        release.apply(&mut bytes, format, Some(&mut mixer));
        // Extrapolate one frame of the quiet return from the last two mixed frames.
        for c in 0..2 {
            let last = tone[tone.len() - 2 + c];
            let prev = tone[tone.len() - 4 + c];
            let first = f32::from_le_bytes(bytes.as_chunks::<4>().0[c]);
            assert!((first - last - (last - prev)).abs() < 0.005, "channel {c} at handoff {prev}, {last}, {first}");
        }
    }

    #[test]
    fn a_frozen_room_carries_the_last_accent_then_clears() {
        let mut p = outgoing_only(4_000);
        p.reverb = reverb(Window { start_ms: 0, end_ms: 500 }, 2.4);
        let source = burst(sine(630.0, 192_000), 500);
        let silence = vec![0.0; source.len()];
        let plain = mix(&p, &source, &silence);
        p.reverb.as_mut().unwrap().freeze_ms = 2_000;
        let held = mix(&p, &source, &silence);
        assert_eq!(held[..24_000], plain[..24_000]);
        let last = 96_000..108_000;
        assert!(rms(&held[last.clone()]) > 0.01 && rms(&held[last.clone()]) > 4.0 * rms(&plain[last]));
        assert!(held[178_000..].iter().all(|&x| x == 0.0));
        assert!(held.iter().all(|x| x.is_finite() && x.abs() < 2.0));
        let mut later = source;
        later[30_000..60_000].fill(0.1);
        assert_eq!(mix(&p, &later, &silence)[60_000..], held[60_000..], "only the captured beat can ring");
    }

    #[test]
    fn a_held_chord_returns_to_the_planned_decay() {
        let mut p = outgoing_only(6_000);
        p.reverb = reverb(Window { start_ms: 0, end_ms: 500 }, 6.0);
        p.reverb.as_mut().unwrap().freeze_ms = 2_000;
        let source = burst(sine(630.0, 288_000), 500);
        let y = mix(&p, &source, &vec![0.0; source.len()]);
        // Compare the release with the held note, independent of how
        // much of the original chord the room caught.
        let chord = rms(&y[105_600..120_000]);
        let after = rms(&y[148_800..163_200]) / chord;
        assert!((0.12..0.75).contains(&after), "750 ms into a 6 s decay: {after}");
        assert!(rms(&y[220_800..235_200]) < chord * 0.06);
        assert!(y[264_000..].iter().all(|&x| x == 0.0));
    }

    fn reverb(send: Window, decay_s: f32) -> Option<Reverb> {
        Some(Reverb { send, decay_s, wet_db: 0.0, phrase_db: None, landing_db: None, freeze_ms: 0, fill_break: false, low_cut_hz: 100.0 })
    }

    /// `x` through a band-pass around `hz`, about an octave wide.
    fn band_of(x: &[f32], hz: f64) -> Vec<f32> {
        let (c, mut s) = (Coef::band_pass(RATE, hz, 1.4), [0.0; 2]);
        x.iter().map(|v| c.run(&mut s, *v as f64) as f32).collect()
    }

    /// An impulse's reverb falls 60 dB in the decay time, in the octave around 1 kHz (the highs are damped, so they
    /// fall sooner).
    #[test]
    fn reverb_decays_60_db_in_its_decay_time() {
        for decay in [1.0f32, 2.5] {
            let mut p = outgoing_only(6000);
            p.reverb = reverb(Window { start_ms: 0, end_ms: 6000 }, decay);
            let mut click = vec![0f32; 288000];
            click[1000] = 1.0;
            let mut y = mix(&p, &click, &vec![0f32; 288000]);
            y[1000] = 0.0;
            // Up to the tail's fade.
            let y = band_of(&y[..288000 - (decay as f64 * 250.0 * 48.0) as usize], 1_000.0);
            let rt60 = rt60(&y[1000..].iter().map(|v| *v as f64).collect::<Vec<_>>(), RATE);
            assert!((rt60 / decay as f64 - 1.0).abs() < 0.15, "{decay} s: {rt60:.2} s to 60 dB down");
        }
    }

    #[test]
    fn reverb_rings_on_past_its_send_and_fades_by_the_end() {
        let mut p = outgoing_only(3000);
        p.reverb = reverb(Window { start_ms: 0, end_ms: 300 }, 2.0);
        let hit = burst(noise(144000), 300);
        let y = mix(&p, &hit, &vec![0f32; 144000]);
        let level = |a: usize, b: usize| rms(&y[a * 48..b * 48]) / rms(&hit[..14400]);
        assert!(level(1000, 1100) > 0.01, "rings on after the send closes: {}", level(1000, 1100));
        assert!(level(2995, 3000) < 1e-3 * level(1000, 1100), "faded out by the end: {}", level(2995, 3000));
        // What was played after the send closed is not in it: the same ring with the deck playing on.
        let on = mix(&p, &noise(144000), &vec![0f32; 144000]);
        let dry = noise(144000);
        let ring_on: Vec<f32> = on[48000..52800].iter().zip(&dry[48000..52800]).map(|(y, x)| y - x).collect();
        assert!((rms(&ring_on) / rms(&y[48000..52800]) - 1.0).abs() < 1e-3, "only the send is reverberated");
    }

    #[test]
    fn opening_matches_the_planner_and_leaves_the_downbeat_alone() {
        let mut p = plan();
        p.duration_ms = 3000;
        p.in_fade_end_ms = 2400;
        let quiet = vec![0.01; 144_000];
        let silence = vec![0.0; quiet.len()];
        let ordinary = mix(&p, &silence, &quiet);
        for shape in [Opening::Pickup { lift_db: 18.0, end_ms: 1700 }, Opening::Ramp { from_db: -16.0 }] {
            p.opening = Some(shape);
            let audio = mix(&p, &silence, &quiet);
            let gains = deck_gains(&p);
            for ms in [0, 50, 150, 1000, 1600, 1700, 2700] {
                assert!((audio[ms * 48] as f64 - 0.01 * gains(ms as f64).1).abs() < 0.0001);
            }
            if matches!(shape, Opening::Pickup { .. }) {
                assert!(audio[48_000] > 0.07);
                assert_eq!(audio[1700 * 48..], ordinary[1700 * 48..]);
            } else {
                assert!(audio[48_000] < ordinary[48_000]);
            }
        }
        p.squeeze(2800);
        assert_eq!(p.opening, None);
    }

    #[test]
    fn lifting_a_quiet_line_still_follows_its_crossfade() {
        let mut p = plan();
        p.duration_ms = 5000;
        p.in_fade_end_ms = 3000;
        p.opening = Some(Opening::Lead {
            window: Window { start_ms: 0, end_ms: 4200 }, from_db: 18.0, to_db: 12.0,
        });
        let quiet = vec![0.01; 240_000];
        let heard = mix(&p, &vec![0.0; quiet.len()], &quiet);
        let gain = |ms: usize| heard[ms * 48] * 100.0;
        assert!(gain(150) < 1.0, "the first syllable jumps to {}x", gain(150));
        assert!(gain(750) < gain(1500) && gain(1500) < gain(2400));
        assert!((gain(4250) - 1.0).abs() < 0.001);
        for ms in [50, 150, 750, 1500, 2400, 4000, 4250] {
            assert!((gain(ms) as f64 - deck_gains(&p)(ms as f64).1).abs() < 0.001);
        }
    }

    #[test]
    fn a_quiet_line_waits_for_the_other_voice_and_releases_before_the_band() {
        let mut p = plan();
        p.duration_ms = 6000;
        p.in_fade_end_ms = 1500;
        let quiet = vec![0.01; 288_000];
        let silence = vec![0.0; quiet.len()];
        let ordinary = mix(&p, &silence, &quiet);
        let window = Window { start_ms: 1000, end_ms: 5100 };
        p.opening = Some(Opening::Lead { window, from_db: 18.0, to_db: 10.0 });
        let audio = mix(&p, &silence, &quiet);
        assert_eq!(audio[..48_000], ordinary[..48_000]);
        assert!(audio[1800 * 48] > audio[4400 * 48] && audio[4400 * 48] > 0.03);
        assert_eq!(audio[5100 * 48..], ordinary[5100 * 48..]);
        for ms in [1000, 1300, 1600, 4000, 5000, 5100] {
            let predicted = deck_gains(&p)(ms as f64).1;
            assert!((audio[ms * 48] as f64 - 0.01 * predicted).abs() < 0.0001);
        }
        for db in [f32::NAN, f32::INFINITY, -1.0, 21.0] {
            let invalid = Some(Opening::Lead { window, from_db: db, to_db: 10.0 });
            assert_eq!(pickup(invalid, 1800.0, 0.0), 0.0);
        }
        p.squeeze(4000);
        assert!(p.opening.is_none());
    }

    #[test]
    fn chord_return_only_rings_from_the_old_deck_and_stops_on_time() {
        let mut p = outgoing_only(2000);
        p.room_tail_ms = 600;
        p.reverb = reverb(Window { start_ms: 500, end_ms: 2000 }, 4.0);
        p.in_fade_end_ms = 300;
        p.in_fade_start_ms = 0;
        let render = |old: bool, chunk| {
            let mut mixer = Mixer::new(48000, 1);
            mixer.configure(&p);
            let format = Format { rate: 48000, channels: 1, encoding: Encoding::Float };
            let mut out = if old { noise(96_000) } else { vec![0.0; 96_000] };
            mixer.process(&mut out, &noise(96_000));
            let mut release = mixer.release(format).unwrap();
            let mut bytes = vec![0u8; 36_000 * 4];
            for block in bytes.chunks_mut(chunk) {
                if !release.apply(block, format, Some(&mut mixer)) { break; }
            }
            assert!(!release.ringing());
            bytes.as_chunks().0.iter().map(|&x| f32::from_le_bytes(x)).collect::<Vec<_>>()
        };
        let whole = render(true, 36_000 * 4);
        assert_eq!(whole, render(true, 113 * 4));
        assert!(rms(&whole[..4_800]) > 0.001);
        assert!(whole[28_800..].iter().all(|&x| x == 0.0));
        assert!(render(false, 113 * 4).iter().all(|&x| x == 0.0));
    }

    #[test]
    fn reflections_follow_the_dry_signal_across_buffers_and_stop_on_format_change() {
        let mut p = outgoing_only(2000);
        p.room_tail_ms = 1200;
        p.reverb = Some(Reverb {
            send: Window { start_ms: 0, end_ms: 2000 }, decay_s: 6.0, wet_db: 0.0, low_cut_hz: 180.0,
            freeze_ms: 0, fill_break: true, phrase_db: Some(-18.0), landing_db: Some(-18.0),
        });
        let render = |chunk: usize, rate, encoding| {
            let mut mixer = Mixer::new(48000, 1);
            mixer.configure(&p);
            let mut band = noise(96_000);
            band[80_000..].fill(0.0);
            mixer.process(&mut band, &vec![0.0; 96_000]);
            let mut release = mixer.release(Format { rate: 48000, channels: 1, encoding: Encoding::Float }).unwrap();
            let mut bytes = vec![0u8; 72000 * 4];
            for v in bytes[19200 * 4..].as_chunks_mut::<4>().0 {
                v.copy_from_slice(&1.125f32.to_le_bytes());
            }
            let format = Format { rate, channels: 1, encoding };
            for data in bytes.chunks_mut(chunk * 4) {
                if !release.apply(data, format, Some(&mut mixer)) {
                    break;
                }
            }
            assert!(!release.ringing());
            bytes.as_chunks().0.iter().map(|&x| f32::from_le_bytes(x)).collect::<Vec<_>>()
        };
        let whole = render(72_000, 48_000, Encoding::Float);
        assert_eq!(whole, render(113, 48_000, Encoding::Float));
        assert!(rms(&whole[..12_000]) > 0.001);
        assert!(whole[36000..].iter().all(|&x| x == 1.125));
        for (rate, encoding) in [(44100, Encoding::Float), (48000, Encoding::Pcm16)] {
            assert!(render(200, rate, encoding)[..19200].iter().all(|&x| x == 0.0));
        }
    }

    #[test]
    fn a_quieter_line_is_not_a_break_between_phrases() {
        let mut p = outgoing_only(5000);
        p.reverb = Some(Reverb {
            send: Window { start_ms: 0, end_ms: 5000 }, decay_s: 10.0, wet_db: 0.0,
            low_cut_hz: 250.0, freeze_ms: 0, fill_break: true, phrase_db: Some(-20.0), landing_db: Some(-20.0),
        });
        let mut line = noise(240_000);
        let scale = 0.1 / rms(&line[..48_000]);
        for (i, sample) in line.iter_mut().enumerate() {
            *sample *= scale as f32 * if (48_000..192_000).contains(&i) { 0.4 } else { 1.0 };
        }
        let heard = mix(&p, &line, &vec![0.0; line.len()]);
        let error: Vec<_> = heard.iter().zip(&line).map(|(x, y)| x - y).collect();
        assert!(rms(&error) < 0.001, "a sustained line opened the return at RMS {}", rms(&error));
    }

    #[test]
    fn a_break_fill_stays_dry_until_the_band_stops_and_clears_on_the_next_hit() {
        let mut p = outgoing_only(5000);
        p.reverb = Some(Reverb {
            send: Window { start_ms: 0, end_ms: 2000 }, decay_s: 12.0, wet_db: -3.0, low_cut_hz: 250.0, phrase_db: None, landing_db: None, freeze_ms: 0, fill_break: true,
        });
        let mut band = noise(240_000);
        for x in &mut band {
            *x *= 0.1;
        }
        let silence = vec![0.0; band.len()];
        assert_eq!(mix(&p, &band, &silence), band);
        let reference = rms(&band[48_000..96_000]);
        band[96_000..144_000].fill(0.0);
        let filled = mix(&p, &band, &silence);
        let ring = rms(&filled[108_000..132_000]) / reference;
        assert!((0.08..0.65).contains(&ring), "return relative to the dry band: {ring}");
        let delta: Vec<_> = filled[148_800..].iter().zip(&band[148_800..]).map(|(x, y)| x - y).collect();
        assert!(rms(&delta) < 0.001 * reference);
    }

    #[test]
    fn keep_the_last_note_up_only_while_both_decks_can_be_quiet() {
        let note = burst(sine(940.0, 6 * 48_000), 180);
        let ring = |decay_s, close| {
            let mut p = outgoing_only(6000);
            p.out_fade_start_ms = close;
            p.in_fade_end_ms = 2000;
            p.in_fade_start_ms = 0;
            p.kind = TransitionKind::FilterRide;
            p.reverb = Some(Reverb {
                send: Window { start_ms: 0, end_ms: 6000 }, decay_s, wet_db: 0.0, low_cut_hz: 250.0,
                freeze_ms: 0, fill_break: true, phrase_db: Some(-15.0), landing_db: None,
            });
            let wet = mix(&p, &note, &vec![0.0; note.len()]);
            rms(&wet[4000 * 48..4200 * 48]) / rms(&note[..180 * 48])
        };
        // At four seconds an ordinary ride should leave space for
        // another voice, even if the band has gone completely quiet.
        assert!(ring(10.0, 4000) < 0.22);
        assert!(ring(10.0, 1000) > 0.24);
        assert!(ring(LONG_BREAK_DECAY_S, 4000) > 0.35);
    }

    #[test]
    fn a_measured_phrase_carries_a_fade_at_the_playback_gain() {
        let mut p = outgoing_only(4000);
        p.reverb = Some(Reverb {
            send: Window { start_ms: 0, end_ms: 4000 }, decay_s: 10.0, wet_db: 0.0, low_cut_hz: 250.0,
            freeze_ms: 0, fill_break: true, phrase_db: Some(-20.0), landing_db: None,
        });
        // The mixer joins after the band has already faded to half the
        // preceding phrase's level. It cannot infer that level from the send.
        let mut dry = noise(4 * 48_000);
        for x in &mut dry {
            *x *= 0.18;
        }
        dry[2 * 48_000..3 * 48_000].fill(0.0);
        let hear = |gain: f32| {
            let mut mixer = Mixer::new(48_000, 1);
            mixer.configure(&p);
            mixer.set_phrase_gain(gain);
            let mut y: Vec<_> = dry.iter().map(|x| x * gain).collect();
            mixer.process(&mut y, &vec![0.0; dry.len()]);
            rms(&y[108_000..132_000])
        };
        let band = sine(1000.0, dry.len());
        assert!(mix(&p, &band, &vec![0.0; band.len()]) == band);
        let level = hear(1.0);
        assert!((0.05..0.09).contains(&level), "return RMS {level}");
        assert!((hear(0.25) / level - 0.25).abs() < 0.001);
        assert_eq!(hear(0.0), 0.0);
    }

    #[test]
    fn a_pause_in_the_incoming_pickup_does_not_empty_the_mix() {
        let mut p = outgoing_only(8000);
        p.out_fade_end_ms = 1500;
        p.out_fade_start_ms = 0;
        p.in_fade_start_ms = 0;
        p.in_fade_end_ms = 1500;
        p.reverb = Some(Reverb {
            send: Window { start_ms: 0, end_ms: 8000 }, decay_s: 6.0, wet_db: 0.0, low_cut_hz: 250.0, phrase_db: None, landing_db: None, freeze_ms: 0, fill_break: true,
        });
        let mut pickup = noise(8 * 48_000);
        for x in &mut pickup {
            *x *= 0.1;
        }
        let second = |n| n * 48_000usize..(n + 1) * 48_000;
        pickup[second(5)].fill(0.0);
        // The outgoing song is already silent when the new one rests.
        let heard = mix(&p, &vec![0.0; pickup.len()], &pickup);
        let ratio = rms(&heard[second(5)]) / rms(&pickup[second(4)]);
        assert!((0.5..0.8).contains(&ratio), "fill relative to the pickup: {ratio}");
        assert_eq!(&heard[second(7)], &pickup[second(7)]);
    }

    #[test]
    fn the_return_meets_the_incoming_phrase_before_the_last_quarter_second() {
        let mut p = outgoing_only(4000);
        p.out_fade_start_ms = 1000;
        p.out_fade_end_ms = 1300;
        p.in_fade_start_ms = 1000;
        p.in_fade_end_ms = 1300;
        let loud = noise(4 * 48_000);
        let quiet: Vec<_> = loud.iter().map(|x| 0.04 * x).collect();
        let hear = |mut p: TransitionPlan, landing_db| {
            p.reverb = Some(Reverb {
                send: Window { start_ms: 0, end_ms: 4000 }, decay_s: 10.0, wet_db: 0.0, low_cut_hz: 250.0,
                freeze_ms: 0, fill_break: true, phrase_db: Some(-39.0), landing_db: Some(landing_db),
            });
            mix(&p, &loud, &quiet)
        };
        let soft = hear(p.clone(), -39.0);
        let strong = hear(p, -21.0);
        let early = 96_000..108_000;
        let late = 168_000..180_000;
        let release = rms(&soft[late.clone()]);
        assert!(rms(&soft[early]) > 2.0 * release, "missing the last chord");
        assert!(release < 1.6 * rms(&quiet[late.clone()]), "return still up just before the end");
        assert!(rms(&strong[late]) > 2.0 * release, "a louder entrance should keep its support");
    }

    #[test]
    fn carry_a_quiet_chord_toward_a_loud_entry_without_swelling_above_it() {
        let mut p = outgoing_only(4000);
        // The chord stops one second before the downbeat.
        let chord = burst(noise(4 * 48_000), 3000);
        let level = rms(&chord[..48_000]);
        let db = (20.0 * level.log10()) as f32;
        let mut hear = |landing| {
            p.reverb = Some(Reverb {
                send: Window { start_ms: 0, end_ms: 4000 }, decay_s: 10.0, wet_db: 0.0, low_cut_hz: 250.0,
                freeze_ms: 0, fill_break: true, phrase_db: Some(db), landing_db: Some(landing),
            });
            mix(&p, &chord, &vec![0.0; chord.len()])
        };
        let flat = hear(db);
        let rising = hear(db + 10.0);
        let before = 96_000..108_000;
        let late = 158_400..175_200;
        assert_eq!(flat[before.clone()], rising[before]);
        let carried = rms(&rising[late.clone()]);
        let ordinary = rms(&flat[late]);
        assert!(carried > 1.1 * ordinary && carried <= level, "{ordinary} -> {carried} vs {level}");
        assert!(rising.last().unwrap().abs() < 1e-5);
    }

    #[test]
    fn let_a_quieter_opening_through_as_the_wash_finishes_its_accent() {
        let mut p = outgoing_only(8000);
        p.kind = crate::types::TransitionKind::ReverbWash;
        let loud = burst(noise(8 * 48_000), 1500);
        let db = (20.0 * rms(&loud[..48_000]).log10()) as f32;
        let mut hear = |landing, send_end| {
            p.reverb = Some(Reverb {
                send: Window { start_ms: 0, end_ms: send_end }, decay_s: 6.0, wet_db: -8.0, low_cut_hz: 180.0,
                freeze_ms: 0, fill_break: true, phrase_db: Some(db), landing_db: Some(landing),
            });
            mix(&p, &loud, &vec![0.0; loud.len()])
        };
        let level = hear(db, 1800);
        let quiet = hear(db - 10.0, 1800);
        let held = hear(db - 10.0, 3000);
        let after = 96_000..132_000;
        assert!(rms(&quiet[after.clone()]) < 0.6 * rms(&level[after.clone()]));
        assert!(rms(&held[after.clone()]) > 1.5 * rms(&quiet[after]));
        assert!(rms(&quiet[80_000..90_000]) > 0.05 * rms(&loud[..48_000]));
    }

    #[test]
    fn the_room_fades_into_a_quieter_recording_before_the_mix_ends() {
        let mut p = outgoing_only(8000);
        p.in_fade_start_ms = 0;
        p.in_fade_end_ms = 1000;
        p.out_fade_start_ms = 0;
        p.out_fade_end_ms = 1000;
        p.in_gain_db = 9.0;
        p.reverb = Some(Reverb {
            send: Window { start_ms: 0, end_ms: 8000 }, decay_s: 6.0, wet_db: 0.0, low_cut_hz: 250.0, phrase_db: None, landing_db: None, freeze_ms: 0, fill_break: true,
        });
        let mut intro = noise(8 * 48_000);
        intro[6 * 48_000..].fill(0.0);
        let y = mix(&p, &vec![0.0; intro.len()], &intro);
        let ring = rms(&y[6 * 48_000 + 12_000..7 * 48_000]);
        let release = rms(&y[7 * 48_000 + 24_000..]);
        assert!(ring > 0.01 && release < 0.25 * ring, "{ring} -> {release}");
    }

    #[test]
    fn reverb_is_wet_db_under_a_steady_send_without_its_lows() {
        let mut p = outgoing_only(6000);
        p.reverb = Some(Reverb { send: Window { start_ms: 0, end_ms: 6000 }, decay_s: 1.0, wet_db: -6.0, phrase_db: None, landing_db: None, freeze_ms: 0, fill_break: false, low_cut_hz: 250.0 });
        let zeros = vec![0f32; 288000];
        let wet = |x: &[f32]| {
            let y = mix(&p, x, &zeros);
            let ring: Vec<f32> = y[96000..192000].iter().zip(&x[96000..192000]).map(|(y, x)| y - x).collect();
            rms(&ring) / rms(&x[96000..192000])
        };
        // Mids, which the damping hardly touches.
        let db = 20.0 * wet(&band_of(&noise(288000), 1_000.0)).log10();
        assert!((db + 6.0).abs() < 1.0, "noise reverberated at {db:.1} dB");
        let (low, mid) = (wet(&sine(50.0, 288000)), wet(&sine(1_000.0, 288000)));
        assert!(low < 0.1 * mid, "50 Hz rings {low:.3}, 1 kHz {mid:.3}");
    }

    /// One send in, two outputs that hardly correlate: the reverb is wide.
    #[test]
    fn reverb_is_stereo() {
        let mut p = outgoing_only(3000);
        p.reverb = reverb(Window { start_ms: 0, end_ms: 300 }, 2.0);
        let mono = burst(noise(144000), 300);
        let stereo: Vec<f32> = mono.iter().flat_map(|v| [*v, *v]).collect();
        let mut m = Mixer::new(RATE as u32, 2);
        m.configure(&p);
        let mut y = stereo.clone();
        m.process(&mut y, &vec![0f32; 288000]);
        let (l, r): (Vec<f64>, Vec<f64>) = y[48000 * 2..96000 * 2].chunks(2).map(|f| (f[0] as f64, f[1] as f64)).unzip();
        let dot = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>();
        let corr = dot(&l, &r) / (dot(&l, &l) * dot(&r, &r)).sqrt();
        assert!(corr.abs() < 0.3 && dot(&l, &l) > 0.0, "left and right correlate {corr:.2}");
    }

    /// The reverb of a click, from the click on, `secs` long, by a mono mixer at `rate`, before the tail's fade.
    fn click_reverb(rate: u32, decay_s: f32, secs: f64) -> Vec<f64> {
        let at = rate as usize / 50;
        let len = at + (rate as f64 * secs) as usize;
        let ms = (len as f64 * 1000.0 / rate as f64 + decay_s as f64 * 250.0).ceil() as i64 + 10;
        let mut p = outgoing_only(ms);
        p.reverb = reverb(Window { start_ms: 0, end_ms: ms }, decay_s);
        let mut y = vec![0f32; len];
        y[at] = 1.0;
        let mut m = Mixer::new(rate, 1);
        m.configure(&p);
        m.process(&mut y, &vec![0f32; len]);
        y[at] = 0.0;
        y[at..].iter().map(|v| *v as f64).collect()
    }

    /// The time `h` takes to fall 60 dB: its Schroeder integral from 5 to 25 dB down, tripled.
    fn rt60(h: &[f64], rate: f64) -> f64 {
        let mut left: Vec<f64> = h.iter().rev().scan(0.0, |e, v| {
            *e += v * v;
            Some(*e)
        }).collect();
        left.reverse();
        let at = |db: f64| left.iter().position(|e| 10.0 * (e / left[0]).log10() <= db).unwrap() as f64 / rate;
        3.0 * (at(-25.0) - at(-5.0))
    }

    /// A slow tail has no pitched ringing: its spectrum over 200 Hz to 8 kHz strays from its smoothed self about as
    /// much as noise's does (5.6 dB), not in the tall narrow peaks of combs that never move.
    #[test]
    fn reverb_tail_does_not_ring() {
        let h = click_reverb(48000, 4.5, 1.3);
        let n = 48000;
        let mut buf: Vec<Complex32> = h[14400..14400 + n]
            .iter()
            .enumerate()
            .map(|(i, v)| Complex32::new((v * (0.5 - 0.5 * (2.0 * PI * i as f64 / n as f64).cos())) as f32, 0.0))
            .collect();
        FftPlanner::new().plan_fft_forward(n).process(&mut buf);
        // 1 Hz bins.
        let db: Vec<f64> = buf[200..8000].iter().map(|c| 10.0 * ((c.norm_sqr() as f64) + 1e-30).log10()).collect();
        let half = db.len() / 400;
        let off: Vec<f64> = (half..db.len() - half)
            .map(|i| db[i] - db[i - half..=i + half].iter().sum::<f64>() / (2 * half + 1) as f64)
            .collect();
        let mean = off.iter().sum::<f64>() / off.len() as f64;
        let sd = (off.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / off.len() as f64).sqrt();
        assert!(sd < 8.0, "the tail's spectrum strays {sd:.1} dB");
    }

    /// The onset is dense: 50 to 150 ms after a click, with the decay taken out, the reverb's samples are spread like
    /// noise's (kurtosis 3), not a few sparse echoes.
    #[test]
    fn reverb_onset_is_dense() {
        let decay = 3.5;
        let h = click_reverb(48000, decay as f32, 0.15);
        let flat: Vec<f64> = (2400..7200).map(|i| h[i] * 10f64.powf(3.0 * i as f64 / 48000.0 / decay)).collect();
        let mean = flat.iter().sum::<f64>() / flat.len() as f64;
        let moment = |k: i32| flat.iter().map(|v| (v - mean).powi(k)).sum::<f64>() / flat.len() as f64;
        let kurtosis = moment(4) / moment(2).powi(2);
        assert!(kurtosis < 4.0, "kurtosis {kurtosis:.1}");
    }

    /// The highs fade as fast at any sample rate: the octave around 8 kHz rings as long at 44.1 kHz as at 96 kHz.
    #[test]
    fn reverb_highs_decay_alike_at_any_rate() {
        let rt8k = |rate: u32| {
            let r = rate as f64;
            let (hp, lp) = (Coef::pass(r, 8000.0 / SQRT_2, false), Coef::pass(r, 8000.0 * SQRT_2, true));
            let (mut high, mut low) = ([[[0.0; 2]; MAX_CHANNELS]; 2], [[[0.0; 2]; MAX_CHANNELS]; 2]);
            let band: Vec<f64> = click_reverb(rate, 3.5, 3.0).iter().map(|v| lp.run2(&mut low, 0, hp.run2(&mut high, 0, *v))).collect();
            rt60(&band, r)
        };
        let (cd, hi_res) = (rt8k(44100), rt8k(96000));
        assert!((hi_res / cd - 1.0).abs() < 0.1, "8 kHz falls 60 dB in {cd:.2} s at 44.1 kHz, {hi_res:.2} s at 96 kHz");
    }

    fn perf_plans() -> [(&'static str, TransitionPlan); 11] {
        let mut base = plan();
        (base.duration_ms, base.out_fade_end_ms, base.in_fade_end_ms) = (12_000, 12_000, 12_000);
        let trimmed = TransitionPlan { in_gain_db: -4.5, ..base.clone() };
        [
            ("fade", base.clone()),
            ("fade, trimmed", trimmed.clone()),
            ("bass swap, trimmed", TransitionPlan { bass_swap: Some(BassSwap { at_ms: 4_000, len_ms: 2_000, cut_hz: 180.0 }), ..trimmed.clone() }),
            ("vocal duck", TransitionPlan { vocal_duck: Some(VocalDuck { until_ms: 8_000, release_ms: 3_000, db: -9.0, hz: 1_500.0 }), ..trimmed.clone() }),
            ("echo", TransitionPlan { echo: Some(Echo { delay_ms: 500, feedback: 0.4, wet_db: -6.0, send: None, band: None, duck: None }), ..trimmed.clone() }),
            ("sweeps", TransitionPlan { low_pass: Some(Sweep { start_ms: 2_000, end_ms: 10_000, from_hz: 18_000.0, to_hz: 300.0 }), high_pass: Some(Sweep { start_ms: 0, end_ms: 12_000, from_hz: 20.0, to_hz: 400.0 }), ..trimmed.clone() }),
            ("filter ride", TransitionPlan { low_pass: Some(Sweep { start_ms: 0, end_ms: 12_000, from_hz: 7_000.0, to_hz: 300.0 }), in_high_pass: Some(Sweep { start_ms: 0, end_ms: 9_000, from_hz: 1_200.0, to_hz: 20.0 }), ..trimmed.clone() }),
            ("drums held", TransitionPlan { held_back: Some(crate::types::HeldBack { part: crate::types::Part::Drums, from_ms: 0, at_ms: 10_000, db: -24.0 }), ..trimmed.clone() }),
            ("mid dip", TransitionPlan { mid_dip: Some(MidDip { window: Window { start_ms: 0, end_ms: 12_000 }, db: -6.0, hz: 1_000.0, outgoing: true, incoming: true }), ..trimmed.clone() }),
            ("echo, band, duck, swap", TransitionPlan { echo: Some(Echo { delay_ms: 500, feedback: 0.5, wet_db: -6.0, send: None, band: Some(Band { low_hz: 250.0, high_hz: 3_500.0 }), duck: Some(Duck { at_ms: 8_000, len_ms: 500, db: -12.0 }) }), bass_swap: Some(BassSwap { at_ms: 4_000, len_ms: 2_000, cut_hz: 180.0 }), ..trimmed.clone() }),
            ("reverb", TransitionPlan { reverb: Some(Reverb { send: Window { start_ms: 0, end_ms: 12_000 }, decay_s: 3.5, wet_db: -3.0, phrase_db: None, landing_db: None, freeze_ms: 0, fill_break: false, low_cut_hz: 250.0 }), ..trimmed }),
        ]
    }

    /// Time individual 5 ms stereo calls, separating the first block after configure from the rest.
    /// This measures the mixer alone, without decoding, device I/O or pacing between blocks.
    #[test]
    #[ignore]
    fn mixing_block_perf() {
        const FRAMES: usize = 240;
        let budget = std::time::Duration::from_secs_f64(FRAMES as f64 / RATE);
        let stereo = |f| -> Vec<f32> { sine(f, RATE as usize * 12).into_iter().flat_map(|v| [v, -v]).collect() };
        let (a, b) = (stereo(220.0), stereo(331.0));
        println!("stereo f32, {RATE} Hz, {FRAMES} frames, {} us budget", budget.as_micros());
        for (name, p) in perf_plans() {
            let mut mixer = Mixer::new(RATE as u32, 2);
            let mut first = Vec::new();
            let mut steady = Vec::new();
            for _ in 0..10 {
                mixer.configure(&p);
                let mut y = a.clone();
                let outgoing = y.as_chunks_mut::<{ 2 * FRAMES }>().0;
                let incoming = b.as_chunks::<{ 2 * FRAMES }>().0;
                for (index, (out, inc)) in outgoing.iter_mut().zip(incoming).enumerate() {
                    let start = std::time::Instant::now();
                    mixer.process(out, inc);
                    let elapsed = start.elapsed();
                    if index == 0 {
                        first.push(elapsed);
                    } else {
                        steady.push(elapsed);
                    }
                }
                std::hint::black_box(y);
            }
            for (phase, mut times) in [("first", first), ("steady", steady)] {
                times.sort_unstable();
                let n = times.len();
                let us = |percent: usize| times[(n * percent).div_ceil(100) - 1].as_secs_f64() * 1e6;
                let over = times.iter().filter(|&&t| t > budget).count();
                println!("{name:22} {phase:6} us p50={:.2} p95={:.2} p99={:.2} worst={:.2} over={over}/{n}", us(50), us(95), us(99), us(100));
            }
        }
    }

    /// Mixing time of a 12 s stereo transition of each kind (`cargo test --release -p nori-player --lib
    /// mixer::tests::mixing_perf -- --ignored --nocapture`); `NORI_DUMP=dir` writes each mix, to compare
    /// two builds' output.
    #[test]
    #[ignore]
    fn mixing_perf() {
        let frames = 44_100 * 12;
        let stereo = |f: f64| -> Vec<f32> { sine(f, frames).iter().flat_map(|v| [*v, -*v]).collect() };
        let (a, b) = (stereo(220.0), stereo(331.0));
        let mut m = Mixer::new(44_100, 2);
        for (name, p) in perf_plans() {
            let mut y = Vec::new();
            let t = std::time::Instant::now();
            for _ in 0..10 {
                m.configure(&p);
                y.clone_from(&a);
                m.process(&mut y, &b);
            }
            println!("perf: {name:20} {:6.2} ms per transition", t.elapsed().as_secs_f64() * 100.0);
            if let Ok(dir) = std::env::var("NORI_DUMP") {
                let bytes: Vec<u8> = y.iter().flat_map(|v| v.to_le_bytes()).collect();
                std::fs::write(format!("{dir}/{}.f32", name.replace([' ', ','], "")), bytes).unwrap();
            }
        }
    }
}
