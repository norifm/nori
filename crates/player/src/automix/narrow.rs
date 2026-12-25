//! Matrix products in narrow numbers. Phones since about 2018 multiply sixteen signed bytes per
//! instruction against four floats, and eight half-precision floats. The model's weights are bytes
//! already, so each row of the other side is rounded to bytes with a scale of its own.

use std::arch::aarch64::*;
use std::arch::is_aarch64_feature_detected as detected;

/// Outputs computed side by side.
const BLOCK: usize = 8;
/// Inputs read at once. Shorter rows are filled up with zeros.
const STEP: usize = 16;
/// Rows of bytes kept close by while the weights pass over them.
const ROWS: usize = 24;

pub(crate) fn available() -> bool {
    // The standard library remembers the answer.
    detected!("dotprod") && detected!("fp16")
}

/// The right side of a product. Four inputs of one output lie together, as the instruction reads them.
pub(crate) struct Packed {
    bytes: Vec<i8>,
    /// What one unit of each output's bytes is worth. Filled up to whole blocks.
    scale: Vec<f32>,
    inputs: usize,
    outputs: usize,
}

impl Packed {
    pub(crate) fn new(inputs: usize, scale: &[f32], value: impl Fn(usize, usize) -> i8) -> Self {
        let (outputs, padded) = (scale.len(), inputs.next_multiple_of(STEP));
        let mut bytes = vec![0; padded * outputs.next_multiple_of(BLOCK)];
        for (first, block) in bytes.chunks_exact_mut(padded * BLOCK).enumerate() {
            let columns = first * BLOCK..outputs.min((first + 1) * BLOCK);
            for input in 0..inputs {
                for (at, output) in columns.clone().enumerate() {
                    block[(input / 4 * BLOCK + at) * 4 + input % 4] = value(input, output);
                }
            }
        }
        let mut scale = scale.to_vec();
        scale.resize(outputs.next_multiple_of(BLOCK), 0.);
        Self { bytes, scale, inputs, outputs }
    }

    /// Pack row-major `[input][output]` bytes.
    pub(crate) fn weights(values: &[u8], scale: &[f32]) -> Self {
        let outputs = scale.len();
        Self::new(values.len() / outputs, scale, |input, output| values[input * outputs + output] as i8)
    }

    /// Pack rows of `inputs` floats, each of them the weights of one output.
    pub(crate) fn rows(values: &[f32], inputs: usize, scale: f32) -> Self {
        let mut bytes = vec![0; values.len()];
        let mut scales = vec![0.; values.len() / inputs];
        // SAFETY: only built where `available` holds.
        unsafe { round(values, inputs, &mut bytes, inputs, &mut scales) };
        scales.iter_mut().for_each(|s| *s *= scale);
        Self::new(inputs, &scales, |input, output| bytes[output * inputs + input])
    }

    /// `out = x * self` for row-major `x` and `out`.
    pub(crate) fn multiply(&self, x: &[f32], out: &mut [f32]) {
        self.multiply_in(x, out, &mut vec![0; self.room()]);
    }

    /// Bytes [`Self::multiply_in`] needs to work in.
    pub(crate) fn room(&self) -> usize {
        ROWS * self.inputs.next_multiple_of(STEP)
    }

    /// [`Self::multiply`] without taking memory, for the audio path.
    pub(crate) fn multiply_in(&self, x: &[f32], out: &mut [f32], bytes: &mut [i8]) {
        assert_eq!(x.len() % self.inputs, 0);
        assert_eq!(out.len(), x.len() / self.inputs * self.outputs);
        let padded = self.inputs.next_multiple_of(STEP);
        let mut scales = [0.; ROWS];
        for (x, out) in x.chunks(ROWS * self.inputs).zip(out.chunks_mut(ROWS * self.outputs)) {
            let rows = x.len() / self.inputs;
            // SAFETY: only built where `available` holds. `products` checks the lengths itself.
            unsafe {
                round(x, self.inputs, &mut bytes[..rows * padded], padded, &mut scales);
                self.products(&bytes[..rows * padded], &scales[..rows], out);
            }
        }
    }

