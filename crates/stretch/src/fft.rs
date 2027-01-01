//! Ported from Signalsmith Linear, Copyright (c) 2025 Signalsmith Audio, MIT (see LICENSE).
//!
//! Signalsmith Linear's "modified" real FFT: `N` real samples to `N/2` bins at half-integer frequencies
//! (`(k + 0.5) / N`), so there is no DC or Nyquist bin to pack. Unnormalized both ways, like the original; the
//! complex half-size transform underneath is rustfft's, in five parts when the size is five times a power of
//! two ([`Fives`]).

use std::f64::consts::PI;
use std::sync::Arc;

use rustfft::num_complex::Complex32;
use rustfft::Fft;

/// Plans for single-precision transforms. Stretch and the player's analysis share one compiled
/// copy of rustfft's planner and its SIMD kernels. Each caller still owns its own plan cache.
pub struct FftPlanner(rustfft::FftPlanner<f32>);

impl Default for FftPlanner {
    fn default() -> Self {
        Self(rustfft::FftPlanner::new())
    }
}

impl FftPlanner {
    pub fn forward(&mut self, length: usize) -> Arc<dyn Fft<f32>> {
        self.0.plan_fft_forward(length)
    }

    pub fn inverse(&mut self, length: usize) -> Arc<dyn Fft<f32>> {
        self.0.plan_fft_inverse(length)
    }
}

pub(crate) struct ModifiedRealFft {
    /// The half-size transforms, or with [`Fives`] the transforms of a fifth of it.
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
    fives: Option<Fives>,
    /// The buffer the transforms run in (with [`Fives`], five contiguous runs of every fifth value).
    work: Vec<Complex32>,
    scratch: Vec<Complex32>,
    /// The forward half-size transform's result in order, real and imaginary parts apart (used with [`Fives`]).
    re: Vec<f32>,
    im: Vec<f32>,
    /// `exp(-i (2π (k + 0.5) / N + π/2))`: the half-bin twiddle with the factor `-i` baked in.
    twiddles: Vec<Complex32>,
    /// `exp(-2πi n / N)` on the paired input samples: the half-bin shift.
    half_bin_twists: Vec<Complex32>,
}

/// A half size of five times a power of two (44.1 and 48 kHz's 2560): five transforms of every fifth value
/// and a radix-5 pass. rustfft's own plan for such a size spends about a fifth of its time transposing.
struct Fives {
    fifth: usize,
    /// `exp(-2πi r k / half)` for `r` in 1..=4 and `k` below a fifth, real and imaginary parts.
    re: [Vec<f32>; 4],
    im: [Vec<f32>; 4],
}

fn polar(phase: f32) -> Complex32 {
    Complex32::new(phase.cos(), phase.sin())
}

impl ModifiedRealFft {
    pub fn new(size: usize) -> Self {
        let half = size / 2;
        let fifth = half / 5;
        let fives = (half.is_multiple_of(5) && fifth.is_power_of_two() && fifth >= 16).then(|| {
            let turn = |r: usize, k: usize| -2.0 * PI * (r * k) as f64 / half as f64;
            Fives {
                fifth,
                re: std::array::from_fn(|r| (0..fifth).map(|k| turn(r + 1, k).cos() as f32).collect()),
                im: std::array::from_fn(|r| (0..fifth).map(|k| turn(r + 1, k).sin() as f32).collect()),
            }
        });
        let length = fives.as_ref().map_or(half, |f| f.fifth);
        let mut planner = FftPlanner::default();
        let forward = planner.forward(length);
        let inverse = planner.inverse(length);
        let scratch_len = forward.get_inplace_scratch_len().max(inverse.get_inplace_scratch_len());
        let twiddles = (0..half / 2 + 1).map(|i| polar(((i as f64 + 0.5) * (-2.0 * PI / size as f64) - PI / 2.0) as f32)).collect();
        let half_bin_twists = (0..half).map(|i| polar((-2.0 * PI * i as f64 / size as f64) as f32)).collect();
        let split_len = if fives.is_some() { half } else { 0 };
        ModifiedRealFft {
            forward,
            inverse,
            fives,
            work: vec![Complex32::default(); half],
            scratch: vec![Complex32::default(); scratch_len],
            re: vec![0.0; split_len],
            im: vec![0.0; split_len],
            twiddles,
            half_bin_twists,
        }
    }

