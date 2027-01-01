//! Which letters are sung at every moment of a song, for lyrics to find the time of each word. Nori's own small network
//! reads a spectrum of 64 bands, 43 frames a second, and says two letters for each. Eight blocks listen along time and mix
//! the channels, and six wide ones between them see four frames as one and so what is sung ten seconds around them.
//!
//! A song is fed as it is decoded. About a hundred seconds at a time are read, so a long one takes no more memory.

use std::sync::Arc;

use rustfft::num_complex::Complex32;
use rustfft::Fft;
use nori_stretch::FftPlanner;
use wide::f32x8;

use super::network::Linear;
use super::weights::{Factor, Weights};
use crate::automix::mel::{Bank, GAIN, MELS, SPAN};
use crate::automix::sung::{Sung, EVENTS, KINDS};

const BANDS: usize = MELS / 2;
/// Frames read at once, and those at each edge that are read again with what is beyond it.
const PIECE: usize = 4096;
const EDGE: usize = 256;
/// Rows worked on at once. One chunk must cover the widest block's lookback (three taps at dilation eight).
const ROWS: usize = 24;

const WIDTH: usize = 192;
const WIDE: usize = 256;
/// Frames that the wide blocks see as one.
const SLOW: usize = 4;

/// The network in its packed form.
pub struct LetterModel {
    stem: [Linear; 3],
    mix: Linear,
    blocks: Vec<Block>,
    less: Linear,
    slow: Vec<Block>,
    more: Linear,
    gain: Vec<f32>,
    shift: Vec<f32>,
    heads: Linear,
}

/// Listens along time in each channel, then mixes the channels.
struct Block {
    /// `[frame][channel]`.
    along: Vec<f32>,
    shift: Vec<f32>,
    up: Linear,
    down: Linear,
    dilation: usize,
}

const KERNEL: usize = 7;

impl Block {
    fn load(w: &mut Weights, width: usize, dilation: usize) -> Self {
        Self { along: w.floats(KERNEL * width), shift: w.floats(width), up: Linear::load(w, width, 2 * width), down: Linear::load(w, 2 * width, width), dilation }
    }

    /// Input rows that can reach any retained output through this stack.
    fn context(blocks: &[Self], keep: std::ops::Range<usize>, n: usize) -> std::ops::Range<usize> {
        let reach: usize = blocks.iter().map(|b| KERNEL / 2 * b.dilation).sum();
        keep.start.saturating_sub(reach)..(keep.end + reach).min(n)
    }

    /// The slow projection can reuse the workspace once the blocks finish.
    fn apply_all<const N: usize>(blocks: &[Self], x: &mut [f32]) -> Vec<f32> {
        let x = x.as_chunks_mut::<N>().0;
        // Hold the same number of activations for either channel width.
        let rows = ROWS * WIDE / N;
        // Reuse one input chunk, its double-width projection, and a few earlier rows.
        let past = if x.len() > rows { blocks.iter().map(|b| KERNEL / 2 * b.dilation).max().unwrap_or(0) } else { 0 };
        let mut scratch = vec![0.; (x.len().min(rows) * 3 + past) * N];
        for block in blocks {
            block.apply(x, &mut scratch, rows);
        }
        scratch
    }

