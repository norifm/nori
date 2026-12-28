//! A noise sweep into a landing: band-passed noise that climbs in pitch and level, and is gone as the next song hits.

use super::mixer::{db_to_gain, Coef, Span, MAX_CHANNELS};
use crate::types::NoiseSweep;

/// Frames between retunes of the band.
const STEP: u64 = 32;
/// The band's Q: about an octave and a half wide.
const Q: f64 = 0.7;
/// The sweep comes up from this far under its level at the end, dB.
const RISE_DB: f64 = 36.0;
/// How long the noise takes to stop, ms.
const STOP_MS: f64 = 12.0;
/// The music's level is followed this slowly, s, so the noise does not pump with the kick.
const FOLLOW_S: f64 = 0.8;

pub(super) struct Noise {
    span: Span,
    stop: u64,
    from_hz: f64,
    to_hz: f64,
    gain: f64,
    rate: f64,
    seed: u64,
    coef: Coef,
    /// What brings the band to the power of the full noise at any pitch, and the level for the rise.
    level: f64,
    state: [[f64; 2]; MAX_CHANNELS],
    /// The music's power, smoothed.
    power: f64,
}

impl Noise {
    const SEED: u64 = 0x9e37_79b9_7f4a_7c15;

    pub(super) fn new(rate: f64, n: NoiseSweep, span: Span) -> Self {
        let top = rate * 0.45;
        Noise {
            span,
            stop: (STOP_MS * rate / 1000.0) as u64,
            from_hz: (n.from_hz as f64).clamp(20.0, top),
            to_hz: (n.to_hz as f64).clamp(20.0, top),
            gain: db_to_gain((n.db as f64).min(0.0)),
            rate,
            seed: Self::SEED,
            coef: Coef::default(),
            level: 0.0,
            state: [[0.0; 2]; MAX_CHANNELS],
            power: 0.0,
        }
    }

    /// A seek may land inside the rise, where power only increases.
    /// Forget the previous passage and retune on the first new frame.
    pub(super) fn clear(&mut self) {
        self.seed = Self::SEED;
        self.level = 0.0;
        self.power = 0.0;
        self.state = [[0.0; 2]; MAX_CHANNELS];
    }

    /// Heard until then.
    pub(super) fn end(&self) -> u64 {
        self.span.end + self.stop
    }

    /// White noise, -1 to 1 (xorshift).
    fn white(&mut self) -> f64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        (self.seed >> 11) as f64 / (1u64 << 52) as f64 - 1.0
    }

    /// Adds the noise at frame `p` to `mix`, as loud as the plan says against the music in it.
    #[inline]
    pub(super) fn add(&mut self, p: u64, mix: &mut [f64]) {
        let power = mix.iter().map(|x| x * x).sum::<f64>() / mix.len() as f64;
        // The first frames count at once, or the noise would start under nothing.
        let k = (1.0 / (FOLLOW_S * self.rate)).max(1.0 / (p + 1) as f64);
        let power = self.power + k * (power - self.power);
        // It rises over a song that rings out, not down with it.
        self.power = if p < self.span.start { power } else { power.max(self.power) };
        if p < self.span.start || p >= self.end() {
            return;
        }
        if (p - self.span.start).is_multiple_of(STEP) || self.level == 0.0 {
            let x = self.span.progress(p);
            let hz = self.from_hz * (self.to_hz / self.from_hz).powf(x);
            self.coef = Coef::band_pass(self.rate, hz, Q);
            // White noise has a third of full power, and this band-pass lets through exactly `b0` of it.
            let share = self.coef.b0 / 3.0;
            self.level = self.gain * db_to_gain(-RISE_DB * (1.0 - x)) / share.sqrt();
        }
        let left = 1.0 - p.saturating_sub(self.span.end) as f64 / self.stop.max(1) as f64;
        let level = self.level * self.power.sqrt() * left;
        for (c, x) in mix.iter_mut().enumerate() {
            let white = self.white();
            *x += level * self.coef.run(&mut self.state[c], white);
        }
    }
}
