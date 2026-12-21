//! Beat This! small0 with fixed shapes. The model stays on the analysis thread. One pass
//! covers 30 seconds, with a six-frame border on each side.

use super::{CHUNK, MELS};

mod attention;
use attention::{Attention, HEAD};

#[derive(Clone, Copy)]
pub(super) enum TimeKeys {
    All,
    Multiscale,
}

const WEIGHTS: &[u8; 4_229_216] = include_bytes!("../../../models/beat-this-small0.weights");

// The exporter writes the layers in inference order. Only the larger matrices use f16.
struct Weights(&'static [u8]);

impl Weights {
    fn floats(&mut self, n: usize) -> Vec<f32> {
        let (bytes, rest) = self.0.split_at(n * 4);
        self.0 = rest;
        bytes.as_chunks::<4>().0.iter().map(|&v| f32::from_le_bytes(v)).collect()
    }

    fn half(&mut self, n: usize) -> Vec<f32> {
        let (bytes, rest) = self.0.split_at(n * 2);
        self.0 = rest;
        bytes.as_chunks::<2>().0.iter().map(|&v| half::f16::from_le_bytes(v).to_f32()).collect()
    }
}

// Matrices are row-major. The transposed form computes attention scores against rows of keys.
fn multiply(left: &[f32], right: &[f32], out: &mut [f32], depth: usize, transpose: bool) {
    let (rows, cols) = (left.len() / depth, right.len() / depth);
    assert_eq!(left.len(), rows * depth);
    assert_eq!(right.len(), depth * cols);
    assert_eq!(out.len(), rows * cols);
    let (rs, cs) = if transpose { (1, depth as isize) } else { (cols as isize, 1) };
    // SAFETY: the checks cover both inputs and every output element. Transposition swaps
    // strides within the right matrix. The output is exclusively borrowed and contiguous.
    unsafe {
        matrixmultiply::sgemm(
            rows,
            depth,
            cols,
            1.,
            left.as_ptr(),
            depth as isize,
            1,
            right.as_ptr(),
            rs,
            cs,
            0.,
            out.as_mut_ptr(),
            cols as isize,
            1,
        );
    }
}

fn project(input: &[f32], weights: &[f32], depth: usize) -> Vec<f32> {
    let mut out = vec![0.; input.len() / depth * (weights.len() / depth)];
    multiply(input, weights, &mut out, depth, false);
    out
}

fn add_bias(data: &mut [f32], bias: &[f32]) {
    for row in data.chunks_exact_mut(bias.len()) {
        for (x, b) in row.iter_mut().zip(bias) {
            *x += *b;
        }
    }
}

struct Linear {
    weights: Vec<f32>,
    bias: Vec<f32>,
}

impl Linear {
    fn load(w: &mut Weights, inputs: usize, outputs: usize) -> Self {
        Self { weights: w.half(inputs * outputs), bias: w.floats(outputs) }
    }

    fn apply(&self, x: &[f32]) -> Vec<f32> {
        let mut y = project(x, &self.weights, self.weights.len() / self.bias.len());
        add_bias(&mut y, &self.bias);
        y
    }
}

// Fit the eighth root of the normal tail on [0, 6]. Squaring three times and using
// symmetry gives GELU on both sides of zero. Beyond six the tail contributes under 1e-8.
fn gelu(values: &mut [f32]) {
    use wide::f32x4 as V;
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
        let v = V::new(*block);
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

fn normalize(input: &[f32], scale: &[f32]) -> Vec<f32> {
    let width = scale.len();
    let factor = (width as f32).sqrt();
    let mut out = vec![0.; input.len()];
    for (row, result) in input.chunks_exact(width).zip(out.chunks_exact_mut(width)) {
        let norm = row.iter().map(|x| x * x).sum::<f32>().sqrt().max(1.0e-12);
        for ((x, gain), dst) in row.iter().zip(scale).zip(result) {
            *dst = (x / norm * factor) * gain;
        }
    }
    out
}

// Swap time and frequency while keeping the channels for each bin together.
fn transpose(input: &[f32], columns: usize, channels: usize) -> Vec<f32> {
    let rows = input.len() / columns / channels;
    let mut out = vec![0.; input.len()];
    for (i, src) in input.chunks_exact(channels).enumerate() {
        let offset = ((i % columns) * rows + i / columns) * channels;
        out[offset..offset + channels].copy_from_slice(src);
    }
    out
}

struct Convolution {
    kernel: Vec<f32>,
    bias: Vec<f32>,
}

impl Convolution {
    fn apply(&self, x: &[f32]) -> Vec<f32> {
        let channels = self.bias.len();
        let width = self.kernel.len() / channels;
        let bins = x.len() / CHUNK / (width / 3);
        // Each patch spans the previous, current and next frames. Only materialize
        // 128 frames at a time to bound scratch space for the convolution.
        const BATCH: usize = 128;
        let mut patches = vec![0.; BATCH * bins * width];
        let mut y = vec![0.; CHUNK * bins * channels];
        for (batch, out) in y.chunks_mut(BATCH * bins * channels).enumerate() {
            let patches = &mut patches[..out.len() / channels * width];
            for (index, patch) in patches.chunks_exact_mut(width).enumerate() {
                for (offset, dst) in patch.chunks_exact_mut(width / 3).enumerate() {
                    let bin = batch * BATCH * bins + index + offset * bins;
                    if bin >= bins && bin < (CHUNK + 1) * bins {
                        let start = (bin - bins) * dst.len();
                        dst.copy_from_slice(&x[start..start + dst.len()]);
                    } else {
                        dst.fill(0.);
                    }
                }
            }
            multiply(patches, &self.kernel, out, width, false);
            add_bias(out, &self.bias);
            gelu(out);
        }
        y
    }
}

struct Block {
    attention_norm: Vec<f32>,
    qkv: Vec<f32>,
    gates: Linear,
    output: Vec<f32>,
    feed_forward_norm: Vec<f32>,
    expand: Linear,
    reduce: Linear,
}

impl Block {
    fn load(w: &mut Weights, channels: usize) -> Self {
        let heads = channels / HEAD;
        Self {
            attention_norm: w.floats(channels),
            qkv: w.half(3 * channels * channels),
            gates: Linear { weights: w.floats(channels * heads), bias: w.floats(heads) },
            output: w.half(channels * channels),
            feed_forward_norm: w.floats(channels),
            expand: Linear::load(w, channels, channels * 4),
            reduce: Linear::load(w, channels * 4, channels),
        }
    }

    fn apply(&self, x: &mut [f32], length: usize, rotation: &[(f32, f32)], keys: TimeKeys) {
        let channels = self.attention_norm.len();
        let mut attention = Attention::new(length);
        // Keep whole sequences together so each query sees the entire time or frequency axis.
        let batch = (2048 / length) * length * channels;
        for data in x.chunks_mut(batch) {
            {
                let input = normalize(data, &self.attention_norm);
                let mut gates = self.gates.apply(&input);
                for gate in &mut gates {
                    *gate = 1. / (1. + (-*gate).exp());
                }
                let qkv = project(&input, &self.qkv, channels);
                let mixed = attention.mix(&qkv, &gates, channels, rotation, keys);
                let output = project(&mixed, &self.output, channels);
                for (x, delta) in data.iter_mut().zip(output) {
                    *x += delta;
                }
            }
            let input = normalize(data, &self.feed_forward_norm);
            let mut hidden = self.expand.apply(&input);
            gelu(&mut hidden);
            for (x, delta) in data.iter_mut().zip(self.reduce.apply(&hidden)) {
                *x += delta;
            }
        }
    }
}

struct Stage {
    frequency: Block,
    time: Block,
    downsample: Convolution,
}

pub(super) struct Network {
    rotation: Vec<(f32, f32)>,
    gain: Vec<f32>,
    bias: Vec<f32>,
    mean: Vec<f32>,
    deviation: Vec<f32>,
    stem: Convolution,
    stages: [Stage; 3],
    projection: Linear,
    layers: [Block; 6],
    norm: Vec<f32>,
    classifier: Linear,
}

impl Network {
    pub(super) fn load() -> Self {
        let mut w = Weights(WEIGHTS);
        let frequencies = w.floats(HEAD / 2);
        let rotation = (0..CHUNK).flat_map(|i| frequencies.iter().map(move |x| (*x * i as f32).sin_cos())).collect();
        let network = Self {
            rotation,
            gain: w.floats(MELS),
            bias: w.floats(MELS),
            mean: w.floats(MELS),
            deviation: w.floats(MELS).into_iter().map(|v| (v + 1.0e-5).sqrt()).collect(),
            stem: Convolution { kernel: w.floats(32 * 4 * 3), bias: w.floats(32) },
            stages: std::array::from_fn(|i| {
                let channels = 32 << i;
                Stage {
                    frequency: Block::load(&mut w, channels),
                    time: Block::load(&mut w, channels),
                    downsample: Convolution { kernel: w.half(2 * channels * channels * 2 * 3), bias: w.floats(channels * 2) },
                }
            }),
            projection: Linear::load(&mut w, 1024, 128),
            layers: std::array::from_fn(|_| Block::load(&mut w, 128)),
            norm: w.floats(128),
            classifier: Linear { weights: w.floats(128 * 2), bias: w.floats(2) },
        };
        assert!(w.0.is_empty());
        network
    }

    pub(super) fn run(&self, mut input: Vec<f32>, keys: TimeKeys) -> Vec<f32> {
        for row in input.as_chunks_mut::<MELS>().0 {
            for (i, sample) in row.iter_mut().enumerate() {
                *sample = (*sample - self.mean[i]) / self.deviation[i] * self.gain[i] + self.bias[i];
            }
        }
        let mut features = self.stem.apply(&input);
        drop(input);
        for stage in &self.stages {
            let channels = stage.frequency.attention_norm.len();
            let bins = features.len() / CHUNK / channels;
            stage.frequency.apply(&mut features, bins, &self.rotation, TimeKeys::All);
            features = transpose(&features, bins, channels);
            stage.time.apply(&mut features, CHUNK, &self.rotation, keys);
            features = transpose(&features, CHUNK, channels);
            features = stage.downsample.apply(&features);
        }
        let mut latent = self.projection.apply(&features);
        drop(features);
        for layer in &self.layers {
            layer.apply(&mut latent, CHUNK, &self.rotation, TimeKeys::All);
        }
        let mut logits = self.classifier.apply(&normalize(&latent, &self.norm));
        for pair in logits.as_chunks_mut::<2>().0 {
            pair[0] += pair[1];
        }
        logits
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn embedded_model_matches_export() {
        assert_eq!(format!("{:x}", Sha256::digest(WEIGHTS)), "b14bddb7381df3d18eb15246034173b5cd12ec9be7a8d8ecdc530b979b8238e8");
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
}
