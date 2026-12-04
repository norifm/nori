//! TPDF dither (±1 LSB) for rounding changed samples back to 16 bits, so the rounding error is
//! signal-independent hiss instead of harmonic grit. Samples already on the 16-bit grid are passed
//! through untouched, so a flat chain stays bit-exact.
//!
//! One xorshift32 generator per channel, seeded apart so the channels' noise is uncorrelated.

#[cfg(all(not(feature = "std"), target_arch = "aarch64"))]
use crate::math::Float;

use core::hint::select_unpredictable;

/// Channels with their own generator; more share them (the chain takes eight at most).
const CHANNELS: usize = 8;

/// Per-stream dither state.
#[derive(Clone, Copy, Debug)]
pub struct Dither {
    rng: [u32; CHANNELS],
    /// The noise channel 0 took this frame, reused by [`Dither::to_i16_linked`].
    last: f64,
}

impl Default for Dither {
    fn default() -> Self {
        Dither::new()
    }
}

impl Dither {
    pub fn new() -> Dither {
        let mut rng = [0u32; CHANNELS];
        for (c, r) in rng.iter_mut().enumerate() {
            *r = 0x9E37_79B9u32.wrapping_mul(c as u32 + 1) ^ 0x2545_F491;
        }
        Dither { rng, last: 0.0 }
    }

    /// Back to the seeds, so the same input gives the same output.
    pub fn reset(&mut self) {
        *self = Dither::new();
    }

    /// Triangular noise in (-1, 1) LSB, mean zero.
    #[cfg(test)]
    fn tpdf(&mut self, ch: usize) -> f64 {
        let r = &mut self.rng[ch % CHANNELS];
        *r = xorshift(*r);
        noise(*r)
    }

    /// `y` (full scale 1.0) as a dithered 16-bit sample.
    #[inline(always)]
    pub fn to_i16(&mut self, ch: usize, y: f64) -> i16 {
        self.quantize(ch, y, false)
    }

    /// [`Dither::to_i16`] where every channel of the frame is the same signal (mono): all channels
    /// reuse channel 0's noise so they stay identical.
    #[inline(always)]
    pub fn to_i16_linked(&mut self, ch: usize, y: f64) -> i16 {
        self.quantize(ch, y, true)
    }

    /// Branch-free (whether a sample is on the grid is as random as the music): the generator moves
    /// on, and `last` changes, only off the grid.
    #[inline(always)]
    fn quantize(&mut self, ch: usize, y: f64, linked: bool) -> i16 {
        let want = y * 32768.0;
        let off = off_grid(want);
        if !(linked && ch > 0) {
            let r = &mut self.rng[ch % CHANNELS];
            let x = xorshift(*r);
            *r = select_unpredictable(off, x, *r);
            self.last = select_unpredictable(off, noise(x), self.last);
        }
        to_sample(want + select_unpredictable(off, self.last, 0.0))
    }

    /// `last` after a stereo block of `wants` (full scale 32768): the noise of its last sample off the
    /// grid, in the order they are heard. A generator moves only off the grid, so that noise is its own.
    fn keep_last(&mut self, wants: impl DoubleEndedIterator<Item = [f64; 2]>) {
        for [l, r] in wants.rev() {
            for (want, ch) in [(r, 1), (l, 0)] {
                if off_grid(want) {
                    self.last = noise(self.rng[ch]);
                    return;
                }
            }
        }
    }