    fn apply<const N: usize>(&self, x: &mut [[f32; N]], scratch: &mut [f32], rows: usize) {
        let radius = KERNEL / 2 * self.dilation;
        debug_assert!(radius <= rows);
        let (mut up, mut down) = (self.up.weights.unpack(), self.down.weights.unpack());
        let count = x.len().min(rows);
        let (heard, rest) = scratch.as_chunks_mut::<N>().0.split_at_mut(count);
        let (mixed, previous) = rest.split_at_mut(2 * count);
        for first in (0..x.len()).step_by(rows) {
            let last = (first + rows).min(x.len());
            let heard = &mut heard[..last - first];
            for (row, to) in heard.iter_mut().enumerate() {
                to.copy_from_slice(&self.shift);
                for (k, gains) in self.along.as_chunks::<N>().0.iter().enumerate() {
                    let Some(from) = (first + row + k * self.dilation).checked_sub(radius).filter(|&t| t < x.len()) else { continue };
                    let input = if from < first { &previous[from + radius - first] } else { &x[from] };
                    add_scaled(to, gains, input);
                }
            }
            // Only the last few inputs still matter after adding this chunk's residual.
            if last < x.len() {
                previous[..radius].copy_from_slice(&x[last - radius..last]);
            }
            let mixed = mixed[..2 * heard.len()].as_flattened_mut();
            let heard = heard.as_flattened_mut();
            self.up.apply_into(&mut up, heard, mixed);
            relu(mixed);
            self.down.apply_into(&mut down, mixed, heard);
            super::network::add(x[first..last].as_flattened_mut(), heard);
        }
    }
}

/// `to += gains * x`.
fn add_scaled<const N: usize>(to: &mut [f32; N], gains: &[f32; N], x: &[f32; N]) {
    // Every width is a multiple of eight.
    for ((to, g), x) in to.as_chunks_mut::<8>().0.iter_mut().zip(gains.as_chunks::<8>().0).zip(x.as_chunks::<8>().0) {
        *to = f32x8::from(*g).mul_add(f32x8::from(*x), f32x8::from(*to)).to_array();
    }
}

fn relu(x: &mut [f32]) {
    x.iter_mut().for_each(|v| *v = v.max(0.));
}

/// Retain the few output frames needed again by the following convolution.
struct Convolution<'a, const BINS: usize, const CHANNELS: usize> {
    kernel: &'a Linear,
    weights: Factor,
    out: Vec<f32>,
    end: usize,
}

impl<'a, const BINS: usize, const CHANNELS: usize> Convolution<'a, BINS, CHANNELS> {
    fn new(kernel: &'a Linear, frames: usize) -> Self {
        Self { kernel, weights: kernel.weights.unpack(), out: Vec::with_capacity(frames * (BINS / 2) * kernel.bias.len()), end: 0 }
    }

    /// Three frames and four bands wide, over every second band. `input_at` is the frame where `x` starts.
    fn apply(&mut self, x: &[f32], input_at: usize, times: std::ops::Range<usize>, patches: &mut [f32]) -> &[f32] {
        let stride = (BINS / 2) * self.kernel.bias.len();
        let keep = (self.end - times.start) * stride;
        let from = self.out.len() - keep;
        self.out.copy_within(from.., 0);
        self.out.resize(times.len() * stride, 0.);
        let fresh = self.end - input_at..times.end - input_at;
        self.end = times.end;
        if fresh.is_empty() {
            return &self.out;
        }

        let row = BINS * CHANNELS;
        let frames = x.len() / row;
        let patches = &mut patches[..fresh.len() * row * 6];
        let mut padded = [[0.; CHANNELS]; BANDS + 2];
        let input = x.as_chunks::<CHANNELS>().0;
        for (frame, t) in patches.chunks_exact_mut(row * 6).zip(fresh) {
            for k in 0..3 {
                if let Some(from) = (t + k).checked_sub(1).filter(|&t| t < frames) {
                    padded[1..=BINS].copy_from_slice(&input[from * BINS..][..BINS]);
                } else {
                    padded[1..=BINS].fill([0.; CHANNELS]);
                }
                let bands = frame.as_chunks_mut::<CHANNELS>().0;
                for (patch, window) in bands.as_chunks_mut::<12>().0.iter_mut().zip(padded.windows(4).step_by(2)) {
                    patch[k * 4..][..4].copy_from_slice(window);
                }
            }
        }
        let made = &mut self.out[keep..];
        self.kernel.apply_into(&mut self.weights, patches, made);
        relu(made);
        &self.out
    }
}

impl LetterModel {
    pub fn bundled() -> Self {
        Self::load(nori_beat_model::letters())
    }

