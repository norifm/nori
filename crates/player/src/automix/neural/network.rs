//! Nori's rhythm model. It reads up to 30 seconds of log-mel frames and scores each for a beat and a
//! bar start. Two stages of attention over frequency and time find instruments and their patterns.
//! Six wider layers then follow the pulse, half as many frames at a time.
//!
//! The analysis worker runs it, never the audio thread.

#[cfg(target_arch = "aarch64")]
use crate::automix::narrow;
use super::{MELS, WINDOW};
use super::weights::{Factor, Matrix, Weights};
use wide::{f32x4, f32x8};

const HEAD: usize = 32;
/// Channels of the layers over time.
const WIDTH: usize = 320;
const KERNELS: [usize; 6] = [7, 11, 15, 15, 23, 31];

impl Factor {
    fn multiply(&mut self, x: &[f32], out: &mut [f32]) {
        match self {
            Self::Floats(weights, inputs) => multiply(x, weights, out, *inputs, false, 1.),
            #[cfg(target_arch = "aarch64")]
            Self::Bytes(weights, scratch) => weights.multiply_in(x, out, scratch),
        }
    }
}

/// Queries scored at once. All 750 rows of a window would spill the scores out of cache.
const ROWS: usize = 40;

/// Reuse the score matrix and any packed buffers across every head in a layer.
struct Scores {
    rows: Vec<f32>,
    #[cfg(target_arch = "aarch64")]
    narrow: Option<narrow::Attention>,
}

impl Scores {
    fn new(length: usize) -> Self {
        Self {
            rows: vec![0.; ROWS.min(length) * length],
            #[cfg(target_arch = "aarch64")]
            narrow: narrow::Attention::new(length),
        }
    }

    /// Score each query against the keys, then mix the values in those shares.
    fn attend(&mut self, query: &[f32], key: &[f32], value: &[f32], mixed: &mut [f32]) {
        let length = key.len() / HEAD;
        let scale = 1. / (HEAD as f32).sqrt();
        let batches = query.chunks(ROWS * HEAD).zip(mixed.chunks_mut(ROWS * HEAD));
        #[cfg(target_arch = "aarch64")]
        if let Some(head) = &mut self.narrow {
            head.load(key, value, scale);
            for (query, mixed) in batches {
                let scores = &mut self.rows[..query.len() / HEAD * length];
                head.score(query, scores);
                head.mix(scores, mixed);
            }
            return;
        }
        if matches!(length, 4 | 8 | 16) {
            attend_bands(query, key, value, &mut self.rows, mixed, scale);
            return;
        }
        for (query, mixed) in batches {
            let scores = &mut self.rows[..query.len() / HEAD * length];
            multiply(query, key, scores, HEAD, true, scale);
            scores.chunks_exact_mut(length).for_each(softmax);
            multiply(scores, value, mixed, length, false, 1.);
        }
    }
}