    #[target_feature(enable = "neon,dotprod")]
    fn products(&self, x: &[i8], scales: &[f32], out: &mut [f32]) {
        let padded = self.inputs.next_multiple_of(STEP);
        for (first, (weights, gain)) in self.bytes.chunks_exact(padded * BLOCK).zip(self.scale.as_chunks::<BLOCK>().0).enumerate() {
            let at = first * BLOCK;
            // SAFETY: each half of the block holds four factors.
            let gain = unsafe { [vld1q_f32(gain.as_ptr()), vld1q_f32(gain.as_ptr().add(4))] };
            let (x, scales) = (x.chunks(8 * padded), scales.chunks(8));
            for ((x, scales), out) in x.zip(scales).zip(out.chunks_mut(8 * self.outputs)) {
                let out = &mut out[at..];
                match scales.len() {
                    8 => self.block::<8>(x, weights, scales, gain, out),
                    7 => self.block::<7>(x, weights, scales, gain, out),
                    6 => self.block::<6>(x, weights, scales, gain, out),
                    5 => self.block::<5>(x, weights, scales, gain, out),
                    4 => self.block::<4>(x, weights, scales, gain, out),
                    3 => self.block::<3>(x, weights, scales, gain, out),
                    2 => self.block::<2>(x, weights, scales, gain, out),
                    _ => self.block::<1>(x, weights, scales, gain, out),
                }
            }
        }
    }

    /// `R` rows of one block of outputs, which start at the front of `out`.
    #[target_feature(enable = "neon,dotprod")]
    #[inline]
    fn block<const R: usize>(&self, x: &[i8], weights: &[i8], scales: &[f32], gain: [float32x4_t; 2], out: &mut [f32]) {
        let sums = sums::<R>(x, weights);
        for (r, (sums, scale)) in sums.into_iter().zip(scales).enumerate() {
            let values = [0, 1].map(|i| vmulq_f32(vcvtq_f32_s32(sums[i]), vmulq_n_f32(gain[i], *scale)));
            let store = |to: &mut [f32; BLOCK]| {
                // SAFETY: two vectors of four fill the block.
                unsafe {
                    vst1q_f32(to.as_mut_ptr(), values[0]);
                    vst1q_f32(to.as_mut_ptr().add(4), values[1]);
                }
            };
            let out = &mut out[r * self.outputs..];
            match out.first_chunk_mut() {
                // The last block may have fewer outputs, and the next row follows them.
                Some(to) if self.outputs.is_multiple_of(BLOCK) || weights.as_ptr_range().end != self.bytes.as_ptr_range().end => store(to),
                _ => {
                    let mut last = [0.; BLOCK];
                    store(&mut last);
                    let width = self.outputs % BLOCK;
                    out[..width].copy_from_slice(&last[..width]);
                }
            }
        }
    }
}

/// Round each row of `x` to bytes and say in `scales` what a unit of each row is worth. Rows of `out` may be longer.
#[target_feature(enable = "neon")]
fn round(x: &[f32], width: usize, out: &mut [i8], padded: usize, scales: &mut [f32]) {
    for ((row, out), scale) in x.chunks_exact(width).zip(out.chunks_exact_mut(padded)).zip(scales) {
        let top = largest(row, |v| vabsq_f32(v)).max(1e-12);
        let gain = vdupq_n_f32(127. / top);
        let (blocks, tail) = row.as_chunks::<8>();
        let (bytes, rest) = out.as_chunks_mut::<8>();
        for (x, to) in blocks.iter().zip(&mut *bytes) {
            // SAFETY: both halves lie inside the eight floats, and eight bytes are written.
            unsafe {
                let low = vcvtnq_s32_f32(vmulq_f32(vld1q_f32(x.as_ptr()), gain));
                let high = vcvtnq_s32_f32(vmulq_f32(vld1q_f32(x.as_ptr().add(4)), gain));
                vst1_s8(to.as_mut_ptr(), vmovn_s16(vcombine_s16(vmovn_s32(low), vmovn_s32(high))));
            }
        }
        let left = bytes[blocks.len()..].as_flattened_mut().iter_mut().chain(rest);
        for (to, v) in left.zip(tail.iter().copied().chain(std::iter::repeat(0.))) {
            *to = (v * 127. / top).round_ties_even() as i8;
        }
        *scale = top / 127.;
    }
}

