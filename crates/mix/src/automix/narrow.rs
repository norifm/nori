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
const ROWS: usize = 8;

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
        let mut gain = vec![0.; outputs.next_multiple_of(BLOCK)];
        gain[..outputs].copy_from_slice(scale);
        Self { bytes, scale: gain, inputs, outputs }
    }

    /// The six-bit projections are already in the order `products` reads.
    #[cfg(any(test, feature = "neural-beats"))]
    pub(crate) fn six(values: &[u8], scale: &[f32], table: &[u8; 64]) -> Self {
        let outputs = scale.len();
        let inputs = values.len() * 4 / 3 / outputs;
        assert!(outputs.is_multiple_of(BLOCK) && inputs.is_multiple_of(STEP));
        assert_eq!(values.len(), inputs * outputs / 4 * 3);
        let mut bytes = vec![0; inputs * outputs];
        // SAFETY: only called on the NEON path. Each 48-byte group holds
        // four 16-lane indices, the last split across the three high bit pairs.
        unsafe {
            let lut = vld1q_u8_x4(table.as_ptr());
            let mask = vdupq_n_u8(63);
            for (src, dst) in values.as_chunks::<48>().0.iter().zip(bytes.as_chunks_mut::<64>().0) {
                let uint8x16x3_t(a, b, c) = vld1q_u8_x3(src.as_ptr());
                let d = vorrq_u8(vshrq_n_u8::<6>(a), vorrq_u8(vshlq_n_u8::<2>(vshrq_n_u8::<6>(b)), vshlq_n_u8::<4>(vshrq_n_u8::<6>(c))));
                for (v, out) in [a, b, c, d].into_iter().zip(dst.as_chunks_mut::<16>().0) {
                    vst1q_u8(out.as_mut_ptr().cast(), vqtbl4q_u8(lut, vandq_u8(v, mask)));
                }
            }
        }
        Self { bytes, scale: scale.to_vec(), inputs, outputs }
    }

    /// Pack row-major `[input][output]` bytes.
    #[cfg(any(test, feature = "neural-beats"))]
    pub(crate) fn weights(values: &[u8], scale: &[f32]) -> Self {
        let outputs = scale.len();
        Self::new(values.len() / outputs, scale, |input, output| values[input * outputs + output] as i8)
    }

    #[cfg(test)]
    pub(crate) fn multiply(&self, x: &[f32], out: &mut [f32]) {
        self.multiply_in(x, out, &mut vec![0; self.room()]);
    }

    /// Bytes [`Self::multiply_in`] needs to work in.
    pub(crate) fn room(&self) -> usize {
        ROWS * self.inputs.next_multiple_of(STEP)
    }

    /// `out = x * self` for row-major `x` and `out`, without allocating.
    pub(crate) fn multiply_in(&self, x: &[f32], out: &mut [f32], bytes: &mut [i8]) {
        assert_eq!(x.len() % self.inputs, 0);
        assert_eq!(out.len(), x.len() / self.inputs * self.outputs);
        let padded = self.inputs.next_multiple_of(STEP);
        let mut scales = [0.; ROWS];
        for (x, out) in x.chunks(ROWS * self.inputs).zip(out.chunks_mut(ROWS * self.outputs)) {
            let rows = x.len() / self.inputs;
            let bytes = &mut bytes[..rows * padded];
            // SAFETY: only built where `available` holds. `sums` checks the lengths.
            unsafe {
                round(x, self.inputs, bytes, padded, &mut scales[..rows]);
                match rows {
                    8 => self.products::<8>(bytes, &scales, out),
                    7 => self.products::<7>(bytes, &scales, out),
                    6 => self.products::<6>(bytes, &scales, out),
                    5 => self.products::<5>(bytes, &scales, out),
                    4 => self.products::<4>(bytes, &scales, out),
                    3 => self.products::<3>(bytes, &scales, out),
                    2 => self.products::<2>(bytes, &scales, out),
                    _ => self.products::<1>(bytes, &scales, out),
                }
            }
        }
    }

    /// Keep the same `R` rows in use across all the output blocks.
    #[target_feature(enable = "neon,dotprod")]
    fn products<const R: usize>(&self, x: &[i8], scales: &[f32; ROWS], out: &mut [f32]) {
        let padded = x.len() / R;
        for (first, (weights, gain)) in self.bytes.chunks_exact(padded * BLOCK).zip(self.scale.as_chunks::<BLOCK>().0).enumerate() {
            let at = first * BLOCK;
            // SAFETY: each half of the block holds four factors.
            let gain = unsafe { [vld1q_f32(gain.as_ptr()), vld1q_f32(gain.as_ptr().add(4))] };
            let sums = sums::<R>(x, weights);
            if at + BLOCK <= self.outputs {
                for r in 0..R {
                    let to = out[r * self.outputs + at..].first_chunk_mut::<BLOCK>().unwrap();
                    store(to, sums[r], scales[r], gain);
                }
            } else {
                // A short final block must not write into the next row.
                let width = self.outputs - at;
                for r in 0..R {
                    let mut last = [0.; BLOCK];
                    store(&mut last, sums[r], scales[r], gain);
                    let start = r * self.outputs + at;
                    out[start..start + width].copy_from_slice(&last[..width]);
                }
            }
        }
    }
}