    /// Dithers stereo pairs in full scale 1.0 to interleaved 16-bit samples, keeping both generators
    /// in scalar registers. When all samples in a small block are off the 16-bit grid (the common case
    /// after any filter or gain), the generators step without waiting on float comparisons.
    #[inline]
    pub(crate) fn stereo_to_i16<T>(&mut self, pairs: &[[f64; 2]], out: &mut [[T; 2]], mut wrap: impl FnMut(i16) -> T) {
        let (mut r0, mut r1) = (self.rng[0], self.rng[1]);
        for (out_c, in_c) in out.chunks_mut(4).zip(pairs.chunks(4)) {
            if in_c.len() == 4 {
                let l = [in_c[0][0] * 32768.0, in_c[1][0] * 32768.0, in_c[2][0] * 32768.0, in_c[3][0] * 32768.0];
                let r = [in_c[0][1] * 32768.0, in_c[1][1] * 32768.0, in_c[2][1] * 32768.0, in_c[3][1] * 32768.0];
                if off_grid(l[0]) && off_grid(l[1]) && off_grid(l[2]) && off_grid(l[3])
                    && off_grid(r[0]) && off_grid(r[1]) && off_grid(r[2]) && off_grid(r[3])
                {
                    for k in 0..4 {
                        r0 = xorshift(r0);
                        r1 = xorshift(r1);
                        out_c[k] = [wrap(to_sample(l[k] + noise(r0))), wrap(to_sample(r[k] + noise(r1)))];
                    }
                    continue;
                }
            }
            for (dst, &[l, r]) in out_c.iter_mut().zip(in_c) {
                dst[0] = wrap(quantize_reg(&mut r0, l * 32768.0));
                dst[1] = wrap(quantize_reg(&mut r1, r * 32768.0));
            }
        }
        (self.rng[0], self.rng[1]) = (r0, r1);
        self.keep_last(pairs.iter().map(|&[l, r]| [l * 32768.0, r * 32768.0]));
    }

    /// Scales and dithers stereo 16-bit samples directly by `gain` without intermediate float buffers.
    #[inline]
    pub(crate) fn stereo_gain_i16<T: Copy>(&mut self, input: &[[T; 2]], out: &mut [[T; 2]], gain: f64, load: impl Fn(T) -> i16, mut wrap: impl FnMut(i16) -> T) {
        let (mut r0, mut r1) = (self.rng[0], self.rng[1]);
        for (out_c, in_c) in out.chunks_mut(4).zip(input.chunks(4)) {
            if in_c.len() == 4 {
                let l = [load(in_c[0][0]) as f64 * gain, load(in_c[1][0]) as f64 * gain, load(in_c[2][0]) as f64 * gain, load(in_c[3][0]) as f64 * gain];
                let r = [load(in_c[0][1]) as f64 * gain, load(in_c[1][1]) as f64 * gain, load(in_c[2][1]) as f64 * gain, load(in_c[3][1]) as f64 * gain];
                if off_grid(l[0]) && off_grid(l[1]) && off_grid(l[2]) && off_grid(l[3])
                    && off_grid(r[0]) && off_grid(r[1]) && off_grid(r[2]) && off_grid(r[3])
                {
                    for k in 0..4 {
                        r0 = xorshift(r0);
                        r1 = xorshift(r1);
                        out_c[k] = [wrap(to_sample(l[k] + noise(r0))), wrap(to_sample(r[k] + noise(r1)))];
                    }
                    continue;
                }
            }
            for (dst, &[l, r]) in out_c.iter_mut().zip(in_c) {
                dst[0] = wrap(quantize_reg(&mut r0, load(l) as f64 * gain));
                dst[1] = wrap(quantize_reg(&mut r1, load(r) as f64 * gain));
            }
        }
        (self.rng[0], self.rng[1]) = (r0, r1);
        self.keep_last(input.iter().map(|&[l, r]| [load(l) as f64 * gain, load(r) as f64 * gain]));
    }
}

/// [`Dither::quantize`] with the generator in a register and no `last` (the block keeps it after).
#[inline(always)]
fn quantize_reg(r: &mut u32, want: f64) -> i16 {
    let off = off_grid(want);
    let x = xorshift(*r);
    *r = select_unpredictable(off, x, *r);
    let n = select_unpredictable(off, noise(x), 0.0);
    to_sample(want + n)
}

/// Whether `want` is not an exact integer (`want.round() != want`), without a libm call on targets
/// lacking a single-instruction float round.
#[inline(always)]
fn off_grid(want: f64) -> bool {
    #[cfg(target_arch = "aarch64")]
    {
        want.round() != want
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        const TWO_51: f64 = 2251799813685248.0;
        const MAGIC: f64 = 6755399441055744.0; // 1.5 * 2^52: ULP = 1 across [-2^51, 2^51)
        const TWO_52: f64 = 4503599627370496.0;
        if want.abs() < TWO_51 {
            ((want + MAGIC) - MAGIC) != want
        } else if want.abs() >= TWO_52 {
            false
        } else {
            let mag = TWO_52.copysign(want);
            ((want + mag) - mag) != want
        }
    }
}