/// The largest value after `change`, or negative infinity. Folding with `f32::max` would go one by one.
#[target_feature(enable = "neon")]
#[inline]
fn largest(x: &[f32], change: impl Fn(float32x4_t) -> float32x4_t) -> f32 {
    let (blocks, tail) = x.as_chunks::<8>();
    let mut top = [vdupq_n_f32(f32::NEG_INFINITY); 2];
    for block in blocks {
        // SAFETY: both halves lie inside the eight floats.
        unsafe {
            top[0] = vmaxq_f32(top[0], change(vld1q_f32(block.as_ptr())));
            top[1] = vmaxq_f32(top[1], change(vld1q_f32(block.as_ptr().add(4))));
        }
    }
    let top = vmaxvq_f32(vmaxq_f32(top[0], top[1]));
    tail.iter().fold(top, |a, &v| a.max(vgetq_lane_f32::<0>(change(vdupq_n_f32(v)))))
}

/// Sums of byte products between `R` rows and the eight outputs of one block. A row of at most
/// 131,000 inputs cannot overflow.
#[target_feature(enable = "neon,dotprod")]
#[inline]
fn sums<const R: usize>(x: &[i8], weights: &[i8]) -> [[int32x4_t; 2]; R] {
    let padded = x.len() / R;
    assert_eq!(padded % STEP, 0);
    assert_eq!(weights.len(), padded * BLOCK);
    let mut total = [[vdupq_n_s32(0); 2]; R];
    for (at, w) in weights.as_chunks::<{ STEP * BLOCK }>().0.iter().enumerate() {
        // SAFETY: `at` counts whole steps of a row, and `w` holds eight vectors.
        unsafe {
            let x: [int8x16_t; R] = std::array::from_fn(|r| vld1q_s8(x.as_ptr().add(r * padded + at * STEP)));
            macro_rules! lane {
                ($lane:literal) => {
                    let w = [vld1q_s8(w.as_ptr().add($lane * 32)), vld1q_s8(w.as_ptr().add($lane * 32 + 16))];
                    for r in 0..R {
                        total[r][0] = vdotq_laneq_s32::<$lane>(total[r][0], w[0], x[r]);
                        total[r][1] = vdotq_laneq_s32::<$lane>(total[r][1], w[1], x[r]);
                    }
                };
            }
            lane!(0);
            lane!(1);
            lane!(2);
            lane!(3);
        }
    }
    total
}

/// Values of 32 channels in half precision, to be mixed by attention.
pub(crate) struct Halves {
    /// Filled up with zeros to whole blocks of eight.
    values: Vec<[float16x8_t; 4]>,
    count: usize,
}

impl Halves {
    /// Channels of one value.
    const WIDTH: usize = 32;

    pub(crate) fn new(values: &[f32]) -> Self {
        // SAFETY: only built where `available` holds.
        unsafe { Self::convert(values) }
    }

    #[target_feature(enable = "neon,fp16")]
    fn convert(values: &[f32]) -> Self {
        let values = values.as_chunks::<{ Self::WIDTH }>().0;
        let count = values.len();
        let mut values: Vec<_> = values.iter().map(|v| std::array::from_fn(|i| half(&v.as_chunks::<8>().0[i]))).collect();
        values.resize(count.next_multiple_of(8), [half(&[0.; 8]); 4]);
        Self { values, count }
    }

    /// Turn each row of `scores` into shares with a softmax and add up the values in those shares.
    pub(crate) fn mix(&self, scores: &[f32], out: &mut [f32]) {
        assert_eq!(scores.len() % self.count, 0);
        assert_eq!(out.len(), scores.len() / self.count * Self::WIDTH);
        const R: usize = 5;
        // SAFETY: only built where `available` holds.
        unsafe {
            let (zero, blocks) = (half(&[0.; 8]), self.values.len() / 8);
            let (mut weights, mut gains) = (vec![zero; R * blocks], [zero; R]);
            for (scores, out) in scores.chunks(R * self.count).zip(out.chunks_mut(R * Self::WIDTH)) {
                let rows = scores.chunks_exact(self.count).zip(weights.chunks_exact_mut(blocks));
                rows.zip(&mut gains).for_each(|((scores, weights), gain)| *gain = weigh(scores, weights));
                if out.len() == R * Self::WIDTH {
                    self.blend::<R>(&weights, gains, out);
                } else {
                    for ((weights, gain), out) in weights.chunks_exact(blocks).zip(gains).zip(out.as_chunks_mut::<{ Self::WIDTH }>().0) {
                        self.blend::<1>(weights, [gain], out);
                    }
                }
            }
        }
    }

