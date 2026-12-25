//! Which letters are sung at every moment of a song, for lyrics to find the time of each word. Nori's own small network
//! reads a spectrum of 80 bands, 86 frames a second. Eight blocks listen along time and mix the channels, and six wide
//! ones between them see every eighth frame and so what is sung ten seconds around it.
//!
//! A song is fed as it is decoded. About a hundred seconds at a time are read, so a long one takes no more memory.

use std::sync::Arc;

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use wide::f32x8;

use super::network::{Linear, Weights};
use crate::automix::mel::Bank;

/// What the network tells apart: no letter, the space before a word, a to z and the apostrophe.
pub const LETTERS: &str = "_ abcdefghijklmnopqrstuvwxyz'";
pub const KINDS: usize = 29;
/// Frames of letters in a second of song.
pub const RATE: f64 = 2. * FPS;
/// Frames of everything after the first layers in a second.
const FPS: f64 = 22050. / 512.;
const BANDS: usize = 80;
/// Frames read at once, and those at each edge that are read again with what is beyond it.
const PIECE: usize = 4096;
const EDGE: usize = 256;
/// Rows worked on at once, for them to stay in cache.
const ROWS: usize = 64;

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

    fn apply(&self, x: &mut Vec<f32>) {
        let width = self.shift.len();
        let (rows, before) = (x.len() / width, x.clone());
        let (up, down) = (self.up.weights.unpack(), self.down.weights.unpack());
        for (part, out) in x.chunks_mut(ROWS * width).enumerate() {
            let mut heard: Vec<f32> = self.shift.iter().copied().cycle().take(out.len()).collect();
            for (row, to) in heard.chunks_exact_mut(width).enumerate() {
                for (k, gains) in self.along.chunks_exact(width).enumerate() {
                    let Some(from) = (part * ROWS + row + k * self.dilation).checked_sub(KERNEL / 2 * self.dilation).filter(|&t| t < rows) else { continue };
                    add_scaled(to, gains, &before[from * width..(from + 1) * width]);
                }
            }
            let mut mixed = self.up.apply_with(&up, &heard);
            relu(&mut mixed);
            super::network::add(out, &self.down.apply_with(&down, &mixed));
        }
    }
}

/// `to += gains * x`.
fn add_scaled(to: &mut [f32], gains: &[f32], x: &[f32]) {
    // Every width is a multiple of eight.
    for ((to, g), x) in to.as_chunks_mut::<8>().0.iter_mut().zip(gains.as_chunks::<8>().0).zip(x.as_chunks::<8>().0) {
        *to = f32x8::from(*g).mul_add(f32x8::from(*x), f32x8::from(*to)).to_array();
    }
}

fn relu(x: &mut [f32]) {
    x.iter_mut().for_each(|v| *v = v.max(0.));
}

/// A convolution over `[frame][band][channel]`, three frames and four bands wide, over every second band and one of `every`
/// frames.
fn convolve(kernel: &Linear, x: &[f32], bands: usize, every: usize) -> Vec<f32> {
    let channels = kernel.weights.inputs() / 12;
    let (row, frames) = (bands * channels, x.len() / (bands * channels));
    let weights = kernel.weights.unpack();
    let mut out = Vec::with_capacity(frames / every * bands / 2 * kernel.bias.len());
    let centres: Vec<usize> = (0..frames / every).map(|t| t * every).collect();
    let mut patches = Vec::new();
    for centres in centres.chunks(ROWS) {
        patches.clear();
        patches.resize(centres.len() * bands / 2 * 12 * channels, 0.);
        for (patch, (t, band)) in patches.chunks_exact_mut(12 * channels).zip(centres.iter().flat_map(|&t| (0..bands / 2).map(move |b| (t, 2 * b)))) {
            for (k, to) in patch.chunks_exact_mut(4 * channels).enumerate() {
                let Some(from) = (t + k).checked_sub(1).filter(|&t| t < frames) else { continue };
                // From one band before to two after, as far as there are any.
                let (low, high) = (band.max(1) - 1, (band + 3).min(bands));
                let at = (low + 1 - band) * channels;
                let src = &x[from * row + low * channels..from * row + high * channels];
                to[at..at + src.len()].copy_from_slice(src);
            }
        }
        let mut made = kernel.apply_with(&weights, &patches);
        relu(&mut made);
        out.append(&mut made);
    }
    out
}