    pub fn load(bytes: &'static [u8]) -> Self {
        let mut w = Weights::new(bytes);
        let stem = [Linear::load(&mut w, 12, 8), Linear::load(&mut w, 12 * 8, 16), Linear::load(&mut w, 12 * 16, 16)];
        let mix = Linear::load(&mut w, BANDS / 8 * 16, WIDTH);
        let around = |w: &mut Weights, of: std::ops::Range<usize>| of.map(|k| Block::load(w, WIDTH, [1, 2, 4, 8, 1][k % 5])).collect::<Vec<_>>();
        let mut blocks = around(&mut w, 0..4);
        let less = Linear { weights: w.matrix(SLOW * WIDTH, WIDE), bias: vec![0.; WIDE] };
        let slow = (0..6).map(|k| Block::load(&mut w, WIDE, [1, 2, 4][k % 3])).collect();
        let more = Linear::load(&mut w, WIDE, WIDTH);
        blocks.extend(around(&mut w, 4..8));
        let model = Self { stem, mix, blocks, less, slow, more, gain: w.floats(WIDTH), shift: w.floats(WIDTH), heads: Linear::load(&mut w, WIDTH, 2 * KINDS + 2) };
        w.finish();
        model
    }

    fn features(&self, x: &[[f32; BANDS]]) -> Vec<f32> {
        let n = x.len();
        // Leave room for the slow blocks to pad the last group without growing this buffer.
        let mut h = vec![0.; n.next_multiple_of(SLOW) * WIDTH];
        h.truncate(n * WIDTH);
        let mut one = Convolution::<BANDS, 1>::new(&self.stem[0], n.min(ROWS + 4));
        let mut two = Convolution::<{ BANDS / 2 }, 8>::new(&self.stem[1], n.min(ROWS + 2));
        let mut three = Convolution::<{ BANDS / 4 }, 16>::new(&self.stem[2], n.min(ROWS));
        let mut mix = self.mix.weights.unpack();
        // The last two layers need equally wide patches. The second starts with one extra frame.
        let mut patches = vec![0.; n.min(ROWS + 1) * (BANDS / 4) * 12 * 8];
        for (i, out) in h.chunks_mut(ROWS * WIDTH).enumerate() {
            let first = i * ROWS;
            let last = first + out.len() / WIDTH;
            // Each remaining convolution needs one more frame on both sides.
            let outer = first.saturating_sub(2);
            let inner = first.saturating_sub(1);
            let a = one.apply(x.as_flattened(), 0, outer..(last + 2).min(n), &mut patches);
            let b = two.apply(a, outer, inner..(last + 1).min(n), &mut patches);
            let c = three.apply(b, inner, first..last, &mut patches);
            self.mix.apply_into(&mut mix, c, out);
        }
        h
    }

    /// Add each slow frame to the group it describes without projecting the entire window at once.
    fn add_slow(&self, h: &mut [f32], low: &[f32], mut change: Vec<f32>) {
        let batch = (change.len() / WIDTH).max(1);
        let mut weights = self.more.weights.unpack();
        for (high, low) in h.chunks_mut(batch * SLOW * WIDTH).zip(low.chunks(batch * WIDE)) {
            let change = &mut change[..low.len() / WIDE * WIDTH];
            self.more.apply_into(&mut weights, low, change);
            for (rows, more) in high.chunks_mut(SLOW * WIDTH).zip(change.as_chunks::<WIDTH>().0) {
                rows.as_chunks_mut::<WIDTH>().0.iter_mut().for_each(|row| super::network::add(row, more));
            }
        }
    }