#[inline]
#[target_feature(enable = "neon")]
fn store(to: &mut [f32; BLOCK], sums: [int32x4_t; 2], scale: f32, gain: [float32x4_t; 2]) {
    let low = vmulq_f32(vcvtq_f32_s32(sums[0]), vmulq_n_f32(gain[0], scale));
    let high = vmulq_f32(vcvtq_f32_s32(sums[1]), vmulq_n_f32(gain[1], scale));
    // SAFETY: two vectors of four fill the block.
    unsafe {
        vst1q_f32(to.as_mut_ptr(), low);
        vst1q_f32(to.as_mut_ptr().add(4), high);
    }
}

/// Round each row of `x` to bytes and say in `scales` what a unit of each row is worth. Rows of `out` may be longer.
#[target_feature(enable = "neon")]
fn round(x: &[f32], width: usize, out: &mut [i8], padded: usize, scales: &mut [f32]) {
    // Collect the row maxima together so the divides for rounding can overlap.
    for (row, scale) in x.chunks_exact(width).zip(&mut *scales) {
        *scale = largest(row, |v| vabsq_f32(v)).max(1e-12);
    }
    for ((row, out), scale) in x.chunks_exact(width).zip(out.chunks_exact_mut(padded)).zip(scales) {
        // Clear the padded step first so only real inputs need rounding.
        if width < padded {
            out.last_chunk_mut::<STEP>().unwrap().fill(0);
        }
        let top = *scale;
        let gain = vdupq_n_f32(127. / top);
        let (blocks, tail) = row.as_chunks::<8>();
        for (x, to) in blocks.iter().zip(out.as_chunks_mut::<8>().0) {
            // SAFETY: both halves lie inside the eight floats, and eight bytes are written.
            unsafe {
                let low = vcvtnq_s32_f32(vmulq_f32(vld1q_f32(x.as_ptr()), gain));
                let high = vcvtnq_s32_f32(vmulq_f32(vld1q_f32(x.as_ptr().add(4)), gain));
                vst1_s8(to.as_mut_ptr(), vmovn_s16(vcombine_s16(vmovn_s32(low), vmovn_s32(high))));
            }
        }
        for (to, &v) in out[blocks.len() * 8..].iter_mut().zip(tail) {
            *to = (v * 127. / top).round_ties_even() as i8;
        }
        *scale = top / 127.;
    }
}

