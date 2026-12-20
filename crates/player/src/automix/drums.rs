//! The incoming song's drums held back ([`DrumsIn`](crate::types::DrumsIn)): its notes without its hits, as a stream.
//!
//! Median-filter harmonic/percussive separation (Fitzgerald, "Harmonic/Percussive Separation using Median Filtering",
//! DAFx 2010). In a spectrogram a note is a ridge along time and a drum hit a ridge along frequency, so a bin's
//! median over the frames around it is what the notes hold there and its median over the bins around it what the
//! hits do. Each bin is scaled by how much of it the notes are (a Wiener mask), with the hits weighed [`DRUM_BIAS`]
//! up so a hit over a held note still goes.
//!
//! The mixer reads ahead by one window and [`LOOK`] hops (93 ms at 44.1 kHz) to tell a hit from a note starting.
//! The filtered and original samples then meet at the same instant. [`DrumHold::new`] takes every buffer up front.

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::sync::Arc;

/// A 2048-sample window at 44.1 or 48 kHz. Scale it by octaves to keep similar time and frequency resolution.
const FRAME_LOG2: i32 = 11;
/// Frames overlap four deep: a square-root Hann window in and out sums to a constant.
const OVERLAP: usize = 4;
/// Frames after a bin's own that its notes are read over, and before it: a note is one that mostly stays over
/// these 200 ms. More of them after tells a note's start from a hit sooner, and is that much more delay.
const LOOK: usize = 4;
const PAST: usize = 12;
const SPAN: usize = PAST + LOOK + 1;
/// Bins either side that a bin's hits are read over: a hit is one that mostly fills these 730 Hz.
const REACH: usize = 8;
const WIDTH: usize = 2 * REACH + 1;
/// The hits weigh this much more than the notes in the mask. On 36 library songs it took their hits 12 dB down
/// for 4 dB of level, 8 and 2 with the two weighed alike.
const DRUM_BIAS: f32 = 2.0;
/// Samples are kept within this: far over any full scale, and a frame of them still squares in an `f32`.
const SANE: f32 = 1e9;

pub(crate) struct DrumHold {
    ch: usize,
    n: usize,
    hop: usize,
    /// What is left of a hit: the mask's floor.
    keep: f32,
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
    scratch: Vec<Complex32>,
    window: Vec<f32>,
    /// The last `n` samples per channel, the oldest at `at`.
    input: Vec<f32>,
    /// The frames' sum still to be played per channel, the next sample out at `at`.
    output: Vec<f32>,
    at: usize,
    /// Samples since the last frame.
    fresh: usize,
    /// The last `LOOK + 1` frames' spectra per channel, the newest at `newest`: the one `LOOK` frames back is masked.
    spectra: Vec<Complex32>,
    newest: usize,
    /// The channels' summed magnitudes over the last `SPAN` frames per bin: as they came (the oldest at `oldest`) and
    /// in ascending order, so the median is read off.
    history: Vec<f32>,
    sorted: Vec<f32>,
    oldest: usize,
    /// The masked frame's magnitudes with [`REACH`] bins of its edges repeated either side.
    padded: Vec<f32>,
    /// What each bin of the masked frame is scaled by.
    mask: Vec<f32>,
    work: Vec<Complex32>,
}

/// Replaces one `old` with `new` in an ascending run.
fn replace(sorted: &mut [f32], old: f32, new: f32) {
    let mut i = sorted.iter().position(|&x| x == old).unwrap_or(0);
    while i + 1 < sorted.len() && sorted[i + 1] < new {
        sorted[i] = sorted[i + 1];
        i += 1;
    }
    while i > 0 && sorted[i - 1] > new {
        sorted[i] = sorted[i - 1];
        i -= 1;
    }
    sorted[i] = new;
}

impl DrumHold {
    pub fn new(rate: f64, ch: usize) -> Self {
        let octave = (rate / 48_000.0).log2().ceil().clamp(-3.0, 3.0) as i32;
        let n = 1usize << (FRAME_LOG2 + octave);
        let bins = n / 2 + 1;
        let mut planner = FftPlanner::new();
        let (forward, inverse) = (planner.plan_fft_forward(n), planner.plan_fft_inverse(n));
        let scratch = forward.get_inplace_scratch_len().max(inverse.get_inplace_scratch_len());
        DrumHold {
            ch,
            n,
            hop: n / OVERLAP,
            keep: 0.0,
            forward,
            inverse,
            scratch: vec![Complex32::default(); scratch],
            window: (0..n).map(|i| (std::f64::consts::PI * i as f64 / n as f64).sin() as f32).collect(),
            input: vec![0.0; ch * n],
            output: vec![0.0; ch * n],
            at: 0,
            fresh: 0,
            spectra: vec![Complex32::default(); ch * (LOOK + 1) * bins],
            newest: 0,
            history: vec![0.0; bins * SPAN],
            sorted: vec![0.0; bins * SPAN],
            oldest: 0,
            padded: vec![0.0; bins + 2 * REACH],
            mask: vec![0.0; bins],
            work: vec![Complex32::default(); n],
        }
    }