    pub fn fft(&mut self, time: &[f32], freq: &mut [Complex32]) {
        let half = self.work.len();
        if let Some(f) = &self.fives {
            let n = f.fifth;
            let (w0, rest) = self.work.split_at_mut(n);
            let (w1, rest) = rest.split_at_mut(n);
            let (w2, rest) = rest.split_at_mut(n);
            let (w3, w4) = rest.split_at_mut(n);
            let twists = self.half_bin_twists.as_chunks::<5>().0;
            let samples = time.as_chunks::<10>().0;
            for ((((((o0, o1), o2), o3), o4), tw), s) in w0.iter_mut().zip(w1).zip(w2).zip(w3).zip(w4).zip(twists).zip(samples) {
                *o0 = Complex32::new(s[0] * tw[0].re - s[1] * tw[0].im, s[1] * tw[0].re + s[0] * tw[0].im);
                *o1 = Complex32::new(s[2] * tw[1].re - s[3] * tw[1].im, s[3] * tw[1].re + s[2] * tw[1].im);
                *o2 = Complex32::new(s[4] * tw[2].re - s[5] * tw[2].im, s[5] * tw[2].re + s[4] * tw[2].im);
                *o3 = Complex32::new(s[6] * tw[3].re - s[7] * tw[3].im, s[7] * tw[3].re + s[6] * tw[3].im);
                *o4 = Complex32::new(s[8] * tw[4].re - s[9] * tw[4].im, s[9] * tw[4].re + s[8] * tw[4].im);
            }
            self.forward.process_with_scratch(&mut self.work, &mut self.scratch);
            join_fives_forward(f, &self.work, &mut self.re, &mut self.im);
            let mid = half / 2;
            let (re_lo, re_hi) = self.re.split_at(mid);
            let (im_lo, im_hi) = self.im.split_at(mid);
            let (f_lo, f_hi) = freq[..half].split_at_mut(mid);
            for ((((((&rl, &rh), &il), &ih), &tw), fl), fh) in
                re_lo.iter().zip(re_hi.iter().rev()).zip(im_lo).zip(im_hi.iter().rev()).zip(&self.twiddles[..mid]).zip(f_lo).zip(f_hi.iter_mut().rev())
            {
                let odd_r = (rl + rh) * 0.5;
                let odd_i = (il - ih) * 0.5;
                let even_ir = (rl - rh) * 0.5;
                let even_ii = (il + ih) * 0.5;
                let rot_r = even_ir * tw.re - even_ii * tw.im;
                let rot_i = even_ii * tw.re + even_ir * tw.im;
                *fl = Complex32::new(odd_r + rot_r, odd_i + rot_i);
                *fh = Complex32::new(odd_r - rot_r, rot_i - odd_i);
            }
            let conj_m = half - 1 - mid;
            let tw = self.twiddles[mid];
            let (odd_r, odd_i) = ((self.re[mid] + self.re[conj_m]) * 0.5, (self.im[mid] - self.im[conj_m]) * 0.5);
            let (even_ir, even_ii) = ((self.re[mid] - self.re[conj_m]) * 0.5, (self.im[mid] + self.im[conj_m]) * 0.5);
            let (rot_r, rot_i) = (even_ir * tw.re - even_ii * tw.im, even_ii * tw.re + even_ir * tw.im);
            freq[mid] = Complex32::new(odd_r + rot_r, odd_i + rot_i);
            freq[conj_m] = Complex32::new(odd_r - rot_r, rot_i - odd_i);
        } else {
            for ((w, t), &[tr, ti]) in self.work.iter_mut().zip(&self.half_bin_twists).zip(time.as_chunks::<2>().0) {
                *w = Complex32::new(tr * t.re - ti * t.im, ti * t.re + tr * t.im);
            }
            self.forward.process_with_scratch(&mut self.work, &mut self.scratch);
            let mid = half / 2;
            let (w_lo, w_hi) = self.work.split_at(mid);
            let (f_lo, f_hi) = freq[..half].split_at_mut(mid);
            for (((&wl, &wh), &tw), (fl, fh)) in w_lo.iter().zip(w_hi.iter().rev()).zip(&self.twiddles[..mid]).zip(f_lo.iter_mut().zip(f_hi.iter_mut().rev())) {
                let odd_r = (wl.re + wh.re) * 0.5;
                let odd_i = (wl.im - wh.im) * 0.5;
                let even_ir = (wl.re - wh.re) * 0.5;
                let even_ii = (wl.im + wh.im) * 0.5;
                let rot_r = even_ir * tw.re - even_ii * tw.im;
                let rot_i = even_ii * tw.re + even_ir * tw.im;
                *fl = Complex32::new(odd_r + rot_r, odd_i + rot_i);
                *fh = Complex32::new(odd_r - rot_r, rot_i - odd_i);
            }
            let conj_m = half - 1 - mid;
            let (wm, wc) = (self.work[mid], self.work[conj_m]);
            let tw = self.twiddles[mid];
            let (odd_r, odd_i) = ((wm.re + wc.re) * 0.5, (wm.im - wc.im) * 0.5);
            let (even_ir, even_ii) = ((wm.re - wc.re) * 0.5, (wm.im + wc.im) * 0.5);
            let (rot_r, rot_i) = (even_ir * tw.re - even_ii * tw.im, even_ii * tw.re + even_ir * tw.im);
            freq[mid] = Complex32::new(odd_r + rot_r, odd_i + rot_i);
            freq[conj_m] = Complex32::new(odd_r - rot_r, rot_i - odd_i);
        }
    }