    /// The full window supplies context, but only the retained frames need letter and event scores.
    fn run(&self, x: &[[f32; BANDS]], keep: std::ops::Range<usize>, out: &mut Sung) {
        let mut h = self.features(x);
        let (before, after) = self.blocks.split_at(self.blocks.len() / 2);
        Block::apply_all::<WIDTH>(before, &mut h);
        // The slow blocks can suppress a brief vocal inside an instrumental.
        // Keep a compact sample of the local features before adding that context.
        let local = &h[keep.start * WIDTH..keep.end * WIDTH];
        out.acoustic.extend(local.as_chunks::<WIDTH>().0.iter().map(|row| {
            std::array::from_fn(|i| (row[8 * i] * 3.).round() as i8)
        }));
        let frames = h.len();
        h.resize(frames.next_multiple_of(SLOW * WIDTH), 0.);
        let mut low = self.less.apply(&h);
        h.truncate(frames);
        // Work back from the requested outputs. A group touched even at one end
        // needs its entire slow frame, plus the history used by the slow blocks.
        let middle = Block::context(after, keep.clone(), x.len());
        let groups = middle.start / SLOW..middle.end.div_ceil(SLOW);
        let slow = Block::context(&self.slow, groups.clone(), low.len() / WIDE);
        let scratch = Block::apply_all::<WIDE>(&self.slow, &mut low[slow.start * WIDE..slow.end * WIDE]);
        let active = &mut low[groups.start * WIDE..groups.end * WIDE];
        relu(active);
        self.add_slow(&mut h[groups.start * SLOW * WIDTH..(groups.end * SLOW * WIDTH).min(frames)], active, scratch);
        Block::apply_all::<WIDTH>(after, &mut h[middle.start * WIDTH..middle.end * WIDTH]);
        let kept = &mut h[keep.start * WIDTH..keep.end * WIDTH];
        for row in kept.as_chunks_mut::<WIDTH>().0 {
            row.iter_mut().zip(self.gain.iter().zip(&self.shift)).for_each(|(v, (gain, shift))| *v = (*v * gain + shift).max(0.));
        }
        // Quantize after the last activation, before projecting it to letters.
        // Pool by song position so a cut after an odd frame doesn't shift the rest.
        out.word_features.reserve(keep.len().div_ceil(2));
        for (i, row) in kept.as_chunks::<WIDTH>().0.iter().enumerate() {
            let compressed = row.map(|v| (v * 16.).round() as i8);
            if (out.events.len() + i).is_multiple_of(2) {
                out.word_features.push(compressed);
            } else {
                let first = out.word_features.last_mut().unwrap();
                for (a, b) in first.iter_mut().zip(compressed) {
                    *a = a.saturating_add(b);
                }
            }
        }
        // Each slow row has room for all four frames of logits, including the final partial group.
        const SCORES: usize = 2 * KINDS + 2;
        const { assert!(SLOW * SCORES <= WIDE) };
        low.truncate(keep.len() * SCORES);
        self.heads.apply_into(&mut self.heads.weights.unpack(), kept, &mut low);
        drop(h);
        out.letters.reserve(2 * keep.len());
        out.events.reserve(keep.len());
        for row in low.as_chunks::<SCORES>().0 {
            for some in row.as_chunks::<KINDS>().0 {
                let top = some.iter().copied().fold(f32::MIN, f32::max);
                let total = top + some.iter().map(|v| (v - top).exp()).sum::<f32>().ln();
                out.letters.push(some.map(|v| v - total));
            }
            out.events.push([row[2 * KINDS], row[2 * KINDS + 1]]);
        }
    }
}

/// Hears a song as it is decoded.
pub struct LetterListener {
    model: Arc<LetterModel>,
    spectrum: Spectrum,
    /// Frames not read yet, or needed again: from [`EDGE`] before the first one that has no answer.
    frames: Vec<[f32; BANDS]>,
    /// Of the frames kept, how many are answered already.
    answered: usize,
    sung: Sung,
}

impl LetterListener {
    pub fn new(model: Arc<LetterModel>, rate: u32, channels: usize) -> Self {
        Self { model, spectrum: Spectrum::new(rate, channels), frames: Vec::new(), answered: 0, sung: Sung::default() }
    }

    /// The next interleaved samples.
    pub fn feed(&mut self, samples: &[f32]) {
        self.spectrum.feed(samples, &mut self.frames);
        while self.frames.len() >= self.answered + PIECE + EDGE {
            self.read(PIECE);
        }
    }