/// The largest value after `change`, or negative infinity. Folding with `f32::max` would go one by one.
#[target_feature(enable = "neon")]
#[inline]
fn largest(x: &[f32], change: impl Fn(float32x4_t) -> float32x4_t) -> f32 {
    // Four independent maxima shorten the dependency chain for long rows.
    let (blocks, tail) = x.as_chunks::<16>();
    let mut top = [vdupq_n_f32(f32::NEG_INFINITY); 4];
    for block in blocks {
        for (part, to) in block.as_chunks::<4>().0.iter().zip(&mut top) {
            // SAFETY: one vector fits the four floats.
            *to = vmaxq_f32(*to, change(unsafe { vld1q_f32(part.as_ptr()) }));
        }
    }
    let mut top = vmaxq_f32(vmaxq_f32(top[0], top[1]), vmaxq_f32(top[2], top[3]));
    let (rest, tail) = tail.as_chunks::<8>();
    for block in rest {
        // SAFETY: both halves lie inside the eight floats.
        unsafe {
            let pair = vmaxq_f32(change(vld1q_f32(block.as_ptr())), change(vld1q_f32(block.as_ptr().add(4))));
            top = vmaxq_f32(top, pair);
        }
    }
    let top = vmaxvq_f32(top);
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

/// One head's scratch space. Every head in a layer has the same length,
/// including the short runs across frequency at each step of the song.
#[cfg(any(test, feature = "neural-beats"))]
pub(crate) struct Attention {
    key: Packed,
    scratch: Vec<i8>,
    values: Vec<[float16x8_t; 4]>,
    weights: Vec<float16x8_t>,
}

#[cfg(any(test, feature = "neural-beats"))]
impl Attention {
    const WIDTH: usize = 32;
    const ROWS: usize = 5;

    pub(crate) fn new(count: usize) -> Option<Self> {
        if !available() {
            return None;
        }
        let padded = count.next_multiple_of(BLOCK);
        let key = Packed {
            bytes: vec![0; padded * Self::WIDTH],
            scale: vec![0.; padded],
            inputs: Self::WIDTH,
            outputs: count,
        };
        let scratch = vec![0; (count * Self::WIDTH).max(key.room())];
        // SAFETY: checked the CPU support above.
        let zero = unsafe { half(&[0.; 8]) };
        Some(Self { key, scratch, values: vec![[zero; 4]; padded], weights: vec![zero; Self::ROWS * (padded / 8)] })
    }

    /// The keys are already transposed. Each group of four bytes of one
    /// output stays together in the packed block. The padding stays zero.
    pub(crate) fn load(&mut self, keys: &[f32], values: &[f32], scale: f32) {
        assert_eq!(keys.len(), self.key.outputs * Self::WIDTH);
        assert_eq!(values.len(), keys.len());
        // SAFETY: only built where `available` holds.
        unsafe {
            round(keys, Self::WIDTH, &mut self.scratch, Self::WIDTH, &mut self.key.scale);
            self.convert(values);
        }
        for s in &mut self.key.scale[..self.key.outputs] {
            *s *= scale;
        }
        let blocks = self.key.bytes.as_chunks_mut::<{ BLOCK * Self::WIDTH }>().0;
        for (src, dst) in self.scratch[..keys.len()].chunks(BLOCK * Self::WIDTH).zip(blocks) {
            for (i, row) in src.as_chunks::<{ Self::WIDTH }>().0.iter().enumerate() {
                for (to, v) in dst.as_chunks_mut::<{ 4 * BLOCK }>().0.iter_mut().zip(row.as_chunks::<4>().0) {
                    to[4 * i..4 * i + 4].copy_from_slice(v);
                }
            }
        }
    }

    #[target_feature(enable = "neon,fp16")]
    fn convert(&mut self, values: &[f32]) {
        for (to, v) in self.values.iter_mut().zip(values.as_chunks::<{ Self::WIDTH }>().0) {
            *to = std::array::from_fn(|i| half(&v.as_chunks::<8>().0[i]));
        }
    }

    pub(crate) fn score(&mut self, query: &[f32], scores: &mut [f32]) {
        self.key.multiply_in(query, scores, &mut self.scratch);
    }

    /// Turn each row of `scores` into shares with a softmax and add up the values in those shares.
    pub(crate) fn mix(&mut self, scores: &[f32], out: &mut [f32]) {
        let count = self.key.outputs;
        assert_eq!(scores.len() % count, 0);
        assert_eq!(out.len(), scores.len() / count * Self::WIDTH);
        const R: usize = Attention::ROWS;
        // SAFETY: only built where `available` holds.
        unsafe {
            let blocks = self.values.len() / 8;
            let weights = &mut self.weights;
            let mut gains = [0.; 8];
            for (scores, out) in scores.chunks(R * count).zip(out.chunks_mut(R * Self::WIDTH)) {
                let rows = scores.chunks_exact(count).zip(weights.chunks_exact_mut(blocks));
                rows.zip(&mut gains).for_each(|((scores, weights), gain)| *gain = weigh(scores, weights));
                let (values, gains) = (&self.values, half(&gains));
                // Runs of 4, 8 and 16 leave rows over, which are also faster side by side.
                match out.len() / Self::WIDTH {
                    5 => Self::blend::<5>(values, weights, gains, out),
                    4 => Self::blend::<4>(values, weights, gains, out),
                    3 => Self::blend::<3>(values, weights, gains, out),
                    2 => Self::blend::<2>(values, weights, gains, out),
                    _ => Self::blend::<1>(values, weights, gains, out),
                }
            }
        }
    }

    /// Lane `r` of `gains` belongs to row `r`. One register for all of them leaves room for the totals.
    #[target_feature(enable = "neon,fp16")]
    #[inline]
    fn blend<const R: usize>(values: &[[float16x8_t; 4]], weights: &[float16x8_t], gains: float16x8_t, out: &mut [f32]) {
        const { assert!(R <= 5) };
        let blocks = values.as_chunks::<8>().0;
        // Slices of the same length as `blocks` need no bounds checks in the loop.
        let rows: [&[float16x8_t]; R] = std::array::from_fn(|r| &weights[r * blocks.len()..][..blocks.len()]);
        let mut total = [[half(&[0.; 8]); 4]; R];
        for (at, values) in blocks.iter().enumerate() {
            let share: [float16x8_t; R] = std::array::from_fn(|r| match r {
                0 => vmulq_laneq_f16::<0>(rows[0][at], gains),
                1 => vmulq_laneq_f16::<1>(rows[1][at], gains),
                2 => vmulq_laneq_f16::<2>(rows[2][at], gains),
                3 => vmulq_laneq_f16::<3>(rows[3][at], gains),
                _ => vmulq_laneq_f16::<4>(rows[4][at], gains),
            });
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
#[cfg(any(test, feature = "neural-beats"))]
#[target_feature(enable = "neon,fp16")]
#[inline]
fn weigh(scores: &[f32], weights: &mut [float16x8_t]) -> f32 {
    const FLOOR: f32 = -11.7;
    let all = |v: f32| {
        let four = vcvt_f16_f32(vdupq_n_f32(v));
        vcombine_f16(four, four)
    };
    // Half floats from 1024 through 2047 are consecutive integers. Adding this bias
    // rounds the octave and leaves its exponent in the low bits. Beyond the usual
    // bias of 15, three more powers of two keep the smallest weights normal.
    let bias = all(1024. + 15. + 3.);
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
        // The floor keeps even the lowest octave (-17) above 1024.
        let rounded = vaddq_f16(vmulq_f16(x, per_octave), bias);
        let n = vsubq_f16(rounded, bias);
        let r = vfmsq_f16(vfmsq_f16(x, n, octave), n, rest);
        let p = vfmaq_f16(a, r, vfmaq_f16(b, r, vfmaq_f16(c, r, d)));
        let power = vshlq_n_u16::<10>(vreinterpretq_u16_f16(rounded));
        // Scaling by a power of two is exact here. Subtract the floor in the same instruction.
        vfmaq_f16(vnegq_f16(least), p, vreinterpretq_f16_u16(power))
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
    1. / vaddvq_f32(total)
}

#[cfg(any(test, feature = "neural-beats"))]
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
            let mut attention = Attention::new(count).unwrap();
            attention.load(&values, &values, 1.);
            attention.mix(&scores, &mut found);
            for (a, b) in found.iter().zip(product(&shares, &values, count)) {
                assert!((a - b).abs() < 6e-3, "{rows}x{count}: {a} vs {b}");
            }
        }
    }

    #[test]
    fn rows_mix_the_same_together_and_alone() {
        if !available() {
            return;
        }
        for count in [1, 4, 7, 8, 16, 97] {
            let values = noise(count * 32, 5);
            let mut attention = Attention::new(count).unwrap();
            attention.load(&values, &values, 1.);
            for rows in 1..=11 {
                let scores: Vec<f32> = noise(rows * count, 3).iter().map(|v| v * 9.).collect();
                let (mut together, mut alone) = (vec![0.; rows * 32], vec![0.; rows * 32]);
                attention.mix(&scores, &mut together);
                for (scores, out) in scores.chunks_exact(count).zip(alone.as_chunks_mut::<32>().0) {
                    attention.mix(scores, out);
                }
                assert!(together.iter().zip(&alone).all(|(a, b)| a.to_bits() == b.to_bits()), "{rows}x{count}");
            }
        }
    }
}