    pub fn ifft(&mut self, freq: &[Complex32], time: &mut [f32]) {
        let half = self.work.len();
        if let Some(f) = &self.fives {
            let n = f.fifth;
            let mid = half / 2;
            let (f_lo, f_hi) = freq[..half].split_at(mid);
            let (mut r_lo, mut m_lo) = (0usize, 0usize);
            let (mut r_hi, mut m_hi) = (4usize, n - 1);
            for ((&fl, &fh), &tw) in f_lo.iter().zip(f_hi.iter().rev()).zip(&self.twiddles[..mid]) {
                let (odd_r, odd_i) = (fl.re + fh.re, fl.im - fh.im);
                let (rot_r, rot_i) = (fl.re - fh.re, fl.im + fh.im);
                let even_r = rot_r * tw.re + rot_i * tw.im;
                let even_i = rot_i * tw.re - rot_r * tw.im;
                self.work[r_lo * n + m_lo] = Complex32::new(odd_r + even_r, odd_i + even_i);
                self.work[r_hi * n + m_hi] = Complex32::new(odd_r - even_r, even_i - odd_i);
                if r_lo == 4 {
                    r_lo = 0;
                    m_lo += 1;
                } else {
                    r_lo += 1;
                }
                if r_hi == 0 {
                    r_hi = 4;
                    m_hi = m_hi.wrapping_sub(1);
                } else {
                    r_hi -= 1;
                }
            }
            let conj_m = half - 1 - mid;
            let (fm, fc) = (freq[mid], freq[conj_m]);
            let tw = self.twiddles[mid];
            let (odd_r, odd_i) = (fm.re + fc.re, fm.im - fc.im);
            let (rot_r, rot_i) = (fm.re - fc.re, fm.im + fc.im);
            let (even_r, even_i) = (rot_r * tw.re + rot_i * tw.im, rot_i * tw.re - rot_r * tw.im);
            self.work[(mid % 5) * n + mid / 5] = Complex32::new(odd_r + even_r, odd_i + even_i);
            self.work[(conj_m % 5) * n + conj_m / 5] = Complex32::new(odd_r - even_r, even_i - odd_i);
            self.inverse.process_with_scratch(&mut self.work, &mut self.scratch);
            join_fives_inverse(f, &self.work, &self.half_bin_twists, time);
        } else {
            let mid = half / 2;
            let (f_lo, f_hi) = freq[..half].split_at(mid);
            let (w_lo, w_hi) = self.work.split_at_mut(mid);
            for (((&fl, &fh), &tw), (wl, wh)) in f_lo.iter().zip(f_hi.iter().rev()).zip(&self.twiddles[..mid]).zip(w_lo.iter_mut().zip(w_hi.iter_mut().rev())) {
                let (odd_r, odd_i) = (fl.re + fh.re, fl.im - fh.im);
                let (rot_r, rot_i) = (fl.re - fh.re, fl.im + fh.im);
                let even_r = rot_r * tw.re + rot_i * tw.im;
                let even_i = rot_i * tw.re - rot_r * tw.im;
                *wl = Complex32::new(odd_r + even_r, odd_i + even_i);
                *wh = Complex32::new(odd_r - even_r, even_i - odd_i);
            }
            let conj_m = half - 1 - mid;
            let (fm, fc) = (freq[mid], freq[conj_m]);
            let tw = self.twiddles[mid];
            let (odd_r, odd_i) = (fm.re + fc.re, fm.im - fc.im);
            let (rot_r, rot_i) = (fm.re - fc.re, fm.im + fc.im);
            let (even_r, even_i) = (rot_r * tw.re + rot_i * tw.im, rot_i * tw.re - rot_r * tw.im);
            self.work[mid] = Complex32::new(odd_r + even_r, odd_i + even_i);
            self.work[conj_m] = Complex32::new(odd_r - even_r, even_i - odd_i);
            self.inverse.process_with_scratch(&mut self.work, &mut self.scratch);
            for ((w, t), out) in self.work.iter().zip(&self.half_bin_twists).zip(time.as_chunks_mut::<2>().0) {
                out[0] = w.re * t.re + w.im * t.im;
                out[1] = w.im * t.re - w.re * t.im;
            }
        }
    }
}