    /// Answers `count` frames.
    fn read(&mut self, count: usize) {
        let (from, to) = (self.answered, self.answered + count);
        self.model.run(&self.frames[..(to + EDGE).min(self.frames.len())], from..to, &mut self.sung);
        let gone = to.saturating_sub(EDGE);
        self.frames.drain(..gone);
        self.answered = to - gone;
    }

    /// After the last samples.
    pub fn finish(mut self) -> Sung {
        self.spectrum.finish(&mut self.frames);
        while let left @ 1.. = self.frames.len() - self.answered {
            self.read(left.min(PIECE));
        }
        self.into_sung()
    }

    fn into_sung(mut self) -> Sung {
        // Training repeats the last event to complete an odd pair.
        if !self.sung.events.len().is_multiple_of(2) {
            for v in self.sung.word_features.last_mut().unwrap() {
                *v = v.saturating_add(*v);
            }
        }
        self.sung
    }
}

/// The bands of [`super::LogMel`], two as one, [`EVENTS`] times a second at every rate.
struct Spectrum {
    rate: f64,
    channels: usize,
    /// Mono samples from `first` on, those a frame to come still needs.
    kept: Vec<f32>,
    first: usize,
    /// Frames made.
    made: usize,
    fft: Arc<dyn Fft<f32>>,
    size: usize,
    window: Vec<f32>,
    bank: Bank<MELS>,
    work: Vec<Complex32>,
    scratch: Vec<Complex32>,
    magnitude: Vec<f32>,
}

/// Samples of a frame where the network learned, and their rate.
const LEARNED: (f64, f64) = (1024., 22050.);

impl Spectrum {
    fn new(rate: u32, channels: usize) -> Self {
        let rate = f64::from(rate);
        let long = (LEARNED.0 / LEARNED.1 * rate / 2.).round() as usize * 2;
        // A size the transform is fast for.
        let size = long.next_multiple_of(64);
        let fft = FftPlanner::default().forward(size);
        let window: Vec<f32> = (0..long).map(|i| (0.5 - 0.5 * (2. * std::f64::consts::PI * i as f64 / long as f64).cos()) as f32).collect();
        let bins = size / 2 + 1;
        let wide = rate / size as f64 / (LEARNED.1 / LEARNED.0);
        let gain = f64::from(GAIN) / LEARNED.0.sqrt() * LEARNED.0 / long as f64 * wide;
        let bank = Bank::new(rate, size, bins, SPAN, gain as f32);
        let used = bank.bins();
        let scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
        Self { rate, channels: channels.max(1), kept: vec![0.; long / 2], first: 0, made: 0, fft, size, window, bank, work: vec![Complex32::default(); size], scratch, magnitude: vec![0.; used] }
    }

    /// The first sample of a frame's window. Half a window of silence comes before the song.
    fn start(&self, frame: usize) -> usize {
        (frame as f64 * self.rate / EVENTS).round() as usize
    }

    fn feed(&mut self, samples: &[f32], out: &mut Vec<[f32; BANDS]>) {
        match self.channels {
            1 => self.kept.extend_from_slice(samples),
            2 => self.kept.extend(samples.as_chunks::<2>().0.iter().map(|c| c.iter().sum::<f32>() * 0.5)),
            n => {
                let share = 1. / n as f32;
                self.kept.extend(samples.chunks_exact(n).map(|c| c.iter().sum::<f32>() * share));
            }
        }
        while self.start(self.made + 1) + self.window.len() <= self.first + self.kept.len() {
            self.two(out);
        }
    }

