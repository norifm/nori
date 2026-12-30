//! TPDF dither (±1 LSB) for rounding changed samples back to 16 bits, so the rounding error is
//! signal-independent hiss instead of harmonic grit. Samples already on the 16-bit grid are passed
//! through untouched, so a flat chain stays bit-exact.
//!
//! [`Dither`] has one xorshift32 generator per channel, seeded apart so the channels' noise is uncorrelated.
//! The last step of a chain ([`crate::pcm::Finish`]) takes its noise from the sample's place in the output
//! instead, to 16 or 24 bits.

#[cfg(not(feature = "std"))]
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
        let off_grid = want.round() != want;
        if !(linked && ch > 0) {
            let r = &mut self.rng[ch % CHANNELS];
            let x = xorshift(*r);
            *r = select_unpredictable(off_grid, x, *r);
            self.last = select_unpredictable(off_grid, noise(x), self.last);
        }
        to_sample(want + select_unpredictable(off_grid, self.last, 0.0))
    }

    /// `last` after a stereo block of `wants` (full scale 32768): the noise of its last sample off the
    /// grid, in the order they are heard. A generator moves only off the grid, so that noise is its own.
    fn keep_last(&mut self, wants: impl DoubleEndedIterator<Item = [f64; 2]>) {
        for [l, r] in wants.rev() {
            for (want, ch) in [(r, 1), (l, 0)] {
                if want.round() != want {
                    self.last = noise(self.rng[ch]);
                    return;
                }
            }
        }
    }

    /// Dithers stereo pairs in full scale 1.0 to interleaved 16-bit samples, keeping both generators
    /// in scalar registers (chunked by 8 so each channel stays on integer ALUs while overlapping out-of-order).
    #[inline]
    pub(crate) fn stereo_to_i16<T>(&mut self, pairs: &[[f64; 2]], out: &mut [[T; 2]], mut wrap: impl FnMut(i16) -> T) {
        let (mut r0, mut r1) = (self.rng[0], self.rng[1]);
        for (out_c, in_c) in out.chunks_mut(8).zip(pairs.chunks(8)) {
            for (dst, &[l, _]) in out_c.iter_mut().zip(in_c) {
                dst[0] = wrap(quantize_reg(&mut r0, l * 32768.0));
            }
            for (dst, &[_, r]) in out_c.iter_mut().zip(in_c) {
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
        for (out_c, in_c) in out.chunks_mut(8).zip(input.chunks(8)) {
            for (dst, &[l, _]) in out_c.iter_mut().zip(in_c) {
                dst[0] = wrap(quantize_reg(&mut r0, load(l) as f64 * gain));
            }
            for (dst, &[_, r]) in out_c.iter_mut().zip(in_c) {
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
    let off_grid = want.round() != want;
    let x = xorshift(*r);
    *r = select_unpredictable(off_grid, x, *r);
    let n = select_unpredictable(off_grid, noise(x), 0.0);
    to_sample(want + n)
}

/// `v` rounded to the nearest 16-bit sample, clipped; NaN is 0. The cast saturates (and takes NaN to 0),
/// so the clip is on integers.
#[inline(always)]
fn to_sample(v: f64) -> i16 {
    (v.round() as i32).clamp(-32768, 32767) as i16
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
    ((x & 0xFFFF) + (x >> 16) + 1) as f64 * (1.0 / 65536.0) - 1.0
}

/// Random bits for a frame, made from its place in the output alone (MurmurHash3's finalizer over a counter):
/// the same frame made again, or by another chain, gets the same noise, and nothing has to be kept.
#[cfg(feature = "std")]
#[inline(always)]
fn bits_of(place: u32) -> u32 {
    let x = (place ^ (place >> 16)).wrapping_mul(0x85EB_CA6B);
    let x = (x ^ (x >> 13)).wrapping_mul(0xC2B2_AE35);
    x ^ (x >> 16)
}

/// Triangular noise in (-1, 1) steps of 31 - `S` bit samples, mean zero, in units of 2^-30, from the lower two
/// bytes of `bits`: to a 256th of a step, far below what the ear or the next rounding tells apart.
#[cfg(feature = "std")]
#[inline(always)]
fn triangle<const S: u32>(bits: u32) -> i32 {
    let fine = S.min(8);
    let mask = (1 << fine) - 1;
    (((bits & mask) + ((bits >> 8) & mask)) as i32 + 1 - (1 << fine)) << (S - fine)
}

/// `v` (full scale 1.0) as a sample of 31 - `S` bits (16-bit at 15, 24-bit at 7) dithered by the lower two bytes
/// of `bits`, clipped; one already on that grid as it is, and NaN as 0. In whole numbers, so a run of samples
/// is made several at a time.
#[cfg(feature = "std")]
#[inline(always)]
fn placed<const S: u32>(v: f32, bits: u32) -> i32 {
    let step = 1i32 << S;
    let fine = (v.clamp(-1.0, 1.0) * (1u32 << 30) as f32) as i32;
    let noise = if fine & (step - 1) != 0 { triangle::<S>(bits) } else { 0 };
    ((fine + noise + step / 2) >> S).clamp(-1 << (30 - S), (1 << (30 - S)) - 1)
}

/// Dithers interleaved `samples`, the first of frame `frame` of the output, into `out` through `wrap`. The
/// channels of a frame where all are the same (a mono song's) share their noise and stay the same.
#[cfg(feature = "std")]
#[inline(always)]
pub(crate) fn dither_run<const S: u32, I: Copy, T>(samples: &[I], load: impl Fn(I) -> f32, channels: usize, frame: u64, out: &mut [T], wrap: impl Fn(i32) -> T) {
    if channels == 2 {
        // One draw a frame, two bytes of it a side, and no branch: several frames are made at a time.
        let (samples, out) = (samples.as_chunks::<2>().0, out.as_chunks_mut::<2>().0);
        for (f, (d, s)) in out.iter_mut().zip(samples).enumerate() {
            let (l, r, bits) = (load(s[0]), load(s[1]), bits_of((frame as u32).wrapping_add(f as u32)));
            *d = [wrap(placed::<S>(l, bits)), wrap(placed::<S>(r, if l != r { bits >> 16 } else { bits }))];
        }
        return;
    }
    let first = (frame as u32).wrapping_mul(channels as u32);
    for (f, (d, s)) in out.chunks_exact_mut(channels).zip(samples.chunks_exact(channels)).enumerate() {
        let place = first.wrapping_add((f * channels) as u32);
        let same = s.iter().all(|&v| load(v) == load(s[0]));
        for (c, (d, &s)) in d.iter_mut().zip(s).enumerate() {
            *d = wrap(placed::<S>(load(s), bits_of(place.wrapping_add(if same { 0 } else { c as u32 }))));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placed_noise_shape() {
        fn check<const S: u32>() {
            let step = (1i32 << S) as f64;
            let n = 1 << 20;
            // What is added to a sample a little off the grid, in steps.
            let of = |sample: u32| f64::from(triangle::<S>(bits_of(sample / 2) >> (sample % 2 * 16))) / step;
            let (mut sum, mut sq) = (0.0, 0.0);
            // Correlation with the noise 1 (the other channel), 2 (the next frame) and more samples on.
            let mut with = [0.0; 6];
            for i in 0..n {
                let v = of(i);
                assert!(v > -1.0 && v < 1.0);
                sum += v;
                sq += v * v;
                for (k, w) in with.iter_mut().enumerate() {
                    *w += v * of(i + 1 + k as u32);
                }
            }
            let n = n as f64;
            assert!((sum / n).abs() < 2e-3, "mean {}", sum / n);
            assert!((sq / n - 1.0 / 6.0).abs() < 2e-3, "variance {}", sq / n);
            assert!(with.iter().all(|w| (w / sq).abs() < 5e-3), "correlation {:?}", with.map(|w| w / sq));
        }
        check::<15>();
        check::<7>();
    }

    #[test]
    fn placed_samples_on_the_grid_stay_and_the_rest_average_out() {
        fn check<const S: u32>() {
            let full = (1i64 << (30 - S)) as f32;
            for v in [-full, -1.0, 0.0, 1.0, 1000.0, full - 1.0] {
                for place in 0..1000 {
                    assert_eq!(placed::<S>(v / full, bits_of(place)) as f32, v);
                }
            }
            for place in 0..1000 {
                assert_eq!(placed::<S>(1.5, bits_of(place)) as f32, full - 1.0, "clipped");
                assert_eq!(placed::<S>(f32::NEG_INFINITY, bits_of(place)) as f32, -full, "clipped");
                assert_eq!(placed::<S>(f32::NAN, bits_of(place)), 0);
            }
            // A steady level between two steps is kept on average.
            let n = 200_000;
            let mean = (0..n).map(|p| placed::<S>(100.25 / full, bits_of(p)) as f64).sum::<f64>() / n as f64;
            assert!((mean - 100.25).abs() < 0.01, "{mean}");
        }
        check::<15>();
        check::<7>();
    }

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

}