/// Forward radix-5 pass: `runs` holds the five transforms of every fifth value, written into `out_re`/`out_im`.
fn join_fives_forward(f: &Fives, runs: &[Complex32], out_re: &mut [f32], out_im: &mut [f32]) {
    let n = f.fifth;
    let (c1, c2) = ((2.0 * PI / 5.0).cos() as f32, (4.0 * PI / 5.0).cos() as f32);
    let (s1, s2) = (-(2.0 * PI / 5.0).sin() as f32, -(4.0 * PI / 5.0).sin() as f32);
    let run = |r: usize| &runs[r * n..(r + 1) * n];
    let (y0, y1, y2, y3, y4) = (run(0), run(1), run(2), run(3), run(4));
    let (twr, twi) = (&f.re, &f.im);
    let (w1r, w2r, w3r, w4r) = (&twr[0][..n], &twr[1][..n], &twr[2][..n], &twr[3][..n]);
    let (w1i, w2i, w3i, w4i) = (&twi[0][..n], &twi[1][..n], &twi[2][..n], &twi[3][..n]);
    let (o0r, rest) = out_re.split_at_mut(n);
    let (o1r, rest) = rest.split_at_mut(n);
    let (o2r, rest) = rest.split_at_mut(n);
    let (o3r, o4r) = rest.split_at_mut(n);
    let (o0i, rest) = out_im.split_at_mut(n);
    let (o1i, rest) = rest.split_at_mut(n);
    let (o2i, rest) = rest.split_at_mut(n);
    let (o3i, o4i) = rest.split_at_mut(n);
    let (o4r, o4i) = (&mut o4r[..n], &mut o4i[..n]);
    for k in 0..n {
        let turned = |y: Complex32, wr: f32, wi: f32| (y.re * wr - y.im * wi, y.re * wi + y.im * wr);
        let (a0r, a0i) = (y0[k].re, y0[k].im);
        let (a1r, a1i) = turned(y1[k], w1r[k], w1i[k]);
        let (a2r, a2i) = turned(y2[k], w2r[k], w2i[k]);
        let (a3r, a3i) = turned(y3[k], w3r[k], w3i[k]);
        let (a4r, a4i) = turned(y4[k], w4r[k], w4i[k]);
        let (b1r, b1i, b4r, b4i) = (a1r + a4r, a1i + a4i, a1r - a4r, a1i - a4i);
        let (b2r, b2i, b3r, b3i) = (a2r + a3r, a2i + a3i, a2r - a3r, a2i - a3i);
        o0r[k] = a0r + b1r + b2r;
        o0i[k] = a0i + b1i + b2i;
        let (t1r, t1i) = (a0r + b1r * c1 + b2r * c2, a0i + b1i * c1 + b2i * c2);
        let (t2r, t2i) = (a0r + b1r * c2 + b2r * c1, a0i + b1i * c2 + b2i * c1);
        let (u1r, u1i) = (b4r * s1 + b3r * s2, b4i * s1 + b3i * s2);
        let (u2r, u2i) = (b4r * s2 - b3r * s1, b4i * s2 - b3i * s1);
        (o1r[k], o1i[k]) = (t1r - u1i, t1i + u1r);
        (o4r[k], o4i[k]) = (t1r + u1i, t1i - u1r);
        (o2r[k], o2i[k]) = (t2r - u2i, t2i + u2r);
        (o3r[k], o3i[k]) = (t2r + u2i, t2i - u2r);
    }
}