    /// Two frames with one transform.
    fn two(&mut self, out: &mut Vec<[f32; BANDS]>) {
        let [a, b] = [0, 1].map(|k| self.start(self.made + k) - self.first);
        // The loop below overwrites both halves of each windowed sample.
        self.work[self.window.len()..].fill(Complex32::default());
        for (i, (to, w)) in self.work.iter_mut().zip(&self.window).enumerate() {
            *to = Complex32::new(self.kept[a + i] * w, self.kept[b + i] * w);
        }
        self.fft.process_with_scratch(&mut self.work, &mut self.scratch);
        for second in [false, true] {
            for (k, to) in self.magnitude.iter_mut().enumerate() {
                let (x, y) = (self.work[k], self.work[(self.size - k) % self.size].conj());
                *to = 0.5 * if second { x - y } else { x + y }.norm();
            }
            let fine = self.bank.energies(&self.magnitude);
            out.push(std::array::from_fn(|b| (1. + (fine[2 * b] + fine[2 * b + 1]) / 2.).ln()));
        }
        self.made += 2;
        let gone = self.start(self.made).min(self.first + self.kept.len()) - self.first;
        // Moving what is left for every frame would cost more than the transform.
        if gone > 1 << 15 {
            self.kept.drain(..gone);
            self.first += gone;
        }
    }

