//! Nori's rhythm model. It reads up to 30 seconds of log-mel frames and scores each for a beat and a
//! bar start. Two stages of attention over frequency and time find instruments and their patterns.
//! Six wider layers then follow the pulse, half as many frames at a time.
//!
//! The analysis worker runs it, never the audio thread.

#[cfg(target_arch = "aarch64")]
use crate::automix::narrow;
use super::{MELS, WINDOW};
use wide::{f32x4, f32x8};

const HEAD: usize = 32;
/// Channels of the layers over time.
const WIDTH: usize = 320;
const KERNELS: [usize; 6] = [7, 11, 15, 15, 23, 31];

// The exporter writes the layers in the order they run.
pub(super) struct Weights(pub(super) &'static [u8]);

impl Weights {
    pub(super) fn floats(&mut self, n: usize) -> Vec<f32> {
        let (bytes, rest) = self.0.split_at(n * 4);
        self.0 = rest;
        bytes.as_chunks::<4>().0.iter().map(|&v| f32::from_le_bytes(v)).collect()
    }

    pub(super) fn matrix(&mut self, inputs: usize, outputs: usize) -> Matrix {
        let scale = self.floats(outputs);
        let (values, rest) = self.0.split_at(inputs * outputs);
        self.0 = rest;
        Matrix { values, scale }
    }
}

/// Signed bytes with a scale for each output. They stay in the executable and are only unpacked while
/// their layer runs, so a loaded model holds a few hundred kilobytes instead of 37 MB.
pub(super) struct Matrix {
    values: &'static [u8],
    scale: Vec<f32>,
}

impl Matrix {
    pub(super) fn inputs(&self) -> usize {
        self.values.len() / self.scale.len()
    }

    fn expand(&self) -> Vec<f32> {
        let mut out = Vec::with_capacity(self.values.len());
        for row in self.values.chunks_exact(self.scale.len()) {
            out.extend(row.iter().zip(&self.scale).map(|(&v, s)| f32::from(v as i8) * s));
        }
        out
    }

    pub(super) fn unpack(&self) -> Factor {
        #[cfg(target_arch = "aarch64")]
        if narrow::available() {
            return Factor::Bytes(narrow::Packed::weights(self.values, &self.scale));
        }
        Factor::Floats(self.expand(), self.inputs())
    }
}

/// The right side of a product, in the form this processor multiplies fastest.
pub(super) enum Factor {
    Floats(Vec<f32>, usize),
    #[cfg(target_arch = "aarch64")]
    Bytes(narrow::Packed),
}

impl Factor {
    fn multiply(&self, x: &[f32], out: &mut [f32]) {
        match self {
            Self::Floats(weights, inputs) => multiply(x, weights, out, *inputs, false, 1.),
            #[cfg(target_arch = "aarch64")]
            Self::Bytes(weights) => weights.multiply(x, out),
        }
    }
}

/// Queries scored at once. All 750 rows of a window would spill the scores out of cache.
const ROWS: usize = 96;

/// Score `query` against each `key`, turn the scores into shares and add up the `value`s in those shares.
fn attend(query: &[f32], key: &[f32], value: &[f32], scores: &mut [f32], mixed: &mut [f32]) {
    let length = key.len() / HEAD;
    let scale = 1. / (HEAD as f32).sqrt();
    let batches = query.chunks(ROWS * HEAD).zip(mixed.chunks_mut(ROWS * HEAD));
    #[cfg(target_arch = "aarch64")]
    if narrow::available() {
        let (key, value) = (narrow::Packed::rows(key, HEAD, scale), narrow::Halves::new(value));
        for (query, mixed) in batches {
            let scores = &mut scores[..query.len() / HEAD * length];
            key.multiply(query, scores);
            value.mix(scores, mixed);
        }
        return;
    }
    for (query, mixed) in batches {
        let scores = &mut scores[..query.len() / HEAD * length];
        multiply(query, key, scores, HEAD, true, scale);
        scores.chunks_exact_mut(length).for_each(softmax);
        multiply(scores, value, mixed, length, false, 1.);
    }
}

// Matrices are row-major. The transposed form scores queries against rows of keys.
fn multiply(left: &[f32], right: &[f32], out: &mut [f32], depth: usize, transpose: bool, scale: f32) {
    let (rows, cols) = (left.len() / depth, right.len() / depth);
    assert_eq!(left.len(), rows * depth);
    assert_eq!(right.len(), depth * cols);
    assert_eq!(out.len(), rows * cols);
    let (rs, cs) = if transpose { (1, depth as isize) } else { (cols as isize, 1) };
    let (left, right, out) = (left.as_ptr(), right.as_ptr(), out.as_mut_ptr());
    // SAFETY: the checks cover both inputs and every output element. Transposition swaps
    // strides within the right matrix. The output is exclusively borrowed and contiguous.
    unsafe { matrixmultiply::sgemm(rows, depth, cols, scale, left, depth as isize, 1, right, rs, cs, 0., out, cols as isize, 1) }
}

pub(super) fn add(x: &mut [f32], change: &[f32]) {
    x.iter_mut().zip(change).for_each(|(x, d)| *x += d);
}

// Fit the eighth root of the normal tail on [0, 6]. Squaring three times and using
// symmetry gives GELU on both sides of zero. Beyond six the tail contributes under 1e-8.
fn gelu(values: &mut [f32]) {
    use f32x4 as V;
    const COEFFICIENTS: [V; 11] = [
        V::splat(0.917_004_05),
        V::splat(-0.091_458_34),
        V::splat(-0.031_922_627),
        V::splat(-0.000_686_376_9),
        V::splat(0.001_524_814_8),
        V::splat(0.000_017_324_697),
        V::splat(-0.000_051_673_134),
        V::splat(0.000_004_816_082_3),
        V::splat(1.949_533_3e-7),
        V::splat(-4.881_476e-8),
        V::splat(1.990_614_1e-9),
    ];
    let (blocks, tail) = values.as_chunks_mut::<4>();
    assert!(tail.is_empty());
    for block in blocks {
        let v = V::from_array(*block);
        let x = v.abs().fast_min(const { V::splat(6.) });
        let mut p = COEFFICIENTS[10];
        for &c in COEFFICIENTS[..10].iter().rev() {
            p = p.mul_add(x, c);
        }
        let p = p * p;
        let p = p * p;
        *block = x.mul_neg_add(p * p, v.fast_max(V::ZERO)).to_array();
    }
}

fn sigmoid(v: f32x8) -> f32x8 {
    f32x8::ONE / (f32x8::ONE + (-v).exp())
}

// Reduce a nonpositive argument by powers of two and evaluate exp on [-ln(2)/2, ln(2)/2].
// Smaller terms round away in the sum.
#[inline(always)]
fn exp_negative(x: f32x8) -> f32x8 {
    use wide::{bytemuck::cast, i32x8};
    // Keep the vectors constant. Apple builds can otherwise call
    // memset_pattern16 for each coefficient in every eight scores.
    const COEFFICIENTS: [f32x8; 6] = [
        f32x8::splat(1. / 5040.),
        f32x8::splat(1. / 720.),
        f32x8::splat(1. / 120.),
        f32x8::splat(1. / 24.),
        f32x8::splat(1. / 6.),
        f32x8::splat(0.5),
    ];
    let x = x.fast_max(const { f32x8::splat(-87.) });
    let n = (x * f32x8::LOG2_E).round_ties_even();
    let power: f32x8 = cast((n.fast_trunc_int() + const { i32x8::splat(127) }) << 23);
    let r = n.mul_neg_add(const { f32x8::splat(0.693_359_4) }, x);
    let r = n.mul_add(const { f32x8::splat(0.000_212_194_44) }, r);
    let mut p = COEFFICIENTS[0];
    for &c in &COEFFICIENTS[1..] {
        p = p.mul_add(r, c);
    }
    (p.mul_add(r * r, r) + f32x8::ONE) * power
}

fn softmax(row: &mut [f32]) {
    let (blocks, tail) = row.as_chunks_mut::<8>();
    let top = blocks.iter().fold(f32x8::NEG_INFINITY, |a, &b| a.fast_max(f32x8::from_array(b))).to_array();
    let top = top.into_iter().chain(tail.iter().copied()).fold(f32::NEG_INFINITY, f32::max);
    let mut sum = f32x8::ZERO;
    for block in blocks.iter_mut() {
        let weight = exp_negative(f32x8::from_array(*block) - f32x8::splat(top));
        sum += weight;
        *block = weight.to_array();
    }
    let mut total = sum.reduce_add();
    for v in tail.iter_mut() {
        *v = (*v - top).max(-87.).exp();
        total += *v;
    }
    row.iter_mut().for_each(|v| *v /= total);
}

fn normalize(x: &[f32], scale: &[f32]) -> Vec<f32> {
    let width = scale.len();
    let mut out = vec![0.; x.len()];
    for (row, dst) in x.chunks_exact(width).zip(out.chunks_exact_mut(width)) {
        // Add eight sums side by side, which the compiler may not do on its own.
        let squares = row.as_chunks::<8>().0.iter().fold(f32x8::ZERO, |sum, &v| f32x8::from_array(v).mul_add(f32x8::from_array(v), sum));
        let factor = (width as f32).sqrt() / squares.reduce_add().sqrt().max(1e-12);
        for ((d, v), gain) in dst.iter_mut().zip(row).zip(scale) {
            *d = v * factor * gain;
        }
    }
    out
}

// Swap time and frequency while keeping the channels for each bin together.
fn transpose(x: &[f32], columns: usize, channels: usize) -> Vec<f32> {
    let rows = x.len() / columns / channels;
    let mut out = vec![0.; x.len()];
    for (i, src) in x.chunks_exact(channels).enumerate() {
        let at = ((i % columns) * rows + i / columns) * channels;
        out[at..at + channels].copy_from_slice(src);
    }
    out
}

pub(super) struct Linear {
    pub(super) weights: Matrix,
    pub(super) bias: Vec<f32>,
}

impl Linear {
    pub(super) fn load(w: &mut Weights, inputs: usize, outputs: usize) -> Self {
        Self { weights: w.matrix(inputs, outputs), bias: w.floats(outputs) }
    }

    pub(super) fn apply(&self, x: &[f32]) -> Vec<f32> {
        self.apply_with(&self.weights.unpack(), x)
    }

    pub(super) fn apply_with(&self, weights: &Factor, x: &[f32]) -> Vec<f32> {
        let mut y = vec![0.; x.len() / self.weights.inputs() * self.bias.len()];
        weights.multiply(x, &mut y);
        y.chunks_exact_mut(self.bias.len()).for_each(|row| add(row, &self.bias));
        y
    }
}

/// A convolution over `[time][frequency][channel]`, three frames wide, followed by GELU.
struct Convolution {
    kernel: Linear,
    /// Bins the kernel covers, how many it moves by, and empty bins beyond either edge.
    height: usize,
    step: usize,
    pad: usize,
    /// Keep one of this many frames.
    every: usize,
}

impl Convolution {
    fn load(w: &mut Weights, [inputs, outputs]: [usize; 2], height: usize, step: usize, pad: usize, every: usize) -> Self {
        Self { kernel: Linear::load(w, 3 * height * inputs, outputs), height, step, pad, every }
    }

    fn apply(&self, x: &[f32], bins: usize) -> Vec<f32> {
        let width = self.kernel.weights.inputs();
        let inputs = width / 3 / self.height;
        let frames = x.len() / bins / inputs;
        let times = frames.div_ceil(self.every);
        let rows = (bins + 2 * self.pad - self.height) / self.step + 1;
        let weights = self.kernel.weights.unpack();
        // Only materialize the patches of 64 frames at a time to bound the scratch space.
        const BATCH: usize = 64;
        let mut patches = vec![0.; BATCH * rows * width];
        let mut out = Vec::with_capacity(times * rows * self.kernel.bias.len());
        for first in (0..times).step_by(BATCH) {
            let count = BATCH.min(times - first) * rows;
            for (at, patch) in patches[..count * width].chunks_exact_mut(width).enumerate() {
                let (center, low) = ((first + at / rows) * self.every, at % rows * self.step);
                // The bins of one frame lie side by side. Silence surrounds the window and pads its edges.
                let (from, to) = (low.max(self.pad), (low + self.height).min(bins + self.pad));
                for (i, dst) in patch.chunks_exact_mut(self.height * inputs).enumerate() {
                    let time = center + i;
                    if (1..=frames).contains(&time) {
                        let (before, rest) = dst.split_at_mut((from - low) * inputs);
                        let (inside, after) = rest.split_at_mut((to - from) * inputs);
                        before.fill(0.);
                        inside.copy_from_slice(&x[((time - 1) * bins + from - self.pad) * inputs..][..inside.len()]);
                        after.fill(0.);
                    } else {
                        dst.fill(0.);
                    }
                }
            }
            out.extend(self.kernel.apply_with(&weights, &patches[..count * width]));
        }
        gelu(&mut out);
        out
    }
}

struct Attention {
    norm: Vec<f32>,
    qkv: Matrix,
    gate: Linear,
    output: Matrix,
}

impl Attention {
    fn load(w: &mut Weights, channels: usize) -> Self {
        Self {
            norm: w.floats(channels),
            qkv: w.matrix(channels, 3 * channels),
            gate: Linear::load(w, channels, channels / HEAD),
            output: w.matrix(channels, channels),
        }
    }

    /// Add the attention within each run of `length` rows.
    fn apply(&self, x: &mut [f32], length: usize, rotation: &[(f32, f32)]) {
        let channels = self.norm.len();
        let heads = channels / HEAD;
        let (qkv, output) = (self.qkv.unpack(), self.output.unpack());
        let [mut query, mut key, mut value, mut mixed] = [(); 4].map(|_| vec![0.; length * HEAD]);
        let mut scores = vec![0.; ROWS * length];
        // Keep whole runs together so each query sees the entire time or frequency axis.
        for data in x.chunks_mut((2048 / length).max(1) * length * channels) {
            let input = normalize(data, &self.norm);
            let gates = self.gate.apply(&input);
            let mut all = vec![0.; input.len() * 3];
            qkv.multiply(&input, &mut all);
            let mut joined = input;
            for (run, all) in all.chunks_exact(length * 3 * channels).enumerate() {
                for head in 0..heads {
                    let at = head * HEAD;
                    for (t, row) in all.chunks_exact(3 * channels).enumerate() {
                        let to = t * HEAD..(t + 1) * HEAD;
                        let turn = &rotation[t * HEAD / 2..][..HEAD / 2];
                        rotate(&mut query[to.clone()], &row[at..at + HEAD], turn);
                        rotate(&mut key[to.clone()], &row[channels + at..][..HEAD], turn);
                        value[to].copy_from_slice(&row[2 * channels + at..][..HEAD]);
                    }
                    attend(&query, &key, &value, &mut scores, &mut mixed);
                    for (t, row) in mixed.as_chunks::<HEAD>().0.iter().enumerate() {
                        let offset = (run * length + t) * heads + head;
                        let gate = 1. / (1. + (-gates[offset]).exp());
                        for (dst, v) in joined[offset * HEAD..][..HEAD].iter_mut().zip(row) {
                            *dst = v * gate;
                        }
                    }
                }
            }
            let mut change = vec![0.; joined.len()];
            output.multiply(&joined, &mut change);
            add(data, &change);
        }
    }
}

fn rotate(dst: &mut [f32], src: &[f32], rotation: &[(f32, f32)]) {
    for ((to, v), &(sin, cos)) in dst.as_chunks_mut::<2>().0.iter_mut().zip(src.as_chunks::<2>().0).zip(rotation) {
        *to = [v[0] * cos - v[1] * sin, v[0] * sin + v[1] * cos];
    }
}

struct FeedForward {
    norm: Vec<f32>,
    expand: Linear,
    reduce: Linear,
}

impl FeedForward {
    fn load(w: &mut Weights, channels: usize) -> Self {
        Self { norm: w.floats(channels), expand: Linear::load(w, channels, 3 * channels), reduce: Linear::load(w, 3 * channels, channels) }
    }

    fn apply(&self, x: &mut [f32]) {
        let (expand, reduce) = (self.expand.weights.unpack(), self.reduce.weights.unpack());
        for data in x.chunks_mut(1024 * self.norm.len()) {
            let mut hidden = self.expand.apply_with(&expand, &normalize(data, &self.norm));
            gelu(&mut hidden);
            add(data, &self.reduce.apply_with(&reduce, &hidden));
        }
    }
}

/// Attention over the bins of each frame, then over the frames of each bin.
struct Stage {
    frequency: (Attention, FeedForward),
    time: (Attention, FeedForward),
}

impl Stage {
    fn load(w: &mut Weights, channels: usize) -> Self {
        let mut layer = || (Attention::load(w, channels), FeedForward::load(w, channels));
        Self { frequency: layer(), time: layer() }
    }

    fn apply(&self, mut x: Vec<f32>, bins: usize, rotation: &[(f32, f32)]) -> Vec<f32> {
        let channels = self.frequency.0.norm.len();
        self.frequency.0.apply(&mut x, bins, rotation);
        self.frequency.1.apply(&mut x);
        let mut x = transpose(&x, bins, channels);
        let frames = x.len() / bins / channels;
        self.time.0.apply(&mut x, frames, rotation);
        self.time.1.apply(&mut x);
        transpose(&x, frames, channels)
    }
}

/// A gated convolution over time within each channel, normalized over the window in eight groups.
struct Local {
    norm: Vec<f32>,
    open: Linear,
    kernel: Matrix,
    gain: Vec<f32>,
    bias: Vec<f32>,
    close: Linear,
}

impl Local {
    fn load(w: &mut Weights, taps: usize) -> Self {
        Self {
            norm: w.floats(WIDTH),
            open: Linear::load(w, WIDTH, 2 * WIDTH),
            kernel: w.matrix(taps, WIDTH),
            gain: w.floats(WIDTH),
            bias: w.floats(WIDTH),
            close: Linear::load(w, WIDTH, WIDTH),
        }
    }

    fn apply(&self, x: &mut [f32]) {
        let mut gated = Vec::with_capacity(x.len());
        for row in self.open.apply(&normalize(x, &self.norm)).as_chunks::<{ 2 * WIDTH }>().0 {
            let (value, gate) = row.split_at(WIDTH);
            for (v, g) in value.as_chunks::<8>().0.iter().zip(gate.as_chunks::<8>().0) {
                gated.extend((f32x8::from_array(*v) * sigmoid(f32x8::from_array(*g))).to_array());
            }
        }
        let (kernel, half) = (self.kernel.expand(), self.kernel.inputs() / 2);
        let mut y = vec![0.; x.len()];
        for (t, dst) in y.as_chunks_mut::<WIDTH>().0.iter_mut().enumerate() {
            let skip = half.saturating_sub(t);
            let rows = &gated.as_chunks::<WIDTH>().0[t + skip - half..];
            for (weights, row) in kernel.as_chunks::<WIDTH>().0.iter().skip(skip).zip(rows) {
                for ((d, v), w) in dst.iter_mut().zip(row).zip(weights) {
                    *d += v * w;
                }
            }
        }
        const GROUP: usize = WIDTH / 8;
        let count = (y.len() / 8) as f64;
        for at in (0..WIDTH).step_by(GROUP) {
            let (mut sum, mut squares) = (0., 0.);
            for v in y.as_chunks::<WIDTH>().0.iter().flat_map(|row| &row[at..at + GROUP]) {
                sum += f64::from(*v);
                squares += f64::from(*v).powi(2);
            }
            let mean = sum / count;
            let scale = (1. / (squares / count - mean * mean + 1e-5).sqrt()) as f32;
            for row in y.as_chunks_mut::<WIDTH>().0 {
                for ((v, gain), bias) in row[at..at + GROUP].iter_mut().zip(&self.gain[at..]).zip(&self.bias[at..]) {
                    *v = (*v - mean as f32) * scale * gain + bias;
                }
            }
        }
        for block in y.as_chunks_mut::<8>().0 {
            let v = f32x8::from_array(*block);
            *block = (v * sigmoid(v)).to_array();
        }
        add(x, &self.close.apply(&y));
    }
}

pub(super) struct Network {
    rotation: Vec<(f32, f32)>,
    gain: Vec<f32>,
    bias: Vec<f32>,
    stem: [Convolution; 2],
    detail: Convolution,
    narrow: [Convolution; 3],
    stages: [Stage; 2],
    bands: Attention,
    project: Linear,
    layers: [(Attention, Local, FeedForward); KERNELS.len()],
    norm: Vec<f32>,
    widen: Linear,
    fuse: [Linear; 2],
    head: Linear,
    part: Linear,
    voice: Linear,
    shares: [Linear; 2],
}

impl Network {
    pub(super) fn load() -> Self {
        let mut weights = Weights(&nori_beat_model::ENDS);
        let w = &mut weights;
        let frequencies: [f32; HEAD / 2] = std::array::from_fn(|i| 10_000f32.powf(-2. * i as f32 / HEAD as f32));
        let rotation = (0..WINDOW).flat_map(|t| frequencies.map(|f| (t as f32 * f).sin_cos())).collect();
        let (gain, bias) = (w.floats(MELS), w.floats(MELS));
        let stem = [Convolution::load(w, [2, 32], 4, 4, 0, 1), Convolution::load(w, [32, 32], 3, 1, 1, 1)];
        let detail = Convolution::load(w, [32, 16], 4, 4, 0, 1);
        let first = Convolution::load(w, [32, 64], 2, 2, 0, 2);
        let wide = Stage::load(w, 64);
        let second = Convolution::load(w, [64, 128], 2, 2, 0, 1);
        let stages = [wide, Stage::load(w, 128)];
        let narrow = [first, second, Convolution::load(w, [128, 192], 2, 2, 0, 1)];
        let network = Self {
            rotation,
            gain,
            bias,
            stem,
            detail,
            narrow,
            stages,
            bands: Attention::load(w, 192),
            project: Linear::load(w, 4 * 192, WIDTH),
            layers: KERNELS.map(|taps| (Attention::load(w, WIDTH), Local::load(w, taps), FeedForward::load(w, WIDTH))),
            norm: w.floats(WIDTH),
            widen: Linear::load(w, WIDTH, 256),
            fuse: [Linear::load(w, 3 * 256, 128), Linear::load(w, 3 * 128, 128)],
            head: Linear::load(w, 128, 2),
            part: Linear::load(w, WIDTH, 1),
            voice: Linear::load(w, WIDTH, 1),
            shares: [Linear::load(w, MELS + 3 * WIDTH, 64), Linear::load(w, 2 * 64, 4)],
        };
        assert!(weights.0.is_empty());
        network
    }

    /// Describe the sound of every second frame, and keep the attacks in all of them.
    fn instruments(&self, mel: &[[f32; MELS]]) -> (Vec<f32>, Vec<f32>) {
        // Pair each level with its change since the frame before.
        let mut input = Vec::with_capacity(mel.len() * MELS * 2);
        let mut last = None;
        for row in mel {
            let row: [f32; MELS] = std::array::from_fn(|b| row[b] * self.gain[b] + self.bias[b]);
            let before = last.unwrap_or(row);
            input.extend(row.iter().zip(before).flat_map(|(v, b)| [*v, v - b]));
            last = Some(row);
        }
        // Each layer replaces the last one's output, which would otherwise live until the end.
        let mut x = self.stem[0].apply(&input, MELS);
        drop(input);
        let change = self.stem[1].apply(&x, 32);
        add(&mut x, &change);
        drop(change);
        // The slower layers lose a frame of precision. Keep the attacks to place each beat exactly.
        let detail = self.detail.apply(&x, 32);
        x = self.narrow[0].apply(&x, 32);
        x = self.stages[0].apply(x, 16, &self.rotation);
        x = self.narrow[1].apply(&x, 16);
        x = self.stages[1].apply(x, 8, &self.rotation);
        x = self.narrow[2].apply(&x, 8);
        self.bands.apply(&mut x, 4, &self.rotation);
        (self.project.apply(&x), detail)
    }

    /// How loud the singers, the drums, the bass and the instruments are at every second frame, from the spectrum and the
    /// three states kept of its rows: logits of their level, [`SHARE_DB`] under everything to all of it.
    fn shares(&self, mel: &[[f32; MELS]], states: [&[f32]; 3]) -> Vec<f32> {
        const WIDE: usize = 64;
        let mut input = Vec::with_capacity(mel.len().div_ceil(2) * (MELS + 3 * WIDTH));
        for (i, pair) in mel.chunks(2).enumerate() {
            input.extend((0..MELS).map(|b| pair.iter().map(|row| row[b]).sum::<f32>() / 8.));
            for (k, state) in states.iter().enumerate() {
                let row = &state[i * WIDTH..(i + 1) * WIDTH];
                // The last one is brought to one size already.
                let scale = if k == 2 { 1. } else { (WIDTH as f32 / row.iter().map(|v| v * v).sum::<f32>().max(1e-12)).sqrt() };
                input.extend(row.iter().map(|v| v * scale));
            }
        }
        let mut heard = self.shares[0].apply(&input);
        gelu(&mut heard);
        let rows = heard.as_chunks::<WIDE>().0;
        // Beside each row, how it is around it for a second.
        let mut both = Vec::with_capacity(2 * heard.len());
        for (i, row) in rows.iter().enumerate() {
            let around = &rows[i.saturating_sub(12)..(i + 13).min(rows.len())];
            both.extend(row);
            both.extend((0..WIDE).map(|c| around.iter().map(|x| x[c]).sum::<f32>() / around.len() as f32));
        }
        self.shares[1].apply(&both)
    }

    /// At each of up to [`WINDOW`] frames, logits for a beat, a bar start, if a bar starts there for a new part of the
    /// song, and for someone singing. Then those of [`Network::shares`].
    pub(super) fn run(&self, mel: &[[f32; MELS]]) -> Vec<[f32; 8]> {
        assert!(mel.len() <= WINDOW);
        if mel.is_empty() {
            return Vec::new();
        }
        let (mut x, detail) = self.instruments(mel);
        let half = x.len() / WIDTH;
        let (first, mut third) = (x.clone(), Vec::new());
        for (i, (attention, local, forward)) in self.layers.iter().enumerate() {
            attention.apply(&mut x, half, &self.rotation);
            local.apply(&mut x);
            forward.apply(&mut x);
            if i == 2 {
                third = x.clone();
            }
        }
        x = normalize(&x, &self.norm);
        let shares = self.shares(mel, [&first, &third, &x]);
        drop((first, third));
        // One for two frames: a part begins with a bar, whose own logit says when, and nobody sings for one.
        let (parts, voice) = (self.part.apply(&x), self.voice.apply(&x));
        x = self.widen.apply(&x);
        let mut both = Vec::with_capacity(mel.len() * 256);
        for (slow, detail) in x.as_chunks::<128>().0.iter().zip(detail.as_chunks::<{ 8 * 16 }>().0) {
            both.extend(slow);
            both.extend((0..16).flat_map(|c| (0..8).map(move |f| detail[f * 16 + c])));
        }
        drop((x, detail));
        for layer in &self.fuse {
            both = over_time(layer, &both);
        }
        let scores = self.head.apply(&both);
        scores.as_chunks::<2>().0.iter().enumerate().map(|(i, &[beat, bar])| {
            let share = shares.as_chunks::<4>().0[i / 2];
            [beat + bar, bar, parts[i / 2], voice[i / 2], share[0], share[1], share[2], share[3]]
        }).collect()
    }
}

/// How far under the whole song a part of it is heard at most, dB.
pub(super) const SHARE_DB: f32 = 30.;

/// A convolution over three frames, followed by GELU.
fn over_time(layer: &Linear, x: &[f32]) -> Vec<f32> {
    let channels = layer.weights.inputs() / 3;
    let mut padded = vec![0.; x.len() + 2 * channels];
    padded[channels..channels + x.len()].copy_from_slice(x);
    let mut patches = Vec::with_capacity(3 * x.len());
    for at in (0..x.len()).step_by(channels) {
        patches.extend(&padded[at..at + 3 * channels]);
    }
    let mut out = layer.apply(&patches);
    gelu(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    // The exporter scores the same clicks over a moving tone in PyTorch.
    fn probe(frames: usize) -> Vec<[f32; MELS]> {
        let level = |t: usize, b: usize| {
            let click = if t.is_multiple_of(25) { 90 } else { 0 };
            let accent = if t.is_multiple_of(100) && b < 24 { 40 } else { 0 };
            (t * 29 + b * 17 + t % 37 * (b / 2)) % 90 + click + accent
        };
        (0..frames).map(|t| std::array::from_fn(|b| level(t, b) as f32 / 24.)).collect()
    }

    #[test]
    fn packed_model_matches_the_exporter() {
        assert_eq!(Sha256::digest(&nori_beat_model::ENDS[..]).iter().map(|b| format!("{b:02x}")).collect::<String>(), "505fea698691c54674066c71c4d4c81febc920a5bc78ccdb092fcf1bcc4889aa");
        let network = Network::load();
        // A full window, and a short song with an odd number of frames.
        let full = [(0, [0.57001, -0.52037, -2.56287, -1.96603]), (1, [-1.38738, -1.15614, -2.56287, -1.96603]), (100, [2.86294, 1.96879, -4.09587, -2.84721]), (250, [3.23007, 0.27699, -3.64952, -2.73192]), (1499, [-0.22457, -0.94832, -3.70407, -2.53948])];
        let short = [(0, [0.51332, -0.89812, -2.89353, -2.01339]), (1, [-1.40833, -1.40995, -2.89353, -2.01339]), (100, [2.68269, 1.44416, -4.06279, -2.86605]), (250, [2.88163, 0.32579, -3.84658, -2.85656]), (406, [-2.81523, -3.03956, -2.88474, -1.87494])];
        // How loud the singers, the drums, the bass and the instruments are.
        let full_shares = [(0, [0.08439, 1.54493, -3.82955, -0.50614]), (100, [-0.06855, 3.42287, -5.41317, -0.93440]), (251, [0.04770, 3.38856, -5.18616, -0.85821]), (1499, [0.68116, 2.08057, -4.59491, -0.26250])];
        let short_shares = [(0, [0.01065, 1.57035, -3.86346, -0.41351]), (100, [-0.09348, 3.48928, -5.44260, -0.90050]), (406, [0.12027, 2.59533, -5.85031, -0.29477])];
        // Rounding every row to bytes moves these scores by up to 0.2, and by 0.03 on real music.
        #[cfg(target_arch = "aarch64")]
        let allowed = if narrow::available() { 0.25 } else { 1e-3 };
        #[cfg(not(target_arch = "aarch64"))]
        let allowed = 1e-3;
        for (frames, expected, shares) in [(WINDOW, &full[..], &full_shares[..]), (407, &short, &short_shares)] {
            let scores = network.run(&probe(frames));
            assert_eq!(scores.len(), frames);
            let expected = expected.iter().map(|x| (x, 0)).chain(shares.iter().map(|x| (x, 4)));
            for ((at, expected), from) in expected {
                for (actual, target) in scores[*at][from..].iter().zip(expected) {
                    assert!((actual - target).abs() < allowed, "frame {at} of {frames}: {actual} vs {target}");
                }
            }
        }
    }

    #[test]
    fn a_window_may_be_a_single_frame() {
        let network = Network::load();
        for frames in 0..4 {
            assert_eq!(network.run(&probe(frames)).len(), frames);
        }
    }

    #[test]
    fn gelu_matches_normal_cdf() {
        let mut values: Vec<_> = (-8192..8192).map(|i| i as f32 / 1024.).collect();
        let inputs = values.clone();
        gelu(&mut values);
        for (x, actual) in inputs.into_iter().zip(values) {
            let expected = 0.5 * x * libm::erfcf(-x * std::f32::consts::FRAC_1_SQRT_2);
            assert!((actual - expected).abs() < 1e-6, "gelu({x}) = {actual}, expected {expected}");
        }
    }

    #[test]
    fn softmax_handles_rows_of_any_length() {
        for n in [1, 4, 8, 16, 750, 747] {
            let mut row: Vec<_> = (0..n).map(|i| (i as f32 * 0.7).sin() * 9.).collect();
            let sum: f32 = row.iter().map(|v| v.exp()).sum();
            let expected: Vec<_> = row.iter().map(|v| v.exp() / sum).collect();
            softmax(&mut row);
            for (actual, expected) in row.iter().zip(expected) {
                assert!((actual - expected).abs() < 1e-6, "{n} scores");
            }
        }
    }
}