/// Inverse radix-5 pass fused with the half-bin post-twist, writing directly into `time`.
fn join_fives_inverse(f: &Fives, runs: &[Complex32], twists: &[Complex32], time: &mut [f32]) {
    let n = f.fifth;
    let (c1, c2) = ((2.0 * PI / 5.0).cos() as f32, (4.0 * PI / 5.0).cos() as f32);
    let (s1, s2) = ((2.0 * PI / 5.0).sin() as f32, (4.0 * PI / 5.0).sin() as f32);
    let run = |r: usize| &runs[r * n..(r + 1) * n];
    let (y0, y1, y2, y3, y4) = (run(0), run(1), run(2), run(3), run(4));
    let (twr, twi) = (&f.re, &f.im);
    let (w1r, w2r, w3r, w4r) = (&twr[0][..n], &twr[1][..n], &twr[2][..n], &twr[3][..n]);
    let (w1i, w2i, w3i, w4i) = (&twi[0][..n], &twi[1][..n], &twi[2][..n], &twi[3][..n]);
    let (tw0, rest) = twists.split_at(n);
    let (tw1, rest) = rest.split_at(n);
    let (tw2, rest) = rest.split_at(n);
    let (tw3, tw4) = rest.split_at(n);
    let pairs = time.as_chunks_mut::<2>().0;
    let (p0, rest) = pairs.split_at_mut(n);
    let (p1, rest) = rest.split_at_mut(n);
    let (p2, rest) = rest.split_at_mut(n);
    let (p3, p4) = rest.split_at_mut(n);
    let untwist = |re: f32, im: f32, t: Complex32| [re * t.re + im * t.im, im * t.re - re * t.im];
    for k in 0..n {
        let turned = |y: Complex32, wr: f32, wi: f32| {
            let wi = -wi;
            (y.re * wr - y.im * wi, y.re * wi + y.im * wr)
        };
        let (a0r, a0i) = (y0[k].re, y0[k].im);
        let (a1r, a1i) = turned(y1[k], w1r[k], w1i[k]);
        let (a2r, a2i) = turned(y2[k], w2r[k], w2i[k]);
        let (a3r, a3i) = turned(y3[k], w3r[k], w3i[k]);
        let (a4r, a4i) = turned(y4[k], w4r[k], w4i[k]);
        let (b1r, b1i, b4r, b4i) = (a1r + a4r, a1i + a4i, a1r - a4r, a1i - a4i);
        let (b2r, b2i, b3r, b3i) = (a2r + a3r, a2i + a3i, a2r - a3r, a2i - a3i);
        p0[k] = untwist(a0r + b1r + b2r, a0i + b1i + b2i, tw0[k]);
        let (t1r, t1i) = (a0r + b1r * c1 + b2r * c2, a0i + b1i * c1 + b2i * c2);
        let (t2r, t2i) = (a0r + b1r * c2 + b2r * c1, a0i + b1i * c2 + b2i * c1);
        let (u1r, u1i) = (b4r * s1 + b3r * s2, b4i * s1 + b3i * s2);
        let (u2r, u2i) = (b4r * s2 - b3r * s1, b4i * s2 - b3i * s1);
        p1[k] = untwist(t1r - u1i, t1i + u1r, tw1[k]);
        p4[k] = untwist(t1r + u1i, t1i - u1r, tw4[k]);
        p2[k] = untwist(t2r - u2i, t2i + u2r, tw2[k]);
        p3[k] = untwist(t2r + u2i, t2i - u2r, tw3[k]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The direct sum the transform stands for: `X[k] = Σ x[n] exp(-2πi (k + 0.5) n / N)`.
    fn slow_dft(x: &[f32]) -> Vec<Complex32> {
        let n = x.len();
        (0..n / 2)
            .map(|k| {
                let (mut re, mut im) = (0f64, 0f64);
                for (j, v) in x.iter().enumerate() {
                    let p = -2.0 * PI * (k as f64 + 0.5) * j as f64 / n as f64;
                    re += *v as f64 * p.cos();
                    im += *v as f64 * p.sin();
                }
                Complex32::new(re as f32, im as f32)
            })
            .collect()
    }

    #[test]
    fn forward_is_the_half_bin_dft_and_inverse_undoes_it() {
        // Planned whole (16, 40, 4096) and in fifths (5120: 44.1 and 48 kHz; 1280).
        for n in [16, 40, 4096, 1280, 5120] {
            let x: Vec<f32> = (0..n).map(|i| ((i * 7919) % 101) as f32 / 50.0 - 1.0).collect();
            let mut fft = ModifiedRealFft::new(n);
            let mut freq = vec![Complex32::default(); n / 2];
            fft.fft(&x, &mut freq);
            let want = slow_dft(&x);
            let scale = (n as f32).sqrt();
            for (g, w) in freq.iter().zip(&want) {
                assert!((g - w).norm() < 1e-4 * scale, "n {n}: {g} vs {w}");
            }
            let mut back = vec![0f32; n];
            fft.ifft(&freq, &mut back);
            for (b, v) in back.iter().zip(&x) {
                assert!((b / n as f32 - v).abs() < 1e-5, "n {n}: {b} vs {v}");
            }
        }
    }
}