/// `v` rounded to the nearest 16-bit sample (half away from zero), clipped; NaN is 0.
#[inline(always)]
fn to_sample(v: f64) -> i16 {
    #[cfg(target_arch = "aarch64")]
    {
        (v.round() as i32).clamp(-32768, 32767) as i16
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        // Largest f64 below 0.5: adding with v's sign and truncating matches `f64::round` bit-for-bit
        // across [-32768, 32767] without calling libm `round`.
        const HALF_DOWN: f64 = f64::from_bits(0.5f64.to_bits() - 1);
        if (-32768.0..=32767.0).contains(&v) {
            // SAFETY: finite in [-32768.5, 32767.5], well within i32.
            unsafe { (v + HALF_DOWN.copysign(v)).to_int_unchecked::<i32>() as i16 }
        } else if v > 32767.0 {
            32767
        } else if v < -32768.0 {
            -32768
        } else {
            0
        }
    }
}

#[inline(always)]
fn xorshift(mut x: u32) -> u32 {
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    x
}

/// Triangular noise in (-1, 1) LSB from a generator state: the sum of its two halves.
#[inline(always)]
fn noise(x: u32) -> f64 {
    (((x & 0xFFFF) + (x >> 16)) as i32 - 65535) as f64 * (1.0 / 65536.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_shape() {
        let mut d = Dither::new();
        let n = 1_000_000;
        let (mut sum, mut sq, mut lo, mut hi) = (0.0, 0.0, 0.0f64, 0.0f64);
        let mut hist = [0usize; 4];
        for _ in 0..n {
            let v = d.tpdf(0);
            sum += v;
            sq += v * v;
            lo = lo.min(v);
            hi = hi.max(v);
            hist[((v + 1.0) * 2.0) as usize] += 1;
        }
        assert!(lo > -1.0 && hi < 1.0, "{lo} {hi}");
        assert!((sum / n as f64).abs() < 2e-3, "mean {}", sum / n as f64);
        // A triangle over (-1, 1): variance 1/6, each outer quarter holds 1/8.
        assert!((sq / n as f64 - 1.0 / 6.0).abs() < 2e-3, "variance {}", sq / n as f64);
        let q = |k: usize| hist[k] as f64 / n as f64;
        assert!((q(0) - 0.125).abs() < 5e-3 && (q(3) - 0.125).abs() < 5e-3 && (q(1) - 0.375).abs() < 5e-3, "{hist:?}");

        // Channels are uncorrelated.
        let mut d = Dither::new();
        let n = 200_000;
        let mut c = 0.0;
        for _ in 0..n {
            c += d.tpdf(0) * d.tpdf(1);
        }
        assert!((c / n as f64 / (1.0 / 6.0)).abs() < 0.01, "correlation {}", c / n as f64 * 6.0);
    }

    #[test]
    fn steps_and_linked_channels() {
        let mut d = Dither::new();
        for v in [-32768i32, -1, 0, 1, 1000, 32767] {
            for _ in 0..1000 {
                assert_eq!(d.to_i16(0, v as f64 / 32768.0) as i32, v);
                let q = d.to_i16(0, (v as f64 + 0.3) / 32768.0) as i32;
                assert!((q - v).abs() <= 1 || (v == 32767 && q == v), "{v}.3 -> {q}");
            }
        }

        // Linked channels match.
        let mut d = Dither::new();
        for i in 0..1000 {
            let y = (i as f64 * 0.37).sin() * 0.01;
            assert_eq!(d.to_i16_linked(0, y), d.to_i16_linked(1, y));
        }
    }

    #[test]
    fn rounding_matches_libm_at_edges() {
        let two52 = 4503599627370496.0f64;
        let bases = [
            0.0, 0.5, 1.0, 1.5, 2.5, 32766.5, 32767.0, 32767.5, 32768.0, 32768.5, 100_000.5,
            two52 - 1.0, two52 - 0.5, two52, two52 + 1.0, two52 + 2.0, f64::INFINITY, f64::NAN,
        ];
        for &b in &bases {
            for s in [-1.0, 1.0] {
                let x = b * s;
                let neighbors = if x.is_finite() {
                    [f64::from_bits(x.to_bits().saturating_sub(1)), x, f64::from_bits(x.to_bits().saturating_add(1))]
                } else {
                    [x, x, x]
                };
                for v in neighbors {
                    assert_eq!(off_grid(v), v.round() != v, "off_grid({v:?})");
                    assert_eq!(to_sample(v), (v.round() as i32).clamp(-32768, 32767) as i16, "to_sample({v:?})");
                }
            }
        }
    }
}