impl LetterModel {
    pub fn load(bytes: &'static [u8]) -> Self {
        let mut w = Weights(bytes);
        let stem = [Linear::load(&mut w, 12, 8), Linear::load(&mut w, 12 * 8, 16), Linear::load(&mut w, 12 * 16, 16)];
        let mix = Linear::load(&mut w, BANDS / 8 * 16, WIDTH);
        let around = |w: &mut Weights, of: std::ops::Range<usize>| of.map(|k| Block::load(w, WIDTH, [1, 2, 4, 8, 1][k % 5])).collect::<Vec<_>>();
        let mut blocks = around(&mut w, 0..4);
        let less = Linear { weights: w.matrix(SLOW * WIDTH, WIDE), bias: vec![0.; WIDE] };
        let slow = (0..6).map(|k| Block::load(&mut w, WIDE, [1, 2, 4][k % 3])).collect();
        let more = Linear::load(&mut w, WIDE, WIDTH);
        blocks.extend(around(&mut w, 4..8));
        let model = Self { stem, mix, blocks, less, slow, more, gain: w.floats(WIDTH), shift: w.floats(WIDTH), heads: Linear::load(&mut w, WIDTH, 2 * KINDS + 2) };
        assert!(w.0.is_empty(), "the weights are of another network");
        model
    }

    /// For an even number of frames: how likely each letter is, as logarithms, and logits for someone singing and for a
    /// syllable that starts, one for two frames.
    fn run(&self, x: &[[f32; BANDS]]) -> (Vec<[f32; KINDS]>, Vec<[f32; 2]>) {
        let mut h = convolve(&self.stem[0], x.as_flattened(), BANDS, 1);
        h = convolve(&self.stem[1], &h, BANDS / 2, 2);
        h = convolve(&self.stem[2], &h, BANDS / 4, 1);
        h = self.mix.apply(&h);
        for (k, block) in self.blocks.iter().enumerate() {
            if k == self.blocks.len() / 2 {
                let frames = h.len();
                h.resize(frames.next_multiple_of(SLOW * WIDTH), 0.);
                let mut low = self.less.apply(&h);
                h.truncate(frames);
                self.slow.iter().for_each(|block| block.apply(&mut low));
                relu(&mut low);
                for (rows, more) in h.chunks_mut(SLOW * WIDTH).zip(self.more.apply(&low).chunks_exact(WIDTH)) {
                    rows.chunks_exact_mut(WIDTH).for_each(|row| super::network::add(row, more));
                }
            }
            block.apply(&mut h);
        }
        for row in h.chunks_exact_mut(WIDTH) {
            row.iter_mut().zip(self.gain.iter().zip(&self.shift)).for_each(|(v, (gain, shift))| *v = (*v * gain + shift).max(0.));
        }
        let (mut letters, mut events) = (Vec::with_capacity(x.len()), Vec::with_capacity(x.len() / 2));
        for row in self.heads.apply(&h).chunks_exact(2 * KINDS + 2) {
            for some in row.as_chunks::<KINDS>().0 {
                let top = some.iter().copied().fold(f32::MIN, f32::max);
                let total = top + some.iter().map(|v| (v - top).exp()).sum::<f32>().ln();
                letters.push(some.map(|v| v - total));
            }
            events.push([row[2 * KINDS], row[2 * KINDS + 1]]);
        }
        (letters, events)
    }
}

/// What is heard of a whole song.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Sung {
    /// At [`RATE`], how likely each of [`LETTERS`] is, as logarithms.
    pub letters: Vec<[f32; KINDS]>,
    /// At half that rate, logits for someone singing and for a syllable that starts.
    pub events: Vec<[f32; 2]>,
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
        while self.frames.len() >= self.answered + 2 * (PIECE + EDGE) {
            self.read(PIECE);
        }
    }

    /// Answers `count` pairs of frames.
    fn read(&mut self, count: usize) {
        let to = (self.answered + 2 * (count + EDGE)).min(self.frames.len() / 2 * 2);
        let (letters, events) = self.model.run(&self.frames[..to]);
        let from = self.answered;
        self.sung.letters.extend(&letters[from..from + 2 * count]);
        self.sung.events.extend(&events[from / 2..from / 2 + count]);
        let gone = (from + 2 * count).saturating_sub(2 * EDGE);
        self.frames.drain(..gone);
        self.answered = from + 2 * count - gone;
    }

    /// After the last samples.
    pub fn finish(mut self) -> Sung {
        self.spectrum.finish(&mut self.frames);
        while let left @ 1.. = self.frames.len().saturating_sub(self.answered) / 2 {
            self.read(left.min(PIECE));
        }
        self.sung
    }
}