    /// Input frames needed before the first output sample.
    pub fn delay(&self) -> usize {
        self.n + LOOK * self.hop
    }

    /// Starts from silence, a hit left `db` down.
    pub fn restart(&mut self, db: f32) {
        self.keep = 10f32.powf(db.min(0.0) / 20.0);
        self.clear();
    }

    /// Forgets what played.
    pub fn clear(&mut self) {
        self.input.fill(0.0);
        self.output.fill(0.0);
        self.spectra.fill(Complex32::default());
        self.history.fill(0.0);
        self.sorted.fill(0.0);
        (self.at, self.fresh, self.newest, self.oldest) = (0, 0, 0, 0);
    }

    /// The buffered input and the frames already synthesized from it
    /// must follow a gain change together. The mask is a ratio.
    pub fn rescale(&mut self, gain: f32) {
        for x in self.input.iter_mut().chain(&mut self.output).chain(&mut self.history).chain(&mut self.sorted) {
            *x *= gain;
        }
        for x in &mut self.spectra {
            *x *= gain;
        }
    }

    /// Takes a frame of the song in and gives the one a frame and [`LOOK`] hops before it, its drums held.
    #[inline]
    pub fn run(&mut self, frame: &mut [f64]) {
        let (n, at) = (self.n, self.at);
        for (c, x) in frame.iter_mut().enumerate().take(self.ch) {
            // One sample that is no number would be every bin of four frames, and a median of them for good; one
            // too large to square, the same.
            let v = *x as f32;
            self.input[c * n + at] = if v.is_nan() { 0.0 } else { v.clamp(-SANE, SANE) };
            *x = self.output[c * n + at] as f64;
            self.output[c * n + at] = 0.0;
        }
        self.at = (at + 1) % n;
        self.fresh += 1;
        if self.fresh == self.hop {
            self.fresh = 0;
            self.frame();
        }
    }