    #[target_feature(enable = "neon,fp16")]
    #[inline]
    fn blend<const R: usize>(&self, weights: &[float16x8_t], gains: [float16x8_t; R], out: &mut [f32]) {
        let blocks = self.values.as_chunks::<8>().0;
        assert_eq!(weights.len(), R * blocks.len());
        let mut total = [[half(&[0.; 8]); 4]; R];
        for (at, values) in blocks.iter().enumerate() {
            let share: [float16x8_t; R] = std::array::from_fn(|r| vmulq_f16(weights[r * blocks.len() + at], gains[r]));
            macro_rules! lanes {
                ($($lane:literal)*) => {$(
                    for r in 0..R {
                        for c in 0..4 {
                            total[r][c] = vfmaq_laneq_f16::<$lane>(total[r][c], values[$lane][c], share[r]);
                        }
                    }
                )*};
            }
            lanes!(0 1 2 3 4 5 6 7);
        }
        for (row, out) in total.iter().zip(out.as_chunks_mut::<{ Self::WIDTH }>().0) {
            for (v, to) in row.iter().zip(out.as_chunks_mut::<4>().0.as_chunks_mut::<2>().0) {
                // SAFETY: each half of the vector fills four floats.
                unsafe {
                    vst1q_f32(to[0].as_mut_ptr(), vcvt_f32_f16(vget_low_f16(*v)));
                    vst1q_f32(to[1].as_mut_ptr(), vcvt_f32_f16(vget_high_f16(*v)));
                }
            }
        }
    }
}

/// Softmax of `scores` before the division by their total, which is returned as a factor. Half precision
/// cannot hold a share below a hundred-thousandth of the largest, so those count as nothing.
#[target_feature(enable = "neon,fp16")]
#[inline]
fn weigh(scores: &[f32], weights: &mut [float16x8_t]) -> float16x8_t {
    const FLOOR: f32 = -11.7;
    // Raise every weight by 2^3 so the smallest ones stay normal numbers.
    const BIAS: i16 = 15 + 3;
    let all = |v: f32| half(&[v; 8]);
    let (floor, per_octave) = (all(FLOOR), all(std::f32::consts::LOG2_E));
    // ln(2) in two parts, the first of them exact.
    let (octave, rest) = (all(0.693_359_4), all(-0.000_212_194_44));
    // The best cubic for exp within half an octave of one. It is off by less than half precision is.
    let [a, b, c, d] = [0.999_928_1, 1.000_164_3, 0.504_963_3, 0.165_666_5].map(all);
    let least = all(8. * FLOOR.exp());
    let top = vdupq_n_f32(largest(scores, |v| v));
    let one = |block: &[f32; 8]| {
        // SAFETY: both halves lie inside the eight floats.
        let x = unsafe {
            let (low, high) = (vld1q_f32(block.as_ptr()), vld1q_f32(block.as_ptr().add(4)));
            vcvt_high_f16_f32(vcvt_f16_f32(vsubq_f32(low, top)), vsubq_f32(high, top))
        };
        let x = vmaxq_f16(x, floor);
        let n = vrndnq_f16(vmulq_f16(x, per_octave));
        let r = vfmsq_f16(vfmsq_f16(x, n, octave), n, rest);
        let p = vfmaq_f16(a, r, vfmaq_f16(b, r, vfmaq_f16(c, r, d)));
        let power = vshlq_n_s16::<10>(vaddq_s16(vcvtq_s16_f16(n), vdupq_n_s16(BIAS)));
        // Everything at the floor becomes zero without a mask.
        vsubq_f16(vmulq_f16(p, vreinterpretq_f16_s16(power)), least)
    };
    let (blocks, tail) = scores.as_chunks::<8>();
    let mut total = vdupq_n_f32(0.);
    // Eight weights of at most eight each add up in half precision before they are widened.
    for (blocks, weights) in blocks.chunks(8).zip(weights.chunks_mut(8)) {
        let mut sum = all(0.);
        for (block, weight) in blocks.iter().zip(weights) {
            *weight = one(block);
            sum = vaddq_f16(sum, *weight);
        }
        total = vaddq_f32(total, vaddq_f32(vcvt_f32_f16(vget_low_f16(sum)), vcvt_high_f32_f16(sum)));
    }
    if !tail.is_empty() {
        let weight = one(&std::array::from_fn(|i| tail.get(i).copied().unwrap_or(f32::NEG_INFINITY)));
        weights[blocks.len()] = weight;
        total = vaddq_f32(total, vaddq_f32(vcvt_f32_f16(vget_low_f16(weight)), vcvt_high_f32_f16(weight)));
    }
    all(1. / vaddvq_f32(total))
}