/// Bands of a hearing that is the same at every rate: 32 ms at a time, [`RATE`] times a second.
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
    bank: Bank<BANDS>,
    work: Vec<Complex32>,
    scratch: Vec<Complex32>,
    magnitude: Vec<f32>,
}

/// The network learned from recordings at this rate, in frames of 186 samples, which it took for 1 / [`RATE`] of a second.
const LEARNED: f64 = 16000.;
const STRETCH: f64 = 186. * RATE / LEARNED;

impl Spectrum {
    fn new(rate: u32, channels: usize) -> Self {
        let rate = f64::from(rate);
        let long = (512. / LEARNED / STRETCH * rate / 2.).round() as usize * 2;
        // Bins as wide as then, or nearly, at a size the transform is fast for.
        let size = ((rate / LEARNED * 1024. / 64.).round() as usize * 64).max(long);
        let fft = FftPlanner::new().plan_fft_forward(size);
        let window: Vec<f32> = (0..long).map(|i| (0.5 - 0.5 * (2. * std::f64::consts::PI * i as f64 / long as f64).cos()) as f32).collect();
        let bins = size / 2 + 1;
        let wide = rate / size as f64 / (LEARNED / 1024.);
        let gain = 60. * 256. / window.iter().sum::<f32>() * wide as f32;
        let bank = Bank::new(rate * STRETCH.recip(), size, bins, (60., 7800.), gain);
        let scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
        Self { rate, channels: channels.max(1), kept: vec![0.; long / 2], first: 0, made: 0, fft, size, window, bank, work: vec![Complex32::default(); size], scratch, magnitude: vec![0.; bins] }
    }

    /// The first sample of a frame's window. Half a window of silence comes before the song.
    fn start(&self, frame: usize) -> usize {
        (frame as f64 * self.rate / RATE).round() as usize
    }

    fn feed(&mut self, samples: &[f32], out: &mut Vec<[f32; BANDS]>) {
        let share = 1. / self.channels as f32;
        self.kept.extend(samples.chunks_exact(self.channels).map(|c| c.iter().sum::<f32>() * share));
        while self.start(self.made + 1) + self.window.len() <= self.first + self.kept.len() {
            self.two(out);
        }
    }

    /// Two frames with one transform.
    fn two(&mut self, out: &mut Vec<[f32; BANDS]>) {
        let [a, b] = [0, 1].map(|k| self.start(self.made + k) - self.first);
        self.work.fill(Complex32::default());
        for (i, (to, w)) in self.work.iter_mut().zip(&self.window).enumerate() {
            *to = Complex32::new(self.kept[a + i] * w, self.kept[b + i] * w);
        }
        self.fft.process_with_scratch(&mut self.work, &mut self.scratch);
        for second in [false, true] {
            for (k, to) in self.magnitude.iter_mut().enumerate() {
                let (x, y) = (self.work[k], self.work[(self.size - k) % self.size].conj());
                *to = 0.5 * if second { x - y } else { x + y }.norm();
            }
            out.push(self.bank.log_mel(&self.magnitude));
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
        let frames = (seconds * FPS) as usize * 2;
        self.kept.resize(self.start(frames + 1) + self.window.len() - self.first, 0.);
        while self.made < frames {
            self.two(out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            assert_eq!((sung.letters.len(), sung.events.len()), (2 * (30. * FPS) as usize, (30. * FPS) as usize));
            let letters: Vec<f32> = sung.letters.iter().step_by(97).flatten().copied().collect();
            let events: Vec<f32> = sung.events.iter().step_by(97).flatten().map(|v| 1. / (1. + (-v).exp())).collect();
            assert_eq!(told.len(), letters.len() + events.len());
            let far = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(a, b)| (a.exp() - b.exp()).abs()).fold(0f32, f32::max);
            println!("letters up to {:.3} off, events {:.3}", far(&letters, &told), far(&events, &told[letters.len()..]));
            assert!(far(&letters, &told) < 0.1 && far(&events, &told[letters.len()..]) < 0.15);
        }
    }
}