// The frequency heads have only 4, 8 or 16 rows. Compute four queries against
// four keys at a time to avoid packing two tiny matrix products per head.
fn attend_bands(query: &[f32], key: &[f32], value: &[f32], scores: &mut [f32], mixed: &mut [f32], scale: f32) {
    let length = key.len() / HEAD;
    for (q, scores) in query.as_chunks::<{4 * HEAD}>().0.iter().zip(scores.chunks_exact_mut(4 * length)) {
        for (i, k) in key.as_chunks::<{4 * HEAD}>().0.iter().enumerate() {
            let mut dots = [f32x4::ZERO; 4];
            for channel in 0..HEAD {
                let keys = f32x4::from_array(std::array::from_fn(|r| k[r * HEAD + channel]));
                for r in 0..4 {
                    dots[r] = keys.mul_add(f32x4::splat(q[r * HEAD + channel]), dots[r]);
                }
            }
            for (row, dot) in scores.chunks_exact_mut(length).zip(dots) {
                row[i * 4..][..4].copy_from_slice(&(dot * f32x4::splat(scale)).to_array());
            }
        }
    }
    for (row, out) in scores.chunks_exact_mut(length).zip(mixed.as_chunks_mut::<HEAD>().0) {
        softmax(row);
        let mut sum = [f32x8::ZERO; HEAD / 8];
        for (&weight, v) in row.iter().zip(value.as_chunks::<HEAD>().0) {
            for (lane, &part) in sum.iter_mut().zip(v.as_chunks::<8>().0) {
                *lane = f32x8::from_array(part).mul_add(f32x8::splat(weight), *lane);
            }
        }
        for (dst, lane) in out.as_chunks_mut::<8>().0.iter_mut().zip(sum) {
            *dst = lane.to_array();
        }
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

// The same steps and rounding as `wide`'s exp, whose range checks a sigmoid does not need: beyond 87
// it is flat. The vectors stay constant for the reason given in `exp_negative`.
#[inline(always)]
fn sigmoid(v: f32x8) -> f32x8 {
    use wide::{bytemuck::cast, i32x8};
    const LIMIT: f32x8 = f32x8::splat(87.);
    let x = (-v).fast_max(-LIMIT).fast_min(LIMIT);
    let n = (x * f32x8::LOG2_E).round_ties_even();
    let power: f32x8 = cast((n.fast_trunc_int() + const { i32x8::splat(127) }) << 23);
    let r = n.mul_neg_add(const { f32x8::splat(0.693_359_4) }, x);
    let r = n.mul_neg_add(const { f32x8::splat(-0.000_212_194_44) }, r);
    let r2 = r * r;
    let low = const { f32x8::splat(1. / 6.) }.mul_add(r, const { f32x8::splat(0.5) });
    let middle = const { f32x8::splat(1. / 120.) }.mul_add(r, const { f32x8::splat(1. / 24.) });
    let high = const { f32x8::splat(1. / 5040.) }.mul_add(r, const { f32x8::splat(1. / 720.) });
    let p = middle.mul_add(r2, high.mul_add(r2 * r2, low));
    let exp = (p.mul_add(r2, r) + f32x8::ONE) * power;
    f32x8::ONE / (f32x8::ONE + exp)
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

/// Consecutive layers share this storage. Each must overwrite the rows it uses.
fn workspace(scratch: &mut Vec<f32>, n: usize) -> &mut [f32] {
    if n > scratch.len() {
        scratch.reserve_exact(n - scratch.len());
        scratch.resize(n, 0.);
    }
    &mut scratch[..n]
}

fn normalize_into(x: &[f32], scale: &[f32], out: &mut [f32]) {
    debug_assert_eq!(x.len(), out.len());
    let width = scale.len();
    // Each sum waits for the one before it, so four rows take turns.
    let rows = x.chunks_exact(4 * width);
    let done = x.len() - rows.remainder().len();
    let (quads, rest) = out.split_at_mut(done);
    for (rows, dst) in rows.zip(quads.chunks_exact_mut(4 * width)) {
        normalize_rows::<4>(rows, scale, dst);
    }
    for (row, dst) in x[done..].chunks_exact(width).zip(rest.chunks_exact_mut(width)) {
        normalize_rows::<1>(row, scale, dst);
    }
}

#[inline(always)]
fn normalize_rows<const R: usize>(x: &[f32], scale: &[f32], out: &mut [f32]) {
    let width = scale.len();
    let rows: [&[[f32; 8]]; R] = std::array::from_fn(|r| x[r * width..][..width].as_chunks().0);
    let mut squares = [f32x8::ZERO; R];
    for i in 0..width / 8 {
        for (sum, row) in squares.iter_mut().zip(rows) {
            let v = f32x8::from_array(row[i]);
            *sum = v.mul_add(v, *sum);
        }
    }
    for ((row, dst), sum) in x.chunks_exact(width).zip(out.chunks_exact_mut(width)).zip(squares) {
        let factor = (width as f32).sqrt() / sum.reduce_add().sqrt().max(1e-12);
        for ((d, v), gain) in dst.iter_mut().zip(row).zip(scale) {
            *d = v * factor * gain;
        }
    }
}

// Swap time and frequency while keeping the channels for each bin together.
fn transpose(x: &mut Vec<f32>, columns: usize, channels: usize, scratch: &mut Vec<f32>) {
    let n = x.len();
    let rows = n / columns / channels;
    for (i, src) in x.chunks_exact(channels).enumerate() {
        let at = ((i % columns) * rows + i / columns) * channels;
        scratch[at..at + channels].copy_from_slice(src);
    }
    // A short window may need more scratch space than there are features.
    if scratch.len() == n {
        std::mem::swap(x, scratch);
    } else {
        x.copy_from_slice(&scratch[..n]);
    }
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
        let mut y = vec![0.; x.len() / self.weights.inputs() * self.bias.len()];
        self.apply_into(&mut self.weights.unpack(), x, &mut y);
        y
    }

    pub(super) fn apply_into(&self, weights: &mut Factor, x: &[f32], y: &mut [f32]) {
        weights.multiply(x, y);
        y.chunks_exact_mut(self.bias.len()).for_each(|row| add(row, &self.bias));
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

    fn rows(&self, bins: usize) -> usize {
        (bins + 2 * self.pad - self.height) / self.step + 1
    }

    fn apply(&self, x: &[f32], bins: usize) -> Vec<f32> {
        let inputs = self.kernel.weights.inputs() / 3 / self.height;
        let frames = x.len() / bins / inputs;
        let mut out = vec![0.; frames.div_ceil(self.every) * self.rows(bins) * self.kernel.bias.len()];
        self.prepare(bins)(x, 0, &mut out);
        out
    }

    /// Reuse the unpacked weights and patch buffer across calls. The offset is the
    /// first input frame to center a kernel on. The output slice sets the count.
    fn prepare(&self, bins: usize) -> impl FnMut(&[f32], usize, &mut [f32]) + '_ {
        let width = self.kernel.weights.inputs();
        let inputs = width / 3 / self.height;
        let rows = self.rows(bins);
        let mut weights = self.kernel.weights.unpack();
        const BATCH: usize = 24;
        let mut patches = vec![0.; BATCH * rows * width];
        let stride = rows * self.kernel.bias.len();
        move |x, offset, out| {
            let frames = x.len() / bins / inputs;
            for (batch, to) in out.chunks_mut(BATCH * stride).enumerate() {
                let first = offset + batch * BATCH * self.every;
                let count = to.len() / self.kernel.bias.len();
                for (at, patch) in patches[..count * width].chunks_exact_mut(width).enumerate() {
                    let (center, low) = (first + at / rows * self.every, at % rows * self.step);
                    // The bins of one frame lie side by side. Silence surrounds the window and pads its edges.
                    let (from, to) = (low.max(self.pad), (low + self.height).min(bins + self.pad));
                    for (i, dst) in patch.chunks_exact_mut(self.height * inputs).enumerate() {
                        let time = center + i;
                        if (1..=frames).contains(&time) {
                            let (before, rest) = dst.split_at_mut((from - low) * inputs);
                            let (inside, after) = rest.split_at_mut((to - from) * inputs);
                            before.fill(0.);
                            let source = &x[((time - 1) * bins + from - self.pad) * inputs..][..inside.len()];
                            // The first kernel reads eight numbers at a time, far fewer than a call to memcpy is worth.
                            match (inside.first_chunk_mut::<8>(), source.first_chunk::<8>()) {
                                (Some(to), Some(from)) if source.len() == 8 => *to = *from,
                                _ => inside.copy_from_slice(source),
                            }
                            after.fill(0.);
                        } else {
                            dst.fill(0.);
                        }
                    }
                }
                self.kernel.apply_into(&mut weights, &patches[..count * width], to);
                gelu(to);
            }
        }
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
    fn apply(&self, x: &mut [f32], length: usize, rotation: &[Turn], scratch: &mut Vec<f32>) {
        let channels = self.norm.len();
        let heads = channels / HEAD;
        let (mut qkv, mut output) = (self.qkv.unpack(), self.output.unpack());
        let mut gate = self.gate.weights.unpack();
        let mut scores = Scores::new(length);
        // Keep whole runs together so each query sees the entire time or frequency axis.
        let count = (512 / length).max(1) * length * channels;
        let capacity = x.len().min(count);
        // Each projection is independent. Only its output needs to span a whole run.
        let batch = capacity.min(128 * channels);
        let work = workspace(scratch, 3 * capacity + batch + capacity / HEAD + 4 * length * HEAD);
        let (all, work) = work.split_at_mut(3 * capacity);
        let (input, work) = work.split_at_mut(batch);
        let (gates, work) = work.split_at_mut(capacity / HEAD);
        let mut rows = work.chunks_exact_mut(length * HEAD);
        let [query, key, value, mixed] = std::array::from_fn(|_| rows.next().unwrap());
        for data in x.chunks_mut(count) {
            let all = &mut all[..data.len() * 3];
            for (i, rows) in data.chunks(batch).enumerate() {
                let input = &mut input[..rows.len()];
                normalize_into(rows, &self.norm, input);
                let gate_rows = &mut gates[i * batch / HEAD..][..rows.len() / HEAD];
                self.gate.apply_into(&mut gate, input, gate_rows);
                qkv.multiply(input, &mut all[i * 3 * batch..][..3 * rows.len()]);
            }
            let stride = length * 3 * channels;
            for run in 0..all.len() / stride {
                for head in 0..heads {
                    let at = head * HEAD;
                    for (t, row) in all[run * stride..][..stride].chunks_exact(3 * channels).enumerate() {
                        let to = t * HEAD..(t + 1) * HEAD;
                        let turn = &rotation[t];
                        rotate(&mut query[to.clone()], &row[at..at + HEAD], turn);
                        rotate(&mut key[to.clone()], &row[channels + at..][..HEAD], turn);
                        value[to].copy_from_slice(&row[2 * channels + at..][..HEAD]);
                    }
                    scores.attend(query, key, value, mixed);
                    for (t, row) in mixed.as_chunks::<HEAD>().0.iter().enumerate() {
                        let offset = (run * length + t) * heads + head;
                        let gate = 1. / (1. + (-gates[offset]).exp());
                        // Every channel block has the same head offsets. Writing at the
                        // front only touches this head in this or an earlier run, after
                        // its complete query, key and value have been copied out.
                        for (dst, v) in all[offset * HEAD..][..HEAD].iter_mut().zip(row) {
                            *dst = v * gate;
                        }
                    }
                }
            }
            let (joined, space) = all.split_at_mut(data.len());
            let change = &mut space[..data.len()];
            output.multiply(joined, change);
            add(data, change);
        }
    }
}

/// The turn of one position, four pairs of channels at a time: the cosine for both of a pair, then the
/// sine that each takes of the other.
type Turn = [[f32x8; 2]; HEAD / 8];

fn turn(position: usize) -> Turn {
    let angle = |pair: usize| position as f32 * 10_000f32.powf(-2. * pair as f32 / HEAD as f32);
    std::array::from_fn(|i| {
        let pairs: [_; 4] = std::array::from_fn(|k| angle(4 * i + k).sin_cos());
        let cos = std::array::from_fn(|k| pairs[k / 2].1);
        let sin = std::array::from_fn(|k| if k % 2 == 0 { -pairs[k / 2].0 } else { pairs[k / 2].0 });
        [f32x8::from_array(cos), f32x8::from_array(sin)]
    })
}

#[inline]
fn rotate(dst: &mut [f32], src: &[f32], turn: &Turn) {
    for ((to, v), [cos, sin]) in dst.as_chunks_mut::<8>().0.iter_mut().zip(src.as_chunks::<8>().0).zip(turn) {
        let swapped = f32x8::from_array([v[1], v[0], v[3], v[2], v[5], v[4], v[7], v[6]]);
        *to = (f32x8::from_array(*v) * *cos + swapped * *sin).to_array();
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

    fn apply(&self, x: &mut [f32], scratch: &mut Vec<f32>) {
        let (mut expand, mut reduce) = (self.expand.weights.unpack(), self.reduce.weights.unpack());
        let count = 512 * self.norm.len();
        let batch = workspace(scratch, x.len().min(count) * 4);
        for data in x.chunks_mut(count) {
            let (change, hidden) = batch[..data.len() * 4].split_at_mut(data.len());
            normalize_into(data, &self.norm, change);
            self.expand.apply_into(&mut expand, change, hidden);
            gelu(hidden);
            self.reduce.apply_into(&mut reduce, hidden, change);
            add(data, change);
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

    fn apply(&self, mut x: Vec<f32>, bins: usize, rotation: &[Turn]) -> Vec<f32> {
        let channels = self.frequency.0.norm.len();
        // Reuse the layer workspace for both transposes.
        let mut scratch = vec![0.; x.len()];
        self.frequency.0.apply(&mut x, bins, rotation, &mut scratch);
        self.frequency.1.apply(&mut x, &mut scratch);
        transpose(&mut x, bins, channels, &mut scratch);
        let frames = x.len() / bins / channels;
        self.time.0.apply(&mut x, frames, rotation, &mut scratch);
        self.time.1.apply(&mut x, &mut scratch);
        transpose(&mut x, frames, channels, &mut scratch);
        x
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

    fn apply(&self, x: &mut [f32], scratch: &mut Vec<f32>) {
        let (gated, opened) = workspace(scratch, x.len() * 3).split_at_mut(x.len());
        normalize_into(x, &self.norm, gated);
        self.open.apply_into(&mut self.open.weights.unpack(), gated, opened);
        for (dst, row) in gated.as_chunks_mut::<WIDTH>().0.iter_mut().zip(opened.as_chunks::<{ 2 * WIDTH }>().0) {
            let (value, gate) = row.split_at(WIDTH);
            for ((d, v), g) in dst.as_chunks_mut::<8>().0.iter_mut().zip(value.as_chunks::<8>().0).zip(gate.as_chunks::<8>().0) {
                *d = (f32x8::from_array(*v) * sigmoid(f32x8::from_array(*g))).to_array();
            }
        }
        let (kernel, half) = (self.kernel.expand(), self.kernel.inputs() / 2);
        let (y, change) = opened.split_at_mut(x.len());
        const GROUP: usize = WIDTH / 8;
        const LANES: usize = GROUP / 8;
        let count = (y.len() / 8) as f64;
        // Each lane adds up its own share of a group in double precision.
        let mut sums = [[0.; 8]; 8];
        let mut squares = [[0.; 8]; 8];
        for (t, dst) in y.as_chunks_mut::<WIDTH>().0.iter_mut().enumerate() {
            let skip = half.saturating_sub(t);
            let rows = &gated.as_chunks::<WIDTH>().0[t + skip - half..];
            let kernel = &kernel.as_chunks::<WIDTH>().0[skip..];
            for (g, dst) in dst.as_chunks_mut::<GROUP>().0.iter_mut().enumerate() {
                // Hold one group in registers over all the taps.
                let mut total = [f32x8::ZERO; LANES];
                for (weights, row) in kernel.iter().zip(rows) {
                    let (weights, row) = (&weights.as_chunks::<GROUP>().0[g], &row.as_chunks::<GROUP>().0[g]);
                    for ((sum, w), v) in total.iter_mut().zip(weights.as_chunks::<8>().0).zip(row.as_chunks::<8>().0) {
                        *sum += f32x8::from_array(*v) * f32x8::from_array(*w);
                    }
                }
                for (dst, total) in dst.as_chunks_mut::<8>().0.iter_mut().zip(total) {
                    *dst = total.to_array();
                    for ((v, sum), square) in dst.iter().zip(&mut sums[g]).zip(&mut squares[g]) {
                        let v = f64::from(*v);
                        *sum += v;
                        *square += v * v;
                    }
                }
            }
        }
        let levels: [_; 8] = std::array::from_fn(|g| {
            let mean = sums[g].iter().sum::<f64>() / count;
            let scale = (1. / (squares[g].iter().sum::<f64>() / count - mean * mean + 1e-5).sqrt()) as f32;
            (f32x8::splat(mean as f32), f32x8::splat(scale))
        });
        let (gains, biases) = (self.gain.as_chunks::<8>().0, self.bias.as_chunks::<8>().0);
        for row in y.as_chunks_mut::<WIDTH>().0 {
            for (i, block) in row.as_chunks_mut::<8>().0.iter_mut().enumerate() {
                let (mean, scale) = levels[i / LANES];
                let v = (f32x8::from_array(*block) - mean) * scale * f32x8::from_array(gains[i]) + f32x8::from_array(biases[i]);
                *block = (v * sigmoid(v)).to_array();
            }
        }
        self.close.apply_into(&mut self.close.weights.unpack(), y, change);
        add(x, change);
    }
}

pub(super) struct Network {
    rotation: Vec<Turn>,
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Read {
    Full,
    Coda,
}

impl Network {
    pub(super) fn load() -> Self {
        let mut weights = Weights::new(&nori_beat_model::ENDS);
        let w = &mut weights;
        // Attention over time only sees every second frame.
        let rotation = (0..WINDOW.div_ceil(2)).map(turn).collect();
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
        weights.finish();
        network
    }

    /// Describe the sound of every second frame, and keep the attacks in all of them.
    fn instruments(&self, mel: &[[f32; MELS]], read: Read) -> (Vec<f32>, Vec<f32>) {
        // Pair each level with its change since the frame before.
        let mut input = Vec::with_capacity(mel.len() * MELS * 2);
        let mut last = None;
        for row in mel {
            let row: [f32; MELS] = std::array::from_fn(|b| row[b] * self.gain[b] + self.bias[b]);
            let before = last.unwrap_or(row);
            input.extend(row.iter().zip(before).flat_map(|(v, b)| [*v, v - b]));
            last = Some(row);
        }
        let (mut x, detail) = self.stem_features(&input, read);
        drop(input);
        x = self.stages[0].apply(x, 16, &self.rotation);
        x = self.narrow[1].apply(&x, 16);
        x = self.stages[1].apply(x, 8, &self.rotation);
        x = self.narrow[2].apply(&x, 8);
        self.bands.apply(&mut x, 4, &self.rotation, &mut Vec::new());
        (self.project.apply(&x), detail)
    }

    /// Keep attacks at full resolution while passing every second frame to attention.
    fn stem_features(&self, input: &[f32], read: Read) -> (Vec<f32>, Vec<f32>) {
        // An even block size keeps the slower output aligned. Only the two intermediate
        // tensors need extra frames, so neither has to span the whole window.
        const BLOCK: usize = 96;
        const STEM: usize = 32 * 32;
        const ATTACK: usize = 8 * 16;
        const SLOW: usize = 16 * 64;
        let frames = input.len() / (2 * MELS);
        let mut start = self.stem[0].prepare(MELS);
        let mut residual = self.stem[1].prepare(32);
        let mut attacks = (read == Read::Full).then(|| self.detail.prepare(32));
        let mut narrow = self.narrow[0].prepare(32);
        let mut stem = vec![0.; frames.min(BLOCK + 4) * STEM];
        let mut change = vec![0.; frames.min(BLOCK + 2) * STEM];
        let mut x = vec![0.; frames.div_ceil(2) * SLOW];
        let mut detail = if attacks.is_some() { vec![0.; frames * ATTACK] } else { Vec::new() };
        for first in (0..frames).step_by(BLOCK) {
            let end = (first + BLOCK).min(frames);
            // The final kernels need one neighbor on each side. The residual needs one more.
            let outer = first.saturating_sub(2);
            let inner = first.saturating_sub(1);
            let stem = &mut stem[..((end + 2).min(frames) - outer) * STEM];
            let change = &mut change[..((end + 1).min(frames) - inner) * STEM];
            start(input, outer, stem);
            residual(stem, inner - outer, change);
            let stem = &mut stem[(inner - outer) * STEM..][..change.len()];
            add(stem, change);
            if let Some(attacks) = &mut attacks {
                attacks(stem, first - inner, &mut detail[first * ATTACK..end * ATTACK]);
            }
            narrow(stem, first - inner, &mut x[first / 2 * SLOW..end.div_ceil(2) * SLOW]);
        }
        (x, detail)
    }

    /// How loud the singers, the drums, the bass and the instruments are at every second frame, from the spectrum and the
    /// three states kept of its rows: logits of their level, [`SHARE_DB`] under everything to all of it.
    fn shares(&self, mel: &[[f32; MELS]], states: [&[f32]; 3], input: &mut Vec<f32>) -> Vec<f32> {
        const WIDE: usize = 64;
        input.clear();
        input.reserve_exact(mel.len().div_ceil(2) * (MELS + 3 * WIDTH));
        for (i, pair) in mel.chunks(2).enumerate() {
            input.extend((0..MELS).map(|b| pair.iter().map(|row| row[b]).sum::<f32>() / 8.));
            for (k, state) in states.iter().enumerate() {
                let row = &state[i * WIDTH..(i + 1) * WIDTH];
                // The last one is brought to one size already.
                let scale = if k == 2 { 1. } else { (WIDTH as f32 / row.iter().map(|v| v * v).sum::<f32>().max(1e-12)).sqrt() };
                input.extend(row.iter().map(|v| v * scale));
            }
        }
        let mut heard = self.shares[0].apply(input);
        gelu(&mut heard);
        let rows = heard.as_chunks::<WIDE>().0;
        // Beside each row, how it is around it for a second.
        input.clear();
        let both = input;
        for (i, row) in rows.iter().enumerate() {
            let around = &rows[i.saturating_sub(12)..(i + 13).min(rows.len())];
            both.extend(row);
            both.extend((0..WIDE).map(|c| around.iter().map(|x| x[c]).sum::<f32>() / around.len() as f32));
        }
        self.shares[1].apply(both)
    }

    /// At each of up to [`WINDOW`] frames, logits for a beat, a bar start, if a bar starts there for a new part of the
    /// song, and for someone singing. Then those of [`Network::shares`].
    pub(super) fn run(&self, mel: &[[f32; MELS]], read: Read) -> Vec<[f32; 8]> {
        assert!(mel.len() <= WINDOW);
        if mel.is_empty() {
            return Vec::new();
        }
        let (mut x, detail) = self.instruments(mel, read);
        let half = x.len() / WIDTH;
        let (first, mut third) = (x.clone(), Vec::new());
        let mut scratch = Vec::new();
        for (i, (attention, local, forward)) in self.layers.iter().enumerate() {
            attention.apply(&mut x, half, &self.rotation, &mut scratch);
            local.apply(&mut x, &mut scratch);
            forward.apply(&mut x, &mut scratch);
            if i == 2 {
                third = x.clone();
            }
        }
        // Keep the temporal workspace for normalization and the final projections.
        let normalized = workspace(&mut scratch, x.len());
        normalize_into(&x, &self.norm, normalized);
        x.copy_from_slice(normalized);
        let shares = self.shares(mel, [&first, &third, &x], &mut scratch);
        drop((first, third));
        // One for two frames: a part begins with a bar, whose own logit says when, and nobody sings for one.
        let voice = self.voice.apply(&x);
        let levels = |i: usize, beat, bar, part| {
            let share = shares.as_chunks::<4>().0[i / 2];
            [beat, bar, part, voice[i / 2], share[0], share[1], share[2], share[3]]
        };
        // Beyond the last steady bars only singing and instrument levels are read.
        if read == Read::Coda {
            return (0..mel.len()).map(|i| levels(i, 0., 0., 0.)).collect();
        }
        let parts = self.part.apply(&x);
        x = self.widen.apply(&x);
        let mut both = Vec::with_capacity(mel.len() * 256);
        for (slow, detail) in x.as_chunks::<128>().0.iter().zip(detail.as_chunks::<{ 8 * 16 }>().0) {
            both.extend(slow);
            both.extend((0..16).flat_map(|c| (0..8).map(move |f| detail[f * 16 + c])));
        }
        drop((x, detail));
        for layer in &self.fuse {
            both = over_time(layer, &both, &mut scratch);
        }
        let scores = self.head.apply(&both);
        scores.as_chunks::<2>().0.iter().enumerate().map(|(i, &[beat, bar])| {
            levels(i, beat + bar, bar, parts[i / 2])
        }).collect()
    }
}

/// How far under the whole song a part of it is heard at most, dB.
pub(super) const SHARE_DB: f32 = 30.;

/// A convolution over three frames, followed by GELU.
fn over_time(layer: &Linear, x: &[f32], patches: &mut Vec<f32>) -> Vec<f32> {
    let channels = layer.weights.inputs() / 3;
    // Bound the three-frame input so it fits the workspace of a full window.
    const BATCH: usize = 256;
    let rows = x.len() / channels;
    let outputs = layer.bias.len();
    let mut weights = layer.weights.unpack();
    let mut out = vec![0.; rows * outputs];
    patches.clear();
    patches.reserve_exact(3 * BATCH.min(rows) * channels);
    for (batch, dst) in out.chunks_mut(BATCH * outputs).enumerate() {
        let start = batch * BATCH * channels;
        let end = start + dst.len() / outputs * channels;
        // The two missing neighbors at the window edges are silent.
        patches.clear();
        if start == 0 {
            patches.resize(channels, 0.);
        }
        for at in (start..end).step_by(channels) {
            patches.extend_from_slice(&x[at.saturating_sub(channels)..(at + 2 * channels).min(x.len())]);
        }
        patches.resize(3 * (end - start), 0.);
        layer.apply_into(&mut weights, patches, dst);
    }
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
    fn short_frequency_heads_match_the_two_matrix_products() {
        for length in [4, 8, 16] {
            let data = probe(length);
            let mut rows = data.as_flattened().chunks_exact(HEAD * length);
            let (query, key, value) = (rows.next().unwrap(), rows.next().unwrap(), rows.next().unwrap());
            let mut scores = vec![0.; length * length];
            let (mut got, mut reference) = (vec![0.; query.len()], vec![0.; query.len()]);
            let scale = 1. / (HEAD as f32).sqrt();
            multiply(query, key, &mut scores, HEAD, true, scale);
            scores.chunks_exact_mut(length).for_each(softmax);
            multiply(&scores, value, &mut reference, length, false, 1.);
            scores.fill(f32::NAN);
            attend_bands(query, key, value, &mut scores, &mut got, scale);
            for (a, b) in got.iter().zip(reference) {
                assert!((a - b).abs() < 1e-4, "{length} bins: {a} vs {b}");
            }
        }
    }

    #[test]
    fn coda_levels_are_identical_without_the_beat_layers() {
        let network = Network::load();
        for frames in [407, WINDOW] {
            let mel = probe(frames);
            let full = network.run(&mel, Read::Full);
            let coda = network.run(&mel, Read::Coda);
            assert_eq!(coda.len(), frames);
            for (a, b) in coda.iter().zip(full) {
                assert_eq!(&a[3..], &b[3..]);
            }
        }
    }

    #[test]
    fn packed_model_matches_the_exporter() {
        assert_eq!(Sha256::digest(&nori_beat_model::ENDS[..]).iter().map(|b| format!("{b:02x}")).collect::<String>(), "a2005c3ab6252faddaf3116a39bf8f57f32340e181ea643f0a2f5a72a257d695");
        let network = Network::load();
        // A full window, and a short song with an odd number of frames.
        let full = [(0, [0.58286, -0.55242, -2.51707, -1.96370]), (1, [-1.36000, -1.17620, -2.51707, -1.96370]), (100, [2.87604, 1.90658, -4.01382, -2.84534]), (250, [3.22690, 0.29007, -3.60648, -2.72532]), (1499, [-0.21109, -0.94588, -3.69272, -2.56749])];
        let short = [(0, [0.51549, -0.91840, -2.86357, -2.00579]), (1, [-1.40458, -1.42742, -2.86357, -2.00579]), (100, [2.68515, 1.40184, -3.99360, -2.86428]), (250, [2.87463, 0.34213, -3.81311, -2.86028]), (406, [-2.80910, -3.06010, -2.87275, -1.87323])];
        // How loud the singers, the drums, the bass and the instruments are.
        let full_shares = [(0, [0.07737, 1.57716, -3.82397, -0.49512]), (100, [-0.07463, 3.44634, -5.42531, -0.93579]), (251, [0.04532, 3.40206, -5.18143, -0.86117]), (1499, [0.67838, 2.09857, -4.56902, -0.24522])];
        let short_shares = [(0, [0.00229, 1.61516, -3.85453, -0.40573]), (100, [-0.09867, 3.51252, -5.44228, -0.90199]), (406, [0.12203, 2.60169, -5.82531, -0.27394])];
        // Rounding every row to bytes moves these scores by up to 0.2, and by 0.03 on real music.
        #[cfg(target_arch = "aarch64")]
        let allowed = if narrow::available() { 0.25 } else { 1e-3 };
        #[cfg(not(target_arch = "aarch64"))]
        let allowed = 1e-3;
        for (frames, expected, shares) in [(WINDOW, &full[..], &full_shares[..]), (407, &short, &short_shares)] {
            let scores = network.run(&probe(frames), Read::Full);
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
    fn transpose_preserves_bins_with_an_oversized_workspace() {
        for size in [12, 31] {
            let mut x: Vec<_> = (0..12).map(|i| i as f32).collect();
            let original = x.clone();
            let mut scratch = vec![f32::NAN; size];
            transpose(&mut x, 3, 2, &mut scratch);
            assert_eq!(x, [0., 1., 6., 7., 2., 3., 8., 9., 4., 5., 10., 11.]);
            scratch.fill(f32::NAN);
            transpose(&mut x, 2, 2, &mut scratch);
            assert_eq!(x, original);
        }
    }

    #[test]
    fn fusion_batches_keep_real_neighbors_across_the_seam() {
        let network = Network::load();
        let mut scratch = vec![f32::NAN; 3 * 257 * 256];
        for layer in &network.fuse {
            let channels = layer.weights.inputs() / 3;
            for frames in [1, 257, 513] {
                let x: Vec<_> = (0..frames * channels).map(|i| (i % 97) as f32 / 24.).collect();
                let mut padded = vec![0.; channels];
                padded.extend_from_slice(&x);
                padded.resize(x.len() + 2 * channels, 0.);
                let patches: Vec<_> = padded.windows(3 * channels).step_by(channels).flatten().copied().collect();
                let mut expected = layer.apply(&patches);
                gelu(&mut expected);
                let actual = over_time(layer, &x, &mut scratch);
                assert_eq!(actual.len(), expected.len());
                assert!(actual.iter().zip(expected).all(|(a, b)| a.to_bits() == b.to_bits()));
            }
        }
    }

    #[test]
    fn scratch_reuse_ignores_previous_layers_and_partial_batches() {
        let network = Network::load();
        let (attention, local, forward) = &network.layers[0];
        // Three independent runs leave one short attention batch and a one-row feed-forward tail.
        let length = 171;
        let mut clean: Vec<_> = (0..3 * length * WIDTH).map(|i| (i % 97) as f32 / 24.).collect();
        let mut reused = clean.clone();
        let mut scratch = vec![f32::NAN; clean.len() * 4];
        for run in clean.chunks_exact_mut(length * WIDTH) {
            attention.apply(run, length, &network.rotation, &mut Vec::new());
        }
        attention.apply(&mut reused, length, &network.rotation, &mut scratch);
        local.apply(&mut clean, &mut Vec::new());
        local.apply(&mut reused, &mut scratch);
        forward.apply(&mut clean, &mut Vec::new());
        forward.apply(&mut reused, &mut scratch);
        assert!(clean.iter().zip(reused).all(|(a, b)| (a - b).abs() < 1e-4));
    }

    #[test]
    fn a_window_may_be_a_single_frame() {
        let network = Network::load();
        for frames in 0..4 {
            assert_eq!(network.run(&probe(frames), Read::Full).len(), frames);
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