    /// Reads the newest frame and plays the one [`LOOK`] before it through its mask.
    fn frame(&mut self) {
        let (n, ch, at) = (self.n, self.ch, self.at);
        let bins = n / 2 + 1;
        self.newest = (self.newest + 1) % (LOOK + 1);
        // The slot the newest spectrum takes is the next to be played: the ring is `LOOK + 1` long.
        let masked = (self.newest + 1) % (LOOK + 1);
        for c in 0..ch {
            let input = &self.input[c * n..(c + 1) * n];
            let (late, early) = input.split_at(at);
            for ((y, &x), &w) in self.work.iter_mut().zip(early.iter().chain(late)).zip(&self.window) {
                *y = Complex32::new(x * w, 0.0);
            }
            self.forward.process_with_scratch(&mut self.work, &mut self.scratch);
            let slot = (c * (LOOK + 1) + self.newest) * bins;
            self.spectra[slot..slot + bins].copy_from_slice(&self.work[..bins]);
        }
        // The newest frame's magnitudes take the oldest one's place in each bin's run.
        for k in 0..bins {
            let mut mag = 0.0;
            for c in 0..ch {
                mag += self.spectra[(c * (LOOK + 1) + self.newest) * bins + k].norm();
            }
            let old = std::mem::replace(&mut self.history[k * SPAN + self.oldest], mag);
            replace(&mut self.sorted[k * SPAN..(k + 1) * SPAN], old, mag);
        }
        self.oldest = (self.oldest + 1) % SPAN;
        // The masked frame came `LOOK` frames before the newest.
        let then = (self.oldest + SPAN - 1 - LOOK) % SPAN;
        for (k, y) in self.padded.iter_mut().enumerate() {
            *y = self.history[(k.saturating_sub(REACH)).min(bins - 1) * SPAN + then];
        }
        let mut across = [0f32; WIDTH];
        across.copy_from_slice(&self.padded[..WIDTH]);
        across.sort_unstable_by(f32::total_cmp);
        let scale = 1.0 / (n as f32 * (OVERLAP / 2) as f32);
        for k in 0..bins {
            if k > 0 {
                replace(&mut across, self.padded[k - 1], self.padded[k + WIDTH - 1]);
            }
            let notes = self.sorted[k * SPAN + SPAN / 2];
            let hits = DRUM_BIAS * across[REACH];
            let (notes, hits) = (notes * notes, hits * hits);
            let share = if notes + hits > 0.0 { notes / (notes + hits) } else { 1.0 };
            self.mask[k] = (share + self.keep * (1.0 - share)) * scale;
        }
        for c in 0..ch {
            let slot = (c * (LOOK + 1) + masked) * bins;
            for k in 0..bins {
                self.work[k] = self.spectra[slot + k] * self.mask[k];
            }
            for k in 1..n - bins + 1 {
                self.work[n - k] = self.work[k].conj();
            }
            self.inverse.process_with_scratch(&mut self.work, &mut self.scratch);
            let output = &mut self.output[c * n..(c + 1) * n];
            let (late, early) = output.split_at_mut(at);
            for ((y, x), &w) in early.iter_mut().chain(late).zip(&self.work).zip(&self.window) {
                *y += x.re * w;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 44_100.0;

    fn held(x: &[f64], db: f32) -> Vec<f64> {
        let mut hold = DrumHold::new(RATE, 1);
        hold.restart(db);
        x.iter().map(|&v| { let mut f = [v]; hold.run(&mut f); f[0] }).collect()
    }

    fn rms(x: &[f64]) -> f64 {
        (x.iter().map(|v| v * v).sum::<f64>() / x.len() as f64).sqrt()
    }

    fn tone(len: usize, hz: f64) -> Vec<f64> {
        (0..len).map(|i| 0.5 * (2.0 * std::f64::consts::PI * hz * i as f64 / RATE).sin()).collect()
    }

    /// A click every half second, 5 ms of noise.
    fn clicks(len: usize) -> Vec<f64> {
        let mut seed = 0x2545_f491u32;
        (0..len).map(|i| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            if i % 22_050 < 220 { seed as f64 / u32::MAX as f64 - 0.5 } else { 0.0 }
        }).collect()
    }

    #[test]
    fn a_held_note_passes_as_it_was_a_delay_later() {
        let x = tone(3 * RATE as usize, 440.0);
        let y = held(&x, -24.0);
        let d = DrumHold::new(RATE, 1).delay();
        assert_eq!(d, 4096);
        let from = RATE as usize;
        let error: Vec<f64> = (from..x.len()).map(|i| y[i] - x[i - d]).collect();
        assert!(rms(&error) < 1e-3 * rms(&x[from..]), "{} of {}", rms(&error), rms(&x[from..]));
    }

    #[test]
    fn hits_are_held_under_a_note() {
        let n = 4 * RATE as usize;
        let (note, drums) = (tone(n, 220.0), clicks(n));
        let both: Vec<f64> = note.iter().zip(&drums).map(|(a, b)| a + b).collect();
        let d = DrumHold::new(RATE, 1).delay();
        let (y, y_note) = (held(&both, -24.0), held(&note, -24.0));
        // What is left of the hits is the output less the note's own.
        let from = RATE as usize;
        let left: Vec<f64> = (from..n).map(|i| y[i] - y_note[i]).collect();
        let fall = 20.0 * (rms(&left) / rms(&drums[from - d..n - d])).log10();
        assert!(fall < -15.0, "the hits fell {fall:.1} dB");
        let kept = 20.0 * (rms(&y[from..]) / rms(&note[from..])).log10();
        assert!(kept.abs() < 0.5, "the note changed {kept:.2} dB");
    }

    #[test]
    fn restarting_forgets_what_played() {
        let x = clicks(RATE as usize);
        let mut hold = DrumHold::new(RATE, 2);
        hold.restart(-24.0);
        let run = |hold: &mut DrumHold| x.iter().map(|&v| { let mut f = [v, -v]; hold.run(&mut f); f }).collect::<Vec<_>>();
        let first = run(&mut hold);
        hold.restart(-24.0);
        assert_eq!(run(&mut hold), first);
        assert!(first.iter().all(|f| f[0] == -f[1]));
    }

    #[test]
    fn a_sample_that_is_no_number_is_silence() {
        let mut x = tone(RATE as usize, 440.0);
        (x[10_000], x[10_001], x[10_002], x[10_003]) = (f64::NAN, f64::INFINITY, -1e300, 3e38);
        let y = held(&x, -24.0);
        assert!(y.iter().all(|v| v.is_finite()));
        // And the note is back once they have passed.
        let from = 30_000;
        let error: Vec<f64> = (from..x.len()).map(|i| y[i] - x[i - 4096]).collect();
        assert!(rms(&error) < 1e-3 * rms(&x[from..]), "{} of {}", rms(&error), rms(&x[from..]));
    }

    /// Run with `--ignored --nocapture` for the cost: stereo at 44.1 kHz.
    #[test]
    #[ignore]
    fn cost() {
        let x = clicks(60 * RATE as usize);
        let mut hold = DrumHold::new(RATE, 2);
        hold.restart(-24.0);
        let start = std::time::Instant::now();
        let mut sum = 0.0;
        for &v in &x {
            let mut f = [v, 0.5 * v];
            hold.run(&mut f);
            sum += f[0];
        }
        let took = start.elapsed().as_secs_f64();
        println!("60 s of stereo held in {:.1} ms: {:.2} % of one core ({sum:.3})", took * 1e3, took / 60.0 * 100.0);
    }
}