    /// The frames up to the end, with silence behind it.
    fn finish(&mut self, out: &mut Vec<[f32; BANDS]>) {
        let seconds = (self.first + self.kept.len() - self.window.len() / 2) as f64 / self.rate;
        let frames = (seconds * EVENTS) as usize;
        self.kept.resize(self.start(frames + 1) + self.window.len() - self.first, 0.);
        while self.made < frames {
            self.two(out);
        }
        out.truncate(out.len() - (self.made - frames));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeping_one_frame_between_cuts_preserves_both_sides() {
        let model = LetterModel::bundled();
        let n = 2 * EDGE + 7;
        let frames: Vec<_> = (0..n).map(|t| std::array::from_fn(|b| ((t * 13 + b * 3) % 97) as f32 / 24.)).collect();
        let mut all = Sung::default();
        model.run(&frames, 0..n, &mut all);
        assert_eq!((all.letters.len(), all.events.len()), (2 * n, n));
        assert_eq!(all.acoustic.len(), n);
        assert!(all.acoustic.iter().flatten().any(|&v| v != 0));
        assert_eq!(all.word_features.len(), n.div_ceil(2));
        assert!(all.word_features.iter().flatten().all(|&v| v >= 0));
        assert!(all.word_features.iter().flatten().any(|&v| v > 0));
        for row in &all.letters {
            let mass: f32 = row.iter().map(|p| p.exp()).sum();
            assert!((mass - 1.0).abs() < 1e-5, "letter probabilities sum to {mass}");
        }
        // Both cuts are inside one slow group. The final group is incomplete.
        let mut joined = Sung::default();
        for keep in [0..EDGE + 1, EDGE + 1..EDGE + 2, EDGE + 2..n] {
            model.run(&frames, keep, &mut joined);
        }
        assert!(all == joined);
    }

    #[test]
    fn stereo_windows_use_only_the_spectrum_the_bands_cover() {
        // The 8,192 complete stereo frames yield one spectrum per 512
        // samples at 22,050 Hz. The trailing half-frame contributes nothing.
        for (rate, count) in [(16_000, 22), (44_100, 8), (48_000, 7), (96_000, 3)] {
            let samples: Vec<f32> = (0..16_385).map(|i| (i as f32 * 0.13).sin()).collect();
            let mono: Vec<f32> = samples.as_chunks::<2>().0.iter().map(|c| (c[0] + c[1]) * 0.5).collect();
            let mut reference = Spectrum::new(rate, 1);
            reference.magnitude.resize(reference.size / 2 + 1, 0.);
            let mut expected = Vec::new();
            reference.feed(&mono, &mut expected);
            reference.finish(&mut expected);
            let mut stereo = Spectrum::new(rate, 2);
            let mut actual = Vec::new();
            for chunk in samples.chunks(514) {
                stereo.feed(chunk, &mut actual);
            }
            stereo.finish(&mut actual);
            assert_eq!(actual.len(), count, "{rate} Hz");
            assert!(actual.iter().flatten().any(|&v| v > 0.0), "silent spectrum at {rate} Hz");
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn a_chunk_boundary_never_sounds_like_a_gap() {
        let model = LetterModel::bundled();
        let frames: Vec<_> = (0..3 * ROWS + 1).map(|t| std::array::from_fn(|b| ((t * 13 + b * 3) % 31) as f32 / 31.)).collect();
        let listen = |frames: &[[f32; BANDS]]| {
            let mut x = model.features(frames);
            Block::apply_all::<WIDTH>(&model.blocks[3..4], &mut x);
            x
        };
        // Moving the chunks by one frame also changes whether the last one is full.
        // Once the three convolutions and the widest temporal block have enough history,
        // neither the reused overlap nor an input overwritten by a residual can change a row.
        let all = listen(&frames);
        let shifted = listen(&frames[1..]);
        let history = 3 + KERNEL / 2 * model.blocks[3].dilation;
        for (&a, &b) in all[WIDTH..].iter().zip(&shifted).skip(history * WIDTH) {
            assert!((a - b).abs() < 1e-4, "{a} vs {b}");
        }
    }

    /// The sound `example` of `automix/lyrics.py` makes, at any rate.
    fn example(rate: u32) -> Vec<f32> {
        let (rate, tau, mut turn) = (f64::from(rate), 2. * std::f64::consts::PI, 0.);
        (0..(30. * rate) as usize)
            .map(|i| {
                let t = i as f64 / rate;
                let hz = 180. * 2f64.powf((tau * 0.23 * t).sin() / 2.);
                turn += tau * hz / rate;
                let mouth = 900. + 500. * (tau * 1.7 * t).sin();
                let sung = if (tau * 1.1 * t).sin() > -0.4 { (1..24).map(|k| (f64::from(k) * turn).sin() / (1. + ((f64::from(k) * hz - mouth) / 300.).powi(2))).sum() } else { 0. };
                (0.05 * sung + 0.2 * (tau * 55. * t).sin() * (-6. * (2. * t % 1.)).exp()) as f32
            })
            .collect()
    }

    fn heard(model: &Arc<LetterModel>, rate: u32) -> Sung {
        let mut listener = LetterListener::new(model.clone(), rate, 1);
        example(rate).chunks(4410).for_each(|x| listener.feed(x));
        listener.finish()
    }

    /// A network just trained, from the folder of its run in `NORI_LETTERS`: `letters.weights` and what `letters.test.f32`
    /// says it hears.
    #[test]
    #[ignore = "needs a trained network"]
    fn files_match_the_exporter() {
        let folder = std::path::PathBuf::from(std::env::var("NORI_LETTERS").unwrap());
        let model = Arc::new(LetterModel::load(std::fs::read(folder.join("letters.weights")).unwrap().leak()));
        let told: Vec<f32> = std::fs::read(folder.join("letters.test.f32")).unwrap().as_chunks::<4>().0.iter().map(|&b| f32::from_le_bytes(b)).collect();
        for rate in [16000, 44100, 48000, 96000] {
            let begun = std::time::Instant::now();
            let sung = heard(&model, rate);
            println!("{rate} Hz: 30 s in {:.0} ms", begun.elapsed().as_secs_f64() * 1000.);
            assert_eq!((sung.letters.len(), sung.events.len()), (2 * (30. * EVENTS) as usize, (30. * EVENTS) as usize));
            let letters: Vec<f32> = sung.letters.iter().step_by(97).flatten().copied().collect();
            let events: Vec<f32> = sung.events.iter().step_by(97).flatten().map(|v| 1. / (1. + (-v).exp())).collect();
            assert_eq!(told.len(), letters.len() + events.len());
            // The exporter writes log probabilities for letters, probabilities for events.
            let letter_error = letters.iter().zip(&told).map(|(a, b)| (a.exp() - b.exp()).abs()).fold(0f32, f32::max);
            let event_error = events.iter().zip(&told[letters.len()..]).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
            println!("letters up to {letter_error:.3} off, events {event_error:.3}");
            assert!(letter_error < 0.1 && event_error < 0.05);
        }
    }
}
