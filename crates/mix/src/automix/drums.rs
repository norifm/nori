//! The incoming song's drums held back ([`Part::Drums`](crate::types::Part)): its notes without its hits, as a stream.
//!
//! Median-filter harmonic/percussive separation (Fitzgerald, "Harmonic/Percussive Separation using Median Filtering",
//! DAFx 2010). In a spectrogram a note is a ridge along time and a drum hit a ridge along frequency, so a bin's
//! median over the frames around it is what the notes hold there and its median over the bins around it what the
//! hits do. Each bin is scaled by how much of it the notes are (a Wiener mask), with the hits weighed [`DRUM_BIAS`]
//! up so a hit over a held note still goes.
//!
//! The mixer reads ahead by one window and [`LOOK`] hops (93 ms at 44.1 kHz) to tell a hit from a note starting.
//! The filtered and original samples then meet at the same instant. [`DrumHold::new`] takes every buffer up front.

use super::frames::Frames;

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

pub(super) struct DrumHold {
    frames: Frames,
    /// What is left of a hit: the mask's floor.
    keep: f32,
    /// The channels' summed magnitudes over the last `SPAN` frames per bin: as they came (the oldest at `oldest`) and
    /// in ascending order, so the median is read off.
    history: Vec<f32>,
    sorted: Vec<f32>,
    oldest: usize,
    /// The masked frame's magnitudes with [`REACH`] bins of its edges repeated either side.
    padded: Vec<f32>,
    /// What each bin of the masked frame is scaled by.
    mask: Vec<f32>,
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
        let frames = Frames::new(rate, ch, LOOK);
        let bins = frames.bins();
        DrumHold {
            frames,
            keep: 0.0,
            history: vec![0.0; bins * SPAN],
            sorted: vec![0.0; bins * SPAN],
            oldest: 0,
            padded: vec![0.0; bins + 2 * REACH],
            mask: vec![0.0; bins],
        }
    }

    /// Input frames needed before the first output sample.
    pub fn delay(&self) -> usize {
        self.frames.delay()
    }

    /// Starts from silence, a hit left `db` down.
    pub fn restart(&mut self, db: f32) {
        self.keep = 10f32.powf(db.min(0.0) / 20.0);
        self.clear();
    }

    /// Forgets what played.
    pub fn clear(&mut self) {
        self.frames.clear();
        self.history.fill(0.0);
        self.sorted.fill(0.0);
        self.oldest = 0;
    }

    /// The mask is a ratio: only what it is worked out from follows a gain change.
    pub fn rescale(&mut self, gain: f32) {
        self.frames.rescale(gain);
        for x in self.history.iter_mut().chain(&mut self.sorted) {
            *x *= gain;
        }
    }

    /// Takes a frame of the song in and gives the one a frame and [`LOOK`] hops before it, its drums held.
    #[inline]
    pub fn run(&mut self, frame: &mut [f64]) {
        if self.frames.feed(frame) {
            self.weigh();
            self.frames.play(&self.mask);
        }
    }

    /// The mask of the frame [`LOOK`] before the newest.
    fn weigh(&mut self) {
        let bins = self.frames.bins();
        // The newest frame's magnitudes take the oldest one's place in each bin's run.
        for k in 0..bins {
            let mag = (0..self.frames.ch).map(|c| self.frames.newest(c)[k].norm()).sum();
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
        for k in 0..bins {
            if k > 0 {
                replace(&mut across, self.padded[k - 1], self.padded[k + WIDTH - 1]);
            }
            let notes = self.sorted[k * SPAN + SPAN / 2];
            let hits = DRUM_BIAS * across[REACH];
            let (notes, hits) = (notes * notes, hits * hits);
            let share = if notes + hits > 0.0 { notes / (notes + hits) } else { 1.0 };
            self.mask[k] = share + self.keep * (1.0 - share);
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
