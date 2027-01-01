//! A stream cut into overlapping spectra, changed by a gain per bin and put together again a fixed delay later: what the
//! incoming song goes through while a part of it is held back ([`HeldBack`](crate::types::HeldBack)).
//! Every buffer is taken up front.

use rustfft::num_complex::Complex32;
use rustfft::Fft;
use nori_stretch::FftPlanner;
use std::sync::Arc;

/// A 2048-sample window at 44.1 or 48 kHz. Scale it by octaves to keep similar time and frequency resolution.
const FRAME_LOG2: i32 = 11;
/// Frames overlap four deep: a square-root Hann window in and out sums to a constant.
const OVERLAP: usize = 4;
/// Samples are kept within this: far over any full scale, and a frame of them still squares in an `f32`.
const SANE: f32 = 1e9;

pub(super) struct Frames {
    pub ch: usize,
    n: usize,
    hop: usize,
    /// Frames read ahead of the one that is played.
    look: usize,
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
    /// The last `look + 1` frames' spectra per channel, the newest at `newest`: the one `look` frames back is played.
    spectra: Vec<Complex32>,
    newest: usize,
    work: Vec<Complex32>,
}

impl Frames {
    /// Samples of a frame at `rate`, and from one to the next.
    pub fn sizes(rate: f64) -> (usize, usize) {
        let octave = (rate / 48_000.0).log2().ceil().clamp(-3.0, 3.0) as i32;
        let n = 1usize << (FRAME_LOG2 + octave);
        (n, n / OVERLAP)
    }

    pub fn new(rate: f64, ch: usize, look: usize) -> Self {
        let (n, hop) = Self::sizes(rate);
        let mut planner = FftPlanner::default();
        let (forward, inverse) = (planner.forward(n), planner.inverse(n));
        let scratch = forward.get_inplace_scratch_len().max(inverse.get_inplace_scratch_len());
        Frames {
            ch,
            n,
            hop,
            look,
            forward,
            inverse,
            scratch: vec![Complex32::default(); scratch],
            window: (0..n).map(|i| (std::f64::consts::PI * i as f64 / n as f64).sin() as f32).collect(),
            input: vec![0.0; ch * n],
            output: vec![0.0; ch * n],
            at: 0,
            fresh: 0,
            spectra: vec![Complex32::default(); ch * (look + 1) * (n / 2 + 1)],
            newest: 0,
            work: vec![Complex32::default(); n],
        }
    }

    /// Bins of a spectrum, from nothing to half the rate.
    pub fn bins(&self) -> usize {
        self.n / 2 + 1
    }

    /// Input frames needed before the first output sample.
    pub fn delay(&self) -> usize {
        self.n + self.look * self.hop
    }

    /// Forgets what played.
    pub fn clear(&mut self) {
        self.input.fill(0.0);
        self.output.fill(0.0);
        self.spectra.fill(Complex32::default());
        (self.at, self.fresh, self.newest) = (0, 0, 0);
    }

    /// The buffered input and the frames already put together from it follow a gain change together.
    pub fn rescale(&mut self, gain: f32) {
        for x in self.input.iter_mut().chain(&mut self.output) {
            *x *= gain;
        }
        for x in &mut self.spectra {
            *x *= gain;
        }
    }

    /// Takes a frame of the song in and gives the one [`Frames::delay`] before it. Whether a new spectrum has been read:
    /// [`Frames::play`] is due then.
    #[inline]
    pub fn feed(&mut self, frame: &mut [f64]) -> bool {
        let (n, at) = (self.n, self.at);
        for (c, x) in frame.iter_mut().enumerate().take(self.ch) {
            // One sample that is no number would be every bin of four frames, and a part's memory of them for good; one
            // too large to square, the same.
            let v = *x as f32;
            self.input[c * n + at] = if v.is_nan() { 0.0 } else { v.clamp(-SANE, SANE) };
            *x = self.output[c * n + at] as f64;
            self.output[c * n + at] = 0.0;
        }
        self.at = (at + 1) % n;
        self.fresh += 1;
        if self.fresh < self.hop {
            return false;
        }
        self.fresh = 0;
        self.read();
        true
    }

    fn read(&mut self) {
        let (n, bins) = (self.n, self.bins());
        self.newest = (self.newest + 1) % (self.look + 1);
        for c in 0..self.ch {
            let (late, early) = self.input[c * n..(c + 1) * n].split_at(self.at);
            for ((y, &x), &w) in self.work.iter_mut().zip(early.iter().chain(late)).zip(&self.window) {
                *y = Complex32::new(x * w, 0.0);
            }
            self.forward.process_with_scratch(&mut self.work, &mut self.scratch);
            let slot = (c * (self.look + 1) + self.newest) * bins;
            self.spectra[slot..slot + bins].copy_from_slice(&self.work[..bins]);
        }
    }

    /// Channel `c`'s newest spectrum.
    pub fn newest(&self, c: usize) -> &[Complex32] {
        let slot = (c * (self.look + 1) + self.newest) * self.bins();
        &self.spectra[slot..slot + self.bins()]
    }

    /// Channel `c`'s spectrum `ago` frames before the newest.
    #[cfg(any(test, feature = "voice-mute"))]
    pub fn earlier(&self, c: usize, ago: usize) -> &[Complex32] {
        let slot = (c * (self.look + 1) + (self.newest + self.look + 1 - ago) % (self.look + 1)) * self.bins();
        &self.spectra[slot..slot + self.bins()]
    }

    /// Every channel's spectrum `ago` frames before the newest, to be changed before it plays.
    pub fn earlier_mut(&mut self, ago: usize) -> impl Iterator<Item = &mut [Complex32]> {
        let (bins, ring) = (self.bins(), self.look + 1);
        let at = (self.newest + ring - ago) % ring;
        self.spectra.chunks_exact_mut(ring * bins).map(move |x| &mut x[at * bins..(at + 1) * bins])
    }

    /// Puts the frame `look` before the newest into the output, each bin times its `gains`.
    pub fn play(&mut self, gains: &[f32]) {
        for x in self.earlier_mut(self.look) {
            x.iter_mut().zip(gains).for_each(|(x, gain)| *x *= *gain);
        }
        self.put();
    }

    /// Puts the frame `look` before the newest into the output.
    pub fn put(&mut self) {
        let (n, bins, at) = (self.n, self.bins(), self.at);
        let played = (self.newest + 1) % (self.look + 1);
        let scale = 1.0 / (n as f32 * (OVERLAP / 2) as f32);
        for c in 0..self.ch {
            let slot = (c * (self.look + 1) + played) * bins;
            for (y, x) in self.work.iter_mut().zip(&self.spectra[slot..slot + bins]) {
                *y = x * scale;
            }
            for k in 1..n - bins + 1 {
                self.work[n - k] = self.work[k].conj();
            }
            self.inverse.process_with_scratch(&mut self.work, &mut self.scratch);
            let (late, early) = self.output[c * n..(c + 1) * n].split_at_mut(at);
            for ((y, x), &w) in early.iter_mut().chain(late).zip(&self.work).zip(&self.window) {
                *y += x.re * w;
            }
        }
    }
}