#[target_feature(enable = "neon,fp16")]
#[inline]
fn half(x: &[f32; 8]) -> float16x8_t {
    // SAFETY: both reads lie inside the eight floats.
    unsafe { vcombine_f16(vcvt_f16_f32(vld1q_f32(x.as_ptr())), vcvt_f16_f32(vld1q_f32(x.as_ptr().add(4)))) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: usize, seed: u32) -> Vec<f32> {
        let mut state = seed;
        (0..n)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 8) as f32 / (1 << 23) as f32 - 1.
            })
            .collect()
    }

    fn product(x: &[f32], y: &[f32], inputs: usize) -> Vec<f32> {
        let outputs = y.len() / inputs;
        let cell = |row: &[f32], o: usize| row.iter().enumerate().map(|(i, v)| v * y[i * outputs + o]).sum();
        x.chunks_exact(inputs).flat_map(|row| (0..outputs).map(move |o| cell(row, o))).collect()
    }

    #[test]
    fn bytes_agree_with_floats_at_every_shape() {
        if !available() {
            return;
        }
        for (rows, inputs, outputs) in [(1, 1, 1), (3, 24, 2), (8, 32, 6), (13, 64, 10), (71, 288, 33), (130, 960, 320)] {
            let x = noise(rows * inputs, 7);
            let bytes: Vec<u8> = noise(inputs * outputs, 9).iter().map(|v| (v * 127.) as i8 as u8).collect();
            let scale: Vec<f32> = (0..outputs).map(|o| 0.001 * (o + 1) as f32).collect();
            let floats: Vec<f32> = bytes.iter().enumerate().map(|(i, &b)| f32::from(b as i8) * scale[i % outputs]).collect();
            let mut found = vec![0.; rows * outputs];
            Packed::weights(&bytes, &scale).multiply(&x, &mut found);
            for (i, (a, b)) in found.iter().zip(product(&x, &floats, inputs)).enumerate() {
                // Half a unit of rounding in every input, adding up like noise.
                let allowed = (inputs as f32).sqrt() * scale[i % outputs] * 127. / 127. * 1.5;
                assert!((a - b).abs() < allowed, "{rows}x{inputs}x{outputs} at {i}: {a} vs {b}");
            }
        }
    }

    #[test]
    fn halves_mix_like_floats_at_every_length() {
        if !available() {
            return;
        }
        for (rows, count) in [(1, 1), (4, 7), (5, 8), (12, 97), (96, 750)] {
            let scores: Vec<f32> = noise(rows * count, 3).iter().map(|v| v * 9.).collect();
            let shares: Vec<f32> = scores
                .chunks_exact(count)
                .flat_map(|row| {
                    let total: f32 = row.iter().map(|v| v.exp()).sum();
                    row.iter().map(move |v| v.exp() / total)
                })
                .collect();
            let values = noise(count * 32, 5);
            let mut found = vec![0.; rows * 32];
            Halves::new(&values).mix(&scores, &mut found);
            for (a, b) in found.iter().zip(product(&shares, &values, count)) {
                assert!((a - b).abs() < 6e-3, "{rows}x{count}: {a} vs {b}");
            }
        }
    }
}
